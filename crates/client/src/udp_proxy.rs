//! 基于 Tokio 的 UDP 代理。

use portable_atomic::AtomicU64;
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

use common::UdpPacketHeader;
use tokio::{
    net::UdpSocket,
    sync::{mpsc, Mutex},
    task::JoinHandle,
    time::interval,
};
use tracing::{debug, info, warn};

use crate::bandwidth::{BandwidthTracker, ServiceKind};
use crate::proxy::{BandwidthSink, RouteTarget};

/// UDP over QUIC DATAGRAM 的紧凑头长度。
pub const UDP_DATAGRAM_HEADER_LEN: usize = 12;
pub const UDP_DATAGRAM_VERSION: u8 = 1;

/// 把 UDP 帧编码成 QUIC DATAGRAM 载荷；带 `service_id` 时返回 `None`
pub fn encode_udp_datagram(packet: &UdpPacketHeader) -> Option<Vec<u8>> {
    if packet.service_id.is_some() {
        return None;
    }
    let mut out = Vec::with_capacity(UDP_DATAGRAM_HEADER_LEN + packet.payload.len());
    out.push(UDP_DATAGRAM_VERSION);
    out.push(0);
    out.extend_from_slice(&packet.target_port.to_le_bytes());
    out.extend_from_slice(&packet.session_id.to_le_bytes());
    out.extend_from_slice(&packet.payload);
    Some(out)
}

/// 解码 QUIC DATAGRAM 载荷；版本/长度不合法返回 `None`。
pub fn decode_udp_datagram(bytes: &[u8]) -> Option<UdpPacketHeader> {
    if bytes.len() < UDP_DATAGRAM_HEADER_LEN || bytes[0] != UDP_DATAGRAM_VERSION {
        return None;
    }
    let target_port = u16::from_le_bytes([bytes[2], bytes[3]]);
    let session_id = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    Some(UdpPacketHeader {
        session_id,
        target_port,
        service_id: None,
        payload: bytes[UDP_DATAGRAM_HEADER_LEN..].to_vec(),
    })
}

/// 带路由目标的出站 UDP 报文：多路并发会话下，共享监听/目标组件产生的
#[derive(Debug, Clone)]
pub struct RoutedUdp {
    pub target: RouteTarget,
    pub packet: UdpPacketHeader,
}

const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_secs(1);
const UDP_BUFFER_SIZE: usize = 64 * 1024;

/// DataChannel 描述文本：会话建立日志要一并说明底层走的哪条通道。
type ChannelDesc = Arc<std::sync::RwLock<Option<String>>>;

fn new_channel_desc() -> ChannelDesc {
    Arc::new(std::sync::RwLock::new(None))
}

fn channel_desc_text(desc: &ChannelDesc) -> String {
    desc.read()
        .map(|guard| guard.clone())
        .unwrap_or_else(|poisoned| poisoned.into_inner().clone())
        .unwrap_or_else(|| "WebRTC DataChannel（建立中）".to_owned())
}

/// 一个本地 UDP 客户端的会话元数据。
#[derive(Debug)]
struct ListenerClient {
    session_id: u64,
    last_active: Instant,
}

/// 主动代理侧：监听本地 UDP，并把结果返回给对应的本地客户端。
pub struct UdpProxyListener {
    socket: UdpSocket,
    remote_target_port: u16,
    /// 被动服务（ToDesk 模式）访客入口：非空时每个报文携带该服务 ID，
    service_id: Option<String>,
    /// 带宽统计归属标签（阶段一）。语义同 [`crate::proxy::TcpProxyListener`]：
    bandwidth_tag: Option<(ServiceKind, String)>,
    /// 带宽统计器；关闭时 `record_*` 为空操作。
    bandwidth: Option<Arc<BandwidthTracker>>,
    outbound: mpsc::Sender<RoutedUdp>,
    /// 出站路由：监听器固定服务**一个**对端（访问入口指向托管 Peer、
    route: RouteTarget,
    next_session_id: AtomicU64,
    sessions: Arc<Mutex<HashMap<SocketAddr, ListenerClient>>>,
    channel_desc: ChannelDesc,
    /// 关闭信号：用户断开/删除组网时释放本地 UDP 端口。
    shutdown: Arc<tokio::sync::Notify>,
}

impl UdpProxyListener {
    /// 创建本地 UDP 监听器。
    pub async fn bind(
        bind_addr: impl tokio::net::ToSocketAddrs,
        remote_target_port: u16,
        outbound: mpsc::Sender<RoutedUdp>,
    ) -> io::Result<Self> {
        Ok(Self {
            socket: UdpSocket::bind(bind_addr).await?,
            remote_target_port,
            service_id: None,
            bandwidth_tag: None,
            bandwidth: None,
            outbound,
            route: RouteTarget::BySession,
            next_session_id: AtomicU64::new(1),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            channel_desc: new_channel_desc(),
            shutdown: Arc::new(tokio::sync::Notify::new()),
        })
    }

    /// 监听任务的关闭句柄（跨任务持有；`notify_one` 后 `run` 退出）。
    pub fn shutdown_handle(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shutdown)
    }

    /// 主循环在创建监听器后指定服务的对端；出站报文据此直接标
    pub fn set_route(&mut self, route: RouteTarget) {
        self.route = route;
    }

    /// 主循环入站分发时按发送方过滤：只有**服务该 Peer** 的监听器才可能
    pub fn route(&self) -> &RouteTarget {
        &self.route
    }

    /// 主循环在 UDP DataChannel 打开时写入通道描述；新建会话的日志
    pub fn set_channel_desc(&self, desc: String) {
        let mut guard = self
            .channel_desc
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(desc);
    }

    /// 通道描述尚未写入时才补写。服务入口通常创建于通道打开**之后**，
    pub fn set_channel_desc_if_unset(&self, desc: String) {
        {
            let guard = self
                .channel_desc
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_some() {
                return;
            }
        }
        let mut guard = self
            .channel_desc
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = Some(desc);
        }
    }

    /// 动态入口：绑定（可能为随机端口）后回填包头声明的目标端口。
    pub fn set_remote_target_port(&mut self, port: u16) {
        self.remote_target_port = port;
    }

    /// 访客入口：绑定到对端被动服务的本地代理报文携带该服务 ID。
    pub fn set_service_id(&mut self, service_id: Option<String>) {
        self.service_id = service_id;
    }

    /// 设置带宽统计归属（阶段一）。与
    pub fn set_bandwidth(
        &mut self,
        tracker: Option<Arc<BandwidthTracker>>,
        tag: Option<(ServiceKind, String)>,
    ) {
        self.bandwidth = tracker;
        self.bandwidth_tag = tag;
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// DataChannel 收到对端回包时，按 `session_id` 找回本地客户端并回写。
    pub async fn handle_datagram(&self, packet: UdpPacketHeader) -> io::Result<Option<usize>> {
        let now = Instant::now();
        let destination = {
            let mut sessions = self.sessions.lock().await;
            sessions
                .iter_mut()
                .find(|(_, client)| client.session_id == packet.session_id)
                .map(|(addr, client)| {
                    client.last_active = now;
                    *addr
                })
        };

        match destination {
            Some(addr) => self.socket.send_to(&packet.payload, addr).await.map(Some),
            None => Ok(None),
        }
    }

    /// 当前会话数，主要用于测试和观测。
    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    pub async fn has_session(&self, session_id: u64) -> bool {
        self.sessions
            .lock()
            .await
            .values()
            .any(|client| client.session_id == session_id)
    }

    /// 清理超过 30 秒未活动的本地映射。
    pub async fn cleanup_expired(&self) {
        let now = Instant::now();
        self.sessions
            .lock()
            .await
            .retain(|_addr, client| now.duration_since(client.last_active) <= SESSION_TIMEOUT);
    }

    /// 阻塞式接收本地 UDP，并把有效数据包封装进 DataChannel 出站队列。
    pub async fn run(&self) -> io::Result<()> {
        let mut receive_buf = vec![0_u8; UDP_BUFFER_SIZE];
        let mut cleanup_tick = interval(SESSION_CLEANUP_INTERVAL);

        loop {
            tokio::select! {
                _ = self.shutdown.notified() => return Ok(()),
                result = self.socket.recv_from(&mut receive_buf) => {
                    // Windows 会把 ICMP 端口不可达折算成 WSAECONNRESET(10054)
                    let (length, source) = match result {
                        Ok(received) => received,
                        Err(error) if crate::is_transient_io_error(&error) => {
                            debug!(%error, "UDP listener 收到瞬时错误，跳过");
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    let (session_id, created) = self.session_id_for(source).await;
                    if created {
                        // 需求：会话建立时打印本地绑定端口、Session ID 与
                        let local = self
                            .socket
                            .local_addr()
                            .map(|addr| addr.to_string())
                            .unwrap_or_else(|_| "未知".to_owned());
                        info!(
                            "[UDP Proxy Bound] 本地绑定: {}, Session ID: {}, 客户端: {}, DataChannel: {}",
                            local,
                            session_id,
                            source,
                            channel_desc_text(&self.channel_desc)
                        );
                    }
                    let packet = UdpPacketHeader {
                        session_id,
                        target_port: self.remote_target_port,
                        payload: receive_buf[..length].to_vec(),
                        service_id: self.service_id.clone(),
                    };
                    // 本地应用 → 对端 = 上行。
                    BandwidthSink::new(self.bandwidth.clone(), self.bandwidth_tag.clone())
                        .record_upload(length);
                    if self
                        .outbound
                        .send(RoutedUdp {
                            target: self.route.clone(),
                            packet,
                        })
                        .await
                        .is_err()
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "UDP 出站接收端已关闭",
                        ));
                    }
                }
                _ = cleanup_tick.tick() => {
                    let count = self.session_count().await;
                    self.cleanup_expired().await;
                    let remaining = self.session_count().await;
                    if count != remaining {
                        debug!("UDP 主动代理清理了 {} 个过期会话", count - remaining);
                    }
                }
            }
        }
    }

    /// 返回该客户端的会话 ID；第二个值表示会话是否**新建**
    async fn session_id_for(&self, source: SocketAddr) -> (u64, bool) {
        let mut sessions = self.sessions.lock().await;
        if let Some(client) = sessions.get_mut(&source) {
            client.last_active = Instant::now();
            return (client.session_id, false);
        }

        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        sessions.insert(
            source,
            ListenerClient {
                session_id,
                last_active: Instant::now(),
            },
        );
        (session_id, true)
    }
}

#[derive(Debug)]
struct TargetSession {
    socket: Arc<UdpSocket>,
    last_active: Arc<tokio::sync::Mutex<Instant>>,
    response_task: JoinHandle<()>,
}

struct TargetSessionRefs {
    socket: Arc<UdpSocket>,
    last_active: Arc<tokio::sync::Mutex<Instant>>,
}

/// 被动端：收到 DataChannel 转发包后，将其转发到本地 UDP 服务，并回传响应。
pub struct UdpProxyTarget {
    default_target_addr: SocketAddr,
    /// 发布映射：对端暴露端口 → 本端本地 UDP 服务地址。
    targets: Arc<Mutex<HashMap<u16, SocketAddr>>>,
    /// 被动服务（ToDesk 模式）映射：服务 ID → 本端本地 UDP 服务地址。
    service_targets: Arc<Mutex<HashMap<String, SocketAddr>>>,
    outbound: mpsc::Sender<RoutedUdp>,
    sessions: Arc<Mutex<HashMap<u64, TargetSession>>>,
    channel_desc: ChannelDesc,
    /// 带宽统计器 + 按**映射端口**的归属表（阶段一）。
    bandwidth: Mutex<Option<Arc<BandwidthTracker>>>,
    publish_by_port: Mutex<HashMap<u16, (ServiceKind, String)>>,
}

impl UdpProxyTarget {
    /// `new(target_port)` 时，`UdpPacketHeader.target_port == 0` 的包会转发给
    pub fn new(target_port: u16, outbound: mpsc::Sender<RoutedUdp>) -> Self {
        Self {
            default_target_addr: SocketAddr::from(([127, 0, 0, 1], target_port)),
            targets: Arc::new(Mutex::new(HashMap::new())),
            service_targets: Arc::new(Mutex::new(HashMap::new())),
            outbound,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            channel_desc: new_channel_desc(),
            bandwidth: Mutex::new(None),
            publish_by_port: Mutex::new(HashMap::new()),
        }
    }

    /// 注册一条发布映射：对端端口 → 本端本地 UDP 服务地址。
    pub async fn add_target(&self, port: u16, addr: SocketAddr) {
        self.targets.lock().await.insert(port, addr);
    }

    /// 注册一个发布映射并**同时**绑定带宽归属。
    pub async fn add_publish_target(
        &self,
        port: u16,
        addr: SocketAddr,
        bandwidth: Option<Arc<BandwidthTracker>>,
        tag: Option<(ServiceKind, String)>,
    ) {
        self.targets.lock().await.insert(port, addr);
        if bandwidth.is_some() {
            if let Some(entry) = tag {
                self.publish_by_port.lock().await.insert(port, entry);
            }
        }
        *self.bandwidth.lock().await = bandwidth;
    }

    /// 注册一条被动服务映射：服务 ID → 本端本地 UDP 服务地址。
    pub async fn add_service_target(&self, service_id: &str, addr: SocketAddr) {
        self.service_targets
            .lock()
            .await
            .insert(service_id.to_owned(), addr);
    }

    /// 主循环在 UDP DataChannel 打开时写入通道描述（对称于
    pub fn set_channel_desc(&self, desc: String) {
        let mut guard = self
            .channel_desc
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(desc);
    }

    /// DataChannel 收到远端请求后，创建或复用本地目标 socket，并转发 payload。
    pub async fn handle_datagram(&self, packet: UdpPacketHeader) -> io::Result<()> {
        let target_addr = if let Some(service_id) = packet.service_id.as_deref() {
            // 被动服务（ToDesk 模式）报文：只按服务映射解析，未登记的一律
            let mapped = self.service_targets.lock().await.get(service_id).copied();
            match mapped {
                Some(addr) => addr,
                None => {
                    warn!(
                        %service_id,
                        session_id = packet.session_id,
                        "未登记的被动服务 UDP 报文已丢弃"
                    );
                    return Ok(());
                }
            }
        } else if packet.target_port == 0 {
            self.default_target_addr
        } else {
            // 发布映射优先（对端入口端口 → 本端本地服务）；未命中按
            let mapped = self.targets.lock().await.get(&packet.target_port).copied();
            mapped.unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], packet.target_port)))
        };

        let (session, created) = self.session_refs(packet.session_id).await?;
        if created {
            info!(
                "[UDP Proxy Bound] 本地目标: {}, Session ID: {}, DataChannel: {}",
                target_addr,
                packet.session_id,
                channel_desc_text(&self.channel_desc)
            );
        }
        *session.last_active.lock().await = Instant::now();
        // 对端 → 本地目标 = 下行。仅发布映射计入：带 `service_id` 的报文
        if packet.service_id.is_none() {
            let tracker = self.bandwidth.lock().await.clone();
            let tag = self
                .publish_by_port
                .lock()
                .await
                .get(&packet.target_port)
                .cloned();
            if let (Some(tracker), Some((kind, service_id))) = (tracker, tag) {
                tracker.record_download(kind, &service_id, packet.payload.len() as u64);
            }
        }
        match session.socket.send_to(&packet.payload, target_addr).await {
            Ok(_) => {}
            // 本地目标没起/回灌 ICMP 时的 10054：跳过这一包即可，
            Err(error) if crate::is_transient_io_error(&error) => {
                debug!(%error, %target_addr, "UDP 转发遇到瞬时错误，跳过该包");
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    pub async fn has_session(&self, session_id: u64) -> bool {
        self.sessions.lock().await.contains_key(&session_id)
    }

    /// 清理超过 30 秒没有请求或响应的本地转发 socket。
    pub async fn cleanup_expired(&self) {
        let now = Instant::now();
        let mut expired_sessions = Vec::new();
        {
            let mut sessions = self.sessions.lock().await;
            for (session_id, session) in sessions.iter() {
                let last_active = *session.last_active.lock().await;
                if now.duration_since(last_active) > SESSION_TIMEOUT {
                    expired_sessions.push(*session_id);
                }
            }
            for session_id in &expired_sessions {
                if let Some(session) = sessions.remove(session_id) {
                    session.response_task.abort();
                }
            }
        }

        if !expired_sessions.is_empty() {
            debug!("UDP 被动代理清理了 {} 个过期会话", expired_sessions.len());
        }
    }

    /// 后台每秒执行一次超时清理。应在后台 task 中调用。
    pub async fn run_cleanup_loop(&self) {
        let mut cleanup_tick = interval(SESSION_CLEANUP_INTERVAL);
        loop {
            cleanup_tick.tick().await;
            self.cleanup_expired().await;
        }
    }

    /// 取（或新建）会话的 socket 与活跃时间戳；第二个值表示**新建**
    async fn session_refs(&self, session_id: u64) -> io::Result<(TargetSessionRefs, bool)> {
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get_mut(&session_id) {
            let last_active = session.last_active.clone();
            *last_active.lock().await = Instant::now();
            return Ok((
                TargetSessionRefs {
                    socket: session.socket.clone(),
                    last_active,
                },
                false,
            ));
        }

        let socket = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
        let last_active = Arc::new(tokio::sync::Mutex::new(Instant::now()));
        let outbound = self.outbound.clone();
        let response_socket = socket.clone();
        let response_last_active = last_active.clone();
        // 响应任务需要能自我清理：出站通道已死时把本会话从表里摘除，
        let session_map = self.sessions.clone();
        let response_task = tokio::spawn(async move {
            let mut response_buf = vec![0_u8; UDP_BUFFER_SIZE];
            loop {
                match response_socket.recv_from(&mut response_buf).await {
                    Ok((length, _source)) => {
                        *response_last_active.lock().await = Instant::now();
                        let response = UdpPacketHeader {
                            session_id,
                            target_port: 0,
                            payload: response_buf[..length].to_vec(),
                            service_id: None,
                        };
                        if outbound
                            .send(RoutedUdp {
                                // 被动端共享一个 Target，不知道对端是谁；
                                target: RouteTarget::BySession,
                                packet: response,
                            })
                            .await
                            .is_err()
                        {
                            // 出站通道已关闭：该会话的响应再也无法送达，
                            debug!(session_id, "UDP 响应出站通道已关闭，销毁该会话");
                            session_map.lock().await.remove(&session_id);
                            break;
                        }
                    }
                    // 读到 ICMP 回灌的 10054 只是"这一包丢了"，绝不能
                    Err(error) if crate::is_transient_io_error(&error) => {
                        debug!(%error, "UDP 目标 socket 收到瞬时错误，跳过");
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Err(error) => {
                        // 非瞬时错误：接收环路已不可恢复，同样销毁会话，
                        warn!(%error, session_id, "UDP 目标 socket 接收终止，销毁该会话");
                        session_map.lock().await.remove(&session_id);
                        break;
                    }
                }
            }
        });

        sessions.insert(
            session_id,
            TargetSession {
                socket: socket.clone(),
                last_active: last_active.clone(),
                response_task,
            },
        );
        Ok((
            TargetSessionRefs {
                socket,
                last_active,
            },
            true,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn forwards_udp_request_and_response() -> io::Result<()> {
        let echo = UdpSocket::bind("127.0.0.1:0").await?;
        let echo_port = echo.local_addr()?.port();
        let echo_server = tokio::spawn(async move {
            let mut buffer = [0_u8; 2048];
            let (length, source) = echo.recv_from(&mut buffer).await.unwrap();
            echo.send_to(&buffer[..length], source).await.unwrap();
        });

        let (request_tx, mut request_rx) = mpsc::channel(16);
        let (response_tx, mut response_rx) = mpsc::channel(16);
        let listener =
            Arc::new(UdpProxyListener::bind("127.0.0.1:0", echo_port, request_tx).await?);
        let target = UdpProxyTarget::new(echo_port, response_tx);

        let target_runner = tokio::spawn(async move {
            while let Some(routed) = request_rx.recv().await {
                target.handle_datagram(routed.packet).await.unwrap();
            }
        });
        let listener_runner = {
            let listener = listener.clone();
            tokio::spawn(async move { listener.run().await })
        };
        let response_runner = {
            let listener = listener.clone();
            tokio::spawn(async move {
                while let Some(routed) = response_rx.recv().await {
                    listener.handle_datagram(routed.packet).await.unwrap();
                }
            })
        };

        let client = UdpSocket::bind("127.0.0.1:0").await?;
        client.send_to(b"udp ping", listener.local_addr()?).await?;
        let mut response = [0_u8; 1024];
        let length = client.recv(&mut response).await?;
        assert_eq!(&response[..length], b"udp ping");

        echo_server.abort();
        target_runner.abort();
        listener_runner.abort();
        response_runner.abort();
        Ok(())
    }

    #[tokio::test]
    async fn expired_target_sessions_are_removed() -> io::Result<()> {
        let echo = UdpSocket::bind("127.0.0.1:0").await?;
        let echo_port = echo.local_addr()?.port();
        let (outbound, _receiver) = mpsc::channel(8);
        let target = UdpProxyTarget::new(echo_port, outbound);
        target
            .handle_datagram(UdpPacketHeader {
                session_id: 7,
                target_port: 0,
                payload: b"hello".to_vec(),
                service_id: None,
            })
            .await?;
        assert_eq!(target.session_count().await, 1);

        {
            let mut sessions = target.sessions.lock().await;
            let session = sessions.get_mut(&7).expect("会话应存在");
            *session.last_active.lock().await = Instant::now() - Duration::from_secs(31);
        }
        target.cleanup_expired().await;
        assert_eq!(target.session_count().await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn expired_listener_sessions_are_removed() -> io::Result<()> {
        let (outbound, _receiver) = mpsc::channel(8);
        let listener = UdpProxyListener::bind("127.0.0.1:0", 0, outbound).await?;
        let source: SocketAddr = "127.0.0.1:12345".parse().unwrap();
        listener.sessions.lock().await.insert(
            source,
            ListenerClient {
                session_id: 9,
                last_active: Instant::now() - Duration::from_secs(31),
            },
        );
        assert_eq!(listener.session_count().await, 1);
        listener.cleanup_expired().await;
        assert_eq!(listener.session_count().await, 0);
        Ok(())
    }

    /// 出站通道关闭后，响应任务应**主动销毁**对应会话，而不是只 break
    #[tokio::test]
    async fn outbound_closed_destroys_session() -> io::Result<()> {
        let echo = UdpSocket::bind("127.0.0.1:0").await?;
        let echo_port = echo.local_addr()?.port();
        // 回声服务器：收到一包就回一包，触发响应任务的 outbound.send。
        let echo_server = tokio::spawn(async move {
            let mut buffer = [0_u8; 2048];
            if let Ok((length, source)) = echo.recv_from(&mut buffer).await {
                let _ = echo.send_to(&buffer[..length], source).await;
            }
        });

        let (outbound, outbound_rx) = mpsc::channel(8);
        let target = UdpProxyTarget::new(echo_port, outbound);
        target
            .handle_datagram(UdpPacketHeader {
                session_id: 42,
                target_port: 0,
                payload: b"ping".to_vec(),
                service_id: None,
            })
            .await?;
        assert_eq!(target.session_count().await, 1, "转发后应有 1 个会话");

        // 接收端立刻丢弃：响应任务的 outbound.send 必然失败。
        drop(outbound_rx);

        // 等回声回包 → 响应任务 send 失败 → 自清理移除会话。
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if target.session_count().await == 0 {
                break;
            }
            if Instant::now() > deadline {
                panic!(
                    "出站通道关闭后会话应被自动销毁，但仍有 {} 个",
                    target.session_count().await
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!target.has_session(42).await, "会话 42 应已从表中摘除");
        echo_server.abort();
        Ok(())
    }
}

#[cfg(test)]
mod datagram_header_tests {
    use super::*;

    /// **Phase 3 回归**：紧凑头逐字段往返；带 `service_id` 时明确回退。
    #[test]
    fn udp_datagram_header_roundtrip() {
        let packet = UdpPacketHeader {
            session_id: 0x1122_3344_5566_7788,
            target_port: 51820,
            service_id: None,
            payload: vec![1, 2, 3, 4, 5],
        };
        let bytes = encode_udp_datagram(&packet).expect("无 service_id 应能编码");
        assert_eq!(bytes.len(), UDP_DATAGRAM_HEADER_LEN + packet.payload.len());
        let decoded = decode_udp_datagram(&bytes).expect("解码失败");
        assert_eq!(decoded.session_id, packet.session_id);
        assert_eq!(decoded.target_port, packet.target_port);
        assert_eq!(decoded.payload, packet.payload);
        assert!(decoded.service_id.is_none());

        // 错误版本/过短必须拒绝，不能当成合法 UDP 包注入。
        assert!(decode_udp_datagram(&[]).is_none());
        assert!(decode_udp_datagram(&bytes[..UDP_DATAGRAM_HEADER_LEN - 1]).is_none());
        let mut bad = bytes.clone();
        bad[0] = 99;
        assert!(decode_udp_datagram(&bad).is_none());

        // ToDesk 的 service_id 是变长字符串：继续走 DataChannel。
        let with_service = UdpPacketHeader {
            service_id: Some("svc-1".to_owned()),
            ..packet
        };
        assert!(encode_udp_datagram(&with_service).is_none());
    }
}
