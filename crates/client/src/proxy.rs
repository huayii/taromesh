//! TCP 与 str0m DataChannel 之间的桥接。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io as std_io,
    net::SocketAddr,
    sync::{Arc, OnceLock},
    time::Duration,
};

use crate::bandwidth::{BandwidthTracker, ServiceKind, SessionLedger};

/// 取锁（中毒时取内层继续用）。
fn lock<T>(mutex: &SyncMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 统计归属表用的同步锁：TcpProxyTarget 里这两个字段只在**建链时**写、
#[allow(dead_code)]
type SyncMutex<T> = std::sync::Mutex<T>;
use crate::policy::PolicyManager;
use crate::traffic::{OpenFlow, SessionTraffic, TrafficManager};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch, Mutex},
};
use tracing::{debug, info, warn};
use uuid::Uuid;

const FRAME_CHANNEL_CAPACITY: usize = 64;

/// 单次读写的缓冲大小，也就是**每帧的载荷上限**。
#[cfg(test)]
const BUFFER_SIZE: usize = 8 * 1024;

/// TCP 上行读取批量。QUIC 可以承载大帧，按 64KB 批量读取能把
const STREAM_READ_BUFFER_SIZE: usize = 64 * 1024;

/// 每条 DataChannel 消息对应一个代理指令；使用 `encode`/`decode` 传输。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProxyFrame {
    OpenSession {
        session_id: String,
        target_port: u16,
        /// 被动服务（ToDesk 模式）路由键：访客访问对端被动服务时携带
        #[serde(default)]
        service_id: Option<String>,
    },
    Data {
        session_id: String,
        payload: Vec<u8>,
    },
    CloseSession {
        session_id: String,
    },
    /// 端点自述：DataChannel 打开时各端上报自己的代理端点地址
    EndpointHello {
        /// 上报方角色：`peer_a` / `peer_b`。
        node: String,
        /// 上报方代理端点，形如 `127.0.0.1:8080`（多个以逗号分隔）。
        addr: String,
        /// 上报方角色：`passive`（托管被动/动态入口）/ `public`（发布方）。
        #[serde(default)]
        role: String,
    },
    /// 发布请求：请对端在 `remoteport`（0 = 自动分配）上开一个入口，
    PublishService {
        service_id: String,
        name: String,
        /// `tcp` / `udp` / `http` / `https`。
        proto: String,
        /// 发布方的本地服务 IP。
        localaddr: String,
        /// 发布方的本地服务端口。
        localport: u16,
        /// 请求对端监听的端口；0 = 由对端自动分配。
        remoteport: u16,
        /// 发布方绑定的用户账号；空 = 未绑定。
        #[serde(default)]
        account: String,
        /// 发布方希望复用的短 CNAME（仅 `http`/`https`）。
        #[serde(default)]
        cname: String,
        /// 发布方绑定的自定义完整域名（仅 `http`/`https`）。
        #[serde(default)]
        domains: Vec<String>,
    },
    /// 发布应答：`port` 为对端实际分配/确认的监听端口。
    PublishAck {
        service_id: String,
        port: u16,
        /// HTTP/HTTPS 发布时由 Server 分配的短 CNAME；其他协议为空。
        #[serde(default)]
        cname: String,
        /// 泛域名根（例如 abc.com）；其他协议为空。
        #[serde(default)]
        domain: String,
        /// 泛域名入口实际监听的端口（80/443 可省略）；其他协议为 0。
        #[serde(default)]
        web_port: u16,
    },
    /// Server 端修改入口配置后下发：TCP/UDP 换端口，HTTP/HTTPS 换短码。
    ///
    /// `port` / `cname` 为 0 / 空表示该项未变。发布方收到后更新本地记录；
    /// 端口变化时立即用新端口重新发送 `PublishService`。
    PublishUpdate {
        service_id: String,
        #[serde(default)]
        port: u16,
        #[serde(default)]
        cname: String,
        #[serde(default)]
        domain: String,
        #[serde(default)]
        web_port: u16,
    },
    PublishReject {
        service_id: String,
        reason: String,
    },
    /// 发布方删除/停止某条发布服务：Server 侧删除“经我发布”记录。
    PublishRemove {
        service_id: String,
    },
    /// 访客连接请求（ToDesk 模式）：请求以 `service_id + password` 接入
    ConnectRequest {
        service_id: String,
        password: String,
    },
    /// 连接接受：访客已被登记为该被动服务的合法接入方，之后按
    ConnectAccept {
        service_id: String,
        /// 被访问服务的协议（"tcp"/"udp"），访客据此选择本地入口类型。
        proto: String,
        /// 对端本地服务地址（形如 `127.0.0.1:9090`），仅供日志对账。
        addr: String,
    },
    ConnectReject {
        service_id: String,
        reason: String,
    },
    /// 控制端主动结束远程桌面会话：请被控端立即回收该 `_rdp` 服务的被动
    RdpSessionClose {
        service_id: String,
    },
    // ---------- 组网控制通道（阶段四） ----------
    ServiceInfoRequest {
        service_id: String,
    },
    /// 服务信息应答。`is_wireguard` 为真时 `public_key`/`virtual_ip` 才有值。
    ServiceInfoReply {
        service_id: String,
        name: String,
        proto: String,
        /// 对端是否把该服务识别为内置组网服务。
        is_wireguard: bool,
        /// 对端 WireGuard 公钥（base64）；非组网服务为空串。
        #[serde(default)]
        public_key: String,
        /// 对端虚拟 IP；非组网服务为空串。
        #[serde(default)]
        virtual_ip: String,
    },
    /// 下发组网配置：把自己的公钥与网段授权交给对端。
    WireGuardPeerConfig {
        /// 目标被动服务 ID（对端据此把配置绑定到正确的隧道）。
        service_id: String,
        /// 发送方（访客）自己的 9 位组网 ID。
        #[serde(default)]
        local_service_id: String,
        /// 本端 WireGuard 公钥（base64）。
        public_key: String,
        /// 本端虚拟 IP。
        virtual_ip: String,
        /// 允许网段是每端本地策略，不随握手传输；保留字段只为协议兼容，
        allowips: String,
    },
    /// 组网关系结束：一端主动退出组网（或在被动列表里“断开”某个访客）时
    WireGuardPeerRemove {
        /// 组网服务 ID（退出方看到的是对端 `_wireguard` 的 9 位 ID）。
        service_id: String,
        #[serde(default)]
        reason: String,
    },
    /// 组网配置应答（确认对端已应用）。
    WireGuardPeerConfigAck {
        service_id: String,
        success: bool,
        message: String,
        /// 被控端推送的**默认允许网段**：主动方首次接入且自己的允许网段
        #[serde(default)]
        default_allowips: Vec<String>,
    },
    // ---------- 组网中转路由（allowips 的第二跳） ----------
    MeshRouteRequest {
        /// 请求访问的对端虚拟 IP（只接受 /32；普通 LAN 网段仍是一跳）。
        targets: Vec<String>,
    },
    MeshRouteGrant {
        requester_peer_id: String,
        requester_virtual_ip: String,
    },
    MeshRouteRelease {
        requester_peer_id: String,
        requester_virtual_ip: String,
    },
}

/// 帧信封标签：`Data` 走纯二进制。
const TAG_BINARY_DATA: u8 = 0;
/// 帧信封标签：其余控制帧走 serde_json（低频，体积小，格式自解释更好）。
const TAG_JSON: u8 = 1;

/// **单条 Data 帧的载荷上限**——这是整个传输能不能活下来的关键常量。
pub const DATA_CHUNK_PAYLOAD: usize = 1024;

/// QUIC 数据帧的单块载荷上限。
pub const QUIC_DATA_CHUNK_PAYLOAD: usize = 64 * 1024;

impl ProxyFrame {
    /// 把一帧拆成若干条**每条都不超过 [`DATA_CHUNK_PAYLOAD`] 载荷**的帧。
    pub fn split_for_sctp(self) -> Vec<Self> {
        match self {
            ProxyFrame::Data {
                session_id,
                payload,
            } if payload.len() > DATA_CHUNK_PAYLOAD => payload
                .chunks(DATA_CHUNK_PAYLOAD)
                .map(|chunk| ProxyFrame::Data {
                    session_id: session_id.clone(),
                    payload: chunk.to_vec(),
                })
                .collect(),
            other => vec![other],
        }
    }

    /// 1KB 粒度。控制帧原样返回。
    pub fn split_for_quic(self) -> Vec<Self> {
        match self {
            ProxyFrame::Data {
                session_id,
                payload,
            } if payload.len() > QUIC_DATA_CHUNK_PAYLOAD => payload
                .chunks(QUIC_DATA_CHUNK_PAYLOAD)
                .map(|chunk| ProxyFrame::Data {
                    session_id: session_id.clone(),
                    payload: chunk.to_vec(),
                })
                .collect(),
            other => vec![other],
        }
    }

    /// 本帧编码后的**精确**字节数（队列上限保护与容量估算用）。
    pub fn encoded_len(&self) -> usize {
        match self {
            ProxyFrame::Data {
                session_id,
                payload,
            } => 3 + session_id.len() + payload.len(),
            // JSON 信封：1 字节标签 + 4 字节长度 + JSON 体。控制帧很小，
            _ => 128,
        }
    }

    /// 编码成 DataChannel 消息。
    pub fn encode(&self) -> serde_json::Result<Vec<u8>> {
        match self {
            ProxyFrame::Data {
                session_id,
                payload,
            } => {
                let mut out = Vec::with_capacity(3 + session_id.len() + payload.len());
                out.push(TAG_BINARY_DATA);
                out.extend_from_slice(&(session_id.len() as u16).to_le_bytes());
                out.extend_from_slice(session_id.as_bytes());
                out.extend_from_slice(payload);
                Ok(out)
            }
            other => {
                let json = serde_json::to_vec(other)?;
                let mut out = Vec::with_capacity(5 + json.len());
                out.push(TAG_JSON);
                out.extend_from_slice(&(json.len() as u32).to_le_bytes());
                out.extend_from_slice(&json);
                Ok(out)
            }
        }
    }

    pub fn decode(data: &[u8]) -> serde_json::Result<Self> {
        let Some((&tag, body)) = data.split_first() else {
            return Err(serde_json::from_slice::<Self>(data).unwrap_err());
        };
        match tag {
            TAG_BINARY_DATA => {
                let id_len = match body.get(..2) {
                    Some(raw) => usize::from(u16::from_le_bytes([raw[0], raw[1]])),
                    None => return Err(bad_frame("Data 帧缺少 session_id 长度")),
                };
                let session_id = body
                    .get(2..2 + id_len)
                    .ok_or_else(|| bad_frame("Data 帧 session_id 被截断"))?;
                let payload = body
                    .get(2 + id_len..)
                    .ok_or_else(|| bad_frame("Data 帧 payload 被截断"))?;
                let session_id = std::str::from_utf8(session_id)
                    .map_err(|_| bad_frame("Data 帧 session_id 非法 UTF-8"))?;
                Ok(ProxyFrame::Data {
                    session_id: session_id.to_owned(),
                    payload: payload.to_vec(),
                })
            }
            TAG_JSON => {
                let json_len = body
                    .get(..4)
                    .map(|raw| u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize)
                    .ok_or_else(|| bad_frame("JSON 帧缺少长度前缀"))?;
                let json = body
                    .get(4..4 + json_len)
                    .ok_or_else(|| bad_frame("JSON 帧被截断"))?;
                serde_json::from_slice(json)
            }
            other => Err(bad_frame(format!("未知帧标签 {other}"))),
        }
    }

    /// 携带代理 `session_id` 的帧（Data/CloseSession/OpenSession）返回它，
    pub fn session_id(&self) -> Option<&str> {
        match self {
            ProxyFrame::OpenSession { session_id, .. }
            | ProxyFrame::Data { session_id, .. }
            | ProxyFrame::CloseSession { session_id } => Some(session_id),
            _ => None,
        }
    }

    /// 该帧是否属于组网控制通道（不承载业务数据面）。
    pub fn is_control(&self) -> bool {
        matches!(
            self,
            ProxyFrame::ServiceInfoRequest { .. }
                | ProxyFrame::ServiceInfoReply { .. }
                | ProxyFrame::WireGuardPeerConfig { .. }
                | ProxyFrame::WireGuardPeerRemove { .. }
                | ProxyFrame::RdpSessionClose { .. }
                | ProxyFrame::WireGuardPeerConfigAck { .. }
                | ProxyFrame::MeshRouteRequest { .. }
                | ProxyFrame::MeshRouteGrant { .. }
                | ProxyFrame::MeshRouteRelease { .. }
        )
    }
}

/// 出站代理帧的路由目标：多路并发会话下，共享桥接组件产生的帧必须被
#[derive(Clone, Default)]
pub struct DrainTracker {
    outstanding: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

/// 关闭会话前最多等多久排空。排空只是「把已在途的数据发完」，不是等新数据，
pub const CLOSE_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl DrainTracker {
    /// 事件循环每轮刷新一次：某个 Peer 还有多少字节没交到 SCTP。
    pub fn publish(&self, by_peer: std::collections::HashMap<String, usize>) {
        *self.outstanding.lock().expect("排空账锁中毒") = by_peer;
        self.notify.notify_waiters();
    }

    /// 当前未排空字节数（诊断用）。
    pub fn outstanding(&self, peer: &str) -> usize {
        self.current(peer)
    }

    fn current(&self, peer: &str) -> usize {
        self.outstanding
            .lock()
            .expect("排空账锁中毒")
            .get(peer)
            .copied()
            .unwrap_or(0)
    }

    /// 所有 Peer 的未排空字节总和（诊断用）。
    pub fn total(&self) -> usize {
        self.outstanding
            .lock()
            .expect("排空账锁中毒")
            .values()
            .sum()
    }

    /// 等**全局**归零。返回 `(是否排空, 剩余字节)`。
    pub async fn wait_all(&self, timeout: std::time::Duration) -> (bool, usize) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = self.total();
            if left == 0 {
                return (true, 0);
            }
            let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remain.is_zero() {
                return (false, left);
            }
            let _ = tokio::time::timeout(
                remain.min(std::time::Duration::from_millis(50)),
                self.notify.notified(),
            )
            .await;
        }
    }

    /// 等某个 Peer 的待发数据全部交到 SCTP。`true` = 已排空。
    pub async fn wait(&self, peer: &str, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.current(peer) == 0 {
                return true;
            }
            let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remain.is_zero() {
                return false;
            }
            // 兜底 50ms 轮询：`publish` 只叫醒当前等待者，跨轮次的发布
            let _ = tokio::time::timeout(
                remain.min(std::time::Duration::from_millis(50)),
                self.notify.notified(),
            )
            .await;
        }
    }
}

impl RouteTarget {
    /// 该路由指向的 Peer ID。非 Peer 路由返回 `None`（本节点不需要排空）。
    pub fn peer(&self) -> Option<&str> {
        match self {
            RouteTarget::Peer(peer) => Some(peer.as_str()),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteTarget {
    /// 直接发给指定 Peer 的会话（监听器知道自己服务哪个对端）。
    Peer(String),
    /// 按帧内嵌的 `session_id` 查表路由（共享被动端组件不知道对端是谁，
    BySession,
    /// 广播给所有已打开代理通道的会话（端点自述 `EndpointHello`）。
    Broadcast,
}

/// 带路由目标的出站代理帧：桥接组件发进共享通道，主循环据此分发。
#[derive(Debug, Clone)]
pub struct RoutedFrame {
    pub target: RouteTarget,
    pub frame: ProxyFrame,
}

struct SessionHandle {
    incoming: mpsc::Sender<Vec<u8>>,
    stop: watch::Sender<bool>,
}

/// 投递不到下游时的暂存总量高水位：超过就不再从 DataChannel 取新数据。
const OVERFLOW_HIGH_WATER: usize = 4 * 1024 * 1024;

/// 暂存区硬上限：纯粹是内存保护。已经过了高水位，对端本就应该被流控住，
const OVERFLOW_HARD_LIMIT: usize = 16 * 1024 * 1024;

/// 与 DataChannel 驱动层共享的桥接端点。
#[derive(Clone)]
pub struct LoopOutbox {
    tx: mpsc::Sender<RoutedFrame>,
    pending: Arc<std::sync::Mutex<std::collections::VecDeque<RoutedFrame>>>,
    dropped: Arc<portable_atomic::AtomicU64>,
}
/// 溢出队列上限。控制帧都很小（百来字节），这个量级只有循环被别的东西
const LOOP_OUTBOX_MAX: usize = 8192;

impl LoopOutbox {
    pub fn new(tx: mpsc::Sender<RoutedFrame>) -> Self {
        Self {
            tx,
            pending: Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
            dropped: Arc::new(portable_atomic::AtomicU64::new(0)),
        }
    }

    /// 投递一帧，**保证不阻塞**。返回 `false` 表示通道已关闭（循环即将退出）。
    pub fn send(&self, frame: RoutedFrame) -> bool {
        // 先补发积压，保持先进先出。
        self.flush();
        match self.tx.try_send(frame) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(frame)) => {
                let mut pending = self.pending.lock().expect("出站溢出队列锁中毒");
                if pending.len() >= LOOP_OUTBOX_MAX {
                    pending.pop_front();
                    let dropped = self
                        .dropped
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        + 1;
                    if dropped % 256 == 1 {
                        warn!(
                            dropped,
                            limit = LOOP_OUTBOX_MAX,
                            "事件循环出站溢出队列已满，丢弃最旧一帧（控制帧丢失可能导致会话泄漏）"
                        );
                    }
                }
                pending.push_back(frame);
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// 把积压尽量补发进通道（非阻塞；满了就留到下一轮）。
    pub fn flush(&self) {
        let mut pending = self.pending.lock().expect("出站溢出队列锁中毒");
        while let Some(frame) = pending.pop_front() {
            match self.tx.try_send(frame) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(frame)) => {
                    pending.push_front(frame);
                    break;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    pending.clear();
                    break;
                }
            }
        }
    }

    /// 当前积压帧数（诊断用，正常应恒为 0）。
    pub fn pending_len(&self) -> usize {
        self.pending.lock().expect("出站溢出队列锁中毒").len()
    }

    /// 累计因溢出上限丢弃的帧数（诊断用）。
    pub fn dropped(&self) -> u64 {
        self.dropped.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Clone)]
pub struct ProxyBridge {
    sessions: Arc<Mutex<HashMap<String, SessionHandle>>>,
    outbound: mpsc::Sender<RoutedFrame>,
    /// 事件循环侧的**非阻塞**出站通道（见 [`LoopOutbox`]）。
    control_out: LoopOutbox,
    /// 本桥接产生的帧的默认路由目标（Data/CloseSession 多为 BySession）。
    route: RouteTarget,
    /// 下游暂时收不动时的暂存区（会话级，先进先出）。
    overflow: Arc<Mutex<HashMap<String, VecDeque<Vec<u8>>>>>,
    overflow_bytes: Arc<std::sync::atomic::AtomicUsize>,
    /// 累计走过暂存通路的帧数（单调递增，诊断用）。
    stashed_frames: Arc<portable_atomic::AtomicU64>,
    /// 已收到 `CloseSession`、但暂存区还没排空的会话。
    closing: Arc<Mutex<std::collections::HashSet<String>>>,
    /// 关闭会话前的排空账，见 [`DrainTracker`]。
    drain: DrainTracker,
}

impl ProxyBridge {
    pub fn new(outbound: mpsc::Sender<RoutedFrame>) -> Self {
        Self::with_route(outbound, RouteTarget::BySession)
    }

    /// 指定默认路由目标的构造：监听器用它声明自己服务哪个 Peer。
    pub fn with_route(outbound: mpsc::Sender<RoutedFrame>, route: RouteTarget) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            control_out: LoopOutbox::new(outbound.clone()),
            outbound,
            route,
            overflow: Arc::new(Mutex::new(HashMap::new())),
            overflow_bytes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            stashed_frames: Arc::new(portable_atomic::AtomicU64::new(0)),
            closing: Arc::new(Mutex::new(std::collections::HashSet::new())),
            drain: DrainTracker::default(),
        }
    }

    /// 派生一个**共享会话表**、但默认路由不同的桥接。
    pub fn clone_with_route(&self, route: RouteTarget) -> Self {
        Self {
            sessions: Arc::clone(&self.sessions),
            outbound: self.outbound.clone(),
            control_out: self.control_out.clone(),
            route,
            overflow: Arc::clone(&self.overflow),
            overflow_bytes: Arc::clone(&self.overflow_bytes),
            stashed_frames: Arc::clone(&self.stashed_frames),
            closing: Arc::clone(&self.closing),
            drain: self.drain.clone(),
        }
    }

    /// 发送一帧并附上默认路由目标。
    async fn send(&self, frame: ProxyFrame) -> io::Result<()> {
        self.outbound
            .send(RoutedFrame {
                target: self.route.clone(),
                frame,
            })
            .await
            .map_err(channel_closed)
    }

    /// 事件循环侧发一帧：**绝不阻塞**（满了进溢出队列）。
    fn send_from_loop(&self, frame: ProxyFrame) {
        self.control_out.send(RoutedFrame {
            target: self.route.clone(),
            frame,
        });
    }

    /// 把事件循环出站溢出队列尽量补发（每轮事件循环调用一次）。
    pub fn flush_control_out(&self) {
        self.control_out.flush();
    }

    /// 当前出站溢出积压帧数（诊断用）。
    pub fn control_out_pending(&self) -> usize {
        self.control_out.pending_len()
    }

    /// 主动端处理 Data/CloseSession；OpenSession 应由被动端处理。
    pub async fn handle_frame(&self, frame: ProxyFrame) -> io::Result<()> {
        match frame {
            ProxyFrame::Data {
                session_id,
                payload,
            } => {
                // 刻意**不在**这里统计：桥接收到的是"对端 → 本地应用"的
                let incoming = self
                    .sessions
                    .lock()
                    .await
                    .get(&session_id)
                    .map(|handle| handle.incoming.clone());
                match incoming {
                    Some(incoming) => {
                        // 先把这条会话积压的旧块尽力推进（非阻塞，推不动就留着）。
                        self.push_overflow_for(&session_id).await;
                        // **暂存区里还有更早的块时，这一块绝不能直投。**
                        let stashed = self
                            .overflow
                            .lock()
                            .await
                            .get(&session_id)
                            .is_some_and(|queue| !queue.is_empty());
                        let first_try = if stashed {
                            Err(mpsc::error::TrySendError::Full(payload))
                        } else {
                            incoming.try_send(payload)
                        };
                        match first_try {
                            Ok(()) => {}
                            // 下游（本地 socket / 浏览器）暂时比网络慢。**绝不能
                            Err(mpsc::error::TrySendError::Full(payload)) => {
                                if !self.stash_overflow(&session_id, payload).await {
                                    self.drop_session(&session_id).await?;
                                }
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                self.drop_session(&session_id).await?;
                            }
                        }
                    }
                    None => {
                        self.drop_session(&session_id).await?;
                    }
                }
            }
            ProxyFrame::CloseSession { session_id } => {
                self.retire_session(&session_id).await;
            }
            ProxyFrame::OpenSession { .. } => {
                return Err(std_io::Error::new(
                    std_io::ErrorKind::InvalidInput,
                    "OpenSession 必须交给 TcpProxyTarget 处理",
                ));
            }
            ProxyFrame::EndpointHello { .. } => {
                // 端点自述由主循环在分发前拦截；真流到这里只可能来自
            }
            ProxyFrame::PublishService { .. }
            | ProxyFrame::PublishAck { .. }
            | ProxyFrame::PublishReject { .. }
            | ProxyFrame::PublishRemove { .. }
            | ProxyFrame::PublishUpdate { .. }
            | ProxyFrame::ConnectRequest { .. }
            | ProxyFrame::ConnectAccept { .. }
            | ProxyFrame::ConnectReject { .. }
            // 组网控制帧（阶段四）同样由主循环的组网分支消费；流到这里说明
            | ProxyFrame::ServiceInfoRequest { .. }
            | ProxyFrame::ServiceInfoReply { .. }
            | ProxyFrame::WireGuardPeerConfig { .. }
            | ProxyFrame::WireGuardPeerRemove { .. }
            | ProxyFrame::RdpSessionClose { .. }
            | ProxyFrame::WireGuardPeerConfigAck { .. }
            | ProxyFrame::MeshRouteRequest { .. }
            | ProxyFrame::MeshRouteGrant { .. }
            | ProxyFrame::MeshRouteRelease { .. } => {
                // 发布/连接/组网协议帧同样由主循环拦截处理；流到这里说明路由疏漏，
            }
        }
        Ok(())
    }

    /// 对端说"这个会话我发完了"。**先排空暂存区，再真正删会话。**
    async fn retire_session(&self, session_id: &str) {
        self.closing.lock().await.insert(session_id.to_owned());
        self.push_overflow_for(session_id).await;
        // 暂存区可能已经空了（对端没留下积压），当场收尾。
        self.finalize_retired(session_id).await;
    }

    /// 排空指定会话的暂存数据到它的 `incoming`（非阻塞，尽力而为）。
    async fn push_overflow_for(&self, session_id: &str) -> usize {
        let Some(handle) = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .map(|handle| handle.incoming.clone())
        else {
            // 会话已经没了，暂存队列就是孤儿。必须清掉并扣账，否则
            return self.clear_overflow_for(session_id).await;
        };
        let mut freed = 0usize;
        let mut closed = false;
        {
            let mut overflow = self.overflow.lock().await;
            if let Some(queue) = overflow.get_mut(session_id) {
                loop {
                    let Some(chunk) = queue.pop_front() else {
                        break;
                    };
                    let len = chunk.len();
                    match handle.try_send(chunk) {
                        Ok(()) => freed += len,
                        Err(mpsc::error::TrySendError::Full(chunk)) => {
                            queue.push_front(chunk);
                            break;
                        }
                        // 消费者已退出：剩下的数据无处可去。**必须整队清空并
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            freed += len;
                            closed = true;
                            break;
                        }
                    }
                }
            }
            if closed {
                if let Some(rest) = overflow.remove(session_id) {
                    freed += rest.iter().map(Vec::len).sum::<usize>();
                }
            }
        }
        if freed > 0 {
            self.overflow_bytes.fetch_sub(
                freed.min(self.overflow_bytes()),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        freed
    }

    /// 删除某个会话的全部暂存数据并扣减水位。返回释放的字节数。
    async fn clear_overflow_for(&self, session_id: &str) -> usize {
        let mut overflow = self.overflow.lock().await;
        let freed = overflow
            .remove(session_id)
            .map(|queue| queue.iter().map(Vec::len).sum::<usize>())
            .unwrap_or(0);
        if freed > 0 {
            self.overflow_bytes.fetch_sub(
                freed.min(self.overflow_bytes()),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        freed
    }

    /// 关闭中的会话：暂存区已排空（或已无处可去）才真正删除。
    async fn finalize_retired(&self, session_id: &str) {
        let still_stashed = {
            let overflow = self.overflow.lock().await;
            overflow
                .get(session_id)
                .is_some_and(|queue| !queue.is_empty())
        };
        let mut closing = self.closing.lock().await;
        if !closing.contains(session_id) {
            return;
        }
        if still_stashed && self.sessions.lock().await.contains_key(session_id) {
            // 还有数据没写出去，且消费者还在：等下一轮 `drain_overflow`。
            return;
        }
        closing.remove(session_id);
        drop(closing);
        self.remove(session_id).await;
    }

    async fn register(
        &self,
        session_id: &str,
    ) -> io::Result<(mpsc::Receiver<Vec<u8>>, watch::Receiver<bool>)> {
        let (incoming, receiver) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (stop, cancelled) = watch::channel(false);
        let mut sessions = self.sessions.lock().await;
        if sessions.contains_key(session_id) {
            return Err(std_io::Error::new(
                std_io::ErrorKind::AlreadyExists,
                "会话 ID 已存在",
            ));
        }
        sessions.insert(session_id.to_owned(), SessionHandle { incoming, stop });
        Ok((receiver, cancelled))
    }

    async fn remove(&self, session_id: &str) -> bool {
        let removed = if let Some(handle) = self.sessions.lock().await.remove(session_id) {
            let _ = handle.stop.send(true);
            true
        } else {
            false
        };
        // 会话已经不存在，它的暂存数据不可能再被消费；不在这里清掉，
        self.clear_overflow_for(session_id).await;
        removed
    }

    /// 事件循环每轮刷新排空账。
    pub fn publish_drain(&self, by_peer: std::collections::HashMap<String, usize>) {
        self.drain.publish(by_peer);
    }

    /// 关闭会话前等本 Peer 的待发数据全部交到 SCTP。
    pub async fn drain_before_close(&self) {
        match self.route.peer() {
            Some(peer) => {
                if !self.drain.wait(peer, CLOSE_DRAIN_TIMEOUT).await {
                    let left = self.drain.outstanding(peer);
                    warn!(
                        %peer,
                        outstanding = left,
                        timeout_s = CLOSE_DRAIN_TIMEOUT.as_secs(),
                        "关闭会话前等待排空超时，仍有代理数据未交到 SCTP；尾部可能截断"
                    );
                }
            }
            // `BySession` 路由共用全局单例 bridge（`TcpProxyTarget` 就是），
            None => {
                let (drained, left) = self.drain.wait_all(CLOSE_DRAIN_TIMEOUT).await;
                if !drained {
                    warn!(
                        outstanding = left,
                        timeout_s = CLOSE_DRAIN_TIMEOUT.as_secs(),
                        "关闭会话前等待全局排空超时，仍有代理数据未交到 SCTP；尾部可能截断"
                    );
                }
            }
        }
    }
    async fn close_and_notify(&self, session_id: &str) -> io::Result<()> {
        if self.remove(session_id).await {
            // **非阻塞**：调用方可能是事件循环（见 `LoopOutbox`）。
            self.send_from_loop(ProxyFrame::CloseSession {
                session_id: session_id.to_owned(),
            });
        }
        Ok(())
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    /// 会话已不存在/已关闭：回收并通知远端停止发送。
    async fn drop_session(&self, session_id: &str) -> io::Result<()> {
        // 未知或已关闭的 TCP 会话也需要通知远端停止发送。
        self.remove(session_id).await;
        self.send_from_loop(ProxyFrame::CloseSession {
            session_id: session_id.to_owned(),
        });
        Ok(())
    }

    /// 下游暂时收不动：暂存，等 `drain_overflow` 再推进。
    async fn stash_overflow(&self, session_id: &str, payload: Vec<u8>) -> bool {
        let len = payload.len();
        let current = self
            .overflow_bytes
            .load(std::sync::atomic::Ordering::Relaxed);
        if current >= OVERFLOW_HARD_LIMIT {
            warn!(
                %session_id,
                queued = current,
                incoming = len,
                "[ProxyOverflow] 下游长时间无法消费（暂存已满），关闭该会话"
            );
            return false;
        }
        self.overflow
            .lock()
            .await
            .entry(session_id.to_owned())
            .or_default()
            .push_back(payload);
        self.overflow_bytes
            .fetch_add(len, std::sync::atomic::Ordering::Relaxed);
        self.stashed_frames
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// 累计有多少帧走过暂存通路（单调递增，诊断用）。
    pub fn stashed_frames(&self) -> u64 {
        self.stashed_frames
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 暂存总量。事件循环用它做水位守卫：超过高水位就**不再读取**
    pub fn overflow_bytes(&self) -> usize {
        self.overflow_bytes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 暂存是否已超过高水位（应当暂停读取 DataChannel）。
    pub fn overflow_above_high_water(&self) -> bool {
        self.overflow_bytes() >= OVERFLOW_HIGH_WATER
    }

    /// 每轮事件循环调一次：把暂存的数据非阻塞地推进下游。
    pub async fn drain_overflow(&self) {
        // 关闭中的会话必须先收尾：它们可能已经没有暂存数据了（上轮就推完了），
        let retiring: Vec<String> = self.closing.lock().await.iter().cloned().collect();
        for session_id in retiring {
            self.push_overflow_for(&session_id).await;
            self.finalize_retired(&session_id).await;
        }
        if self.overflow_bytes() == 0 {
            return;
        }
        // 先取一份会话快照再进暂存区锁，避免与 `stash_overflow` 交叉持锁。
        let handles: Vec<(String, mpsc::Sender<Vec<u8>>)> = {
            let sessions = self.sessions.lock().await;
            self.overflow
                .lock()
                .await
                .keys()
                .filter_map(|id| {
                    sessions
                        .get(id)
                        .map(|handle| (id.clone(), handle.incoming.clone()))
                })
                .collect()
        };
        if handles.is_empty() {
            // 暂存的会话都没了：直接清空，别泄漏。
            let mut overflow = self.overflow.lock().await;
            let freed: usize = overflow
                .values()
                .flat_map(|queue| queue.iter().map(|chunk| chunk.len()))
                .sum();
            overflow.clear();
            self.overflow_bytes.fetch_sub(
                freed.min(self.overflow_bytes()),
                std::sync::atomic::Ordering::Relaxed,
            );
            return;
        }
        // 会话表里已经消失的条目不会再出现在 `handles` 里。它们必须在这里
        let live: std::collections::HashSet<&str> =
            handles.iter().map(|(id, _)| id.as_str()).collect();
        let orphan_freed = {
            let mut overflow = self.overflow.lock().await;
            let mut orphan_freed = 0usize;
            overflow.retain(|id, queue| {
                if live.contains(id.as_str()) {
                    true
                } else {
                    orphan_freed += queue.iter().map(Vec::len).sum::<usize>();
                    false
                }
            });
            orphan_freed
        };
        if orphan_freed > 0 {
            self.overflow_bytes.fetch_sub(
                orphan_freed.min(self.overflow_bytes()),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        for (session_id, incoming) in handles {
            let mut freed = 0usize;
            let mut closed = false;
            {
                let mut overflow = self.overflow.lock().await;
                if let Some(queue) = overflow.get_mut(&session_id) {
                    while let Some(chunk) = queue.pop_front() {
                        let len = chunk.len();
                        match incoming.try_send(chunk) {
                            Ok(()) => freed += len,
                            // 下游还收不动：放回队首，这一轮到此为止，绝不等待。
                            Err(mpsc::error::TrySendError::Full(chunk)) => {
                                queue.push_front(chunk);
                                break;
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                freed += len;
                                closed = true;
                                break;
                            }
                        }
                    }
                    if closed {
                        if let Some(rest) = overflow.remove(&session_id) {
                            freed += rest.iter().map(Vec::len).sum::<usize>();
                        }
                    } else if queue.is_empty() {
                        overflow.remove(&session_id);
                    }
                }
            }
            if freed > 0 {
                self.overflow_bytes.fetch_sub(
                    freed.min(self.overflow_bytes()),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
        }
    }

    /// 上层主动/被动两套桥接不共享会话表，需要按 ID 判断归属。
    pub async fn has_session(&self, session_id: &str) -> bool {
        self.sessions.lock().await.contains_key(session_id)
    }
}

/// 动态发布入口上的流量规则上下文：对象是发布方，而不是访问者。
struct ListenerTraffic {
    manager: Arc<TrafficManager>,
    peer_id: String,
    service_id: String,
}

/// 在本机端口接受 TCP 连接，并把连接映射到远端 DataChannel 会话。
pub struct TcpProxyListener {
    listener: TcpListener,
    target_port: u16,
    /// 被动服务（ToDesk 模式）访客入口：非空时每个会话携带该服务 ID，
    service_id: Option<String>,
    /// 带宽统计归属标签（阶段一）。
    bandwidth_tag: Option<(ServiceKind, String)>,
    /// 带宽统计器；关闭时 [`BandwidthTracker::record_upload`] 是空操作，
    bandwidth: Option<Arc<BandwidthTracker>>,
    bridge: ProxyBridge,
    policy: Option<Arc<PolicyManager>>,
    /// 动态发布入口的节点流量规则上下文（发布方 → 本节点 → 访问者）。
    traffic: Option<ListenerTraffic>,
    /// 关闭信号：`notify_waiters()` 后 [`Self::run`] 退出，listener 随任务
    shutdown: Arc<tokio::sync::Notify>,
}

/// 访问服务的本地入口登记：端口 + 会话代次 + 关闭信号。
#[derive(Clone)]
pub struct AccessListenerHandle {
    pub port: u16,
    pub generation: u64,
    pub shutdown: Arc<tokio::sync::Notify>,
}

impl AccessListenerHandle {
    /// 通知监听任务退出（端口随后释放）。
    pub fn close(&self) {
        // notify_one 会保存一个许可：即使此刻监听任务正忙于处理连接，
        self.shutdown.notify_one();
    }
}

impl TcpProxyListener {
    /// `listen_addr` 决定本地监听地址（端口 0 = 系统分配）；每个 TCP 会话
    pub async fn bind(
        listen_addr: impl tokio::net::ToSocketAddrs,
        target_port: u16,
        bridge: ProxyBridge,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(listen_addr).await?;
        Ok(Self {
            listener,
            target_port,
            service_id: None,
            bandwidth_tag: None,
            bandwidth: None,
            bridge,
            policy: None,
            traffic: None,
            shutdown: Arc::new(tokio::sync::Notify::new()),
        })
    }

    /// 监听任务的关闭句柄（可跨任务持有）。
    pub fn shutdown_handle(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shutdown)
    }

    /// 暂存区尚未交给下游的字节数：桥接循环据此向本地服务施加背压。
    pub fn pending_overflow_bytes(&self) -> usize {
        self.bridge.overflow_bytes()
    }

    /// 把暂存数据非阻塞推进下游。
    pub async fn drain_overflow(&self) {
        self.bridge.drain_overflow().await;
    }

    /// 动态入口：绑定（可能为随机端口）后回填会话声明的目标端口。
    pub fn set_target_port(&mut self, port: u16) {
        self.target_port = port;
    }

    /// 访客入口：绑定到对端被动服务的本地代理会话携带该服务 ID。
    pub fn set_service_id(&mut self, service_id: Option<String>) {
        self.service_id = service_id;
    }

    /// 设置带宽统计归属（阶段一）。
    pub fn set_bandwidth(
        &mut self,
        tracker: Option<Arc<BandwidthTracker>>,
        tag: Option<(ServiceKind, String)>,
    ) {
        self.bandwidth = tracker;
        self.bandwidth_tag = tag;
    }

    pub fn with_policy(mut self, policy: Arc<PolicyManager>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// 把动态入口绑定到节点流量规则。域名不在这里保存快照：每次建连时向
    /// `TrafficManager` 读取当前绑定集合，改域名/幂等重发后立即生效。
    pub fn set_published_traffic(
        &mut self,
        manager: Arc<TrafficManager>,
        peer_id: String,
        service_id: String,
    ) {
        if !manager.is_enabled() {
            self.traffic = None;
            return;
        }
        manager.observe_peer(&peer_id);
        self.traffic = Some(ListenerTraffic {
            manager,
            peer_id,
            service_id,
        });
    }

    fn open_traffic(&self) -> Option<Result<SessionTraffic, ()>> {
        let ctx = self.traffic.as_ref()?;
        if !ctx.manager.is_enabled() {
            return None;
        }
        let subject = traffic_policy::Subject {
            peer_id: ctx.peer_id.clone(),
            service_id: ctx.service_id.clone(),
            domains: ctx.manager.publish_domains(&ctx.peer_id, &ctx.service_id),
            // 发布方在帧里自报的 localaddr 不可信，目标 IP 规则只在真正解析
            // 出本地目标的发布方节点（TcpProxyTarget）上匹配。
            destination_ip: None,
            vip: false,
        };
        let day = ctx.manager.current_day();
        // 动态入口的 reader 是访问者：to_remote（reader→bridge）是访问者发往
        // 发布方，对发布方而言是下行；from_remote 才是发布方上行。
        let reader_flow =
            ctx.manager
                .open_flow(subject.clone(), traffic_policy::Direction::Download, day);
        let writer_flow = ctx
            .manager
            .open_flow(subject, traffic_policy::Direction::Upload, day);
        match (reader_flow, writer_flow) {
            (OpenFlow::Ready(download), OpenFlow::Ready(upload)) => {
                Some(Ok(SessionTraffic::new(download, upload)))
            }
            _ => Some(Err(())),
        }
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub async fn run(&self) -> io::Result<()> {
        loop {
            // 关闭信号：用户断开/删除组网时释放本地监听端口。
            let socket = tokio::select! {
                _ = self.shutdown.notified() => return Ok(()),
                accepted = self.listener.accept() => accepted?.0,
            };
            let traffic = match self.open_traffic() {
                Some(Ok(traffic)) => Some(traffic),
                Some(Err(())) => {
                    warn!("动态发布入口连接因节点流量规则被拒绝");
                    drop(socket);
                    continue;
                }
                None => None,
            };
            let active_connections = self.bridge.session_count().await as u32;
            // 公开的发布/动态入口才受全局连接数上限约束。ToDesk 式被动服务
            if let Some(policy) = &self.policy {
                if self.service_id.is_none() && !policy.check_connection_limit(active_connections) {
                    warn!("本地代理连接因策略上限被拒绝");
                    drop(socket);
                    continue;
                }
            }

            let session_id = Uuid::new_v4().to_string();
            let (incoming, stop) = self.bridge.register(&session_id).await?;
            let open = ProxyFrame::OpenSession {
                session_id: session_id.clone(),
                target_port: self.target_port,
                service_id: self.service_id.clone(),
            };
            if self.bridge.send(open).await.is_err() {
                self.bridge.remove(&session_id).await;
                return Err(std_io::Error::new(
                    std_io::ErrorKind::BrokenPipe,
                    "DataChannel 驱动已停止",
                ));
            }

            let bridge = self.bridge.clone();
            let policy = self.policy.clone();
            // 统计落点在**每个连接**上按当前配置重新取：开关可能在会话
            let bandwidth = self.bandwidth.clone();
            let bandwidth_tag = self.bandwidth_tag.clone();
            tokio::spawn(async move {
                let (reader, writer) = socket.into_split();
                if let Err(error) = pump_stream(
                    reader,
                    writer,
                    incoming,
                    stop,
                    &bridge.outbound,
                    bridge.route.clone(),
                    &session_id,
                    policy,
                    std::sync::Arc::new(BandwidthSink::new(bandwidth, bandwidth_tag)),
                    traffic,
                )
                .await
                {
                    debug!(%session_id, %error, "本地 TCP 代理连接结束");
                }
                // 关闭前必须等本 Peer 的待发数据全部交到 SCTP。
                bridge.drain_before_close().await;
                if let Err(error) = bridge.close_and_notify(&session_id).await {
                    warn!(%session_id, %error, "无法转发 CloseSession");
                }
            });
        }
    }
}

/// Web 发布后端首次协议探测的超时。
const WEB_TLS_PROBE_TIMEOUT: Duration = Duration::from_millis(800);
/// 连接 / 握手 HTTPS 本地后端的超时。
const WEB_TLS_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// 已建立的本地后端连接：明文 TCP 或 TLS。
enum TargetStream {
    Plain(TcpStream),
    Tls(tokio_rustls::client::TlsStream<TcpStream>),
}

/// 本地后端证书校验器：**接受任意证书**。
#[derive(Debug)]
struct AcceptAnyServerCert;

impl rustls::client::danger::ServerCertVerifier for AcceptAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 进程内复用的 TLS 客户端连接器（配置只构建一次）。
fn tls_connector() -> &'static tokio_rustls::TlsConnector {
    static CONNECTOR: OnceLock<tokio_rustls::TlsConnector> = OnceLock::new();
    CONNECTOR.get_or_init(|| {
        let config = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert))
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(config))
    })
}

/// 连接本地 HTTPS 后端并完成握手。
async fn connect_tls(
    address: SocketAddr,
) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let tcp = tokio::time::timeout(WEB_TLS_CONNECT_TIMEOUT, TcpStream::connect(address))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "连接 HTTPS 后端超时"))??;
    let server_name = rustls::pki_types::ServerName::try_from("localhost").map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
    })?;
    tokio::time::timeout(
        WEB_TLS_CONNECT_TIMEOUT,
        tls_connector().connect(server_name, tcp),
    )
    .await
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTPS 后端握手超时"))?
    .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

/// 连接 Web 发布的本地后端：首次自动探测 TLS，之后按缓存结果直连。
async fn connect_web_upstream(
    tls_targets: &Mutex<HashMap<u16, bool>>,
    key: u16,
    address: SocketAddr,
) -> std::io::Result<TargetStream> {
    // 先取出缓存值再 await：MutexGuard 不能跨 await 持有（否则同一入口的
    let known = {
        let cache = tls_targets.lock().await;
        cache.get(&key).copied()
    };
    match known {
        Some(true) => Ok(TargetStream::Tls(connect_tls(address).await?)),
        Some(false) => Ok(TargetStream::Plain(TcpStream::connect(address).await?)),
        None => {
            // 先试 TLS：成功说明本地是 HTTPS 后端（如 Tomcat 8443）。
            match tokio::time::timeout(WEB_TLS_PROBE_TIMEOUT, connect_tls(address)).await {
                Ok(Ok(stream)) => {
                    tls_targets.lock().await.insert(key, true);
                    Ok(TargetStream::Tls(stream))
                }
                // 握手失败/超时：按明文 HTTP 后端处理（如 Tomcat 8080）。
                _ => {
                    let stream = TcpStream::connect(address).await?;
                    tls_targets.lock().await.insert(key, false);
                    Ok(TargetStream::Plain(stream))
                }
            }
        }
    }
}

struct PendingTraffic {
    peer_id: String,
    service_id: Option<String>,
    domains: Vec<String>,
}

/// 接受远端建立会话请求，按发布映射表把会话转到本端本地服务。
pub struct TcpProxyTarget {
    /// 对端暴露端口 → 本端本地服务地址（发布服务映射表）。
    targets: Arc<Mutex<HashMap<u16, SocketAddr>>>,
    /// 被动服务（ToDesk 模式）映射：服务 ID → 本端本地服务地址。
    service_targets: Arc<Mutex<HashMap<String, SocketAddr>>>,
    /// Web 发布（`http`/`https`）的入口端口集合。
    web_targets: Arc<Mutex<HashSet<u16>>>,
    /// 入口端口 → 本地后端是否 TLS（缺省 = 尚未探测）。
    tls_targets: Arc<Mutex<HashMap<u16, bool>>>,
    bridge: ProxyBridge,
    policy: Option<Arc<PolicyManager>>,
    /// 带宽统计（阶段一）：统计器 + 按映射端口的发布归属 + 会话归属账本。
    bandwidth: SyncMutex<Option<Arc<BandwidthTracker>>>,
    publish_by_port: SyncMutex<HashMap<u16, (ServiceKind, String)>>,
    ledger: SessionLedger,
    /// 节点流量规则；未启用时转发路径不创建任何计量句柄。
    traffic: Option<Arc<TrafficManager>>,
    /// 建链前记下的来源；解析出实际目标地址后再绑定规则。
    traffic_pending: SyncMutex<HashMap<String, PendingTraffic>>,
    /// `new()` 传入的端口：发布映射未显式指定时，OpenSession 的 `target_port`
    default_port: u16,
}

impl TcpProxyTarget {
    /// 单映射快捷构造：`target_port`（0 语义见 [`Self::resolve_target`]）
    pub fn new(target_port: u16, bridge: ProxyBridge) -> Self {
        let mut targets = HashMap::new();
        targets.insert(target_port, SocketAddr::from(([127, 0, 0, 1], target_port)));
        Self {
            targets: Arc::new(Mutex::new(targets)),
            service_targets: Arc::new(Mutex::new(HashMap::new())),
            web_targets: Arc::new(Mutex::new(HashSet::new())),
            tls_targets: Arc::new(Mutex::new(HashMap::new())),
            bridge,
            policy: None,
            bandwidth: SyncMutex::new(None),
            publish_by_port: SyncMutex::new(HashMap::new()),
            ledger: SessionLedger::new(),
            traffic: None,
            traffic_pending: SyncMutex::new(HashMap::new()),
            default_port: target_port,
        }
    }

    /// 绑定带宽统计与发布映射归属（阶段一）。
    pub fn add_publish_bandwidth(
        &self,
        bandwidth: Option<Arc<BandwidthTracker>>,
        tag: Option<(ServiceKind, String)>,
    ) {
        *lock(&self.bandwidth) = bandwidth;
        if let Some(entry) = tag {
            lock(&self.publish_by_port).insert(self.default_port, entry);
        }
    }

    /// 取某条会话的下行计数落点。
    pub fn download_sink(&self, session_id: &str) -> Option<Arc<BandwidthSink>> {
        self.ledger.lookup(session_id)
    }

    /// 丢弃一条会话的归属（`CloseSession` 时调用）。
    pub fn forget_session(&self, session_id: &str) {
        self.ledger.forget(session_id);
        lock(&self.traffic_pending).remove(session_id);
    }

    /// 绑定一条发布映射的带宽归属（端口 → 服务）。
    pub async fn bind_publish_port(&self, port: u16, tag: (ServiceKind, String)) {
        lock(&self.publish_by_port).insert(port, tag);
    }

    /// 把一条已建立的会话绑定到发布服务（阶段一）。
    pub fn bind_publish_session(
        &self,
        session_id: &str,
        kind: ServiceKind,
        service_id: String,
        tracker: Option<Arc<BandwidthTracker>>,
    ) {
        if let Some(tracker) = tracker {
            let (enabled, counters) = tracker.bind_counters(kind, &service_id);
            self.ledger
                .bind_sink(session_id, Arc::new(BandwidthSink { enabled, counters }));
        }
    }

    /// 注册一条发布映射：对端端口 → 本端本地服务地址。
    pub async fn add_target(&self, port: u16, addr: SocketAddr) {
        self.targets.lock().await.insert(port, addr);
        // 同一入口端口可能被重新发布成不同协议：旧的 Web/TLS 判定必须
        self.web_targets.lock().await.remove(&port);
        self.tls_targets.lock().await.remove(&port);
    }

    /// 注册一条 **Web 发布**映射（`http`/`https`）。
    pub async fn add_web_target(&self, port: u16, addr: SocketAddr) {
        self.targets.lock().await.insert(port, addr);
        self.web_targets.lock().await.insert(port);
        self.tls_targets.lock().await.remove(&port);
    }

    /// 预热 Web 后端的协议探测：发布成功后在后台跑一次，后续真实请求
    pub async fn warm_web_target(&self, port: u16, addr: SocketAddr) {
        let _ = connect_web_upstream(&self.tls_targets, port, addr).await;
    }

    /// 注册一条被动服务映射：服务 ID → 本端本地服务地址。
    pub async fn add_service_target(&self, service_id: &str, addr: SocketAddr) {
        self.service_targets
            .lock()
            .await
            .insert(service_id.to_owned(), addr);
    }

    /// 按 OpenSession 声明的路由键解析本地目标。
    async fn resolve_target(
        &self,
        service_id: Option<&str>,
        target_port: u16,
    ) -> Option<(SocketAddr, u16)> {
        if let Some(service_id) = service_id {
            // 被动服务（9 位 ID + 密码）不是发布链路，端口键无意义。
            return self
                .service_targets
                .lock()
                .await
                .get(service_id)
                .copied()
                .map(|addr| (addr, 0));
        }
        let targets = self.targets.lock().await;
        if target_port == 0 {
            if targets.len() == 1 {
                targets.iter().next().map(|(port, addr)| (*addr, *port))
            } else {
                None
            }
        } else {
            targets
                .get(&target_port)
                .copied()
                .map(|addr| (addr, target_port))
        }
    }

    pub fn with_policy(mut self, policy: Arc<PolicyManager>) -> Self {
        self.policy = Some(policy);
        self
    }

    pub fn with_traffic(mut self, traffic: Arc<TrafficManager>) -> Self {
        self.traffic = Some(traffic);
        self
    }

    /// 节点流量规则管理器；供动态发布入口把转发流量纳入同一套规则。
    pub fn traffic_manager(&self) -> Option<Arc<TrafficManager>> {
        self.traffic.clone()
    }

    /// 暂存区尚未交给下游的字节数：桥接循环据此向本地服务施加背压。
    pub fn pending_overflow_bytes(&self) -> usize {
        self.bridge.overflow_bytes()
    }

    /// 把暂存数据非阻塞推进下游。
    pub async fn drain_overflow(&self) {
        self.bridge.drain_overflow().await;
    }

    /// 在已验证来源的会话建立前记下来源。规则要匹配实际目标地址，
    /// 所以等 OpenSession 解析出地址后再真正建桶和计数。
    pub fn prepare_traffic_session(
        &self,
        session_id: &str,
        peer_id: &str,
        service_id: Option<&str>,
        domains: Vec<String>,
    ) {
        let Some(manager) = &self.traffic else {
            return;
        };
        if !manager.is_enabled() {
            return;
        }
        lock(&self.traffic_pending).insert(
            session_id.to_owned(),
            PendingTraffic {
                peer_id: peer_id.to_owned(),
                service_id: service_id.map(str::to_owned),
                domains,
            },
        );
    }

    /// 返回 None 表示规则禁止这次连接；否则返回本次应使用的句柄。
    fn open_traffic_session(
        &self,
        session_id: &str,
        destination_ip: Option<std::net::IpAddr>,
    ) -> Option<Option<SessionTraffic>> {
        let pending = lock(&self.traffic_pending).remove(session_id)?;
        let manager = self.traffic.as_ref()?;
        let vip = manager.is_vip(&pending.peer_id);
        let subject = traffic_policy::Subject {
            peer_id: pending.peer_id,
            service_id: pending.service_id.unwrap_or_default(),
            domains: pending.domains,
            destination_ip,
            vip,
        };
        let day = manager.current_day();
        let upload = manager.open_flow(subject.clone(), traffic_policy::Direction::Upload, day);
        let download = manager.open_flow(subject, traffic_policy::Direction::Download, day);
        match (upload, download) {
            (OpenFlow::Ready(upload), OpenFlow::Ready(download)) => {
                Some(Some(SessionTraffic::new(upload, download)))
            }
            _ => Some(None),
        }
    }

    /// 接受并分发 DataChannel 帧。建立 TCP 连接在单独任务进行，不阻塞其它会话。
    pub async fn handle_frame(&self, frame: ProxyFrame) -> io::Result<()> {
        match frame {
            ProxyFrame::OpenSession {
                session_id,
                target_port,
                service_id,
            } => {
                // 路由键必须能解析（被动服务按 service_id、发布映射按
                let Some((address, target_key)) = self
                    .resolve_target(service_id.as_deref(), target_port)
                    .await
                else {
                    warn!(
                        %session_id,
                        ?service_id,
                        target_port,
                        "OpenSession 路由键未在映射表中，拒绝会话"
                    );
                    self.bridge
                        .send(ProxyFrame::CloseSession { session_id })
                        .await?;
                    return Ok(());
                };
                let traffic = match self.open_traffic_session(&session_id, Some(address.ip())) {
                    Some(None) => {
                        warn!(%session_id, "发布会话因节点流量规则被拒绝");
                        self.bridge
                            .send(ProxyFrame::CloseSession { session_id })
                            .await?;
                        return Ok(());
                    }
                    Some(Some(traffic)) => Some(traffic),
                    None => None,
                };
                let active_connections = self.bridge.session_count().await as u32;
                // 组网连接数上限保护的是公开的发布入口（service_id=None）。
                if let Some(policy) = &self.policy {
                    if service_id.is_none() && !policy.check_connection_limit(active_connections) {
                        warn!("远端代理连接因策略上限被拒绝");
                        self.bridge
                            .send(ProxyFrame::CloseSession { session_id })
                            .await?;
                        return Ok(());
                    }
                }
                let (incoming, mut stop) = self.bridge.register(&session_id).await?;
                let bridge = self.bridge.clone();
                let policy = self.policy.clone();
                // Web 发布后端可能是 HTTPS；普通 TCP/被动服务保持原样。
                let web = self.web_targets.lock().await.contains(&target_key);
                let tls_targets = Arc::clone(&self.tls_targets);
                // 宿主侧上行（本地服务 → 对端）必须在这里把计数落点解析好。
                let upload_sink = self
                    .ledger
                    .lookup(&session_id)
                    .unwrap_or_else(|| std::sync::Arc::new(BandwidthSink::new(None, None)));
                tokio::spawn(async move {
                    let connected = tokio::select! {
                        result = async {
                            if web {
                                connect_web_upstream(&tls_targets, target_key, address).await
                            } else {
                                TcpStream::connect(address).await.map(TargetStream::Plain)
                            }
                        } => result,
                        _ = stop.changed() => return, // 对方在连接期间关闭了会话
                    };
                    match connected {
                        Ok(socket) => {
                            if let Err(error) = run_target(
                                socket,
                                incoming,
                                stop,
                                &bridge,
                                &session_id,
                                policy,
                                upload_sink,
                                traffic,
                            )
                            .await
                            {
                                debug!(%session_id, %error, "目标 TCP 代理连接结束");
                            }
                        }
                        Err(error) => {
                            warn!(%session_id, %error, "无法连接本地目标服务: {:?}", address)
                        }
                    }
                    // 关闭前必须等待发数据全部交到 SCTP——**这是发送方路径**。
                    bridge.drain_before_close().await;
                    if let Err(error) = bridge.close_and_notify(&session_id).await {
                        warn!(%session_id, %error, "无法转发 CloseSession");
                    }
                });
                Ok(())
            }
            // 宿主侧下行统计**不在**这里：分发帧时 Data 直接进了桥接，
            frame => self.bridge.handle_frame(frame).await,
        }
    }
}

/// DataChannel 是消息接口，不是 AsyncRead/AsyncWrite；duplex 将它适配为字节流，
async fn run_target(
    socket: TargetStream,
    incoming: mpsc::Receiver<Vec<u8>>,
    stop: watch::Receiver<bool>,
    bridge: &ProxyBridge,
    session_id: &str,
    policy: Option<Arc<PolicyManager>>,
    // 宿主侧上行计数落点（本地服务 → 对端）：已解析好，热路径只剩原子加。
    upload_sink: Arc<BandwidthSink>,
    traffic: Option<SessionTraffic>,
) -> io::Result<()> {
    // 直接把 TCP/TLS 的读写半边交给 `pump_stream`，不要再经 `io::duplex` +
    match socket {
        TargetStream::Plain(socket) => {
            let (reader, writer) = socket.into_split();
            pump_stream(
                reader,
                writer,
                incoming,
                stop,
                &bridge.outbound,
                bridge.route.clone(),
                session_id,
                policy,
                upload_sink,
                traffic,
            )
            .await
        }
        TargetStream::Tls(socket) => {
            let (reader, writer) = tokio::io::split(socket);
            pump_stream(
                reader,
                writer,
                incoming,
                stop,
                &bridge.outbound,
                bridge.route.clone(),
                session_id,
                policy,
                upload_sink,
                traffic,
            )
            .await
        }
    }
}

/// 共用的有界、双向背压泵：TCP->mpsc->DataChannel 与 DataChannel->mpsc->TCP。
#[derive(Clone)]
pub struct BandwidthSink {
    /// 统计总开关的共享标志。
    enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 已解析的计数器；未配置统计范围时指向哑计数器（无人读取）。
    counters: Arc<crate::bandwidth::Counters>,
}

impl BandwidthSink {
    /// 构造落点。`tag` 为 `None`（不属于统计范围）时给出哑落点。
    pub fn new(tracker: Option<Arc<BandwidthTracker>>, tag: Option<(ServiceKind, String)>) -> Self {
        match (tracker, tag) {
            (Some(tracker), Some((kind, service_id))) => {
                let (enabled, counters) = tracker.bind_counters(kind, &service_id);
                Self { enabled, counters }
            }
            _ => Self::inactive(),
        }
    }

    /// 用已解析好的开关 + 计数器构造落点。
    pub fn from_parts(
        enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        counters: Arc<crate::bandwidth::Counters>,
    ) -> Self {
        Self { enabled, counters }
    }

    /// 不参与统计的落点。
    pub fn inactive() -> Self {
        Self {
            enabled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            counters: Arc::new(crate::bandwidth::Counters::default()),
        }
    }

    /// 统计上行字节；未配置统计范围或总开关关闭时为空操作。
    #[inline]
    pub fn record_upload(&self, bytes: usize) {
        if bytes != 0 && self.enabled.load(std::sync::atomic::Ordering::Relaxed) {
            self.counters.record_up(bytes as u64);
        }
    }

    /// 统计下行字节；未配置统计范围或总开关关闭时为空操作。
    #[inline]
    pub fn record_download(&self, bytes: usize) {
        if bytes != 0 && self.enabled.load(std::sync::atomic::Ordering::Relaxed) {
            self.counters.record_down(bytes as u64);
        }
    }

    /// 当前是否处于统计中。
    pub fn is_active(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// 上行生产侧的周期性诊断。
fn report_upload(
    session_id: &str,
    frames: u64,
    read_wait: std::time::Duration,
    send_wait: std::time::Duration,
    policy_wait: std::time::Duration,
    started: std::time::Instant,
) {
    info!(
        session_id,
        frames,
        read_wait_ms = read_wait.as_millis(),
        send_wait_ms = send_wait.as_millis(),
        policy_wait_ms = policy_wait.as_millis(),
        window_ms = started.elapsed().as_millis(),
        "[ProxyStats] 上行生产"
    );
}

async fn pump_stream<R, W>(
    mut reader: R,
    mut writer: W,
    mut incoming: mpsc::Receiver<Vec<u8>>,
    mut stop: watch::Receiver<bool>,
    outbound: &mpsc::Sender<RoutedFrame>,
    route: RouteTarget,
    session_id: &str,
    policy: Option<Arc<PolicyManager>>,
    bandwidth: Arc<BandwidthSink>,
    traffic: Option<SessionTraffic>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (mut upload_traffic, mut download_traffic) = match traffic {
        Some(traffic) => (Some(traffic.upload), Some(traffic.download)),
        None => (None, None),
    };
    // 双向累计字节，只为下面的诊断日志服务：截断发生时能立刻分辨
    let upstream_sent = portable_atomic::AtomicU64::new(0);
    let downstream_sent = portable_atomic::AtomicU64::new(0);

    let to_remote = async {
        let mut buf = [0_u8; STREAM_READ_BUFFER_SIZE];
        // 生产侧诊断：读了多少帧、读字节卡在哪一步、总共花了多久。
        let mut frames_out: u64 = 0;
        let mut read_wait = std::time::Duration::ZERO;
        let mut send_wait = std::time::Duration::ZERO;
        // 限速令牌桶的等待时间。必须单列，否则「被限速」和「链路卡死」在
        let mut policy_wait = std::time::Duration::ZERO;
        let mut started = std::time::Instant::now();
        loop {
            let t = std::time::Instant::now();
            let count = reader.read(&mut buf).await?;
            read_wait += t.elapsed();
            if count == 0 {
                report_upload(
                    session_id,
                    frames_out,
                    read_wait,
                    send_wait,
                    policy_wait,
                    started,
                );
                return Ok(());
            }
            if let Some(policy) = &policy {
                let t = std::time::Instant::now();
                policy.consume_bytes(count).await;
                policy_wait += t.elapsed();
            }
            // 本地应用 → 对端 = 上行。
            if let Some(traffic) = upload_traffic.as_mut() {
                traffic.wait_for_send(count as u64).await;
            }
            bandwidth.record_upload(count);
            upstream_sent.fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
            let t = std::time::Instant::now();
            outbound
                .send(RoutedFrame {
                    target: route.clone(),
                    frame: ProxyFrame::Data {
                        session_id: session_id.to_owned(),
                        payload: buf[..count].to_vec(),
                    },
                })
                .await
                .map_err(channel_closed)?;
            if let Some(traffic) = upload_traffic.as_mut() {
                traffic.record_sent(count as u64);
            }
            send_wait += t.elapsed();
            frames_out += 1;
            if frames_out % 64 == 0 {
                report_upload(
                    session_id,
                    frames_out,
                    read_wait,
                    send_wait,
                    policy_wait,
                    started,
                );
                read_wait = std::time::Duration::ZERO;
                send_wait = std::time::Duration::ZERO;
                started = std::time::Instant::now();
            }
        }
    };
    let from_remote = async {
        // **批量写**：`incoming` 里的块是 1KB（SCTP/MTU 分片），逐块
        const BATCH_MAX: usize = 64 * 1024;
        let mut batch: Vec<u8> = Vec::with_capacity(BATCH_MAX);
        loop {
            let Some(first) = incoming.recv().await else {
                break;
            };
            batch.clear();
            batch.extend_from_slice(&first);
            while batch.len() < BATCH_MAX {
                match incoming.try_recv() {
                    Ok(more) => batch.extend_from_slice(&more),
                    Err(_) => break,
                }
            }
            if let Some(traffic) = download_traffic.as_mut() {
                traffic.wait_for_send(batch.len() as u64).await;
            }
            writer.write_all(&batch).await?;
            if let Some(traffic) = download_traffic.as_mut() {
                traffic.record_sent(batch.len() as u64);
            }
            if let Some(policy) = &policy {
                policy.consume_bytes(batch.len()).await;
            }
            // 对端 → 本地应用 = 下行。
            bandwidth.record_download(batch.len());
            downstream_sent.fetch_add(batch.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        // `incoming` 的**所有 sender 都没了** —— 也就是桥接侧的会话已被回收
        warn!(
            session_id,
            upstream_bytes = upstream_sent.load(std::sync::atomic::Ordering::Relaxed),
            downstream_bytes = downstream_sent.load(std::sync::atomic::Ordering::Relaxed),
            "[ProxyEOF] 下行通道被关闭：桥接已回收该会话（不是对端正常关闭）。\
             尚未送达的字节将被丢弃，表现为下载被截断"
        );
        writer.shutdown().await
    };

    // 两个方向都 pin 住：`stop` 触发后还要能从 `from_remote` 手里
    let mut to_remote = Box::pin(to_remote);
    let mut from_remote = Box::pin(from_remote);

    let outcome = tokio::select! {
        result = &mut to_remote => result,
        result = &mut from_remote => result,
        _ = stop.changed() => {
            // **取消/关闭不等于允许截断。**
            match tokio::time::timeout(std::time::Duration::from_secs(2), &mut from_remote).await {
                Ok(result) => result,
                Err(_) => {
                    warn!(
                        session_id,
                        downstream_bytes =
                            downstream_sent.load(std::sync::atomic::Ordering::Relaxed),
                        "取消后 2s 内尾部数据仍未写完（本地对端不读），强制结束"
                    );
                    Ok(())
                }
            }
        }
    };

    // 谁先结束决定了截断的形态，这里明确记下来。
    info!(
        session_id,
        upstream = upstream_sent.load(std::sync::atomic::Ordering::Relaxed),
        downstream = downstream_sent.load(std::sync::atomic::Ordering::Relaxed),
        ok = outcome.is_ok(),
        "[ProxyStats] pump_stream 结束"
    );
    outcome
}

fn bad_frame(reason: impl std::fmt::Display) -> serde_json::Error {
    // 信封解析失败要归一成 serde_json::Error，让 `decode` 的调用方（主循环
    serde_json::from_str::<ProxyFrame>(&format!("{reason}")).unwrap_err()
}

fn channel_closed<T>(_: mpsc::error::SendError<T>) -> std_io::Error {
    std_io::Error::new(std_io::ErrorKind::BrokenPipe, "DataChannel 驱动已停止")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};

    /// **回归（Windows↔Windows E2E 卡死）：出站通道满时，循环绝不等待。**
    #[tokio::test]
    async fn closing_a_session_never_blocks_when_the_outbound_channel_is_full() {
        let (tx, mut rx) = mpsc::channel(1);
        let bridge = ProxyBridge::new(tx);
        bridge
            .send(ProxyFrame::Data {
                session_id: "occupied".to_owned(),
                payload: vec![0; 8],
            })
            .await
            .expect("先占用唯一槽位");

        // 未知会话的 Data → `drop_session` → 发 CloseSession。
        let handled = timeout(
            Duration::from_millis(500),
            bridge.handle_frame(ProxyFrame::Data {
                session_id: "ghost".to_owned(),
                payload: vec![1; 8],
            }),
        )
        .await;
        assert!(
            handled.is_ok(),
            "会话关闭路径不得阻塞事件循环（通道满时旧实现会永久挂住）"
        );

        // CloseSession 必须留在溢出队列里，而不是被丢掉。
        assert!(
            bridge.control_out_pending() >= 1,
            "通道满时 CloseSession 应进入事件循环出站队列"
        );
        // 腾出槽位后补发：CloseSession 必须真的发出去。
        let _ = rx.try_recv();
        bridge.flush_control_out();
        let mut saw_close = false;
        while let Ok(routed) = rx.try_recv() {
            if matches!(routed.frame, ProxyFrame::CloseSession { .. }) {
                saw_close = true;
            }
        }
        assert!(saw_close, "CloseSession 必须补发出去，不能被丢弃");
        assert_eq!(bridge.control_out_pending(), 0);
    }

    /// 发布映射表：多映射时按对端声明的端口解析；0/未知端口必须被拒绝。
    #[test]
    fn data_frames_are_split_below_the_mtu() {
        let session_id = "62b80ee3-d13d-4d7d-90d6-70aa3ebedc49";
        let payload: Vec<u8> = (0..8192_u32).map(|i| (i % 251) as u8).collect();
        let parts = ProxyFrame::Data {
            session_id: session_id.to_owned(),
            payload,
        }
        .split_for_sctp();
        assert!(parts.len() > 1, "8KB 必须被拆开");
        let mut rebuilt = Vec::new();
        for part in &parts {
            match part {
                ProxyFrame::Data {
                    session_id: id,
                    payload,
                } => {
                    assert_eq!(id, session_id, "拆分后每条都必须带完整 session_id");
                    assert!(
                        payload.len() <= DATA_CHUNK_PAYLOAD,
                        "单条载荷必须 ≤ MTU，实际 {}",
                        payload.len()
                    );
                    // 编码后的整条消息也要能进一个 MTU（含信封头）。
                    let encoded_len = part.encoded_len();
                    assert!(
                        encoded_len <= 1120,
                        "编码后的消息必须 ≤ str0m 的 MTU(1120)，实际 {encoded_len}"
                    );
                    rebuilt.extend_from_slice(payload);
                }
                other => panic!("拆分只应产出 Data 帧，实际 {:?}", other.session_id()),
            }
        }
        assert_eq!(rebuilt.len(), 8192, "拆分后总字节数必须不变");
        // 重复拼接必须与原载荷完全一致（字节流语义不能被破坏）。
        assert_eq!(
            rebuilt,
            (0..8192_u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>()
        );
    }

    /// 小于 MTU 的帧不该被拆（否则白白增加消息数）。
    #[test]
    fn small_frames_and_control_frames_are_not_split() {
        for frame in [
            ProxyFrame::Data {
                session_id: "s".into(),
                payload: vec![1_u8; DATA_CHUNK_PAYLOAD],
            },
            ProxyFrame::CloseSession {
                session_id: "s".into(),
            },
        ] {
            assert_eq!(frame.clone().split_for_sctp().len(), 1, "不应被拆分");
        }
    }

    #[test]
    fn data_frames_round_trip_without_json_inflation() {
        let session_id = "62b80ee3-d13d-4d7d-90d6-70aa3ebedc49";
        let payload: Vec<u8> = (0..8192_u32).map(|i| (i % 251) as u8).collect();
        let frame = ProxyFrame::Data {
            session_id: session_id.to_owned(),
            payload: payload.clone(),
        };
        let encoded = frame.encode().expect("编码不应失败");
        let overhead = 3 + session_id.len();
        assert_eq!(
            encoded.len(),
            overhead + payload.len(),
            "二进制信封必须零膨胀：serde_json 会把 Vec<u8> 编成 JSON 数组（约 3.5 倍）"
        );
        assert_eq!(
            frame.encoded_len(),
            encoded.len(),
            "encoded_len 必须与实际编码长度一致，否则队列上限形同虚设"
        );
        // 载荷含 0 / 引号 / 反斜杠等 JSON 敏感字节，必须原样还原。
        let decoded = ProxyFrame::decode(&encoded).expect("解码不应失败");
        match decoded {
            ProxyFrame::Data {
                session_id: id,
                payload: back,
            } => {
                assert_eq!(id, session_id);
                assert_eq!(back, payload);
            }
            other => panic!("期望 Data 帧，实际 {:?}", other.session_id()),
        }
    }

    /// 控制帧仍走 JSON 信封，且必须能原样往返。
    #[test]
    fn control_frames_round_trip_through_json_envelope() {
        for frame in [
            ProxyFrame::OpenSession {
                session_id: "s-1".into(),
                target_port: 9090,
                service_id: Some("e2e-tcp-pub".into()),
            },
            ProxyFrame::CloseSession {
                session_id: "s-1".into(),
            },
            ProxyFrame::EndpointHello {
                node: "peer_a".into(),
                addr: "127.0.0.1:9090".into(),
                role: "public".into(),
            },
        ] {
            let encoded = frame.encode().expect("控制帧编码不应失败");
            assert_eq!(encoded[0], TAG_JSON, "控制帧必须走 JSON 信封标签");
            let decoded = ProxyFrame::decode(&encoded).expect("控制帧解码不应失败");
            assert_eq!(
                decoded.session_id(),
                frame.session_id(),
                "控制帧往返后必须一致"
            );
        }
    }

    /// 畸形输入必须返回错误而不是 panic（帧来自网络，不可信）。
    #[test]
    fn malformed_envelopes_are_rejected_without_panicking() {
        for bad in [
            vec![],
            vec![TAG_BINARY_DATA],
            vec![TAG_BINARY_DATA, 5, 0],
            vec![TAG_JSON, 1, 2],
            vec![99, 0, 0, 0, 0],
        ] {
            assert!(ProxyFrame::decode(&bad).is_err(), "畸形帧必须报错: {bad:?}");
        }
    }

    #[tokio::test]
    async fn slow_downstream_never_parks_the_event_loop() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (_incoming, _stop) = bridge.register("s1").await?;
        // `incoming` 的接收端被丢弃了？不——这里保留 receiver 但**不消费**，
        let frame = ProxyFrame::Data {
            session_id: "s1".into(),
            payload: vec![1_u8; BUFFER_SIZE],
        };
        let overflowed_after = FRAME_CHANNEL_CAPACITY + 4;
        for index in 0..overflowed_after {
            let mut frame = frame.clone();
            if let ProxyFrame::Data { payload, .. } = &mut frame {
                payload[0] = index as u8;
            }
            // 每次都必须在有限时间内返回，绝不 await 等待。
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                bridge.handle_frame(frame.clone()),
            )
            .await
            .expect("下游收不动时 handle_frame 绝不能被挂住")?;
        }
        assert_eq!(
            bridge.overflow_bytes(),
            BUFFER_SIZE * (overflowed_after - FRAME_CHANNEL_CAPACITY),
            "超出 incoming 容量的部分必须进入暂存区"
        );
        Ok(())
    }

    /// 暂存区必须能被排空，且排空不阻塞——否则水位只会单边上涨。
    #[tokio::test]
    async fn overflow_drains_back_to_the_downstream() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (mut incoming, _stop) = bridge.register("s1").await?;
        let chunk = vec![9_u8; BUFFER_SIZE];
        for index in 0..(FRAME_CHANNEL_CAPACITY + 2) {
            let mut payload = chunk.clone();
            payload[0] = index as u8;
            bridge
                .handle_frame(ProxyFrame::Data {
                    session_id: "s1".into(),
                    payload,
                })
                .await?;
        }
        assert!(bridge.overflow_bytes() > 0, "应当有数据被暂存");
        // 消费端重新动起来：排空后暂存区必须归零。
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(bytes) = incoming.recv().await {
                assert_eq!(bytes[0], bytes[0]);
                bridge.drain_overflow().await;
                if bridge.overflow_bytes() == 0 {
                    break;
                }
            }
        })
        .await
        .expect("排空不应挂住");
        assert_eq!(bridge.overflow_bytes(), 0, "暂存区应已排空");
        Ok(())
    }

    /// **回归（短连接压测后整条发布链路静默卡死）**：下游会话已经关闭、
    #[tokio::test]
    async fn closed_downstream_clears_overflow_watermark() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (incoming, _stop) = bridge.register("s1").await?;
        for index in 0..(FRAME_CHANNEL_CAPACITY + 4) {
            bridge
                .handle_frame(ProxyFrame::Data {
                    session_id: "s1".into(),
                    payload: vec![index as u8; BUFFER_SIZE],
                })
                .await?;
        }
        assert!(bridge.overflow_bytes() > 0, "应有数据进入暂存区");
        drop(incoming);
        bridge.drain_overflow().await;
        assert_eq!(bridge.overflow_bytes(), 0, "关闭后的暂存必须清零");
        assert!(!bridge.overflow_above_high_water(), "水位必须回落");
        Ok(())
    }

    /// **回归（字节流错位 / 下载完的文件打不开）**：`incoming` 满时多出来的块
    #[tokio::test]
    async fn new_frame_never_overtakes_stashed_ones() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (mut incoming, _stop) = bridge.register("s1").await?;
        let chunk = |index: u8| ProxyFrame::Data {
            session_id: "s1".into(),
            payload: vec![index; DATA_CHUNK_PAYLOAD],
        };
        // 1) 灌满 `incoming`（容量 64）再多灌 3 块 → 后 3 块进暂存区。
        let stashed_blocks = 3u8;
        for index in 0..(FRAME_CHANNEL_CAPACITY as u8 + stashed_blocks) {
            bridge.handle_frame(chunk(index)).await?;
        }
        assert!(bridge.overflow_bytes() > 0, "后几块应当被暂存");
        // 2) 下游重新收得动：腾出几个位置（暂存区此刻还压着旧块）。
        let expected_total = FRAME_CHANNEL_CAPACITY + stashed_blocks as usize + 1;
        let mut seen: Vec<u8> = Vec::with_capacity(expected_total);
        for _ in 0..4 {
            let bytes = incoming.recv().await.expect("应当能收到块");
            seen.push(bytes[0]);
        }
        // 3) 新块到达：它必须排在暂存块之后。
        bridge.handle_frame(chunk(200)).await?;
        // 4) 读到全部交付完成：顺序必须严格递增（0,1,2,… 最后才是 200）。
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while seen.len() < expected_total {
                let Some(bytes) = incoming.recv().await else {
                    break;
                };
                seen.push(bytes[0]);
                bridge.drain_overflow().await;
            }
        })
        .await
        .expect("排空不应挂住");
        let mut ordered: Vec<u8> = (0..(FRAME_CHANNEL_CAPACITY as u8 + stashed_blocks)).collect();
        ordered.push(200);
        assert_eq!(
            seen, ordered,
            "交付顺序必须与生产顺序一致；新块插队就是字节流错位"
        );
        Ok(())
    }

    #[tokio::test]
    async fn published_target_map_resolves_by_port() -> io::Result<()> {
        let (outbound, mut sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        // new(0) 预置一条 0 映射；追加两条真实发布映射后共 3 条。
        let target = TcpProxyTarget::new(0, bridge.clone());
        target
            .add_target(8082, "127.0.0.1:9090".parse().expect("合法地址"))
            .await;
        target
            .add_target(8083, "127.0.0.1:9091".parse().expect("合法地址"))
            .await;

        // 多映射下 target_port = 0 无法歧义解析 → 拒绝。
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "auto".into(),
                target_port: 0,
                service_id: None,
            })
            .await?;
        assert!(matches!(
            sent.recv().await.map(|routed| routed.frame),
            Some(ProxyFrame::CloseSession { .. })
        ));

        // 未知端口 → 拒绝。
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "unknown".into(),
                target_port: 9999,
                service_id: None,
            })
            .await?;
        assert!(matches!(
            sent.recv().await.map(|routed| routed.frame),
            Some(ProxyFrame::CloseSession { .. })
        ));

        // 已发布的端口 → 解析到映射的本地服务并注册会话。
        let sink = TcpListener::bind("127.0.0.1:0").await?;
        let sink_port = sink.local_addr()?.port();
        target.add_target(8090, sink.local_addr()?).await;
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "mapped".into(),
                target_port: 8090,
                service_id: None,
            })
            .await?;
        assert_eq!(sink_port, sink.local_addr()?.port());
        assert!(bridge.has_session("mapped").await);
        Ok(())
    }

    /// **回归（尾部截断）**：`CloseSession` 到达时暂存区里剩下的数据必须
    #[tokio::test]
    async fn close_session_drains_pending_data_before_teardown() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (mut incoming, _stop) = bridge.register("s-close").await?;

        // 消费者**故意比生产者慢**：每收一帧就 yield 一次，于是 `incoming`
        let (got_tx, mut got_rx) = mpsc::channel::<usize>(1);
        let consumer = tokio::spawn(async move {
            let mut got = 0usize;
            while let Some(chunk) = incoming.recv().await {
                got += chunk.len();
                tokio::task::yield_now().await;
            }
            let _ = got_tx.send(got).await;
        });

        // 必须超过 `FRAME_CHANNEL_CAPACITY`(64)，否则数据全进了 `incoming`、
        let total = 400_usize;
        let payload = vec![7_u8; 1024];
        for _ in 0..total {
            bridge
                .handle_frame(ProxyFrame::Data {
                    session_id: "s-close".into(),
                    payload: payload.clone(),
                })
                .await?;
            // 模拟事件循环：每收一批入站帧就排一次暂存区。
            bridge.drain_overflow().await;
        }

        // 对端宣告"发完了"。此刻暂存区里几乎必然还有数据。
        bridge
            .handle_frame(ProxyFrame::CloseSession {
                session_id: "s-close".into(),
            })
            .await?;

        // 继续驱动排空，直到消费者收到全部数据、通道关闭。
        let received: usize;
        loop {
            bridge.drain_overflow().await;
            match tokio::time::timeout(Duration::from_millis(200), got_rx.recv()).await {
                Ok(Some(got)) => {
                    received = got;
                    break;
                }
                Ok(None) => panic!("统计通道意外关闭"),
                Err(_) => continue,
            }
        }
        consumer.await.map_err(std_io::Error::other)?;
        assert_eq!(
            received,
            total * payload.len(),
            "CloseSession 之后暂存数据必须全部写出，一个字节都不能丢"
        );
        assert_eq!(bridge.overflow_bytes(), 0);
        assert!(
            !bridge.has_session("s-close").await,
            "暂存区排空后会话应当被真正删除"
        );
        assert!(
            bridge.closing.lock().await.is_empty(),
            "关闭中集合不得留下悬挂项"
        );
        Ok(())
    }

    /// 关闭中的会话在**消费者已经退出**时也必须被收尾，不能永远滞留 ——
    #[tokio::test]
    async fn closing_session_is_finalized_when_consumer_is_gone() -> io::Result<()> {
        let (outbound, _sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let (incoming, _stop) = bridge.register("s-gone").await?;
        drop(incoming);

        bridge
            .handle_frame(ProxyFrame::CloseSession {
                session_id: "s-gone".into(),
            })
            .await?;
        assert!(!bridge.has_session("s-gone").await);
        assert!(
            bridge.closing.lock().await.is_empty(),
            "消费者已退出时不应留下悬挂的关闭中会话"
        );
        Ok(())
    }

    /// 被动服务（ToDesk 模式）路由：按 service_id 精确解析，未登记的
    #[tokio::test]
    async fn service_target_routes_by_service_id_only() -> io::Result<()> {
        let (outbound, mut sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let target = TcpProxyTarget::new(0, bridge.clone());
        let sink = TcpListener::bind("127.0.0.1:0").await?;
        target.add_target(8082, sink.local_addr()?).await;
        target
            .add_service_target("svc-ok", sink.local_addr()?)
            .await;

        // 未登记的服务 → 拒绝（即便端口 8082 存在发布映射也不放行）。
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "unknown-service".into(),
                target_port: 8082,
                service_id: Some("svc-missing".into()),
            })
            .await?;
        assert!(matches!(
            sent.recv().await.map(|routed| routed.frame),
            Some(ProxyFrame::CloseSession { .. })
        ));

        // 已登记的服务 → 注册会话并连向其本地地址。
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "visitor".into(),
                target_port: 0,
                service_id: Some("svc-ok".into()),
            })
            .await?;
        assert!(bridge.has_session("visitor").await);
        assert_eq!(bridge.session_count().await, 1);
        Ok(())
    }

    #[tokio::test]
    async fn reject_unapproved_port_and_unknown_session() -> io::Result<()> {
        let (outbound, mut sent) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let bridge = ProxyBridge::new(outbound);
        let target = TcpProxyTarget::new(9000, bridge.clone());
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "not-allowed".into(),
                target_port: 9001,
                service_id: None,
            })
            .await?;
        assert!(matches!(
            sent.recv().await.map(|routed| routed.frame),
            Some(ProxyFrame::CloseSession { .. })
        ));
        assert_eq!(bridge.session_count().await, 0);

        // 0 表示由隧道端决定目标端口，不随套件校验或拒绝。
        target
            .handle_frame(ProxyFrame::OpenSession {
                session_id: "auto-target".into(),
                target_port: 0,
                service_id: None,
            })
            .await?;
        assert_eq!(bridge.session_count().await, 1);

        bridge
            .handle_frame(ProxyFrame::Data {
                session_id: "unknown".into(),
                payload: vec![1, 2, 3],
            })
            .await?;
        assert!(matches!(
            sent.recv().await.map(|routed| routed.frame),
            Some(ProxyFrame::CloseSession { .. })
        ));
        Ok(())
    }

    /// 大响应体必须**逐字节完整**穿过整条代理链路——这是跨机卡死的回归防线。
    #[tokio::test]
    async fn large_response_is_delivered_without_truncation() -> io::Result<()> {
        /// 大于 `BUFFER_SIZE`(8KB) 与 `FRAME_CHANNEL_CAPACITY`(64) 的乘积，
        const PAYLOAD: usize = 2 * 1024 * 1024;

        let origin = TcpListener::bind("127.0.0.1:0").await?;
        let port = origin.local_addr()?.port();
        let origin_task = tokio::spawn(async move {
            let (socket, _) = origin.accept().await?;
            let (mut reader, mut writer) = io::split(socket);
            // 读掉请求头再整体写回，模拟 Tomcat 发大文件的形状。
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = reader.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
            }
            writer
                .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: ")
                .await?;
            writer.write_all(PAYLOAD.to_string().as_bytes()).await?;
            writer.write_all(b"\r\n\r\n").await?;
            // 内容用可校验的确定性序列，收端逐字节比对。
            let body: Vec<u8> = (0..PAYLOAD).map(|i| (i % 251) as u8).collect();
            writer.write_all(&body).await?;
            writer.shutdown().await?;
            io::Result::Ok(())
        });

        let (from_listener, mut listener_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (from_target, mut target_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let local = ProxyBridge::new(from_listener);
        let remote = ProxyBridge::new(from_target);
        let listener = TcpProxyListener::bind("127.0.0.1:0", port, local.clone()).await?;
        let address = listener.local_addr()?;
        let listener_task = tokio::spawn(async move { listener.run().await });
        let target = TcpProxyTarget::new(port, remote.clone());
        let remote_task = tokio::spawn(async move {
            while let Some(routed) = listener_frames.recv().await {
                let wire = routed.frame.encode().map_err(std_io::Error::other)?;
                target
                    .handle_frame(ProxyFrame::decode(&wire).map_err(std_io::Error::other)?)
                    .await?;
            }
            io::Result::Ok(())
        });
        let local_task = tokio::spawn({
            let local = local.clone();
            async move {
                while let Some(routed) = target_frames.recv().await {
                    local.handle_frame(routed.frame).await?;
                }
                io::Result::Ok(())
            }
        });

        timeout(Duration::from_secs(30), async {
            let mut client = TcpStream::connect(address).await?;
            client.write_all(b"GET /big.bin HTTP/1.0\r\n\r\n").await?;

            // 先跳过响应头，再精确读满 Content-Length 个字节。
            let mut received = Vec::new();
            let mut buf = [0_u8; 64 * 1024];
            let header_end = loop {
                let n = client.read(&mut buf).await?;
                if n == 0 {
                    return Err(std_io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "响应头未收全就断流",
                    ));
                }
                received.extend_from_slice(&buf[..n]);
                if let Some(pos) = received
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|p| p + 4)
                {
                    break pos;
                }
            };
            let header = String::from_utf8_lossy(&received[..header_end]).to_string();
            // 按行解析：`Content-Length` 与其值之间有空格，不能用
            let declared: usize = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())?
                })
                .expect("响应头缺少 Content-Length");
            assert_eq!(declared, PAYLOAD, "用例自身设置有误");

            while received.len() < header_end + PAYLOAD {
                let n = client.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            drop(client);
            origin_task.await.map_err(std_io::Error::other)??;

            let body = &received[header_end..];
            // 这是本用例的全部意义：一个字节都不能少。
            assert_eq!(
                body.len(),
                PAYLOAD,
                "大响应体被截断：收到 {} / 期望 {} 字节",
                body.len(),
                PAYLOAD
            );
            let expected: Vec<u8> = (0..PAYLOAD).map(|i| (i % 251) as u8).collect();
            assert_eq!(body, &expected[..], "大响应体内容错乱");

            while local.session_count().await != 0 || remote.session_count().await != 0 {
                tokio::task::yield_now().await;
            }
            io::Result::Ok(())
        })
        .await
        .map_err(std_io::Error::other)??;

        listener_task.abort();
        remote_task.abort();
        local_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn tcp_echo_round_trip_and_session_cleanup() -> io::Result<()> {
        let echo = TcpListener::bind("127.0.0.1:0").await?;
        let port = echo.local_addr()?.port();
        let echo_task = tokio::spawn(async move {
            let (socket, _) = echo.accept().await?;
            let (mut reader, mut writer) = io::split(socket);
            io::copy(&mut reader, &mut writer).await?;
            io::Result::Ok(())
        });

        let (from_listener, mut listener_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (from_target, mut target_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let local = ProxyBridge::new(from_listener);
        let remote = ProxyBridge::new(from_target);
        let listener = TcpProxyListener::bind("127.0.0.1:0", port, local.clone()).await?;
        let address = listener.local_addr()?;
        let listener_task = tokio::spawn(async move { listener.run().await });
        let target = TcpProxyTarget::new(port, remote.clone());
        let remote_task = tokio::spawn(async move {
            while let Some(routed) = listener_frames.recv().await {
                let wire = routed.frame.encode().map_err(std_io::Error::other)?;
                target
                    .handle_frame(ProxyFrame::decode(&wire).map_err(std_io::Error::other)?)
                    .await?;
            }
            io::Result::Ok(())
        });
        let local_task = tokio::spawn({
            let local = local.clone();
            async move {
                while let Some(routed) = target_frames.recv().await {
                    local.handle_frame(routed.frame).await?;
                }
                io::Result::Ok(())
            }
        });

        timeout(Duration::from_secs(5), async {
            let mut client = TcpStream::connect(address).await?;
            client.write_all(b"hello through DataChannel").await?;
            let mut response = [0_u8; 25];
            client.read_exact(&mut response).await?;
            assert_eq!(&response, b"hello through DataChannel");
            drop(client);
            echo_task.await.map_err(std_io::Error::other)??;
            while local.session_count().await != 0 || remote.session_count().await != 0 {
                tokio::task::yield_now().await;
            }
            io::Result::Ok(())
        })
        .await
        .map_err(std_io::Error::other)??;

        listener_task.abort();
        remote_task.abort();
        local_task.abort();
        Ok(())
    }

    /// 端到端计数：真实跑一遍 TCP 回显，两个方向的字节都必须落到统计器里。
    #[tokio::test]
    async fn bandwidth_counts_real_traffic_in_both_directions() -> io::Result<()> {
        let echo = TcpListener::bind("127.0.0.1:0").await?;
        let port = echo.local_addr()?.port();
        let echo_task = tokio::spawn(async move {
            let (socket, _) = echo.accept().await?;
            let (mut reader, mut writer) = io::split(socket);
            io::copy(&mut reader, &mut writer).await?;
            io::Result::Ok(())
        });

        let tracker = Arc::new(BandwidthTracker::new());
        // 再开开关，计数会是空的（这正是默认关闭换来的性能取舍）。
        tracker.set_enabled(true);
        let (from_listener, mut listener_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (from_target, mut target_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let local = ProxyBridge::new(from_listener);
        let remote = ProxyBridge::new(from_target);

        // 访问侧（上行）：本地监听器带 Access 归属。
        let mut listener = TcpProxyListener::bind("127.0.0.1:0", port, local.clone()).await?;
        let address = listener.local_addr()?;
        listener.set_bandwidth(
            Some(Arc::clone(&tracker)),
            Some((ServiceKind::Access, "svc-a".to_owned())),
        );
        let listener_task = tokio::spawn(async move { listener.run().await });

        // 宿主侧（下行）：目标按发布映射端口登记归属。
        let target = TcpProxyTarget::new(port, remote.clone());
        let target_task_tracker = Arc::clone(&tracker);
        let remote_task = tokio::spawn(async move {
            while let Some(routed) = listener_frames.recv().await {
                let wire = routed.frame.encode().map_err(std_io::Error::other)?;
                let decoded = ProxyFrame::decode(&wire).map_err(std_io::Error::other)?;
                // 复刻事件循环的行为：收到 OpenSession 时按 dynamic_entries
                if let ProxyFrame::OpenSession {
                    session_id,
                    service_id,
                    ..
                } = &decoded
                {
                    if service_id.is_none() {
                        target.bind_publish_session(
                            session_id,
                            ServiceKind::Publish,
                            "svc-p".to_owned(),
                            Some(Arc::clone(&target_task_tracker)),
                        );
                    }
                }
                target.handle_frame(decoded).await?;
            }
            io::Result::Ok(())
        });
        let local_task = tokio::spawn({
            let local = local.clone();
            async move {
                while let Some(routed) = target_frames.recv().await {
                    local.handle_frame(routed.frame).await?;
                }
                io::Result::Ok(())
            }
        });

        let payload = b"counted-payload";
        timeout(Duration::from_secs(5), async {
            let mut client = TcpStream::connect(address).await?;
            client.write_all(payload).await?;
            let mut response = vec![0_u8; payload.len()];
            client.read_exact(&mut response).await?;
            assert_eq!(&response, payload);
            drop(client);
            echo_task.await.map_err(std_io::Error::other)??;
            io::Result::Ok(())
        })
        .await
        .map_err(std_io::Error::other)??;

        listener_task.abort();
        remote_task.abort();
        local_task.abort();

        // 开启统计后重新取：关闭状态下 record_* 是空操作，这里必须先开。
        let samples = tracker.drain_samples();
        let access = samples
            .iter()
            .find(|sample| sample.kind == ServiceKind::Access)
            .expect("访问侧应记到流量");

        // 访问侧（本地代理）两个方向都由 `pump_stream` 记账。
        assert!(access.total_up > 0, "访问侧上行应被计入: {access:?}");
        assert!(
            access.total_down >= payload.len() as u64,
            "回程字节应计入访问侧下行: {access:?}"
        );

        // 宿主侧（发布方）不在这里断言：它的 Data **不经过**
        Ok(())
    }

    /// 统计默认关闭时，真实流量**不得**产生任何计数。
    #[tokio::test]
    async fn bandwidth_is_silent_until_enabled() -> io::Result<()> {
        let echo = TcpListener::bind("127.0.0.1:0").await?;
        let port = echo.local_addr()?.port();
        let echo_task = tokio::spawn(async move {
            let (socket, _) = echo.accept().await?;
            let (mut reader, mut writer) = io::split(socket);
            io::copy(&mut reader, &mut writer).await?;
            io::Result::Ok(())
        });

        let tracker = Arc::new(BandwidthTracker::new());
        let (from_listener, mut listener_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let (from_target, mut target_frames) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        let local = ProxyBridge::new(from_listener);
        let remote = ProxyBridge::new(from_target);
        let mut listener = TcpProxyListener::bind("127.0.0.1:0", port, local.clone()).await?;
        let address = listener.local_addr()?;
        listener.set_bandwidth(
            Some(Arc::clone(&tracker)),
            Some((ServiceKind::Access, "svc-a".to_owned())),
        );
        let listener_task = tokio::spawn(async move { listener.run().await });
        let target = TcpProxyTarget::new(port, remote.clone());
        let remote_task = tokio::spawn(async move {
            while let Some(routed) = listener_frames.recv().await {
                let wire = routed.frame.encode().map_err(std_io::Error::other)?;
                target
                    .handle_frame(ProxyFrame::decode(&wire).map_err(std_io::Error::other)?)
                    .await?;
            }
            io::Result::Ok(())
        });
        let local_task = tokio::spawn({
            let local = local.clone();
            async move {
                while let Some(routed) = target_frames.recv().await {
                    local.handle_frame(routed.frame).await?;
                }
                io::Result::Ok(())
            }
        });

        timeout(Duration::from_secs(5), async {
            let mut client = TcpStream::connect(address).await?;
            client.write_all(b"ignored-bytes").await?;
            let mut response = [0_u8; 13];
            client.read_exact(&mut response).await?;
            drop(client);
            echo_task.await.map_err(std_io::Error::other)??;
            io::Result::Ok(())
        })
        .await
        .map_err(std_io::Error::other)??;

        listener_task.abort();
        remote_task.abort();
        local_task.abort();

        assert!(!tracker.is_enabled(), "统计必须默认关闭");
        // 计数器条目在建链时就建好了（这样运行时开启开关能立刻接管已有会话），
        let samples = tracker.drain_samples();
        for sample in &samples {
            assert_eq!(sample.total_up, 0, "关闭时不得累计任何上行: {sample:?}");
            assert_eq!(sample.total_down, 0, "关闭时不得累计任何下行: {sample:?}");
        }
        assert!(
            samples.iter().all(|sample| sample.total_up == 0),
            "关闭状态下真实流量也不得留下任何计数"
        );
        Ok(())
    }

    /// Web 发布的后端是 HTTPS（Tomcat 8443）时，首次连接必须自动识别为
    #[tokio::test]
    async fn web_upstream_detects_an_https_backend() -> io::Result<()> {
        use tokio_rustls::TlsAcceptor;

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let cert =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("生成自签证书");
        let cert_der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
        let key = rustls::pki_types::PrivateKeyDer::from(
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()),
        );
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der], key)
            .expect("TLS 服务端配置");
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.expect("accept");
            let mut tls = acceptor.accept(socket).await.expect("TLS 握手");
            tls.write_all(b"ok").await.expect("写响应");
        });

        let cache = Mutex::new(HashMap::new());
        let stream = connect_web_upstream(&cache, 7, address).await?;
        match stream {
            TargetStream::Tls(mut stream) => {
                let mut payload = [0u8; 2];
                stream.read_exact(&mut payload).await?;
                assert_eq!(&payload, b"ok");
            }
            TargetStream::Plain(_) => panic!("HTTPS 后端应识别为 TLS"),
        }
        assert_eq!(cache.lock().await.get(&7), Some(&true));
        server.await.map_err(std_io::Error::other)?;
        Ok(())
    }

    /// 明文 HTTP 后端（Tomcat 8080）不能被误判成 TLS：探测失败后回退
    #[tokio::test]
    async fn web_upstream_falls_back_to_plain_http() -> io::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move {
            // 第一次是 TLS 探测（收到 ClientHello 后直接断开），第二次是
            for _ in 0..2 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buffer = [0u8; 128];
                let _ = socket.read(&mut buffer).await;
            }
        });

        let cache = Mutex::new(HashMap::new());
        let stream = connect_web_upstream(&cache, 8, address).await?;
        assert!(
            matches!(stream, TargetStream::Plain(_)),
            "明文后端应回退为 Plain"
        );
        assert_eq!(cache.lock().await.get(&8), Some(&false));
        drop(stream);
        server.await.map_err(std_io::Error::other)?;
        Ok(())
    }

    /// 回归：动态发布入口必须按**发布方**身份和 ServedPublish 域名应用
    /// 节点流量规则，而不是只在发布方自己的 TcpProxyTarget 上生效。
    #[tokio::test]
    async fn published_listener_traffic_applies_to_publisher_and_served_domains() {
        use traffic_policy::{Action, Direction, DomainPattern, Quota, Rule, RuleSet, Selector};

        let manager = Arc::new(TrafficManager::new());
        let (tx, _rx) = mpsc::channel(4);
        let mut listener = TcpProxyListener::bind("127.0.0.1:0", 0, ProxyBridge::new(tx))
            .await
            .expect("绑定测试监听器");
        listener.set_published_traffic(
            Arc::clone(&manager),
            "client-a".to_owned(),
            "svc-1".to_owned(),
        );

        let rule = Rule {
            id: "quota".into(),
            enabled: true,
            selector: Selector {
                peers: vec!["client-a".into()],
                ..Selector::default()
            },
            direction: Direction::Both,
            base_rate_kbps: None,
            daily_quota: Some(Quota {
                bytes: 32,
                exceeded: Action::BlockNewFlows,
            }),
        };
        manager
            .replace_rules(RuleSet::new(vec![rule]).expect("规则合法"), None)
            .expect("安装规则");

        let first = listener
            .open_traffic()
            .expect("有规则时必须生成流量句柄")
            .expect("首次连接放行");
        first.upload.record_sent(16);
        first.download.record_sent(16);
        {
            let usage = manager.usage();
            assert_eq!(usage.len(), 1);
            assert_eq!(usage[0].rule_id, "quota");
            assert_eq!(usage[0].peer_id, "client-a");
            assert_eq!(usage[0].used_bytes, 32);
        }
        assert!(
            listener
                .open_traffic()
                .expect("有规则时必须生成流量句柄")
                .is_err(),
            "额度耗尽后新的发布入口连接必须被阻断"
        );
        drop(first);

        // 域名条件依赖发布记录回填：未回填时不命中，回填后立即命中。
        let manager2 = Arc::new(TrafficManager::new());
        let (tx2, _rx2) = mpsc::channel(4);
        let mut listener2 = TcpProxyListener::bind("127.0.0.1:0", 0, ProxyBridge::new(tx2))
            .await
            .expect("绑定第二个测试监听器");
        listener2.set_published_traffic(
            Arc::clone(&manager2),
            "client-a".to_owned(),
            "svc-http".to_owned(),
        );
        let domain_rule = Rule {
            id: "domain".into(),
            enabled: true,
            selector: Selector {
                domains: vec![DomainPattern::Exact("abc.traffic.test".into())],
                ..Selector::default()
            },
            direction: Direction::Both,
            base_rate_kbps: None,
            daily_quota: Some(Quota {
                bytes: 1_000_000,
                exceeded: Action::BlockNewFlows,
            }),
        };
        manager2
            .replace_rules(RuleSet::new(vec![domain_rule]).expect("规则合法"), None)
            .expect("安装域名规则");

        let unmatched = listener2
            .open_traffic()
            .expect("有规则时必须生成流量句柄")
            .expect("无域名规则时放行");
        unmatched.upload.record_sent(64);
        assert!(
            manager2.usage().is_empty(),
            "域名尚未回填时不应命中域名规则"
        );
        drop(unmatched);

        manager2.set_publish_domains("client-a", "svc-http", vec!["abc.traffic.test".to_owned()]);
        let matched = listener2
            .open_traffic()
            .expect("有规则时必须生成流量句柄")
            .expect("域名匹配时放行");
        matched.upload.record_sent(64);
        let usage = manager2.usage();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].rule_id, "domain");
        assert_eq!(usage[0].used_bytes, 64);
    }
}
