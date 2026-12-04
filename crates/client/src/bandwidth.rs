//! 带宽统计与定时反馈（阶段一）。

use common::i18n::tf;
use portable_atomic::AtomicU64;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};

/// 服务类别：决定计数的方向语义与反馈标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ServiceKind {
    /// 发布服务（本端把本地服务发布出去）。
    Publish,
    /// 访问服务（本端作为访客访问对端服务）。
    Access,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::Publish => "publish",
            ServiceKind::Access => "access",
        }
    }

    /// 反向解析（配置回读、日志聚合用）。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "publish" => Some(ServiceKind::Publish),
            "access" => Some(ServiceKind::Access),
            _ => None,
        }
    }
}

/// 一条服务的累计 + 本周期增量。
#[derive(Debug, Default)]
pub struct Counters {
    total_up: AtomicU64,
    total_down: AtomicU64,
    /// 上次反馈时已结算的累计值；下一次反馈的增量 = 累计 - 本值。
    settled_up: AtomicU64,
    settled_down: AtomicU64,
}

impl Counters {
    /// 热路径累加上行：单个 relaxed 原子加，无锁无分配。
    #[inline]
    pub fn record_up(&self, bytes: u64) {
        self.total_up.fetch_add(bytes, Ordering::Relaxed);
    }

    /// 热路径累加下行。
    #[inline]
    pub fn record_down(&self, bytes: u64) {
        self.total_down.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// 一条服务的带宽反馈数据（按速率，字节/秒）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BandwidthSample {
    pub service_id: String,
    pub kind: ServiceKind,
    /// 反馈周期长度（秒），速率 = 字节数 / 该值。
    pub interval_secs: f64,
    /// 本周期上传字节数。
    pub bytes_up: u64,
    /// 本周期下载字节数。
    pub bytes_down: u64,
    /// 上传速率（字节/秒）。
    pub bytes_up_per_sec: f64,
    /// 下载速率（字节/秒）。
    pub bytes_down_per_sec: f64,
    /// 自进程启动以来的累计上传字节数。
    pub total_up: u64,
    /// 自进程启动以来的累计下载字节数。
    pub total_down: u64,
}

/// 统计开关与容器。
#[derive(Debug, Clone)]
pub struct BandwidthTracker {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    /// 开关单独 `Arc` 出去，让数据面持有的 [`BandwidthSink`] 能直接读它，
    enabled: Arc<AtomicBool>,
    /// 反馈间隔（毫秒）。存毫秒是因为 `AtomicU64` 只有整数可用，
    interval_ms: AtomicU64,
    /// 用标准库 `Mutex` 而非 tokio 的：临界区内只有哈希表查找与原子读，
    counters: Mutex<HashMap<(ServiceKind, String), Arc<Counters>>>,
}

impl Default for BandwidthTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl BandwidthTracker {
    /// 新建统计器：默认**关闭**。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                enabled: Arc::new(AtomicBool::new(false)),
                interval_ms: AtomicU64::new(DEFAULT_INTERVAL.as_millis() as u64),
                counters: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// 取某条服务的计数值；不存在则新建。
    fn counters(&self, kind: ServiceKind, service_id: &str) -> Arc<Counters> {
        let mut guard = self
            .inner
            .counters
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        // 键是 `(kind, String)`，查询本身要临时构造一次拥有的键。
        Arc::clone(
            guard
                .entry((kind, service_id.to_owned()))
                .or_insert_with(|| Arc::new(Counters::default())),
        )
    }

    /// 开关标志的共享句柄，供数据面读取（写入仍走 [`Self::set_enabled`]）。
    fn enabled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.inner.enabled)
    }

    /// 为一条服务解析计数句柄（建链时调用一次，热路径只做原子加）。
    pub fn bind_counters(
        &self,
        kind: ServiceKind,
        service_id: &str,
    ) -> (Arc<AtomicBool>, Arc<Counters>) {
        (self.enabled_flag(), self.counters(kind, service_id))
    }

    /// 统计总开关。**默认 false**——热路径上的原子加不是免费的。
    pub fn is_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::Relaxed)
    }

    /// 运行时开关统计，可随时开/关。
    pub fn set_enabled(&self, enabled: bool) {
        self.inner.enabled.store(enabled, Ordering::Relaxed);
    }

    /// 反馈间隔；小于 100ms 会被夹到 100ms，避免把反馈变成忙等。
    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.inner.interval_ms.load(Ordering::Relaxed))
    }

    /// 运行时改反馈间隔，立即对下一个周期生效。
    pub fn set_interval(&self, interval: Duration) {
        let ms = interval.as_millis().max(MIN_INTERVAL.as_millis()) as u64;
        self.inner.interval_ms.store(ms, Ordering::Relaxed);
    }

    /// 记录一次上传（客户端 → 对端方向）。关闭时是空操作。
    pub fn record_upload(&self, kind: ServiceKind, service_id: &str, bytes: u64) {
        if !self.is_enabled() || bytes == 0 {
            return;
        }
        self.counters(kind, service_id)
            .total_up
            .fetch_add(bytes, Ordering::Relaxed);
    }

    /// 记录一次下载（对端 → 客户端方向）。关闭时是空操作。
    pub fn record_download(&self, kind: ServiceKind, service_id: &str, bytes: u64) {
        if !self.is_enabled() || bytes == 0 {
            return;
        }
        self.counters(kind, service_id)
            .total_down
            .fetch_add(bytes, Ordering::Relaxed);
    }

    /// 结算并返回本周期样本；同时把结算点推进到当前累计值。
    pub fn drain_samples(&self) -> Vec<BandwidthSample> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let interval_secs = self.interval().as_secs_f64().max(f64::MIN_POSITIVE);
        let guard = self
            .inner
            .counters
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut samples = Vec::with_capacity(guard.len());
        for ((kind, service_id), counters) in guard.iter() {
            let total_up = counters.total_up.load(Ordering::Relaxed);
            let total_down = counters.total_down.load(Ordering::Relaxed);
            // settled_* 用 swap 原子推进：多线程同时 drain 也只结算一次。
            let settled_up = counters.settled_up.swap(total_up, Ordering::Relaxed);
            let settled_down = counters.settled_down.swap(total_down, Ordering::Relaxed);
            samples.push(BandwidthSample {
                service_id: service_id.clone(),
                kind: *kind,
                interval_secs,
                bytes_up: total_up.saturating_sub(settled_up),
                bytes_down: total_down.saturating_sub(settled_down),
                bytes_up_per_sec: total_up.saturating_sub(settled_up) as f64 / interval_secs,
                bytes_down_per_sec: total_down.saturating_sub(settled_down) as f64 / interval_secs,
                total_up,
                total_down,
            });
        }
        samples.sort_by(|left, right| {
            (left.kind, &left.service_id).cmp(&(right.kind, &right.service_id))
        });
        samples
    }

    /// 丢弃某条服务的计数（服务被删除时调用，避免 Map 无限增长）。
    pub fn forget(&self, kind: ServiceKind, service_id: &str) {
        self.inner
            .counters
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&(kind, service_id.to_owned()));
    }

    /// 当前已知的服务 ID 列表（按类别）。
    pub fn tracked(&self) -> Vec<(ServiceKind, String)> {
        let guard = self
            .inner
            .counters
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut items: Vec<_> = guard.keys().cloned().collect();
        items.sort();
        items
    }

    /// 已开启时启动定时反馈任务；返回 `None` 表示当前关闭（未开任务）。
    pub fn spawn_feedback_loop<F>(&self, on_sample: F) -> Option<tokio::task::JoinHandle<()>>
    where
        F: Fn(Vec<BandwidthSample>) + Send + Sync + 'static,
    {
        if !self.is_enabled() {
            return None;
        }
        let tracker = self.clone();
        Some(tokio::spawn(async move {
            while tracker.is_enabled() {
                // 每轮醒来都重读间隔：set_interval 因此能立即生效。
                tokio::time::sleep(tracker.interval()).await;
                if !tracker.is_enabled() {
                    break;
                }
                let samples = tracker.drain_samples();
                if !samples.is_empty() {
                    on_sample(samples);
                }
            }
        }))
    }
}

/// 默认反馈间隔。
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);

/// 反馈间隔下限：低于 100ms 只会把反馈任务变成忙等，没有实用价值。
pub const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// 监管循环的轮询间隔。刻意比反馈间隔短得多：开关切换的响应延迟就在这个量级。
const MONITOR_TICK: Duration = Duration::from_millis(200);

// ---------- 会话归属账本 ----------

/// 会话归属：`session_id` → 已解析的计数落点。
#[derive(Default)]
pub struct SessionLedger {
    entries: Mutex<HashMap<String, Arc<crate::proxy::BandwidthSink>>>,
}

impl SessionLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记会话的计数落点；已存在时以新值为准（会话 ID 被复用的情形）。
    pub fn bind_sink(&self, session_id: &str, sink: Arc<crate::proxy::BandwidthSink>) {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(session_id.to_owned(), sink);
    }

    /// 查会话的计数落点；未登记返回 `None`（调用方跳过统计，不做任何推断）。
    pub fn lookup(&self, session_id: &str) -> Option<Arc<crate::proxy::BandwidthSink>> {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(session_id)
            .cloned()
    }

    /// 会话结束，丢弃归属（否则账本会随长连接无限增长）。
    pub fn forget(&self, session_id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session_id);
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------- 运行时监管 ----------

/// 反馈任务监管器：让"运行时随时开启/取消"真正可用。
pub struct BandwidthSupervisor {
    /// 统计器本体。包在 `Arc` 里是给数据面用的：帧处理与各监听器要各自持有
    tracker: Arc<BandwidthTracker>,
    handle: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    on_sample: std::sync::Arc<dyn Fn(Vec<BandwidthSample>) + Send + Sync>,
    /// 最近一轮结算出的各服务速率（字节/秒）。`drain_samples` 是结算式的，
    latest: Arc<Mutex<HashMap<(ServiceKind, String), (u64, u64)>>>,
}

impl BandwidthSupervisor {
    /// 用给定回调构造。
    pub fn new<F>(tracker: BandwidthTracker, on_sample: F) -> Self
    where
        F: Fn(Vec<BandwidthSample>) + Send + Sync + 'static,
    {
        Self {
            tracker: Arc::new(tracker),
            handle: tokio::sync::Mutex::new(None),
            on_sample: std::sync::Arc::new(on_sample),
            latest: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 最近一轮各服务的实时速率 `(kind, service_id, up, down)`，单位字节/秒。
    pub fn latest_rates(&self) -> Vec<(ServiceKind, String, u64, u64)> {
        if !self.tracker.is_enabled() {
            return Vec::new();
        }
        let guard = self
            .latest
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut items: Vec<_> = guard
            .iter()
            .map(|((kind, id), (up, down))| (*kind, id.clone(), *up, *down))
            .collect();
        items.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
        items
    }

    /// 按环境变量构造（`TAROMESH_BANDWIDTH` / `TAROMESH_BANDWIDTH_INTERVAL`）。
    pub fn from_env<F>(on_sample: F) -> Self
    where
        F: Fn(Vec<BandwidthSample>) + Send + Sync + 'static,
    {
        let tracker = BandwidthTracker::new();
        if let Some(interval) = interval_from_env() {
            tracker.set_interval(interval);
        }
        tracker.set_enabled(enabled_from_env());
        Self::new(tracker, on_sample)
    }

    /// 共享的统计器句柄。`Arc` 让数据面（帧处理、各监听器）能各自持有同一份
    pub fn tracker(&self) -> &Arc<BandwidthTracker> {
        &self.tracker
    }

    /// 运行时开关：开启则确保反馈任务在跑，关闭则撤销。
    pub async fn set_enabled(&self, enabled: bool) {
        self.tracker.set_enabled(enabled);
        self.sync_task().await;
    }

    /// 起一次后台监管循环（进程生命周期内只需调一次）。
    pub fn spawn_monitor(self: &Arc<Self>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(MONITOR_TICK).await;
                this.sync_task().await;
            }
        });
    }

    /// 按当前开关状态让反馈任务与开关保持一致。
    async fn sync_task(&self) {
        let mut guard = self.handle.lock().await;
        match (self.tracker.is_enabled(), guard.is_some()) {
            (true, false) => {
                let callback = std::sync::Arc::clone(&self.on_sample);
                let latest = Arc::clone(&self.latest);
                *guard = self.tracker.spawn_feedback_loop(move |samples| {
                    if let Ok(mut map) = latest.lock() {
                        for sample in &samples {
                            map.insert(
                                (sample.kind, sample.service_id.clone()),
                                (
                                    sample.bytes_up_per_sec.round() as u64,
                                    sample.bytes_down_per_sec.round() as u64,
                                ),
                            );
                        }
                    }
                    callback(samples);
                });
            }
            (false, true) => {
                if let Some(handle) = guard.take() {
                    handle.abort();
                }
            }
            _ => {}
        }
    }
}

/// 从环境变量读取初始开关：`TAROMESH_BANDWIDTH=1` 开启。
pub fn enabled_from_env() -> bool {
    matches!(std::env::var("TAROMESH_BANDWIDTH").as_deref(), Ok("1"))
}

/// 从环境变量读取初始反馈间隔（秒）：`TAROMESH_BANDWIDTH_INTERVAL`。
pub fn interval_from_env() -> Option<Duration> {
    std::env::var("TAROMESH_BANDWIDTH_INTERVAL")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

/// 样本的一行可读文本（管理命令的输出形态）。
pub fn format_sample(sample: &BandwidthSample) -> String {
    tf(
        "{service}: up {up} KB/s (cycle {up_bytes} B, {secs}s)  down {down} KB/s (cycle {down_bytes} B, {secs}s)  total {total_up}/{total_down}",
        &[
            ("service", &describe(sample.kind, &sample.service_id)),
            ("up", &format!("{:.1}", sample.bytes_up_per_sec / 1024.0)),
            ("up_bytes", &sample.bytes_up.to_string()),
            ("down", &format!("{:.1}", sample.bytes_down_per_sec / 1024.0)),
            ("down_bytes", &sample.bytes_down.to_string()),
            ("secs", &sample.interval_secs.to_string()),
            ("total_up", &sample.total_up.to_string()),
            ("total_down", &sample.total_down.to_string()),
        ],
    )
}

/// 统计条目的可读标签：`publish:<id>` / `access:<id>`。
pub fn describe(kind: ServiceKind, service_id: &str) -> String {
    format!("{}:{service_id}", kind.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_is_disabled_by_default() {
        let tracker = BandwidthTracker::new();
        assert!(!tracker.is_enabled(), "统计必须默认关闭");
        // 关闭时 record 是空操作，drain 也不产出样本。
        tracker.record_upload(ServiceKind::Publish, "p1", 1000);
        tracker.record_download(ServiceKind::Publish, "p1", 2000);
        assert!(tracker.drain_samples().is_empty(), "关闭时不应有样本");
    }

    #[test]
    fn enabled_tracker_accumulates_both_directions() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.record_upload(ServiceKind::Publish, "p1", 1000);
        tracker.record_download(ServiceKind::Publish, "p1", 2500);
        tracker.record_upload(ServiceKind::Access, "a1", 700);
        tracker.record_download(ServiceKind::Access, "a1", 300);

        let samples = tracker.drain_samples();
        assert_eq!(samples.len(), 2, "两条服务各一条样本");
        let publish = samples
            .iter()
            .find(|sample| sample.kind == ServiceKind::Publish)
            .expect("发布样本");
        assert_eq!(publish.bytes_up, 1000);
        assert_eq!(publish.bytes_down, 2500);
        assert_eq!(publish.total_up, 1000);
        assert_eq!(publish.total_down, 2500);
    }

    #[test]
    fn drain_reports_incremental_not_cumulative() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.set_interval(Duration::from_secs(2));
        tracker.record_upload(ServiceKind::Publish, "p1", 1000);

        let first = tracker.drain_samples();
        assert_eq!(first[0].bytes_up, 1000);
        assert!(
            (first[0].bytes_up_per_sec - 500.0).abs() < 1e-6,
            "1000B/2s = 500B/s"
        );

        // 第二轮只新增 500：增量应为 500，但总量仍为 1500。
        tracker.record_upload(ServiceKind::Publish, "p1", 500);
        let second = tracker.drain_samples();
        assert_eq!(second[0].bytes_up, 500, "反馈的是本周期增量");
        assert_eq!(second[0].total_up, 1500, "累计量不减");
        assert!((second[0].bytes_up_per_sec - 250.0).abs() < 1e-6);
    }

    #[test]
    fn runtime_toggle_can_stop_and_resume_counting() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.record_upload(ServiceKind::Publish, "p1", 100);
        assert_eq!(tracker.drain_samples()[0].bytes_up, 100);

        tracker.set_enabled(false);
        tracker.record_upload(ServiceKind::Publish, "p1", 999);
        assert!(tracker.drain_samples().is_empty(), "关掉后不再产出样本");

        tracker.set_enabled(true);
        let resumed = tracker.drain_samples();
        assert_eq!(resumed[0].bytes_up, 0, "关闭期间的流量不计入");
        assert_eq!(resumed[0].total_up, 100, "累计值保留");
    }

    #[test]
    fn interval_is_clamped_and_readable() {
        let tracker = BandwidthTracker::new();
        tracker.set_interval(Duration::from_micros(1));
        assert_eq!(tracker.interval(), MIN_INTERVAL, "过小的间隔应夹到下限");
        tracker.set_interval(Duration::from_secs(9));
        assert_eq!(tracker.interval(), Duration::from_secs(9));
    }

    #[test]
    fn zero_bytes_creates_no_entry_at_all() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.record_upload(ServiceKind::Access, "a1", 0);
        // 不该在反馈里出现一个恒为 0 的样本。
        assert!(tracker.drain_samples().is_empty(), "没有流量就不该产出样本");
        assert!(tracker.tracked().is_empty());
    }

    #[test]
    fn forget_drops_counters() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.record_upload(ServiceKind::Publish, "gone", 10);
        assert_eq!(tracker.tracked().len(), 1);
        tracker.forget(ServiceKind::Publish, "gone");
        assert!(tracker.tracked().is_empty(), "服务删除后不应残留计数");
        assert!(tracker.drain_samples().is_empty());
    }

    #[test]
    fn kind_labels_round_trip() {
        assert_eq!(
            ServiceKind::parse(ServiceKind::Publish.as_str()),
            Some(ServiceKind::Publish)
        );
        assert_eq!(
            ServiceKind::parse(ServiceKind::Access.as_str()),
            Some(ServiceKind::Access)
        );
        assert_eq!(ServiceKind::parse("nope"), None);
    }

    #[tokio::test]
    async fn feedback_loop_only_starts_when_enabled() {
        let tracker = BandwidthTracker::new();
        assert!(
            tracker.spawn_feedback_loop(|_| {}).is_none(),
            "关闭时不应启动反馈任务"
        );

        tracker.set_enabled(true);
        tracker.set_interval(MIN_INTERVAL);
        let fired = Arc::new(AtomicU64::new(0));
        let counter = fired.clone();
        let handle = tracker
            .spawn_feedback_loop(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
            })
            .expect("开启后应能启动反馈任务");
        tokio::time::sleep(MIN_INTERVAL * 4).await;
        // 运行中关掉 → 任务自行退出，不再回调。
        tracker.set_enabled(false);
        let seen = fired.load(Ordering::Relaxed);
        tokio::time::sleep(MIN_INTERVAL * 3).await;
        assert_eq!(fired.load(Ordering::Relaxed), seen, "关闭后不应再回调");
        let _ = handle.await;
    }

    // ---------- 账本 ----------

    #[test]
    fn ledger_binds_looks_up_and_forgets() {
        let ledger = SessionLedger::new();
        assert!(ledger.is_empty());
        assert!(ledger.lookup("s1").is_none(), "未登记会话不应有归属");

        // 用两个不同归属的落点区分"覆盖写"是否生效。
        let tracker = Arc::new(BandwidthTracker::new());
        tracker.set_enabled(true);
        let (enabled_a, counters_a) = tracker.bind_counters(ServiceKind::Publish, "p1");
        let (enabled_b, counters_b) = tracker.bind_counters(ServiceKind::Access, "a1");
        let sink_a = Arc::new(crate::proxy::BandwidthSink::from_parts(
            enabled_a, counters_a,
        ));
        let sink_b = Arc::new(crate::proxy::BandwidthSink::from_parts(
            enabled_b, counters_b,
        ));

        ledger.bind_sink("s1", Arc::clone(&sink_a));
        assert_eq!(ledger.len(), 1);
        // 落到 p1 的字节不应被记到 a1 上：证明账本绑的确实是各自的计数器。
        ledger.lookup("s1").unwrap().record_upload(100);
        let after_first = tracker.drain_samples();
        let publish = after_first
            .iter()
            .find(|sample| sample.service_id == "p1")
            .expect("应出现 p1 样本");
        let access_first = after_first
            .iter()
            .find(|sample| sample.service_id == "a1")
            .expect("a1 的条目在建链时就已建立");
        assert_eq!(publish.total_up, 100);
        assert_eq!(access_first.total_up, 0, "未写入的计数器应保持 0");

        // 重复绑定以新值为准。
        ledger.bind_sink("s1", Arc::clone(&sink_b));
        assert_eq!(ledger.len(), 1, "重复绑定不应新增条目");
        ledger.lookup("s1").unwrap().record_upload(50);
        let samples = tracker.drain_samples();
        let access = samples
            .iter()
            .find(|sample| sample.service_id == "a1")
            .expect("应能按服务定位样本");
        assert_eq!(access.total_up, 50);
        assert_eq!(access.kind, ServiceKind::Access);

        ledger.forget("s1");
        assert!(ledger.lookup("s1").is_none());
        assert!(ledger.is_empty(), "关闭后账本必须清空，否则长连接会撑爆它");
    }

    // ---------- 监管器 ----------

    #[tokio::test]
    async fn supervisor_starts_and_stops_feedback_at_runtime() {
        let tracker = BandwidthTracker::new();
        tracker.set_interval(MIN_INTERVAL);
        let fired = Arc::new(AtomicU64::new(0));
        let counter = fired.clone();
        let supervisor = Arc::new(BandwidthSupervisor::new(
            tracker,
            move |samples: Vec<BandwidthSample>| {
                assert!(!samples.is_empty(), "开启期间应能收到样本");
                counter.fetch_add(samples.len() as u64, Ordering::Relaxed);
            },
        ));
        supervisor.spawn_monitor();

        // 默认关闭：监管循环跑着也不该有反馈。
        tokio::time::sleep(MONITOR_TICK * 3).await;
        assert_eq!(fired.load(Ordering::Relaxed), 0, "默认关闭时不得回调");

        // 运行时开启 → 监管器应把反馈任务拉起来。
        supervisor.set_enabled(true).await;
        assert!(supervisor.tracker().is_enabled());
        // 开启期间要有流量才有样本可反馈（无流量时回调不该被空样本刷屏）。
        supervisor
            .tracker()
            .record_upload(ServiceKind::Publish, "p1", 512);
        tokio::time::sleep(MONITOR_TICK * 8).await;
        assert!(fired.load(Ordering::Relaxed) > 0, "开启后应收到反馈");

        // 运行时关闭 → 停止回调。
        supervisor.set_enabled(false).await;
        assert!(!supervisor.tracker().is_enabled());
        tokio::time::sleep(MONITOR_TICK * 3).await;
        let settled = fired.load(Ordering::Relaxed);
        tokio::time::sleep(MONITOR_TICK * 4).await;
        assert_eq!(
            fired.load(Ordering::Relaxed),
            settled,
            "关闭后监管器应撤销反馈任务"
        );

        // 再次开启必须能重新拉起（这正是"反馈任务自行退出后无人重启"的老坑）。
        supervisor.set_enabled(true).await;
        supervisor
            .tracker()
            .record_upload(ServiceKind::Publish, "p1", 512);
        tokio::time::sleep(MONITOR_TICK * 8).await;
        assert!(
            fired.load(Ordering::Relaxed) > settled,
            "关闭后应能再次开启并恢复反馈"
        );
    }

    #[tokio::test]
    async fn supervisor_set_enabled_is_idempotent() {
        let tracker = BandwidthTracker::new();
        tracker.set_interval(MIN_INTERVAL);
        let supervisor = Arc::new(BandwidthSupervisor::new(tracker, |_| {}));
        supervisor.spawn_monitor();

        // 重复开：不会叠加出多个反馈任务。
        for _ in 0..3 {
            supervisor.set_enabled(true).await;
        }
        tokio::time::sleep(MONITOR_TICK * 4).await;
        // 重复关也不会 panic 或泄漏任务。
        for _ in 0..3 {
            supervisor.set_enabled(false).await;
        }
        assert!(!supervisor.tracker().is_enabled());
    }

    #[test]
    fn env_helpers_default_to_off() {
        assert!(!enabled_from_env(), "未设置 TAROMESH_BANDWIDTH 时必须关闭");
        assert!(interval_from_env().is_none());
    }

    #[test]
    fn sample_text_carries_both_directions() {
        let tracker = BandwidthTracker::new();
        tracker.set_enabled(true);
        tracker.set_interval(Duration::from_secs(1));
        tracker.record_upload(ServiceKind::Publish, "p1", 2048);
        tracker.record_download(ServiceKind::Publish, "p1", 4096);
        let text = format_sample(&tracker.drain_samples()[0]);
        assert!(text.contains("publish:p1"), "{text}");
        assert!(
            text.contains("上行 2.0 KB/s") || text.contains("up 2.0 KB/s"),
            "{text}"
        );
        assert!(
            text.contains("下行 4.0 KB/s") || text.contains("down 4.0 KB/s"),
            "{text}"
        );
    }
}
