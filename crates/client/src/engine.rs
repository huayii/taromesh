//! Sans-I/O WebRTC 引擎。UDP 收发、STUN 发现与 TURN 分配由外层 Tokio 驱动负责。

use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    time::Instant,
};

use anyhow::{bail, Context, Result};
use common::{RelayServer, StunServer};
use str0m::{
    change::SdpPendingOffer,
    channel::{ChannelConfig, ChannelData, ChannelId, Reliability},
    net::{Protocol, Receive, Transmit},
    Candidate, CandidateKind, Event, Input, Output, Reason, Rtc, RtcConfig,
};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// str0m 统计采样间隔。PeerStats::peer_bytes_tx 是**真正经 DTLS 发出**的
pub const STATS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// str0m 侧的 SCTP 发送缓冲上限（**association 级**，所有流共享）。
pub const SCTP_MAX_BUFFERED_AMOUNT: usize = 128 * 1024;

/// 构建 `RtcConfig` 的**唯一**入口。
pub fn rtc_config() -> RtcConfig {
    RtcConfig::new()
        .set_ice_lite(false)
        // 打开 str0m 的统计事件：这是**唯一**能看到 SCTP 真实发送量的公开
        .set_sctp_max_buffered_amount(SCTP_MAX_BUFFERED_AMOUNT)
}

/// 时间兜底的喂时钟节拍。`poll_transmit` 即使拿不到任何 deadline，也保证
pub const CLOCK_FEED_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// DTLS+SRTP+UDP+IP 的每包固定开销相对 payload 的比例（57/1024 ≈ 5.6%，
const WIRE_OVERHEAD_RATIO: f64 = 0.06;

/// 连续多少毫秒没有任何线上进展就判定「测不出来」。
pub const WIRE_IDLE_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// 线上字节 → SCTP payload 字节的折算（去掉每包固定开销）。
fn payload_of_wire(wire: u64) -> u64 {
    (wire as f64 / (1.0 + WIRE_OVERHEAD_RATIO)) as u64
}
/// 在途字节计量器：`bufferedAmount` 的等价物。独立成类型以便单测覆盖。
#[derive(Debug, Clone)]
pub struct WireMeter {
    /// 在途 payload 字节：已交给 SCTP、尚未在网线上观察到发出。
    inflight: u64,
    /// 最近一次拿到的 `PeerStats::peer_bytes_tx`（原始 DTLS 线上字节）。
    latest: Option<u64>,
    /// 已扣减过的 `peer_bytes_tx` 基线，算增量用。
    baseline: u64,
    /// 上一次 [`Self::observe`] 的时刻（挂钟，与 PeerStats 无关）。
    last: Instant,
    /// 连续无线上进展的起点；有进展时归零到 `now`。
    quiet_since: Instant,
    /// 最近一次**收到新采样**的时刻。与 [`Self::quiet_since`] 严格区分：
    last_sample_at: Instant,
}

/// 采样断流判定阈值 = [`STATS_INTERVAL`] × 该倍数。
pub const SAMPLE_STALE_MULTIPLIER: u32 = 2;

/// [`Self::observe`] 认为「PeerStats 真的断流了」的最长静默时长。
pub const SAMPLE_STALE: std::time::Duration = std::time::Duration::from_millis(
    STATS_INTERVAL.as_millis() as u64 * SAMPLE_STALE_MULTIPLIER as u64,
);

impl WireMeter {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            inflight: 0,
            latest: None,
            baseline: 0,
            last: now,
            quiet_since: now,
            last_sample_at: now,
        }
    }

    /// 本次交给了 str0m `bytes` 字节（尚未上网）。
    pub fn fed(&mut self, bytes: u64) {
        self.inflight = self.inflight.saturating_add(bytes);
    }

    /// 记录一次 `PeerStats::peer_bytes_tx` 采样。
    pub fn feed(&mut self, wire: u64) {
        let now = Instant::now();
        if self.latest != Some(wire) {
            self.last_sample_at = now;
        }
        self.latest = Some(wire);
    }

    /// 按挂钟结算一次。由冲刷路径每拍调用，与有没有 PeerStats 无关。
    pub fn observe(&mut self, now: Instant) {
        if now.saturating_duration_since(self.last).is_zero() {
            return;
        }
        // 先看有没有新采样带来真实进展——这是正常路径，按增量精确扣减。
        if let Some(wire) = self.latest {
            let delta = wire.saturating_sub(self.baseline);
            if delta > 0 {
                self.baseline = wire;
                let drained = payload_of_wire(delta);
                self.inflight = self.inflight.saturating_sub(drained);
                self.quiet_since = now;
                self.last = now;
                return;
            }
        }
        // 到这里说明「本次没有新采样」。接下来必须区分两种完全不同的情况：
        let since_sample = now.saturating_duration_since(self.last_sample_at);
        if since_sample < SAMPLE_STALE {
            // 情况 A：**什么都不做**，在途量保持上次结算的值。
            self.last = now;
            return;
        }
        // 情况 B：超出采样间隔仍未收到新统计，判定 PeerStats 断流。
        let overdue = since_sample - SAMPLE_STALE;
        if overdue >= WIRE_IDLE_GRACE {
            // 硬清零：断流已久，在途量是「幽灵字节」，留着只会让闸门永远关着。
            self.inflight = 0;
            self.quiet_since = now;
            self.last = now;
            return;
        }
        let grace = WIRE_IDLE_GRACE.as_secs_f64();
        let factor = 1.0 - overdue.as_secs_f64() / grace;
        self.inflight = (self.inflight as f64 * factor) as u64;
        self.quiet_since = now;
        self.last = now;
    }

    /// 当前在途字节。
    pub fn inflight(&self) -> u64 {
        self.inflight
    }

    /// 距离线上最后一次真正推进过去了多久；`None` = 从未推进过。
    pub fn last_progress(&self) -> Option<Instant> {
        (self.quiet_since != self.last).then_some(self.quiet_since)
    }
}

impl Default for WireMeter {
    fn default() -> Self {
        Self::new()
    }
}
/// 强制中继模式（环境变量 `TAROMESH_RELAY_ONLY=1`）：进程级开关，进程内恒定。
pub fn relay_only() -> bool {
    static RELAY_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RELAY_ONLY.get_or_init(|| matches!(std::env::var("TAROMESH_RELAY_ONLY").as_deref(), Ok("1")))
}

/// 管理单个 Peer 的 ICE/DTLS/SCTP 状态，不创建或持有网络 socket。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedChannel {
    pub id: ChannelId,
    pub label: String,
    pub is_udp: bool,
}

/// 激活路径某一端端点的候选者类型（归一化 str0m 的 `CandidateKind`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    /// 局域网/本机直连地址。
    Host,
    /// STUN 公网映射地址。
    Srflx,
    /// TURN 服务器分配的中继地址。
    Relay,
    /// 未知（如 peer-reflexive 候选者未随信令通告）。
    Unknown,
}

impl std::fmt::Display for EndpointKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            EndpointKind::Host => "host",
            EndpointKind::Srflx => "srflx",
            EndpointKind::Relay => "relay",
            EndpointKind::Unknown => "unknown",
        };
        f.write_str(text)
    }
}

/// 当前承载应用数据的激活路径（= ICE 选中的候选者对）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivePath {
    /// 本端实际收发报文的地址（本地 socket 或 Relay 分配地址）。
    pub local: SocketAddr,
    pub local_kind: EndpointKind,
    /// 对端地址（对端 Host/Srflx/Relay 候选者）。
    pub remote: SocketAddr,
    pub remote_kind: EndpointKind,
}

impl ActivePath {
    /// 传输模式：任一端是 Relay 即走 TURN 中继；Host/Srflx 都是点对点直连。
    pub fn mode(&self) -> &'static str {
        if self.local_kind == EndpointKind::Relay || self.remote_kind == EndpointKind::Relay {
            "[TURN RELAY]"
        } else {
            "[P2P DIRECT]"
        }
    }
}

/// 激活路径的**稳定期**：新路径必须持续存在这么久才被采纳。
///
/// 数据面每个报文都会触发一次选路记录，而 ICE 探测/第三方 UDP 杂包（宿主机
/// NAT、同网段其它进程）也会被当成「对端换了地址」。没有稳定期时激活路径
/// 会在几十毫秒内反复翻转，上层据此重下发的 WireGuard 端点也跟着翻转，
/// 握手包一半打到错误地址上（实测表现为组网几十秒到几分钟才通）。
pub const ACTIVE_PATH_DWELL: std::time::Duration = std::time::Duration::from_secs(2);

/// 报文是否携带 ICE 连接建立后的应用数据（DTLS/SCTP），而非 STUN 探测。
fn carries_data(buf: &[u8]) -> bool {
    buf.len() >= 8 && buf[4..8] != [0x21, 0x12, 0xA4, 0x42]
}

/// str0m 候选者类型 → 本模块的 [`EndpointKind`]。
fn endpoint_kind_of(kind: CandidateKind) -> EndpointKind {
    match kind {
        CandidateKind::Host => EndpointKind::Host,
        CandidateKind::ServerReflexive => EndpointKind::Srflx,
        CandidateKind::Relayed => EndpointKind::Relay,
        // peer-reflexive 在探测中隐式发现、未随信令通告，按未知处理；
        CandidateKind::PeerReflexive => EndpointKind::Unknown,
    }
}

/// 可用于展示的对端地址：合法 IP，且不是回环、未指定或组播地址。
fn usable_peer_ip(text: &str) -> Option<IpAddr> {
    let ip = text.trim().parse::<IpAddr>().ok()?;
    (!ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast()).then_some(ip)
}

pub struct RtcEngine {
    rtc: Rtc,
    /// 真实生效的 SCTP 发送缓冲上限。
    pub sctp_max_buffered: usize,
    /// 已注册为 ICE Host 候选者的本地地址，每个都对应一个外层 UDP socket。
    local_addrs: Vec<SocketAddr>,
    server_urls: Vec<String>,
    relay_servers: Vec<RelayServer>,
    /// 策略/信令下发的 STUN 服务器列表；引擎本身不访问它们，
    stun_servers: Vec<StunServer>,
    /// 已注册的 (base, public) 映射，重复发现时幂等跳过。
    srflx_registered: std::collections::HashSet<(SocketAddr, SocketAddr)>,
    pending_offer: Option<SdpPendingOffer>,
    pending_offer_sdp: Option<String>,
    next_timeout: Option<Instant>,
    /// 上一次把时间喂给 str0m 的时刻。见 [`Self::poll_transmit`] 的时间兜底。
    last_clock_feed: Option<Instant>,
    events: VecDeque<Event>,
    other_events: VecDeque<Event>,
    /// 累计交给 SCTP 的 DataChannel 载荷字节数（只用于日志/统计）。
    sctp_written: u64,
    /// 在途字节计量器（`bufferedAmount` 的等价物），见 [`WireMeter`]。
    wire: WireMeter,
    /// 接收端已满而排队的 DataChannel 数据（保序，下一轮补发）。
    pending_channel_data: VecDeque<ChannelData>,
    /// 有多少帧因为「暂存队列非空」而被排队（诊断用，单调递增）。
    deferred_behind_pending: u64,
    channel_data_tx: Option<mpsc::Sender<(ChannelId, Vec<u8>)>>,
    udp_channel_data_tx: Option<mpsc::Sender<(ChannelId, Vec<u8>)>>,
    tcp_channel_ids: std::collections::HashSet<ChannelId>,
    udp_channel_ids: std::collections::HashSet<ChannelId>,
    udp_channel_labels: std::collections::HashSet<String>,
    /// 已注册的本地 Srflx 公网映射地址（选路甄别用）。
    srflx_addrs: std::collections::HashSet<SocketAddr>,
    /// 已注册的本地 Relay（TURN 分配）地址（选路甄别用）。
    relay_addrs: std::collections::HashSet<SocketAddr>,
    /// 远端候选者地址 → 类型，随 trickle ICE 逐步登记。
    remote_kinds: std::collections::HashMap<SocketAddr, EndpointKind>,
    /// 当前激活路径；首次记录到应用数据收发时确立。
    active_path: Option<ActivePath>,
    /// 已观察到、但还没熬过 ACTIVE_PATH_DWELL 的候选新路径（路径 + 首次出现时刻）。
    pending_path: Option<(ActivePath, Instant)>,
    /// 是否已与对端完成过 ICE/DTLS/SCTP 建链。上层据此判断这台引擎是否
    session_started: bool,
}

/// 一次 DataChannel 发送的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOutcome {
    /// 全部写出。
    Sent,
    /// 本次调用达到 `max_bytes` 上限：已累计写出 `written` 字节，剩余部分
    Blocked { written: usize },
}

impl SendOutcome {
    /// 是否已全部写出。
    pub fn is_complete(self) -> bool {
        matches!(self, SendOutcome::Sent)
    }
}

impl RtcEngine {
    /// 创建常规（非 ICE-lite）的 WebRTC 会话。
    pub fn new(server_urls: impl IntoIterator<Item = String>) -> Self {
        let rtc = rtc_config().build(Instant::now());
        Self {
            rtc,
            local_addrs: Vec::new(),
            sctp_max_buffered: SCTP_MAX_BUFFERED_AMOUNT,
            server_urls: server_urls.into_iter().collect(),
            relay_servers: Vec::new(),
            stun_servers: Vec::new(),
            srflx_registered: std::collections::HashSet::new(),
            pending_offer: None,
            pending_offer_sdp: None,
            next_timeout: None,
            last_clock_feed: None,
            events: VecDeque::new(),
            other_events: VecDeque::new(),
            sctp_written: 0,
            wire: WireMeter::new(),
            pending_channel_data: VecDeque::new(),
            deferred_behind_pending: 0,
            channel_data_tx: None,
            udp_channel_data_tx: None,
            tcp_channel_ids: std::collections::HashSet::new(),
            udp_channel_ids: std::collections::HashSet::new(),
            udp_channel_labels: std::collections::HashSet::new(),
            srflx_addrs: std::collections::HashSet::new(),
            relay_addrs: std::collections::HashSet::new(),
            remote_kinds: std::collections::HashMap::new(),
            active_path: None,
            pending_path: None,
            session_started: false,
        }
    }

    /// 销毁底层 `str0m::Rtc` 并回到刚创建时的会话前状态，用于信令断线
    pub fn reset(&mut self) {
        self.rtc = rtc_config().build(Instant::now());
        self.sctp_max_buffered = SCTP_MAX_BUFFERED_AMOUNT;
        self.local_addrs.clear();
        self.srflx_registered.clear();
        self.pending_offer = None;
        self.pending_offer_sdp = None;
        self.next_timeout = None;
        self.last_clock_feed = None;
        self.events.clear();
        self.other_events.clear();
        self.pending_channel_data.clear();
        self.sctp_written = 0;
        self.wire = WireMeter::new();

        self.tcp_channel_ids.clear();
        self.udp_channel_ids.clear();
        self.udp_channel_labels.clear();
        self.srflx_addrs.clear();
        self.relay_addrs.clear();
        self.remote_kinds.clear();
        self.active_path = None;
        self.pending_path = None;
        self.session_started = false;
    }

    /// 是否已与对端完成过建链（ICE/DTLS/SCTP 曾就绪）。
    pub fn session_started(&self) -> bool {
        self.session_started
    }

    /// 底层 ICE/DTLS/SCTP 当前是否处于已连接状态（实时、不粘滞）。
    pub fn session_connected(&self) -> bool {
        self.rtc.is_connected()
    }

    /// 底层连接就绪时置位；`reset()` 会清回 `false`。
    fn note_connected(&mut self) {
        if !self.session_started && self.rtc.is_connected() {
            self.session_started = true;
            info!("WebRTC 会话已建立（ICE/DTLS/SCTP 就绪）");
        }
    }

    /// 返回首个（首选）本地 UDP/ICE 监听地址。TURN 分配可使用相同的本地端口
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addrs.first().copied()
    }

    /// 已注册的全部本地地址，每个都对应一个 ICE Host 候选者和一个外层 socket。
    pub fn local_addrs(&self) -> &[SocketAddr] {
        &self.local_addrs
    }

    /// STUN/TURN URL 等待 TURN 分配器消费。`str0m` 本身不会消耗这些字段。
    pub fn server_urls(&self) -> &[String] {
        &self.server_urls
    }

    /// 配置策略下发的 TURN 服务器信息。`str0m 0.6` 仍由外层负责
    pub fn set_relay_servers(&mut self, relays: Vec<RelayServer>) {
        self.server_urls = relays.iter().map(|relay| relay.url.clone()).collect();
        self.relay_servers = relays;
        for relay in &self.relay_servers {
            info!(url = %relay.url, username = %relay.username, "已配置 TURN 中继");
        }
    }

    pub fn relay_servers(&self) -> &[RelayServer] {
        &self.relay_servers
    }

    /// 配置用于 Srflx 探测的 STUN 服务器列表（策略接口 + 信令注册回执
    pub fn set_stun_servers(&mut self, stuns: Vec<StunServer>) {
        info!(count = stuns.len(), "已配置 STUN 服务器列表");
        self.stun_servers = stuns;
    }

    pub fn stun_servers(&self) -> &[StunServer] {
        &self.stun_servers
    }

    /// 记录外层已经绑定的 UDP 地址，并为**每个**地址注册一个 Host 候选者。
    pub fn set_local_addrs(&mut self, addrs: impl IntoIterator<Item = SocketAddr>) -> Result<()> {
        if !self.local_addrs.is_empty() {
            bail!("本地 UDP 地址已经注册");
        }

        let mut validated: Vec<SocketAddr> = Vec::new();
        for addr in addrs {
            if addr.ip().is_unspecified() || addr.port() == 0 {
                bail!("请提供实际网卡 IP 和已分配的 UDP 端口，不能使用通配符或端口 0");
            }
            if validated.contains(&addr) {
                bail!("重复的本地 UDP 地址: {addr}");
            }
            validated.push(addr);
        }
        if validated.is_empty() {
            bail!("至少需要一个本地 UDP 地址");
        }

        if relay_only() {
            // 强制中继（TAROMESH_RELAY_ONLY=1）：地址照常登记进 local_addrs
            info!("强制中继模式（TAROMESH_RELAY_ONLY=1）：不注册 Host 候选者，仅走 TURN 中继");
        } else {
            for addr in &validated {
                self.rtc
                    .add_local_candidate(Candidate::host(*addr, Protocol::Udp)?);
            }
        }
        self.local_addrs = validated;
        self.next_timeout = None;
        Ok(())
    }

    /// 单地址便捷入口，语义等同 [`RtcEngine::set_local_addrs`] 传入一个元素。
    pub fn set_local_addr(&mut self, addr: SocketAddr) -> Result<()> {
        self.set_local_addrs([addr])
    }

    /// 外层完成 STUN 映射发现后，注册 Srflx 候选者（base 取首选本地地址）。
    pub fn add_server_reflexive_candidate(&mut self, public_addr: SocketAddr) -> Result<()> {
        let base = self.local_addr().context("需要先注册本地 UDP 地址")?;
        self.add_server_reflexive_candidate_at(base, public_addr)
            .map(|_| ())
    }

    /// 按发起探测的 socket 注册 Srflx 候选者，返回是否**新**注册了候选者。
    pub fn add_server_reflexive_candidate_at(
        &mut self,
        base: SocketAddr,
        public_addr: SocketAddr,
    ) -> Result<bool> {
        if relay_only() {
            // 强制中继：Srflx 候选者会让 ICE 选出绕过 TURN 的路径，一票否决
            return Ok(false);
        }
        if !self.local_addrs.contains(&base) {
            bail!("base {base} 不在已注册的本地地址中");
        }
        if !self.srflx_registered.insert((base, public_addr)) {
            return Ok(false);
        }
        self.rtc.add_local_candidate(Candidate::server_reflexive(
            public_addr,
            base,
            Protocol::Udp,
        )?);
        self.srflx_addrs.insert(public_addr);
        self.next_timeout = None;
        Ok(true)
    }

    /// 外层从 TURN 服务器分配转发地址后，注册 Relay 候选者。
    pub fn add_relayed_candidate(
        &mut self,
        base: SocketAddr,
        relay_addr: SocketAddr,
    ) -> Result<()> {
        self.rtc
            .add_local_candidate(Candidate::relayed(relay_addr, base, Protocol::Udp)?);
        self.relay_addrs.insert(relay_addr);
        self.next_timeout = None;
        Ok(())
    }

    /// 将报文交给状态机，并显式提供它到达的本机地址（`destination`）。
    pub fn handle_input_at(
        &mut self,
        buf: &[u8],
        from: SocketAddr,
        destination: SocketAddr,
        now: Instant,
    ) -> Result<()> {
        // 连接建立后的应用数据只走选中的候选者对；STUN 连通性检查则持续
        if self.rtc.is_connected() && carries_data(buf) {
            // 入站方向只是线索：真正的选路权威是 str0m 的出站路径。
            self.note_active_path_at(destination, from, false, now);
        }
        self.note_connected();
        let receive = Receive::new(Protocol::Udp, from, destination, buf)?;
        self.rtc.handle_input(Input::Receive(now, receive))?;
        // Receive 同样会把 str0m 的内部时钟推进到 `now`。
        self.last_clock_feed = Some(now);
        self.next_timeout = None;
        Ok(())
    }

    /// 从状态机提取一个待发送的报文，保留源地址以供 TURN/多网卡路由。
    pub fn poll_transmit(&mut self, now: Instant) -> Result<Option<Transmit>> {
        // 把时间推进到 str0m。两条触发路径，缺一不可：
        let deadline_due = self.next_timeout.is_some_and(|deadline| deadline <= now);
        let clock_due = self.last_clock_feed.map_or(true, |last| {
            now.saturating_duration_since(last) >= CLOCK_FEED_INTERVAL
        });
        if deadline_due || clock_due {
            self.rtc.handle_input(Input::Timeout(now))?;
            self.next_timeout = None;
            self.last_clock_feed = Some(now);
        }

        loop {
            match self.rtc.poll_output()? {
                Output::Transmit(packet) => {
                    // 出站方向同样只认应用数据：`source` 是本端实际发出口
                    if self.rtc.is_connected() && carries_data(&packet.contents) {
                        // 出站路径就是 str0m 选中的那一条，可直接采纳。
                        self.note_active_path_at(packet.source, packet.destination, true, now);
                    }
                    return Ok(Some(packet));
                }
                Output::Event(event) => self.events.push_back(event),
                Output::Timeout(deadline) => {
                    // str0m 以很远的时间表示没有待处理的定时器。
                    self.next_timeout = (self.rtc.last_timeout_reason() != Reason::NotHappening)
                        .then_some(deadline);
                    return Ok(None);
                }
            }
        }
    }

    /// 返回下一个待发 UDP 报文及目的地址。调用方应持续轮询直到返回 `None`。
    pub fn poll_output(&mut self, now: Instant) -> Option<(Vec<u8>, SocketAddr)> {
        match self.poll_transmit(now) {
            Ok(Some(packet)) => {
                if !self.local_addrs.contains(&packet.source) {
                    warn!(source = %packet.source, "报文源地址不是本地 UDP socket；请使用 poll_transmit 路由 TURN 报文");
                }
                Some((packet.contents.into(), packet.destination))
            }
            Ok(None) => None,
            Err(error) => {
                warn!(%error, "WebRTC 状态机轮询失败");
                None
            }
        }
    }

    /// 上次轮询得到的下一次状态机唤醒时间。新输入后需先再次轮询输出。
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.next_timeout
    }

    /// 设置 DataChannel 入站数据接收端；上层可从对应的 Receiver 读取
    pub fn set_channel_data_sender(&mut self, sender: mpsc::Sender<(ChannelId, Vec<u8>)>) {
        self.channel_data_tx = Some(sender);
    }

    /// 设置 UDP DataChannel 的专用接收端。已按 `udp_channel_ids` 识别出的
    pub fn set_udp_channel_data_sender(&mut self, sender: mpsc::Sender<(ChannelId, Vec<u8>)>) {
        self.udp_channel_data_tx = Some(sender);
    }

    /// 声明某些 label 的远端通道应按 UDP DataChannel 分发。被动创建通道的
    pub fn expect_udp_channel(&mut self, label: &str) {
        self.udp_channel_labels.insert(label.to_owned());
    }

    /// **在途字节**（`bufferedAmount` 的等价物）：已交给 SCTP、但尚未在网线上
    pub fn sctp_written_total(&self) -> u64 {
        self.sctp_written
    }

    /// 真实生效的 SCTP 发送缓冲上限。
    pub fn sctp_max_buffered(&self) -> usize {
        self.sctp_max_buffered
    }

    /// 按通道列出各自的缓冲占用。
    pub fn channel_buffered_detail(&mut self) -> Vec<(String, usize)> {
        self.channel_buffered_amounts()
    }

    /// str0m / sctp-proto 的**原始** SCTP 层状态（本地补丁才有）。
    pub fn sctp_debug(&mut self) -> str0m::SctpDebug {
        self.rtc._sctp_debug()
    }
    pub fn sctp_inflight(&self) -> u64 {
        self.wire.inflight()
    }

    /// 接收侧因暂存队列非空而排队的帧数（诊断用，见 `deferred_behind_pending`）。
    pub fn deferred_behind_pending(&self) -> u64 {
        self.deferred_behind_pending
    }
    /// 各 DataChannel 当前在 SCTP 发送缓冲里占用的字节数，按通道 ID 列出。
    pub fn channel_buffered_amounts(&mut self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut ids: Vec<ChannelId> = self.tcp_channel_ids.iter().copied().collect();
        ids.extend(self.udp_channel_ids.iter().copied());
        for id in ids {
            if let Some(mut channel) = self.rtc.channel(id) {
                out.push((format!("{id:?}"), channel.buffered_amount()));
            }
        }
        out
    }

    /// 按挂钟结算一次在途量。**流控能否恢复全看这一步。**
    pub fn observe_wire(&mut self, now: Instant) {
        self.wire.observe(now);
    }
    fn retry_pending_channel_data(&mut self) {
        while let Some(frame) = self.pending_channel_data.pop_front() {
            let is_udp = self.udp_channel_ids.contains(&frame.id);
            let sender = if is_udp {
                self.udp_channel_data_tx.clone()
            } else {
                self.channel_data_tx.clone()
            };
            let Some(sender) = sender else {
                self.other_events.push_back(Event::ChannelData(frame));
                continue;
            };
            match sender.try_send((frame.id, frame.data)) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full((id, data))) => {
                    self.pending_channel_data.push_front(ChannelData {
                        id,
                        binary: frame.binary,
                        data,
                    });
                    // 队首都送不出去，本轮就此打住，别空转。
                    break;
                }
                Err(mpsc::error::TrySendError::Closed((id, data))) => {
                    self.other_events.push_back(Event::ChannelData(ChannelData {
                        id,
                        binary: frame.binary,
                        data,
                    }));
                    if is_udp {
                        self.udp_channel_data_tx = None;
                    } else {
                        self.channel_data_tx = None;
                    }
                }
            }
        }
    }

    /// 派发排队的 str0m 事件：返回刚打开的 Channel ID，并把入站数据送至代理通道。
    pub async fn poll_events(&mut self) -> Vec<OpenedChannel> {
        self.note_connected();
        let mut opened = Vec::new();
        // 先把上一轮没送出去的 DataChannel 数据按原顺序补发，再取新事件。
        self.retry_pending_channel_data();
        while let Some(event) = self.events.pop_front() {
            match event {
                Event::ChannelOpen(id, label) => {
                    info!(?id, %label, "WebRTC DataChannel 已打开");
                    let is_udp = self.udp_channel_labels.contains(&label)
                        || self.udp_channel_ids.contains(&id);
                    if is_udp {
                        self.udp_channel_ids.insert(id);
                    }
                    opened.push(OpenedChannel { id, label, is_udp });
                }
                Event::ChannelData(frame) => {
                    let is_udp = self.udp_channel_ids.contains(&frame.id);
                    let sender = if is_udp {
                        self.udp_channel_data_tx.clone()
                    } else {
                        self.channel_data_tx.clone()
                    };

                    if let Some(sender) = sender {
                        let binary = frame.binary;
                        // **暂存队列非空时，新帧一律排队，绝不直投。**
                        if !self.pending_channel_data.is_empty() {
                            self.deferred_behind_pending += 1;
                            self.pending_channel_data.push_back(ChannelData {
                                id: frame.id,
                                binary,
                                data: frame.data,
                            });
                            continue;
                        }
                        match sender.try_send((frame.id, frame.data)) {
                            Ok(()) => {}
                            // 接收端满了：排队等下一轮，绝不在这里等待。
                            Err(mpsc::error::TrySendError::Full((id, data))) => {
                                self.pending_channel_data.push_back(ChannelData {
                                    id,
                                    binary,
                                    data,
                                });
                            }
                            // 接收端已关闭：保留数据供上层处理。
                            Err(mpsc::error::TrySendError::Closed((id, data))) => {
                                warn!("代理接收端已关闭，保留 DataChannel 数据供上层处理");
                                self.other_events.push_back(Event::ChannelData(ChannelData {
                                    id,
                                    binary,
                                    data,
                                }));
                                if is_udp {
                                    self.udp_channel_data_tx = None;
                                } else {
                                    self.channel_data_tx = None;
                                }
                            }
                        }
                    } else {
                        self.other_events.push_back(Event::ChannelData(frame));
                    }
                }
                Event::PeerStats(stats) => {
                    // **只记录，不结算。**
                    self.wire.feed(stats.peer_bytes_tx);
                }
                other => self.other_events.push_back(other),
            }
        }
        opened
    }

    /// 取出其它事件；旧调用方未使用 `poll_events` 时仍可读取原始事件。
    pub fn pop_event(&mut self) -> Option<Event> {
        self.other_events
            .pop_front()
            .or_else(|| self.events.pop_front())
    }

    /// 主动创建可靠、有序的 TCP 代理 DataChannel。首个通道会产生待发
    pub fn create_data_channel(&mut self, label: &str) -> Result<ChannelId, String> {
        let id = self.create_channel(ChannelConfig {
            label: label.to_owned(),
            ..Default::default()
        })?;
        self.tcp_channel_ids.insert(id);
        Ok(id)
    }

    /// 主动创建不保证重传和不保证顺序的 UDP 代理 DataChannel。
    pub fn create_udp_data_channel(&mut self, label: &str) -> Result<ChannelId, String> {
        let id = self.create_channel(ChannelConfig {
            label: label.to_owned(),
            ordered: false,
            reliability: Reliability::MaxRetransmits { retransmits: 0 },
            ..Default::default()
        })?;
        self.udp_channel_labels.insert(label.to_owned());
        self.udp_channel_ids.insert(id);
        Ok(id)
    }

    fn create_channel(&mut self, config: ChannelConfig) -> Result<ChannelId, String> {
        let mut changes = self.rtc.sdp_api();
        if let Some(pending) = self.pending_offer.take() {
            // 调用方在本次协商完成前可连续创建多个通道；必须把先前的
            changes.merge(pending);
        }

        let id = changes.add_channel_with_config(config);
        match changes.apply() {
            Some((offer, pending)) => {
                self.pending_offer_sdp = Some(offer.to_sdp_string());
                self.pending_offer = Some(pending);
                self.next_timeout = None;
                Ok(id)
            }
            None => Err("未生成 DataChannel 协商提议".to_owned()),
        }
    }

    /// `create_data_channel`，则返回该通道对应的待协商 Offer。
    pub fn create_offer(&mut self) -> Result<String> {
        if let Some(offer) = self.pending_offer_sdp.take() {
            return Ok(offer);
        }
        if self.pending_offer.is_some() {
            bail!("上一个 SDP Offer 尚未收到 Answer");
        }
        let mut changes = self.rtc.sdp_api();
        changes.add_channel("taromesh".to_owned());
        let (offer, pending) = changes.apply().context("未生成 SDP Offer")?;
        self.pending_offer = Some(pending);
        self.pending_offer_sdp = Some(offer.to_sdp_string());
        self.next_timeout = None;
        Ok(offer.to_sdp_string())
    }

    /// 从 `offset` 起把 `data` 续写进对端 DataChannel。
    pub fn send_data(
        &mut self,
        channel_id: ChannelId,
        data: &[u8],
        offset: usize,
        max_bytes: usize,
    ) -> Result<SendOutcome, String> {
        let mut channel = self
            .rtc
            .channel(channel_id)
            .ok_or_else(|| "DataChannel 未打开或 Channel ID 不可用".to_owned())?;
        let total = data.len();
        if offset > total {
            return Err(format!("续传偏移越界: {offset}/{total}"));
        }
        if offset == total {
            return Ok(SendOutcome::Sent);
        }
        let remaining = total - offset;
        if remaining > max_bytes {
            // 本拍预算不足以整帧提交。写入是原子的，要么整帧进要么整帧不进，
            return Ok(SendOutcome::Blocked { written: offset });
        }
        let accepted = channel
            .write(true, &data[offset..])
            .map_err(|error| error.to_string())?;
        if !accepted {
            // 缓冲不足是**正常背压**，不是故障：等下一拍重试即可。绝不能当成错误
            return Ok(SendOutcome::Blocked { written: offset });
        }
        // 真的写进去了：老 deadline 已作废，重新轮询拿一个新鲜的。
        self.next_timeout = None;
        // 累计交给 SCTP 的载荷字节数。sctp_inflight() 用它与实际发送量对比，
        self.sctp_written = self.sctp_written.saturating_add(remaining as u64);
        self.wire.fed(remaining as u64);
        Ok(SendOutcome::Sent)
    }
    /// 解析远端的 SDP Offer，生成应通过信令发回的 Answer。
    pub fn accept_offer(&mut self, sdp: &str) -> Result<String> {
        let offer = str0m::change::SdpOffer::from_sdp_string(sdp)?;
        let answer = self.rtc.sdp_api().accept_offer(offer)?;
        self.note_remote_candidates(sdp);
        self.pending_offer = None;
        self.pending_offer_sdp = None;
        self.next_timeout = None;
        Ok(answer.to_sdp_string())
    }

    /// 从一份远端 SDP 里扫出全部候选，登记地址与类型（展示对端地址/模式判定用）。
    fn note_remote_candidates(&mut self, sdp: &str) {
        for line in sdp.lines() {
            let line = line.trim();
            let line = line.strip_prefix("a=").unwrap_or(line);
            if !line.starts_with("candidate:") {
                continue;
            }
            if let Ok(candidate) = str0m::Candidate::from_sdp_string(line) {
                self.remote_kinds
                    .insert(candidate.addr(), endpoint_kind_of(candidate.kind()));
            }
        }
    }

    /// 解析 SDP Answer 并完成当前 Offer/Answer 协商。
    pub fn accept_answer(&mut self, sdp: &str) -> Result<()> {
        let answer = str0m::change::SdpAnswer::from_sdp_string(sdp)?;
        let pending = self
            .pending_offer
            .take()
            .context("当前没有等待 Answer 的 Offer")?;
        self.rtc.sdp_api().accept_answer(pending, answer)?;
        self.note_remote_candidates(sdp);
        self.pending_offer_sdp = None;
        self.next_timeout = None;
        Ok(())
    }

    /// 导入远端 trickle ICE 候选者（`candidate:...` SDP 属性）。
    pub fn add_remote_candidate(&mut self, candidate: &str) -> Result<()> {
        let candidate = candidate.trim();
        let candidate = candidate.strip_prefix("a=").unwrap_or(candidate);
        let candidate = Candidate::from_sdp_string(candidate)?;
        self.remote_kinds
            .insert(candidate.addr(), endpoint_kind_of(candidate.kind()));
        self.rtc.add_remote_candidate(candidate);
        self.next_timeout = None;
        Ok(())
    }

    /// 当前激活路径（ICE 选中的候选者对）；首次记录到应用数据时确立。
    pub fn active_path(&self) -> Option<ActivePath> {
        self.active_path
    }

    /// 组网列表展示用的对端地址。
    ///
    /// 中继模式下激活路径的 `remote` 是 TURN 服务器的分配地址，不是对端本身；
    /// 因此优先使用对端通过信令通告的真实外网 IP，其次选择其通告的非 relay
    /// 候选（Srflx 优先于 Host）。没有任何对端自身地址时返回空串，绝不把 TURN
    /// 服务器地址当成对端外网地址展示。
    pub fn display_remote_ip(&self, advertised_public_ip: &str) -> String {
        if let Some(ip) = usable_peer_ip(advertised_public_ip) {
            return ip.to_string();
        }
        if let Some(ip) = self.preferred_remote_candidate() {
            return ip.to_string();
        }
        match self.active_path {
            Some(path) if path.remote_kind != EndpointKind::Relay => {
                usable_peer_ip(&path.remote.ip().to_string())
                    .map(|ip| ip.to_string())
                    .unwrap_or_default()
            }
            _ => String::new(),
        }
    }

    /// 对端通告的、最适合展示的自身地址：Srflx（外网映射）优先于 Host。
    fn preferred_remote_candidate(&self) -> Option<IpAddr> {
        self.remote_kinds
            .iter()
            .filter_map(|(addr, kind)| {
                let rank = match kind {
                    EndpointKind::Srflx => 0,
                    EndpointKind::Host => 1,
                    EndpointKind::Relay | EndpointKind::Unknown => return None,
                };
                usable_peer_ip(&addr.ip().to_string()).map(|ip| (rank, ip))
            })
            .min()
            .map(|(_, ip)| ip)
    }

    /// 当前激活路径的对端地址。
    pub fn nominated_remote(&self) -> Option<SocketAddr> {
        self.active_path.as_ref().map(|path| path.remote)
    }

    /// 记录激活路径；确立或变化（ICE 重新选路）时以醒目前缀播报一次。
    ///
    /// `authoritative` = 该地址来自 str0m 自己选出的发送路径（[`Self::poll_transmit`]），
    /// 而不是从某个入站报文里反推出来的。见方法体里的选路规则。
    fn note_active_path_at(
        &mut self,
        local: SocketAddr,
        remote: SocketAddr,
        authoritative: bool,
        now: Instant,
    ) {
        let path = ActivePath {
            local,
            local_kind: self.classify_local(local),
            remote,
            remote_kind: self.classify_remote(remote),
        };
        if self.active_path == Some(path) {
            // 现行路径仍在使用：清掉候选，避免陈旧候选在空闲后突然熬满稳定期。
            self.pending_path = None;
            return;
        }
        if self.active_path.is_some() {
            // **入站报文不能单凭自己顶替现行路径。** 这里只排除一类脏数据：
            // 既不是 str0m 选出的发送路径（authoritative），又没被信令通告过
            // （remote_kind == Unknown）的地址。宿主机 NAT / 同网段其它进程会往
            // 本端 UDP 口发非 STUN 报文，`carries_data` 会把它当成对端的数据包，
            // 于是激活路径每 165ms 翻转一次（实测组网要 5 分钟才通）。
            // 这类地址必须连续出现满 ACTIVE_PATH_DWELL 才允许被采纳。
            let untrusted = !authoritative && path.remote_kind == EndpointKind::Unknown;
            if untrusted {
                let dwell_met = match self.pending_path {
                    Some((pending, since)) => {
                        pending == path && now.saturating_duration_since(since) >= ACTIVE_PATH_DWELL
                    }
                    None => false,
                };
                if !dwell_met {
                    self.pending_path = Some((
                        path,
                        match self.pending_path {
                            Some((pending, since)) if pending == path => since,
                            _ => now,
                        },
                    ));
                    return;
                }
            }
        }
        self.pending_path = None;
        let established = self.active_path.is_none();
        self.active_path = Some(path);
        // 需求指定的固定格式：一行看清模式（P2P 直连/TURN 中继）与两端端点。
        let event = if established {
            "建立连接成功"
        } else {
            "激活路径切换"
        };
        info!(
            "[TaroMesh Transport Info] {}！模式: {}, 本地 Endpoint: {}, 远端 Endpoint: {}",
            event,
            path.mode(),
            path.local,
            path.remote
        );
    }

    /// 本端地址的候选者类型：先看 Relay 分配地址，再看 Srflx 公网映射，
    fn classify_local(&self, addr: SocketAddr) -> EndpointKind {
        if self.relay_addrs.contains(&addr) {
            EndpointKind::Relay
        } else if self.srflx_addrs.contains(&addr) {
            EndpointKind::Srflx
        } else if self.local_addrs.contains(&addr) {
            EndpointKind::Host
        } else {
            EndpointKind::Unknown
        }
    }

    /// 对端地址的候选者类型；未随信令通告的地址（peer-reflexive）标未知。
    fn classify_remote(&self, addr: SocketAddr) -> EndpointKind {
        self.remote_kinds
            .get(&addr)
            .copied()
            .unwrap_or(EndpointKind::Unknown)
    }

    /// 对端通告的**中继候选**地址（ICE `typ relay`）。
    pub fn remote_relay_addr(&self) -> Option<SocketAddr> {
        self.remote_kinds
            .iter()
            .find(|(_, kind)| **kind == EndpointKind::Relay)
            .map(|(addr, _)| *addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// sent_rate)/2`，而进入该分支的前提恰恰是 `sent_rate > fed_rate`，于是
    #[test]
    fn inflight_equals_fed_minus_wire_progress() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(100_000);

        // 线上走了 100KB 载荷 ≈ 106KB 线上字节（含 6% 开销）
        meter.feed((100.0 * 1024.0 * (1.0 + WIRE_OVERHEAD_RATIO)) as u64);
        meter.observe(base + std::time::Duration::from_millis(100));
        assert_eq!(
            meter.inflight(),
            0,
            "喂进去的字节若已全部上网，在途量必须归零（而不是只衰减一点）"
        );
    }

    /// 喂入多于线上进展时，在途量必须精确反映差额，而不是被低估。
    #[test]
    fn inflight_tracks_the_real_gap() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(1_000_000);
        // 线上只走了 400KB 载荷
        meter.feed((400.0 * 1024.0 * (1.0 + WIRE_OVERHEAD_RATIO)) as u64);
        meter.observe(base + std::time::Duration::from_millis(100));
        let gap = meter.inflight();
        assert!(
            gap > 550_000 && gap < 650_000,
            "在途量应约等于未上网的 600KB，实际 {gap}"
        );
    }

    /// **死锁回归**：没有 PeerStats 到来时，在途量也必须回落。
    #[test]
    fn inflight_bleeds_to_zero_without_peer_stats() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(2 * 1024 * 1024);
        let deadline = SAMPLE_STALE + WIRE_IDLE_GRACE + std::time::Duration::from_millis(150);
        let mut now = base;
        while now.saturating_duration_since(base) < deadline {
            now += std::time::Duration::from_millis(100);
            meter.observe(now);
        }
        assert_eq!(
            meter.inflight(),
            0,
            "PeerStats 断流后在途量必须归零，否则 flush 被永久锁死"
        );
    }

    /// 放血必须是**绝对**的：静默满 grace 直接归零，而不是乘性衰减逼近 0。
    #[test]
    fn bleed_is_absolute_not_multiplicative() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(1024);
        // 逾期远超一个 grace
        meter.observe(base + SAMPLE_STALE + WIRE_IDLE_GRACE * 4);
        assert_eq!(meter.inflight(), 0, "逾期满 grace 后必须精确归零");
    }

    /// **回归（吞吐关键）**：PeerStats 的**采样空档期不得触发放血**。
    #[test]
    fn sampling_gap_must_not_bleed_inflight() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        let tick = std::time::Duration::from_millis(100);

        // 第一帧喂进去。
        meter.fed(34_944);
        // （4×100ms = 400ms < 500ms 采样间隔），期间 latest 一动不动。
        for step in 1..=4 {
            meter.observe(base + tick * step);
        }
        assert_eq!(
            meter.inflight(),
            34_944,
            "采样空档期内在途量必须保持不变（观察到 {}）",
            meter.inflight()
        );

        // 采样到达：线上确实走了这一帧的量，在途量应精确扣到 ~0。
        meter.feed((34_944.0 * (1.0 + WIRE_OVERHEAD_RATIO)) as u64);
        meter.observe(base + tick * 5);
        assert!(
            meter.inflight() <= 2,
            "线上推进后在途量必须扣到接近 0（观察到 {}）",
            meter.inflight()
        );

        // 关键断言：紧跟着再喂一帧，空档期内不得把它放掉。
        meter.fed(34_944);
        for step in 6..=10 {
            meter.observe(base + tick * step);
        }
        // 断言「空档期保持不变」——重点是**没有回落**，而不是精确数值。
        assert!(
            meter.inflight() >= 34_944 && meter.inflight() <= 34_946,
            "下一轮空档期内在途量必须保持（观察到 {}，期望 ≈34944）",
            meter.inflight()
        );
    }

    /// 空档期**超过** [`SAMPLE_STALE`] 后仍必须放血——防回归的老行为。
    #[test]
    fn stale_samples_still_bleed_inflight() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(40_000);

        // 采样断流：observe 一路调，`feed` 再也不来。
        let deadline = SAMPLE_STALE + WIRE_IDLE_GRACE + std::time::Duration::from_millis(50);
        let mut elapsed = std::time::Duration::ZERO;
        while elapsed < deadline {
            elapsed += std::time::Duration::from_millis(100);
            meter.observe(base + elapsed);
        }
        assert_eq!(
            meter.inflight(),
            0,
            "采样断流越过 SAMPLE_STALE + grace 后必须精确归零"
        );
    }

    /// 采样间隔与断流阈值的关系本身要钉住。
    #[test]
    fn sample_stale_exceeds_one_sampling_interval() {
        assert!(
            SAMPLE_STALE > STATS_INTERVAL,
            "断流阈值 {:?} 必须大于一个采样间隔 {:?}，否则正常的调度迟到即被判为断流",
            SAMPLE_STALE,
            STATS_INTERVAL
        );
        assert!(
            WIRE_IDLE_GRACE <= SAMPLE_STALE,
            "放血上限 {:?} 应当落在断流阈值 {:?} 之内",
            WIRE_IDLE_GRACE,
            SAMPLE_STALE
        );
    }

    /// **回归**：清零之后必须能重新喂数据，而不是永久锁死。
    #[test]
    fn gate_reopens_after_hard_clear() {
        let mut meter = WireMeter::new();
        let base = Instant::now();
        meter.fed(30_000);
        // 采样断流逾期超过 grace → 硬清零
        meter.observe(base + SAMPLE_STALE + WIRE_IDLE_GRACE);
        assert_eq!(meter.inflight(), 0);
        // 清零后必须能重新喂数据：喂入新的一帧，闸门应立刻重新打开。
        meter.fed(30_000);
        assert_eq!(meter.inflight(), 30_000, "清零后闸门必须能重新打开");
    }

    /// **死锁回归**：没有 PeerStats 到来时，在途量也必须回落。
    #[test]
    fn carries_data_filters_stun_probes() {
        // STUN Binding Request 头：类型 0x0001 + 长度 + magic cookie。
        let stun = [0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42, 0, 0, 0, 0];
        assert!(!carries_data(&stun), "STUN 探测不能当作选路依据");
        // DTLS 记录：content type 0x16 (handshake) + 版本 0xFEFD + epoch 0。
        let dtls = [
            0x16, 0xFE, 0xFD, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x04,
        ];
        assert!(carries_data(&dtls), "DTLS/SCTP 数据必须被记录");
        assert!(!carries_data(&[0x00, 0x01]), "短于 8 字节的残包不计");
    }

    /// 模式判定：Host/Srflx 直连报 [P2P DIRECT]，任一端 Relay 报
    #[test]
    fn active_path_mode_distinguishes_p2p_and_relay() {
        let host: SocketAddr = "198.18.1.10:54321".parse().unwrap();
        let srflx: SocketAddr = "115.231.1.1:34567".parse().unwrap();
        let relay: SocketAddr = "198.18.243.149:49152".parse().unwrap();

        let direct = ActivePath {
            local: host,
            local_kind: EndpointKind::Host,
            remote: srflx,
            remote_kind: EndpointKind::Srflx,
        };
        assert_eq!(direct.mode(), "[P2P DIRECT]");

        let via_local_relay = ActivePath {
            local: relay,
            local_kind: EndpointKind::Relay,
            remote: host,
            remote_kind: EndpointKind::Host,
        };
        assert_eq!(via_local_relay.mode(), "[TURN RELAY]");

        let via_remote_relay = ActivePath {
            local: host,
            local_kind: EndpointKind::Host,
            remote: relay,
            remote_kind: EndpointKind::Relay,
        };
        assert_eq!(via_remote_relay.mode(), "[TURN RELAY]");
    }

    /// 远端候选者按类型登记，并驱动激活路径的模式甄别。
    #[tokio::test]
    async fn remote_candidate_kinds_feed_mode_selection() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let local: SocketAddr = "198.18.1.10:54321".parse()?;
        engine.set_local_addr(local)?;
        engine.add_remote_candidate("candidate:1 1 udp 1694906367 115.231.1.1 34567 typ srflx")?;
        engine
            .add_remote_candidate("candidate:2 1 udp 1694906367 198.18.243.149 49152 typ relay")?;

        assert_eq!(engine.classify_local(local), EndpointKind::Host);
        assert_eq!(
            engine.classify_remote("115.231.1.1:34567".parse()?),
            EndpointKind::Srflx
        );
        assert_eq!(
            engine.classify_remote("198.18.243.149:49152".parse()?),
            EndpointKind::Relay
        );

        // 记录一次激活路径：Host ↔ Srflx 判为 P2P；同路径重复记录幂等。
        let remote: SocketAddr = "115.231.1.1:34567".parse()?;
        engine.note_active_path_at(local, remote, true, Instant::now());
        let path = engine.active_path().expect("应已记录激活路径");
        assert_eq!(path.mode(), "[P2P DIRECT]");
        engine.note_active_path_at(local, remote, true, Instant::now());
        assert_eq!(engine.active_path(), Some(path));
        Ok(())
    }

    /// **组网迟迟不通的回归**：宿主机 NAT / 同网段杂包的源地址会被当成
    /// 「对端换了地址」，没有稳定期时激活路径每几百毫秒翻转一次，上层跟着
    /// 重下发 WireGuard 端点，握手包一半打到错误地址（实测 5 分钟后才通）。
    ///
    /// 规则：未随信令通告、且不是 str0m 自己选出的发送路径的地址，必须连续
    /// 出现满 `ACTIVE_PATH_DWELL` 才允许顶替现行路径；通告过的候选者立即采纳。
    #[tokio::test]
    async fn unknown_remote_cannot_displace_established_path() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let local: SocketAddr = "198.18.18.5:57335".parse()?;
        engine.set_local_addr(local)?;
        let good: SocketAddr = "198.18.243.174:40513".parse()?;
        engine
            .add_remote_candidate("candidate:1 1 udp 1694906367 198.18.243.174 40513 typ host")?;
        let now = Instant::now();
        engine.note_active_path_at(local, good, true, now);
        let established = engine.active_path().expect("应已确立激活路径");
        assert_eq!(established.remote, good);

        // 杂包地址（vmnat.exe 之类）反复出现，但没熬满稳定期：路径必须不动。
        let noise: SocketAddr = "198.18.18.5:57670".parse()?;
        for tick in 1u64..ACTIVE_PATH_DWELL.as_millis() as u64 / 100 {
            let at = now + std::time::Duration::from_millis(tick * 100);
            engine.note_active_path_at(local, noise, false, at);
            assert_eq!(
                engine.active_path().map(|path| path.remote),
                Some(good),
                "未熬满稳定期的未知地址不得顶替现行路径（第 {tick} 次）"
            );
        }

        // 熬满稳定期后，如果它确实一直在发数据，才允许切换。
        let later = now + ACTIVE_PATH_DWELL + std::time::Duration::from_millis(100);
        engine.note_active_path_at(local, noise, false, later);
        assert_eq!(
            engine.active_path().map(|path| path.remote),
            Some(noise),
            "熬满稳定期后应允许切换"
        );
        Ok(())
    }

    /// 信令通告过的候选者（典型：TURN relay、公网 srflx）变化属于正常 ICE 重选路，
    /// 必须立即采纳，不能被稳定期拖延。
    #[tokio::test]
    async fn signaled_candidate_switches_immediately() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let local: SocketAddr = "198.18.18.5:57335".parse()?;
        engine.set_local_addr(local)?;
        engine.add_remote_candidate("candidate:1 1 udp 1694906367 115.231.1.1 34567 typ srflx")?;
        engine
            .add_remote_candidate("candidate:2 1 udp 1694906367 198.18.243.149 49152 typ relay")?;
        let now = Instant::now();
        let srflx: SocketAddr = "115.231.1.1:34567".parse()?;
        let relay: SocketAddr = "198.18.243.149:49152".parse()?;
        engine.note_active_path_at(local, srflx, true, now);
        engine.note_active_path_at(local, relay, false, now);
        assert_eq!(
            engine.active_path().map(|path| path.remote),
            Some(relay),
            "通告过的候选者应立即生效"
        );
        Ok(())
    }

    #[tokio::test]
    async fn channel_offer_and_event_delivery() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        engine.set_local_addr("127.0.0.1:50002".parse()?)?;
        let tcp_id = engine
            .create_data_channel("proxy")
            .map_err(anyhow::Error::msg)?;
        let udp_id = engine
            .create_udp_data_channel("udp-proxy")
            .map_err(anyhow::Error::msg)?;
        assert_ne!(tcp_id, udp_id);
        let offer = engine.create_offer()?;
        assert!(offer.contains("m=application"));
        assert!(engine
            .send_data(udp_id, b"before open", 0, usize::MAX)
            .is_err());

        let frame = b"proxy frame".to_vec();
        let udp_frame = b"udp packet".to_vec();
        let (tcp_sender, mut tcp_receiver) = mpsc::channel(4);
        let (udp_sender, mut udp_receiver) = mpsc::channel(4);
        engine.set_channel_data_sender(tcp_sender);
        engine.set_udp_channel_data_sender(udp_sender);
        engine
            .events
            .push_back(Event::ChannelOpen(tcp_id, "proxy".to_owned()));
        engine
            .events
            .push_back(Event::ChannelOpen(udp_id, "udp-proxy".to_owned()));
        engine.events.push_back(Event::ChannelData(ChannelData {
            id: tcp_id,
            binary: true,
            data: frame.clone(),
        }));
        engine.events.push_back(Event::ChannelData(ChannelData {
            id: udp_id,
            binary: true,
            data: udp_frame.clone(),
        }));
        assert_eq!(
            engine.poll_events().await,
            vec![
                OpenedChannel {
                    id: tcp_id,
                    label: "proxy".to_owned(),
                    is_udp: false,
                },
                OpenedChannel {
                    id: udp_id,
                    label: "udp-proxy".to_owned(),
                    is_udp: true,
                }
            ]
        );
        assert_eq!(tcp_receiver.recv().await, Some((tcp_id, frame)));
        assert_eq!(udp_receiver.recv().await, Some((udp_id, udp_frame)));
        Ok(())
    }

    /// reset 清空全部会话态、保留策略配置，重建后能重新注册候选者并
    #[tokio::test]
    async fn reset_clears_session_and_allows_rebuild() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let local: SocketAddr = "127.0.0.1:50003".parse()?;
        engine.set_local_addrs([local])?;
        engine.set_stun_servers(vec![StunServer {
            url: "stun:stun.example.com:3478".to_owned(),
        }]);
        engine
            .create_data_channel("proxy")
            .map_err(anyhow::Error::msg)?;
        engine.add_remote_candidate("candidate:1 1 udp 1694906367 115.231.1.1 34567 typ srflx")?;
        // 模拟会话已建立后的重建。
        engine.session_started = true;

        engine.reset();

        assert!(!engine.session_started());
        assert!(engine.local_addrs().is_empty());
        assert!(engine.active_path().is_none());
        assert_eq!(
            engine.classify_remote("115.231.1.1:34567".parse()?),
            EndpointKind::Unknown
        );
        // 配置与会话无关：STUN 列表保留，供外层探测继续使用。
        assert_eq!(engine.stun_servers().len(), 1);

        // 重建后必须能重新注册候选者并协商出含数据通道的新 Offer。
        engine.set_local_addrs([local])?;
        engine
            .create_data_channel("proxy")
            .map_err(anyhow::Error::msg)?;
        let offer = engine.create_offer()?;
        assert!(offer.contains("m=application"));
        Ok(())
    }

    /// 多网卡：每个本地地址都要注册为独立的 Host 候选者，否则未注册网卡上
    #[test]
    fn registers_every_local_address_as_a_host_candidate() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let addrs = [
            "198.18.1.10:50010".parse::<SocketAddr>()?,
            "198.18.2.20:50010".parse::<SocketAddr>()?,
        ];
        engine.set_local_addrs(addrs)?;

        assert_eq!(engine.local_addrs(), addrs);
        // 首选地址仍然可用于 STUN 映射的 base。
        assert_eq!(engine.local_addr(), Some(addrs[0]));

        // 两个地址都必须真正进入 SDP——这正是对端能探测到每块网卡的前提。
        engine
            .create_data_channel("proxy")
            .map_err(anyhow::Error::msg)?;
        let offer = engine.create_offer()?;
        for addr in addrs {
            let needle = format!("{} ", addr.ip());
            assert!(
                offer.contains(&needle),
                "SDP Offer 缺少本地候选者 {addr}:\n{offer}"
            );
        }
        Ok(())
    }

    /// 非法或重复的地址必须整体拒绝，并且不能留下注册了一半的状态。
    #[test]
    fn rejects_invalid_or_repeated_local_addresses() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        // 空列表没有可通告的地址。
        assert!(engine.set_local_addrs(Vec::<SocketAddr>::new()).is_err());
        assert!(engine.local_addrs().is_empty());

        // 通配符地址不能通告：对端无法连到 0.0.0.0。
        assert!(engine.set_local_addrs(["0.0.0.0:50010".parse()?]).is_err());
        assert!(engine.local_addrs().is_empty(), "校验失败不应留下状态");

        // 端口 0 同理。
        assert!(engine.set_local_addrs(["198.18.1.10:0".parse()?]).is_err());
        assert!(engine.local_addrs().is_empty(), "校验失败不应留下状态");

        // 同一地址出现两次。
        let dup: SocketAddr = "198.18.1.10:50010".parse()?;
        assert!(engine.set_local_addrs([dup, dup]).is_err());
        assert!(engine.local_addrs().is_empty());

        // 注册成功后不允许再改（候选者在协商前就必须定下来）。
        engine.set_local_addrs([dup])?;
        assert!(engine
            .set_local_addrs(["198.18.2.20:50010".parse()?])
            .is_err());
        assert_eq!(engine.local_addrs(), &[dup]);
        Ok(())
    }

    #[test]
    fn offer_and_host_candidate() -> Result<()> {
        let mut engine = RtcEngine::new(["stun:stun.example.com:3478".to_owned()]);
        assert_eq!(engine.server_urls().len(), 1);
        let addr = "127.0.0.1:50000".parse()?;
        engine.set_local_addr(addr)?;
        assert!(engine.set_local_addr(addr).is_err());
        let offer = engine.create_offer()?;
        assert!(offer.contains("m=application"));
        // 第二次调用命中 `pending_offer_sdp` 缓存，返回**同一份** Offer——这是
        let again = engine.create_offer()?;
        assert_eq!(again, offer, "重试应拿到同一份缓存的 Offer");
        // 缓存被取走后，`pending_offer` 仍在：此时才应该拒绝再生成一份。
        let error = engine
            .create_offer()
            .expect_err("已有待应答 Offer 时不应再生成");
        assert!(
            error.to_string().contains("Offer"),
            "原因应指向未应答的 Offer"
        );

        // 模拟另一端收到 Offer 后回送 Answer，覆盖两个引擎的 SDP 接口。
        let mut remote = RtcEngine::new(Vec::<String>::new());
        remote.set_local_addr("127.0.0.1:50001".parse()?)?;
        let answer = remote.accept_offer(&offer)?;
        engine.accept_answer(&answer)?;
        assert!(engine.accept_answer(&answer).is_err());
        Ok(())
    }

    /// 策略/信令下发的 STUN 列表要能存进引擎，供外层探测模块读取。
    #[test]
    fn stores_stun_servers_from_policy() {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        assert!(engine.stun_servers().is_empty());
        engine.set_stun_servers(common::default_stun_servers());
        assert_eq!(engine.stun_servers().len(), 4);
        assert!(engine.stun_servers()[0].url.starts_with("stun:"));
    }

    /// Srflx 候选者要真正进 SDP（对端才能探测这个公网地址）；base 必须是
    #[test]
    fn registers_server_reflexive_candidates() -> Result<()> {
        let mut engine = RtcEngine::new(Vec::<String>::new());
        let base: SocketAddr = "198.18.1.10:50010".parse()?;
        engine.set_local_addr(base)?;

        // base 没注册过：映射无从关联到 Host 候选者，必须整体拒绝。
        assert!(engine
            .add_server_reflexive_candidate_at(
                "198.18.1.99:50010".parse()?,
                "203.0.113.1:1".parse()?
            )
            .is_err());

        let public: SocketAddr = "203.0.113.7:54321".parse()?;
        engine.add_server_reflexive_candidate_at(base, public)?;
        // 同一映射再注册一次（多个 STUN 服务器返回相同结果）不报错。
        engine.add_server_reflexive_candidate_at(base, public)?;

        engine
            .create_data_channel("proxy")
            .map_err(anyhow::Error::msg)?;
        let offer = engine.create_offer()?;
        assert!(
            offer.contains("203.0.113.7"),
            "SDP Offer 缺少 Srflx 公网候选者:\n{offer}"
        );
        Ok(())
    }

    /// 回归：中继模式下激活路径的 remote 是 TURN 分配地址，组网列表必须展示
    /// 对端自己的外网/候选地址，且对端通告的真实外网 IP 优先。
    #[tokio::test]
    async fn property_relay_display_never_reports_turn_server_as_peer_address() -> Result<()> {
        let local: SocketAddr = "198.18.1.10:51000".parse()?;
        let relay_servers = [
            "192.0.2.10:49152",
            "198.51.100.20:50000",
            "203.0.113.30:60000",
        ];
        for relay_text in relay_servers {
            let relay: SocketAddr = relay_text.parse()?;
            let mut engine = RtcEngine::new(Vec::<String>::new());
            engine.set_local_addr(local)?;
            engine.add_remote_candidate(&format!(
                "candidate:1 1 udp 1694906367 {} {} typ host",
                "10.20.30.40", 40000
            ))?;
            engine
                .add_remote_candidate("candidate:2 1 udp 1694906368 203.0.113.7 34567 typ srflx")?;
            engine.add_remote_candidate(&format!(
                "candidate:3 1 udp 1694906369 {} {} typ relay",
                relay.ip(),
                relay.port()
            ))?;
            engine.note_active_path_at(local, relay, true, Instant::now());
            assert_eq!(
                engine.active_path().map(|path| path.mode()),
                Some("[TURN RELAY]")
            );
            assert_eq!(
                engine.display_remote_ip("198.51.100.77"),
                "198.51.100.77",
                "对端通过信令通告的真实外网 IP 必须优先展示"
            );
            assert_eq!(
                engine.display_remote_ip(""),
                "203.0.113.7",
                "旧对端未通告外网 IP 时应回退到其 Srflx 候选，而非 TURN 服务器"
            );
            assert_ne!(
                engine.display_remote_ip("not-an-ip"),
                relay.ip().to_string(),
                "非法通告值也不能把 TURN 服务器地址当成对端地址"
            );
        }
        Ok(())
    }

    /// SDP 中随 Offer/Answer 携带的对端候选也要登记类型，旧对端未通告
    /// `public_ip` 时展示逻辑才能从中挑出 srflx/host，而不是只能看到 relay。
    #[tokio::test]
    async fn sdp_offer_candidates_are_recorded_for_display_fallback() -> Result<()> {
        let mut initiator = RtcEngine::new(Vec::<String>::new());
        initiator.set_local_addr("198.18.10.10:52000".parse()?)?;
        let offer = initiator.create_offer()?;
        let mut answerer = RtcEngine::new(Vec::<String>::new());
        answerer.set_local_addr("198.18.10.20:52001".parse()?)?;
        answerer.accept_offer(&offer)?;
        assert!(
            answerer
                .remote_kinds
                .values()
                .any(|kind| *kind == EndpointKind::Host),
            "Offer 里的 host 候选必须登记到 remote_kinds，供无 public_ip 时回退展示"
        );
        Ok(())
    }
}
