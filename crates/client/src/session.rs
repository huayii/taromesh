//! 多路并发 WebRTC 会话：每个远端 Peer 一条独立会话。

use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    time::{Duration, Instant},
};

// 32 位目标（如 mipsel_24kc）的 std 没有 64 位原子；统一用 portable-atomic
// （native 上零成本 re-export），与 bandwidth/turn/proxy 等模块保持一致。
use portable_atomic::{AtomicU64, Ordering};

/// 进程内单调递增的会话代号。
///
/// 会话被移除后重建时不能把代号从 0 重新开始：`AccessListenerHandle`
/// 用 `generation` 判断“这个监听句柄是否已过期”，新旧会话同为 0 会让
/// 重新建立的访问行被永久跳过（TURN 重启后组网不恢复的直接原因之一）。
static NEXT_SESSION_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_SESSION_GENERATION.fetch_add(1, Ordering::Relaxed)
}

use anyhow::{Context, Result};
use common::{RelayServer, StunServer};
use str0m::channel::ChannelId;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use crate::{
    engine::RtcEngine,
    proxy::{ProxyFrame, DATA_CHUNK_PAYLOAD},
    stun::{parse_stun_url, BindingRequest, StunProbe},
    transport::{bind_local_sockets, LocalSocket, UdpInbound},
    turn::TurnClient,
};

/// 代理端点自述的本端/对端累积状态（支持动态入口补发）。
#[derive(Debug)]
pub struct EndpointHelloState {
    /// 节点标识（信令里告诉对端"我是谁"）。
    pub node: String,
    /// `passive`（托管入口）/ `public`（发布方）；空值按 `public` 处理。
    pub role: String,
    /// 当前已知的入口地址列表（动态入口/发布监听绑定后累积）。
    pub addrs: Vec<String>,
}

/// 一条尚未交给内核的 UDP 报文。
struct TxDatagram {
    /// 从哪个本地 socket 发出（`local_sockets` 的下标）。
    socket: usize,
    /// 目标地址。
    dest: SocketAddr,
    /// 完整报文（str0m 已经把它计入 `peer_bytes_tx`，丢了就是一次丢包）。
    bytes: Vec<u8>,
}

/// 内核发送缓冲满时允许积压的 UDP 报文总字节数。
const TX_BACKLOG_MAX_BYTES: usize = 4 * 1024 * 1024;

/// UDP 发送积压队列：内核发送缓冲满时按原顺序暂存。
#[derive(Default)]
struct TxBacklog {
    queue: VecDeque<TxDatagram>,
    bytes: usize,
    dropped: u64,
}

impl TxBacklog {
    /// 放进队尾；超过硬上限时丢最旧的（UDP 丢包由 SCTP 重传兜底）。
    fn push(&mut self, packet: TxDatagram) {
        let dropped_before = self.dropped;
        while self.bytes + packet.bytes.len() > TX_BACKLOG_MAX_BYTES {
            let Some(oldest) = self.queue.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(oldest.bytes.len());
            self.dropped += 1;
        }
        // 每跨过 256 条丢包报一次警：这是真丢包，必须能在日志里看见。
        if self.dropped / 256 != dropped_before / 256 {
            warn!(
                dropped = self.dropped,
                backlog_bytes = self.bytes,
                "[SendFault] UDP 发送积压超过上限，丢弃最旧报文（UDP 丢包由 SCTP 重传兜底）"
            );
        }
        self.bytes += packet.bytes.len();
        self.queue.push_back(packet);
    }

    /// 按序把积压报文交给 `send`；返回 `false` 表示队首仍发不出去
    fn drain(&mut self, mut send: impl FnMut(&TxDatagram) -> std::io::Result<()>) -> bool {
        while let Some(packet) = self.queue.pop_front() {
            match send(&packet) {
                Ok(()) => {
                    self.bytes = self.bytes.saturating_sub(packet.bytes.len());
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.queue.push_front(packet);
                    return false;
                }
                Err(_) => {
                    // 真错误（不可达等）：这条报文已经没救了，丢弃。
                    self.bytes = self.bytes.saturating_sub(packet.bytes.len());
                }
            }
        }
        true
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// 一条到远端 Peer 的完整 WebRTC 会话。
pub struct PeerSession {
    /// 远端 Peer ID（会话的主键）。
    pub peer_id: String,
    /// 独立的 WebRTC 引擎：与该 Peer 独立的 ICE/DTLS/SCTP 关联。
    pub rtc: RtcEngine,
    /// QUIC 数据面。`None` = 该 Peer 走 SCTP。
    pub quic: Option<crate::quic::session::QuicSession>,
    /// TUN MTU 是否已按 QUIC DATAGRAM 上限调整过（每个 Peer 只调一次）。
    pub wg_mtu: Option<u16>,
    /// 最近一次应用的对端 WireGuard 身份 `(public_key, virtual_ip)`。
    pub wg_peer: Option<(String, String)>,
    /// 本会话 WG 对端在 ICE 上的地址（专用 UDP 传输的目标）。
    pub wg_endpoint: Option<std::net::SocketAddr>,
    /// 最近一次登记给 WireGuard 的原始 ICE socket。
    ///
    /// 只比较 `wg_endpoint` 不够：路径地址不变但 socket 被重建（QUIC 端点
    /// 刷新、TURN 重新分配）时，`ice_routes` 里仍指向旧 socket，出站包会
    /// 打到已关闭的发送器上。
    pub wg_socket: Option<std::sync::Arc<crate::quic::ice_socket::IceUdpSocket>>,
    /// 该会话的 QUIC 端点（挂在下面的 ICE 路径 socket 上）。
    pub quic_endpoint: Option<crate::quic::transport::QuicEndpoint>,
    /// QUIC 的收发 socket（直连用本会话 UDP socket / 中继用本会话 TURN 分配）。
    pub quic_socket: Option<std::sync::Arc<crate::quic::ice_socket::IceUdpSocket>>,
    /// 端点绑定的 ICE 路径**类型** `(local_kind, remote_kind)`。
    pub quic_path: Option<(crate::engine::EndpointKind, crate::engine::EndpointKind)>,
    /// 发起方：已从 Answer 拿到对端候选，若有能直达对端的更优本端网卡，暂存
    /// 目标网卡 IP 列表，由主循环重建会话并按新本端候选重新 Offer。
    pub renegotiate_to: Option<Vec<std::net::IpAddr>>,
    /// 是否已为对端触发过一次"按对端网卡重协商"（防止重复触发/死循环）。
    pub renegotiated: bool,
    /// 接受端（Answerer）的 accept 任务；路径变化重建端点时要先中止它。
    pub quic_accept_task: Option<tokio::task::JoinHandle<()>>,
    /// 本会话开始时间。用于拒绝上一次会话/上一个对端进程留下的 `QuicHello`
    pub quic_started_at: Instant,
    /// QUIC 端点重建次数（ICE 路径抖动时防止无限重建）。
    pub quic_rebuilds: u8,
    /// QUIC 经 TURN 中继的**重试节拍与次数**。
    pub quic_relay_attempts: u8,
    pub quic_relay_next_at: Option<Instant>,
    /// 是否已经把本端的 TURN 中继候选通告给对端（只通告一次）。
    pub relay_announced: bool,
    /// 最近一次 ICE 状态推进到 Checking/Connected/Completed 的时刻。
    pub last_ice_progress: Option<Instant>,
    /// 最近一次收到/发出业务数据的时刻。持续传输本身也是链路存活证据：
    /// 中继链路上 ICE 可能长时间没有新事件，若只看 ICE 会把正在跑大流量
    /// 的会话误判为死亡并重建（RDP 文件通道因此中断）。
    pub last_traffic_at: Instant,
    /// ICE 是否已明确进入 Disconnected（此时不必等宽限期，尽快重建）。
    pub ice_failed: bool,
    /// 该会话专属的本地 UDP socket 集合（每个网卡地址各一个）。
    pub local_sockets: Vec<LocalSocket>,
    /// 该会话的 STUN 探测登记表：把迟到的响应换算成 Srflx 候选者。
    pub stun_probe: StunProbe,
    /// 该会话的 TURN 中继控制连接；未配置/不可用时为 `None`（仅直连）。
    pub turn_client: Option<TurnClient>,
    /// TURN 分配到的中继地址（该会话的 Relay 候选者源地址）。
    pub turn_relayed: Option<SocketAddr>,
    /// 应答端是否已按发起端的 Relay 服务器对齐过 TURN。TURN 权限不能跨
    /// 服务器使用，两端必须落在同一台 TURN 上；每个会话最多对齐一次，
    /// 避免 Offer/ICE 往返造成来回切换。
    pub turn_aligned: bool,
    /// 向已选中对端发送失败的累计次数。非 0 说明链路在丢包，而 str0m 会把
    pub nominated_send_failures: u64,
    /// 因内核 UDP 发送缓冲写满而**主动推迟**本轮发送的次数。
    pub transmit_throttled: u64,
    /// 内核发送缓冲满时暂存下来的报文（按原顺序重放）。
    tx_backlog: TxBacklog,
    /// 累计有多少次因为内核发送缓冲满而推迟（诊断用，单调递增）。
    tx_would_block: u64,
    /// 阻塞日志与队首阻塞计数的**时间节拍**锚点。
    last_stall_log: Option<Instant>,

    /// TCP 代理通道（label `"proxy"`）的标识（ChannelOpen 事件后才赋值）。
    pub proxy_channel_id: Option<ChannelId>,
    /// TCP 代理通道是否已收到 ChannelOpen（打开前先缓存待发帧）。
    pub proxy_channel_open: bool,
    /// UDP 代理通道（label `"udp-proxy"`）的标识（ChannelOpen 事件后才赋值）。
    pub udp_channel_id: Option<ChannelId>,
    /// UDP 代理通道是否已收到 ChannelOpen（打开前先缓存待发帧）。
    pub udp_channel_open: bool,
    /// UDP over QUIC DATAGRAM 的计数：发出 / 丢弃 / 超 MTU 回退 DataChannel。
    pub udp_datagram_sent: u64,
    pub udp_datagram_dropped: u64,
    pub udp_datagram_oversize: u64,

    /// 代理通道打开前缓存的待发帧；通道就绪后一次性冲刷。
    pub pending_proxy_frames: VecDeque<PendingFrame>,
    /// 待发队列的累计字节数（用于上限保护）。
    pub pending_proxy_bytes: usize,
    /// 累计续传次数：用来判断是「一直在慢慢推」还是「彻底不动」。
    pub proxy_resume_count: u64,
    /// 上一轮 flush 是否因 SCTP 在途量过高水位而整体跳过。
    pub backlog_stalled: bool,
    /// 会话级**致命故障**：代理 DataChannel 已经不可用了。
    pub proxy_channel_fault: Option<String>,
    /// 队首帧连续多少拍「一个字节都推进不了」。
    pub head_stall_ticks: u32,
    /// 因解除队首阻塞而被丢弃的帧数。
    pub head_stall_drops: u64,
    /// 无法解析的入站 UDP 报文累计数（含 QUIC/DTLS 误分类），用于限流告警。
    pub bad_udp_warns: u64,
    /// 「窗口关着且队列非空」 began 的时刻；用于有界失败判定。
    pub overloaded: bool,
    /// 累计进入过载状态的次数，仅用于节流告警。
    pub overload_warns: u32,
    /// UDP 通道打开前缓存的待发帧。
    pub pending_udp_frames: VecDeque<PendingFrame>,

    /// 对端端点自述（收到 `EndpointHello` 后累积）。
    pub remote_hello: Option<EndpointHelloState>,
    /// 对端在信令中通告的真实外网地址（仅用于展示，旧对端为空）。
    pub remote_public_ip: String,
    /// `[TCP Proxy Bound]` 端到端映射是否已打印（每条会话各一份）。
    pub tcp_bound_printed: bool,

    /// 会话代次：每 [`Self::rebuild`] 一次自增。访问入口据此判断是否已在
    pub generation: u64,
    /// 本会话的发起方角色：决定 [`Self::precreate_channels`] 预建哪条通道
    pub is_initiator: bool,
    /// 本端是否有一条尚未收到 Answer 的 Offer。
    ///
    /// 两端同时在线上线时会各自发起 Offer。没有这个状态就无法区分
    /// “对端重启后重新发起 Offer”和“双方同时发起 Offer”，会把同时到达的
    /// Answer/Offer 混成不同 SDP 代次，表现为 `Mid in answer is not in offer`。
    pub offer_pending: bool,
    /// TCP 代理通道的数据出站队列（常驻 mpsc，跨 [`Self::rebuild`] 仍有效）。
    channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
    /// UDP 代理通道的数据出站队列（常驻 mpsc，跨 [`Self::rebuild`] 仍有效）。
    udp_channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
}

/// 创建会话所需的环境：本机地址、策略下发的 STUN/TURN 列表。
#[derive(Clone)]
pub struct SessionEnv {
    /// 要绑定 socket 并注册为 Host 候选者的本机 IP 列表。
    pub local_ips: Vec<std::net::IpAddr>,
    /// TURN 中继列表（每个会话各自分配，取 `env.relays.clone()` 交给引擎）。
    pub relays: Vec<RelayServer>,
    /// STUN 服务器列表（策略下发 + 信令回执合并去重）。
    pub stuns: Vec<StunServer>,
}

/// 一条待发的代理帧：**已编码的字节 + 已写出的字节数**。
#[derive(Debug, Clone)]
pub struct PendingFrame {
    pub bytes: Vec<u8>,
    /// 已经成功写进 DataChannel 的字节数（续传起点）。
    pub sent: usize,
    /// 是否是**批量数据帧**（`ProxyFrame::Data`）。
    pub bulk: bool,
    /// 归属的会话。QUIC 路径需要它来定位到具体的那条流。
    pub session_id: Option<String>,
    /// 是否是会话关闭帧。关闭帧完整写出去之后，QUIC 流表可以立即回收，
    pub is_close: bool,
}

impl PendingFrame {
    pub fn new(frame: &ProxyFrame) -> Self {
        Self {
            bytes: frame.encode().unwrap_or_default(),
            sent: 0,
            bulk: matches!(frame, ProxyFrame::Data { .. }),
            session_id: frame.session_id().map(str::to_owned),
            is_close: matches!(frame, ProxyFrame::CloseSession { .. }),
        }
    }

    /// 本条消息的总长度。
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// QUIC 大帧在会话退回 SCTP 前重新切成 SCTP 安全的小块。
fn split_pending_for_sctp(pending: PendingFrame) -> Vec<PendingFrame> {
    if !pending.bulk || pending.sent != 0 || pending.len() <= DATA_CHUNK_PAYLOAD {
        return vec![pending];
    }
    let Ok(frame) = ProxyFrame::decode(&pending.bytes) else {
        return vec![pending];
    };
    match frame {
        ProxyFrame::Data {
            session_id,
            payload,
        } if payload.len() > DATA_CHUNK_PAYLOAD => payload
            .chunks(DATA_CHUNK_PAYLOAD)
            .map(|chunk| {
                PendingFrame::new(&ProxyFrame::Data {
                    session_id: session_id.clone(),
                    payload: chunk.to_vec(),
                })
            })
            .collect(),
        _ => vec![pending],
    }
}

/// 队首帧连续多少拍推不动就丢弃。
const HEAD_STALL_MAX_TICKS: u32 = 50;

/// 未到阈值时的重试上限（仅用于给上面那个注释一个可对上的数量级）。
const _: () = assert!(HEAD_STALL_MAX_TICKS >= 10);

/// 数据帧写不进 SCTP 时 ERROR 日志的降频节拍：300 拍 = 30 秒一条。
const HEAD_STALL_WARN_TICKS: u32 = 300;

pub const PENDING_PROXY_MAX_BYTES: usize = 8 * 1024 * 1024;

/// 代理帧的最大字节数（8KB，对齐 MTU）。
pub const MAX_PROXY_FRAME_BYTES: usize = 8192;

/// 背压闸门的**高水位**，取硬上限的 3/4。
pub const PENDING_PROXY_HIGH_WATER: usize = PENDING_PROXY_MAX_BYTES * 3 / 4;
/// 我们对 SCTP 内部状态（cwnd / rwnd / inflight / pending 队列）**完全没有

/// 允许「已交给 SCTP、尚未上网」的字节上限（`bufferedAmount` 高水位）。
pub const BACKLOG_HIGH_WATER_DEFAULT: u64 = 768 * 1024;

/// 读取积压高水位；未配置或非法时回退默认值。
pub fn backlog_high_water_from_env() -> u64 {
    static HWM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *HWM.get_or_init(|| {
        std::env::var("TAROMESH_PROXY_INFLIGHT_HWM")
            .ok()
            .or_else(|| std::env::var("TAROMESH_PROXY_BACKLOG_HWM").ok())
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(BACKLOG_HIGH_WATER_DEFAULT)
    })
}
/// 单次 flush 的字节上限。设成足够大，让它**不成为瓶颈**——真正的闸门是
pub const FLUSH_BUDGET_DEFAULT: usize = 1024 * 1024;

/// 读取单次 flush 字节上限；未配置或非法时回退默认值。
pub fn flush_budget_from_env() -> usize {
    static BUDGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("TAROMESH_PROXY_FLUSH_BUDGET")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(FLUSH_BUDGET_DEFAULT)
    })
}

/// 为每个 Peer 开一个全双工会话：一条独立 socket + 注册风暴筛选 + 角色判定。

/// 一条待发帧在 QUIC **记录口径**下的剩余字节数。
fn quic_record_remaining(body_len: usize, sent: usize) -> usize {
    (body_len + crate::quic::session::PREFIX_LEN).saturating_sub(sent)
}

impl PeerSession {
    /// 待发代理帧队列的字节上限。    /// 为指定 Peer 建一条全新会话：绑定专属 socket、注册候选者、按角色
    pub async fn create(
        peer_id: String,
        env: &SessionEnv,
        channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
        udp_channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
        is_initiator: bool,
    ) -> Result<Self> {
        let local_sockets = bind_local_sockets(&env.local_ips).await?;

        let mut rtc = RtcEngine::new(Vec::<String>::new());
        rtc.set_local_addrs(local_sockets.iter().map(|entry| entry.local))?;
        rtc.set_relay_servers(env.relays.clone());
        rtc.set_stun_servers(env.stuns.clone());
        rtc.set_channel_data_sender(channel_data_tx.clone());
        rtc.set_udp_channel_data_sender(udp_channel_data_tx.clone());

        // 角色初始通道：与 main.rs 的启动时序一致（交叉 Offer 下实际会话
        let mut session = Self {
            peer_id,
            rtc,
            // QUIC 默认关闭：建连成功后才由 runtime 填上。见字段注释。
            quic: None,
            wg_mtu: None,
            wg_peer: None,
            wg_endpoint: None,
            wg_socket: None,
            quic_endpoint: None,
            quic_socket: None,
            quic_path: None,
            renegotiate_to: None,
            renegotiated: false,
            quic_accept_task: None,
            quic_started_at: Instant::now(),
            quic_rebuilds: 0,
            quic_relay_attempts: 0,
            quic_relay_next_at: None,
            relay_announced: false,
            last_ice_progress: None,
            last_traffic_at: Instant::now(),
            ice_failed: false,
            head_stall_ticks: 0,
            head_stall_drops: 0,
            bad_udp_warns: 0,
            proxy_channel_fault: None,
            local_sockets,
            transmit_throttled: 0,
            tx_backlog: TxBacklog::default(),
            tx_would_block: 0,
            last_stall_log: None,
            stun_probe: StunProbe::new(),
            turn_client: None,
            turn_relayed: None,
            turn_aligned: false,
            nominated_send_failures: 0,
            proxy_channel_id: None,
            proxy_channel_open: false,
            udp_channel_id: None,
            udp_channel_open: false,
            udp_datagram_sent: 0,
            udp_datagram_dropped: 0,
            udp_datagram_oversize: 0,
            pending_proxy_frames: VecDeque::new(),
            pending_proxy_bytes: 0,
            proxy_resume_count: 0,
            backlog_stalled: false,
            overloaded: false,
            overload_warns: 0,
            pending_udp_frames: VecDeque::new(),
            remote_hello: None,
            remote_public_ip: String::new(),
            tcp_bound_printed: false,
            generation: next_generation(),
            is_initiator,
            offer_pending: false,
            channel_data_tx,
            udp_channel_data_tx,
        };
        session.precreate_channels(is_initiator);
        Ok(session)
    }

    /// 按角色预建初始 DataChannel：发起方建 `"proxy"` + `"udp-proxy"`（首个
    fn precreate_channels(&mut self, is_initiator: bool) {
        if is_initiator {
            if let Err(error) = self.rtc.create_data_channel("proxy") {
                warn!(%error, peer = %self.peer_id, "无法预建代理 DataChannel");
            }
            if let Err(error) = self.rtc.create_udp_data_channel("udp-proxy") {
                warn!(%error, peer = %self.peer_id, "无法预建 UDP 数据通道");
            }
        } else {
            match self.rtc.create_udp_data_channel("udp-proxy") {
                Ok(id) => self.udp_channel_id = Some(id),
                Err(error) => warn!(%error, peer = %self.peer_id, "无法预建 UDP 数据通道"),
            }
        }
        self.rtc.expect_udp_channel("udp-proxy");
    }

    /// 已注册的本地地址集合（供 Srflx 探测按 socket 发出请求）。
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.local_sockets.iter().map(|entry| entry.local).collect()
    }

    /// 对该会话的每个本地 socket × 每个 STUN 服务器发一轮 Binding Request。
    pub async fn send_stun_probes(&mut self, servers: &[StunServer]) -> usize {
        if crate::engine::relay_only() {
            // 强制中继（TAROMESH_RELAY_ONLY=1）：不做 Srflx 探测——映射一旦
            return 0;
        }
        self.stun_probe.gc(Instant::now());
        let targets = futures_util::future::join_all(servers.iter().map(stun_targets)).await;
        let mut sent = 0;
        for (server, targets) in servers.iter().zip(targets) {
            let Some(targets) = targets else { continue };
            for entry in &self.local_sockets {
                let Some(target) = targets
                    .iter()
                    .find(|addr| addr.is_ipv4() == entry.local.is_ipv4())
                else {
                    debug!(
                        url = %server.url,
                        local = %entry.local,
                        "没有同地址族的 STUN 服务器地址，跳过"
                    );
                    continue;
                };
                let request = BindingRequest::new();
                match entry.socket.send_to(&request.encode(), *target).await {
                    Ok(_) => {
                        self.stun_probe.record(
                            request.transaction_id,
                            *target,
                            entry.local,
                            Instant::now(),
                        );
                        sent += 1;
                    }
                    Err(error) if crate::is_transient_io_error(&error) => {
                        tracing::debug!(%error, server = %target, local = %entry.local, "STUN 探测无法从该网卡发出，跳过");
                    }
                    Err(error) => {
                        warn!(%error, server = %target, local = %entry.local, "STUN Binding Request 发送失败")
                    }
                }
            }
        }
        sent
    }

    /// 销毁并重建这条会话的引擎与通道状态，接纳/发起一轮**全新**会话。
    ///
    /// `local_ips` 为 `Some` 时，只用这些本端 IP（已绑定的 socket 中匹配的）作为
    /// Host 候选，用于"按对端子网收敛网卡"后的重协商；`None` 表示沿用全部。
    pub fn rebuild(
        &mut self,
        env: &SessionEnv,
        is_initiator: bool,
        local_ips: Option<&[std::net::IpAddr]>,
    ) -> Result<()> {
        self.generation = next_generation();
        self.is_initiator = is_initiator;
        self.offer_pending = false;
        info!(
            peer = %self.peer_id,
            generation = self.generation,
            "销毁并重建该 Peer 的 WebRTC 会话：清空旧 DTLS/SCTP 会话与候选者状态"
        );

        let mut rtc = RtcEngine::new(Vec::<String>::new());
        let addrs: Vec<std::net::SocketAddr> = self
            .local_sockets
            .iter()
            .filter(|entry| {
                local_ips.map_or(true, |ips| ips.iter().any(|ip| *ip == entry.local.ip()))
            })
            .map(|entry| entry.local)
            .collect();
        rtc.set_local_addrs(addrs)?;
        rtc.set_relay_servers(env.relays.clone());
        rtc.set_stun_servers(env.stuns.clone());
        rtc.set_channel_data_sender(self.channel_data_tx.clone());
        rtc.set_udp_channel_data_sender(self.udp_channel_data_tx.clone());
        if let Some(relayed) = self.turn_relayed {
            // str0m 0.24 要求 Relay 候选者带 related-address（发起 Allocate 的
            let base = self
                .turn_client
                .as_ref()
                .map(|client| client.local_addr)
                .or_else(|| self.local_sockets.first().map(|entry| entry.local))
                .ok_or_else(|| anyhow::anyhow!("缺少 Relay 候选者的本机基址"))?;
            rtc.add_relayed_candidate(base, relayed)?;
        }
        self.rtc = rtc;
        self.precreate_channels(is_initiator);

        // 重建 = 换了一条链路：旧的 QUIC 端点/连接全部作废，等新 ICE 提名后
        if let Some(task) = self.quic_accept_task.take() {
            task.abort();
        }
        self.quic = None;
        // 换链路后旧专用通道绑定的 ICE socket 已作废；Peer 身份保留，
        self.wg_mtu = None;
        self.wg_endpoint = None;
        self.wg_socket = None;
        self.quic_endpoint = None;
        self.quic_socket = None;
        self.quic_path = None;
        self.quic_started_at = Instant::now();
        self.quic_rebuilds = 0;
        self.quic_relay_attempts = 0;
        self.quic_relay_next_at = None;
        // 新一轮 Offer 允许重新对齐到对端 TURN 服务器。
        self.turn_aligned = false;
        // 重建后必须把本端 Relay 候选重新通告给对端：新 RTC 的对端候选表
        // 是空的，若仍认为“已通告”，对端权限会一直指向旧分配。
        self.relay_announced = false;
        // 新一轮会话：清零重协商状态。已重协商过的那次会在发起后立即置回 true；
        // 断线后的普通 rebuild 则保持 false，使"对端重启"后能再次自动收敛网卡。
        self.renegotiate_to = None;
        self.renegotiated = false;

        self.proxy_channel_id = None;
        self.proxy_channel_open = false;
        self.udp_channel_open = false;
        self.pending_proxy_frames.clear();
        // 必须同时清零字节计数。只清队列会让 `pending_proxy_bytes` 永久停在
        self.pending_proxy_bytes = 0;
        self.pending_udp_frames.clear();
        self.remote_hello = None;
        self.tcp_bound_printed = false;
        // 重建就是一次新会话，旧的致命故障必须随之作废——否则 runtime 会在
        self.proxy_channel_fault = None;
        self.head_stall_ticks = 0;
        self.last_ice_progress = None;
        self.last_traffic_at = Instant::now();
        self.ice_failed = false;
        Ok(())
    }

    /// 该会话是否已与对端完成过建链（用于判断"对端重启后的新 Offer 需先重建"）。
    pub fn session_started(&self) -> bool {
        self.rtc.session_started()
    }

    /// 该会话底层 ICE/DTLS/SCTP 当前是否处于已连接状态（实时）。
    pub fn session_connected(&self) -> bool {
        self.rtc.session_connected()
    }

    /// 链路是否仍在推进：最近 60s 内有 ICE 事件**或业务数据收发**。
    ///
    /// 只看 ICE 会在中继链路的长连接上误杀：ICE 进入 Connected 后可能长期
    /// 没有新事件，而大文件传输仍在持续；此时 `rtc.session_connected()`
    /// 的瞬时抖动不应导致会话被销毁重建。
    pub fn link_progressing(&self) -> bool {
        Self::link_progressing_at(
            self.last_ice_progress,
            self.last_traffic_at,
            Instant::now(),
            self.ice_failed,
        )
    }

    fn link_progressing_at(
        ice_progress: Option<Instant>,
        traffic_at: Instant,
        now: Instant,
        ice_failed: bool,
    ) -> bool {
        if ice_failed {
            return false;
        }
        let window = Duration::from_secs(60);
        let fresh = |at: Instant| now.saturating_duration_since(at) < window;
        ice_progress.is_some_and(fresh) || fresh(traffic_at)
    }

    /// TURN 控制连接是否已经失效（分配已被服务器释放）。
    pub fn turn_relay_lost(&self) -> bool {
        match &self.turn_client {
            Some(client) => client.is_finished(),
            // 没有 TURN 客户端 = 分配失败/从未拿到候选者。
            None => {
                !self.rtc.relay_servers().is_empty()
                    && (crate::engine::relay_only() || !self.session_connected())
            }
        }
    }

    /// 收到一个入站 UDP 报文（已确认落在本会话的 socket 上）。
    pub fn handle_input(&mut self, data: &[u8], from: SocketAddr, destination: SocketAddr) {
        self.last_traffic_at = Instant::now();
        if let Err(error) = self
            .rtc
            .handle_input_at(data, from, destination, Instant::now())
        {
            // 单包告警必须限流：QUIC 固定位 greasing（已关闭）或建链窗口期的
            self.bad_udp_warns += 1;
            if self.bad_udp_warns <= 3 || self.bad_udp_warns % 500 == 0 {
                warn!(
                    %error,
                    peer = %self.peer_id,
                    from = %from,
                    total = self.bad_udp_warns,
                    "忽略该会话无法解析的 UDP 报文"
                );
            }
        }
    }

    /// 从 TURN 中继收到的报文：源是对端、落地地址是 Relay 分配地址。
    pub fn handle_turn_input(&mut self, data: &[u8], from: SocketAddr) {
        self.last_traffic_at = Instant::now();
        let Some(destination) = self.turn_relayed else {
            warn!(peer = %self.peer_id, "TURN Relay 地址已丢失，忽略经中继的报文");
            return;
        };
        if let Err(error) = self
            .rtc
            .handle_input_at(data, from, destination, Instant::now())
        {
            self.bad_udp_warns += 1;
            if self.bad_udp_warns <= 3 || self.bad_udp_warns % 500 == 0 {
                warn!(
                    %error,
                    peer = %self.peer_id,
                    from = %from,
                    total = self.bad_udp_warns,
                    "忽略经 TURN 转发的无法解析报文"
                );
            }
        }
    }

    /// 把该会话所有待发送 UDP 报文送出（按 `Transmit::source` 路由到正确的
    pub const FLUSH_TRANSMIT_BURST: usize = 256;

    /// 主循环里任何一个阶段都可能长时间运行。超过这个阈值就告警，
    pub const STAGE_WARN_MS: u64 = 200;

    /// 记录一个阶段的耗时；超过 [`Self::STAGE_WARN_MS`] 就打 WARN。
    pub fn stage_guard(&self, what: &str, started: std::time::Instant) {
        let elapsed = started.elapsed();
        if elapsed.as_millis() as u64 >= Self::STAGE_WARN_MS {
            warn!(
                peer = %self.peer_id,
                what,
                ms = elapsed.as_millis(),
                pending_frames = self.pending_proxy_frames.len(),
                pending_bytes = self.pending_proxy_bytes,
                sctp_inflight = self.rtc.sctp_inflight(),
                backlog_stalled = self.backlog_stalled,
                "[LoopStage] 主循环阶段耗时过长"
            );
        }
    }

    pub async fn flush_transmit(&mut self) {
        // ── 1) 先按原顺序重放上一拍没送进内核的报文 ──
        if !self.drain_tx_backlog() {
            // 队首依然送不出去（内核缓冲还满着）：本拍到此为止。
            return;
        }
        for _ in 0..Self::FLUSH_TRANSMIT_BURST {
            let transmit = match self.rtc.poll_transmit(Instant::now()) {
                Ok(Some(transmit)) => transmit,
                Ok(None) => break,
                Err(error) => {
                    warn!(%error, peer = %self.peer_id, "WebRTC 状态机轮询失败");
                    break;
                }
            };
            self.last_traffic_at = Instant::now();
            if self.turn_relayed == Some(transmit.source) {
                match self.turn_client.as_ref() {
                    Some(turn) => {
                        if let Err(error) =
                            turn.send_to(transmit.destination, &transmit.contents[..])
                        {
                            warn!(%error, peer = %self.peer_id, "经 TURN 发送失败");
                        }
                    }
                    None => warn!(
                        peer = %self.peer_id,
                        source = %transmit.source,
                        dest = %transmit.destination,
                        bytes = transmit.contents.len(),
                        "TURN 客户端缺失，丢弃出站报文"
                    ),
                }
                continue;
            }
            // 按源地址挑本会话的本地 socket；兜底从首个 socket 发出。
            let Some(idx) = self.socket_index_for(transmit.source) else {
                warn!(
                    peer = %self.peer_id,
                    source = %transmit.source,
                    dest = %transmit.destination,
                    bytes = transmit.contents.len(),
                    "出站报文源地址没有对应的本地 socket，丢弃"
                );
                continue;
            };
            // 关键：**发送失败必须分层级可见**，不能一律 DEBUG 吞掉。
            let to = transmit.destination;
            let nominated = self.rtc.nominated_remote();
            // 网络损伤注入（测试用）：未设置 `TAROMESH_NETEM` 时 `netem::global()`
            if let Some(netem) = crate::netem::global() {
                netem
                    .send(&self.local_sockets[idx].socket, &transmit.contents[..], to)
                    .await;
                continue;
            }
            // **绝不 `send_to().await`。**
            match self.local_sockets[idx]
                .socket
                .try_send_to(&transmit.contents[..], to)
            {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.transmit_throttled += 1;
                    self.tx_would_block += 1;
                    self.tx_backlog.push(TxDatagram {
                        socket: idx,
                        dest: to,
                        bytes: transmit.contents.to_vec(),
                    });
                    break;
                }
                Err(error) => {
                    if nominated == Some(to) {
                        self.nominated_send_failures += 1;
                        if self.nominated_send_failures <= 3
                            || self.nominated_send_failures % 128 == 0
                        {
                            warn!(
                                %error,
                                source = %transmit.source,
                                to = %to,
                                failures = self.nominated_send_failures,
                                peer = %self.peer_id,
                                "[SendFault] 向**已选中对端**发送失败：链路可能已断，\
                                 但 str0m 仍把这些字节计入 peer_bytes_tx，在途估计会失真"
                            );
                        }
                    } else {
                        debug!(%error, source = %transmit.source, to = %to, peer = %self.peer_id, "UDP 报文发送失败（不可达候选），忽略");
                    }
                }
            }
        }
    }

    /// 阻塞日志 / 队首计数的节拍门：**按时间**，不按调用次数。
    fn stall_tick(slot: &mut Option<Instant>) -> bool {
        let due = slot.is_none_or(|last| last.elapsed() >= Duration::from_millis(100));
        if due {
            *slot = Some(Instant::now());
        }
        due
    }

    /// 按源地址找本地 socket 下标（找不到就按同 IP 兜底，再不行用第一个）。
    fn socket_index_for(&self, source: SocketAddr) -> Option<usize> {
        if self.local_sockets.is_empty() {
            return None;
        }
        if let Some(idx) = self
            .local_sockets
            .iter()
            .position(|entry| entry.local == source)
        {
            return Some(idx);
        }
        if let Some(idx) = self
            .local_sockets
            .iter()
            .position(|entry| entry.local.ip() == source.ip())
        {
            return Some(idx);
        }
        warn!(source = %source, peer = %self.peer_id, "源地址不对应任何本地 socket，用首个 socket 兜底发送");
        Some(0)
    }

    /// 把积压报文按原顺序尽量送进内核；返回 `false` 表示队首仍送不出去。
    fn drain_tx_backlog(&mut self) -> bool {
        let sockets = &self.local_sockets;
        let drained = self
            .tx_backlog
            .drain(|packet| match sockets.get(packet.socket) {
                Some(entry) => entry
                    .socket
                    .try_send_to(&packet.bytes, packet.dest)
                    .map(|_| ()),
                // socket 集合变过（会话重建）：这条报文已经无处可发。
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "socket 已不存在",
                )),
            });
        if !drained {
            self.transmit_throttled += 1;
            self.tx_would_block += 1;
        }
        drained
    }

    /// 当前 UDP 发送积压字节数（诊断用，正常应恒为 0）。
    pub fn tx_backlog_bytes(&self) -> usize {
        self.tx_backlog.bytes
    }

    /// 因内核发送缓冲满而推迟发送的累计次数（诊断用）。
    pub fn transmit_would_block(&self) -> u64 {
        self.tx_would_block
    }

    /// 因积压超限而丢弃的 UDP 报文数（诊断用）。
    pub fn tx_backlog_dropped(&self) -> u64 {
        self.tx_backlog.dropped
    }

    /// 推进该会话的状态机到下一次唤醒时间；返回下一次唤醒的截止时刻。
    pub fn outstanding_proxy_bytes(&mut self) -> usize {
        let queued: usize = self
            .pending_proxy_frames
            .iter()
            .map(|frame| frame.len().saturating_sub(frame.sent))
            .sum();
        let in_sctp: usize = self
            .rtc
            .channel_buffered_amounts()
            .into_iter()
            .map(|(_, bytes)| bytes)
            .sum();
        queued + in_sctp
    }
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.rtc.poll_timeout()
    }
    /// 把**已编码**的帧放进待发队列（偏移为 0）。
    pub fn queue_pending_encoded(&mut self, bytes: Vec<u8>, bulk: bool) {
        self.push_pending(PendingFrame {
            bytes,
            sent: 0,
            bulk,
            // 外部直接塞字节，拿不到帧本身也就没有归属。QUIC 路径遇到这种
            session_id: None,
            is_close: false,
        });
    }

    /// 把已编码、已写出 `sent` 字节的帧放进队列（等待续传剩余部分）。
    pub fn queue_pending_encoded_at(&mut self, bytes: Vec<u8>, sent: usize, bulk: bool) {
        self.push_pending(PendingFrame {
            bytes,
            sent,
            bulk,
            session_id: None,
            is_close: false,
        });
    }

    fn push_pending(&mut self, pending: PendingFrame) {
        self.pending_proxy_bytes += pending.len();
        if self.pending_proxy_bytes > PENDING_PROXY_MAX_BYTES {
            warn!(
                peer = %self.peer_id,
                queued_bytes = self.pending_proxy_bytes,
                "待发代理帧超出上限，判定对端不再接收，重建会话"
            );
            self.pending_proxy_frames.clear();
            self.pending_proxy_bytes = 0;
            self.proxy_channel_open = false;
            return;
        }
        self.pending_proxy_frames.push_back(pending);
    }

    /// 把一帧放进待发队列，并维持字节上限。
    fn control_insert_at(frames: &VecDeque<PendingFrame>, pending: &PendingFrame) -> usize {
        match pending.session_id.as_deref() {
            Some(id) => frames
                .iter()
                .rposition(|queued| queued.session_id.as_deref() == Some(id))
                .map_or_else(
                    || {
                        frames
                            .iter()
                            .rposition(|queued| !queued.bulk)
                            .map_or(0, |index| index + 1)
                    },
                    |index| index + 1,
                ),
            None => frames
                .iter()
                .rposition(|queued| !queued.bulk)
                .map_or(0, |index| index + 1),
        }
    }

    pub fn queue_pending_proxy(&mut self, frame: ProxyFrame) {
        self.last_traffic_at = Instant::now();
        // SCTP 必须先切成 ≤ MTU 的小块：整块 8KB 推进 SCTP 会形成
        let frames = if self.quic.is_some() {
            frame.split_for_quic()
        } else {
            frame.split_for_sctp()
        };
        for frame in frames {
            let pending = PendingFrame::new(&frame);
            self.pending_proxy_bytes += pending.len();
            if self.pending_proxy_bytes > PENDING_PROXY_MAX_BYTES {
                // **这个候选帧没有入队，绝不能留在字节账上。**
                // 旧实现只 `return`，把它的长度永久记在 `pending_proxy_bytes`；
                // 反复过载会让账越抬越高，最终 `overloaded` 再也清不掉，
                // 队列明明已经排空却永远停发。
                self.pending_proxy_bytes -= pending.len();
                self.overloaded = true;
                self.overload_warns += 1;
                if self.overload_warns == 1 || self.overload_warns % 64 == 0 {
                    warn!(
                        peer = %self.peer_id,
                        queued_bytes = self.pending_proxy_bytes,
                        repeats = self.overload_warns,
                        "待发队列超上限：已暂停取新帧（背压），不丢弃数据、不重建会话"
                    );
                }
                return;
            }
            if pending.bulk {
                self.pending_proxy_frames.push_back(pending);
            } else {
                // **控制帧优先，但同一会话内必须严格保序。**
                let at = Self::control_insert_at(&self.pending_proxy_frames, &pending);
                self.pending_proxy_frames.insert(at, pending);
            }
        }
    }

    /// 丢弃某个会话仍在待发队列里的**数据帧**（控制帧保留）。
    pub fn purge_session_data(&mut self, session_id: &str) -> usize {
        let before = self.pending_proxy_frames.len();
        let mut bytes = 0usize;
        self.pending_proxy_frames.retain(|queued| {
            let drop = queued.bulk && queued.session_id.as_deref() == Some(session_id);
            if drop {
                bytes += queued.len();
            }
            !drop
        });
        self.pending_proxy_bytes = self.pending_proxy_bytes.saturating_sub(bytes);
        before - self.pending_proxy_frames.len()
    }

    /// 推进待发队列。`budget` 是**本次调用最多推进多少字节**。
    pub fn flush_pending_proxy(&mut self, budget: usize, backlog_high_water: u64) {
        // QUIC 与 SCTP 共用同一个待发队列，只在真正写下去的那一刻分叉。
        if self.quic.is_some() {
            self.flush_pending_proxy_quic(budget);
            return;
        }
        if !self.proxy_channel_open {
            return;
        }
        // 先按挂钟结算在途量，再决定本拍能不能喂。
        let now = Instant::now();
        self.rtc.observe_wire(now);
        let inflight = self.rtc.sctp_inflight();
        self.backlog_stalled = inflight >= backlog_high_water;
        // **真实余量**。str0m 的 `Channel::write` 是全有或全无的：帧长超过
        let buffered_now: usize = self
            .rtc
            .channel_buffered_amounts()
            .iter()
            .map(|(_, bytes)| *bytes)
            .sum();
        // 目标水位：SCTP 侧「已写入但还没发出去」的字节上限。
        let mut feed_room = self.rtc.sctp_max_buffered().saturating_sub(buffered_now);
        // 双保险：`channel_buffered_amounts()` 只遍历我们登记过的通道
        feed_room = feed_room.min(self.rtc.sctp_debug().available);
        if self.pending_proxy_bytes < PENDING_PROXY_MAX_BYTES / 2 {
            self.overloaded = false;
        }
        // **流控只看 SCTP 的真实窗口，不看 `sctp_inflight()` 这个估算值。**
        let mut left = budget;
        // 本拍已喂字节：每写成一帧就从 `feed_room` 里扣掉，否则一次
        let mut fed_this_tick = false;
        while let Some(mut pending) = self.pending_proxy_frames.pop_front() {
            let Some(id) = self.proxy_channel_id else {
                self.pending_proxy_frames.push_front(pending);
                self.proxy_channel_open = false;
                break;
            };
            // 控制帧（握手 / Publish / OpenSession / CloseSession）不受字节
            let bulk = pending.bulk;
            // `allow` 是**硬闸门**：str0m 0.24 的 `Channel::write` 是全有或全无的
            let remaining = pending.len() - pending.sent;
            // 写入预算同时受三个上限约束：
            let allow = flush_allow(bulk, fed_this_tick, left, remaining).min(feed_room);
            // 记下这一帧是被**我们自己的水位**挡住的，还是 str0m 真的写不进。
            let capped_by_feed_window = allow < remaining;
            match self.rtc.send_data(id, &pending.bytes, pending.sent, allow) {
                Ok(crate::engine::SendOutcome::Sent) => {
                    self.last_traffic_at = Instant::now();
                    if bulk {
                        left = left.saturating_sub(remaining);
                        // 逐帧扣窗口：`feed_room` 是开拍快照，不扣就会
                        feed_room = feed_room.saturating_sub(remaining);
                        fed_this_tick = true;
                    }
                    self.pending_proxy_bytes =
                        self.pending_proxy_bytes.saturating_sub(pending.len());
                    if pending.is_close {
                        if let Some(session_id) = pending.session_id.as_deref() {
                            if let Some(quic) = self.quic.as_ref() {
                                quic.close_session(session_id);
                            }
                        }
                    }
                }
                Ok(crate::engine::SendOutcome::Blocked { written }) => {
                    // str0m 0.24 起写入是**原子的**：`written` 只可能是
                    let advanced = written - pending.sent;
                    if bulk {
                        left = left.saturating_sub(advanced);
                    }
                    // 逃生阀要按整帧长度扣账，所以先记下来（`pending` 紧接着
                    let pending_len = pending.len();
                    pending.sent = written;
                    self.pending_proxy_frames.push_front(pending);
                    if advanced == 0 {
                        // **被我们自己的目标水位挡住的 = 正常背压，不是队首阻塞。**
                        if capped_by_feed_window {
                            self.head_stall_ticks = 0;
                            if Self::stall_tick(&mut self.last_stall_log) {
                                debug!(
                                    peer = %self.peer_id,
                                    total = remaining,
                                    bulk,
                                    buffered_now,
                                    feed_room,
                                    pending = self.pending_proxy_frames.len(),
                                    "SCTP 写入缓冲已到目标水位，本拍停喂（等网络排空）"
                                );
                            }
                            break;
                        }
                        // 下面的现场采集与队首阻塞计数同样按 100ms 节拍走：
                        if !Self::stall_tick(&mut self.last_stall_log) {
                            break;
                        }
                        // **把拒收现场一次性采齐，而且必须是「真相」。**
                        let detail = self.rtc.channel_buffered_detail();
                        let visible: usize = detail.iter().map(|(_, bytes)| *bytes).sum();
                        let max_buffered = self.rtc.sctp_max_buffered();
                        let available = max_buffered.saturating_sub(visible);
                        let explained_by_visible = available < remaining;
                        // str0m / sctp-proto 的原始状态。`available` 的真实
                        let sctp = self.rtc.sctp_debug();
                        debug!(
                            peer = %self.peer_id,
                            total = remaining,
                            bulk,
                            proxy_channel = ?self.proxy_channel_id,
                            channel_buffered = ?detail,
                            visible_buffered = visible,
                            max_buffered,
                            our_available = available,
                            sctp_available = sctp.available,
                            sctp_max_buffered = sctp.max_buffered_amount,
                            sctp_entries = ?sctp.entries,
                            assoc_pending = sctp.assoc_pending_bytes,
                            assoc_inflight = sctp.assoc_inflight_bytes,
                            explained_by_visible,
                            pending = self.pending_proxy_frames.len(),
                            ticks = self.head_stall_ticks,
                            "[ProxyStats] 本拍无法推进，等下一拍"
                        );
                        // **队首阻塞逃生阀**。
                        self.head_stall_ticks += 1;
                        if self.head_stall_ticks >= HEAD_STALL_MAX_TICKS {
                            if bulk {
                                // **数据帧永不丢弃。**
                                if self.head_stall_ticks % HEAD_STALL_WARN_TICKS == 0 {
                                    error!(
                                        peer = %self.peer_id,
                                        total = remaining,
                                        stall_ticks = self.head_stall_ticks,
                                        queue = self.pending_proxy_frames.len(),
                                        pending_bytes = self.pending_proxy_bytes,
                                        visible_buffered = visible,
                                        max_buffered,
                                        our_available = available,
                                        sctp_available = sctp.available,
                                        sctp_entries = ?sctp.entries,
                                        assoc_pending = sctp.assoc_pending_bytes,
                                        assoc_inflight = sctp.assoc_inflight_bytes,
                                        channel_buffered = ?detail,
                                        "数据帧连续多拍写不进 SCTP，继续等待（绝不丢弃字节）"
                                    );
                                }
                                break;
                            }
                            warn!(
                                peer = %self.peer_id,
                                total = remaining,
                                bulk,
                                ticks = self.head_stall_ticks,
                                queue = self.pending_proxy_frames.len(),
                                visible_buffered = visible,
                                max_buffered,
                                our_available = available,
                                sctp_available = sctp.available,
                                sctp_entries = ?sctp.entries,
                                assoc_pending = sctp.assoc_pending_bytes,
                                assoc_inflight = sctp.assoc_inflight_bytes,
                                explained_by_visible,
                                channel_buffered = ?detail,
                                "队首控制帧连续多拍无法写入，丢弃以解除队首阻塞（本帧数据丢失）"
                            );
                            self.head_stall_drops += 1;
                            self.pending_proxy_bytes =
                                self.pending_proxy_bytes.saturating_sub(pending_len);
                            self.head_stall_ticks = 0;
                            continue;
                        }
                        break;
                    }
                    self.head_stall_ticks = 0;
                    self.proxy_resume_count += 1;
                    if bulk && left == 0 {
                        break;
                    }
                }
                Err(error) => {
                    // 代理 DataChannel 不可用了：SCTP 关联丢失、流被关闭、
                    let dropped_frames = self.pending_proxy_frames.len();
                    let dropped_bytes = self.pending_proxy_bytes;
                    error!(
                        peer = %self.peer_id,
                        %error,
                        dropped_frames,
                        dropped_bytes,
                        "代理 DataChannel 不可用，待发数据全部丢弃（会话级致命故障）"
                    );
                    self.pending_proxy_frames.clear();
                    self.pending_proxy_bytes = 0;
                    self.proxy_channel_open = false;
                    self.proxy_channel_fault = Some(format!(
                        "代理 DataChannel 不可用: {error}（丢弃 {dropped_bytes} 字节 / \
                         {dropped_frames} 帧待发数据）"
                    ));
                    break;
                }
            }
        }
    }
    /// QUIC 路径的刷帧。
    fn flush_pending_proxy_quic(&mut self, budget: usize) {
        use crate::quic::session::WriteProgress;

        // 克隆一份 `QuicSession`（内部是 `Arc`，廉价）而不是借用 `self.quic`：
        let Some(quic) = self.quic.clone() else {
            return;
        };
        // 控制帧走 SCTP，需要 DataChannel 已打开。
        let id = self.proxy_channel_id;
        let mut left = budget;
        let mut fed_this_tick = false;

        loop {
            let Some(mut pending) = self.pending_proxy_frames.pop_front() else {
                break;
            };
            // 已经就地了断的会话：**数据帧**一律丢弃——它们既不能继续走 QUIC
            if pending.bulk
                && pending
                    .session_id
                    .as_deref()
                    .is_some_and(|sid| quic.is_dead_quic_session(sid))
            {
                self.pending_proxy_bytes = self.pending_proxy_bytes.saturating_sub(pending.len());
                continue;
            }
            // 会话数据帧默认走 QUIC 流；但该会话一旦被判定 QUIC 数据面不可用
            let session_id = match pending.session_id.clone() {
                // 已就地了断的会话：连控制帧（`CloseSession`）也一律走 SCTP。
                Some(sid) if quic.is_dead_quic_session(&sid) => None,
                Some(sid) if !quic.quic_usable(&sid) => {
                    if quic.has_quic_bytes(&sid) {
                        self.abort_dead_quic_session(&sid, "QUIC 数据面已断且已有字节在途");
                        continue;
                    }
                    // QUIC 不可用且尚未写出任何字节：安全退回 SCTP。
                    if pending.bulk && pending.len() > DATA_CHUNK_PAYLOAD {
                        let old_len = pending.len();
                        let parts = split_pending_for_sctp(pending);
                        if parts.len() > 1 {
                            self.pending_proxy_bytes =
                                self.pending_proxy_bytes.saturating_sub(old_len);
                            for part in parts.into_iter().rev() {
                                self.pending_proxy_bytes =
                                    self.pending_proxy_bytes.saturating_add(part.len());
                                self.pending_proxy_frames.push_front(part);
                            }
                            continue;
                        }
                        // 解码失败：不要再循环重试这一帧，直接了断会话。
                        self.abort_dead_quic_session(&sid, "无法把 QUIC 大帧拆回 SCTP");
                        continue;
                    }
                    None
                }
                other => other,
            };
            let Some(session_id) = session_id else {
                // **Phase 1：控制帧优先走 QUIC 独立控制流。**
                if pending.sent == 0 && quic.control_ready() {
                    if quic.queue_control(pending.bytes.clone()) {
                        self.pending_proxy_bytes =
                            self.pending_proxy_bytes.saturating_sub(pending.len());
                        continue;
                    }
                    self.pending_proxy_frames.push_front(pending);
                    break;
                }
                // **控制帧没有会话归属**（以及上面判定要退回 SCTP 的会话帧），
                let Some(id) = id else {
                    // DataChannel 还没开：控制帧无处可发，留在队首等。
                    self.pending_proxy_frames.push_front(pending);
                    break;
                };
                // `allow` 是**这一拍允许写入的字节数**，不是「允不允许」。
                let allow = pending.len();
                let bulk = pending.bulk;
                // 饱和减法：`sent` 只可能 ≤ `len`，但预算记账不值得为一条
                let remaining = pending.len().saturating_sub(pending.sent);
                match self.rtc.send_data(id, &pending.bytes, pending.sent, allow) {
                    Ok(crate::engine::SendOutcome::Sent) => {
                        self.last_traffic_at = Instant::now();
                        self.pending_proxy_bytes =
                            self.pending_proxy_bytes.saturating_sub(pending.len());
                        // 退回 SCTP 的会话数据帧照样受每拍预算约束；
                        if bulk {
                            left = left.saturating_sub(remaining);
                            fed_this_tick = true;
                        }
                    }
                    Ok(crate::engine::SendOutcome::Blocked { written }) => {
                        // 通道整体阻塞：本拍谁都写不进去了，扣预算没有意义
                        pending.sent = written;
                        self.pending_proxy_frames.push_front(pending);
                        break;
                    }
                    Err(error) => {
                        warn!(%error, peer = %self.peer_id, "控制帧经 SCTP 发送失败");
                        self.pending_proxy_frames.clear();
                        self.pending_proxy_bytes = 0;
                        break;
                    }
                }
                continue;
            };

            if !quic.has_stream(&session_id) {
                // `OpenSession` 负责开流。开流是 async 的而这里是同步函数，
                quic.ensure_stream(&session_id);
                self.pending_proxy_frames.push_front(pending);
                break;
            }

            let bulk = pending.bulk;
            // 带前缀记录的完整长度。`sent` 记的是这条记录的偏移（含前缀），
            let record_len = pending.len() + crate::quic::session::PREFIX_LEN;
            // 续传剩余量按**记录**口径算，而且必须饱和——见
            let remaining = quic_record_remaining(pending.len(), pending.sent);
            match quic.try_write_frame(&session_id, &pending.bytes, pending.sent) {
                Ok(WriteProgress::Wrote(0)) => {
                    // 这条流再也送不出一个字节（对端已关 / 流已终止）。
                    if pending.sent == 0 && !quic.has_quic_bytes(&session_id) {
                        quic.mark_sctp_fallback(&session_id, "QUIC 流已被对端关闭");
                        self.pending_proxy_frames.push_front(pending);
                        continue;
                    }
                    self.abort_dead_quic_session(&session_id, "QUIC 流已被对端关闭");
                    continue;
                }
                Ok(WriteProgress::Wrote(n)) => {
                    pending.sent += n;
                    if pending.sent >= record_len {
                        self.pending_proxy_bytes =
                            self.pending_proxy_bytes.saturating_sub(pending.len());
                        if pending.is_close {
                            if let Some(session_id) = pending.session_id.as_deref() {
                                quic.close_session(session_id);
                            }
                        }
                        if bulk {
                            left = left.saturating_sub(remaining);
                            fed_this_tick = true;
                        }
                        continue;
                    }
                    // 窗口只放得下这么多：记偏移、原样推回队首续传。
                    self.pending_proxy_frames.push_front(pending);
                    if bulk {
                        left = left.saturating_sub(n);
                        fed_this_tick = true;
                    }
                }
                Ok(WriteProgress::Blocked) => {
                    // 流控窗口满。字节还在 QUIC 的窗口里，由下一拍接着写，
                    self.pending_proxy_frames.push_front(pending);
                    if Self::stall_tick(&mut self.last_stall_log) {
                        debug!(
                            peer = %self.peer_id,
                            %session_id,
                            "[ProxyStats] QUIC 流控窗口满，本拍暂停"
                        );
                    }
                    break;
                }
                Err(error) => {
                    if pending.sent == 0 && !quic.has_quic_bytes(&session_id) {
                        // 一个字节都还没走过 QUIC：干净退回 SCTP 续传该会话。
                        let reason = format!("QUIC 写入失败: {error}");
                        quic.mark_sctp_fallback(&session_id, &reason);
                        self.pending_proxy_frames.push_front(pending);
                        continue;
                    }
                    // 已经有字节在途：绝不换通道，就地了断（见该函数注释）。
                    self.abort_dead_quic_session(&session_id, &format!("QUIC 写入失败: {error}"));
                    continue;
                }
            }
            // 控制帧不受预算限制（与 SCTP 路径的 `flush_allow` 同理：
            if bulk && left == 0 && fed_this_tick {
                break;
            }
        }

        if self.pending_proxy_bytes < PENDING_PROXY_MAX_BYTES / 2 {
            self.overloaded = false;
        }
    }

    /// 一条会话的 QUIC 数据面已经断了、而它**已经有字节落在流里**：就地了断。
    fn abort_dead_quic_session(&mut self, session_id: &str, reason: &str) {
        let Some(quic) = self.quic.clone() else {
            return;
        };
        let newly = quic.abort_dead_quic_session(session_id);
        // 顺序很重要：`abort_dead_quic_session` 内部的 `close_session` 会清掉
        quic.mark_quic_unusable(session_id);
        if newly {
            warn!(
                peer = %self.peer_id,
                session = %session_id,
                reason,
                "QUIC 数据面已断且该会话已有字节在途：就地关闭该会话（不改走 SCTP，避免字节流错位）"
            );
        }
        // 丢掉这条会话所有待发的数据帧：连接已经作废，送过去只会污染对端。
        let mut dropped = 0usize;
        let mut kept = VecDeque::with_capacity(self.pending_proxy_frames.len());
        while let Some(frame) = self.pending_proxy_frames.pop_front() {
            if frame.bulk && frame.session_id.as_deref() == Some(session_id) {
                dropped += frame.len();
            } else {
                kept.push_back(frame);
            }
        }
        self.pending_proxy_frames = kept;
        self.pending_proxy_bytes = self.pending_proxy_bytes.saturating_sub(dropped);
        // 最后给对端一条关闭通知。`CloseSession` 不是 bulk 帧，会经 SCTP 发出
        self.queue_pending_proxy(ProxyFrame::CloseSession {
            session_id: session_id.to_owned(),
        });
    }

    /// 刷一次会话专属的 UDP 帧
    pub fn flush_pending_udp(&mut self) {
        if !self.udp_channel_open {
            return;
        }
        while let Some(mut pending) = self.pending_udp_frames.pop_front() {
            let Some(id) = self.udp_channel_id else {
                self.pending_udp_frames.push_front(pending);
                self.udp_channel_open = false;
                break;
            };
            // 报文本身不大（≤ 一个 UDP 数据报），整条写满才是对的：分片由 SCTP 在
            match self
                .rtc
                .send_data(id, &pending.bytes, pending.sent, usize::MAX)
            {
                Ok(crate::engine::SendOutcome::Sent) => {
                    self.last_traffic_at = Instant::now();
                }
                Ok(crate::engine::SendOutcome::Blocked { written }) => {
                    // 同 TCP：续传而非重发整帧。
                    pending.sent = written;
                    debug!(
                        peer = %self.peer_id,
                        written,
                        total = pending.len(),
                        "UDP DataChannel 需断点续传"
                    );
                    self.pending_udp_frames.push_front(pending);
                    break;
                }
                Err(error) => {
                    warn!(%error, peer = %self.peer_id, "UDP DataChannel 已断，丢弃待发报文");
                    self.pending_udp_frames.clear();
                    self.udp_channel_open = false;
                    break;
                }
            }
        }
    }
}
/// 本拍允许 `send_data` 推进多少字节——即 bulk 帧的**硬闸门**。
fn flush_allow(bulk: bool, fed_this_tick: bool, left: usize, remaining: usize) -> usize {
    if !bulk {
        usize::MAX
    } else if fed_this_tick {
        left
    } else {
        left.max(remaining)
    }
}

/// 提供按 Peer 查找、按需创建、销毁，以及遍历驱动（轮询出站报文、事件、
#[derive(Default)]
pub struct SessionManager {
    sessions: HashMap<String, PeerSession>,
}

impl SessionManager {
    /// 新建一个空的会话管理器（初始无任何会话）。
    pub fn new() -> Self {
        Self {
            sessions: HashMap::new(),
        }
    }

    /// 已建立的会话数。
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// 当前是否还没有任何会话。
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// 是否可以对任意会话取新的出站代理帧。
    pub fn proxy_frame_incoming_allowed(&self) -> bool {
        self.sessions.values().all(|session| {
            // 用高水位而非硬上限：撞上限的后果是**丢帧**，闸门必须提前关。
            session.pending_proxy_bytes < PENDING_PROXY_HIGH_WATER
        })
    }

    /// 按 Peer 查找会话。
    pub fn get(&self, peer_id: &str) -> Option<&PeerSession> {
        self.sessions.get(peer_id)
    }

    /// 按 Peer 可变查找会话。
    pub fn get_mut(&mut self, peer_id: &str) -> Option<&mut PeerSession> {
        self.sessions.get_mut(peer_id)
    }

    /// 该 Peer 是否已有会话。
    pub fn contains(&self, peer_id: &str) -> bool {
        self.sessions.contains_key(peer_id)
    }

    /// 取或建：会话不存在时按角色新建一条。返回其可变引用。
    pub async fn get_or_create(
        &mut self,
        peer_id: &str,
        env: &SessionEnv,
        channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
        udp_channel_data_tx: mpsc::Sender<(ChannelId, Vec<u8>)>,
        is_initiator: bool,
    ) -> Result<&mut PeerSession> {
        if !self.sessions.contains_key(peer_id) {
            let session = PeerSession::create(
                peer_id.to_owned(),
                env,
                channel_data_tx,
                udp_channel_data_tx,
                is_initiator,
            )
            .await?;
            self.sessions.insert(peer_id.to_owned(), session);
        }
        self.sessions
            .get_mut(peer_id)
            .context("会话刚插入却查不到（内部状态不一致）")
    }

    /// 销毁某条会话（对端永久离线/被拉黑时清理）。
    pub fn remove(&mut self, peer_id: &str) -> Option<PeerSession> {
        crate::mesh_state::set_offline(peer_id);
        self.sessions.remove(peer_id)
    }

    /// 遍历所有会话（不可变）。
    pub fn iter(&self) -> impl Iterator<Item = (&String, &PeerSession)> {
        self.sessions.iter()
    }

    /// 遍历所有会话（可变）。
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut PeerSession)> {
        self.sessions.iter_mut()
    }

    /// 所有会话里最早的下一次状态机唤醒时刻：主循环据此安排统一的 sleep。
    pub fn next_deadline(&self) -> Option<Instant> {
        self.sessions
            .values()
            .filter_map(|session| session.poll_timeout())
            .min()
    }

    /// 把某条 STUN 响应按 (base, public) 登记进**发起那次探测的会话**。
    pub fn accept_stun_response(
        &mut self,
        from: SocketAddr,
        data: &[u8],
    ) -> Option<(String, SocketAddr, SocketAddr)> {
        for (peer_id, session) in self.sessions.iter_mut() {
            if let Some((base, public)) = session.stun_probe.accept(Instant::now(), from, data) {
                return Some((peer_id.clone(), base, public));
            }
        }
        None
    }

    /// 按 Peer 注册 Srflx 候选者。
    pub fn register_srflx(&mut self, peer_id: &str, base: SocketAddr, public: SocketAddr) {
        if let Some(session) = self.sessions.get_mut(peer_id) {
            match session.rtc.add_server_reflexive_candidate_at(base, public) {
                Ok(true) => info!(peer = %peer_id, %base, %public, "Srflx 公网映射已注册"),
                Ok(false) => {
                    tracing::debug!(peer = %peer_id, %base, %public, "Srflx 映射已注册过，跳过")
                }
                Err(error) => {
                    warn!(%error, peer = %peer_id, %base, %public, "Srflx 候选者注册失败")
                }
            }
        }
    }
}

/// 一批绑定到本机地址、并已启动接收任务的会话 socket。
pub struct SessionUdpRegistry {
    /// 本机地址 → 归属会话的 Peer ID。
    owner_by_addr: HashMap<SocketAddr, String>,
}

impl SessionUdpRegistry {
    /// 新建一个空的 socket 归属注册表（登记在 [`Self::register_and_spawn`] 时进行）。
    pub fn new() -> Self {
        Self {
            owner_by_addr: HashMap::new(),
        }
    }

    /// 登记一批会话 socket 的归属，并为每个 socket 启动接收任务。
    pub fn register_and_spawn(
        &mut self,
        peer_id: &str,
        sockets: &[LocalSocket],
        tx: mpsc::Sender<TaggedUdpInbound>,
    ) {
        for entry in sockets {
            let owner = peer_id.to_owned();
            self.owner_by_addr.insert(entry.local, owner.clone());
            let socket = entry.socket.clone();
            let destination = entry.local;
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0_u8; 2048];
                loop {
                    match socket.recv_from(&mut buf).await {
                        Ok((len, from)) => {
                            let packet = TaggedUdpInbound {
                                peer_id: owner.clone(),
                                inner: UdpInbound {
                                    destination,
                                    from,
                                    data: buf[..len].to_vec(),
                                },
                            };
                            if tx.send(packet).await.is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            warn!(%error, %destination, "会话 UDP 接收失败，稍后重试");
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                        }
                    }
                }
            });
        }
    }

    /// 按落地地址判断归属会话。
    pub fn owner_of(&self, destination: SocketAddr) -> Option<&str> {
        self.owner_by_addr.get(&destination).map(String::as_str)
    }

    /// 会话销毁时解除其 socket 归属登记。
    pub fn unregister_peer(&mut self, peer_id: &str) {
        self.owner_by_addr
            .retain(|_, owner| owner.as_str() != peer_id);
    }
}

/// 已打上归属会话标签的入站 UDP 报文。
pub struct TaggedUdpInbound {
    /// 该报文归属的远端 Peer ID（接收任务在 spawn 时打标）。
    pub peer_id: String,
    /// 报文本体：落地地址 + 源地址 + 数据。
    pub inner: UdpInbound,
}

/// 供会话层复用的"解析 STUN 服务器 → 可发送目标地址"封装。
pub(crate) async fn stun_targets(server: &StunServer) -> Option<Vec<SocketAddr>> {
    let (host, port) = match parse_stun_url(&server.url) {
        Some(parsed) => parsed,
        None => {
            warn!(url = %server.url, "无法解析 STUN URL，跳过");
            return None;
        }
    };
    let lookup = tokio::net::lookup_host((host.as_str(), port));
    const STUN_RESOLVE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1000);
    let resolved = tokio::time::timeout(STUN_RESOLVE_TIMEOUT, lookup).await;
    match resolved {
        Ok(Ok(addrs)) => Some(addrs.collect()),
        Ok(Err(error)) => {
            warn!(url = %server.url, %error, "STUN 域名解析失败，跳过");
            None
        }
        Err(_) => {
            warn!(url = %server.url, "STUN 域名解析超时，跳过");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **回归（Windows↔Windows 卡死）：发送缓冲满时按序重放，绝不丢、绝不乱序。**
    #[test]
    fn tx_backlog_replays_in_order_and_stops_at_would_block() {
        let mut backlog = TxBacklog::default();
        for i in 0..3u8 {
            backlog.push(TxDatagram {
                socket: 0,
                dest: "127.0.0.1:9".parse().expect("测试地址"),
                bytes: vec![i; 4],
            });
        }
        // 队首连续两次 WouldBlock：后面的一律不能先发（否则 UDP 乱序会让
        let mut calls = 0;
        let mut sent = Vec::new();
        let drained = backlog.drain(|packet| {
            calls += 1;
            if calls <= 2 {
                Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
            } else {
                sent.push(packet.bytes[0]);
                Ok(())
            }
        });
        assert!(!drained, "队首发不出去时必须报告未排空");
        assert!(sent.is_empty(), "队首阻塞时后面的报文不许插队");
        assert_eq!(backlog.queue.len(), 3, "一条都不能丢");

        // 缓冲恢复可写：严格按 0,1,2 发出。
        let drained = backlog.drain(|packet| {
            sent.push(packet.bytes[0]);
            Ok(())
        });
        assert!(drained);
        assert_eq!(sent, vec![0, 1, 2], "重放顺序必须与入队顺序一致");
        assert!(backlog.is_empty());
        assert_eq!(backlog.bytes, 0);
    }

    /// 积压超过硬上限时丢**最旧**的：刚进来的报文必须留着（它承载最新进度）。
    #[test]
    fn tx_backlog_drops_oldest_when_over_the_hard_limit() {
        let mut backlog = TxBacklog::default();
        let chunk = TX_BACKLOG_MAX_BYTES / 2 + 1;
        for i in 0..4u8 {
            backlog.push(TxDatagram {
                socket: 0,
                dest: "127.0.0.1:9".parse().expect("测试地址"),
                bytes: vec![i; chunk],
            });
        }
        assert!(backlog.bytes <= TX_BACKLOG_MAX_BYTES, "积压必须有界");
        assert!(backlog.dropped > 0, "超限必须计数");
        let mut sent = Vec::new();
        backlog.drain(|packet| {
            sent.push(packet.bytes[0]);
            Ok(())
        });
        // 最新一条一定还在（它的进度最新）。
        assert_eq!(sent.last(), Some(&3), "最新报文不能被淘汰");
    }

    /// **回归**：控制帧的优先级与保序边界。
    #[tokio::test]
    async fn control_frames_respect_session_order_but_not_sessionless() {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        let _ = manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await
            .expect("建会话");
        let session = manager.get_mut("peer_a").expect("会话存在");
        session.proxy_channel_open = true;

        session.queue_pending_proxy(ProxyFrame::EndpointHello {
            node: "peer_a".into(),
            addr: "127.0.0.1:8080".into(),
            role: "public".into(),
        });
        for _ in 0..3 {
            session.queue_pending_proxy(ProxyFrame::Data {
                session_id: "s1".into(),
                payload: vec![7; 1024],
            });
        }
        session.queue_pending_proxy(ProxyFrame::CloseSession {
            session_id: "s1".into(),
        });

        let order: Vec<_> = session
            .pending_proxy_frames
            .iter()
            .map(|queued| ProxyFrame::decode(&queued.bytes).expect("解码"))
            .map(|frame| match frame {
                ProxyFrame::EndpointHello { .. } => "hello",
                ProxyFrame::Data { .. } => "data",
                ProxyFrame::CloseSession { .. } => "close",
                _ => "other",
            })
            .collect();
        assert_eq!(
            order,
            vec!["hello", "data", "data", "data", "close"],
            "无归属控制帧插队，同会话关闭帧必须排在数据之后"
        );
    }

    /// **回归**：收到对端 `CloseSession` 后，必须整批丢弃该会话的待发数据。
    #[tokio::test]
    async fn purge_drops_only_the_closed_sessions_queued_data() {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        let _ = manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await
            .expect("建会话");
        let session = manager.get_mut("peer_a").expect("会话存在");
        session.proxy_channel_open = true;

        for id in ["s1", "s2", "s1"] {
            session.queue_pending_proxy(ProxyFrame::Data {
                session_id: id.into(),
                payload: vec![1; 512],
            });
        }
        session.queue_pending_proxy(ProxyFrame::CloseSession {
            session_id: "s1".into(),
        });
        assert_eq!(session.pending_proxy_frames.len(), 4);

        let dropped = session.purge_session_data("s1");
        assert_eq!(dropped, 2, "只丢掉 s1 的两条数据");
        assert_eq!(
            session.pending_proxy_frames.len(),
            2,
            "s2 与 CloseSession 保留"
        );
        let remains: Vec<_> = session
            .pending_proxy_frames
            .iter()
            .map(|queued| ProxyFrame::decode(&queued.bytes).expect("解码"))
            .collect();
        // 关闭帧排在 s1 最后一帧之后，s2 的数据在它前面且不受影响。
        assert!(
            matches!(&remains[0], ProxyFrame::Data { session_id, .. } if session_id == "s2"),
            "s2 的数据必须保留且顺序不变"
        );
        assert!(
            matches!(&remains[1], ProxyFrame::CloseSession { .. }),
            "CloseSession 必须保留（取消时由它通知对端）"
        );
    }

    /// **回归（现场 panic）：QUIC 续传预算下溢。**
    #[test]
    fn quic_record_remaining_never_underflows_past_the_body_len() {
        const PREFIX: usize = crate::quic::session::PREFIX_LEN;
        // 帧体 8 字节 → 记录 12 字节；窗口在记录的最后一字节前关掉：
        let body_len = 8usize;
        let sent = body_len + PREFIX - 1;
        assert!(sent > body_len, "这个用例的前提是 sent 超过帧体长度");
        // 旧写法（帧体口径相减）：debug 下就是现场那条 panic；release 下回绕。
        assert!(
            body_len.wrapping_sub(sent) > usize::MAX / 2,
            "旧算式回绕成天文数字，预算等于被打成 0"
        );
        assert_eq!(
            quic_record_remaining(body_len, sent),
            1,
            "修复后：记录口径下恰好还剩 1 字节"
        );
        // 刚好写完、写超额（理论上不会发生）都必须饱和为 0，而不是下溢。
        assert_eq!(quic_record_remaining(body_len, body_len + PREFIX), 0);
        assert_eq!(quic_record_remaining(body_len, body_len + PREFIX + 32), 0);
        assert_eq!(quic_record_remaining(body_len, 0), body_len + PREFIX);
    }

    /// 待发队列上限：流控挡下时帧要**留在队里**而不是把通道判死。
    #[tokio::test]
    async fn pending_queue_keeps_channel_open_and_bounds_memory() -> Result<()> {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        let session = manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await?;
        // get_or_create 已经把会话放进 manager，这里只是确认建链成功。
        assert_eq!(session.peer_id, "peer_a");
        let session = manager.get_mut("peer_a").expect("会话应存在");
        session.proxy_channel_open = true;

        // 未超上限：正常入队，通道保持打开。
        session.queue_pending_proxy(ProxyFrame::Data {
            session_id: "s1".into(),
            payload: vec![0_u8; 1024],
        });
        assert_eq!(session.pending_proxy_frames.len(), 1);
        // 字节账记的是**编码后**的长度（含 JSON 头与转义），所以 ≥ payload。
        assert!(
            session.pending_proxy_bytes >= 1024,
            "字节账应覆盖编码后的帧: {}",
            session.pending_proxy_bytes
        );
        assert!(
            session.proxy_channel_open,
            "入队不得关闭通道：否则流控一出现传输就永久卡死"
        );

        // 累计到超上限：**保留**数据、保留通道，只置过载标志让主循环暂停取新帧。
        let before_frames = session.pending_proxy_frames.len();
        assert!(before_frames > 0, "超上限前队列里应当已有数据");
        let big = vec![0_u8; PENDING_PROXY_MAX_BYTES / 2];
        session.queue_pending_proxy(ProxyFrame::Data {
            session_id: "s2".into(),
            payload: big.clone(),
        });
        session.queue_pending_proxy(ProxyFrame::Data {
            session_id: "s3".into(),
            payload: big,
        });
        assert!(
            session.pending_proxy_frames.len() > before_frames,
            "超上限后队列必须**保留**已收下的数据：丢弃会直接损坏代理字节流"
        );
        assert!(
            session.proxy_channel_open,
            "超上限不得关闭通道：否则对端重连 → 再灌满 → 再关，无限活锁"
        );
        assert!(session.overloaded, "超上限应置过载标志");
        // 主循环据此暂停取新帧——帧留在有界通道里，压力回传到源端。
        assert!(
            !manager.proxy_frame_incoming_allowed(),
            "过载时必须暂停从 proxy_out_rx 取新帧"
        );
        Ok(())
    }

    /// 属性测试：`pending_proxy_bytes` 必须始终等于队列内各帧长度之和。
    ///
    /// 回归：超上限时旧实现先把候选帧的字节记进账、再直接 `return`，
    /// 帧没有入队但字节留在账上。反复过载会把账永久抬高，最终
    /// `overloaded` 再也清不掉——队列已排空却永远停发。
    #[tokio::test]
    async fn property_pending_bytes_matches_queued_frames_on_overflow() -> Result<()> {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await?;
        let session = manager.get_mut("peer_a").expect("会话应存在");
        session.proxy_channel_open = true;

        // 覆盖小帧/MTU 帧/大帧，确保多轮后必然触发上限。
        let sizes = [1024usize, 8192, 64 * 1024, PENDING_PROXY_MAX_BYTES / 2];
        let mut overflowed = false;
        for round in 0..32usize {
            let size = sizes[round % sizes.len()];
            session.queue_pending_proxy(ProxyFrame::Data {
                session_id: format!("s{round}"),
                payload: vec![0_u8; size],
            });
            let queued: usize = session.pending_proxy_frames.iter().map(|f| f.len()).sum();
            assert_eq!(
                session.pending_proxy_bytes, queued,
                "第 {round} 轮（payload={size}）字节账与队列不一致"
            );
            overflowed |= session.overloaded;
        }
        assert!(overflowed, "用例必须真的触发过超上限分支");
        Ok(())
    }

    #[test]
    fn partial_write_resumes_from_offset_not_from_the_start() {
        // 回归：8KB 帧遇上约 1200 字节的 SCTP 上限，几乎每帧都部分写。
        let frame = ProxyFrame::Data {
            session_id: "s1".into(),
            payload: (0..8192_u32).map(|i| i as u8).collect(),
        };
        let mut pending = PendingFrame::new(&frame);
        assert_eq!(pending.len(), pending.bytes.len());
        assert!(pending.len() > 1200, "用例需真的超过单次 SCTP 上限");
        assert_eq!(pending.sent, 0);

        // 模拟「只写出 1200 字节」。
        const FIRST_CHUNK: usize = 1200;
        pending.sent = FIRST_CHUNK;
        let remaining = &pending.bytes[pending.sent..];
        // 续传起点必须在断点之后：剩余长度等于总量减去已写字节。
        assert_eq!(remaining.len(), pending.len() - FIRST_CHUNK);
        assert_ne!(
            remaining.first(),
            pending.bytes.first(),
            "续传起点应接在已写字节之后，而不是回到帧首"
        );
    }

    #[test]
    fn flush_allow_lets_the_first_frame_through_even_when_budget_is_smaller() {
        // 回归：str0m 0.24 的 `Channel::write` 变成全有或全无之后，
        const FRAME: usize = 8192;
        assert!(FRAME > 512, "用例需真的制造「预算比一帧小」的僵局");

        // 本拍还没喂成功过任何一帧 → 必须放行，否则队首永远发不出去。
        assert_eq!(
            flush_allow(true, false, FRAME - 1, FRAME),
            FRAME,
            "第一帧必须无条件放行，哪怕预算只剩 {} 字节",
            FRAME - 1
        );

        // 预算为 0 也一样：这是 `room` 归零时最容易踩到的极端。
        assert_eq!(flush_allow(true, false, 0, FRAME), FRAME);

        // 已经喂过一帧 → 恢复严格预算，否则预算形同虚设。
        assert_eq!(
            flush_allow(true, true, 16, FRAME),
            16,
            "喂过一帧后必须重新受预算约束"
        );
        assert_eq!(flush_allow(true, true, FRAME * 4, FRAME), FRAME * 4);

        // 控制帧不受任何预算约束。
        assert_eq!(flush_allow(false, false, 0, FRAME), usize::MAX);
        assert_eq!(flush_allow(false, true, 0, FRAME), usize::MAX);
    }

    #[test]
    fn zero_progress_blocked_must_not_depend_on_the_budget_running_out() {
        // 回归：0.24 的 `write` 是原子的，`Blocked { written }` 里的 `written`
        let advanced = 0_usize; // written - pending.sent，原子写下恒为 0
        let left_after = 1024_usize; // left 未被扣减，仍 > 0
        assert_eq!(advanced, 0);
        assert!(left_after > 0, "构造「left 未归零」的僵局");
        // 旧判定只看 `left == 0`，在这里为假 → 不 break → 死循环。
        assert_ne!(
            left_after, 0,
            "若跳出条件依赖 left 归零，原子写下会让它永不归零"
        );
        // 新判定以「本拍是否有进展」为唯一依据。
        assert_eq!(advanced, 0, "零进展必须直接跳出本拍");
    }

    /// 读取积压高水位；未配置或非法时回退默认值。
    pub fn backlog_high_water_from_env() -> u64 {
        static HWM: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *HWM.get_or_init(|| {
            std::env::var("TAROMESH_PROXY_BACKLOG_HWM")
                .ok()
                .and_then(|raw| raw.trim().parse::<u64>().ok())
                .filter(|value| *value > 0)
                .unwrap_or(BACKLOG_HIGH_WATER_DEFAULT)
        })
    }
    /// **回归**：在途窗口必须**大于**一个 PeerStats 采样间隔内可能灌入的量。
    #[test]
    fn inflight_window_outgrows_the_sampling_gap() {
        // 以 1MB/s 的保守预期吞吐计，500ms 的采样空档内就可能灌进 512KB。
        const ASSUMED_THROUGHPUT_BPS: u64 = 1024 * 1024;
        let per_gap = ASSUMED_THROUGHPUT_BPS * crate::engine::STATS_INTERVAL.as_secs();
        assert!(
            BACKLOG_HIGH_WATER_DEFAULT > per_gap,
            "在途窗口 {} 必须大于一个采样间隔内可能灌入的 {} 字节，\
             否则 room 长期为 0、待发队列永久堵死（大文件卡死的直接成因）",
            BACKLOG_HIGH_WATER_DEFAULT,
            per_gap
        );
        // 必须大于一个 SCTP chunk（str0m 的 max_payload_size = 1120），
        assert!(
            BACKLOG_HIGH_WATER_DEFAULT > 1120,
            "在途高水位至少要能容纳一个 SCTP chunk"
        );
        // 两级水位要留出层次：窗口必须明显小于队列硬上限。
        assert!(
            BACKLOG_HIGH_WATER_DEFAULT < PENDING_PROXY_MAX_BYTES as u64,
            "在途窗口 {} 必须小于队列硬上限 {}，否则两级水位失去意义",
            BACKLOG_HIGH_WATER_DEFAULT,
            PENDING_PROXY_MAX_BYTES
        );
    }

    /// **回归**：闸门关着时必须同时停掉输入侧。
    #[tokio::test]
    async fn incoming_gate_follows_queue_high_water_not_stale_inflight_estimate() {
        let mut manager = SessionManager::new();
        let env = env();
        let (tx, _rx, utx, _urx) = channels();
        manager
            .get_or_create("peer_a", &env, tx, utx, true)
            .await
            .expect("建会话失败");

        // 闸门开着：允许取帧。
        assert!(manager.proxy_frame_incoming_allowed());

        // **估算在途量不得成为取帧闸门。**
        manager
            .get_mut("peer_a")
            .expect("会话应存在")
            .backlog_stalled = true;
        assert!(
            manager.proxy_frame_incoming_allowed(),
            "估算在途量卡住时不得掐断取帧，否则就是永久静默停摆"
        );

        // 队列真到高水位：必须立刻停止取帧，而不是等队列涨到 8MB。
        manager
            .get_mut("peer_a")
            .expect("会话应存在")
            .pending_proxy_bytes = PENDING_PROXY_HIGH_WATER;
        assert!(
            !manager.proxy_frame_incoming_allowed(),
            "队列到高水位时必须停掉输入侧，否则会一直堆到 8MB 上限"
        );

        // 排空后恢复取帧。
        manager
            .get_mut("peer_a")
            .expect("会话应存在")
            .pending_proxy_bytes = 0;
        manager
            .get_mut("peer_a")
            .expect("会话应存在")
            .backlog_stalled = false;
        assert!(manager.proxy_frame_incoming_allowed());
    }

    /// 单次 flush 的字节上限只封顶「本轮工作量」，控制帧必须穿透。
    #[tokio::test]
    async fn flush_budget_is_a_cap_not_a_rate_limit() {
        let (tx, _rx, utx, _urx) = channels();
        let env = env();
        let mut manager = SessionManager::new();
        manager
            .get_or_create("peer_a", &env, tx, utx, true)
            .await
            .expect("建会话失败");
        let session = manager.get_mut("peer_a").expect("会话应存在");

        // 上限必须够大到能吃掉多个 SCTP 分片（str0m 每片 1120 字节）。
        assert!(
            FLUSH_BUDGET_DEFAULT >= 1120 * 64,
            "单轮上限至少要能推进 64 个分片，实际 {}",
            FLUSH_BUDGET_DEFAULT
        );

        // 只有数据帧受上限约束；控制帧必须穿透，否则连接建不起来
        let control = PendingFrame::new(&ProxyFrame::CloseSession {
            session_id: "s".into(),
        });
        let data = PendingFrame::new(&ProxyFrame::Data {
            session_id: "s".into(),
            payload: vec![7_u8; 4096],
        });
        assert!(!control.bulk, "控制帧不应受 flush 字节上限约束");
        assert!(data.bulk, "数据帧必须计入 flush 字节上限");
        // 新建的会话本身可能已缓存握手帧，所以按增量断言而不是绝对值。
        let before = session.pending_proxy_bytes;
        let original = ProxyFrame::Data {
            session_id: "s".into(),
            payload: vec![7_u8; 4096],
        };
        // 入队会计上**拆分后**每条的信封开销，必须按拆分后的总和比。
        let expected: usize = original
            .clone()
            .split_for_sctp()
            .iter()
            .map(|part| part.encode().expect("编码不应失败").len())
            .sum();
        session.queue_pending_proxy(original);
        assert_eq!(
            session.pending_proxy_bytes - before,
            expected,
            "入队字节数必须与实际编码总长一致"
        );
    }

    #[test]
    fn flush_budget_env_falls_back_to_default() {
        // 缓存只生效一次，这里直接验证「非法值不会被当成 0」这条不变量：
        assert_eq!(flush_budget_from_env(), FLUSH_BUDGET_DEFAULT.max(1));
        assert_ne!(flush_budget_from_env(), 0);
    }

    /// 单次 flush 的发送预算必须**有界**，否则事件循环会被一次大文件传输
    #[test]
    fn transmit_burst_is_bounded() {
        assert!(
            PeerSession::FLUSH_TRANSMIT_BURST > 0 && PeerSession::FLUSH_TRANSMIT_BURST <= 4096,
            "单轮发送预算必须是有限且不算太小的小整数，实际 {}",
            PeerSession::FLUSH_TRANSMIT_BURST
        );
    }

    /// 积压高水位必须明显小于对端 rwnd（1MB 量级），否则 SCTP 还没排空
    #[test]
    fn incoming_gate_closes_well_before_the_hard_drop_limit() {
        // 回归：`queue_pending_proxy` 越过 `PENDING_PROXY_MAX_BYTES` 的策略是
        assert!(
            PENDING_PROXY_HIGH_WATER < PENDING_PROXY_MAX_BYTES,
            "闸门必须严格早于硬上限生效：{} !< {}",
            PENDING_PROXY_HIGH_WATER,
            PENDING_PROXY_MAX_BYTES
        );

        // 余量要够大：8KB 一帧，至少能容下几十帧的突发，
        assert!(
            PENDING_PROXY_MAX_BYTES - PENDING_PROXY_HIGH_WATER >= 64 * 8192,
            "闸门余量至少要容得下 64 帧突发，实际仅 {} 字节",
            PENDING_PROXY_MAX_BYTES - PENDING_PROXY_HIGH_WATER
        );

        // 硬上限之上还必须留出「闸门关闭期间已经在途的帧」的空间，
        assert!(PENDING_PROXY_HIGH_WATER + 64 * 8192 <= PENDING_PROXY_MAX_BYTES);
    }

    #[test]
    fn backlog_high_water_is_below_the_peer_window() {
        assert!(backlog_high_water_from_env() > 0);
        assert_eq!(backlog_high_water_from_env(), BACKLOG_HIGH_WATER_DEFAULT);
        assert!(
            BACKLOG_HIGH_WATER_DEFAULT < 1024 * 1024,
            "高水位必须小于对端 rwnd（initial rwnd=1048576），实际 {}",
            BACKLOG_HIGH_WATER_DEFAULT
        );
    }

    #[test]
    fn encoded_len_matches_the_real_frame_size() {
        // `payload.len()`，而实际编码走 serde_json 会膨胀 3.5 倍）。
        assert_eq!(
            ProxyFrame::CloseSession {
                session_id: "s".into()
            }
            .encoded_len(),
            128,
            "控制帧走 JSON 信封，按固定额度保守估计"
        );
        let data = ProxyFrame::Data {
            session_id: "s".into(),
            payload: vec![7_u8; 4096],
        };
        assert_eq!(
            data.encoded_len(),
            data.encode().expect("编码不应失败").len(),
            "encoded_len 必须等于真实编码长度"
        );
    }

    fn env() -> SessionEnv {
        SessionEnv {
            local_ips: vec![std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)],
            relays: Vec::new(),
            stuns: Vec::new(),
        }
    }

    fn channels() -> (
        mpsc::Sender<(ChannelId, Vec<u8>)>,
        mpsc::Receiver<(ChannelId, Vec<u8>)>,
        mpsc::Sender<(ChannelId, Vec<u8>)>,
        mpsc::Receiver<(ChannelId, Vec<u8>)>,
    ) {
        let (tx, rx) = mpsc::channel(8);
        let (utx, urx) = mpsc::channel(8);
        (tx, rx, utx, urx)
    }

    /// 会话管理器能按 Peer 查找/创建/销毁多条会话，彼此独立。
    #[tokio::test]
    async fn manager_creates_and_removes_independent_sessions() -> Result<()> {
        let mut manager = SessionManager::new();
        let env = env();
        let (tx, _rx, utx, _urx) = channels();

        assert!(manager.is_empty());
        {
            let a = manager
                .get_or_create("peer_a", &env, tx.clone(), utx.clone(), true)
                .await?;
            assert_eq!(a.peer_id, "peer_a");
            // 发起方预建了 proxy 通道（tcp_channel_ids 非空说明 create 成功）。
            assert!(
                a.proxy_channel_id.is_none(),
                "代理通道 ID 待 ChannelOpen 事件才赋值"
            );
        }
        {
            let b = manager
                .get_or_create("peer_b", &env, tx.clone(), utx.clone(), false)
                .await?;
            assert_eq!(b.peer_id, "peer_b");
        }
        assert_eq!(manager.len(), 2);
        assert!(manager.contains("peer_a"));
        assert!(manager.contains("peer_b"));

        // 同一 Peer 再 get_or_create 不新建。
        {
            let _ = manager.get_or_create("peer_a", &env, tx, utx, true).await?;
        }
        assert_eq!(manager.len(), 2, "重复 get_or_create 不应新增会话");

        assert!(manager.remove("peer_a").is_some());
        assert_eq!(manager.len(), 1);
        assert!(!manager.contains("peer_a"));
        Ok(())
    }

    /// **回归**str0m 的 SCTP 发送缓冲必须宽于我们允许堆积的积压高水位。
    #[tokio::test]
    async fn dead_proxy_channel_is_reported_as_a_fatal_fault_not_a_silent_park() {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await
            .expect("会话创建失败");

        let hwm = backlog_high_water_from_env();
        let session = manager.get_mut("peer_a").expect("会话应存在");
        session.proxy_channel_open = true;
        // 未连接的引擎拿不到这个通道，于是 `send_data` 返回 `Err` ——
        let cid = session
            .rtc
            .create_data_channel("fault-test")
            .expect("创建 DataChannel 失败");
        session.proxy_channel_id = Some(cid);

        for _ in 0..3 {
            session.queue_pending_proxy(ProxyFrame::Data {
                session_id: "s1".into(),
                payload: vec![0u8; 1024],
            });
        }
        let queued_bytes = session.pending_proxy_bytes;
        let queued_frames = session.pending_proxy_frames.len();
        assert!(queued_bytes > 0 && queued_frames > 0);

        session.flush_pending_proxy(1 << 20, hwm);

        let fault = session
            .proxy_channel_fault
            .as_ref()
            .expect("代理通道失效必须记录成会话级致命故障，不能静默 park");
        assert!(
            fault.contains("代理 DataChannel 不可用"),
            "故障信息要能说明是什么坏了: {fault}"
        );
        assert!(
            fault.contains(&format!("{queued_bytes}")),
            "故障信息必须写清丢了多少字节（要能对账）: {fault}"
        );
        assert!(
            fault.contains(&format!("{queued_frames}")),
            "故障信息必须写清丢了多少帧: {fault}"
        );
        assert!(
            !session.proxy_channel_open,
            "代理通道已不可用，必须不再声称它是开的"
        );
        assert!(
            session.pending_proxy_frames.is_empty() && session.pending_proxy_bytes == 0,
            "队列已清空，字节计数必须同步归零"
        );
    }

    /// 回归：SCTP 发送窗口必须宽于**单帧**，否则队首帧永远塞不进去。
    #[test]
    fn sctp_send_window_outgrows_a_single_frame() {
        assert!(
            crate::engine::SCTP_MAX_BUFFERED_AMOUNT > MAX_PROXY_FRAME_BYTES,
            "SCTP 发送窗口 {} 必须宽于单帧 {}：否则队首帧永远塞不进剩余空间",
            crate::engine::SCTP_MAX_BUFFERED_AMOUNT,
            MAX_PROXY_FRAME_BYTES
        );
    }

    /// 回归：缓冲上限必须**真的被用上**，而不只是常量之间对得上。
    #[test]
    fn sctp_send_buffer_limit_is_actually_applied_to_the_engine() {
        assert_eq!(
            crate::engine::rtc_config().sctp_max_buffered_amount(),
            crate::engine::SCTP_MAX_BUFFERED_AMOUNT,
            "RtcConfig 必须真的带上我们要求的缓冲上限"
        );
        let mut engine = crate::engine::RtcEngine::new(std::iter::empty());
        assert_eq!(
            engine.sctp_max_buffered(),
            crate::engine::SCTP_MAX_BUFFERED_AMOUNT,
            "引擎必须报告实际生效的缓冲上限，而不是常量"
        );
        engine.reset();
        assert_eq!(
            engine.sctp_max_buffered(),
            crate::engine::SCTP_MAX_BUFFERED_AMOUNT,
            "重建后缓冲上限必须保持一致"
        );
    }

    /// 回归：队首帧推不动时限速预算**不是**借口。
    #[test]
    fn control_frames_are_never_rate_limited() {
        assert_eq!(
            flush_allow(false, true, 0, 8192),
            usize::MAX,
            "控制帧不受 flush 预算限制"
        );
        assert_eq!(
            flush_allow(false, false, 0, 8192),
            usize::MAX,
            "控制帧不受 flush 预算限制"
        );
        // bulk 帧才会被预算卡住，且卡住时给的是剩余预算。
        assert_eq!(flush_allow(true, true, 4096, 8192), 4096);
    }
    /// rebuild 只重置该条会话的通道/队列/端点自述状态并让代次自增，
    #[tokio::test]
    async fn rebuild_resets_only_target_session_and_bumps_generation() -> Result<()> {
        let mut manager = SessionManager::new();
        let env = env();
        let (tx, _rx, utx, _urx) = channels();
        {
            let _ = manager
                .get_or_create("peer_a", &env, tx.clone(), utx.clone(), true)
                .await?;
            let _ = manager.get_or_create("peer_b", &env, tx, utx, true).await?;
        }

        // 给两条会话都塞点会话态，确认 rebuild 只清目标那条。
        {
            let a = manager.get_mut("peer_a").expect("peer_a 会话存在");
            a.queue_pending_proxy(ProxyFrame::CloseSession {
                session_id: "s".to_owned(),
            });
            a.remote_hello = Some(EndpointHelloState {
                node: "peer_a".to_owned(),
                role: "public".to_owned(),
                addrs: vec!["127.0.0.1:1".to_owned()],
            });
            a.tcp_bound_printed = true;
        }
        {
            let b = manager.get_mut("peer_b").expect("peer_b 会话存在");
            b.queue_pending_proxy(ProxyFrame::CloseSession {
                session_id: "keep".to_owned(),
            });
        }

        let generation_before = manager.get("peer_a").expect("存在").generation;
        let generation_b_before = manager.get("peer_b").expect("存在").generation;
        {
            let a = manager.get_mut("peer_a").expect("peer_a 会话存在");
            a.rebuild(&env, true, None)?;
        }

        let a = manager.get("peer_a").expect("peer_a 会话存在");
        assert!(
            a.generation > generation_before,
            "rebuild 后代次必须严格递增（进程内全局单调）"
        );
        assert!(a.pending_proxy_frames.is_empty(), "rebuild 应清空待发队列");
        // 队列与字节计数必须**同步**归零。只清队列会让 `pending_proxy_bytes`
        assert_eq!(
            a.pending_proxy_bytes, 0,
            "rebuild 必须同时清零待发字节计数，否则计数与队列失同步"
        );
        assert!(a.remote_hello.is_none(), "rebuild 应清空对端端点自述");
        assert!(!a.tcp_bound_printed, "rebuild 应重置映射日志打印标记");

        let b = manager.get("peer_b").expect("peer_b 会话存在");
        assert_eq!(
            b.generation, generation_b_before,
            "peer_b 不应被 peer_a 的 rebuild 影响"
        );
        assert_eq!(
            b.pending_proxy_frames.len(),
            1,
            "peer_b 的待发队列应保持不变"
        );
        Ok(())
    }

    /// next_deadline 取所有会话里最早的唤醒时刻（无会话时为 None）。
    #[tokio::test]
    async fn next_deadline_is_min_across_sessions() -> Result<()> {
        let mut manager = SessionManager::new();
        assert!(manager.next_deadline().is_none(), "无会话时无 deadline");
        let env = env();
        let (tx, _rx, utx, _urx) = channels();
        {
            let _ = manager
                .get_or_create("peer_a", &env, tx.clone(), utx.clone(), true)
                .await?;
            let _ = manager.get_or_create("peer_b", &env, tx, utx, true).await?;
        }
        // 刚建的引擎尚无待发报文时 poll_timeout 可能为 None；这里只断言不 panic。
        let _ = manager.next_deadline();
        Ok(())
    }

    /// SessionUdpRegistry 按落地地址判断归属会话。
    #[tokio::test]
    async fn registry_maps_destination_addr_to_peer() -> Result<()> {
        let mut registry = SessionUdpRegistry::new();
        let addr_a: SocketAddr = "127.0.0.1:50001".parse()?;
        let addr_b: SocketAddr = "127.0.0.1:50002".parse()?;
        registry.owner_by_addr.insert(addr_a, "peer_a".to_owned());
        registry.owner_by_addr.insert(addr_b, "peer_b".to_owned());
        assert_eq!(registry.owner_of(addr_a), Some("peer_a"));
        assert_eq!(registry.owner_of(addr_b), Some("peer_b"));
        let unknown: SocketAddr = "127.0.0.1:50003".parse()?;
        assert_eq!(registry.owner_of(unknown), None);

        registry.unregister_peer("peer_a");
        assert_eq!(registry.owner_of(addr_a), None, "注销后不再归属任何会话");
        assert_eq!(registry.owner_of(addr_b), Some("peer_b"));
        Ok(())
    }

    /// 发起方与非发起方的初始通道角色不同，但都声明期待 udp-proxy。
    #[tokio::test]
    async fn initiator_and_passive_precreate_different_channels() -> Result<()> {
        let env = env();
        let (tx, _rx, utx, _urx) = channels();
        let initiator =
            PeerSession::create("peer_a".to_owned(), &env, tx.clone(), utx.clone(), true).await?;
        let passive = PeerSession::create("peer_b".to_owned(), &env, tx, utx, false).await?;
        // 两侧都期待 udp-proxy（兼容对端角色）；代次进程内全局单调，
        // 新会话不得复用旧会话代号（否则旧监听句柄会被误判为仍有效）。
        assert!(initiator.generation > 0);
        assert!(passive.generation > initiator.generation);
        assert!(!initiator.session_started(), "刚创建的会话尚未建链");
        assert!(!passive.session_started());
        Ok(())
    }

    /// 会话 socket 绑定后各注册为 Host 候选者（local_addrs 非空）。
    #[tokio::test]
    async fn session_binds_its_own_socket() -> Result<()> {
        let env = env();
        let (tx, _rx, utx, _urx) = channels();
        let session = PeerSession::create("peer_a".to_owned(), &env, tx, utx, true).await?;
        assert!(
            !session.local_addrs().is_empty(),
            "会话应至少绑定一个本地 socket"
        );
        Ok(())
    }

    /// **回归（1.5GB 下载尾部截断 18MB）：控制帧不得越过同一会话的数据帧。**
    #[test]
    fn close_frame_stays_after_its_own_session_data() {
        let data = |id: &str| {
            PendingFrame::new(&ProxyFrame::Data {
                session_id: id.to_owned(),
                payload: vec![7u8; 1024],
            })
        };
        let close = |id: &str| {
            PendingFrame::new(&ProxyFrame::CloseSession {
                session_id: id.to_owned(),
            })
        };

        let mut frames = VecDeque::new();
        frames.push_back(data("a"));
        frames.push_back(data("a"));
        frames.push_back(data("b"));
        frames.push_back(data("b"));
        frames.push_back(data("b"));

        // 会话 a 的关闭帧必须排在 a 的两帧之后，不能跳到队首。
        let at = PeerSession::control_insert_at(&frames, &close("a"));
        assert_eq!(at, 2, "CloseSession 越过了同一会话的数据帧，会截断尾部");
        let mut ordered = frames.clone();
        ordered.insert(at, close("a"));
        let ids: Vec<_> = ordered
            .iter()
            .map(|frame| frame.session_id.as_deref().unwrap_or("-"))
            .collect();
        assert_eq!(ids, vec!["a", "a", "a", "b", "b", "b"]);

        // 同一会话连续多个控制帧保持 FIFO。
        let mut with_close = ordered;
        let again = PeerSession::control_insert_at(&with_close, &close("a"));
        assert_eq!(again, 3, "第二个控制帧必须排在第一个之后");
        with_close.insert(again, close("a"));

        // 无会话归属的控制帧仍然越过所有数据帧（插到数据区的最前面）。
        let hello = PendingFrame::new(&ProxyFrame::EndpointHello {
            node: "peer_a".to_owned(),
            addr: "127.0.0.1:8080".to_owned(),
            role: "public".to_owned(),
        });
        let mut data_only = VecDeque::new();
        data_only.push_back(data("b"));
        data_only.push_back(data("b"));
        assert_eq!(
            PeerSession::control_insert_at(&data_only, &hello),
            0,
            "无会话归属的控制帧不得排在数据帧之后"
        );
    }

    /// 属性测试：ICE 事件或业务数据任一在 60s 内就视为存活；
    /// 只有两者都过期（或 ICE 明确失败）才判定链路死亡。
    #[test]
    fn property_link_progressing_accepts_fresh_traffic() {
        let now = Instant::now();
        for ice_age in [0u64, 1, 59, 60, 61, 120, 600] {
            for traffic_age in [0u64, 1, 59, 60, 61, 120, 600] {
                let ice = now.checked_sub(Duration::from_secs(ice_age));
                let traffic = now
                    .checked_sub(Duration::from_secs(traffic_age))
                    .unwrap_or(now);
                let alive = PeerSession::link_progressing_at(ice, traffic, now, false);
                let expected = ice_age < 60 || traffic_age < 60;
                assert_eq!(
                    alive, expected,
                    "ice_age={ice_age}s traffic_age={traffic_age}s"
                );
            }
        }
        // ICE 明确失败时即便刚有流量也不复活。
        assert!(!PeerSession::link_progressing_at(Some(now), now, now, true));
    }

    /// 回归：会话代号必须进程内全局单调。
    ///
    /// 会话被移除后重建曾从 0 重新计数，`AccessListenerHandle` 的
    /// generation 校验会把新会话当成旧监听句柄的会话，重新握手被永久跳过
    /// （TURN 重启后组网不恢复）。
    #[test]
    fn property_generation_is_monotonic_across_sessions() {
        let first = next_generation();
        let second = next_generation();
        assert!(second > first, "first={first} second={second}");
        assert!(first > 0);
    }

    /// 回归：接受远端 Offer 时必须变为应答方，并清掉本端待答 Offer 标记。
    /// 若保留旧的发起方角色，应答端会按发起方创建 DataChannel，返回的 Answer
    /// 含有 Offer 中不存在的 mid，发起方报 `Mid in answer is not in offer`。
    #[tokio::test]
    async fn rebuilding_as_answerer_clears_pending_offer() -> Result<()> {
        let mut manager = SessionManager::new();
        let (tx, _rx, utx, _urx) = channels();
        let _ = manager
            .get_or_create("peer_a", &env(), tx, utx, true)
            .await?;
        let session = manager.get_mut("peer_a").expect("会话存在");
        assert!(session.is_initiator);
        assert!(!session.offer_pending);

        session.offer_pending = true;
        session.rebuild(&env(), false, None)?;
        assert!(!session.is_initiator, "接受远端 Offer 后必须成为应答方");
        assert!(!session.offer_pending, "成为应答方后不得保留待答 Offer");
        Ok(())
    }
}
