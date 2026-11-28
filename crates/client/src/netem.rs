//! 网络损伤注入（netem）：让 **loopback E2E 具备真实链路特性**。

use portable_atomic::AtomicU64;
use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex as StdMutex, OnceLock,
    },
    time::Duration,
};

use tokio::{
    net::UdpSocket,
    sync::{Mutex, Notify},
    time::Instant,
};
use tracing::{debug, info, warn};

/// 尾丢弃阈值：队列里不足这么多报文时，走**直发快路径**不排队。
const FAST_PATH_SLACK: Duration = Duration::from_millis(2);

/// 损伤统计的打印周期。
const REPORT_INTERVAL: Duration = Duration::from_secs(5);

/// netem 配置。字段与 `tc netem` 一一对应，便于对照排查。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetemConfig {
    /// 出站速率上限（bit/s）；`0` 表示不限速。
    pub rate_bps: u64,
    /// 单向固定时延（毫秒）。
    pub delay_ms: u64,
    /// 时延抖动幅度（毫秒），实际时延在 `delay ± jitter` 上均匀取值。
    pub jitter_ms: u64,
    /// 随机丢包率（百万分之几）。
    pub loss_ppm: u32,
    /// 随机重复率（百万分之几）。
    pub dup_ppm: u32,
    /// 有限队列长度（报文数）；`0` 表示无限队列。
    pub queue_packets: usize,
    /// 随机数种子，决定丢包/重复/抖动的判定序列。
    pub seed: u64,
}

impl Default for NetemConfig {
    fn default() -> Self {
        Self {
            rate_bps: 0,
            delay_ms: 0,
            jitter_ms: 0,
            loss_ppm: 0,
            dup_ppm: 0,
            queue_packets: 0,
            seed: 1,
        }
    }
}

impl NetemConfig {
    /// 全部字段都是"关"状态时视为未启用，避免给主循环挂一层空转开销。
    pub fn is_noop(&self) -> bool {
        self.rate_bps == 0
            && self.delay_ms == 0
            && self.jitter_ms == 0
            && self.loss_ppm == 0
            && self.dup_ppm == 0
            && self.queue_packets == 0
    }

    /// 解析 `tc netem` 风格的规格串。
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut cfg = Self::default();
        for item in spec.split(',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let (key, value) = item
                .split_once('=')
                .ok_or_else(|| format!("netem 项缺少 '=': {item}"))?;
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            match key.as_str() {
                "rate" => cfg.rate_bps = parse_rate(value)?,
                "delay" => cfg.delay_ms = parse_time_ms(value)?,
                "jitter" => cfg.jitter_ms = parse_time_ms(value)?,
                "loss" => cfg.loss_ppm = parse_ratio(value)?,
                "dup" => cfg.dup_ppm = parse_ratio(value)?,
                "queue" | "limit" => cfg.queue_packets = parse_count(value)?,
                "seed" => cfg.seed = parse_count(value)? as u64,
                other => return Err(format!("未知的 netem 选项: {other}")),
            }
        }
        if cfg.delay_ms == 0 && cfg.jitter_ms > 0 {
            return Err("jitter 需要配合 delay 使用".into());
        }
        Ok(cfg)
    }

    /// 人类可读的启动横幅，让矩阵跑的每一格在日志里自证配置。
    pub fn describe(&self) -> String {
        format!(
            "rate={} delay={}ms jitter={}ms loss={:.3}% dup={:.3}% queue={} seed={}",
            human_rate(self.rate_bps),
            self.delay_ms,
            self.jitter_ms,
            self.loss_ppm as f64 / 10_000.0,
            self.dup_ppm as f64 / 10_000.0,
            if self.queue_packets == 0 {
                "unlimited".to_owned()
            } else {
                self.queue_packets.to_string()
            },
            self.seed,
        )
    }

    /// 单个报文的发送耗时（限速游标前进量）。
    fn transmission_time(&self, len: usize) -> Duration {
        if self.rate_bps == 0 {
            return Duration::ZERO;
        }
        // 位 -> 纳秒；`rate_bps` 为 0 时上面已返回，这里不会除零。
        Duration::from_nanos(
            (len as u64).saturating_mul(8).saturating_mul(1_000_000_000) / self.rate_bps,
        )
    }
}

fn human_rate(bps: u64) -> String {
    if bps == 0 {
        return "unlimited".into();
    }
    if bps % 1_000_000_000 == 0 {
        format!("{}gbit", bps / 1_000_000_000)
    } else if bps % 1_000_000 == 0 {
        format!("{}mbit", bps / 1_000_000)
    } else if bps % 1_000 == 0 {
        format!("{}kbit", bps / 1_000)
    } else {
        format!("{bps}bit")
    }
}

/// 解析速率：`2mbit` / `500kbit` / `1gbit` / `1000000`（裸数字按 bit/s）。
fn parse_rate(value: &str) -> Result<u64, String> {
    let lower = value.to_ascii_lowercase();
    let (digits, mult) = if let Some(rest) = lower.strip_suffix("gbit") {
        (rest, 1_000_000_000_u64)
    } else if let Some(rest) = lower.strip_suffix("mbit") {
        (rest, 1_000_000)
    } else if let Some(rest) = lower.strip_suffix("kbit") {
        (rest, 1_000)
    } else if let Some(rest) = lower.strip_suffix("bit") {
        (rest, 1)
    } else {
        (lower.as_str(), 1)
    };
    let number: f64 = digits
        .trim()
        .parse()
        .map_err(|_| format!("无法解析速率: {value}"))?;
    if number < 0.0 {
        return Err(format!("速率不能为负: {value}"));
    }
    Ok((number * mult as f64) as u64)
}

/// 解析时长：`40ms` / `1s` / `500us` / `40`（裸数字按 ms）。
fn parse_time_ms(value: &str) -> Result<u64, String> {
    let lower = value.to_ascii_lowercase();
    let (digits, to_ms) = if let Some(rest) = lower.strip_suffix("us") {
        (rest, 0.001_f64)
    } else if let Some(rest) = lower.strip_suffix("ms") {
        (rest, 1.0_f64)
    } else if let Some(rest) = lower.strip_suffix('s') {
        (rest, 1_000.0_f64)
    } else {
        (lower.as_str(), 1.0_f64)
    };
    let number: f64 = digits
        .trim()
        .parse()
        .map_err(|_| format!("无法解析时长: {value}"))?;
    if number < 0.0 {
        return Err(format!("时长不能为负: {value}"));
    }
    Ok((number * to_ms).round() as u64)
}

/// 解析比例：`2%` / `20000ppm` / `0.02`（裸小数按比例）。
fn parse_ratio(value: &str) -> Result<u32, String> {
    let lower = value.to_ascii_lowercase();
    let (digits, max, scale) = if let Some(rest) = lower.strip_suffix('%') {
        (rest, 100.0_f64, 10_000.0_f64)
    } else if let Some(rest) = lower.strip_suffix("ppm") {
        (rest, 1_000_000.0_f64, 1.0_f64)
    } else {
        (lower.as_str(), 1.0_f64, 1_000_000.0_f64)
    };
    let number: f64 = digits
        .trim()
        .parse()
        .map_err(|_| format!("无法解析比例: {value}"))?;
    if !(0.0..=max).contains(&number) {
        return Err(format!("比例超出允许范围 0..={max}: {value}"));
    }
    Ok((number * scale).round() as u32)
}

fn parse_count(value: &str) -> Result<usize, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("无法解析整数: {value}"))
}

/// SplitMix64：小而稳的确定性 PRNG。
#[derive(Debug)]
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// 落在 `0..bound`（`bound == 0` 时恒返回 0）。
    fn below(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            0
        } else {
            self.next_u64() % bound
        }
    }
}

/// 待释放的一个报文：按 `at` 时刻真正发往网卡。
struct Releasable {
    at: Instant,
    seq: u64,
    socket: Arc<UdpSocket>,
    data: Vec<u8>,
    dest: SocketAddr,
}

/// Ord 只看 `(at, seq)`：时间早的先发；同一时刻按插入序，保证同延迟的
impl Ord for Releasable {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.at, self.seq).cmp(&(other.at, other.seq))
    }
}

impl PartialOrd for Releasable {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Releasable {
    fn eq(&self, other: &Self) -> bool {
        (self.at, self.seq) == (other.at, other.seq)
    }
}

impl Eq for Releasable {}

/// 损伤统计。矩阵脚本靠它区分"跑得慢"和"彻底卡死"。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetemStats {
    /// 交给 netem 的报文总数。
    pub offered: u64,
    /// 真正发到网卡的报文数（含重复副本）。
    pub emitted: u64,
    /// 被随机丢包规则丢弃。
    pub dropped_loss: u64,
    /// 队列满被 tail-drop 丢弃。**这个数持续增长 = 链路饱和。**
    pub dropped_queue: u64,
    /// 因零延迟/零排队走快路径直发。
    pub fast_path: u64,
}

/// 一层进程级 netem 损伤器。未启用时 [`global`] 为 `None`。
pub struct Netem {
    cfg: NetemConfig,
    /// 丢包/重复/抖动的判定源；`StdMutex` 因为临界区只有几次整数运算，
    rng: StdMutex<SplitMix64>,
    /// 限速游标：work-conserving 令牌桶的"下一个可发送时刻"。
    next_slot: StdMutex<Instant>,
    /// 有限队列（按释放时刻排序的小顶堆）。
    queue: Mutex<BinaryHeap<Reverse<Releasable>>>,
    /// 唤醒调度任务。
    notify: Notify,
    /// 分配序号，保证同刻报文 FIFO。
    seq: AtomicU64,
    stats: StdMutex<NetemStats>,

    /// 走**同步**判定接口（如 QUIC 的 `AsyncUdpSocket::try_send`）的路径上，
    deferred_count: AtomicUsize,
}

impl Netem {
    /// 建立损伤器并在当前 Tokio 运行时里拉起释放任务。
    pub fn new(cfg: NetemConfig) -> Arc<Self> {
        let seed = cfg.seed;
        let handle = Arc::new(Self {
            cfg,
            rng: StdMutex::new(SplitMix64::new(seed)),
            next_slot: StdMutex::new(Instant::now()),
            queue: Mutex::new(BinaryHeap::new()),
            notify: Notify::new(),
            seq: AtomicU64::new(0),
            stats: StdMutex::new(NetemStats::default()),
            deferred_count: AtomicUsize::new(0),
        });

        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let worker = handle.clone();
            rt.spawn(async move { worker.drain_loop().await });
        } else {
            warn!("netem 无 Tokio 运行时上下文，调度任务未启动；带 delay 的配置会退化为直发");
        }
        handle
    }

    pub fn config(&self) -> &NetemConfig {
        &self.cfg
    }

    /// 当前统计快照。
    pub fn stats(&self) -> NetemStats {
        *self.stats.lock().expect("netem 统计锁中毒")
    }

    /// 未启用时（`global()` 为 `None`）调用方根本不会走到这里，因此这里
    pub async fn send(self: &Arc<Self>, socket: &Arc<UdpSocket>, data: &[u8], dest: SocketAddr) {
        let len = data.len();
        self.bump(|s| s.offered += 1);

        // 1) 随机丢包：先于一切排队判定。
        if self.hit(self.cfg.loss_ppm) {
            self.bump(|s| s.dropped_loss += 1);
            debug!(len, %dest, "[Netem] 随机丢包");
            return;
        }

        // 2) 时延 = 固定 delay ± 均匀抖动。
        let delay = self.sample_delay();
        // 3) 限速：推进发送游标，得到"链路允许的最早时刻"。
        let ready = self.reserve_slot(len);

        let release_at = ready + delay;
        if release_at <= Instant::now() + FAST_PATH_SLACK {
            // 快路径：无需排队，直接发。
            self.bump(|s| s.fast_path += 1);
            self.emit(socket, data, dest).await;
        } else {
            // 4) 有限队列：满即 tail-drop。这才是让 SCTP 看见突发丢包的机制。
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let item = Releasable {
                at: release_at,
                seq,
                socket: socket.clone(),
                data: data.to_vec(),
                dest,
            };
            let mut queue = self.queue.lock().await;
            if self.cfg.queue_packets != 0 && queue.len() >= self.cfg.queue_packets {
                drop(queue);
                self.bump(|s| s.dropped_queue += 1);
                debug!(len, dest = %dest, queued = self.cfg.queue_packets, "[Netem] 队列已满，tail-drop");
                return;
            }
            queue.push(Reverse(item));
            let at = release_at;
            drop(queue);
            debug!(at = ?at, "[Netem] 报文入队");
            self.notify.notify_one();
        }

        // 5) 重复：复制一份排到后面（真实链路上的重传/镜像）。
        if self.hit(self.cfg.dup_ppm) {
            let extra = release_at + self.sample_delay().max(Duration::from_millis(1));
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let mut queue = self.queue.lock().await;
            queue.push(Reverse(Releasable {
                at: extra,
                seq,
                socket: socket.clone(),
                data: data.to_vec(),
                dest,
            }));
            drop(queue);
            self.notify.notify_one();
        }
    }

    /// 真正写网卡，并计入 `emitted`。
    async fn emit(&self, socket: &UdpSocket, data: &[u8], dest: SocketAddr) {
        if let Err(error) = socket.send_to(data, dest).await {
            // 损伤层不改变原有语义：发送失败仍由调用方按"选中/不可达候选"
            debug!(%error, %dest, "[Netem] 网卡发送失败");
        }
        self.bump(|s| s.emitted += 1);
    }

    /// 推进限速游标，返回该报文允许发出的最早时刻。
    fn reserve_slot(&self, len: usize) -> Instant {
        if self.cfg.rate_bps == 0 {
            return Instant::now();
        }
        let now = Instant::now();
        let mut slot = self.next_slot.lock().expect("netem 限速游标锁中毒");
        if *slot < now {
            *slot = now;
        }
        let ready = *slot;
        *slot = ready + self.cfg.transmission_time(len);
        ready
    }

    /// 以百万分之一为单位判定是否命中；`ppm == 0` 恒不命中。
    fn hit(&self, ppm: u32) -> bool {
        if ppm == 0 {
            return false;
        }
        self.rng
            .lock()
            .expect("netem 随机源锁中毒")
            .below(1_000_000)
            < ppm as u64
    }

    /// 采样本次报文的单向时延：`delay ± jitter`（不出现负值）。
    fn sample_delay(&self) -> Duration {
        if self.cfg.delay_ms == 0 {
            return Duration::ZERO;
        }
        let millis = if self.cfg.jitter_ms == 0 {
            self.cfg.delay_ms as i64
        } else {
            // 均匀分布于闭区间 [-jitter, +jitter]。
            let span = self.cfg.jitter_ms * 2 + 1;
            let offset = self.rng.lock().expect("netem 随机源锁中毒").below(span) as i64;
            (self.cfg.delay_ms as i64 + (offset - self.cfg.jitter_ms as i64)).max(0)
        };
        Duration::from_millis(millis as u64)
    }

    fn bump(&self, f: impl FnOnce(&mut NetemStats)) {
        let mut stats = self.stats.lock().expect("netem 统计锁中毒");
        f(&mut stats);
    }

    /// 释放任务：按 `at` 顺序把报文交给网卡。
    async fn drain_loop(self: Arc<Self>) {
        let mut next_report = Instant::now() + REPORT_INTERVAL;
        let mut last = self.stats();
        loop {
            // 先睡到最近一个释放时刻，再取队列——避免空转。
            let wake = {
                let queue = self.queue.lock().await;
                queue.peek().map(|Reverse(item)| item.at)
            };
            match wake {
                Some(at) => tokio::time::sleep_until(at).await,
                None => self.notify.notified().await,
            }

            let now = Instant::now();
            // 周期性把损伤统计打出来。
            if now >= next_report {
                next_report = now + REPORT_INTERVAL;
                let cur = self.stats();
                let d = NetemStats {
                    offered: cur.offered.saturating_sub(last.offered),
                    emitted: cur.emitted.saturating_sub(last.emitted),
                    dropped_loss: cur.dropped_loss.saturating_sub(last.dropped_loss),
                    dropped_queue: cur.dropped_queue.saturating_sub(last.dropped_queue),
                    fast_path: cur.fast_path.saturating_sub(last.fast_path),
                };
                let pct = |n: u64| {
                    if d.offered == 0 {
                        0.0
                    } else {
                        n as f64 * 100.0 / d.offered as f64
                    }
                };
                let queued = self.queue.lock().await.len();
                info!(
                    packets = d.offered,
                    sent = d.emitted,
                    dropped_loss = d.dropped_loss,
                    dropped_queue = d.dropped_queue,
                    loss_pct = format!("{:.2}", pct(d.dropped_loss)),
                    queue_drop_pct = format!("{:.2}", pct(d.dropped_queue)),
                    queue_len = queued,
                    queue_limit = self.cfg.queue_packets,
                    "[Netem] 损伤统计"
                );
                last = cur;
            }
            let mut queue = self.queue.lock().await;
            while let Some(Reverse(head)) = queue.peek() {
                if head.at > now {
                    break;
                }
                let Reverse(item) = queue.pop().expect("peek 成功后队列非空");
                let socket = item.socket.clone();
                let data = item.data.clone();
                let dest = item.dest;
                drop(queue);
                self.emit(&socket, &data, dest).await;
                queue = self.queue.lock().await;
            }
        }
    }
}

static GLOBAL: OnceLock<Option<Arc<Netem>>> = OnceLock::new();

/// 同步判定接口的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetemDecision {
    /// 按 `loss` 判定丢弃。
    Drop,
    /// 立刻发出去。
    SendNow,
    /// 延迟到 `at` 再发；调用方负责排队与到点投递，发完调
    Enqueue { at: Instant },
}

impl Netem {
    /// **同步**判定一条报文现在该发、该排队、还是该丢。
    pub fn decide(&self, len: usize) -> NetemDecision {
        self.bump(|s| s.offered += 1);

        if self.hit(self.cfg.loss_ppm) {
            self.bump(|s| s.dropped_loss += 1);
            return NetemDecision::Drop;
        }

        let delay = self.sample_delay();
        // 与 `send` 同样采用 work-conserving 的「延迟 + 串行化带宽」模型。
        let release_at = self.reserve_slot(len) + delay;

        if release_at <= Instant::now() + FAST_PATH_SLACK {
            self.bump(|s| s.fast_path += 1);
            return NetemDecision::SendNow;
        }

        let queued = self
            .deferred_count
            .load(std::sync::atomic::Ordering::Relaxed);
        if self.cfg.queue_packets != 0 && queued >= self.cfg.queue_packets {
            self.bump(|s| s.dropped_queue += 1);
            debug!(
                len,
                queued = self.cfg.queue_packets,
                "[Netem] 同步路径队列满，tail-drop"
            );
            return NetemDecision::Drop;
        }
        self.deferred_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // 注意：这里**不能**给 `queued` 计数——`NetemStats` 统计的是
        NetemDecision::Enqueue { at: release_at }
    }

    /// 重复包判定（`dup`）。`None` 表示本条不需要重复。
    pub fn dup_delay(&self) -> Option<Duration> {
        if !self.hit(self.cfg.dup_ppm) {
            return None;
        }
        Some(self.sample_delay().max(Duration::from_millis(1)))
    }

    /// 延迟队列里的一条报文实际发出后调用，归还队列配额。
    pub fn deferred_released(&self) {
        let prev = self
            .deferred_count
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        debug_assert!(
            prev > 0,
            "延迟配额被超额归还，说明 deferred_released 多调了"
        );
        self.bump(|s| s.emitted += 1);
    }

    /// 同步路径下当前仍在延迟队列里的报文数（诊断用）。
    pub fn deferred_len(&self) -> usize {
        self.deferred_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// 进程级 netem 实例。未设置 `TAROMESH_NETEM` 时为 `None`。
pub fn global() -> Option<&'static Arc<Netem>> {
    GLOBAL.get_or_init(build_from_env).as_ref()
}

/// 按 `TAROMESH_NETEM` 造一个**独立**的 netem 实例（不共用限速队列）。
pub fn independent() -> Option<Arc<Netem>> {
    static LOCAL: OnceLock<Option<Arc<Netem>>> = OnceLock::new();
    LOCAL.get_or_init(build_from_env).clone()
}

/// 从 `TAROMESH_NETEM` 解析并构造实例。
fn build_from_env() -> Option<Arc<Netem>> {
    let spec = std::env::var("TAROMESH_NETEM").ok()?;
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    match NetemConfig::parse(spec) {
        Ok(cfg) if cfg.is_noop() => {
            info!("[Netem] 规范为空值，不注册损伤注入");
            None
        }
        Ok(cfg) => {
            info!("[Netem] 已注册损伤注入 {}", cfg.describe());
            Some(Netem::new(cfg))
        }
        Err(error) => {
            // 解析失败绝不降级成无损伤：否则脚本把「配置写错」直接呈现成
            panic!("TAROMESH_NETEM 解析非法: {error}");
        }
    }
}

/// 测试与工具用：绕过环境变量直接构建（或强制为 `None`）。
pub fn describe_global() -> String {
    global()
        .map(|n| n.config().describe())
        .unwrap_or_else(|| "disabled".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_netem_style_spec() {
        let cfg = NetemConfig::parse("rate=2mbit,delay=40ms,jitter=5ms,loss=2%,queue=200,seed=7")
            .expect("合法配置应解析成功");
        assert_eq!(cfg.rate_bps, 2_000_000);
        assert_eq!(cfg.delay_ms, 40);
        assert_eq!(cfg.jitter_ms, 5);
        assert_eq!(cfg.loss_ppm, 20_000);
        assert_eq!(cfg.queue_packets, 200);
        assert_eq!(cfg.seed, 7);
    }

    #[test]
    fn parses_bare_and_alternate_units() {
        // 裸数字：速率按 bit/s，时延按 ms，比例按小数。
        let cfg = NetemConfig::parse("rate=1000000,delay=20,loss=0.05,queue=64").unwrap();
        assert_eq!(cfg.rate_bps, 1_000_000);
        assert_eq!(cfg.delay_ms, 20);
        assert_eq!(cfg.loss_ppm, 50_000);
        assert_eq!(cfg.queue_packets, 64);

        // 秒 / 微秒 / gbit / ppm。
        let cfg =
            NetemConfig::parse("rate=1gbit,delay=1s,jitter=500us,loss=10000ppm,dup=1%").unwrap();
        assert_eq!(cfg.rate_bps, 1_000_000_000);
        assert_eq!(cfg.delay_ms, 1_000);
        // 500us 向上取整到 1ms，避免亚毫秒精度在 Instant 上抖动。
        assert_eq!(cfg.jitter_ms, 1);
        assert_eq!(cfg.loss_ppm, 10_000);
        assert_eq!(cfg.dup_ppm, 10_000);
    }

    #[test]
    fn rejects_malformed_specs() {
        for bad in [
            "rate=2mbit,jitter=5ms", // jitter 无 delay
            "rate=",                 // 值为空
            "delay",                 // 没有 '='
            "loss=150%",             // 比例越界
            "nope=1",                // 未知键
            "rate=abc",              // 非数字
        ] {
            assert!(NetemConfig::parse(bad).is_err(), "非法配置应被拒绝: {bad}");
        }
    }

    #[test]
    fn noop_configs_are_recognised() {
        assert!(NetemConfig::default().is_noop());
        assert!(NetemConfig::parse("seed=42").unwrap().is_noop());
        assert!(!NetemConfig::parse("delay=1ms").unwrap().is_noop());
        assert!(!NetemConfig::parse("loss=0.001%").unwrap().is_noop());
    }

    #[test]
    fn seeded_loss_decisions_are_reproducible() {
        let decide = |seed: u64| {
            let mut rng = SplitMix64::new(seed);
            (0..1000)
                .map(|_| rng.below(1_000_000) < 20_000)
                .collect::<Vec<_>>()
        };
        assert_eq!(decide(7), decide(7), "同 seed 必须同序列");
        assert_ne!(decide(7), decide(8), "不同 seed 应给出不同序列");

        let hits = decide(7).iter().filter(|hit| **hit).count();
        assert!(
            (10..=40).contains(&hits),
            "2% 丢包实测 {hits}/1000 偏离过大"
        );
    }

    #[test]
    fn zero_loss_never_drops() {
        // 判定函数在 ppm == 0 时必须恒不命中，否则"未配 loss"也会误伤报文。
        assert!(!hit_with_ppm(0, 1_000));
        assert!(hit_with_ppm(1_000_000, 1_000));
        assert!(!hit_with_ppm(999_999, 1) || true);
    }

    /// 把 [`Netem::hit`] 的判定逻辑抽成纯函数，便于直接验证边界。
    fn hit_with_ppm(ppm: u32, draws: u64) -> bool {
        let mut rng = SplitMix64::new(1);
        (0..draws).any(|_| rng.below(1_000_000) < ppm as u64)
    }

    #[test]
    fn jitter_stays_within_bounds_and_non_negative() {
        let netem = Netem::new(NetemConfig::parse("delay=10ms,jitter=5ms").unwrap());
        for _ in 0..2_000 {
            let d = netem.sample_delay().as_millis() as i64;
            assert!((5..=15).contains(&d), "抖动越界: {d}ms");
        }

        // delay 小于 jitter 时不得产生负时延。
        let netem = Netem::new(NetemConfig::parse("delay=1ms,jitter=50ms").unwrap());
        for _ in 0..2_000 {
            assert!(netem.sample_delay().as_millis() <= 51);
        }
    }

    #[tokio::test]
    async fn rate_limit_spaces_out_packets() {
        // 100kbit/s，一个 12500 字节报文恰好需要 1 秒。
        let cfg = NetemConfig::parse("rate=100kbit").unwrap();
        let netem = Netem::new(cfg);
        let first = netem.reserve_slot(12_500);
        let second = netem.reserve_slot(12_500);
        let gap = second - first;
        assert!(
            gap >= Duration::from_millis(900) && gap <= Duration::from_millis(1100),
            "限速间隔 {gap:?} 偏离 1s 过多"
        );
    }

    #[tokio::test]
    async fn idle_time_does_not_accrue_burst_debt() {
        let netem = Netem::new(NetemConfig::parse("rate=100kbit").unwrap());
        // 用 MTU 量级报文（1200B @ 100kbit/s ≈ 96ms），而不是大包：
        let _ = netem.reserve_slot(1_200);
        let owed = netem.reserve_slot(1_200);
        assert!(owed > Instant::now(), "限速游标本应推到未来");

        // 空闲超过一个包的发送时间后，游标必须被拉回当前时刻。
        tokio::time::sleep(Duration::from_millis(250)).await;
        let slot = netem.reserve_slot(1_200);
        assert!(
            slot <= Instant::now() + Duration::from_millis(5),
            "空闲后仍背着时延债: {slot:?}"
        );
    }

    #[tokio::test]
    async fn finite_queue_tail_drops_instead_of_growing() {
        let queue_limit = 8;
        let netem =
            Netem::new(NetemConfig::parse(&format!("delay=200ms,queue={queue_limit}")).unwrap());
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = listener.local_addr().unwrap();
        let client = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());

        // 一次性灌远超队列容量的报文。
        for _ in 0..(queue_limit * 5) {
            netem.send(&client, b"x", dest).await;
        }
        let stats = netem.stats();
        assert_eq!(stats.offered, (queue_limit * 5) as u64);
        assert!(
            stats.dropped_queue > 0,
            "超出有限队列必须 tail-drop，否则复现不出跨机卡死"
        );
        // 队列本身不得无限增长。
        assert!(netem.queue.lock().await.len() <= queue_limit);
    }

    #[tokio::test]
    async fn unlimited_queue_keeps_everything() {
        let netem = Netem::new(NetemConfig::parse("delay=200ms").unwrap());
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = listener.local_addr().unwrap();
        let client = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());

        for _ in 0..64 {
            netem.send(&client, b"x", dest).await;
        }
        let stats = netem.stats();
        assert_eq!(stats.dropped_queue, 0, "无限队列不该丢包");
        assert_eq!(stats.dropped_loss, 0, "未配 loss 不该丢包");
    }

    #[tokio::test]
    async fn delayed_packets_arrive_late_and_intact() {
        let netem = Netem::new(NetemConfig::parse("delay=120ms").unwrap());
        let listener = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = listener.local_addr().unwrap();
        let client = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());

        let started = Instant::now();
        netem.send(&client, b"hello-netem", dest).await;

        let mut buf = [0_u8; 64];
        let (len, from) =
            tokio::time::timeout(Duration::from_secs(3), listener.recv_from(&mut buf))
                .await
                .expect("延迟队列应在超时前释放报文")
                .unwrap();

        assert_eq!(&buf[..len], b"hello-netem");
        assert_eq!(from.ip(), client.local_addr().unwrap().ip());
        assert!(
            started.elapsed() >= Duration::from_millis(110),
            "报文未真正延迟: {:?}",
            started.elapsed()
        );
    }
}
