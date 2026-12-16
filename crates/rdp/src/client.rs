//! Controller-side RDP channels.

use std::net::SocketAddr;

use anyhow::{Context, Result};
use tokio::{
    net::TcpStream,
    sync::mpsc::{self, error::TrySendError},
};

use crate::protocol::{
    control_priority, read_audio, read_json, read_video, write_json, AudioHeader, Channel,
    ControlEvent, ControlPriority, ControlServerEvent, FileRequest, FileResponse, Hello, HelloAck,
    VideoHeader,
};

/// 控制上行的队列容量（条）。
const CONTROL_OUT_CAPACITY: usize = 512;
/// 视频下发给网关的队列容量（帧）。满时**丢新帧**，不反压读取循环。
const VIDEO_QUEUE_CAPACITY: usize = 4;
/// 连续丢帧的日志节拍：每丢这么多帧记一条，避免刷屏。
const VIDEO_DROP_LOG_EVERY: u64 = 120;

/// Events produced by the video reader.
#[derive(Debug, Clone)]
pub enum VideoEvent {
    Packet(Vec<u8>),
    Error(String),
    Closed,
}

/// A controller connection with independent control, video, audio and file
pub struct RdpClient {
    pub info: HelloAck,
    /// 控制上行（controller → host）的有界队列。
    pub control_tx: mpsc::Sender<ControlEvent>,
    pub control_rx: mpsc::Receiver<ControlServerEvent>,
    pub video_rx: mpsc::Receiver<VideoEvent>,
    /// Complete `RDA1` packets, present only when the host has audio enabled.
    pub audio_rx: Option<mpsc::Receiver<Vec<u8>>>,
    pub file: FileClient,
}

impl RdpClient {
    /// Open all available channels. `addr` is the local access-service listener.
    pub async fn connect(addr: SocketAddr, password: &str) -> Result<Self> {
        let (control, _) = open_channel(addr, password, Channel::Control).await?;
        // File 先于 Video：文件 RPC 的握手应答不能被视频帧饿死。
        let (file, _) = open_channel(addr, password, Channel::File).await?;
        // 视频通道的 HelloAck 同时带回屏幕尺寸 / 编码 / 音频能力。
        let (video, mut info) = open_channel(addr, password, Channel::Video).await?;
        let audio_rx = if info.audio {
            match open_channel(addr, password, Channel::Audio).await {
                Ok((audio, ack)) => {
                    info.audio = true;
                    info.audio_sample_rate = ack.audio_sample_rate;
                    info.audio_channels = ack.audio_channels;
                    let (audio_tx, audio_rx) = mpsc::channel::<Vec<u8>>(48);
                    tokio::spawn(async move {
                        let mut audio = audio;
                        loop {
                            tokio::select! {
                                _ = audio_tx.closed() => break,
                                result = read_audio(&mut audio) => {
                                    match result {
                                        Ok((header, payload)) => {
                                            let packet = audio_packet(&header, &payload);
                                            match audio_tx.try_send(packet) {
                                                Ok(()) => {}
                                                Err(mpsc::error::TrySendError::Full(_)) => {
                                                    // Audio must never back-pressure the
                                                }
                                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                                            }
                                        }
                                        Err(error) => {
                                            tracing::debug!(%error, "远程桌面音频通道读取结束");
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    });
                    Some(audio_rx)
                }
                Err(error) => {
                    tracing::warn!(%error, "远程桌面音频通道打开失败，继续无音频会话");
                    info.audio = false;
                    info.audio_sample_rate = 0;
                    info.audio_channels = 0;
                    None
                }
            }
        } else {
            None
        };

        let (mut control_reader, mut control_writer) = control.into_split();
        let (control_tx, mut control_out_rx) = mpsc::channel::<ControlEvent>(CONTROL_OUT_CAPACITY);
        tokio::spawn(async move {
            while let Some(event) = control_out_rx.recv().await {
                if let Err(error) = write_json(&mut control_writer, &event).await {
                    tracing::debug!(%error, "RDP 控制通道写入结束");
                    break;
                }
            }
        });
        let (control_event_tx, control_rx) = mpsc::channel::<ControlServerEvent>(16);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = control_event_tx.closed() => break,
                    result = read_json::<_, ControlServerEvent>(&mut control_reader) => {
                        match result {
                            Ok(event) => {
                                // **下游（WebSocket viewer）慢/未接入时不能反压控制通道**：
                                // 光标/Pong 这类"最新值有效"的事件直接丢；只有剪贴板
                                // 响应、白板状态、错误这些关键事件才等待队列腾位。
                                // 否则 16 条的队列一满，控制 TCP 会话就会被读循环堵死，
                                // 整个客户端的入站通道随之被水位闸门关闭。
                                match control_event_tx.try_send(event) {
                                    Ok(()) => {}
                                    Err(TrySendError::Full(event)) => {
                                        // 只有关键事件值得等；而且**必须有界**：
                                        // 没有 viewer 时队列可能永远没人消费，无限等待
                                        // 同样会把控制 TCP 会话堵死。
                                        if control_priority(&event) == ControlPriority::Critical {
                                            match tokio::time::timeout(
                                                std::time::Duration::from_secs(2),
                                                control_event_tx.send(event),
                                            )
                                            .await
                                            {
                                                Ok(Ok(())) => {}
                                                Ok(Err(_)) => break,
                                                // 2s 内没有消费者腾位：丢弃该事件，
                                                // **绝不**把读取循环无限堵住。
                                                Err(_) => {}
                                            }
                                        }
                                    }
                                    Err(TrySendError::Closed(_)) => break,
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        let (video_tx, video_rx) = mpsc::channel::<VideoEvent>(VIDEO_QUEUE_CAPACITY);
        tokio::spawn(async move {
            let mut video = video;
            let mut dropped: u64 = 0;
            loop {
                tokio::select! {
                    _ = video_tx.closed() => break,
                    result = read_video(&mut video) => {
                        match result {
                            Ok((header, payload)) => {
                                let packet = frame_packet(&header, &payload);
                                // **视频是实时数据：消费者慢时丢帧，绝不 await。**
                                // 阻塞在这里会把背压传回 TCP 代理会话，最终填满
                                // `ProxyBridge` 的暂存区并触发全局入站闸门，
                                // 连带其他 Peer/会话一起停摆（文件通道握手超时）。
                                match video_tx.try_send(VideoEvent::Packet(packet)) {
                                    Ok(()) => {}
                                    Err(TrySendError::Full(_)) => {
                                        dropped += 1;
                                        if dropped % VIDEO_DROP_LOG_EVERY == 1 {
                                            tracing::debug!(
                                                dropped,
                                                "视频消费者过慢，丢帧（不反压读取循环）"
                                            );
                                        }
                                    }
                                    Err(TrySendError::Closed(_)) => break,
                                }
                            }
                            Err(error) => {
                                // 终止事件同样不能 await 一个可能永远没人消费的队列；
                                // 发送端全部 drop 后，接收侧 `recv()` 返回 `None`，
                                // 网关会按“通道已关闭”处理。
                                let _ = video_tx.try_send(VideoEvent::Error(format!(
                                    "视频通道中断: {error:#}"
                                )));
                                let _ = video_tx.try_send(VideoEvent::Closed);
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            info,
            control_tx,
            control_rx,
            video_rx,
            audio_rx,
            file: FileClient::new(file),
        })
    }

    /// Open only the file channel (used by the transfer window and benchmarks).
    pub async fn connect_file(addr: SocketAddr, password: &str) -> Result<FileClient> {
        let (file, _) = open_channel(addr, password, Channel::File).await?;
        Ok(FileClient::new(file))
    }

    pub fn send(&self, event: ControlEvent) -> Result<()> {
        match self.control_tx.try_send(event) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                Err(anyhow::anyhow!("控制通道拥塞（上行队列已满）"))
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(anyhow::anyhow!("控制通道已关闭")),
        }
    }
}

async fn open_channel(
    addr: SocketAddr,
    password: &str,
    channel: Channel,
) -> Result<(TcpStream, HelloAck)> {
    let mut stream = TcpStream::connect(addr)
        .await
        .with_context(|| format!("连接远程桌面通道 {channel:?} 失败: {addr}"))?;
    stream.set_nodelay(true).ok();
    let ack = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        write_json(&mut stream, &Hello::new(password, channel)).await?;
        read_json::<_, HelloAck>(&mut stream).await
    })
    .await
    .map_err(|_| anyhow::anyhow!("远程桌面通道 {channel:?} 握手超时"))??;
    if !ack.ok {
        anyhow::bail!("远程桌面握手失败: {}", ack.message);
    }
    Ok((stream, ack))
}

fn frame_packet(header: &VideoHeader, payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(crate::protocol::VIDEO_HEADER_LEN + payload.len());
    let mut head = header.encode();
    head[20..24].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    packet.extend_from_slice(&head);
    packet.extend_from_slice(payload);
    packet
}

fn audio_packet(header: &AudioHeader, payload: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(crate::protocol::AUDIO_HEADER_LEN + payload.len());
    let mut head = header.encode();
    head[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    packet.extend_from_slice(&head);
    packet.extend_from_slice(payload);
    packet
}

/// JSON RPC client for the file channel.
pub struct FileClient {
    stream: TcpStream,
}

impl FileClient {
    fn new(stream: TcpStream) -> Self {
        Self { stream }
    }

    /// Open a dedicated file connection through a local access port.
    pub async fn connect(addr: SocketAddr, password: &str) -> Result<Self> {
        let (stream, _) = open_channel(addr, password, Channel::File).await?;
        Ok(Self::new(stream))
    }

    /// Queue one request without waiting for its response.
    pub async fn send(&mut self, request: &FileRequest) -> Result<()> {
        write_json(&mut self.stream, request).await?;
        Ok(())
    }

    /// Read the next response (responses arrive in request order).
    pub async fn recv(&mut self) -> Result<FileResponse> {
        read_json(&mut self.stream).await
    }

    pub async fn request(&mut self, request: FileRequest) -> Result<FileResponse> {
        self.send(&request).await?;
        self.recv().await
    }

    /// Read a file in chunks and return the complete bytes.
    pub async fn read_all(&mut self, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut offset = 0u64;
        loop {
            let response = self
                .request(FileRequest::Read {
                    path: path.to_owned(),
                    offset,
                    len: crate::file::MAX_FILE_CHUNK,
                })
                .await?;
            match response {
                FileResponse::Chunk { data, eof, .. } => {
                    let chunk = base64_decode(&data)?;
                    out.extend_from_slice(&chunk);
                    if out.len() as u64 > max_bytes {
                        anyhow::bail!("文件超过允许的大小");
                    }
                    offset = out.len() as u64;
                    if eof {
                        break;
                    }
                }
                FileResponse::Error { message } => anyhow::bail!("{message}"),
                other => anyhow::bail!("读取文件时收到异常应答: {other:?}"),
            }
        }
        Ok(out)
    }
}

fn base64_decode(data: &str) -> Result<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    B64.decode(data).context("文件分块不是合法 base64")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{read_json, write_video, Channel, CodecId, Hello, VideoHeader};
    use std::time::Duration;
    use tokio::net::TcpListener;

    fn ok_ack() -> HelloAck {
        HelloAck {
            ok: true,
            message: String::new(),
            width: 640,
            height: 480,
            codec: CodecId::Jpeg,
            fps: 15,
            codecs: vec![CodecId::Jpeg],
            displays: Vec::new(),
            windows: Vec::new(),
            cameras: Vec::new(),
            whiteboard: Vec::new(),
            whiteboard_visible: false,
            source: Default::default(),
            audio: false,
            audio_sample_rate: 0,
            audio_channels: 0,
            quality: 70,
            max_width: 1280,
        }
    }

    /// 回归（RDP 文件通道在 relay-only 下握手超时）：
    /// 没有任何消费者读取 `video_rx` 时，视频读取循环必须继续把 TCP 通道读空，
    /// 而不是在几帧之后阻塞。旧实现阻塞后会反压视频 TCP 代理会话，填满
    /// `ProxyBridge` 的暂存区（4 MiB 高水位），进而关闭**全局**入站闸门，
    /// 让同一客户端上所有 Peer/会话（包括文件通道握手）一起停摆。
    #[tokio::test]
    async fn video_reader_never_blocks_when_consumer_is_absent() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        const FRAMES: usize = 512;
        const PAYLOAD: usize = 64 * 1024;
        let (written_tx, mut written_rx) = mpsc::channel::<usize>(1);

        tokio::spawn(async move {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await?;
                let tx = written_tx.clone();
                tokio::spawn(async move {
                    let hello: Hello = read_json(&mut socket).await?;
                    write_json(&mut socket, &ok_ack()).await?;
                    if hello.channel == Channel::Video {
                        let payload = vec![0x5a_u8; PAYLOAD];
                        for seq in 0..FRAMES {
                            let header = VideoHeader {
                                codec: CodecId::Jpeg,
                                keyframe: seq % 30 == 0,
                                sequence: seq as u32,
                                width: 640,
                                height: 480,
                                payload_len: PAYLOAD as u32,
                            };
                            write_video(&mut socket, &header, &payload).await?;
                        }
                        let _ = tx.send(FRAMES * PAYLOAD).await;
                    }
                    // 保持连接，直到客户端被丢弃。
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    anyhow::Ok(())
                });
            }
            anyhow::Ok(())
        });

        let client = RdpClient::connect(addr, "pw").await?;
        // 故意不读 `client.video_rx`：模拟网关没有 WebSocket viewer 的情形。
        let written = tokio::time::timeout(Duration::from_secs(5), written_rx.recv())
            .await
            .expect("视频读取循环被消费者阻塞：5s 内没有读完 32 MiB")
            .expect("写帧任务提前结束");
        assert_eq!(written, FRAMES * PAYLOAD);
        drop(client);
        Ok(())
    }

    #[test]
    fn control_priority_marks_cursor_and_pong_as_lossy() {
        use crate::protocol::{control_priority, ControlPriority, ControlServerEvent};

        assert_eq!(
            control_priority(&ControlServerEvent::Pong { timestamp: 0 }),
            ControlPriority::Lossy
        );
        assert_eq!(
            control_priority(&ControlServerEvent::CursorShape {
                cursor: Some("default".to_owned()),
                image: None,
            }),
            ControlPriority::Lossy
        );
        assert_eq!(
            control_priority(&ControlServerEvent::ClipboardText {
                text: "x".to_owned(),
            }),
            ControlPriority::Critical
        );
    }
}
