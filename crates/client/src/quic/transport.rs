//! QUIC 数据面：连接管理。

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use bytes::Bytes;
use quinn::{Connection, ConnectionError, Endpoint, RecvStream, SendStream};

use super::config::QuicConfig;

/// 端点配置：**关闭 QUIC 固定位 greasing（RFC 9287）**。
fn endpoint_config() -> quinn::EndpointConfig {
    let mut config = quinn::EndpointConfig::default();
    config.grease_quic_bit(false);
    config
}

/// 一条到对端的 QUIC 连接。
pub struct QuicLink {
    connection: Connection,
    config: Arc<QuicConfig>,
    peer: String,
    /// 本端实际使用的远端地址。连接迁移后它会变，诊断要用。
    remote: SocketAddr,
    bytes_sent: u64,
    bytes_recv: u64,
    /// DATAGRAM 收发是否已协商成功。`None` 表示还没探测到。
    datagram_ok: Option<bool>,
}

impl QuicLink {
    pub fn new(
        connection: Connection,
        config: Arc<QuicConfig>,
        peer: impl Into<String>,
        remote: SocketAddr,
    ) -> Self {
        Self {
            datagram_ok: Some(connection.max_datagram_size().is_some()),
            connection,
            config,
            peer: peer.into(),
            remote,
            bytes_sent: 0,
            bytes_recv: 0,
        }
    }

    pub fn peer(&self) -> &str {
        &self.peer
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    pub fn remote_addr(&self) -> SocketAddr {
        self.remote
    }

    pub fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }

    pub fn bytes_recv(&self) -> u64 {
        self.bytes_recv
    }

    /// DATAGRAM 是否可用（RFC 9221 协商结果）。
    pub fn datagram_ready(&self) -> bool {
        self.datagram_ok.unwrap_or(false)
    }

    /// 诊断用：BBR 与 Reno 的差异全在这里。QUIC 的 RTT / 丢包率指标也要看，
    pub fn throughput_bps(&self) -> f64 {
        let s = self.connection.stats();
        s.path.sent_packets as f64 * 1200.0 / s.path.rtt.max(Duration::from_millis(1)).as_secs_f64()
    }

    /// **开**一条新的双向流，用于本端主动发起的会话。
    pub async fn open_stream(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        self.connection.open_bi().await
    }

    /// **接受**对端开出的下一条双向流，与 [`Self::open_stream`] 配对。
    pub async fn accept_stream(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        self.connection.accept_bi().await
    }

    /// 开一条**单向**流（本端只写）。QUIC 控制流用它：不占双向流的返回通道。
    pub async fn open_uni(&self) -> Result<SendStream, ConnectionError> {
        self.connection.open_uni().await
    }

    /// 接受对端开出的下一条单向流（本端只读）。
    pub async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
        self.connection.accept_uni().await
    }

    /// 读取一个 QUIC DATAGRAM（UDP 业务）。
    pub async fn read_datagram(&self) -> Result<Bytes, ConnectionError> {
        self.connection.read_datagram().await
    }

    /// 发送一个 DATAGRAM（UDP 业务）。
    pub fn send_datagram(&self, payload: &[u8]) -> Result<(), QuicDatagramError> {
        // `max_datagram_size()` 是协商结果：`None` 表示对端没开 DATAGRAM。
        if self.connection.max_datagram_size().is_none() {
            return Err(QuicDatagramError::Unsupported);
        }
        // 立即返回：缓冲满直接失败，不排队。与 UDP socket 语义一致，
        self.connection
            .send_datagram(Bytes::copy_from_slice(payload))
            .map_err(|error| match error {
                quinn::SendDatagramError::UnsupportedByPeer
                | quinn::SendDatagramError::Disabled => QuicDatagramError::Unsupported,
                quinn::SendDatagramError::TooLarge => QuicDatagramError::TooLarge,
                quinn::SendDatagramError::ConnectionLost(_) => QuicDatagramError::ConnectionLost,
            })?;
        Ok(())
    }

    /// 当前路径上单个 DATAGRAM 的最大可发字节数（含 QUIC 帧头开销）。
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.connection.max_datagram_size()
    }

    /// 阻塞直到 DATAGRAM 发送成功（缓冲腾出空间）。
    pub async fn send_datagram_wait(&self, payload: &[u8]) -> Result<(), QuicDatagramError> {
        self.connection
            .send_datagram_wait(Bytes::copy_from_slice(payload))
            .await
            .map_err(|_| QuicDatagramError::TooLarge)
    }

    /// 显式关闭，给出应用层错误码。
    pub fn close(&self, code: u32, reason: &str) {
        self.connection.close(code.into(), reason.as_bytes());
    }

    pub fn config(&self) -> &QuicConfig {
        &self.config
    }
}

/// DATAGRAM 发送失败。
#[derive(Debug)]
pub enum QuicDatagramError {
    /// 对端未协商 DATAGRAM。需要降级到独立 unreliable 流，或提示不支持。
    Unsupported,
    /// 超过 `datagram_send_buffer` / 对端接收窗口。
    TooLarge,
    /// 连接已断开。
    ConnectionLost,
}

impl std::error::Error for QuicDatagramError {}

impl std::fmt::Display for QuicDatagramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("对端未协商 DATAGRAM"),
            Self::TooLarge => f.write_str("DATAGRAM 超过发送缓冲"),
            Self::ConnectionLost => f.write_str("QUIC 连接已断开"),
        }
    }
}

/// QUIC 端点：管理 socket 与连接。
#[derive(Clone)]
pub struct QuicEndpoint {
    endpoint: Endpoint,
    config: Arc<QuicConfig>,
}

// `Endpoint` 内部是 `Arc`，克隆廉价。`Clone` 让调用方既能把 endpoint 移进

/// 绑定一个**双栈** UDP socket：地址是 IPv6 时显式 `IPV6_V6ONLY=0`。
pub(crate) fn dual_stack_udp(addr: SocketAddr) -> std::io::Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        if let Err(error) = socket.set_only_v6(false) {
            // 不致命：仍能服务 IPv6 对端，只是 IPv4 拨号会失败——必须留痕。
            tracing::warn!(%error, "QUIC socket 无法设为双栈，IPv4 对端将连不进来");
        }
    }
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

impl QuicEndpoint {
    /// 绑定一个本地 socket 建立服务端端点。
    pub fn server(
        addr: SocketAddr,
        config: Arc<QuicConfig>,
        server_config: quinn::ServerConfig,
    ) -> Result<Self, QuicBuildError> {
        // **不能直接用 `quinn::Endpoint::server`**：它内部是
        let socket = dual_stack_udp(addr).map_err(QuicBuildError::Bind)?;
        let runtime = quinn::default_runtime().ok_or(QuicBuildError::NoRuntime)?;
        let endpoint = Endpoint::new(endpoint_config(), Some(server_config), socket, runtime)
            .map_err(QuicBuildError::Bind)?;
        Ok(Self { endpoint, config })
    }

    /// 客户端端点：绑定本地 socket 后可连接任意远端。
    pub fn client(
        addr: SocketAddr,
        config: Arc<QuicConfig>,
        client_config: quinn::ClientConfig,
    ) -> Result<Self, QuicBuildError> {
        let mut endpoint = Endpoint::client(addr).map_err(QuicBuildError::Bind)?;
        endpoint.set_default_client_config(client_config);
        Ok(Self { endpoint, config })
    }

    /// 用自定义 UDP socket 建服务端端点。
    pub fn server_with_socket(
        config: Arc<QuicConfig>,
        server_config: quinn::ServerConfig,
        socket: Arc<dyn quinn::AsyncUdpSocket>,
    ) -> Result<Self, QuicBuildError> {
        let runtime = quinn::default_runtime().ok_or(QuicBuildError::NoRuntime)?;
        let endpoint = quinn::Endpoint::new_with_abstract_socket(
            endpoint_config(),
            Some(server_config),
            socket,
            runtime,
        )
        .map_err(QuicBuildError::Bind)?;
        Ok(Self { endpoint, config })
    }

    /// 用自定义 UDP socket 建客户端端点。见 [`Self::server_with_socket`]。
    pub fn client_with_socket(
        config: Arc<QuicConfig>,
        client_config: quinn::ClientConfig,
        socket: Arc<dyn quinn::AsyncUdpSocket>,
    ) -> Result<Self, QuicBuildError> {
        let runtime = quinn::default_runtime().ok_or(QuicBuildError::NoRuntime)?;
        let mut endpoint =
            quinn::Endpoint::new_with_abstract_socket(endpoint_config(), None, socket, runtime)
                .map_err(QuicBuildError::Bind)?;
        endpoint.set_default_client_config(client_config);
        Ok(Self { endpoint, config })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, QuicBuildError> {
        self.endpoint.local_addr().map_err(QuicBuildError::Bind)
    }

    pub fn config(&self) -> &QuicConfig {
        &self.config
    }

    /// 接受一条入站连接并等握手完成。
    pub async fn accept(&self, peer: impl Into<String>) -> Result<QuicLink, QuicAcceptError> {
        let incoming = self
            .endpoint
            .accept()
            .await
            .ok_or(QuicAcceptError::Closed)?;
        let remote = incoming.remote_address();
        tracing::debug!(%remote, "QUIC 收到入站连接，等待握手完成");
        let remote = incoming.remote_address();
        let connection = incoming.await.map_err(QuicAcceptError::Handshake)?;
        Ok(QuicLink::new(connection, self.config.clone(), peer, remote))
    }

    /// 用**本端点自己的 socket** 连接指定远端（源端口 = 通告的监听端口）。
    pub async fn connect_with_config(
        &self,
        client_config: quinn::ClientConfig,
        peer: impl Into<String>,
        remote: SocketAddr,
    ) -> Result<QuicLink, QuicConnectError> {
        let peer = peer.into();
        let started = Instant::now();
        let connection = self
            .endpoint
            .connect_with(client_config, remote, "taromesh")
            .map_err(QuicConnectError::Spawn)?
            .await
            .map_err(QuicConnectError::Handshake)?;
        tracing::info!(
            %peer,
            %remote,
            handshake_ms = started.elapsed().as_millis() as u64,
            congestion = %self.config.congestion.as_str(),
            "QUIC 连接已建立"
        );
        Ok(QuicLink::new(connection, self.config.clone(), peer, remote))
    }

    /// 连接指定远端并等握手完成。
    pub async fn connect(
        &self,
        peer: impl Into<String>,
        remote: SocketAddr,
    ) -> Result<QuicLink, QuicConnectError> {
        let peer = peer.into();
        let started = Instant::now();
        let connection = self
            .endpoint
            .connect(remote, "taromesh")
            .map_err(QuicConnectError::Spawn)?
            .await
            .map_err(QuicConnectError::Handshake)?;
        tracing::info!(
            %peer,
            %remote,
            handshake_ms = started.elapsed().as_millis() as u64,
            congestion = %self.config.congestion.as_str(),
            "QUIC 连接已建立"
        );
        Ok(QuicLink::new(connection, self.config.clone(), peer, remote))
    }
    /// 关闭端点，等所有连接收尾。
    pub fn close(&self, code: u32, reason: &str) {
        self.endpoint.close(code.into(), reason.as_bytes());
    }
}

/// 端点构建失败。
#[derive(Debug)]
pub enum QuicBuildError {
    Bind(std::io::Error),
    /// 找不到可用的 async 运行时（quinn 的 `default_runtime` 返回 `None`）。
    NoRuntime,
    /// TLS 身份装配失败（生成自签证书、构造 rustls 配置）。
    Tls(String),
}

impl std::fmt::Display for QuicBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bind(e) => write!(f, "QUIC 端点绑定失败: {e}"),
            Self::NoRuntime => f.write_str("找不到可用的 async 运行时（需在 tokio 运行时内调用）"),
            Self::Tls(e) => write!(f, "QUIC TLS 身份装配失败: {e}"),
        }
    }
}

impl std::error::Error for QuicBuildError {}

/// 入站接受失败。
#[derive(Debug)]
pub enum QuicAcceptError {
    /// 端点已关闭。
    Closed,
    /// 握手失败（TLS、证书验证、ALPN 等）。这是**预期的**失败模式：
    Handshake(ConnectionError),
}

impl std::fmt::Display for QuicAcceptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => f.write_str("QUIC 端点已关闭"),
            Self::Handshake(e) => write!(f, "QUIC 握手失败: {e}"),
        }
    }
}

impl std::error::Error for QuicAcceptError {}

/// 出站连接失败。
#[derive(Debug)]
pub enum QuicConnectError {
    /// 无法为该地址创建连接（如地址非法）。
    Spawn(quinn::ConnectError),
    /// 握手失败 / 超时。
    Handshake(ConnectionError),
}

impl std::fmt::Display for QuicConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "无法创建 QUIC 连接: {e}"),
            Self::Handshake(e) => write!(f, "QUIC 连接握手失败: {e}"),
        }
    }
}

impl std::error::Error for QuicConnectError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// **回归（Windows QUIC 建连失败）**：`[::]` 监听 socket 必须能收到 IPv4。
    #[test]
    fn quic_listen_socket_accepts_ipv4() {
        let socket = dual_stack_udp("[::]:0".parse().expect("地址")).expect("绑定");
        let port = socket.local_addr().expect("local_addr").port();
        let client = std::net::UdpSocket::bind("127.0.0.1:0").expect("绑 IPv4");
        client
            .send_to(b"ping", ("127.0.0.1", port))
            .expect("发送 IPv4 报文");

        let mut buf = [0u8; 8];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            match socket.recv_from(&mut buf) {
                Ok((len, _)) => {
                    assert_eq!(&buf[..len], b"ping");
                    return;
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("IPv4 报文没有到达双栈监听 socket: {error}"),
            }
        }
    }
}
