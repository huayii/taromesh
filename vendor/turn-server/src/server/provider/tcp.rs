use std::{future::Future, net::SocketAddr, pin::Pin, task::Poll, time::Duration};

#[cfg(feature = "ssl")]
use std::sync::Arc;

use anyhow::{Result, anyhow};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::{TcpListener, TcpStream},
};

#[cfg(feature = "ssl")]
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
    server::TlsStream,
};

use crate::{
    Service,
    codec::Decoder,
    server::{
        Switch,
        buffer::Buffer,
        provider::{ProviderServer, ProviderStream, ServerOptions},
    },
    service::{Transport, session::Identifier},
    statistics::{Stats, Statistics},
};

pub enum MaybeSslStream {
    Base(TcpStream),
    #[cfg(feature = "ssl")]
    Ssl(TlsStream<TcpStream>),
}

/// 允许 `tokio::io::split` 把连接拆成独立的读/写两半，读任务与写任务
/// 互不阻塞。这是消除 TURN/TCP 队头阻塞死锁的关键：业务数据写满发送
/// 缓冲只会阻塞写任务，读任务仍能收 STUN consent 请求。
impl AsyncRead for MaybeSslStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Base(stream) => Pin::new(stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeSslStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Base(stream) => Pin::new(stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => Pin::new(stream).poll_flush(cx),
            Self::Base(stream) => Pin::new(stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Base(stream) => Pin::new(stream).poll_shutdown(cx),
        }
    }
}

impl ProviderStream for MaybeSslStream {
    async fn read(&mut self) -> Result<Buffer> {
        match self {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => read_frame(stream).await,
            Self::Base(stream) => read_frame(stream).await,
        }
    }

    async fn write(&mut self, buffer: &[u8]) -> Result<()> {
        match self {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => stream.write_all(buffer).await?,
            Self::Base(stream) => stream.write_all(buffer).await?,
        }

        Ok(())
    }

    async fn close(&mut self) {
        match self {
            #[cfg(feature = "ssl")]
            Self::Ssl(stream) => {
                let _ = stream.shutdown().await;
            }
            Self::Base(stream) => {
                let _ = stream.shutdown().await;
            }
        }
    }
}

/// 从任意 `AsyncRead` 读出一条完整 TURN/TCP 帧（STUN 或 ChannelData）。
///
/// 抽成自由函数，供拆分的读任务复用（`tokio::io::split` 的读半只实现
/// `AsyncRead`，不实现 `ProviderStream`）。
async fn read_frame<S>(stream: &mut S) -> Result<Buffer>
where
    S: AsyncRead + Unpin,
{
    let mut buffer = Buffer::new();

    unsafe {
        buffer.set_len(4);
    }

    if stream.read_exact(&mut buffer[..4]).await? < 4 {
        return Err(anyhow!("failed to read the first 4 bytes of the message"));
    }

    let size = Decoder::message_size(&buffer[..4], true)?;

    // The buffer is resized to the actual size of the message, which is determined by the first 4 bytes of the message.
    if size > Buffer::MAX_MESSAGE_SIZE {
        return Err(anyhow!(
            "message size {} exceeds the maximum allowed size",
            size
        ));
    }

    // SAFETY: The buffer is initialized with zeroes and the length is set to
    // the actual size of the message, which is determined by the first 4
    // bytes of the message.
    //
    // The buffer is not used until it is fully initialized, so it is safe to
    // set the length after reading the message.
    unsafe {
        buffer.set_len(size);
    }

    // Read the rest of the message based on the size determined by the first 4 bytes.
    if stream.read_exact(&mut buffer[4..size]).await? < size - 4 {
        return Err(anyhow!("failed to read the full message"));
    }

    Ok(buffer)
}

/// 判断一条待写出的帧是否属于「必须优先」的控制帧。
///
/// - 服务器发往客户端的 STUN 事务响应（Allocate / CreatePermission /
///   ChannelBind / Refresh / Binding 等）——必须尽快送达；
/// - 经中继转发、包在 ChannelData 里的 STUN Binding（ICE consent）与
///   DTLS 握手/告警——同样必须优先，否则 ICE 会把配对判失败；
/// - 其余（ChannelData 包裹的业务数据、STUN Data Indication、DTLS 应用
///   数据）走业务队列。
fn frame_is_control(bytes: &[u8]) -> bool {
    if bytes.len() >= 4 {
        let flag = bytes[0] >> 6;
        if matches!(flag, 1 | 2) {
            let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
            if bytes.len() >= 4 + len {
                return payload_is_control(&bytes[4..4 + len]);
            }
            return false;
        }
    }
    if bytes.len() >= 20 && bytes[4..8] == [0x21, 0x12, 0xA4, 0x42] {
        // STUN 报文：Data Indication(0x0017) / Send Indication(0x0016)
        // 承载业务数据，其余（请求/响应）都算控制。
        let typ = u16::from_be_bytes([bytes[0], bytes[1]]);
        return typ != 0x0017 && typ != 0x0016;
    }
    // DTLS 1.2 控制记录：ChangeCipherSpec(20) / Alert(21) / Handshake(22)。
    bytes.len() >= 13 && matches!(bytes[0], 20..=22) && bytes[1] == 0xFE
}

/// 内层应用载荷是否为 STUN / DTLS 控制报文。
fn payload_is_control(data: &[u8]) -> bool {
    if data.len() >= 20 && data[4..8] == [0x21, 0x12, 0xA4, 0x42] {
        return true;
    }
    data.len() >= 13 && matches!(data[0], 20..=22) && data[1] == 0xFE
}

#[cfg(test)]
mod tests {
    use super::{frame_is_control, payload_is_control};

    fn stun(typ: u16, len: usize) -> Vec<u8> {
        let mut message = vec![0u8; len.max(20)];
        message[0..2].copy_from_slice(&typ.to_be_bytes());
        message[2..4].copy_from_slice(&((len.saturating_sub(20)) as u16).to_be_bytes());
        message[4..8].copy_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
        message
    }

    fn channel_data(channel: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&channel.to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        frame.extend_from_slice(payload);
        while frame.len() % 4 != 0 {
            frame.push(0);
        }
        frame
    }

    /// 属性测试：STUN 请求/响应（除 Send/Data Indication）与 DTLS 握手必须
    /// 走控制队列；Data/Send Indication、DTLS 应用数据、ChannelData 包裹的
    /// 业务数据必须走业务队列。
    #[test]
    fn property_frame_classification() {
        for typ in [
            0x0001u16, // Binding Request
            0x0101,    // Binding Response
            0x0003,    // Allocate Request
            0x0103,    // Allocate Response
            0x0008,    // CreatePermission Request
            0x0108,    // CreatePermission Response
            0x0004,    // Refresh Request
            0x0104,    // Refresh Response
        ] {
            assert!(frame_is_control(&stun(typ, 20)), "STUN {typ:#06x} 应为控制");
        }
        for typ in [0x0016u16, 0x0017] {
            assert!(
                !frame_is_control(&stun(typ, 20)),
                "STUN {typ:#06x} 属业务"
            );
        }
        for content_type in [20u8, 21, 22] {
            let mut dtls = vec![0u8; 16];
            dtls[0] = content_type;
            dtls[1] = 0xFE;
            assert!(frame_is_control(&dtls), "DTLS {content_type} 应为控制");
        }
        let mut app = vec![0u8; 16];
        app[0] = 23;
        app[1] = 0xFE;
        assert!(!frame_is_control(&app), "DTLS 应用数据属业务");

        // ChannelData 包裹的 consent 走控制，包裹的业务走业务。
        let consent = stun(0x0001, 20);
        assert!(frame_is_control(&channel_data(0x4000, &consent)));
        assert!(!frame_is_control(&channel_data(0x4000, b"application-data")));
        let mut handshake = vec![0u8; 16];
        handshake[0] = 22;
        handshake[1] = 0xFE;
        assert!(frame_is_control(&channel_data(0x4001, &handshake)));

        // 内层分类与独立判断一致。
        assert!(payload_is_control(&consent));
        assert!(!payload_is_control(b"application-data"));
    }
}

pub struct TcpServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    #[cfg(feature = "ssl")]
    acceptor: Option<TlsAcceptor>,
}

impl ProviderServer for TcpServer {
    type Stream = MaybeSslStream;

    async fn bind(options: &ServerOptions) -> Result<Self> {
        #[cfg(feature = "ssl")]
        let acceptor = if let Some(ssl) = &options.ssl {
            Some(TlsAcceptor::from(Arc::new(
                ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        CertificateDer::pem_file_iter(ssl.certificate_chain.clone())?
                            .collect::<Result<Vec<_>, _>>()?,
                        PrivateKeyDer::from_pem_file(ssl.private_key.clone())?,
                    )?,
            )))
        } else {
            None
        };

        let listener = TcpListener::bind(options.listen).await?;
        let local_addr = listener.local_addr()?;

        Ok(Self {
            listener,
            local_addr,
            #[cfg(feature = "ssl")]
            acceptor,
        })
    }

    async fn accept(&mut self) -> Result<Poll<(Self::Stream, SocketAddr)>> {
        let (socket, addr) = self.listener.accept().await?;

        // Disable the Nagle algorithm.
        // because to maintain real-time, any received data should be processed
        // as soon as possible.
        if let Err(e) = socket.set_nodelay(true) {
            log::warn!("tls socket set nodelay failed!: addr={addr}, err={e}");
        }

        #[cfg(feature = "ssl")]
        if let Some(ref acceptor) = self.acceptor {
            return Ok(if let Ok(socket) = acceptor.accept(socket).await {
                Poll::Ready((MaybeSslStream::Ssl(socket), addr))
            } else {
                Poll::Pending
            });
        }

        Ok(Poll::Ready((MaybeSslStream::Base(socket), addr)))
    }

    fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.local_addr)
    }

    /// TURN/TCP 专用启动循环：读、写拆成两个独立任务。
    ///
    /// 关键点：**写任务与读任务分离**。业务数据写满 TCP 发送缓冲时只会
    /// 阻塞写任务；读任务仍持续读取并处理 STUN consent 请求，其响应经
    /// 控制队列（优先）插到业务帧之前写出。若沿用默认实现（同一任务里
    /// 先读再 `write_all().await`），业务写阻塞会连带卡住读循环，两端互相
    /// 等对方读，形成循环死锁——ICE 配对因此被判失败、会话反复重建。
    ///
    /// 写出分两条队列：
    /// - 控制帧（STUN 响应、ChannelData 内的 consent/DTLS 握手）：无界小队列，
    ///   由 `biased select!` 优先消费，保证必达；
    /// - 业务帧（ChannelData 业务数据、Data Indication）：有界队列，满则丢弃，
    ///   由上层重传兜底，绝不反压读任务。
    fn start(
        options: ServerOptions,
        service: Service,
        statistics: Statistics,
        switch: Switch,
    ) -> impl Future<Output = Result<()>> + Send {
        let transport = options.transport;
        let idle_timeout = options.idle_timeout as u64;

        async move {
            let mut listener = Self::bind(&options).await?;
            let local_addr = listener.local_addr()?;

            log::info!(
                "server listening: listen={}, external={}, local addr={local_addr}, transport={transport:?}",
                options.listen,
                options.external,
            );

            while let Ok(poll) = listener.accept().await {
                let Poll::Ready((socket, address)) = poll else {
                    continue;
                };

                let id = Identifier {
                    source: address,
                    interface: local_addr,
                    external: options.external,
                    transport: options.transport,
                };

                let router = service.make_router(id);
                let receiver = switch.get_receiver(id);
                let reporter = statistics.get_reporter(transport);

                let service = service.clone();
                let switch = switch.clone();

                tokio::spawn(async move {
                    let (read_half, write_half) = tokio::io::split(socket);
                    // 控制队列用无界通道：控制帧体量小、数量少，绝不因业务
                    // 洪峰而丢；业务队列有界，满则丢。
                    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel::<Buffer>();
                    let (bulk_tx, bulk_rx) = tokio::sync::mpsc::channel::<Buffer>(1024);

                    let writer = tokio::spawn(connection_writer(
                        write_half,
                        control_rx,
                        bulk_rx,
                        reporter.clone(),
                        id,
                    ));
                    let forwarder = tokio::spawn(connection_forwarder(
                        receiver,
                        control_tx.clone(),
                        bulk_tx.clone(),
                    ));
                    let reader = tokio::spawn(connection_reader(
                        read_half,
                        router,
                        switch.clone(),
                        control_tx,
                        bulk_tx,
                        reporter,
                        id,
                        idle_timeout,
                    ));

                    // 读任务结束（EOF / 写任务退出导致控制队列关闭）即代表
                    // 连接终止，随后停掉写任务与中继任务。
                    let _ = reader.await;
                    forwarder.abort();
                    writer.abort();

                    // 连接关闭：主动走一次会话刷新，避免对端未经关闭流程就
                    // 断开；随后清理路由表。
                    service.get_session_manager().refresh(&id, 0);
                    switch.remove(&id);

                    log::info!(
                        "socket disconnect: addr={address:?}, interface={local_addr:?}, transport={transport:?}"
                    );
                });
            }

            log::error!("server shutdown: interface={local_addr:?}, transport={transport:?}");

            Ok(())
        }
    }
}

/// 连接读任务：持续读帧、路由，并把要写回的帧按控制/业务分流。
///
/// `read_frame` **不放进 `select!`**：它内部是多次 `read_exact`，被其它
/// 分支取消会丢失半帧。这里只在独立的 `tokio::spawn` 里顺序调用它；中继
/// 回来的帧由 `connection_forwarder` 单独消费，两者都写入同一对队列。
async fn connection_reader<R>(
    mut read_half: R,
    mut router: crate::service::routing::Router<crate::handler::Handler>,
    switch: crate::server::Switch,
    control_tx: tokio::sync::mpsc::UnboundedSender<Buffer>,
    bulk_tx: tokio::sync::mpsc::Sender<Buffer>,
    reporter: crate::statistics::StatisticsReporter,
    id: Identifier,
    idle_timeout: u64,
) where
    R: AsyncRead + Unpin,
{
    // 读帧不能和定时器一起放进 `select!`：`read_frame` 内部是多次
    // `read_exact`，被取消会丢半帧。这里改用「每帧一个超时」，只在整帧
    // 读取超过空闲上限时才取消（此时连接已判定空闲，丢半帧无所谓）。
    let idle = Duration::from_secs(idle_timeout.max(1));
    loop {
        let result = tokio::time::timeout(idle, read_frame(&mut read_half)).await;
        let buffer = match result {
            // 空闲超时 / EOF / 读错误：结束连接。
            Err(_) | Ok(Err(_)) => break,
            Ok(Ok(buffer)) => buffer,
        };

        let mut response_buffer = Buffer::new();
        if let Ok(Some(res)) = router.route(&buffer, &mut response_buffer).await {
            if let Some(relay) = res.relay {
                // ChannelData 转发到 TCP 时必须补齐到 4 字节对齐。
                if relay.transport == Transport::Tcp && res.method.is_none() {
                    let pad = response_buffer.len() % 4;
                    if pad > 0 {
                        response_buffer.extend_from_slice(&[0u8; 8][..(4 - pad)]);
                    }
                }
                switch.send(&relay, response_buffer);
            } else {
                // STUN 事务响应属于控制帧，优先写出。
                let control = frame_is_control(&response_buffer);
                let queued = if control {
                    control_tx.send(response_buffer).is_ok()
                } else {
                    bulk_tx.try_send(response_buffer).is_ok()
                };
                // 控制队列关闭 = 写任务已退出，结束读循环。
                if control && !queued {
                    break;
                }
                reporter.send(&id, &[Stats::SendPkts(1)]);
                if let Some(method) = res.method && method.is_error() {
                    reporter.send(&id, &[Stats::ErrorPkts(1)]);
                }
            }
        }
    }
}

/// 业务帧是否是 **DTLS 应用数据**（SCTP over DTLS，可靠传输）。
///
/// TCP/TLS 写队列满时不能像 UDP 代理那样丢弃：SCTP 会把丢包当拥塞，
/// 快速重传 + cwnd 塌缩，中继发布/RDP 文件通道会掉到几百 KB/s。
fn is_reliable_dtls_record(bytes: &[u8]) -> bool {
    let inner = if bytes.len() >= 4 && matches!(bytes[0] >> 6, 1 | 2) {
        let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        if bytes.len() < 4 + len {
            return false;
        }
        &bytes[4..4 + len]
    } else {
        bytes
    };
    inner.len() >= 13 && inner[0] == 0x17 && inner[1] == 0xFE
}

/// 中继回帧任务：把 `Switch` 转给本连接的帧按控制/业务分流写出。
///
/// 独立于读任务，因此即使读任务正阻塞在 `read_frame` 上，中继回来的帧
/// 也能及时写出；`biased` 由写任务统一处理优先级。
async fn connection_forwarder(
    mut receiver: tokio::sync::mpsc::Receiver<Buffer>,
    control_tx: tokio::sync::mpsc::UnboundedSender<Buffer>,
    bulk_tx: tokio::sync::mpsc::Sender<Buffer>,
) {
    while let Some(bytes) = receiver.recv().await {
        let reliable = is_reliable_dtls_record(&bytes);
        let queued = if frame_is_control(&bytes) {
            control_tx.send(bytes).is_ok()
        } else if reliable {
            // 可靠帧背压：写任务独立，等待队列空位不会阻塞 TURN 读任务。
            bulk_tx.send(bytes).await.is_ok()
        } else {
            bulk_tx.try_send(bytes).is_ok()
        };
        if !queued && control_tx.is_closed() {
            return;
        }
    }
}

/// 连接写任务：`biased select!` 让控制帧永远优先于业务帧写出。
async fn connection_writer<W>(
    mut write_half: W,
    mut control_rx: tokio::sync::mpsc::UnboundedReceiver<Buffer>,
    mut bulk_rx: tokio::sync::mpsc::Receiver<Buffer>,
    reporter: crate::statistics::StatisticsReporter,
    id: Identifier,
) where
    W: AsyncWrite + Unpin,
{
    // 每轮连续写多少业务帧后回头让控制帧插队。
    const BULK_BURST: usize = 32;
    loop {
        tokio::select! {
            biased;
            packet = control_rx.recv() => {
                let Some(packet) = packet else { return; };
                if write_half.write_all(&packet).await.is_err() {
                    return;
                }
                let _ = write_half.flush().await;
                reporter.send(&id, &[Stats::SendBytes(packet.len())]);
            }
            packet = bulk_rx.recv() => {
                let Some(packet) = packet else {
                    // 业务端关闭：继续把控制端读完再退出。
                    while let Some(packet) = control_rx.recv().await {
                        if write_half.write_all(&packet).await.is_err() {
                            return;
                        }
                        let _ = write_half.flush().await;
                        reporter.send(&id, &[Stats::SendBytes(packet.len())]);
                    }
                    return;
                };
                if write_half.write_all(&packet).await.is_err() {
                    return;
                }
                let mut sent = packet.len();
                for _ in 1..BULK_BURST {
                    match bulk_rx.try_recv() {
                        Ok(next) => {
                            if write_half.write_all(&next).await.is_err() {
                                return;
                            }
                            sent += next.len();
                        }
                        Err(_) => break,
                    }
                }
                let _ = write_half.flush().await;
                reporter.send(&id, &[Stats::SendBytes(sent)]);
            }
        }
    }

    /// 回归：DTLS 应用数据（SCTP over DTLS）必须被判为可靠帧。
    #[test]
    fn property_reliable_dtls_application_data() {
        let mut app = vec![0u8; 32];
        app[0] = 0x17;
        app[1] = 0xFE;
        app[2] = 0xFD;
        assert!(super::is_reliable_dtls_record(&app));
        assert!(super::is_reliable_dtls_record(&channel_data(0x4000, &app)));
        let mut handshake = vec![0u8; 16];
        handshake[0] = 22;
        handshake[1] = 0xFE;
        assert!(!super::is_reliable_dtls_record(&handshake));
        assert!(!super::is_reliable_dtls_record(b"hello world"));
    }
}
