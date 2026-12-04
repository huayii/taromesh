//! Controller-side RDP channels.

use std::net::SocketAddr;

use anyhow::{Context, Result};
use tokio::{net::TcpStream, sync::mpsc};

use crate::protocol::{
    read_audio, read_json, read_video, write_json, AudioHeader, Channel, ControlEvent,
    ControlServerEvent, FileRequest, FileResponse, Hello, HelloAck, VideoHeader,
};

/// 控制上行的队列容量（条）。
const CONTROL_OUT_CAPACITY: usize = 512;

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
                                if control_event_tx.send(event).await.is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        let (video_tx, video_rx) = mpsc::channel::<VideoEvent>(4);
        tokio::spawn(async move {
            let mut video = video;
            loop {
                tokio::select! {
                    _ = video_tx.closed() => break,
                    result = read_video(&mut video) => {
                        match result {
                            Ok((header, payload)) => {
                                let packet = frame_packet(&header, &payload);
                                if video_tx.send(VideoEvent::Packet(packet)).await.is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = video_tx
                                    .send(VideoEvent::Error(format!("视频通道中断: {error:#}")))
                                    .await;
                                let _ = video_tx.send(VideoEvent::Closed).await;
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
