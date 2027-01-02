//! TaroMesh 客户端运行时：多会话 `tokio::select!` 事件循环与共享状态。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    coordination::{
        clamp_publish_services_for, compute_offer_targets, fetch_access_routes, fetch_node_types,
        group_publish_targets, query_peer_status,
    },
    frames,
    signal::{
        connect_with_backoff, is_transient_signal_error, parse_registration_response, send_signal,
        verify_identity, web_request, PendingWeb, SignalSocket, WebRelay,
        MAX_WS_TRANSIENT_FAILURES,
    },
};
use anyhow::{Context, Result};
use client::{
    engine::RtcEngine,
    policy::PolicyManager,
    proxy::{
        AccessListenerHandle, LoopOutbox, ProxyBridge, ProxyFrame, RouteTarget, RoutedFrame,
        TcpProxyTarget,
    },
    service_manager::{ServiceEvent, ServiceManager},
    session::{
        EndpointHelloState, PeerSession, SessionEnv, SessionManager, SessionUdpRegistry,
        TaggedUdpInbound,
    },
    storage::{service_state, AccessService, Database},
    turn::{connect_first_working, TurnClient, TurnPacket, TURN_ALLOCATE_TIMEOUT},
    udp_proxy::{RoutedUdp, UdpProxyListener, UdpProxyTarget},
};
use common::StunServer;
use futures_util::{SinkExt, StreamExt};
use shared_control::protocol::{SignalMessage, UdpPacketHeader};
use str0m::channel::ChannelId;
use tokio::{sync::mpsc, time::sleep_until};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, error, info, warn};

/// 周期刷新的结果载荷：(在线集合, 本地黑名单, 访问路由, 本轮查询过的
pub type RefreshPayload = std::result::Result<
    (
        HashSet<String>,
        HashSet<String>,
        Vec<(i64, String, String)>,
        HashSet<String>,
        // 本机作为 Server 时“经我发布”的 (peer_id, service_id) 快照。
        Vec<(String, String)>,
    ),
    anyhow::Error,
>;

/// 主循环的全部共享状态。
pub struct AppState {
    /// 本端 Peer 标识（信令注册与所有出站帧的来源标识）。
    pub peer_id: String,
    /// IPC 退出通知：GUI 点"退出守护进程"时通知事件循环收尾。
    pub ipc_shutdown: Arc<tokio::sync::Notify>,
    /// IPC 重启通知：GUI 改完配置（换用户等）后退出，由服务管理器拉起。
    pub ipc_restart: Arc<tokio::sync::Notify>,
    /// 发布服务变更 → 立即刷新（不用等周期）。
    pub refresh_wake: Arc<tokio::sync::Notify>,
    /// 一次性强制断开集合（peer_id）：事件循环读取后清空，不落永久黑名单。
    pub force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 被动端远程桌面断开集合（peer_id）：只关闭该 Peer 的 `_rdp` TCP
    pub rdp_force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 动态发布入口关闭句柄：`peer_id\\0service_id` → 监听任务。
    pub served_listeners:
        Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
    /// 下一轮从 `dynamic_entries` 删除的服务 ID。
    pub dynamic_drop: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 在途测速探针（GUI 的"测速"用）：收到对端应答时回填耗时。
    pub latency_probes: crate::ipc_service::LatencyProbes,
    /// 控制帧出站器（事件循环侧，永不阻塞）。
    pub control_out: LoopOutbox,
    /// 信令服务器地址（断线重连用）。
    pub signal_url: String,
    /// 用户绑定凭据（注册与身份验证用）。
    pub verify_token: Option<String>,
    /// 本端作为 **Server 节点**的登记信息（`None` = 普通节点）。
    pub server_info: Option<common::ServerNodeInfo>,
    /// SQLite 句柄（黑名单检查等主循环内查询）。
    pub database: Database,
    /// 服务管理器：被动/发布/访问三类服务的状态机。
    pub service_manager: ServiceManager,
    /// 策略管理器（连接数/限速约束，随策略刷新热更新）。
    pub policy_manager: Arc<PolicyManager>,
    /// 用户绑定成功后记录的账号（发布请求随帧携带）。
    pub bound_account: Arc<std::sync::Mutex<Option<String>>>,
    /// 经信令中转的 Web 请求 pending 表。
    pub pending_web: PendingWeb,
    /// 启动引导阶段经 [`startup_web_request`] 缓冲的信令帧（注册回执 /
    pub prelude: VecDeque<String>,
    /// 会话预备所需的共享管线与环境（独立 socket + 引擎）。
    pub host: SessionHost,
    /// 每个目标 Peer 一条独立会话。
    pub sessions: SessionManager,
    /// 会话 UDP socket 注册表（入站报文归属标签）。
    pub udp_registry: SessionUdpRegistry,
    /// "已发 Offer"标记集合（会话重建时摘除以便重发）。
    pub offers_sent: HashSet<String>,
    /// TCP 代理会话归属表：session_id → 所属 Peer。
    pub tcp_session_owner: HashMap<String, String>,
    /// TCP 代理会话对应的服务 ID（入站 OpenSession 携带），用于只关闭
    pub tcp_session_service: HashMap<String, String>,
    /// UDP 代理会话归属表：session_id → 所属 Peer。
    pub udp_session_owner: HashMap<u64, String>,
    /// 动态入口去重表：service_id → (proto, 实际端口)。
    pub dynamic_entries: HashMap<String, (String, u16)>,
    /// 访问服务本地入口登记：行 ID → (监听端口, 会话代次)。
    pub access_listeners: HashMap<i64, AccessListenerHandle>,
    /// 动态/访问侧 UDP 入口监听器集合。
    pub udp_proxy_listeners: Vec<Arc<UdpProxyListener>>,
    /// 本端端点自述（角色 + 已知入口地址）。
    pub own_hello: EndpointHelloState,
    /// 访问服务建链候选（托管方在线且未拉黑）。
    pub access_candidates: Vec<AccessService>,
    /// 访问路由：passive_service_id → 托管 Peer。
    pub access_routes: HashMap<i64, String>,
    /// 最近一次成功刷新拿到的在线快照。
    pub last_online: HashSet<String>,
    /// 最近一次成功刷新拿到的黑名单快照。
    pub last_blacklisted: HashSet<String>,
    /// 主动代理桥接（发布方/访客侧出站）。
    pub local_bridge: ProxyBridge,
    /// 被动代理桥接（被访侧出站）。
    pub target_bridge: ProxyBridge,
    /// TCP 代理目标组件（OpenSession → 本地服务）。
    pub proxy_target: Arc<TcpProxyTarget>,
    /// UDP 代理目标组件（UDP 报文 → 本地服务）。
    pub udp_proxy_target: Arc<UdpProxyTarget>,
    /// 信令 WebSocket（主循环独占读写）。
    pub ws: SignalSocket,
    /// 后台任务经信令中转发消息的出站通道。
    pub ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
    /// 共享桥接的 TCP 代理帧出站通道。
    pub udp_out_tx: mpsc::Sender<RoutedUdp>,
    /// 断线重连的退避间隔（成功后重置回初值）。
    pub reconnect_delay: Duration,
    /// 信令读到瞬时错误的连续次数。
    pub ws_transient_failures: u32,
    /// 各会话 UDP 入站汇聚通道（打标）。
    pub udp_in_rx: mpsc::Receiver<TaggedUdpInbound>,
    /// 各会话 TURN 控制入站汇聚通道（打标）。
    pub turn_in_rx: mpsc::Receiver<(String, TurnPacket)>,
    /// TCP 代理 DataChannel 数据汇聚通道（打标）。
    pub channel_data_rx: mpsc::Receiver<(String, ChannelId, Vec<u8>)>,
    /// UDP 代理 DataChannel 数据汇聚通道（打标）。
    pub udp_channel_data_rx: mpsc::Receiver<(String, ChannelId, Vec<u8>)>,
    /// 桥接产出的 TCP 代理帧出站接收端。
    pub proxy_out_rx: mpsc::Receiver<RoutedFrame>,
    /// UDP 代理报文出站接收端。
    pub udp_out_rx: mpsc::Receiver<RoutedUdp>,
    /// 后台任务信令出站接收端。
    pub ws_out_rx: mpsc::UnboundedReceiver<SignalMessage>,
    /// QUIC 数据面：所有 Peer 的入站帧汇聚通道。
    pub quic_in_rx: mpsc::Receiver<(String, Vec<u8>)>,
    /// QUIC 建连成功、等待挂载到对应 Peer 的会话。
    pub quic_ready_rx: mpsc::Receiver<client::quic::hub::ReadySession>,
    /// QUIC DATAGRAM 入站（UDP 代理 / 未来 WireGuard）。
    pub quic_datagram_rx: mpsc::Receiver<(std::sync::Arc<str>, bytes::Bytes)>,
    /// QUIC 编排者。`None` = 本端未启用 QUIC，全部流量走 SCTP。
    pub quic_hub: Option<std::sync::Arc<client::quic::hub::QuicHub>>,
    /// 周期刷新结果接收端（结果由事件循环在刷新定时器到点时 spawn 的
    pub refresh_rx: mpsc::Receiver<RefreshPayload>,
    /// 周期刷新结果发送端：事件循环把克隆分发给每轮 spawn 的查询任务。
    pub refresh_tx: mpsc::Sender<RefreshPayload>,
    /// 访问服务查询参数：行 ID + `passive_service_id`（刷新任务批量解析

    /// 发布服务的全部目标 Peer（`remotepeerid` 去重）：精准在线状态查询
    #[allow(dead_code)]
    pub publish_target_peers: HashSet<String>,
    /// WireGuard 组网运行时（阶段四）：帧处理时取本端组网身份。
    pub wireguard: Arc<client::wireguard::runtime::WireGuardRuntime>,
    /// 带宽统计监管器（阶段一）：数据面按服务计数，这里管开关与定时反馈。
    pub bandwidth: Arc<client::bandwidth::BandwidthSupervisor>,
    /// 服务状态事件通道（与 `main.rs` 的 `service_event_rx` 同一条）。
    pub service_event_tx: mpsc::Sender<ServiceEvent>,
    /// 配置文件路径：被服务商移除时用它持久化清除 `[Service] user_token`。
    pub config_path: Option<std::path::PathBuf>,
}

/// 核心事件循环：逐会话驱动 + 六路 `select!` 调度，永不正常返回。
#[derive(Debug, Clone)]
struct PeerQuic {
    fingerprint: String,
    received_at: Instant,
    control: bool,
    datagram: bool,
}

impl PeerQuic {
    fn caps(&self) -> client::quic::hub::QuicCaps {
        client::quic::hub::QuicCaps {
            control: self.control,
            datagram: self.datagram,
        }
    }
}

pub async fn run_event_loop(app: AppState) -> Result<()> {
    let AppState {
        peer_id,
        ipc_shutdown,
        ipc_restart,
        refresh_wake,
        force_disconnect,
        rdp_force_disconnect,
        served_listeners,
        dynamic_drop,
        latency_probes,
        control_out,
        signal_url,
        mut verify_token,
        mut server_info,
        database,
        service_manager,
        policy_manager,
        bound_account,
        pending_web,
        mut prelude,
        mut host,
        mut sessions,
        mut udp_registry,
        mut offers_sent,
        mut tcp_session_owner,
        mut tcp_session_service,
        mut udp_session_owner,
        mut dynamic_entries,
        mut access_listeners,
        mut udp_proxy_listeners,
        mut own_hello,
        mut access_candidates,
        mut access_routes,
        wireguard,
        bandwidth,
        mut last_online,
        mut last_blacklisted,
        local_bridge,
        target_bridge,
        proxy_target,
        udp_proxy_target,
        mut ws,
        ws_out_tx,
        udp_out_tx,
        mut reconnect_delay,
        mut ws_transient_failures,
        mut udp_in_rx,
        mut turn_in_rx,
        mut channel_data_rx,
        mut udp_channel_data_rx,
        mut proxy_out_rx,
        mut udp_out_rx,
        mut ws_out_rx,
        mut quic_in_rx,
        mut quic_ready_rx,
        mut quic_datagram_rx,
        quic_hub,
        mut refresh_rx,
        refresh_tx,

        publish_target_peers: _,
        service_event_tx,
        config_path,
    } = app;
    // Offer 目标集合（发布目标 ∪ 在线且未拉黑的访问托管方），每轮在线刷新重算。
    let mut offer_targets: Vec<String>;
    // UDP 通道一旦打开就记住描述文本：服务入口通常创建于通道打开之后，
    let mut last_udp_desc: Option<String> = None;
    // 周期性精准刷新：定时器到点时事件循环 spawn 一个中转查询任务（访问
    let mut refresh_period = PEER_REFRESH_INTERVAL;
    let mut next_refresh = tokio::time::Instant::now() + refresh_period;
    // 已连续快速刷新的轮数：对端长期离线时用它把周期拉回稳态。
    let mut fast_refresh_rounds: u32 = 0;
    // 刷新窗口，见心跳里的维护与刷新结果分支的周期决策。
    let mut ever_connected: HashSet<String> = HashSet::new();
    // 流控重试节拍。**必须在循环外建一次**：`tokio::time::interval` 每次循环
    let mut pending_flush = tokio::time::interval(PENDING_FLUSH_INTERVAL);
    pending_flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 事件循环侧的出站投递器：控制帧经它发送，**永不阻塞**。
    let flush_budget = client::session::flush_budget_from_env();
    let backlog_hwm = client::session::backlog_high_water_from_env();
    let mut proxy_stats_ticks: u64 = 0;
    // 本轮心跳周期内由 `proxy_out_rx` 取走的代理帧数（诊断用，见心跳日志）。
    let mut proxy_frames_in: u64 = 0;
    // 主循环心跳：`PeerStats` 断流只能说明「循环停了」，说不出「卡在哪」。
    let mut loop_iters: u64 = 0;
    let mut last_heartbeat = tokio::time::Instant::now();
    // 发布请求/入口端口分配是异步的：服务刚添加时可能刚好错过 DataChannel
    let mut last_publish_retry = tokio::time::Instant::now();
    // 中转路由自愈：直连断开/目标重启后，周期性重发允许网段里的虚拟 IP
    let mut last_transit_resync = tokio::time::Instant::now();
    // WireGuard 对端累计字节的上一采样点：用于把累计值换算成速率。
    let mut wg_traffic_last: HashMap<String, (u64, u64, tokio::time::Instant)> = HashMap::new();
    // 建成连接前的待办 QUIC 通告：`peer -> (端口, 证书指纹)`。
    let mut pending_quic: HashMap<String, PeerQuic> = HashMap::new();
    // 无归属会话的丢帧计数（日志降噪用，见 `route_routed_frame`）。
    let mut dropped_unknown: HashMap<String, u64> = HashMap::new();
    // 被动 RDP 单控锁的回收判据：只有本次快照**确实建立过通道**之后，才允许
    let mut rdp_passive_seen_at: Option<i64> = None;
    // ── 循环停摆看门狗 ──
    let loop_mark = Arc::new(portable_atomic::AtomicU64::new(0));
    let loop_stage = Arc::new(std::sync::atomic::AtomicU8::new(STAGE_IDLE));
    {
        let mark = Arc::clone(&loop_mark);
        let stage = Arc::clone(&loop_stage);
        tokio::spawn(async move {
            let mut last = mark.load(std::sync::atomic::Ordering::Relaxed);
            let mut last_change = std::time::Instant::now();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let now = mark.load(std::sync::atomic::Ordering::Relaxed);
                if now != last {
                    last = now;
                    last_change = std::time::Instant::now();
                    continue;
                }
                let stalled = last_change.elapsed();
                if stalled >= std::time::Duration::from_secs(5) {
                    error!(
                        stage = stage_name(stage.load(std::sync::atomic::Ordering::Relaxed)),
                        stalled_s = stalled.as_secs(),
                        "事件循环停摆：5 秒以上没有任何推进（stage 就是当前卡住的 await）"
                    );
                }
                // 永久停摆不能只打日志：60 秒仍无推进就主动失败退出，让
                if stalled >= std::time::Duration::from_secs(60) {
                    error!(
                        stage = stage_name(stage.load(std::sync::atomic::Ordering::Relaxed)),
                        stalled_s = stalled.as_secs(),
                        "事件循环卡死超过 60 秒，主动退出并由服务管理器重启"
                    );
                    crate::daemon::mark_restart_requested();
                    std::process::exit(1);
                }
            }
        });
    }
    // 品牌信息（About 页面 / 动态图标）：启动注册已成功，立即拉一次——
    {
        let ws_out_tx = ws_out_tx.clone();
        let pending_web = pending_web.clone();
        tokio::spawn(async move {
            crate::signal::fetch_branding(&ws_out_tx, &pending_web).await;
        });
    }
    // 信令保活：Signal 端按「收到任何入站帧」判断连接是否活跃（默认 120s
    let mut next_signal_ping = tokio::time::Instant::now() + SIGNAL_PING_INTERVAL;
    // 客户端侧读活性：仅发 Ping 不够，断网时 TCP 可能半开很久，收不到任何
    // 入站帧（含 Pong）就按 SIGNAL_DEAD_AFTER 判定连接失效并重连。
    let mut last_signal_rx = tokio::time::Instant::now();
    // 发布到本机（目标 == 本端 Peer ID）的本地入口集合：按发布服务表对账，
    // 绑定/关闭本地端口，数据面不进 P2P 通道。
    let mut self_publisher = crate::self_publish::SelfPublisher::new();
    // 首轮立即对账一次：不等 15 秒周期，也不依赖信令在线查询。
    refresh_wake.notify_one();
    loop {
        loop_mark.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // —— 逐会话驱动 ——
        let mut opened_proxy_peers: Vec<String> = Vec::new();
        let mut opened_udp_desc: Option<String> = None;
        for (peer, session) in sessions.iter_mut() {
            loop_stage.store(STAGE_FEED, std::sync::atomic::Ordering::Relaxed);
            // 把本端的 TURN 中继候选**显式通告**给对端（每个会话一次）。
            if session.turn_client.is_some() && !session.relay_announced {
                session.relay_announced = true;
                if let Some(turn) = session.turn_client.as_ref() {
                    let addr = turn.relayed_addr;
                    let candidate = format!(
                        "candidate:2 1 udp 16777215 {} {} typ relay",
                        addr.ip(),
                        addr.port()
                    );
                    if let Err(error) = send_signal(
                        &mut ws,
                        &SignalMessage::IceCandidate {
                            from: peer_id.clone(),
                            to: peer.clone(),
                            candidate,
                        },
                    )
                    .await
                    {
                        warn!(%error, peer = %peer, "通告 TURN 中继候选失败");
                    } else {
                        debug!(%peer, relay = %addr, "已通告本端 TURN 中继候选");
                    }
                }
            }
            // ── QUIC：在**该会话已打通的 ICE 路径**上起数据面 ──
            // ── ICE 路径：原始 WG 发送 socket 与 QUIC 数据面解耦 ──
            //
            // `quic_socket` 同时被 WireGuard 原始 UDP 传输使用。它以前只能
            // 在 QUIC 端点创建分支里被赋值，于是 TAROMESH_TRANSPORT=sctp、
            // relay-only、或 offerer 的 QuicHello 缺失时 WG 对端拿不到
            // endpoint（gotatun: No endpoint，组网 100% 丢包）。
            let active_path = session.rtc.active_path();
            if let Some(path) = active_path {
                let key = (path.local_kind, path.remote_kind);
                // **ICE 路径可能在建链过程中改选**（例如 host 对失败后
                if session.quic_path != Some(key) {
                    // 路径抖动保护：同一会话最多重建 4 次，避免
                    let had_endpoint = session.quic_socket.is_some();
                    if !had_endpoint || session.quic_rebuilds < 2 {
                        if let Some(task) = session.quic_accept_task.take() {
                            task.abort();
                        }
                        if had_endpoint {
                            session.quic_rebuilds += 1;
                            debug!(
                                peer = %peer,
                                old = ?session.quic_path,
                                new = ?key,
                                rebuilds = session.quic_rebuilds,
                                "ICE 路径已变化，重建 QUIC 端点"
                            );
                        }
                        session.quic_endpoint = None;
                        session.quic_socket = None;
                        session.quic_relay_attempts = 0;
                        session.quic_relay_next_at = None;
                    } else {
                        warn!(
                            peer = %peer,
                            old = ?session.quic_path,
                            new = ?key,
                            "ICE 路径反复变化，不再重建 QUIC 端点（保持当前链路）"
                        );
                    }
                    session.quic_path = Some(key);
                }
                // 原始 WG socket：不依赖 hub / is_offerer / QuicHello。
                if session.quic_socket.is_none() {
                    match client::quic::hub::build_ice_socket(
                        &path,
                        &session.local_sockets,
                        session.turn_client.as_ref(),
                    ) {
                        Ok(socket) => session.quic_socket = Some(socket),
                        Err(error) => debug!(
                            %error,
                            %peer,
                            "原始 ICE 发送 socket 尚未就绪（等待 TURN 分配/候选）"
                        ),
                    }
                }
            }
            // ── QUIC 数据面：只在中继/直连允许的路径上创建 ──
            if let Some(hub) = quic_hub.as_ref() {
                if session.quic.is_none() {
                    if let Some(path) = active_path {
                        let key = (path.local_kind, path.remote_kind);
                        // 中继路径保持 SCTP：只建原始 socket 给 WG 用，不建
                        // QUIC 端点/accept 任务（否则会留下一个入站继续喂帧、
                        // 出站却没挂到会话上的孤儿连接）。
                        if client::quic::hub::quic_allowed_on_path(
                            client::engine::relay_only(),
                            Some(key),
                        ) {
                            let is_offerer = offers_sent.contains(peer);
                            let latest = pending_quic.get(peer);
                            // 指纹必须属于当前会话（对端进程重启会换证书）；
                            // **能力位不按时间过滤**：rebuild 后迟到的 QuicHello
                            // 也要能启用控制流，否则发布应答只能等 SCTP。
                            let fingerprint = latest
                                .filter(|quic| quic.received_at >= session.quic_started_at)
                                .map(|quic| quic.fingerprint.clone());
                            let caps = latest.map(PeerQuic::caps).unwrap_or_default();
                            // 1) 首次创建端点（等到 ICE 提名出路径）。
                            if session.quic_endpoint.is_none()
                                && (!is_offerer || fingerprint.is_some())
                            {
                                if let Some(socket) = session.quic_socket.clone() {
                                    match hub.build_endpoint_on(socket) {
                                        Ok(endpoint) => {
                                            debug!(
                                                peer = %peer,
                                                local = %path.local,
                                                remote = %path.remote,
                                                local_kind = ?path.local_kind,
                                                "QUIC 端点已挂到该会话的 ICE 路径"
                                            );
                                            session.quic_endpoint = Some(endpoint.clone());
                                            if !is_offerer {
                                                // 接受端只起一次；内部的 accept 循环会
                                                session.quic_accept_task = Some(hub.start_accept(
                                                    peer.clone(),
                                                    endpoint,
                                                    caps,
                                                ));
                                                session.quic_relay_attempts = 6;
                                            }
                                        }
                                        Err(error) => {
                                            let fallbacks = client::quic::note_sctp_fallback();
                                            if client::quic::strict_mode() {
                                                tracing::error!(
                                                    %error,
                                                    peer = %peer,
                                                    fallbacks,
                                                    "严格 QUIC 模式：端点创建失败（该会话改走 SCTP）"
                                                );
                                            } else {
                                                warn!(%error, peer = %peer, "QUIC 端点创建失败（该会话走 SCTP）");
                                            }
                                            session.quic_relay_attempts = 6;
                                        }
                                    }
                                }
                            }
                            // 2) 拨号端按节拍重试（对端可能还没建好端点）。
                            if is_offerer && session.quic_relay_attempts < 6 {
                                let due = session
                                    .quic_relay_next_at
                                    .map_or(true, |at| Instant::now() >= at);
                                if due {
                                    if let (Some(endpoint), Some(fingerprint)) =
                                        (session.quic_endpoint.clone(), fingerprint)
                                    {
                                        session.quic_relay_attempts += 1;
                                        session.quic_relay_next_at =
                                            Some(Instant::now() + Duration::from_secs(6));
                                        debug!(
                                            peer = %peer,
                                            local = %path.local,
                                            remote = %path.remote,
                                            attempt = session.quic_relay_attempts,
                                            "QUIC 拨号（走该会话的 ICE 路径）"
                                        );
                                        hub.start_dial(
                                            peer.clone(),
                                            endpoint,
                                            path.remote,
                                            fingerprint,
                                            caps,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // **按 QUIC DATAGRAM 上限调整 TUN MTU。**
            if session.wg_mtu.is_none() {
                if let Some(quic) = session.quic.as_ref() {
                    if let Some(max) = quic.max_datagram_size() {
                        let mtu = max.saturating_sub(44).clamp(1150, 1400) as u16;
                        session.wg_mtu = Some(mtu);
                        wireguard.set_mtu(mtu).await;
                    }
                }
            }
            // ── WireGuard 直连传输：原始 UDP 复用 ICE 路径 ──
            if let (Some((public_key, virtual_ip)), Some(ice)) =
                (session.wg_peer.clone(), session.quic_socket.clone())
            {
                // 不能把这段挂在 session.quic.is_some() 上：QUIC 握手失败
                if let Some(path) = active_path {
                    // 地址不变但 socket 被重建（路径抖动/QUIC 端点刷新/TURN
                    // 重新分配）时也必须重登记，否则 ice_routes 仍指向旧
                    // socket，出站包打到已关闭的发送器上。
                    let socket_changed = !session
                        .wg_socket
                        .as_ref()
                        .is_some_and(|previous| std::sync::Arc::ptr_eq(previous, &ice));
                    if session.wg_endpoint != Some(path.remote) || socket_changed {
                        let first = session.wg_endpoint.is_none();
                        // 远端地址变了：先删旧键，避免路由表随路径抖动增长。
                        if let Some(previous) = session.wg_endpoint {
                            if previous != path.remote {
                                wireguard.remove_ice_route(previous);
                            }
                        }
                        session.wg_endpoint = Some(path.remote);
                        session.wg_socket = Some(ice.clone());
                        // 只在路径真正变化时改路由表：每次重插会留下旧地址的键，
                        // 路径抖动时既泄漏内存又让出站包打到过期地址上。
                        wireguard.set_ice_route(path.remote, ice);
                        if let Err(error) = wireguard
                            .apply_peer(&public_key, &virtual_ip, Some(path.remote), &[])
                            .await
                        {
                            warn!(%error, %peer, "WireGuard 专用端点下发失败");
                        }
                        // **MTU 只在首次下发时设置一次**：`set_mtu` 走 netsh/
                        // PowerShell 子进程，路径抖动时反复调用会拖住整个事件
                        // 循环（实测每 165ms 一次，组网要几分钟才通）。
                        // 原始 UDP 不受 QUIC DATAGRAM 1200/1452 限制。
                        if first {
                            wireguard.set_mtu(1400).await;
                        }
                    }
                }
            }
            // **每轮都喂一次待发队列**，不再只等 100ms 定时器。
            // QUIC 数据面挂上后 SCTP 的 "proxy" DataChannel 可能已关闭/重建，
            // 只看 `proxy_channel_open` 会让无会话归属的控制帧（发布请求/
            // 应答、Hello）永远停在队首——发布就永远 Connected 不了。
            if (session.quic.is_some() || session.proxy_channel_open)
                && !session.pending_proxy_frames.is_empty()
            {
                session.flush_pending_proxy(flush_budget, backlog_hwm);
            }
            let stage = std::time::Instant::now();
            loop_stage.store(STAGE_FLUSH, std::sync::atomic::Ordering::Relaxed);
            session.flush_transmit().await;
            session.stage_guard("flush_transmit", stage);

            let stage = std::time::Instant::now();
            loop_stage.store(STAGE_POLL, std::sync::atomic::Ordering::Relaxed);
            for opened in session.rtc.poll_events().await {
                if opened.is_udp {
                    session.udp_channel_id = Some(opened.id);
                    session.udp_channel_open = true;
                    info!(peer = %peer, channel_id = ?opened.id, label = %opened.label, "UDP 数据通道可用");
                    // [UDP Proxy Bound] 会话建立日志要说明底层通道：把通道
                    opened_udp_desc = Some(format!(
                        "WebRTC DataChannel ID {} (label: {}, unordered/unreliable)",
                        channel_id_label(opened.id),
                        opened.label
                    ));
                    continue;
                }

                // 代理通道按 label 匹配（UDP 通道已在上面按 is_udp 分流）。
                if opened.label == "proxy" {
                    session.proxy_channel_id = Some(opened.id);
                    session.proxy_channel_open = true;
                    info!(peer = %peer, channel_id = ?opened.id, label = %opened.label, "TCP 代理 DataChannel 可用");
                    opened_proxy_peers.push(peer.clone());
                    // QUIC 数据面由主循环在 ICE 提名后自动挂到该会话的
                }
            }
            session.stage_guard("poll_events", stage);
            // 代理通道 ID 要**先**取出来：`pop_event()` 借用了 `session`，
            let proxy_channel_id = session.proxy_channel_id;
            while let Some(event) = session.rtc.pop_event() {
                // str0m 的**致命**事件不能只记日志。
                match &event {
                    str0m::Event::Closed => {
                        let _ = service_event_tx.try_send(ServiceEvent::Audit(
                            shared_control::commercial::AuditEvent {
                                kind: "p2p.closed".to_owned(),
                                peer_id: peer.clone(),
                                detail: "WebRTC Closed".to_owned(),
                                occurred_at: shared_control::models::now_secs(),
                            },
                        ));
                        return Err(anyhow::anyhow!(
                            "peer={peer} WebRTC 连接已关闭（SCTP 关联丢失或对端断开），事件循环退出"
                        ));
                    }
                    str0m::Event::IceConnectionStateChange(state) => {
                        use str0m::IceConnectionState;
                        match state {
                            IceConnectionState::Checking
                            | IceConnectionState::Connected
                            | IceConnectionState::Completed => {
                                session.last_ice_progress = Some(std::time::Instant::now());
                                session.ice_failed = false;
                            }
                            IceConnectionState::Disconnected => {
                                session.ice_failed = true;
                            }
                            IceConnectionState::New => {}
                        }
                    }
                    str0m::Event::ChannelClose(id) if Some(*id) == proxy_channel_id => {
                        let _ = service_event_tx.try_send(ServiceEvent::Audit(
                            shared_control::commercial::AuditEvent {
                                kind: "p2p.closed".to_owned(),
                                peer_id: peer.clone(),
                                detail: format!("proxy channel closed: {id:?}"),
                                occurred_at: shared_control::models::now_secs(),
                            },
                        ));
                        return Err(anyhow::anyhow!(
                            "peer={peer} 代理 DataChannel 已关闭（通道 {id:?}），事件循环退出"
                        ));
                    }
                    _ => {}
                }
                info!(peer = %peer, ?event, "WebRTC 状态变化");
            }
            // **不要**在主循环体里调 `flush_pending_proxy`。
            session.flush_pending_udp();
        }
        // 把「下游慢」暂存下来的数据非阻塞地推给本地 socket。必须放在每轮
        loop_stage.store(STAGE_DRAIN, std::sync::atomic::Ordering::Relaxed);
        let stage = std::time::Instant::now();

        // 补发事件循环侧因出站通道满而积压的控制帧（`LoopOutbox`）。
        control_out.flush();
        local_bridge.flush_control_out();
        target_bridge.flush_control_out();

        target_bridge.drain_overflow().await;
        local_bridge.drain_overflow().await;
        if stage.elapsed().as_millis() as u64 >= client::session::PeerSession::STAGE_WARN_MS {
            warn!(
                ms = stage.elapsed().as_millis(),
                "[LoopStage] drain_overflow 耗时过长"
            );
        }
        if let Some(desc) = opened_udp_desc {
            last_udp_desc = Some(desc.clone());
            for listener in &udp_proxy_listeners {
                listener.set_channel_desc(desc.clone());
            }
            udp_proxy_target.set_channel_desc(desc);
        }
        // 晚于通道打开才创建的入口（发布/访问注册总在建链之后）：补写一次
        if let Some(desc) = &last_udp_desc {
            for listener in &udp_proxy_listeners {
                listener.set_channel_desc_if_unset(desc.clone());
            }
        }
        // 代理通道刚打开的会话：上报本端端点自述（对端回以它的自述，双方
        loop_stage.store(STAGE_HELLO, std::sync::atomic::Ordering::Relaxed);
        for peer in &opened_proxy_peers {
            let generation = sessions
                .get(peer)
                .map(|session| session.generation)
                .unwrap_or(0);
            send_own_hello(&own_hello, &control_out).await;
            send_pending_publishes(
                &service_manager,
                &control_out,
                &bound_account,
                Some(peer),
                policy_manager.policy().max_publish_ports,
            )
            .await;
            send_pending_connect_requests(
                peer,
                generation,
                &service_manager,
                &control_out,
                &access_candidates,
                &access_routes,
                &access_listeners,
                "已向服务方发送访问连接请求",
            )
            .await;
        }

        loop_iters += 1;
        if last_heartbeat.elapsed() >= std::time::Duration::from_secs(5) {
            last_heartbeat = tokio::time::Instant::now();
            // ICE 已被 str0m 明确判定为 Disconnected（对端重启/网络中断）：
            if sessions.iter().any(|(_, session)| session.ice_failed) {
                next_refresh = next_refresh.min(tokio::time::Instant::now());
            }
            // 从未连通的目标（对端长期离线）不该占用快速轮次预算，否则一个
            for (peer, session) in sessions.iter() {
                if session.session_connected() {
                    ever_connected.insert(peer.clone());
                }
            }
            // 组网列表的实时列（P2P/TURN、对端地址）：每 5 秒从会话的
            let traffic = wireguard.peer_traffic().await;
            let sampled_at = tokio::time::Instant::now();
            for (peer, session) in sessions.iter() {
                // RDP status uses the same active path even when this peer is
                let path = session.rtc.active_path();
                let rdp_transport = match path {
                    Some(path) if path.mode().contains("TURN") => "turn",
                    Some(_) => "p2p",
                    None => "",
                };
                let rdp_ip = path
                    .map(|path| path.remote.ip().to_string())
                    .unwrap_or_default();
                client::rdp::links::set(peer, rdp_transport, &rdp_ip);
                if session.wg_peer.is_none() {
                    continue;
                }
                let path = session.rtc.active_path();
                let transport = match path {
                    Some(path) if path.mode().contains("TURN") => "turn",
                    Some(_) => "p2p",
                    None => "",
                };
                let public_ip = session.rtc.display_remote_ip(&session.remote_public_ip);
                client::mesh_state::set_live(peer, path.is_some(), transport, &public_ip);
                // 逐对端速率来自 WireGuard 设备计数（主动/被动两侧都有）。
                if let Some((_, rx, tx)) = traffic
                    .iter()
                    .find(|(key, _, _)| session.wg_peer.as_ref().map(|(key, _)| key) == Some(key))
                {
                    if let Some((last_tx, last_rx, last_at)) = wg_traffic_last.get(peer) {
                        let secs = sampled_at.duration_since(*last_at).as_secs_f64().max(0.1);
                        let up = ((tx.saturating_sub(*last_tx)) as f64 / secs).round() as u64;
                        let down = ((rx.saturating_sub(*last_rx)) as f64 / secs).round() as u64;
                        client::mesh_state::set_rates(peer, up, down);
                    }
                    wg_traffic_last.insert(peer.clone(), (*tx, *rx, sampled_at));
                }
            }
            let mut chans: Vec<(String, usize)> = Vec::new();
            for (_, s) in sessions.iter_mut() {
                chans.extend(s.rtc.channel_buffered_amounts());
            }
            let channel_buffered = format!("{:?}", chans);
            // 没有活跃 TCP 会话时，QUIC 流表不应残留任何数据流。异常退出/
            if tcp_session_owner.is_empty() {
                let stale: usize = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic.as_ref())
                    .map(|q| q.stream_count())
                    .sum();
                if stale > 0 {
                    for (_, session) in sessions.iter_mut() {
                        if let Some(quic) = session.quic.as_ref() {
                            quic.close_all_streams();
                        }
                    }
                    debug!(stale, "已回收无归属的 QUIC 数据流");
                }
            }
            // 被动端 RDP 快照的兜底回收：活动/视频通道都已关闭，但访问
            if let Some(passive) = client::rdp::active::get() {
                let rdp_service_id = service_manager
                    .passive_services()
                    .await
                    .into_iter()
                    .find(|service| client::rdp::is_rdp_service(&service.name))
                    .map(|service| service.id);
                let has_channels = rdp_service_id.as_ref().is_some_and(|service_id| {
                    tcp_session_service
                        .values()
                        .any(|session_service| session_service == service_id)
                });
                if has_channels {
                    rdp_passive_seen_at = Some(passive.connected_at);
                } else {
                    let session_ended = rdp_passive_seen_at == Some(passive.connected_at);
                    let handshake_expired = passive.connected_at
                        + PASSIVE_RDP_HANDSHAKE_TIMEOUT_SECS
                        <= shared_control::models::now_secs();
                    if session_ended || handshake_expired {
                        client::rdp::active::clear();
                        rdp_passive_seen_at = None;
                        if !passive.service_id.is_empty() {
                            service_manager
                                .release_visitor(&passive.service_id, &passive.peer_id)
                                .await;
                        }
                        debug!(
                            session_ended,
                            handshake_expired, "被动端远程桌面会话结束，回收连接快照并释放访客锁"
                        );
                    }
                }
            } else {
                // 快照已被别处清除（GUI/IPC 断开）：观测标记随之失效，
                rdp_passive_seen_at = None;
            }
            info!(
                iters = loop_iters,
                sessions = sessions.len(),
                proxy_pending_bytes = sessions
                    .iter()
                    .map(|(_, s)| s.pending_proxy_bytes)
                    .sum::<usize>(),
                // **实际队列长度**，与上面的字节计数器对照。
                proxy_pending_frames = sessions
                    .iter()
                    .map(|(_, s)| s.pending_proxy_frames.len())
                    .sum::<usize>(),
                // 累计交给 SCTP 的字节。把它和 peer_b 的 `total_down` 并排看，
                sctp_written = sessions
                    .iter()
                    .map(|(_, s)| s.rtc.sctp_written_total())
                    .max()
                    .unwrap_or(0),
                sctp_inflight = sessions
                    .iter()
                    .map(|(_, s)| s.rtc.sctp_inflight())
                    .max()
                    .unwrap_or(0),
                // str0m 的 `Channel::write` 是全有或全无的，写不进去时只给
                channel_buffered = ?channel_buffered,
                // 闸门闩锁状态。`backlog_stalled` **只在** `flush_pending_proxy`
                stalled_latches = sessions
                    .iter()
                    .filter(|(_, s)| s.backlog_stalled)
                    .count(),
                incoming_allowed = sessions.proxy_frame_incoming_allowed(),
                // 队首阻塞逃生阀的状态。
                head_ticks = sessions
                    .iter()
                    .map(|(_, s)| s.head_stall_ticks)
                    .max()
                    .unwrap_or(0),
                head_drops = sessions
                    .iter()
                    .map(|(_, s)| s.head_stall_drops)
                    .sum::<u64>(),
                // 接收侧暂存通路计数（单调递增）。这是「大小一致、内容错乱」
                local_stash = local_bridge.stashed_frames(),
                target_stash = target_bridge.stashed_frames(),
                // 传输面与 UDP 发送健康度。
                quic_peers = sessions.iter().filter(|(_, s)| s.quic.is_some()).count(),
                quic_control_peers = sessions
                    .iter()
                    .filter(|(_, s)| s.quic.as_ref().is_some_and(|q| q.control_ready()))
                    .count(),
                // 如果 `quic_streams` 或 `tcp_session_owners` 在空闲时持续上涨，
                quic_streams = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic.as_ref())
                    .map(|q| q.stream_count())
                    .sum::<usize>(),
                tcp_session_owners = tcp_session_owner.len(),
                dropped_unknown_sessions = dropped_unknown.len(),
                local_overflow_bytes = local_bridge.overflow_bytes(),
                target_overflow_bytes = target_bridge.overflow_bytes(),
                udp_datagram_sent = sessions
                    .iter()
                    .map(|(_, s)| s.udp_datagram_sent)
                    .sum::<u64>(),
                udp_datagram_dropped = sessions
                    .iter()
                    .map(|(_, s)| s.udp_datagram_dropped)
                    .sum::<u64>(),
                udp_datagram_oversize = sessions
                    .iter()
                    .map(|(_, s)| s.udp_datagram_oversize)
                    .sum::<u64>(),
                quic_tx_pkts = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic_socket.as_ref())
                    .map(|sock| sock.counters().0)
                    .sum::<u64>(),
                quic_tx_blocked = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic_socket.as_ref())
                    .map(|sock| sock.counters().2)
                    .sum::<u64>(),
                quic_rx_pkts = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic_socket.as_ref())
                    .map(|sock| sock.counters().3)
                    .sum::<u64>(),
                tx_backlog = sessions
                    .iter()
                    .map(|(_, s)| s.tx_backlog_bytes())
                    .sum::<usize>(),
                tx_would_block = sessions
                    .iter()
                    .map(|(_, s)| s.transmit_would_block())
                    .sum::<u64>(),
                tx_dropped = sessions
                    .iter()
                    .map(|(_, s)| s.tx_backlog_dropped())
                    .sum::<u64>(),
                // 接收侧「新帧因暂存非空而排队」的次数（单调递增）。
                recv_deferred = sessions
                    .iter()
                    .map(|(_, s)| s.rtc.deferred_behind_pending())
                    .sum::<u64>(),
                // 事件循环侧控制帧的出站积压（正常恒为 0）。非零说明 outbound
                outbox_pending = control_out.pending_len()
                    + local_bridge.control_out_pending()
                    + target_bridge.control_out_pending(),
                // 代理帧入队计数：与 `loop_iters` 对比就能立刻分辨瓶颈位置。
                proxy_frames_in = proxy_frames_in,
                // QUIC 入站队列（P1 有界化）与 SCTP 回退次数：
                quic_rx_inbox_dropped = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic_socket.as_ref())
                    .map(|sock| sock.rx_inbox_dropped())
                    .sum::<u64>(),
                quic_rx_inbox_depth = sessions
                    .iter()
                    .filter_map(|(_, s)| s.quic_socket.as_ref())
                    .map(|sock| sock.rx_inbox_depth())
                    .max()
                    .unwrap_or(0),
                quic_sctp_fallbacks = client::quic::sctp_fallback_count(),
                "[LoopHeartbeat] 事件循环存活"
            );
            proxy_frames_in = 0;
        }
        // 刷新排空账：每个 Peer 还有多少代理字节没交到 SCTP。
        {
            let mut by_peer: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for (peer, session) in sessions.iter_mut() {
                by_peer.insert(peer.clone(), session.outstanding_proxy_bytes());
            }
            local_bridge.publish_drain(by_peer.clone());
            target_bridge.publish_drain(by_peer);
        }
        let deadline = sessions.next_deadline();

        loop_stage.store(STAGE_SELECT, std::sync::atomic::Ordering::Relaxed);
        tokio::select! {
            // 信令保活：定期发 Ping。服务端对任何入站帧重置空闲计时，
            _ = tokio::time::sleep_until(next_signal_ping) => {
                match ws.send(Message::Ping(Vec::new())).await {
                    Ok(()) => {
                        next_signal_ping =
                            tokio::time::Instant::now() + SIGNAL_PING_INTERVAL;
                    }
                    Err(error) => {
                        // 连接已断（例如 Signal 重启）：不要在这里把整个
                        warn!(%error, "信令保活 Ping 发送失败，等待信令层重连");
                        next_signal_ping =
                            tokio::time::Instant::now() + SIGNAL_PING_INTERVAL;
                    }
                }
            }
            // IPC 退出指令：GUI 点"退出守护进程"时通知这里，事件循环收尾。
            _ = ipc_shutdown.notified() => {
                info!("收到 GUI 的退出指令，守护进程退出");
                // 显式停止 WireGuard：SystemTunnel 的防火墙守卫随设备一起
                wireguard.stop().await;
                return Ok(());
            }
            // IPC 重启指令：GUI 改完配置（换用户等）后重启服务。
            _ = ipc_restart.notified() => {
                info!("收到 GUI 的重启指令，守护进程退出并由服务管理器重新拉起");
                // 全部平台统一置位：Windows 服务靠"非零退出 + sc start 帮手"，
                wireguard.stop().await;
                crate::daemon::mark_restart_requested();
                return Err(anyhow::anyhow!("按请求重启"));
            }
            // A：入站 UDP（已按 socket 归属打标）→ 交给正确会话推进 str0m，
            inbound = udp_in_rx.recv() => {
                let mut fed: Vec<String> = Vec::new();
                let mut processed = 0usize;
                let mut pending = inbound;
                loop {
                    let Some(packet) = pending else {
                        // 通道关闭 = 所有发送端已被丢弃，于是本分支永远 ready、每次都被
                        return Err(anyhow::anyhow!(
                            "UDP 入站汇聚通道已关闭：所有发送端已被丢弃，事件循环退出"
                        ));
                    };
                    let peer = packet.peer_id.clone();
                    if drive_tagged_udp(&mut sessions, Some(&wireguard), packet)
                        && !fed.contains(&peer)
                    {
                        fed.push(peer);
                    }
                    processed += 1;
                    // 每 8 条就排空一次 str0m 输出：dimpl 接收队列只有 30 条，
                    // 批量喂包后不 poll_output 会丢记录并让 SCTP cwnd 塌缩。
                    if processed % INBOUND_FLUSH_EVERY == 0 {
                        flush_fed_sessions(&mut sessions, &mut fed).await;
                    }
                    if processed >= UDP_INBOUND_BATCH {
                        break;
                    }
                    match udp_in_rx.try_recv() {
                        Ok(next) => pending = Some(next),
                        Err(_) => break,
                    }
                }
                flush_fed_sessions(&mut sessions, &mut fed).await;
            }
            // A2：经 TURN Relay 转发回来的报文（已按 TURN 控制连接归属打标），
            turn_inbound = turn_in_rx.recv() => {
                // 与 UDP 入站一致：一次最多排空 64 个，避免每包一次 select
                // 轮转把中继吞吐卡在“每轮 1 包”。中继大流量（RDP/发布）
                // 的接收侧主要瓶颈就在这里。
                let Some((peer, packet)) = turn_inbound else {
                    // 通道关闭 = 所有发送端已被丢弃，于是本分支永远 ready、每次都被
                    return Err(anyhow::anyhow!(
                        "TURN 控制入站汇聚通道已关闭：所有发送端已被丢弃，事件循环退出"
                    ));
                };
                let mut fed: Vec<String> = Vec::new();
                let mut processed = 0usize;
                let mut pending = Some((peer, packet));
                loop {
                    let Some((peer, packet)) = pending else { break };
                    if route_turn_inbound(&mut sessions, wireguard.as_ref(), peer.clone(), packet)
                        && !fed.contains(&peer)
                    {
                        fed.push(peer);
                    }
                    processed += 1;
                    if processed % INBOUND_FLUSH_EVERY == 0 {
                        flush_fed_sessions(&mut sessions, &mut fed).await;
                    }
                    if processed >= TURN_INBOUND_BATCH {
                        break;
                    }
                    match turn_in_rx.try_recv() {
                        Ok(next) => pending = Some(next),
                        Err(_) => break,
                    }
                }
                flush_fed_sessions(&mut sessions, &mut fed).await;
            }
            // B：信令消息可能更改会话状态，也可能需要立即回送 SDP Answer。
            frame = async {
                let next = async {
                    match prelude.pop_front() {
                        Some(text) => Some(Ok(Message::Text(text))),
                        None => ws.next().await,
                    }
                };
                let deadline = last_signal_rx + SIGNAL_DEAD_AFTER;
                tokio::select! {
                    frame = next => frame,
                    _ = tokio::time::sleep_until(deadline) => {
                        // 半开连接：合成 Close 复用下面的统一重连/会话重建路径。
                        warn!(
                            timeout_s = SIGNAL_DEAD_AFTER.as_secs(),
                            "信令连接长时间未收到任何帧（无 Pong），判定断网并重连"
                        );
                        Some(Ok(Message::Close(None)))
                    }
                }
            } => {
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        last_signal_rx = tokio::time::Instant::now();
                        ws_transient_failures = 0;
                        match serde_json::from_str::<SignalMessage>(&text) {
                            Ok(message) => {
                                let requester = match &message {
                                    SignalMessage::Register { peer_id, .. } => Some(peer_id.as_str()),
                                    SignalMessage::SdpOffer { from, .. }
                                    | SignalMessage::SdpAnswer { from, .. }
                                    | SignalMessage::IceCandidate { from, .. }
                                    | SignalMessage::QuicHello { from, .. } => Some(from.as_str()),
                                    SignalMessage::Error { .. } => None,
                                    // 回执是服务端→客户端的，不带对端身份。
                                    SignalMessage::RegisterSuccess { .. } => None,
                                    // 中转应答（服务端→客户端）与中转请求
                                    SignalMessage::WebResponse { .. }
                                    | SignalMessage::WebRequest { .. } => None,
                                    // 管理命令及其结果都是服务端→客户端的。
                                    SignalMessage::PeerCommand { .. }
                                    | SignalMessage::PeerCommandResult { .. } => None,
                                };
                                let denied = match requester {
                                    Some(peer_id) => database
                                        .peer_access_denied(peer_id)
                                        .await
                                        .ok()
                                        .flatten(),
                                    None => None,
                                };
                                if let Some(reason) = denied {
                                    if let Some(peer_id) = requester {
                                        warn!(
                                            %peer_id,
                                            reason = reason.message(),
                                            "访问策略拒绝的对端连接/信令请求已丢弃"
                                        );
                                    }
                                } else {
                                    match message {
                                        SignalMessage::SdpOffer {
                                            from,
                                            offer,
                                            public_ip: remote_public_ip,
                                            ..
                                        } => {
                                            // TURN 控制连接已断开：分配随连接一起被
                                            if sessions
                                                .get(&from)
                                                .is_some_and(|s| s.turn_relay_lost())
                                            {
                                                warn!(
                                                    %from,
                                                    "TURN 控制连接已断开，移除会话以便重新分配中继"
                                                );
                                                // 必须先把依赖该通道的服务置回
                                                // Disconnected：否则 access 行停在
                                                // CONNECTED，不会进入候选集，重建
                                                // 后的 ConnectRequest 永远不会发。
                                                service_manager
                                                    .mark_services_channel_down_for(&from)
                                                    .await;
                                                service_manager.handle_visitor_gone(&from).await;
                                                sessions.remove(&from);
                                                offers_sent.remove(&from);
                                            }
                                            let collision = sessions
                                                .get(&from)
                                                .map(|session| {
                                                    offer_collision_action(
                                                        &peer_id,
                                                        &from,
                                                        session.offer_pending,
                                                    )
                                                })
                                                .unwrap_or(OfferCollisionAction::None);
                                            if collision == OfferCollisionAction::KeepLocal {
                                                info!(
                                                    %from,
                                                    "双方同时发起 Offer，保留本端发起方，忽略对端 Offer"
                                                );
                                            } else {
                                                if collision == OfferCollisionAction::YieldToRemote {
                                                    info!(
                                                        %from,
                                                        "双方同时发起 Offer，让出发起方并按对端 Offer 重建"
                                                    );
                                                    service_manager
                                                        .mark_services_channel_down_for(&from)
                                                        .await;
                                                    service_manager.handle_visitor_gone(&from).await;
                                                    sessions.remove(&from);
                                                    offers_sent.remove(&from);
                                                }
                                                // 接受对端 Offer 的一方必须作为应答方重建引擎。
                                                // 保留旧 is_initiator 会让双方都按发起方创建
                                                // DataChannel，并把不同 SDP 代次的 Answer 混用。
                                                if sessions.get(&from).is_some_and(|session| {
                                                    session.session_started()
                                                        || !session.session_connected()
                                                }) {
                                                    info!(%from, "收到会话对端的新 Offer，先销毁重建该 Peer 的 WebRTC 会话");
                                                    service_manager
                                                        .mark_services_channel_down_for(&from)
                                                        .await;
                                                    // 对端重新 Offer：按对端 host 候选收敛本端网卡。
                                                    let rebuild_local = {
                                                        let remote_hosts =
                                                            client::transport::remote_host_ips_from_sdp(&offer);
                                                        let refined = client::transport::refine_local_ips_for_remote(
                                                            &host.env.local_ips,
                                                            &remote_hosts,
                                                        );
                                                        (refined != host.env.local_ips).then_some(refined)
                                                    };
                                                    let session = sessions
                                                        .get_mut(&from)
                                                        .expect("会话存在");
                                                    session.rebuild(
                                                        &host.env,
                                                        false,
                                                        rebuild_local.as_deref(),
                                                    )?;
                                                    session.offer_pending = false;
                                                    offers_sent.remove(&from);
                                                }
                                                // 首次收到该 Peer 的 Offer：始终作为应答方建会话。
                                                if !sessions.contains(&from) {
                                                    // 应答方：按对端 Offer 的 host 候选把本端组网
                                                    // 网卡收敛到能直达对端的那块（避免 WLAN NAT
                                                    // 回环/无关虚拟网卡）。
                                                    let local_ips_override = {
                                                        let remote_hosts =
                                                            client::transport::remote_host_ips_from_sdp(&offer);
                                                        let refined = client::transport::refine_local_ips_for_remote(
                                                            &host.env.local_ips,
                                                            &remote_hosts,
                                                        );
                                                        (refined != host.env.local_ips).then_some(refined)
                                                    };
                                                    host
                                                        .ensure(
                                                            &mut sessions,
                                                            &mut udp_registry,
                                                            &mut udp_in_rx,
                                                            &from,
                                                            false,
                                                            local_ips_override,
                                                        )
                                                        .await?;
                                                    if let Some(session) = sessions.get_mut(&from) {
                                                        session.offer_pending = false;
                                                    }
                                                }
                                                // 应答端：把 TURN 分配对齐到 Offer 里
                                                // 发起端的 Relay 服务器，否则两端跨服
                                                // 务器时 CreatePermission 必然 443。
                                                let align_ip = sessions.get(&from).and_then(|session| {
                                                    crate::turn::relay_alignment_target(
                                                        &offer,
                                                        session.is_initiator,
                                                        session.turn_aligned,
                                                    )
                                                });
                                                if let Some(relay_ip) = align_ip {
                                                    host.align_relay_to(&mut sessions, &from, relay_ip)
                                                        .await?;
                                                }
                                                if let Some(session) = sessions.get_mut(&from) {
                                                    if !remote_public_ip.is_empty() {
                                                        session.remote_public_ip = remote_public_ip;
                                                    }
                                                }
                                                match sessions.get_mut(&from) {
                                                    Some(session) => {
                                                        accept_remote_offer(
                                                            &mut session.rtc,
                                                            &mut ws,
                                                            &peer_id,
                                                            &from,
                                                            &offer,
                                                            quic_hub.as_ref(),
                                                        )
                                                        .await?
                                                    }
                                                    None => {
                                                        warn!(%from, "会话创建失败，无法接纳 SDP Offer")
                                                    }
                                                }
                                            }
                                        }
                                        SignalMessage::SdpAnswer {
                                            from,
                                            answer,
                                            public_ip: remote_public_ip,
                                            ..
                                        } => {
                                            match sessions.get_mut(&from) {
                                                Some(session) => {
                                                    if !session.offer_pending {
                                                        debug!(
                                                            %from,
                                                            "忽略迟到或交叉的 SDP Answer（当前没有待答 Offer）"
                                                        );
                                                    } else if let Err(error) =
                                                        session.rtc.accept_answer(&answer)
                                                    {
                                                        warn!(%error, peer = %from, "无法处理远端 SDP Answer");
                                                    } else {
                                                        session.offer_pending = false;
                                                        if !remote_public_ip.is_empty() {
                                                            session.remote_public_ip = remote_public_ip;
                                                        }
                                                        // 发起方：发出 Offer 时不知道对端网段；拿到 Answer
                                                        // 后若存在能直达对端 host 候选的更优本端网卡，就
                                                        // 标记一次重协商（由主循环重建并按新网卡重新 Offer）。
                                                        // 每个 Peer 只做一次，且失败后走"自动"回退，避免抖动。
                                                        if session.is_initiator && !session.renegotiated {
                                                            let remote_hosts =
                                                                client::transport::remote_host_ips_from_sdp(
                                                                    &answer,
                                                                );
                                                            let refined = client::transport::refine_local_ips_for_remote(
                                                                &host.env.local_ips,
                                                                &remote_hosts,
                                                            );
                                                            if refined != host.env.local_ips {
                                                                info!(
                                                                    peer = %from,
                                                                    local_ip_count = refined.len(),
                                                                    "发起方按对端 host 候选触发一次网卡重协商"
                                                                );
                                                                session.renegotiate_to = Some(refined);
                                                            }
                                                        }
                                                    }
                                                }
                                                None => warn!(%from, "收到无会话 Peer 的 SDP Answer，已忽略"),
                                            }
                                        }
                                        SignalMessage::IceCandidate { from, candidate, .. } => {
                                            let our_relay_ip = sessions
                                                .get(&from)
                                                .and_then(|session| session.turn_relayed)
                                                .map(|addr| addr.ip());
                                            if !crate::turn::relay_candidate_matches(
                                                &candidate,
                                                our_relay_ip,
                                            ) {
                                                debug!(
                                                    peer = %from,
                                                    %candidate,
                                                    "忽略跨 TURN 服务器的 relay 候选（权限必然 443）"
                                                );
                                            } else {
                                                match sessions.get_mut(&from) {
                                                    Some(session) => {
                                                        if let Err(error) = session
                                                            .rtc
                                                            .add_remote_candidate(&candidate)
                                                        {
                                                            warn!(%error, peer = %from, "无法处理远端 ICE Candidate");
                                                        }
                                                    }
                                                    None => warn!(%from, "收到无会话 Peer 的 ICE Candidate，已忽略"),
                                                }
                                            }
                                        }
                                        SignalMessage::QuicHello { from, fingerprint, control, datagram, .. } => {
                                            // 只记下对端指纹。QUIC 数据面随后会挂在该
                                            pending_quic.insert(
                                                from.clone(),
                                                PeerQuic {
                                                    fingerprint,
                                                    received_at: Instant::now(),
                                                    control,
                                                    datagram,
                                                },
                                            );
                                            // 会话可能已经挂好 QUIC：迟到的 hello
                                            // 必须能启用控制流/DATAGRAM，不能只
                                            // 存在 pending 表里等下一次重建。
                                            if let Some(session) = sessions.get(&from) {
                                                if let Some(quic) = session.quic.as_ref() {
                                                    quic.update_caps(
                                                        client::quic::hub::QuicCaps {
                                                            control,
                                                            datagram,
                                                        },
                                                    );
                                                }
                                            }
                                            debug!(
                                                peer = %from,
                                                control,
                                                datagram,
                                                "已记录对端 QUIC 能力与指纹（等 ICE 提名后在该路径上建链）"
                                            );
                                        }
                                        SignalMessage::Register { peer_id, .. } => {
                                            debug!(%peer_id, "节点上线");
                                        }
                                        SignalMessage::RegisterSuccess {
                                            stuns,
                                            conflict,
                                            error,
                                            retriable,
                                            support,
                                            public_ip,
                                            ..
                                        } => {
                                            // 重连后的回执同样带回外网 IP：覆盖旧值
                                            crate::signal::record_public_ip(&public_ip);
                                            crate::signal::record_support(support);
                                            // 重连后的注册可能被服务端拒绝（凭据失效、
                                            if let Some(reason) = error {
                                                let message = crate::friendly_error::registration_rejected(
                                                    &reason,
                                                    retriable,
                                                );
                                                let _ = service_event_tx
                                                    .try_send(ServiceEvent::RegistrationRejected {
                                                        message: message.clone(),
                                                    });
                                                if retriable {
                                                    warn!(
                                                        %reason,
                                                        delay_secs = REGISTRATION_RETRY_DELAY.as_secs(),
                                                        "信令注册暂时失败，保持会话并退避重试"
                                                    );
                                                    // 重新注册必须脱离读循环的 await：
                                                    let ws_out_tx = ws_out_tx.clone();
                                                    let retry_peer = peer_id.clone();
                                                    let retry_token = verify_token.clone();
                                                    let retry_server = server_info.clone();
                                                    tokio::spawn(async move {
                                                        tokio::time::sleep(REGISTRATION_RETRY_DELAY)
                                                            .await;
                                                        let _ = ws_out_tx.send(
                                                            SignalMessage::Register {
                                                                peer_id: retry_peer,
                                                                token: retry_token,
                                                                server: retry_server,
                                                                device: crate::device_info::current(),
                                                            },
                                                        );
                                                    });
                                                } else {
                                                    // 无效凭据后以未绑定普通节点身份
                                                    crate::startup_error::record(
                                                        "registration",
                                                        &message,
                                                    );
                                                    let retry_after = if verify_token.is_some() {
                                                        warn!(
                                                            %reason,
                                                            "信令注册被永久拒绝：丢弃凭据并降级为未绑定普通节点重试"
                                                        );
                                                        verify_token = None;
                                                        server_info = None;
                                                        // 被永久拒绝说明凭据已失效（例如
                                                        if let Some(path) = config_path.as_ref() {
                                                            if let Err(error) =
                                                                appconfig::update_file_value(
                                                                    path,
                                                                    "Service",
                                                                    "user_token",
                                                                    "",
                                                                )
                                                            {
                                                                warn!(
                                                                    %error,
                                                                    "清除 config.ini 的 user_token 失败"
                                                                );
                                                            }
                                                        }
                                                        REGISTRATION_RETRY_DELAY
                                                    } else {
                                                        warn!(
                                                            %reason,
                                                            "信令注册被永久拒绝且没有可丢弃的凭据：保持会话并慢速重试"
                                                        );
                                                        REGISTRATION_RETRY_DELAY
                                                            .max(crate::signal::RECONNECT_MAX_DELAY)
                                                    };
                                                    // 重新注册必须脱离读循环的
                                                    let ws_out_tx = ws_out_tx.clone();
                                                    let retry_peer = peer_id.clone();
                                                    tokio::spawn(async move {
                                                        tokio::time::sleep(retry_after).await;
                                                        let _ = ws_out_tx.send(
                                                            SignalMessage::Register {
                                                                peer_id: retry_peer,
                                                                token: None,
                                                                server: None,
                                                                device: crate::device_info::current(),
                                                            },
                                                        );
                                                    });
                                                }
                                            }
                                            if conflict {
                                                // **Peer ID 冲突**：坚持使用同一 ID 重试，
                                                warn!(
                                                    peer = %peer_id,
                                                    conflict,
                                                    "Peer ID 仍被其它连接占用，保持 ID 退避重试（不换号）"
                                                );
                                                let _ = service_event_tx.try_send(
                                                    ServiceEvent::PeerIdConflict {
                                                        peer_id: peer_id.to_owned(),
                                                        message: format!(
                                                            "Peer ID {peer_id} 已被另一条连接占用；保持该 ID 并重试，不会自动换号"
                                                        ),
                                                    },
                                                );
                                                // 重新注册必须脱离读循环的 await：通过
                                                let ws_out_tx = ws_out_tx.clone();
                                                let retry_peer = peer_id.clone();
                                                let retry_token = verify_token.clone();
                                                let retry_server = server_info.clone();
                                                tokio::spawn(async move {
                                                    tokio::time::sleep(REGISTRATION_RETRY_DELAY)
                                                        .await;
                                                    let _ = ws_out_tx.send(
                                                        SignalMessage::Register {
                                                            peer_id: retry_peer,
                                                            token: retry_token,
                                                            server: retry_server,
                                                            device: crate::device_info::current(),
                                                        },
                                                    );
                                                });
                                            }
                                            // 信令服务器在注册回执里也下发一份 STUN 列表：
                                            let fresh: Vec<StunServer> = stuns
                                                .into_iter()
                                                .filter(|server| !host.env.stuns.contains(server))
                                                .collect();
                                            if fresh.is_empty() {
                                                debug!(
                                                    total = host.env.stuns.len(),
                                                    "信令下发的 STUN 列表无新增"
                                                );
                                            } else {
                                                let added = fresh.len();
                                                host.env.stuns.extend(fresh.iter().cloned());
                                                let mut sent = 0;
                                                for (peer, session) in sessions.iter_mut() {
                                                    session.rtc.set_stun_servers(host.env.stuns.clone());
                                                    sent += session.send_stun_probes(&fresh).await;
                                                    debug!(peer = %peer, "已按信令下发的 STUN 补发 Srflx 探测");
                                                }
                                                info!(
                                                    sent,
                                                    added,
                                                    total = host.env.stuns.len(),
                                                    "已按信令下发的 STUN 补发 Srflx 探测"
                                                );
                                            }
                                            // 身份验证链（配置了 --user_token /
                                            if let Some(token) = verify_token.clone() {
                                                let ws_out_tx = ws_out_tx.clone();
                                                let pending_web = pending_web.clone();
                                                let policy_manager = policy_manager.clone();
                                                let bound_account = bound_account.clone();
                                                tokio::spawn(async move {
                                                    verify_identity(
                                                        token,
                                                        ws_out_tx,
                                                        pending_web,
                                                        policy_manager,
                                                        bound_account,
                                                    )
                                                    .await;
                                                });
                                            }
                                            // 品牌信息（About 页面 / 动态图标）：
                                            {
                                                let ws_out_tx = ws_out_tx.clone();
                                                let pending_web = pending_web.clone();
                                                tokio::spawn(async move {
                                                    crate::signal::fetch_branding(
                                                        &ws_out_tx,
                                                        &pending_web,
                                                    )
                                                    .await;
                                                });
                                            }
                                            // 被动服务注册（ToDesk 模式）：密码为空
                                            {
                                                let service_manager = service_manager.clone();
                                                let ws_out_tx = ws_out_tx.clone();
                                                let pending_web = pending_web.clone();
                                                tokio::spawn(async move {
                                                    register_passive_services(
                                                        &service_manager,
                                                        &ws_out_tx,
                                                        &pending_web,
                                                    )
                                                    .await;
                                                });
                                            }
                                        }
                                        SignalMessage::Error { message } => warn!(%message, "信令服务器错误"),
                                        SignalMessage::WebResponse { request_id, status, body } => {
                                            // 中转应答按 request_id 回填到 pending 表，
                                            let pending_tx = pending_web
                                                .lock()
                                                .expect("pending 表锁")
                                                .remove(&request_id);
                                            if let Some(tx) = pending_tx {
                                                // 接收方可能已超时放弃：忽略发送失败。
                                                let _ = tx.send((status, body));
                                            } else {
                                                debug!(%request_id, "收到无主的中转应答（请求已超时）");
                                            }
                                        }
                                        SignalMessage::WebRequest { .. } => {
                                            // 中转只由客户端发起；方向反了说明对端异常。
                                            warn!("收到服务端发来的 WebRequest，已忽略");
                                        }
                                        SignalMessage::PeerCommand { request_id, command, args } => {
                                            // 服务端发起的重启（VIP 修改设置后）：
                                            if command == "restart" {
                                                info!("收到服务端重启请求，正在重启以加载新设置");
                                                let _ = ws_out_tx.send(
                                                    SignalMessage::PeerCommandResult {
                                                        request_id,
                                                        success: true,
                                                        result: "收到重启请求，正在重启".to_owned(),
                                                    },
                                                );
                                                // 用 notify_one（而不是 notify_waiters）：
                                                ipc_restart.notify_one();
                                                continue;
                                            }
                                            if command == "reset_token" {
                                                // 设备被服务商从账号中移除：持久化清除
                                                info!("收到服务端重置令牌请求：清除本地 user_token 并重启");
                                                if let Some(path) = config_path.as_ref() {
                                                    if let Err(error) = appconfig::update_file_value(
                                                        path,
                                                        "Service",
                                                        "user_token",
                                                        "",
                                                    ) {
                                                        warn!(%error, "清除 config.ini 的 user_token 失败");
                                                    }
                                                }
                                                verify_token = None;
                                                server_info = None;
                                                let _ = service_event_tx.try_send(
                                                    ServiceEvent::RegistrationRejected {
                                                        message: "你的节点已被服务商移除，登录信息已清除。"
                                                            .to_owned(),
                                                    },
                                                );
                                                let _ = ws_out_tx.send(
                                                    SignalMessage::PeerCommandResult {
                                                        request_id,
                                                        success: true,
                                                        result: "已清除登录信息，正在重启".to_owned(),
                                                    },
                                                );
                                                ipc_restart.notify_one();
                                                continue;
                                            }
                                            // 管理命令：spawn 执行不阻塞主循环，
                                            let database = database.clone();
                                            let ws_out_tx = ws_out_tx.clone();
                                            // 带宽监管器是 Arc，克隆一份进任务：命令在
                                            let bandwidth = Arc::clone(&bandwidth);
                                            tokio::spawn(async move {
                                                info!(%command, "收到管理命令，开始在本地执行");
                                                let (success, result) = crate::commands::execute(
                                                    crate::commands::CommandDeps {
                                                        database: &database,
                                                        bandwidth: Some(&bandwidth),
                                                    },
                                                    &command,
                                                    &args,
                                                )
                                                .await;
                                                let _ = ws_out_tx.send(SignalMessage::PeerCommandResult {
                                                    request_id,
                                                    success,
                                                    result,
                                                });
                                            });
                                        }
                                        SignalMessage::PeerCommandResult { .. } => {
                                            // 结果只应由客户端发出；方向反了说明对端异常。
                                            warn!("收到服务端发来的 PeerCommandResult，已忽略");
                                        }
                                    }
                                }
                            }
                            Err(error) => warn!(%error, "无法解析信令消息"),
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => {
                        info!("信令连接已关闭");
                        // 通道已断：发布/访问服务的 Connected 立即失效，
                        service_manager.mark_services_channel_down().await;
                        // 断线期间持续退避重连（间隔递增封顶），成功才回来；
                        let Ok(next_ws) = connect_with_backoff(
                            &signal_url,
                            &peer_id,
                            &verify_token,
                            server_info.clone(),
                            &mut reconnect_delay,
                        )
                        .await
                        else {
                            // 宿主请求停止/重启：结束事件循环并收尾。
                            info!("收到退出/重启请求，停止信令重连并退出");
                            wireguard.stop().await;
                            return Ok(());
                        };
                        ws = next_ws;
                        ws_transient_failures = 0;
                        last_signal_rx = tokio::time::Instant::now();
                        // 信令重连成功：断线期间对端可能已重启并重发过 Offer
                        rebuild_all_sessions(&mut sessions, &host.env)?;
                        offers_sent.clear();
                        offer_targets = compute_offer_targets(
                            &clamp_publish_services_for(
                                service_manager
                                    .evaluate_publish_targets(&last_online, &last_blacklisted)
                                    .await,
                                policy_manager.policy().max_publish_ports,
                                &service_manager.official_servers(),
                            ),
                            &access_candidates,
                            &access_routes,
                            &last_online,
                            &last_blacklisted,
                            &peer_id,
                        );
                        offer_to_all_online_targets(
                            &host,
                            &mut sessions,
                            &mut udp_registry,
                            &mut udp_in_rx,
                            &mut offers_sent,
                            &mut ws,
                            &peer_id,
                            &offer_targets,
                            quic_hub.as_ref(),
                        )
                        .await?;
                    }
                    // 信令断开确实是致命的（后续 SDP/ICE 无从送达），
                    Some(Err(error)) if is_transient_signal_error(&error) => {
                        ws_transient_failures += 1;
                        warn!(%error, failures = ws_transient_failures, "信令 WebSocket 读到瞬时错误，跳过");
                        if ws_transient_failures >= MAX_WS_TRANSIENT_FAILURES {
                            warn!("信令 WebSocket 连续读取失败，判定连接已断开");
                            // 与 Close/None 分支一致：通道已断即刻推
                            service_manager.mark_services_channel_down().await;
                            let Ok(next_ws) = connect_with_backoff(
                                &signal_url,
                                &peer_id,
                                &verify_token,
                                server_info.clone(),
                                &mut reconnect_delay,
                            )
                            .await
                            else {
                                // 宿主请求停止/重启：结束事件循环并收尾。
                                info!("收到退出/重启请求，停止信令重连并退出");
                                wireguard.stop().await;
                                return Ok(());
                            };
                            ws = next_ws;
                            ws_transient_failures = 0;
                            last_signal_rx = tokio::time::Instant::now();
                            // 与 Close/None 分支一致：所有会话销毁重建
                            rebuild_all_sessions(&mut sessions, &host.env)?;
                            offers_sent.clear();
                            offer_targets = compute_offer_targets(
                                &clamp_publish_services_for(
                                    service_manager
                                        .evaluate_publish_targets(&last_online, &last_blacklisted)
                                        .await,
                                    policy_manager.policy().max_publish_ports,
                                    &service_manager.official_servers(),
                                ),
                                &access_candidates,
                                &access_routes,
                                &last_online,
                                &last_blacklisted,
                                &peer_id,
                            );
                            offer_to_all_online_targets(
                                &host,
                                &mut sessions,
                                &mut udp_registry,
                                &mut udp_in_rx,
                                &mut offers_sent,
                                &mut ws,
                                &peer_id,
                                &offer_targets,
                                quic_hub.as_ref(),
                            )
                            .await?;
                            continue;
                        }
                        // 稍作退避，避免连接真挂了还在空转打满 CPU。
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        continue;
                    }
                    Some(Err(error)) => {
                        return Err(error).context("信令 WebSocket 连接中断");
                    }
                    Some(Ok(_)) => {
                        // Ping/Pong/Binary 等控制帧也是链路存活的证据。
                        ws_transient_failures = 0;
                        last_signal_rx = tokio::time::Instant::now();
                    }
                }
            }
            // 刷新定时器到点：快照当前"关注的对端集合"（发布目标 ∪ 访问
            _ = async {
                tokio::select! {
                    _ = tokio::time::sleep_until(next_refresh) => {}
                    // GUI 新增/修改/恢复发布服务：立刻刷新一轮，别等 15 秒。
                    _ = refresh_wake.notified() => {}
                }
            } => {
                // 从本轮触发起重新计时（GUI 触发的补刷新本身就是一次完整
                next_refresh = tokio::time::Instant::now() + refresh_period;
                // 发布到本机：与信令在线状态无关，每轮从服务表对账一次。
                // 新增/恢复/停止/删除/改配置都会经 `refresh_wake` 触发到这里。
                let self_services = service_manager.publish_services().await;
                self_publisher
                    .reconcile(
                        &self_services,
                        &peer_id,
                        &service_manager,
                        &policy_manager,
                        bandwidth.tracker(),
                    )
                    .await;
                // 发布目标每轮**重读**：GUI 新加的发布服务必须在本轮就纳入
                let session_peers: HashSet<String> =
                    sessions.iter().map(|(peer, _)| peer.clone()).collect();
                let route_peers: HashSet<String> = access_routes.values().cloned().collect();
                let refresh_tx = refresh_tx.clone();
                let ws_out_tx = ws_out_tx.clone();
                let pending_web = pending_web.clone();
                let database = database.clone();
                let service_manager = service_manager.clone();
                tokio::spawn(async move {
                    let mut relay = WebRelay::Background {
                        tx: &ws_out_tx,
                        pending: &pending_web,
                    };
                    // 发布目标：未被停止的发布服务的目标节点。
                    // 发布到本机不进在线查询：本地端口转发不依赖信令。
                    let publish_targets: HashSet<String> = service_manager
                        .publish_services()
                        .await
                        .into_iter()
                        .filter(|service| service.disabled == 0)
                        .map(|service| service.remotepeerid)
                        .filter(|peer_id| !peer_id.trim().is_empty())
                        .filter(|peer_id| !service_manager.is_self_target(peer_id))
                        .collect();
                    // 访问路由先批量续查：新解析出的托管方一并纳入本轮在线
                    let access_query_ids: Vec<(i64, String)> = database
                        .list_access_services()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(|service| (service.id, service.passive_service_id))
                        .collect();
                    let refreshed_routes = fetch_access_routes(&mut relay, &access_query_ids).await;
                    // “经我发布”记录在本轮读一次：既用于把发布方纳入在线
                    let served: Vec<(String, String)> = database
                        .list_served_publishes()
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .map(|service| (service.peer_id, service.service_id))
                        .collect();
                    let mut queried: HashSet<String> = publish_targets.clone();
                    queried.extend(session_peers);
                    queried.extend(route_peers);
                    for (_, peer_id, _) in &refreshed_routes {
                        queried.insert(peer_id.clone());
                    }
                    for (peer_id, _) in &served {
                        queried.insert(peer_id.clone());
                    }
                    // 节点类型同步刷新：发布目标是不是 `server` 类型节点会
                    match fetch_node_types(&mut relay, &publish_targets).await {
                        Ok(types) => service_manager.apply_node_types(&types).await,
                        Err(error) => {
                            warn!(%error, "周期性刷新节点类型失败，保留上一轮结果");
                        }
                    }
                    match query_peer_status(&mut relay, &queried).await {
                        Ok(online) => {
                            // 黑名单每轮重读本机 SQLite：命令通道（拉黑/解拉黑）
                            let blacklisted: HashSet<String> = database
                                .active_blacklist()
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .collect();
                            let _ = refresh_tx
                                .send(Ok((
                                    online,
                                    blacklisted,
                                    refreshed_routes,
                                    queried,
                                    served,
                                )))
                                .await;
                        }
                        Err(error) => {
                            warn!(%error, "周期性精准查询对端在线状态失败");
                            let _ = refresh_tx.send(Err(error)).await;
                        }
                    }
                });
            }
            // 周期性在线状态刷新结果：评估发布服务；目标晚于本端上线时补建
            refresh = refresh_rx.recv() => {
                match refresh {
                    Some(Ok((online, blacklisted, refreshed_routes, queried, served))) => {
                        // 白名单模式：除黑名单外，所有不在白名单的在线 Peer 也不能
                        let mut blacklisted = blacklisted;
                        if database
                            .access_control()
                            .await
                            .map(|control| control.whitelist_enabled)
                            .unwrap_or(false)
                        {
                            let whitelist: HashSet<String> = database
                                .list_whitelist()
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .map(|entry| entry.peer_id)
                                .collect();
                            let denied: HashSet<String> = online
                                .iter()
                                .cloned()
                                .chain(sessions.iter().map(|(peer, _)| peer.clone()))
                                .filter(|peer| !whitelist.contains(peer))
                                .collect();
                            blacklisted.extend(denied);
                        }
                        // Server 侧清理：发布方已经不在线时，动态入口和
                        for (peer_id, service_id) in &served {
                            // 发布到本机的记录由 `self_publish` 自己维护，
                            // 不能按“对端离线”清理掉。
                            if service_manager.is_self_target(peer_id) {
                                continue;
                            }
                            // `queried` 门控：只有真的问过、且明确不在在线
                            if !queried.contains(peer_id) || online.contains(peer_id) {
                                continue;
                            }
                            if let Ok(mut map) = served_listeners.lock() {
                                for handle in map
                                    .remove(&format!("{peer_id}\0{service_id}"))
                                    .unwrap_or_default()
                                {
                                    handle.notify_one();
                                }
                            }
                            if let Some((proto, port)) = dynamic_entries.remove(service_id) {
                                if !common::is_web_publish_proto(&proto) {
                                    client::wireguard::firewall::remove_publish_port(
                                        &proto, port,
                                    );
                                }
                                if proto == "udp" {
                                    udp_proxy_listeners.retain(|listener| {
                                        let same_peer = matches!(
                                            listener.route(),
                                            RouteTarget::Peer(peer) if peer == peer_id
                                        );
                                        let same_port = listener
                                            .local_addr()
                                            .map(|addr| addr.port() == port)
                                            .unwrap_or(false);
                                        !(same_peer && same_port)
                                    });
                                }
                            }
                            service_manager
                                .remove_served_publish(peer_id, service_id)
                                .await;
                            info!(
                                %peer_id,
                                %service_id,
                                "发布方已离线，清理其“经我发布”入口记录"
                            );
                        }
                        // GUI 的“断开”只把 Peer 放进一次性集合：本轮刷新
                        let mut forced_peers = HashSet::new();
                        if let Ok(mut forced) = force_disconnect.lock() {
                            for peer in forced.drain() {
                                blacklisted.insert(peer.clone());
                                forced_peers.insert(peer);
                            }
                        }
                        // 被动端远程桌面“断开”：只关闭该 Peer 访问本机
                        let mut rdp_forced = HashSet::new();
                        if let Ok(mut forced) = rdp_force_disconnect.lock() {
                            rdp_forced.extend(forced.drain());
                        }
                        if !rdp_forced.is_empty() {
                            let rdp_service_id = service_manager
                                .passive_services()
                                .await
                                .into_iter()
                                .find(|service| {
                                    client::rdp::is_rdp_service(&service.name)
                                })
                                .map(|service| service.id);
                            if let Some(rdp_service_id) = rdp_service_id {
                                let doomed: Vec<(String, String)> = tcp_session_owner
                                    .iter()
                                    .filter(|(session_id, owner)| {
                                        rdp_forced.contains(*owner)
                                            && tcp_session_service.get(*session_id)
                                                == Some(&rdp_service_id)
                                    })
                                    .map(|(session_id, owner)| {
                                        (session_id.clone(), owner.clone())
                                    })
                                    .collect();
                                for (session_id, owner) in doomed {
                                    tcp_session_owner.remove(&session_id);
                                    tcp_session_service.remove(&session_id);
                                    // 1) 通知主动端关闭它的本地入口 socket；
                                    let _ = control_out.send(RoutedFrame {
                                        target: RouteTarget::Peer(owner.clone()),
                                        frame: ProxyFrame::CloseSession {
                                            session_id: session_id.clone(),
                                        },
                                    });
                                    let _ = proxy_target
                                        .handle_frame(ProxyFrame::CloseSession {
                                            session_id: session_id.clone(),
                                        })
                                        .await;
                                    if let Some(session) = sessions.get_mut(&owner) {
                                        if let Some(quic) = session.quic.as_ref() {
                                            quic.close_session(&session_id);
                                        }
                                    }
                                    info!(
                                        %session_id,
                                        peer = %owner,
                                        "被动端远程桌面断开：已关闭 RDP 代理会话"
                                    );
                                }
                                // GUI 在本机“断开”访客：会话已关闭，单控锁必须
                                for peer in &rdp_forced {
                                    service_manager
                                        .release_visitor(&rdp_service_id, peer)
                                        .await;
                                }
                            }
                            client::rdp::active::clear();
                            rdp_passive_seen_at = None;
                        }
                        // 已由“经我发布-断开”关闭的动态入口，从去重表移除；
                        if let Ok(mut drop) = dynamic_drop.lock() {
                            for service_id in drop.drain() {
                                dynamic_entries.remove(&service_id);
                            }
                        }
                        // 访问路由随刷新更新（服务方重启换 ID 后重新解析）。
                        for (id, peer_id, _) in &refreshed_routes {
                            access_routes.insert(*id, peer_id.clone());
                        }
                        service_manager
                            .apply_access_routes(
                                refreshed_routes
                                    .iter()
                                    .map(|(id, peer_id, virtual_ip)| {
                                        client::service_manager::AccessRoute {
                                            id: *id,
                                            peer_id: peer_id.to_owned(),
                                            virtual_ip: virtual_ip.to_owned(),
                                        }
                                    })
                                    .collect(),
                            )
                            .await;
                        let candidates = clamp_publish_services_for(
                            service_manager
                                .evaluate_publish_targets(&online, &blacklisted)
                                .await,
                            policy_manager.policy().max_publish_ports,
                            &service_manager.official_servers(),
                        );
                        // 访问服务按新路由/在线状态重新评估：托管方上线即建链。
                        access_candidates = service_manager
                            .evaluate_access_targets(&online, &blacklisted)
                            .await;
                        // 用户主动断开/删除的访问服务：关闭本地入口监听
                        {
                            let all = service_manager.access_services().await;
                            let live: HashSet<i64> = all
                                .iter()
                                .filter(|service| service.state != service_state::STOPPED)
                                .map(|service| service.id)
                                .collect();
                            let stale: Vec<i64> = access_listeners
                                .keys()
                                .copied()
                                .filter(|id| !live.contains(id))
                                .collect();
                            for id in stale {
                                if let Some(handle) = access_listeners.remove(&id) {
                                    handle.close();
                                    info!(
                                        row_id = id,
                                        port = handle.port,
                                        "[Access Paused] 已关闭本地入口（端口释放）"
                                    );
                                }
                            }
                        }
                        // 刷新快照留档：信令断线/ICE 失败重建会话后立即补发
                        last_online = online.clone();
                        last_blacklisted = blacklisted.clone();
                        // Offer 目标集合随刷新重算（新增/移除的发布与访问目标
                        offer_targets = compute_offer_targets(
                            &candidates,
                            &access_candidates,
                            &access_routes,
                            &online,
                            &blacklisted,
                            &peer_id,
                        );
                        // 会话对端已离线/被拉黑，或底层连接已断开/从未建立
                        let stale: Vec<(String, bool, bool, bool, bool, bool)> = sessions
                            .iter()
                            .filter_map(|(peer, session)| {
                                // `queried` 门控：精准查询只覆盖与本端服务
                                let peer_gone = queried.contains(peer.as_str())
                                    && !online.contains(peer.as_str());
                                let peer_gone =
                                    peer_gone || blacklisted.contains(peer.as_str());
                                // 只看完整建链会在中继链路上误杀：ICE 刚完成、
                                let connected = session.session_connected();
                                let link_dead = !connected && !session.link_progressing();
                                let relay_lost = session.turn_relay_lost();
                                let forced = forced_peers.contains(peer.as_str());
                                // 对端离线且连接已断开：会话保留（待其上线后
                                // 复用/重建），但绝不能每轮刷新都重建一次——
                                // 那会每 5 秒销毁重建 WebRTC 会话并刷屏告警。
                                let stale = relay_lost
                                    || forced
                                    || (peer_gone && !connected)
                                    || (!peer_gone && link_dead);
                                stale.then(|| {
                                    (
                                        peer.clone(),
                                        session.is_initiator,
                                        relay_lost,
                                        forced,
                                        peer_gone,
                                        link_dead,
                                    )
                                })
                            })
                            .collect();
                        for (peer, is_initiator, relay_lost, forced, peer_gone, link_dead) in stale
                        {
                            service_manager.mark_services_channel_down_for(&peer).await;
                            // 该 Peer 的会话已失效（离线/链路断开）或被用户主动
                            service_manager.handle_visitor_gone(&peer).await;
                            match stale_session_action(relay_lost, forced, peer_gone, link_dead) {
                                StaleSessionAction::DropRelay => {
                                    // TURN 控制连接已断开：分配被服务器释放，
                                    sessions.remove(&peer);
                                    offers_sent.remove(&peer);
                                    warn!(
                                        peer = %peer,
                                        "TURN 控制连接已断开，丢弃会话以便重新分配中继并重新协商"
                                    );
                                }
                                StaleSessionAction::DropForced => {
                                    // 用户点“断开”：直接移除会话，让对端也观察到
                                    sessions.remove(&peer);
                                    offers_sent.remove(&peer);
                                    ever_connected.remove(&peer);
                                    let _ = service_event_tx.try_send(ServiceEvent::Audit(
                                        shared_control::commercial::AuditEvent {
                                            kind: "p2p.disconnect".to_owned(),
                                            peer_id: peer.clone(),
                                            detail: "user requested disconnect".to_owned(),
                                            occurred_at: shared_control::models::now_secs(),
                                        },
                                    ));
                                    info!(peer = %peer, "已按用户请求断开 Peer 会话");
                                }
                                StaleSessionAction::Rebuild => {
                                    warn!(
                                        peer = %peer,
                                        "会话已失效，销毁重建该 Peer 的 WebRTC 会话"
                                    );
                                    sessions
                                        .get_mut(&peer)
                                        .expect("遍历得到的会话仍在")
                                        .rebuild(&host.env, is_initiator, None)?;
                                    offers_sent.remove(&peer);
                                }
                                StaleSessionAction::Keep => {
                                    // 对端离线：保留会话等待其重新上线；只有
                                    // 在线但链路确实僵死时才重建（由上分支处理）。
                                    debug!(
                                        peer = %peer,
                                        "对端离线，保留 WebRTC 会话待其上线后再处理"
                                    );
                                }
                            }
                        }
                        // 中转路由自愈（每 60 秒）：
                        if last_transit_resync.elapsed() >= Duration::from_secs(60) {
                            last_transit_resync = tokio::time::Instant::now();
                            for peer in client::mesh_state::snapshot() {
                                if !peer.live {
                                    continue;
                                }
                                let targets =
                                    client::mesh_transit::transit_targets(&peer.allowips);
                                if targets.is_empty() {
                                    continue;
                                }
                                if let Err(error) = client::mesh_routes::apply_current(
                                    &wireguard,
                                    &peer.peer_id,
                                    &[],
                                )
                                .await
                                {
                                    debug!(
                                        peer_id = %peer.peer_id,
                                        %error,
                                        "中转路由自愈应用失败"
                                    );
                                }
                                let _ = control_out.send(RoutedFrame {
                                    target: RouteTarget::Peer(peer.peer_id.clone()),
                                    frame: ProxyFrame::MeshRouteRequest { targets },
                                });
                            }
                        }
                        // UDP 会话归属表周期性清理：监听器与目标组件都不再
                        let mut dead_udp_sessions: Vec<u64> = Vec::new();
                        for sid in udp_session_owner.keys().copied().collect::<Vec<_>>() {
                            let mut alive = udp_proxy_target.has_session(sid).await;
                            if !alive {
                                for listener in &udp_proxy_listeners {
                                    if listener.has_session(sid).await {
                                        alive = true;
                                        break;
                                    }
                                }
                            }
                            if !alive {
                                dead_udp_sessions.push(sid);
                            }
                        }
                        for sid in dead_udp_sessions {
                            udp_session_owner.remove(&sid);
                        }
                        // 尚未建链的目标补建会话并发 Offer（已建链/已发过
                        offer_to_all_online_targets(
                            &host,
                            &mut sessions,
                            &mut udp_registry,
                            &mut udp_in_rx,
                            &mut offers_sent,
                            &mut ws,
                            &peer_id,
                            &offer_targets,
                            quic_hub.as_ref(),
                        )
                        .await?;
                        // 发起方按对端网卡重协商：拿到 Answer 后若存在能直达对端的
                        // 更优本端网卡，重建会话（用收敛后的网卡）并按新候选重新 Offer。
                        let renegotiate: Vec<(String, Vec<std::net::IpAddr>)> = sessions
                            .iter()
                            .filter_map(|(peer, session)| {
                                session.renegotiate_to.clone().map(|ips| (peer.clone(), ips))
                            })
                            .collect();
                        for (target, ips) in renegotiate {
                            let offer = match sessions.get_mut(&target) {
                                Some(session) => {
                                    session.renegotiate_to = None;
                                    if let Err(error) = session.rebuild(&host.env, true, Some(ips.as_slice())) {
                                        warn!(%error, target = %target, "按对端网卡重建会话失败，放弃重协商");
                                        None
                                    } else {
                                        // rebuild 会重置"已重协商"旗标；成功发起后置回，
                                        // 防止新 Answer 再次触发（重协商死循环）。而后续
                                        // 因断线做的普通 rebuild 会再清零，从而重启后可自愈。
                                        session.renegotiated = true;
                                        let _ = session.rtc.create_data_channel("proxy");
                                        session.is_initiator = true;
                                        match session.rtc.create_offer() {
                                            Ok(offer) => {
                                                session.offer_pending = true;
                                                Some(offer)
                                            }
                                            Err(error) => {
                                                warn!(%error, target = %target, "创建重协商 SDP Offer 失败");
                                                None
                                            }
                                        }
                                    }
                                }
                                None => None,
                            };
                            let Some(offer) = offer else { continue };
                            if let Err(error) = send_signal(
                                &mut ws,
                                &SignalMessage::SdpOffer {
                                    from: peer_id.clone(),
                                    to: target.clone(),
                                    offer,
                                    public_ip: crate::signal::public_ip(),
                                },
                            )
                            .await
                            {
                                warn!(%error, target = %target, "发送重协商 SDP Offer 失败");
                                if let Some(session) = sessions.get_mut(&target) {
                                    session.offer_pending = false;
                                }
                            } else {
                                offers_sent.insert(target.clone());
                                let _ = advertise_quic_params(&mut ws, &peer_id, &target, quic_hub.as_ref()).await;
                            }
                        }
                        // 通道已打开的会话补发发布请求（帧按目标分组路由到
                        let open_peers: Vec<String> = sessions
                            .iter()
                            .filter(|(_, session)| {
                                session.quic.is_some() || session.proxy_channel_open
                            })
                            .map(|(peer, _)| peer.clone())
                            .collect();
                        if !open_peers.is_empty() {
                            send_pending_publishes(
                                &service_manager,
                                &control_out,
                                &bound_account,
                                None,
                                policy_manager.policy().max_publish_ports,
                            )
                            .await;
                        }
                        for peer in &open_peers {
                            let generation = sessions
                                .get(peer)
                                .map(|session| session.generation)
                                .unwrap_or(0);
                            send_pending_connect_requests(
                                peer,
                                generation,
                                &service_manager,
                                &control_out,
                                &access_candidates,
                                &access_routes,
                                &access_listeners,
                                "已向服务方补发访问连接请求",
                            )
                            .await;
                        }
                        // 才值得快速重试（刚判失效正在重建、或对端还没回来）。
                        let unsettled = sessions.iter().any(|(peer, session)| {
                            ever_connected.contains(peer.as_str())
                                && !session.session_connected()
                        });
                        if unsettled && fast_refresh_rounds < PEER_REFRESH_FAST_ROUNDS {
                            refresh_period = PEER_REFRESH_FAST;
                            fast_refresh_rounds += 1;
                        } else {
                            refresh_period = PEER_REFRESH_INTERVAL;
                            if !unsettled {
                                fast_refresh_rounds = 0;
                            }
                        }
                    }
                    Some(Err(_)) => { /* 查询失败保持现状 */ }
                    // 通道关闭 = 所有发送端已被丢弃。`recv()` 在此**立即返回
                    None => {
                        return Err(anyhow::anyhow!(
                            "UDP DataChannel 帧通道已关闭：所有发送端已被丢弃，事件循环退出"
                        ));
                    }
                }
            }
            // UDP DataChannel 收到的 UDP 帧不再进 TCP 代理接收端，
            quic_datagram = quic_datagram_rx.recv() => {
                if let Some((sender, bytes)) = quic_datagram {
                    dispatch_quic_datagram(
                        &sender,
                        &bytes,
                        &mut udp_session_owner,
                        &udp_proxy_target,
                        &udp_proxy_listeners,
                    )
                    .await;
                    // 批量排空：WireGuard 在 1150 MTU 下每秒上万包，每包一次
                    for _ in 0..63 {
                        match quic_datagram_rx.try_recv() {
                            Ok((sender, bytes)) => {
                                dispatch_quic_datagram(
                                    &sender,
                                    &bytes,
                                    &mut udp_session_owner,
                                    &udp_proxy_target,
                                    &udp_proxy_listeners,
                                )
                                .await;
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            udp_inbound = udp_channel_data_rx.recv() => {
                match udp_inbound {
                    Some((sender, _channel_id, data)) => match serde_json::from_slice::<UdpPacketHeader>(&data) {
                        Ok(packet) => {
                            let session_id = packet.session_id;
                            // 携带服务 ID 的报文必须先过被动服务授权校验：
                            if let Some(sid) = packet.service_id.as_deref() {
                                if !service_manager.is_visitor_authorized(sid, &sender).await {
                                    warn!(
                                        service_id = %sid,
                                        session_id,
                                        %sender,
                                        "未授权的 UDP 服务报文已丢弃"
                                    );
                                    continue;
                                }
                            }
                            // 按报文内容判别方向：带服务 ID 或目标端口非零的
                            if packet.service_id.is_some() || packet.target_port != 0 {
                                udp_session_owner.insert(session_id, sender.clone());
                                if let Err(error) = udp_proxy_target.handle_datagram(packet).await {
                                    warn!(%error, "无法转发 UDP 请求");
                                }
                                continue;
                            }
                            let mut listener_index = None;
                            for (index, listener) in udp_proxy_listeners.iter().enumerate() {
                                let serves_peer = matches!(
                                    listener.route(),
                                    RouteTarget::Peer(peer) if *peer == sender
                                );
                                if serves_peer && listener.has_session(session_id).await {
                                    listener_index = Some(index);
                                    break;
                                }
                            }
                            match listener_index {
                                Some(index) => {
                                    if let Err(error) =
                                        udp_proxy_listeners[index].handle_datagram(packet).await
                                    {
                                        warn!(%error, "无法回写 UDP 响应");
                                    }
                                }
                                None => {
                                    // 兜底：找不到归属监听器时仍交给目标组件转发
                                    udp_session_owner.insert(session_id, sender);
                                    if let Err(error) =
                                        udp_proxy_target.handle_datagram(packet).await
                                    {
                                        warn!(%error, "无法转发 UDP 报文");
                                    }
                                }
                            }
                        }
                        Err(error) => warn!(%error, "UDP DataChannel 收到无法解析的二进制帧"),
                    },
                    // 主循环持有 udp_channel_data_tx，正常不会关闭；真关了就说明
                    None => {
                        return Err(anyhow::anyhow!(
                            "桥接产出的出站帧通道已关闭：所有发送端已被丢弃，事件循环退出"
                        ));
                    }
                }
            }
            // DataChannel 收到的代理帧需要立刻分发给主动或被动代理会话表。
            inbound = channel_data_rx.recv(),
                if !local_bridge.overflow_above_high_water()
                    && !target_bridge.overflow_above_high_water() =>
            {
                // 与 UDP 入站一致：一次最多排空 64 帧再回到 select。
                // 每轮只处理 1 帧会把 SCTP 数据面的接收速率卡在
                // “循环次数 × 帧长”，发布/RDP 文件通道因此只有几百 KB/s。
                let mut next = inbound;
                for _ in 0..64 {
                    match next {
                        Some((sender, _channel_id, data)) => {
                            // 数据面帧的解码与分发独立成 `frames` 模块：授权门、
                            let data_len = data.len();
                            let stage = std::time::Instant::now();
                            let sender_log = sender.clone();
                            let result = frames::handle_channel_data(
                                frames::FrameCtx {
                                    sessions: &mut sessions,
                                    service_manager: &service_manager,
                                    tcp_session_owner: &mut tcp_session_owner,
                                    tcp_session_service: &mut tcp_session_service,
                                    dynamic_entries: &mut dynamic_entries,
                                    served_listeners: &served_listeners,
                                    access_listeners: &mut access_listeners,
                                    udp_proxy_listeners: &mut udp_proxy_listeners,
                                    own_hello: &mut own_hello,
                                    access_routes: &access_routes,
                                    local_bridge: &local_bridge,
                                    target_bridge: &target_bridge,
                                    proxy_target: &proxy_target,
                                    udp_proxy_target: &udp_proxy_target,
                                    proxy_out_tx: &control_out,
                                    udp_out_tx: &udp_out_tx,
                                    policy_manager: &policy_manager,
                                    verify_token: &verify_token,
                                    wireguard: &wireguard,
                                    bandwidth: &bandwidth,
                                    latency_probes: &latency_probes,
                                },
                                sender,
                                data,
                            )
                            .await;
                            let stage_ms = stage.elapsed().as_millis();
                            if stage_ms as u64 >= client::session::PeerSession::STAGE_WARN_MS {
                                warn!(
                                    ms = stage_ms,
                                    peer = %sender_log,
                                    bytes = data_len,
                                    "[LoopStage] handle_channel_data 耗时过长"
                                );
                            }
                            result?;
                        }
                        // 主循环持有 channel_data_tx，正常不会关闭；真关了就说明有
                        None => {
                            return Err(anyhow::anyhow!(
                                "TCP 代理 DataChannel 帧通道已关闭：所有发送端已被丢弃，事件循环退出"
                            ));
                        }
                    }
                    next = match channel_data_rx.try_recv() {
                        Ok(item) => Some(item),
                        Err(_) => break,
                    };
                }
            }
            // 桥接产出的代理帧经共享通道送出：按路由目标分发到对应 Peer
            quic_in = quic_in_rx.recv(),
                if !local_bridge.overflow_above_high_water()
                    && !target_bridge.overflow_above_high_water() =>
            {
                match quic_in {
                    Some((sender, data)) => {
                        proxy_frames_in += 1;
                        frames::handle_channel_data(
                            frames::FrameCtx {
                                sessions: &mut sessions,
                                service_manager: &service_manager,
                                tcp_session_owner: &mut tcp_session_owner,
                                tcp_session_service: &mut tcp_session_service,
                                dynamic_entries: &mut dynamic_entries,
                                served_listeners: &served_listeners,
                                access_listeners: &mut access_listeners,
                                udp_proxy_listeners: &mut udp_proxy_listeners,
                                own_hello: &mut own_hello,
                                access_routes: &access_routes,
                                local_bridge: &local_bridge,
                                target_bridge: &target_bridge,
                                proxy_target: &proxy_target,
                                udp_proxy_target: &udp_proxy_target,
                                proxy_out_tx: &control_out,
                                udp_out_tx: &udp_out_tx,
                                policy_manager: &policy_manager,
                                verify_token: &verify_token,
                                wireguard: &wireguard,
                                bandwidth: &bandwidth,
                                latency_probes: &latency_probes,
                            },
                            sender,
                            data,
                        )
                        .await?;
                    }
                    // 通道关闭意味着 hub 已被丢弃（`recv()` 在此**立即返回
                    None => {
                        return Err(anyhow::anyhow!(
                            "QUIC 入站帧通道已关闭：hub 已被丢弃，事件循环退出"
                        ));
                    }
                }
            }
            // ── QUIC 会话就绪：挂到对应 Peer 上 ──
            quic_ready = quic_ready_rx.recv() => {
                if let (Some(hub), Some(ready)) = (quic_hub.as_ref(), quic_ready) {
                    hub.attach(&mut sessions, ready);
                }
            }
            outbound = proxy_out_rx.recv(),
                if sessions.proxy_frame_incoming_allowed() =>
            {
                match outbound {
                    Some(routed) => {
                        proxy_frames_in += 1;
                        route_routed_frame(
                            &mut sessions,
                            &mut tcp_session_owner,
                            &mut tcp_session_service,
                            &mut dropped_unknown,
                            routed,
                        )
                    }
                    None => warn!("代理出站通道意外关闭"),
                }
            }
            // UDP 代理 Handler 产生的帧经通道发送，与 TCP 代理帧分离。
            udp_outbound = udp_out_rx.recv() => {
                match udp_outbound {
                    Some(routed) => {
                        route_routed_udp(&mut sessions, &mut udp_session_owner, routed);
                        // 与入站同理：一次排空 64 个，避免每包一次循环。
                        for _ in 0..63 {
                            match udp_out_rx.try_recv() {
                                Ok(routed) => route_routed_udp(
                                    &mut sessions,
                                    &mut udp_session_owner,
                                    routed,
                                ),
                                Err(_) => break,
                            }
                        }
                    }
                    None => warn!("UDP 出站通道意外关闭"),
                }
            }
            _ = pending_flush.tick() => {
                // 未 Connected 的发布服务每 3 秒补发一次 PublishService；服务端
                if last_publish_retry.elapsed() >= std::time::Duration::from_secs(3) {
                    last_publish_retry = tokio::time::Instant::now();
                    let any_open = sessions
                        .iter()
                        .any(|(_, session)| session.quic.is_some() || session.proxy_channel_open);
                    if any_open {
                        send_pending_publishes(
                            &service_manager,
                            &control_out,
                            &bound_account,
                            None,
                            policy_manager.policy().max_publish_ports,
                        )
                        .await;
                    }
                }
                let mut any_pending = false;
                for (peer, session) in sessions.iter_mut() {
                    if (session.quic.is_some() || session.proxy_channel_open)
                        && !session.pending_proxy_frames.is_empty()
                    {
                        any_pending = true;
                        session.flush_pending_proxy(flush_budget, backlog_hwm);
                    }
                    // 代理 DataChannel 不可用 = 这个 Peer 的隧道再也通不了。
                    if let Some(fault) = &session.proxy_channel_fault {
                        return Err(anyhow::anyhow!("peer={peer} {fault}"));
                    }
                    if session.udp_channel_open && !session.pending_udp_frames.is_empty() {
                        any_pending = true;
                        session.flush_pending_udp();
                    }
                }
                // 队列长期不空 = 流控一直打不开。定期把队列深度与续传进度
                if any_pending {
                    proxy_stats_ticks += 1;
                    if proxy_stats_ticks % PROXY_STATS_LOG_EVERY == 0 {
                        for (peer, session) in sessions.iter() {
                            if session.pending_proxy_frames.is_empty()
                                && session.pending_udp_frames.is_empty()
                            {
                                continue;
                            }
                            info!(
                                %peer,
                                proxy_open = session.proxy_channel_open,
                                pending = session.pending_proxy_frames.len(),
                                pending_bytes = session.pending_proxy_bytes,
                                head = session.pending_proxy_frames.front().map(|f| format!("{}/{}", f.sent, f.len())),
                                udp_pending = session.pending_udp_frames.len(),
                                resumes = session.proxy_resume_count,
                                flush_budget,
                                inflight = session.rtc.sctp_inflight(),
                                backlog_hwm,
                                stalled = session.backlog_stalled,
                                "[ProxyStats] 待发积压"
                            );
                        }
                    }
                }
            }
            // 后台任务（身份验证链等）经信令中转发出的请求，统一在这里写 socket。
            outbound = ws_out_rx.recv() => {
                match outbound {
                    Some(message) => {
                        if let Err(error) = send_signal(&mut ws, &message).await {
                            warn!(%error, "信令消息发送失败");
                        }
                    }
                    // 发送端全部落回（verify 任务结束）：无事可做。
                    None => {}
                }
            }
            // C：若暂时没有待发报文，等待状态机的下一次 timer。
            _ = async {
                if let Some(deadline) = deadline {
                    sleep_until(tokio::time::Instant::from_std(deadline)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                // 下一轮 poll_output(now) 会把已到期的 Timeout 喂给 str0m。
            }
        }
        // 主循环不在此退出：信令断线一律走 `connect_with_backoff` 持续
    }
}

/// 流控重试节拍：多久扫一次被流控挡下的待发帧队列。
pub const PENDING_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

// ── 事件循环阶段标记（停摆看门狗用）──
const STAGE_IDLE: u8 = 0;
const STAGE_FEED: u8 = 1;
const STAGE_FLUSH: u8 = 2;
const STAGE_POLL: u8 = 3;
const STAGE_DRAIN: u8 = 4;
const STAGE_HELLO: u8 = 5;
const STAGE_SELECT: u8 = 6;

fn stage_name(stage: u8) -> &'static str {
    match stage {
        STAGE_FEED => "flush_pending_proxy(喂待发队列)",
        STAGE_FLUSH => "flush_transmit(UDP 发送)",
        STAGE_POLL => "poll_events(取 str0m 事件)",
        STAGE_DRAIN => "drain_overflow/出站补发",
        STAGE_HELLO => "send_own_hello/publish/connect",
        STAGE_SELECT => "select!(等事件)",
        _ => "idle",
    }
}

/// 积压统计日志的输出间隔（按 flush 节拍计，约 5 秒一行）。
pub const PROXY_STATS_LOG_EVERY: u64 = 50;

/// 主循环每轮最多排空的**入站 UDP 报文**数。
pub const UDP_INBOUND_BATCH: usize = 64;

/// TURN 入站每轮最多喂给 str0m 的包数。
///
/// **必须小于 dimpl 的 DTLS 接收队列上限**（`max_queue_rx = 30`；
/// dimpl 0.7.5 默认值，`str0m-wincrypto` 未暴露配置入口）。超过上限的
/// 记录会在 `handle_input` 里被丢弃（`Receive queue full`），SCTP 重传 +
/// 拥塞塌窗，中继大文件吞吐会掉到 0.6 MB/s 量级，随后会话被判定失效重建。
/// 16 给乱序/重传留了余量，同时保留批量摊薄循环开销的收益。
pub const TURN_INBOUND_BATCH: usize = 16;

/// 被动 RDP 接入后多久没有任何通道建立就视为握手失败（秒）。
pub const PASSIVE_RDP_HANDSHAKE_TIMEOUT_SECS: i64 = 60;

/// 运行期信令注册被「临时性」拒绝后的重试间隔。
pub const REGISTRATION_RETRY_DELAY: Duration = Duration::from_secs(15);

/// WebSocket 信令保活间隔。必须显著小于 Signal 的 `idle_timeout`
pub const SIGNAL_PING_INTERVAL: Duration = Duration::from_secs(30);

/// 客户端判定信令半开连接的超时：连续收不到任何入站帧（含 Ping 的 Pong）。
/// 2.5 个 Ping 周期，显著小于 Signal 默认 120s 空闲回收，断网恢复后能快速重连。
pub const SIGNAL_DEAD_AFTER: Duration = Duration::from_secs(75);

/// 定时向服务端查询远端在线状态（稳态周期）。
pub const PEER_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

/// 有会话正在重建时的快速刷新周期。
pub const PEER_REFRESH_FAST: Duration = Duration::from_secs(5);

/// 快速刷新最多连续多少轮（约 1 分钟）。
pub const PEER_REFRESH_FAST_ROUNDS: u32 = 12;

/// 向对端发送全部待发布服务的发布请求（`connected_peer` 非空时只发给
async fn send_pending_publishes(
    service_manager: &ServiceManager,
    proxy_out_tx: &LoopOutbox,
    bound_account: &Arc<std::sync::Mutex<Option<String>>>,
    connected_peer: Option<&str>,
    max_publish_ports: u32,
) {
    // 指定了对端 = 该对端的 DataChannel 刚打开：必须对该目标**全量重发**
    let official = service_manager.official_servers();
    let services = match connected_peer {
        Some(peer) => clamp_publish_services_for(
            service_manager.publishes_for_channel_open(peer).await,
            max_publish_ports,
            &official,
        ),
        None => clamp_publish_services_for(
            service_manager.pending_publishes().await,
            max_publish_ports,
            &official,
        ),
    };
    // 防御性检查：无会话对端时不做目标校验（按组全发），有对端时必须
    let groups = group_publish_targets(services);
    for (target_peer, members) in groups {
        // 发布到本机走本地端口转发（见 `self_publish`），不发 PublishService 帧。
        if service_manager.is_self_target(&target_peer) {
            continue;
        }
        if let Some(connected) = connected_peer {
            if target_peer != connected {
                // 目标不匹配：这批服务属于另一个 Peer，跳过并告警，
                warn!(
                    target = %target_peer,
                    connected,
                    skipped = members.len(),
                    "发布服务目标与当前会话对端不一致，已跳过"
                );
                continue;
            }
        }
        for service in members {
            let account = bound_account
                .lock()
                .expect("账户锁")
                .clone()
                .unwrap_or_default();
            let frame = RoutedFrame {
                target: RouteTarget::Peer(target_peer.clone()),
                frame: ProxyFrame::PublishService {
                    service_id: service.id.clone(),
                    name: service.name.clone(),
                    proto: service.proto.clone(),
                    localaddr: service.localaddr.clone(),
                    localport: u16::try_from(service.localport).unwrap_or(0),
                    remoteport: u16::try_from(service.remoteport).unwrap_or(0),
                    account,
                    // 上次发布成功拿到的短码：断开/重连（含进程重启）都
                    cname: service.cname.clone(),
                    domains: service
                        .custom_domains
                        .split(',')
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                        .collect(),
                },
            };
            info!(service_id = %service.id, target = %service.remotepeerid, "已向对端发送发布请求");
            if !proxy_out_tx.send(frame) {
                warn!("代理出站通道已关闭，发布请求未送达");
                return;
            }
        }
    }
}

/// 启动 IPC 服务：优先平台原生的本地传输，失败时回退到 TCP 回环。
pub(crate) async fn start_ipc_server(
    handler: Arc<dyn ipc::IpcHandler>,
    endpoints: Vec<ipc::IpcEndpoint>,
) -> Option<Arc<ipc::IpcServer>> {
    for endpoint in endpoints {
        match ipc::IpcServer::bind(&endpoint, Arc::clone(&handler)).await {
            Ok(server) => {
                info!(endpoint = %endpoint.describe(), "IPC 服务已启动");
                return Some(Arc::new(server));
            }
            Err(error) => {
                warn!(
                    endpoint = %endpoint.describe(),
                    %error,
                    "IPC 端点监听失败，尝试下一个"
                );
            }
        }
    }
    warn!("没有可用的 IPC 端点，GUI 将无法连接本守护进程");
    None
}

/// 上报本端端点自述；端点未备齐（addrs 为空）时静默跳过，等端点
pub async fn send_own_hello(own_hello: &EndpointHelloState, proxy_out_tx: &LoopOutbox) {
    if own_hello.addrs.is_empty() {
        return;
    }
    let hello = ProxyFrame::EndpointHello {
        node: own_hello.node.clone(),
        addr: own_hello.addrs.join(","),
        role: own_hello.role.clone(),
    };
    let frame = RoutedFrame {
        target: RouteTarget::Broadcast,
        frame: hello,
    };
    if !proxy_out_tx.send(frame) {
        warn!("代理出站通道已关闭，端点自述未送达");
    }
}

/// 服务名补写是否受当前 Web Server 支持。
static PASSIVE_NAME_ANNOTATE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// 被动服务注册（ToDesk 模式）：把**密码为空**的被动服务经 Signal 中转到
async fn register_passive_services(
    service_manager: &ServiceManager,
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending_web: &PendingWeb,
) {
    for service in service_manager.passive_services().await {
        if service.is_published {
            // 已注册的服务：每次启动把名称补写一次。老版本服务端没有 name
            if PASSIVE_NAME_ANNOTATE.load(std::sync::atomic::Ordering::Relaxed) {
                let body = serde_json::json!({
                    "id": service.id,
                    "password": service.password,
                    "name": service.name,
                })
                .to_string();
                match web_request(
                    ws_out_tx,
                    pending_web,
                    "POST",
                    "/api/v1/services/register",
                    &body,
                )
                .await
                {
                    Ok((status, text)) if (200..300).contains(&status) => {
                        // 旧服务端不认识 `id`，会签发一个新 ID。识别到这一点
                        let returned = serde_json::from_str::<serde_json::Value>(&text)
                            .ok()
                            .and_then(|value| {
                                value
                                    .get("id")
                                    .and_then(|id| id.as_str())
                                    .map(str::to_owned)
                            });
                        if returned.as_deref() != Some(service.id.as_str()) {
                            PASSIVE_NAME_ANNOTATE
                                .store(false, std::sync::atomic::Ordering::Relaxed);
                            warn!(
                                service_id = %service.id,
                                ?returned,
                                "服务端不支持补写服务名（升级 Web Server 后重启即可）"
                            );
                        }
                    }
                    Ok((status, _)) => {
                        debug!(status, service_id = %service.id, "补写服务名被拒绝（可忽略）")
                    }
                    Err(error) => {
                        debug!(%error, service_id = %service.id, "补写服务名失败（可忽略）")
                    }
                }
            }
            continue;
        }
        // 密码 + 服务名：名称/协议/地址/端口仍留在 Peer 端，只额外带上
        let body =
            serde_json::json!({ "password": service.password, "name": service.name }).to_string();
        let registered = match web_request(
            ws_out_tx,
            pending_web,
            "POST",
            "/api/v1/services/register",
            &body,
        )
        .await
        {
            Ok((status, body)) if (200..300).contains(&status) => {
                parse_registration_response(&body)
            }
            Ok((status, body)) => Err(anyhow::anyhow!("注册失败 HTTP {status}: {body}")),
            Err(error) => Err(anyhow::anyhow!("注册请求失败: {error}")),
        };
        let (id, password) = match registered {
            Ok((id, password)) => (id, password),
            Err(error) => {
                warn!(%error, service_id = %service.id, "服务注册不可用，回退为本地生成密码");
                (
                    service.id.clone(),
                    // 与 Web-Server 签发同款：8 位大小写字母+数字混合。
                    common::generate_service_password(),
                )
            }
        };
        if let Err(error) = service_manager
            .apply_passive_registration(&service.id, &id, &password)
            .await
        {
            warn!(%error, service_id = %id, "服务凭据落库失败");
        } else {
            info!(
                service_id = %id,
                password = %password,
                "[Service Registered] 被动服务已注册，凭 ID+Password 接入"
            );
        }
    }
}

/// 会话预备所需的共享管线与环境：所有会话共用同一套入站/出站通道与
pub struct SessionHost {
    /// 要绑定 socket 的本机地址 + 策略下发的 STUN/TURN 列表。
    pub env: SessionEnv,
    /// 共享入站 UDP 通道（已按 socket 归属打标）。
    pub udp_in_tx: mpsc::Sender<TaggedUdpInbound>,
    /// 共享 TURN 入站通道（已按 TURN 控制连接归属打标）。
    pub turn_in_tx: mpsc::Sender<(String, TurnPacket)>,
    /// 每条会话的代理通道数据汇入的共享打标通道。
    pub channel_data_tx: mpsc::Sender<(String, ChannelId, Vec<u8>)>,
    /// 每条会话的 UDP 通道数据汇入的共享打标通道。
    pub udp_channel_data_tx: mpsc::Sender<(String, ChannelId, Vec<u8>)>,
    /// 审计事件 Hook：会话建立/断开由核心事件循环直接投递，不经过数据面。
    pub audit_tx: mpsc::Sender<ServiceEvent>,
}

impl SessionHost {
    /// 把一个已分配好的 TURN 客户端装进会话：登记 Relay 候选者、转发
    /// 入站数据。调用方保证会话此前没有有效 TURN 客户端。
    fn install_turn_client(
        &self,
        session: &mut PeerSession,
        peer_id: &str,
        mut client: TurnClient,
    ) {
        let relayed = client.relayed_addr;
        let base = client.local_addr;
        let inbound = client.take_inbound();
        session.turn_client = Some(client);
        session.turn_relayed = Some(relayed);
        session.relay_announced = false;
        if let Err(error) = session.rtc.add_relayed_candidate(base, relayed) {
            warn!(%error, peer = %peer_id, "Relay 候选者注册失败");
        }
        let tx = self.turn_in_tx.clone();
        let tag = peer_id.to_owned();
        tokio::spawn(async move {
            let mut inbound = inbound;
            while let Some(packet) = inbound.recv().await {
                if tx.send((tag.clone(), packet)).await.is_err() {
                    break;
                }
            }
        });
    }

    /// 应答端把本会话的 TURN 分配对齐到发起端的 Relay 服务器。
    ///
    /// TURN 的 CreatePermission 只允许同一台服务器上的 Relay 地址，跨服务器
    /// 的候选会得到 443。Offer 里已经带了对端的 Relay 地址，因此在
    /// `accept_remote_offer` 之前把本端也分配过去，双方就落在同一台 TURN 上。
    /// 只对**非发起方**调用；每个会话最多对齐一次。
    async fn align_relay_to(
        &self,
        sessions: &mut SessionManager,
        peer_id: &str,
        target: IpAddr,
    ) -> Result<()> {
        let Some(session) = sessions.get(peer_id) else {
            return Ok(());
        };
        if session.turn_aligned {
            return Ok(());
        }
        if session.turn_relayed.is_some_and(|addr| addr.ip() == target) {
            if let Some(session) = sessions.get_mut(peer_id) {
                session.turn_aligned = true;
            }
            return Ok(());
        }
        let turn_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let Some(client) = crate::turn::connect_relay_for_ip(
            &self.env.relays,
            target,
            turn_bind,
            crate::turn::TURN_ALLOCATE_TIMEOUT,
        )
        .await
        else {
            debug!(
                peer = %peer_id,
                target = %target,
                "对端 Relay 服务器不在本端中继列表里，保留当前 TURN 分配"
            );
            return Ok(());
        };
        let relayed = client.relayed_addr;
        let old = {
            let Some(session) = sessions.get_mut(peer_id) else {
                let _ = client.close().await;
                return Ok(());
            };
            // 应答端在 ensure 阶段不分配 TURN；这里正常是第一次安装。
            // 若已有旧客户端（角色切换等边角情况），先摘掉再装新的。
            let old = session.turn_client.take();
            let had_old = old.is_some();
            session.turn_relayed = None;
            session.relay_announced = false;
            self.install_turn_client(session, peer_id, client);
            session.turn_aligned = true;
            if had_old {
                // 旧 Relay 候选者还在 RtcEngine 里；重建一次，只保留新候选。
                // 此刻尚未 accept_remote_offer，重建是安全的。
                let is_initiator = session.is_initiator;
                session.rebuild(&self.env, is_initiator, None)?;
                session.turn_aligned = true;
            }
            old
        };
        if let Some(old) = old {
            let _ = old.close().await;
        }
        info!(
            peer = %peer_id,
            relayed = %relayed,
            target = %target,
            "应答端已对齐到发起端的 TURN 服务器"
        );
        Ok(())
    }

    /// 确保 `peer_id` 有一条就绪会话：不存在则创建（独立 socket + 引擎 +
    #[allow(clippy::too_many_arguments)]
    async fn ensure(
        &self,
        sessions: &mut SessionManager,
        udp_registry: &mut SessionUdpRegistry,
        udp_in_rx: &mut mpsc::Receiver<TaggedUdpInbound>,
        peer_id: &str,
        is_initiator: bool,
        local_ips_override: Option<Vec<std::net::IpAddr>>,
    ) -> Result<()> {
        if sessions.contains(peer_id) {
            return Ok(());
        }
        // 响应方：已从对端 Offer 推断出应使用的本端网卡；其余情况沿用全局列表。
        let env_owned;
        let env = if let Some(ips) = local_ips_override {
            info!(peer = %peer_id, local_ip_count = ips.len(), "按对端 host 候选收敛本端组网网卡");
            env_owned = SessionEnv {
                local_ips: ips,
                relays: self.env.relays.clone(),
                stuns: self.env.stuns.clone(),
            };
            &env_owned
        } else {
            &self.env
        };
        // 会话通道 → 共享打标通道的转发任务：帧先打上归属 Peer 再进共享
        let (sess_tx, mut sess_rx) = mpsc::channel::<(ChannelId, Vec<u8>)>(64);
        let tag = peer_id.to_owned();
        let shared = self.channel_data_tx.clone();
        tokio::spawn(async move {
            while let Some((channel_id, data)) = sess_rx.recv().await {
                if shared.send((tag.clone(), channel_id, data)).await.is_err() {
                    break;
                }
            }
        });
        let (sess_udp_tx, mut sess_udp_rx) = mpsc::channel::<(ChannelId, Vec<u8>)>(64);
        let tag = peer_id.to_owned();
        let shared = self.udp_channel_data_tx.clone();
        tokio::spawn(async move {
            while let Some((channel_id, data)) = sess_udp_rx.recv().await {
                if shared.send((tag.clone(), channel_id, data)).await.is_err() {
                    break;
                }
            }
        });

        let sent = {
            let session = sessions
                .get_or_create(peer_id, env, sess_tx, sess_udp_tx, is_initiator)
                .await?;
            // 每条会话的 socket 各配一个接收任务，入站报文打上归属标签。
            udp_registry.register_and_spawn(
                peer_id,
                &session.local_sockets,
                self.udp_in_tx.clone(),
            );
            session.send_stun_probes(&env.stuns).await
        };
        info!(
            peer = %peer_id,
            sent,
            stuns = env.stuns.len(),
            "已为该 Peer 建立独立 WebRTC 会话（STUN 探测已发出）"
        );
        let _ = self.audit_tx.try_send(ServiceEvent::Audit(
            shared_control::commercial::AuditEvent {
                kind: "p2p.established".to_owned(),
                peer_id: peer_id.to_owned(),
                detail: format!(
                    "initiator={is_initiator} stuns={} relayed={}",
                    self.env.stuns.len(),
                    self.env.relays.len()
                ),
                occurred_at: shared_control::models::now_secs(),
            },
        ));

        // STUN 首轮收集与 TURN 分配并行：探测响应经共享打标通道回来，pump
        let stun_deadline = Instant::now() + STUN_FIRST_ROUND_TIMEOUT;
        let mut turn_client = None;
        if is_initiator {
            // TURN 控制 socket 用通配源地址：源地址交给路由表决定，不能钉死到
            let turn_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
            let turn_fut =
                connect_first_working(&self.env.relays, turn_bind, TURN_ALLOCATE_TIMEOUT);
            tokio::pin!(turn_fut);
            let mut turn_done = false;
            while Instant::now() < stun_deadline
                && sessions
                    .get(peer_id)
                    .is_some_and(|session| !session.stun_probe.is_empty())
            {
                tokio::select! {
                    client = &mut turn_fut, if !turn_done => {
                        turn_client = client;
                        turn_done = true;
                    }
                    packet = udp_in_rx.recv() => match packet {
                        Some(packet) => {
                            let _ = drive_tagged_udp(sessions, None, packet);
                        }
                        // 所有接收任务都已退出（不应发生：转发器持有发送端）。
                        None => break,
                    },
                    _ = sleep_until(tokio::time::Instant::from_std(stun_deadline)) => break,
                }
            }
            // TURN 若在 STUN 等待期间尚未完成，这里补等（自带每中继超时上限）。
            if !turn_done {
                turn_client = (&mut turn_fut).await;
            }
        } else {
            // 应答端不在本地先分配 TURN：TURN 权限跨服务器不可用，等收到
            // Offer 后按发起端的 Relay 服务器对齐（见 align_relay_to）。
            // 这里只等首轮 STUN 响应，保持与发起端一致的建链时序。
            while Instant::now() < stun_deadline
                && sessions
                    .get(peer_id)
                    .is_some_and(|session| !session.stun_probe.is_empty())
            {
                tokio::select! {
                    packet = udp_in_rx.recv() => match packet {
                        Some(packet) => {
                            let _ = drive_tagged_udp(sessions, None, packet);
                        }
                        None => break,
                    },
                    _ = sleep_until(tokio::time::Instant::from_std(stun_deadline)) => break,
                }
            }
        }

        if let (Some(client), Some(session)) = (turn_client, sessions.get_mut(peer_id)) {
            info!(peer = %peer_id, relayed = %client.relayed_addr, "Relay 候选者已注册");
            self.install_turn_client(session, peer_id, client);
        }
        Ok(())
    }
}

/// 一条已打标的入站 UDP 报文交给正确会话：STUN 响应先按事务 ID 在**所有**
fn looks_like_wireguard(data: &[u8]) -> bool {
    // WireGuard 包头：type(u32 LE) ∈ {1,2,3,4}，其余三字节为 0。
    data.len() >= 32 && matches!(data[0], 1..=4) && data[1] == 0 && data[2] == 0 && data[3] == 0
}

/// 返回值 = 这条报文是否被喂进了 str0m（DTLS/SCTP）。
///
/// 调用方（事件循环的批量入站分支）据此决定要不要立刻排空输出：
/// QUIC/WireGuard/STUN 报文不经过 dimpl，无需为它们付 `flush_transmit` 的开销。
fn drive_tagged_udp(
    sessions: &mut SessionManager,
    wireguard: Option<&client::wireguard::runtime::WireGuardRuntime>,
    packet: TaggedUdpInbound,
) -> bool {
    let TaggedUdpInbound { peer_id, inner } = packet;
    // QUIC 数据面复用 ICE 路径：按 QUIC 固定位（首字节 0x40）解复用，
    if inner.data.first().is_some_and(|byte| byte & 0x40 != 0) {
        if let Some(socket) = sessions
            .get(&peer_id)
            .and_then(|session| session.quic_socket.clone())
        {
            socket.deliver(inner.data, inner.from);
            return false;
        }
    }
    // WireGuard 专用传输：原始 UDP 包（WG 类型字节）直接投给 gotatun。
    if looks_like_wireguard(&inner.data)
        && wireguard.is_some_and(|wg| wg.deliver_wg(inner.from, &inner.data))
    {
        return false;
    }
    if let Some((owner, base, public)) = sessions.accept_stun_response(inner.from, &inner.data) {
        sessions.register_srflx(&owner, base, public);
        return false;
    }
    match sessions.get_mut(&peer_id) {
        Some(session) => {
            session.handle_input(&inner.data, inner.from, inner.destination);
            true
        }
        None => {
            debug!(peer = %peer_id, "会话已不存在，丢弃入站 UDP 报文");
            false
        }
    }
}

/// 每喂进 str0m 这么多条报文就排空一次输出。
///
/// dimpl 的 DTLS 解密接收队列只有 **30 条**（`max_queue_rx`）：批量喂包后
/// 迟迟不 `poll_output` 会让它溢出并**丢弃记录**（日志
/// `Receive queue full (max 30)`），SCTP 于是把丢包当拥塞，快速重传 +
/// cwnd 塌缩，发布/RDP 文件等大流量会卡在几百 KB/s。8 条远低于 30，
/// 且排空时不再接收新输入，队列长度有上界。
pub const INBOUND_FLUSH_EVERY: usize = 8;

/// 排空本轮已经喂过 str0m 的 Peer 的输出（发送 SACK/重传，并把解密后的
/// DataChannel 数据派发出去）。`fed` 会被清空。
async fn flush_fed_sessions(sessions: &mut SessionManager, fed: &mut Vec<String>) {
    if fed.is_empty() {
        return;
    }
    for peer in fed.iter() {
        if let Some(session) = sessions.get_mut(peer) {
            session.flush_transmit().await;
        }
    }
    fed.clear();
}

/// 失效会话的处理方式：决定刷新轮次里对该 Peer 的 WebRTC 会话该做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleSessionAction {
    /// 不重建、不移除（对端离线，保留会话待其上线）。
    Keep,
    /// 销毁重建会话（对端在线但链路僵死）。
    Rebuild,
    /// TURN 分配已失效：移除会话。
    DropRelay,
    /// 用户主动断开：移除会话。
    DropForced,
}

/// 失效会话决策（纯函数，便于穷举测试）。
///
/// 关键约束：**对端离线时绝不能重建**。历史 bug 会把离线 Peer 的会话在
/// 每个刷新周期（5 秒）销毁重建一次，日志刷屏且持续分配 TURN/STUN。
fn stale_session_action(
    relay_lost: bool,
    forced: bool,
    peer_gone: bool,
    link_dead: bool,
) -> StaleSessionAction {
    if relay_lost {
        return StaleSessionAction::DropRelay;
    }
    if forced {
        return StaleSessionAction::DropForced;
    }
    if !peer_gone && link_dead {
        return StaleSessionAction::Rebuild;
    }
    StaleSessionAction::Keep
}

/// 把**所有**会话销毁重建（各自沿用原角色），供信令断线重连后清空
fn rebuild_all_sessions(sessions: &mut SessionManager, env: &SessionEnv) -> Result<()> {
    // TURN 控制连接已死的会话不能重建：分配已被服务器释放，必须移除后
    let relay_lost: Vec<String> = sessions
        .iter()
        .filter(|(_, session)| session.turn_relay_lost())
        .map(|(peer, _)| peer.clone())
        .collect();
    for peer in relay_lost {
        sessions.remove(&peer);
        warn!(%peer, "信令断线重建：TURN 控制连接已断开，丢弃会话以便重新分配中继");
    }
    for (peer, session) in sessions.iter_mut() {
        let is_initiator = session.is_initiator;
        session.rebuild(env, is_initiator, None)?;
        debug!(peer = %peer, "信令断线重建会话");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OfferCollisionAction {
    /// 本端没有待答 Offer，按普通的新 Offer 处理。
    None,
    /// 双方同时发起 Offer：保留本端 Offer，忽略对端的 Offer。
    KeepLocal,
    /// 双方同时发起 Offer：撤销本端 Offer，接受对端 Offer 并成为应答方。
    YieldToRemote,
}

/// 用 peer_id 的稳定全序消解 Offer 冲突（glare）。
///
/// 双方同时发起 Offer 时，较小 peer_id 一方保留发起方身份；较大一方撤销
/// 当前本端 Offer 并按对端 Offer 重建为应答方。旧代码保留各自的发起方身份，
/// 导致双方都会收到“Mid in answer is not in offer”，ICE 永远不连通。
fn offer_collision_action(
    local_peer: &str,
    remote_peer: &str,
    offer_pending: bool,
) -> OfferCollisionAction {
    if !offer_pending {
        return OfferCollisionAction::None;
    }
    if local_peer <= remote_peer {
        OfferCollisionAction::KeepLocal
    } else {
        OfferCollisionAction::YieldToRemote
    }
}

/// 向所有尚未建链的目标补建会话并发送 Offer。会话已建链或已发过 Offer
#[allow(clippy::too_many_arguments)]
pub async fn offer_to_all_online_targets(
    host: &SessionHost,
    sessions: &mut SessionManager,
    udp_registry: &mut SessionUdpRegistry,
    udp_in_rx: &mut mpsc::Receiver<TaggedUdpInbound>,
    offers_sent: &mut HashSet<String>,
    ws: &mut SignalSocket,
    peer_id: &str,
    targets: &[String],
    // QUIC 编排者。非 None 时随 Offer 一起通告本端的 QUIC 端口与指纹。
    quic_hub: Option<&std::sync::Arc<client::quic::hub::QuicHub>>,
) -> Result<()> {
    for target in targets {
        if sessions
            .get(target)
            .is_some_and(|session| session.session_started())
            || offers_sent.contains(target)
        {
            continue;
        }
        host.ensure(
            sessions,
            udp_registry,
            udp_in_rx,
            target,
            // 本端主动补发 Offer：会话不存在时按发起方预建 "proxy" 通道；
            true,
            // 发起方尚未拿到对端候选，走自动/配置 local_ip。
            None,
        )
        .await?;
        let session = sessions.get_mut(target).expect("会话已建");
        if !session.is_initiator {
            // 该会话当前是被动角色（预建的是 udp-proxy），主动发 Offer 得先
            if let Err(error) = session.rtc.create_data_channel("proxy") {
                warn!(%error, target = %target, "无法补建代理 DataChannel");
                continue;
            }
            session.is_initiator = true;
        }
        // 角色切换：被动会话创建时没有分配 TURN；现在要主动发 Offer，
        // 必须先拿到自己的 Relay 候选者，否则 relay-only 下没有可通告地址。
        if session.turn_client.is_none() && !host.env.relays.is_empty() {
            let turn_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
            if let Some(client) =
                connect_first_working(&host.env.relays, turn_bind, TURN_ALLOCATE_TIMEOUT).await
            {
                host.install_turn_client(session, target, client);
            }
        }
        let offer = match session.rtc.create_offer() {
            Ok(offer) => offer,
            Err(error) => {
                warn!(%error, target = %target, "无法创建补发用的 SDP Offer");
                continue;
            }
        };
        session.offer_pending = true;
        info!(%peer_id, target = %target, "目标已上线，补建通道并发送 SDP Offer");
        send_signal(
            ws,
            &SignalMessage::SdpOffer {
                from: peer_id.to_owned(),
                to: target.clone(),
                offer,
                public_ip: crate::signal::public_ip(),
            },
        )
        .await?;
        offers_sent.insert(target.clone());

        // 随 Offer 一并通告 QUIC 的连接参数。
        advertise_quic_params(ws, peer_id, target, quic_hub.as_deref()).await?;
    }
    Ok(())
}

/// 向 `target` 通告本端的 QUIC **证书指纹**。
async fn advertise_quic_params(
    ws: &mut SignalSocket,
    peer_id: &str,
    target: &str,
    hub: Option<&std::sync::Arc<client::quic::hub::QuicHub>>,
) -> Result<()> {
    let Some(hub) = hub.as_deref() else {
        return Ok(());
    };
    // **端口字段已作废**：QUIC 数据面复用 ICE 路径，不再占用独立端口。
    send_signal(
        ws,
        &SignalMessage::QuicHello {
            from: peer_id.to_owned(),
            to: target.to_owned(),
            port: 0,
            fingerprint: hub.fingerprint().to_owned(),
            control: true,
            datagram: true,
        },
    )
    .await?;
    info!(
        %peer_id,
        %target,
        "已通告 QUIC 证书指纹（数据面复用 ICE 路径）"
    );
    Ok(())
}

/// 为 `peer` 补发尚未在**当前会话代次**建立的访问连接请求（通道刚打开、
#[allow(clippy::too_many_arguments)]
async fn send_pending_connect_requests(
    peer: &str,
    generation: u64,
    service_manager: &ServiceManager,
    proxy_out_tx: &LoopOutbox,
    access_candidates: &[client::storage::AccessService],
    access_routes: &HashMap<i64, String>,
    access_listeners: &HashMap<i64, AccessListenerHandle>,
    action: &str,
) {
    for access in access_candidates {
        let Some(target_peer) = access_routes.get(&access.id) else {
            continue;
        };
        if target_peer.as_str() != peer {
            continue;
        }
        // 已在当前会话建立入口、且仍处于建链/已连接的跳过。
        let already_active =
            access.state == service_state::CONNECTING || access.state == service_state::CONNECTED;
        if already_active
            && access_listeners
                .get(&access.id)
                .is_some_and(|handle| handle.generation == generation)
        {
            continue;
        }
        let frame = RoutedFrame {
            target: RouteTarget::Peer(peer.to_owned()),
            frame: ProxyFrame::ConnectRequest {
                service_id: access.passive_service_id.clone(),
                password: access.password.clone(),
            },
        };
        if !proxy_out_tx.send(frame) {
            warn!("代理出站通道已关闭，访问连接请求未送达");
            return;
        }
        service_manager
            .mark_access_connecting(access.id, Some(target_peer.clone()))
            .await;
        info!(
            row_id = access.id,
            service_id = %access.passive_service_id,
            peer = %target_peer,
            "{}",
            action
        );
    }
}

/// 处理一条经 TURN 中继回来的报文：QUIC / WireGuard 原始 UDP / DTLS-SCTP
/// 三类载荷分流到对应会话或组网运行时。
fn route_turn_inbound(
    sessions: &mut SessionManager,
    wireguard: &client::wireguard::runtime::WireGuardRuntime,
    peer: String,
    packet: client::turn::TurnPacket,
) -> bool {
    // QUIC-over-TURN：同一份 TURN 分配上，QUIC 报文与
    let looks_quic = packet.data.first().is_some_and(|byte| byte & 0x40 != 0);
    if looks_quic {
        // QUIC 数据面复用 ICE 路径：中继报文交给该会话的
        if let Some(socket) = sessions
            .get(&peer)
            .and_then(|session| session.quic_socket.clone())
        {
            socket.deliver(packet.data, packet.peer_addr);
            return false;
        }
    }
    if looks_like_wireguard(&packet.data) && wireguard.deliver_wg(packet.peer_addr, &packet.data) {
        return false;
    }
    match sessions.get_mut(&peer) {
        Some(session) => {
            session.handle_turn_input(&packet.data, packet.peer_addr);
            true
        }
        None => {
            warn!(peer = %peer, "TURN 入站报文所属会话已不存在");
            false
        }
    }
}

/// 一帧共享桥接产出的代理帧按路由目标分发到对应会话的代理通道（通道
fn route_routed_frame(
    sessions: &mut SessionManager,
    owner: &mut HashMap<String, String>,
    service: &mut HashMap<String, String>,
    dropped_unknown: &mut HashMap<String, u64>,
    routed: RoutedFrame,
) {
    let RoutedFrame { target, frame } = routed;
    match target {
        RouteTarget::Peer(peer) => {
            // 出站 OpenSession：监听器知道自己服务哪个 Peer，据此登记归属；
            // 被动访问会话还携带 service_id，把它与归属一并记账，供对端
            // CloseSession 回程时把本端访问行重置、触发重新握手。
            match &frame {
                ProxyFrame::OpenSession {
                    session_id,
                    service_id,
                    ..
                } => {
                    owner.insert(session_id.clone(), peer.clone());
                    match service_id {
                        Some(service_id) => {
                            service.insert(session_id.clone(), service_id.clone());
                        }
                        None => {
                            service.remove(session_id);
                        }
                    }
                }
                ProxyFrame::CloseSession { session_id } => {
                    owner.remove(session_id);
                    service.remove(session_id);
                }
                _ => {}
            }
            enqueue_frame(sessions, &peer, frame);
        }
        RouteTarget::BySession => {
            let Some(session_id) = frame.session_id().map(str::to_owned) else {
                warn!("无会话标识的代理帧无法按会话路由，已丢弃");
                return;
            };
            match owner.get(&session_id).cloned() {
                Some(peer) => {
                    if matches!(frame, ProxyFrame::CloseSession { .. }) {
                        owner.remove(&session_id);
                        service.remove(&session_id);
                    }
                    enqueue_frame(sessions, &peer, frame);
                }
                None => {
                    // 会话已关闭，但本端泵可能还握着几帧（关闭信号与停止之间
                    if dropped_unknown.len() > 4096 {
                        dropped_unknown.clear();
                    }
                    let count = dropped_unknown.entry(session_id.clone()).or_insert(0);
                    *count += 1;
                    if *count == 1 {
                        warn!(
                            %session_id,
                            "代理帧无归属会话（已关闭）：后续同类帧静默丢弃，不再逐帧告警"
                        );
                    } else if *count % 4096 == 0 {
                        debug!(%session_id, dropped = *count, "无归属会话的代理帧仍在到达");
                    }
                }
            }
        }
        RouteTarget::Broadcast => {
            // 端点自述：只送给代理通道已打开的会话；一条都没有时丢弃
            let peers: Vec<String> = sessions
                .iter()
                .filter(|(_, session)| session.quic.is_some() || session.proxy_channel_open)
                .map(|(peer, _)| peer.clone())
                .collect();
            if peers.is_empty() {
                debug!("无已打开的代理通道，广播帧已丢弃");
                return;
            }
            for peer in peers {
                enqueue_frame(sessions, &peer, frame.clone());
            }
        }
    }
}

/// 把一帧送进 `peer` 会话的**待发队列**；真正的推送统一由
fn enqueue_frame(sessions: &mut SessionManager, peer: &str, frame: ProxyFrame) {
    let Some(session) = sessions.get_mut(peer) else {
        debug!(peer = %peer, "目标会话尚不存在，出站代理帧已丢弃");
        return;
    };
    // `queue_pending_proxy` 内部会按 MTU 切分：8KB 的 Data 不能整块进 SCTP，
    session.queue_pending_proxy(frame);
}

/// 一帧 UDP 报文的路由：多会话 UDP 通道。
fn route_routed_udp(
    sessions: &mut SessionManager,
    owner: &mut HashMap<u64, String>,
    routed: RoutedUdp,
) {
    let RoutedUdp { target, packet } = routed;
    match target {
        RouteTarget::Peer(peer) => enqueue_udp_frame(sessions, &peer, packet),
        RouteTarget::BySession => {
            let session_id = packet.session_id;
            match owner.get(&session_id).cloned() {
                Some(peer) => enqueue_udp_frame(sessions, &peer, packet),
                None => warn!(session_id, "UDP 帧无归属会话，已丢弃"),
            }
        }
        // UDP 报文无广播语义。
        RouteTarget::Broadcast => debug!("UDP 报文不支持广播，已丢弃"),
    }
}

/// 把一帧 UDP 报文送进 `peer` 会话的 UDP 通道；通道未打开时进待发队列，
async fn dispatch_quic_datagram(
    sender: &str,
    bytes: &[u8],
    udp_session_owner: &mut HashMap<u64, String>,
    udp_proxy_target: &UdpProxyTarget,
    udp_proxy_listeners: &[Arc<UdpProxyListener>],
) {
    let Some(packet) = client::udp_proxy::decode_udp_datagram(bytes) else {
        debug!(peer = %sender, len = bytes.len(), "忽略无法解析的 QUIC DATAGRAM");
        return;
    };
    let session_id = packet.session_id;
    if packet.target_port != 0 {
        udp_session_owner.insert(session_id, sender.to_owned());
        if let Err(error) = udp_proxy_target.handle_datagram(packet).await {
            warn!(%error, "无法转发 QUIC DATAGRAM");
        }
        return;
    }
    let mut listener_index = None;
    for (index, listener) in udp_proxy_listeners.iter().enumerate() {
        let serves_peer = matches!(
            listener.route(),
            RouteTarget::Peer(peer) if peer == sender
        );
        if serves_peer && listener.has_session(session_id).await {
            listener_index = Some(index);
            break;
        }
    }
    match listener_index {
        Some(index) => {
            if let Err(error) = udp_proxy_listeners[index].handle_datagram(packet).await {
                warn!(%error, "无法回写 QUIC DATAGRAM 响应");
            }
        }
        None => {
            udp_session_owner.insert(session_id, sender.to_owned());
            if let Err(error) = udp_proxy_target.handle_datagram(packet).await {
                warn!(%error, "无法转发 QUIC DATAGRAM");
            }
        }
    }
}

fn enqueue_udp_frame(sessions: &mut SessionManager, peer: &str, packet: UdpPacketHeader) {
    let Some(session) = sessions.get_mut(peer) else {
        debug!(peer = %peer, "目标会话尚不存在，出站 UDP 报文已丢弃");
        return;
    };
    // **Phase 3：优先 QUIC DATAGRAM。**
    if let Some(quic) = session.quic.as_ref() {
        if quic.datagram_ok() {
            if let Some(bytes) = client::udp_proxy::encode_udp_datagram(&packet) {
                let max = quic.max_datagram_size().unwrap_or(0);
                if bytes.len() <= max {
                    match quic.send_datagram(&bytes) {
                        Ok(()) => {
                            session.udp_datagram_sent += 1;
                            return;
                        }
                        Err(client::quic::transport::QuicDatagramError::Unsupported) => {}
                        Err(error) => {
                            // 缓冲满/连接断开：UDP 语义就是丢，不排队。
                            session.udp_datagram_dropped += 1;
                            debug!(%peer, %error, "QUIC DATAGRAM 发送失败，已丢弃");
                            return;
                        }
                    }
                } else {
                    // 超过当前路径 MTU：回退到 DataChannel，宁可慢也不丢。
                    session.udp_datagram_oversize += 1;
                }
            }
        }
    }
    let encoded_early = serde_json::to_vec(&packet).unwrap_or_default();
    if !session.udp_channel_open {
        session
            .pending_udp_frames
            .push_back(client::session::PendingFrame {
                bytes: encoded_early,
                sent: 0,
                bulk: false,
                session_id: None,
                is_close: false,
            });
        return;
    }
    let Some(id) = session.udp_channel_id else {
        session.udp_channel_open = false;
        session
            .pending_udp_frames
            .push_back(client::session::PendingFrame {
                bytes: encoded_early,
                sent: 0,
                bulk: false,
                session_id: None,
                is_close: false,
            });
        return;
    };
    match serde_json::to_vec(&packet) {
        Ok(encoded) => match session.rtc.send_data(id, &encoded, 0, usize::MAX) {
            Ok(client::engine::SendOutcome::Sent) => {}
            Ok(client::engine::SendOutcome::Blocked { written }) => {
                // 报文必须整条送达；真遇到写不完就记断点续传。
                debug!(
                    %peer,
                    written,
                    queued = session.pending_udp_frames.len(),
                    "UDP DataChannel 需断点续传"
                );
                session
                    .pending_udp_frames
                    .push_back(client::session::PendingFrame {
                        bytes: encoded,
                        sent: written,
                        bulk: true,
                        session_id: None,
                        is_close: false,
                    });
            }
            Err(error) => {
                warn!(%error, %peer, "UDP DataChannel 已断，丢弃待发报文");
                session.udp_channel_open = false;
                session.pending_udp_frames.clear();
            }
        },
        Err(error) => warn!(%error, "UDP 报文序列化失败"),
    }
}

/// 处理远端 SDP Offer：接受并回送 Answer。
async fn accept_remote_offer(
    rtc: &mut RtcEngine,
    ws: &mut SignalSocket,
    peer_id: &str,
    from: &str,
    offer: &str,
    quic_hub: Option<&std::sync::Arc<client::quic::hub::QuicHub>>,
) -> Result<()> {
    match rtc.accept_offer(offer) {
        Ok(answer) => {
            send_signal(
                ws,
                &SignalMessage::SdpAnswer {
                    from: peer_id.to_owned(),
                    to: from.to_owned(),
                    answer,
                    public_ip: crate::signal::public_ip(),
                },
            )
            .await
            .inspect_err(|error| {
                warn!(%error, %peer_id, %from, "发送 SDP Answer 失败");
            })?;
            // Answerer 同样要通告 QUIC 参数。只挂在 Offer 上会让本端的
            advertise_quic_params(ws, peer_id, from, quic_hub).await?;
            Ok(())
        }
        Err(error) => {
            warn!(%error, "无法处理远端 SDP Offer");
            Ok(())
        }
    }
}

/// str0m 的 `ChannelId` 只实现了 Debug（形如 `ChannelId(0)`），日志里要的
pub fn channel_id_label(id: impl std::fmt::Debug) -> String {
    let raw = format!("{id:?}");
    raw.strip_prefix("ChannelId(")
        .and_then(|rest| rest.strip_suffix(')'))
        .map(ToOwned::to_owned)
        .unwrap_or(raw)
}

/// 首轮 STUN 收集的等待上限：Binding 请求一发即等，直到超时。
const STUN_FIRST_ROUND_TIMEOUT: Duration = Duration::from_millis(1200);

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：TURN 入站批量必须给 dimpl 的 DTLS 接收队列留出余量。
    ///
    /// dimpl 0.7.5 的 `max_queue_rx` 默认是 30，且 `str0m-wincrypto` 没暴露
    /// 配置入口。一次喂超过上限会在 `handle_input` 里丢包，中继大文件因此
    /// 只跑到 0.6 MB/s 并在 30s 后截断。
    #[test]
    fn turn_inbound_batch_fits_dtls_rx_queue() {
        const DIMPL_MAX_QUEUE_RX: usize = 30;
        assert!(
            TURN_INBOUND_BATCH > 1,
            "批量必须 >1，否则回到每轮 1 包的吞吐瓶颈"
        );
        assert!(
            TURN_INBOUND_BATCH < DIMPL_MAX_QUEUE_RX,
            "TURN 入站批量 {} 必须小于 dimpl DTLS 接收队列上限 {}",
            TURN_INBOUND_BATCH,
            DIMPL_MAX_QUEUE_RX
        );
    }

    /// 回归（中继发布/RDP 大流量卡在几百 KB/s，服务端日志刷屏
    /// `Receive queue full (max 30)`）：批量入站必须**边喂边排空**，
    /// 而不是把一整批（最多 64/16 条）都塞进 dimpl 之后才 poll_output。
    #[test]
    fn inbound_batches_flush_outputs_before_dtls_queue_overflows() {
        const DIMPL_MAX_QUEUE_RX: usize = 30;
        assert!(INBOUND_FLUSH_EVERY > 0);
        assert!(
            INBOUND_FLUSH_EVERY < DIMPL_MAX_QUEUE_RX,
            "排空间隔 {} 必须小于 dimpl DTLS 接收队列上限 {}",
            INBOUND_FLUSH_EVERY,
            DIMPL_MAX_QUEUE_RX
        );
        // 批内至少有一次排空；否则这条路径又退化成“整批后才排空”。
        assert!(INBOUND_FLUSH_EVERY <= UDP_INBOUND_BATCH);
        assert!(INBOUND_FLUSH_EVERY <= TURN_INBOUND_BATCH);
    }

    #[test]
    fn stage_names_are_stable_for_logs() {
        assert_eq!(stage_name(STAGE_FEED), "flush_pending_proxy(喂待发队列)");
        assert_eq!(stage_name(STAGE_SELECT), "select!(等事件)");
        assert_eq!(stage_name(0), "idle");
        assert_eq!(stage_name(255), "idle");
    }

    /// WireGuard 握手包只有 type(1..=4) + 三个零字节；同一入口还混着
    #[test]
    fn wireguard_detection_distinguishes_other_protocols() {
        for kind in 1..=4u8 {
            let mut packet = vec![0u8; 32];
            packet[0] = kind;
            assert!(
                looks_like_wireguard(&packet),
                "type {kind} 应识别为 WireGuard"
            );
        }
        assert!(!looks_like_wireguard(&[1, 0, 0]), "过短的包不能识别");
        let mut stun = vec![0u8; 32];
        stun[1] = 0x01;
        assert!(
            !looks_like_wireguard(&stun),
            "STUN Binding 不能被当成 WireGuard"
        );
        let mut quic = vec![0u8; 32];
        quic[0] = 0x40;
        assert!(!looks_like_wireguard(&quic), "QUIC 不能被当成 WireGuard");
    }

    #[test]
    fn channel_id_label_strips_debug_wrapper() {
        struct FakeChannel(u32);
        impl std::fmt::Debug for FakeChannel {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "ChannelId({})", self.0)
            }
        }
        assert_eq!(channel_id_label(FakeChannel(3)), "3");
        assert_eq!(channel_id_label(7u32), "7");
    }

    /// 出站 `OpenSession` 携带的 service_id 必须记入 `tcp_session_service`，
    /// 并在出站 `CloseSession` 时清除。访客侧正是靠这张表把对端回程的
    /// CloseSession 映射回本地的访问行、触发代次过期的重新握手。
    #[test]
    fn outbound_open_session_records_service_id_for_close_recycle() {
        let mut sessions = SessionManager::new();
        let mut owner = HashMap::new();
        let mut service = HashMap::new();
        let mut dropped = HashMap::new();

        route_routed_frame(
            &mut sessions,
            &mut owner,
            &mut service,
            &mut dropped,
            RoutedFrame {
                target: RouteTarget::Peer("peer_a".into()),
                frame: ProxyFrame::OpenSession {
                    session_id: "s1".into(),
                    target_port: 39001,
                    service_id: Some("svc-1".into()),
                },
            },
        );
        assert_eq!(owner.get("s1").map(String::as_str), Some("peer_a"));
        assert_eq!(service.get("s1").map(String::as_str), Some("svc-1"));

        route_routed_frame(
            &mut sessions,
            &mut owner,
            &mut service,
            &mut dropped,
            RoutedFrame {
                target: RouteTarget::Peer("peer_a".into()),
                frame: ProxyFrame::CloseSession {
                    session_id: "s1".into(),
                },
            },
        );
        assert!(
            !owner.contains_key("s1"),
            "出站 CloseSession 后归属必须清除"
        );
        assert!(
            !service.contains_key("s1"),
            "出站 CloseSession 后 service 归属必须清除"
        );

        // 发布链路（service_id = None）不应留下 service 归属。
        route_routed_frame(
            &mut sessions,
            &mut owner,
            &mut service,
            &mut dropped,
            RoutedFrame {
                target: RouteTarget::Peer("peer_a".into()),
                frame: ProxyFrame::OpenSession {
                    session_id: "s2".into(),
                    target_port: 8080,
                    service_id: None,
                },
            },
        );
        assert_eq!(owner.get("s2").map(String::as_str), Some("peer_a"));
        assert!(
            !service.contains_key("s2"),
            "无 service_id 的发布会话不得记账"
        );
    }

    /// 回归：信令半开连接必须能在数秒~数十秒内被客户端发现；超时既要覆盖
    /// 至少两个丢失的 Ping/Pong 周期，又要早于服务端 120s 空闲回收。
    #[test]
    fn signaling_liveness_timeout_fits_between_ping_cycles_and_server_idle() {
        assert!(SIGNAL_DEAD_AFTER > SIGNAL_PING_INTERVAL * 2);
        assert!(SIGNAL_DEAD_AFTER < Duration::from_secs(120));
        // 明确钉住数值，避免将来只改 Ping 间隔时把断网检测拖到数分钟。
        assert_eq!(SIGNAL_PING_INTERVAL, Duration::from_secs(30));
        assert_eq!(SIGNAL_DEAD_AFTER, Duration::from_secs(75));
    }

    /// 回归：对端离线时后续每轮刷新都触发“会话已失效，销毁重建”并刷屏。
    /// 离线会话必须保留，等对端重新上线后才允许因链路僵死重建一次。
    #[test]
    fn offline_peer_session_is_kept_not_rebuilt() {
        use StaleSessionAction::*;
        assert_eq!(stale_session_action(false, false, true, true), Keep);
        assert_eq!(stale_session_action(false, false, true, false), Keep);
        // 对端在线 + 链路僵死 → 重建。
        assert_eq!(stale_session_action(false, false, false, true), Rebuild);
        // 在线且仍在推进 → 不动。
        assert_eq!(stale_session_action(false, false, false, false), Keep);
        // TURN 失效 / 用户断开优先于其他条件。
        assert_eq!(stale_session_action(true, true, true, true), DropRelay);
        assert_eq!(stale_session_action(false, true, true, true), DropForced);
        // 穷举：只要对端离线，任何组合都不得选择 Rebuild。
        for relay_lost in [false, true] {
            for forced in [false, true] {
                for link_dead in [false, true] {
                    assert_ne!(
                        stale_session_action(relay_lost, forced, true, link_dead),
                        Rebuild,
                        "对端离线不得重建（relay_lost={relay_lost} forced={forced} link_dead={link_dead}）"
                    );
                }
            }
        }
    }

    /// 回归：两端同时上线并各自发 Offer 时，必须由稳定全序选出唯一的发起方；
    /// 否则双方保留发起方身份，交叉 Answer 与当前 Offer 不匹配
    /// （`Mid in answer is not in offer`），ICE 永远无法完成。
    #[test]
    fn offer_collision_prefers_smaller_peer_id_as_initiator() {
        use OfferCollisionAction::*;
        assert_eq!(offer_collision_action("a20001", "a20012", true), KeepLocal);
        assert_eq!(
            offer_collision_action("a20012", "a20001", true),
            YieldToRemote
        );
        assert_eq!(offer_collision_action("a20012", "a20001", false), None);

        let peers = ["a20001", "a20012", "a20098", "a29999", "a30000"];
        for local in peers {
            for remote in peers {
                if local == remote {
                    continue;
                }
                let mine = offer_collision_action(local, remote, true);
                let theirs = offer_collision_action(remote, local, true);
                assert_ne!(mine, None);
                assert!(
                    (mine == KeepLocal && theirs == YieldToRemote)
                        || (mine == YieldToRemote && theirs == KeepLocal),
                    "Offer 冲突必须恰好有一方保留发起方：local={local} remote={remote} mine={mine:?} theirs={theirs:?}"
                );
            }
        }
    }
}
