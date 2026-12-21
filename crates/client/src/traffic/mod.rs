//! 节点侧流量规则的运行状态。
//!
//! 规则是否命中由 [`traffic_policy`] 决定；这里保存跨连接共享的限速桶和额度
//! 计数。设计约束：
//! - 无规则时数据面只做「一次原子读 + 一次速率计量原子加」，不拿锁、不写盘；
//! - 规则变更/额度触发/跨日只在 `refresh()` 里重新编译，命中约束的连接每块
//!   只读共享状态；
//! - 用量落盘永远不持有 `saved_usage` 锁，由后台阻塞线程写，不反压转发路径；
//! - 观测（peer 列表/速度/当日流量）独立于规则开关，规则为空时也能看到对象。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, RwLock, Weak,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use portable_atomic::AtomicU64;
use traffic_policy::{Contribution, Direction, Effective, QuotaCharge, RuleId, RuleSet, Subject};

/// 已观测对象与速度表的上限，避免长时间运行后无界增长。
const MAX_TRACKED_PEERS: usize = 2048;
/// 规则限速桶表上限（只保留仍被连接引用的弱引用）。
const MAX_RULE_GATES: usize = 4096;
/// 观测对象/速度记录保留时长，与用量文件保留 7 天一致。
const PEER_RETENTION_SECS: u64 = 7 * 24 * 3600;
/// 单个桶最多保留 60s 的等待切片，避免 Duration 极大值；循环会继续等。
const MAX_WAIT_SLICE_SECS: f64 = 60.0;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RuleGateKey {
    rule_id: RuleId,
    peer_id: String,
    direction: Direction,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct QuotaKey {
    rule_id: RuleId,
    peer_id: String,
    day: u64,
}

struct QuotaCounter {
    used: AtomicU64,
    limit: AtomicU64,
    key: QuotaKey,
    owner: Weak<TrafficManager>,
}

impl Drop for QuotaCounter {
    fn drop(&mut self) {
        // 连接关闭时把最后一段用量交回内存表；这里只拿短暂内存锁，后台任务
        // 负责写盘。规则被临时删除也保留用量，避免“删规则再建同名规则”重置额度。
        if let Some(owner) = self.owner.upgrade() {
            let used = self.used.load(Ordering::Relaxed);
            let mut saved = owner.saved_usage.lock().expect("用量表锁中毒");
            let entry = saved.entry(self.key.clone()).or_insert(0);
            if *entry < used {
                *entry = used;
                owner.mark_usage_dirty();
            }
        }
    }
}

impl QuotaCounter {
    fn charge(&self, bytes: u64) {
        self.used.fetch_add(bytes, Ordering::Relaxed);
    }

    fn exhausted(&self) -> bool {
        self.used.load(Ordering::Relaxed) >= self.limit.load(Ordering::Relaxed)
    }

    fn set_limit(&self, bytes: u64) {
        self.limit.store(bytes, Ordering::Relaxed);
    }
}

/// 按规则 + 对象 + 方向的令牌桶。同一规则命中同一对象的全部服务、全部连接
/// 共用一个桶，所以限制的是该规则下的合计速率（上下行各一份）。
struct RateGate {
    state: Mutex<GateState>,
    /// 与同一管理器下所有桶共享；规则变化/限速调整时唤醒等待者。
    changed: Arc<tokio::sync::Notify>,
}

struct GateState {
    rate_kbps: Option<u32>,
    /// 可以为负：负值表示已经预约、但尚未等待补足的字节。先预约再等待，
    /// 后到的连接会排在已有欠账之后。
    tokens: f64,
    updated: Instant,
}

impl RateGate {
    fn new(rate_kbps: Option<u32>, changed: Arc<tokio::sync::Notify>) -> Self {
        let tokens = capacity(rate_kbps);
        Self {
            state: Mutex::new(GateState {
                rate_kbps,
                tokens,
                updated: Instant::now(),
            }),
            changed,
        }
    }

    fn set_rate(&self, rate_kbps: Option<u32>) {
        {
            let mut state = self.lock();
            refill(&mut state);
            state.rate_kbps = rate_kbps;
            let cap = capacity(rate_kbps);
            if rate_kbps.is_none() || state.tokens > cap {
                state.tokens = cap;
            }
        }
        // 唤醒正在等待旧速率的连接，让它们按新速率重算等待时间或直接放行。
        self.changed.notify_waiters();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().expect("限速桶锁中毒")
    }
}

/// 取消等待时退回已预约但未发送的令牌，避免在共享桶里留下别人的欠账。
struct GateReservation<'a> {
    gates: &'a [Arc<RateGate>],
    bytes: f64,
    armed: bool,
}

impl Drop for GateReservation<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for gate in self.gates {
            let mut state = gate.lock();
            refill(&mut state);
            let cap = capacity(state.rate_kbps);
            state.tokens = (state.tokens + self.bytes).min(cap);
        }
    }
}

/// 一次性预约多个桶（多条命中规则各限一份速率），等待到全部桶都还清欠账。
/// 任何一条规则提速/删除都会通过共享 Notify 唤醒；future 被取消时令牌退回。
async fn acquire_gates(gates: &[Arc<RateGate>], bytes: u64) {
    if bytes == 0 || gates.is_empty() {
        return;
    }
    let reserved = bytes as f64;
    for gate in gates {
        let mut state = gate.lock();
        refill(&mut state);
        if state.rate_kbps.is_some() {
            state.tokens -= reserved;
        }
    }
    let mut guard = GateReservation {
        gates,
        bytes: reserved,
        armed: true,
    };
    loop {
        let notified = gates[0].changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let mut wait = Duration::ZERO;
        for gate in gates {
            let mut state = gate.lock();
            refill(&mut state);
            let Some(rate) = state.rate_kbps else {
                continue;
            };
            if state.tokens < 0.0 {
                let bytes_per_sec = capacity(Some(rate));
                let debt = Duration::from_secs_f64(
                    (-state.tokens / bytes_per_sec).min(MAX_WAIT_SLICE_SECS),
                );
                if debt > wait {
                    wait = debt;
                }
            }
        }
        if wait.is_zero() {
            guard.armed = false;
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = &mut notified => {}
        }
    }
}

fn unique_tmp(path: &Path) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("traffic");
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()))
}

/// 原子写文件：临时文件名带进程/序号，避免并发写互相覆盖。
/// Windows 上 `rename` 不能覆盖已有文件，才退化为先删后改名；Unix 上直接
/// `rename` 覆盖，不存在删旧后崩溃丢文件的窗口。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let tmp = unique_tmp(path);
    {
        use std::io::Write;
        let mut file = fs::File::create(&tmp)
            .map_err(|error| format!("创建 {} 失败: {error}", tmp.display()))?;
        if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("写入 {} 失败: {error}", tmp.display()));
        }
    }
    #[cfg(windows)]
    if path.exists() {
        if let Err(error) = fs::remove_file(path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("替换 {} 失败: {error}", path.display()));
        }
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换 {} 失败: {error}", path.display()));
    }
    Ok(())
}

fn write_rules(path: &Path, rules: &RuleSet) -> Result<(), String> {
    let list: Vec<_> = rules.rules().cloned().collect();
    let json =
        serde_json::to_vec_pretty(&list).map_err(|error| format!("序列化规则失败: {error}"))?;
    write_atomic(path, &json)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct UsageRecord {
    day: u64,
    rule_id: RuleId,
    peer_id: String,
    used_bytes: u64,
}

fn load_usage(path: &Path) -> Result<HashMap<QuotaKey, u64>, String> {
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let bytes = fs::read(path).map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
    let records: Vec<UsageRecord> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("解析 {} 失败: {error}", path.display()))?;
    Ok(records
        .into_iter()
        .map(|record| {
            (
                QuotaKey {
                    rule_id: record.rule_id,
                    peer_id: record.peer_id,
                    day: record.day,
                },
                record.used_bytes,
            )
        })
        .collect())
}

fn write_usage(path: &Path, usage: &HashMap<QuotaKey, u64>) -> Result<(), String> {
    let records: Vec<_> = usage
        .iter()
        .map(|(key, used)| UsageRecord {
            day: key.day,
            rule_id: key.rule_id.clone(),
            peer_id: key.peer_id.clone(),
            used_bytes: *used,
        })
        .collect();
    let json = serde_json::to_vec_pretty(&records)
        .map_err(|error| format!("序列化流量用量失败: {error}"))?;
    write_atomic(path, &json)
}

/// 损坏的规则/用量文件移到旁边留证，不阻断守护进程启动。
fn quarantine(path: &Path) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("traffic");
    let backup = path.with_file_name(format!("{name}.corrupt-{stamp}"));
    match fs::rename(path, &backup) {
        Ok(()) => backup,
        Err(_) => path.to_path_buf(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// 节点按 UTC 自然日切分额度；统一由这里取日号，避免各连接各算一份。
pub fn utc_day() -> u64 {
    unix_now() / 86_400
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PeerTraffic {
    pub peer_id: String,
    pub day: u64,
    pub total_bytes: u64,
    pub average_bytes_per_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TrafficUsage {
    pub rule_id: String,
    pub peer_id: String,
    pub day: u64,
    pub used_bytes: u64,
    pub limit_bytes: u64,
}

/// 一条会话的上、下行计量句柄。转发任务各自按 UTC 自然日切换。
pub struct SessionTraffic {
    pub upload: TrafficFlow,
    pub download: TrafficFlow,
}

impl SessionTraffic {
    pub fn new(upload: TrafficFlow, download: TrafficFlow) -> Self {
        Self { upload, download }
    }
}

fn exhausted(counters: &[BoundQuota]) -> BTreeSet<RuleId> {
    counters
        .iter()
        .filter(|bound| bound.counter.exhausted())
        .map(|bound| bound.charge.rule_id.clone())
        .collect()
}

fn capacity(rate_kbps: Option<u32>) -> f64 {
    // 1 kbps = 125 byte/s；一秒的流量作为最大突发，且与旧策略的换算一致。
    rate_kbps.map_or(0.0, |kbps| {
        (u64::from(kbps) * 125).min(1_000_000_000) as f64
    })
}

fn refill(state: &mut GateState) {
    let Some(rate) = state.rate_kbps else {
        return;
    };
    let now = Instant::now();
    let elapsed = now.saturating_duration_since(state.updated).as_secs_f64();
    state.updated = now;
    let cap = capacity(Some(rate));
    state.tokens = (state.tokens + elapsed * cap).min(cap);
}

/// 每条命中规则各自的速率（基础限速与超额降速在同一规则内取较小值）。
fn rule_rates(effective: &Effective) -> BTreeMap<RuleId, u32> {
    let mut rates: BTreeMap<RuleId, u32> = BTreeMap::new();
    for contribution in &effective.contributions {
        if let Contribution::Rate { rule_id, kbps } = contribution {
            rates
                .entry(rule_id.clone())
                .and_modify(|current| *current = (*current).min(*kbps))
                .or_insert(*kbps);
        }
    }
    rates
}

struct BoundQuota {
    charge: QuotaCharge,
    counter: Arc<QuotaCounter>,
    /// 上次计算约束时是否已超额。发送路径只比较这个标记，不构造集合。
    exhausted: bool,
}

/// 每条连接每个对象一份累计计量。数据面只做 `total.fetch_add`，
/// 按日切分与平均速度都由后台维护任务读取后换算。
struct SpeedMeter {
    total: AtomicU64,
    stats: Mutex<SpeedStats>,
}

struct SpeedStats {
    day: u64,
    last_total: u64,
    day_bytes: u64,
    last_at: Instant,
    bytes_per_sec: f64,
    last_seen: u64,
}

impl SpeedMeter {
    fn add(&self, bytes: u64) {
        if bytes != 0 {
            self.total.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

struct FlowState {
    version: u64,
    effective: Effective,
    counters: Vec<BoundQuota>,
    gates: Vec<Arc<RateGate>>,
    day: u64,
}

struct Runtime {
    state: Mutex<FlowState>,
}

/// 一条转发方向绑定的计量句柄。克隆它不会产生新的桶或计数。
///
/// 句柄在连接建立时总是创建（即使当时没有规则），这样之后新增/重新启用规则
/// 也能覆盖已经建立的连接；无规则/未命中约束时 `wait_for_send` 只读原子标志
/// 直接返回，`record_sent` 只累加一次速度计量原子。
pub struct TrafficFlow {
    manager: Arc<TrafficManager>,
    subject: Subject,
    direction: Direction,
    meter: Arc<SpeedMeter>,
    runtime: OnceLock<Runtime>,
    /// 最近一次 refresh 对应的规则版本；与 manager.version 相同且 active=false
    /// 时快路径直接返回。
    evaluated_version: AtomicU64,
    /// 最近一次 refresh 绑定的 UTC 日号；用于数据面快速判断是否需要切日。
    evaluated_day: AtomicU64,
    /// 当前是否有生效的速率/额度约束（禁止新连接只在建连时判断，不算持续约束）。
    active: AtomicBool,
}

impl TrafficFlow {
    fn initial_runtime(&self) -> Runtime {
        Runtime {
            state: Mutex::new(FlowState {
                version: 0,
                effective: Effective::default(),
                counters: Vec::new(),
                gates: Vec::new(),
                day: self.manager.day.load(Ordering::Acquire),
            }),
        }
    }

    fn runtime(&self) -> &Runtime {
        self.runtime.get_or_init(|| self.initial_runtime())
    }

    /// 发送前预约速率令牌。调用方在真正写出字节前等待它；它不扣额度。
    pub async fn wait_for_send(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        if !self.manager.has_rules() {
            return;
        }
        let version = self.manager.version.load(Ordering::Acquire);
        if self.runtime.get().is_some()
            && self.evaluated_version.load(Ordering::Acquire) == version
            && !self.active.load(Ordering::Acquire)
        {
            return;
        }
        let runtime = self.runtime();
        self.refresh(runtime);
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let gates: Vec<Arc<RateGate>> = {
            let state = runtime.state.lock().expect("流量句柄锁中毒");
            state.gates.clone()
        };
        if gates.is_empty() {
            return;
        }
        acquire_gates(&gates, bytes).await;
    }

    /// 字节已经交给下游后调用。每个命中的额度各加一次，不会因规则数量
    /// 重复计量同一份额度。
    pub fn record_sent(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.meter.add(bytes);
        let Some(runtime) = self.runtime.get() else {
            return;
        };
        let version = self.manager.version.load(Ordering::Acquire);
        let day = self.manager.day.load(Ordering::Acquire);
        if self.evaluated_version.load(Ordering::Acquire) == version
            && self.evaluated_day.load(Ordering::Acquire) == day
        {
            if !self.active.load(Ordering::Acquire) {
                return;
            }
        } else {
            self.refresh(runtime);
        }
        let state = runtime.state.lock().expect("流量句柄锁中毒");
        for bound in &state.counters {
            bound.counter.charge(bytes);
        }
    }

    /// 测试/诊断用：把当前对象的日号推进到指定值；生产的日切由后台维护任务
    /// 与 `wait_for_send` 里的原子日号比较自动完成。
    pub fn set_day(&self, day: u64) {
        self.manager.advance_day(day);
        if let Some(runtime) = self.runtime.get() {
            self.refresh(runtime);
        }
    }

    /// 当前约束，供诊断和控制面显示。
    pub fn effective(&self) -> Effective {
        let runtime = self.runtime();
        self.refresh(runtime);
        runtime
            .state
            .lock()
            .expect("流量句柄锁中毒")
            .effective
            .clone()
    }

    fn current_gates(&self, effective: &Effective) -> Vec<Arc<RateGate>> {
        let rates = rule_rates(effective);
        let mut gates = Vec::with_capacity(rates.len());
        for (rule_id, kbps) in rates {
            let gate =
                self.manager
                    .rule_gate(&rule_id, &self.subject.peer_id, self.direction, Some(kbps));
            // 复用的旧桶也必须立刻切到当前有效速率，避免新连接沿用过期的高速率。
            gate.set_rate(Some(kbps));
            gates.push(gate);
        }
        gates
    }

    fn refresh(&self, runtime: &Runtime) {
        let version = self.manager.version.load(Ordering::Acquire);
        let current_day = self.manager.day.load(Ordering::Acquire);
        let mut state = runtime.state.lock().expect("流量句柄锁中毒");
        let newly_exhausted = state
            .counters
            .iter()
            .any(|bound| bound.counter.exhausted() != bound.exhausted);
        let day_changed = state.day != current_day;
        if state.version == version && !newly_exhausted && !day_changed {
            return;
        }
        if day_changed {
            state.day = current_day;
            // 计数器要换到新的一天，强制下面重新绑定并清空触发状态。
            state.version = 0;
        }
        let mut subject = self.subject.clone();
        subject.vip = self.manager.is_vip(&subject.peer_id);
        let rules = self.manager.snapshot();
        let triggered = exhausted(&state.counters);
        let mut effective = rules.compile(&subject, self.direction, &triggered);
        let mut next = Vec::with_capacity(effective.quotas.len());
        for charge in &effective.quotas {
            let counter = state
                .counters
                .iter()
                .find(|bound| {
                    bound.charge.rule_id == charge.rule_id && bound.counter.key.day == state.day
                })
                .map(|bound| Arc::clone(&bound.counter))
                .unwrap_or_else(|| self.manager.counter(&self.subject, charge, state.day));
            counter.set_limit(charge.bytes);
            next.push(BoundQuota {
                charge: charge.clone(),
                exhausted: counter.exhausted(),
                counter,
            });
        }
        // 新绑定的规则可能额度为零、或已有累计，必须按补齐后的计数再编译一次。
        let triggered_after = exhausted(&next);
        if triggered_after != triggered {
            effective = rules.compile(&subject, self.direction, &triggered_after);
        }
        let gates = self.current_gates(&effective);
        let active = !next.is_empty() || effective.rate_kbps.is_some();
        state.gates = gates;
        state.counters = next;
        state.effective = effective;
        state.version = version;
        self.evaluated_version.store(version, Ordering::Release);
        self.evaluated_day.store(current_day, Ordering::Release);
        self.active.store(active, Ordering::Release);
    }
}

pub enum OpenFlow {
    Ready(TrafficFlow),
    /// 新连接被禁止；已经建立的连接不受影响。
    BlockedNewFlows,
}

/// 节点内所有流量规则、限速桶和计数表的共享入口。
pub struct TrafficManager {
    /// 节点级总开关：config.ini [Traffic] enabled 未设置时按 mode（server 开、normal 关）。
    enabled: bool,
    rules: RwLock<Arc<RuleSet>>,
    version: AtomicU64,
    /// 控制面乐观并发版本：每次成功替换规则 +1。
    revision: AtomicU64,
    has_rules: AtomicBool,
    /// 当前 UTC 日号；由后台维护任务按秒推进，数据面只读原子。
    day: AtomicU64,
    store: Option<PathBuf>,
    usage_path: Option<PathBuf>,
    /// 串行化规则文件写入，避免两个并发保存互相覆盖临时文件/最终内容。
    store_lock: Mutex<()>,
    /// 从控制面查到的 peer → 是否 VIP。缓存只在内存中，查询失败保留旧值。
    vip_cache: RwLock<HashMap<String, bool>>,
    /// 已观测对象 → 最近出现时间（Unix 秒）。独立于规则开关，且有上限/过期。
    peers: Mutex<HashMap<String, u64>>,
    /// 已保存的用量。新计数创建时从这里恢复；只在短暂内存锁内更新，
    /// 落盘由后台线程在释放锁之后完成。
    saved_usage: Mutex<HashMap<QuotaKey, u64>>,
    /// 用量变更代数：用于判断是否有未落盘改动，不参与数据面判断。
    usage_generation: AtomicU64,
    persisted_generation: AtomicU64,
    /// 防止后台落盘任务重叠。
    usage_flushing: AtomicBool,
    gates: Mutex<HashMap<RuleGateKey, Weak<RateGate>>>,
    /// 所有限速桶共享的唤醒器。
    rate_notify: Arc<tokio::sync::Notify>,
    counters: Mutex<HashMap<QuotaKey, Weak<QuotaCounter>>>,
    speeds: Mutex<HashMap<String, Arc<SpeedMeter>>>,
    /// 发布绑定的域名集合：`peer\0service` → 域名。发布/改域名时由控制面写入，
    /// 监听器每次建连按当前值读取，不再保存一份会过期的快照。
    domains: RwLock<HashMap<String, Vec<String>>>,
}

impl Default for TrafficManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TrafficManager {
    pub fn new() -> Self {
        Self {
            enabled: true,
            rules: RwLock::new(Arc::new(RuleSet::default())),
            version: AtomicU64::new(1),
            revision: AtomicU64::new(0),
            has_rules: AtomicBool::new(false),
            day: AtomicU64::new(utc_day()),
            store: None,
            usage_path: None,
            store_lock: Mutex::new(()),
            vip_cache: RwLock::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            saved_usage: Mutex::new(HashMap::new()),
            usage_generation: AtomicU64::new(0),
            persisted_generation: AtomicU64::new(0),
            usage_flushing: AtomicBool::new(false),
            gates: Mutex::new(HashMap::new()),
            rate_notify: Arc::new(tokio::sync::Notify::new()),
            counters: Mutex::new(HashMap::new()),
            speeds: Mutex::new(HashMap::new()),
            domains: RwLock::new(HashMap::new()),
        }
    }

    /// 从节点本地文件加载规则与用量。文件损坏时移到旁边留证并从空状态启动，
    /// 不再让一个坏文件把整个守护进程拖到起不来；每次替换都先写文件再生效。
    pub fn with_store(path: impl Into<PathBuf>) -> Result<Self, String> {
        Self::with_store_enabled(path, true)
    }

    /// 带节点开关的构造：关闭时仍加载/保留规则文件，但不生效、不观测、不接受修改，
    /// 重新启用（重启进程）后照常恢复。
    pub fn with_store_enabled(path: impl Into<PathBuf>, enabled: bool) -> Result<Self, String> {
        let path = path.into();
        let usage_path = path.with_extension("usage.json");
        let mut manager = Self::new();
        manager.enabled = enabled;
        manager.store = Some(path.clone());
        manager.usage_path = Some(usage_path.clone());
        if usage_path.exists() {
            match load_usage(&usage_path) {
                Ok(usage) => manager.saved_usage = Mutex::new(usage),
                Err(error) => {
                    let backup = quarantine(&usage_path);
                    tracing::error!(%error, backup = %backup.display(), "流量用量文件损坏，已隔离并从零开始");
                }
            }
        }
        if !path.exists() {
            return Ok(manager);
        }
        let loaded = fs::read(&path)
            .map_err(|error| format!("读取 {} 失败: {error}", path.display()))
            .and_then(|bytes| {
                serde_json::from_slice::<Vec<traffic_policy::Rule>>(&bytes)
                    .map_err(|error| format!("解析 {} 失败: {error}", path.display()))
            })
            .and_then(|rules| RuleSet::new(rules).map_err(|error| error.to_string()));
        match loaded {
            Ok(rules) => manager.install(rules),
            Err(error) => {
                let backup = quarantine(&path);
                tracing::error!(%error, backup = %backup.display(), "流量规则文件损坏，已隔离并按无规则启动");
            }
        }
        Ok(manager)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// 整体替换规则。`expected_revision` 为 `Some` 时做乐观并发校验：界面拿着
    /// 旧版本号保存会被拒绝，避免两个管理员同时编辑时静默覆盖对方。
    /// 持久化失败时保留原来的规则，避免界面显示成功而重启后丢失。
    pub fn replace_rules(
        &self,
        rules: RuleSet,
        expected_revision: Option<u64>,
    ) -> Result<u64, String> {
        if !self.enabled {
            return Err(
                "流量控制未启用：mode=normal 默认关闭，可在 config.ini [Traffic] enabled=1 或切到 mode=server 后重启"
                    .to_owned(),
            );
        }
        let _guard = self.store_lock.lock().expect("规则存储锁中毒");
        if let Some(expected) = expected_revision {
            let current = self.revision.load(Ordering::Acquire);
            if expected != current {
                return Err(format!(
                    "流量规则已被其他操作修改（期望版本 {expected}，当前 {current}），请刷新后重试"
                ));
            }
        }
        if let Some(path) = &self.store {
            write_rules(path, &rules)?;
        }
        self.install(rules);
        Ok(self.revision.load(Ordering::Acquire))
    }

    fn install(&self, rules: RuleSet) {
        let has_rules = self.enabled && rules.rules().any(|rule| rule.enabled);
        let mut current = self.rules.write().expect("规则锁中毒");
        *current = Arc::new(rules);
        self.has_rules.store(has_rules, Ordering::Release);
        self.revision.fetch_add(1, Ordering::Release);
        self.version.fetch_add(1, Ordering::Release);
    }

    /// 没有任何启用规则时，转发入口可以走最轻的快路径。
    pub fn has_rules(&self) -> bool {
        self.enabled && self.has_rules.load(Ordering::Acquire)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn rules(&self) -> Vec<traffic_policy::Rule> {
        self.snapshot().rules().cloned().collect()
    }

    pub fn is_vip(&self, peer_id: &str) -> bool {
        if !self.enabled {
            return false;
        }
        self.vip_cache
            .read()
            .expect("VIP 缓存锁中毒")
            .get(peer_id)
            .copied()
            .unwrap_or(false)
    }

    /// 当前缓存中判定为 VIP 的 peer，供控制面显示；不是可编辑名单。
    pub fn vip_peers(&self) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let mut peers: Vec<_> = self
            .vip_cache
            .read()
            .expect("VIP 缓存锁中毒")
            .iter()
            .filter(|(_, vip)| **vip)
            .map(|(peer, _)| peer.clone())
            .collect();
        peers.sort();
        peers
    }

    /// 已观测对象快照（有上限、按最近出现淘汰）。
    pub fn known_peers(&self) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let peers = self.peers.lock().expect("已见对象表锁中毒");
        let mut ids: Vec<String> = peers.keys().cloned().collect();
        ids.sort();
        ids
    }

    /// 控制面/发布握手时登记一个观测对象（只拿短暂内存锁）。与规则开关无关，
    /// 所以新节点没有规则时页面也能列出可勾选的客户端。
    pub fn observe_peer(&self, peer_id: &str) {
        if !self.enabled {
            return;
        }
        let peer_id = peer_id.trim();
        if peer_id.is_empty() {
            return;
        }
        let now = unix_now();
        let mut peers = self.peers.lock().expect("已见对象表锁中毒");
        prune_peer_map(&mut peers, now);
        peers.insert(peer_id.to_owned(), now);
        enforce_peer_limit(&mut peers);
    }

    /// 用控制面批量结果刷新缓存。`queried` 是本次请求的 peer 列表：控制面明确
    /// 没有返回的对象按非 VIP 处理，不再保留过期的高权限判定。
    pub fn sync_vip_roles(&self, queried: &[String], roles: &HashMap<String, bool>) -> bool {
        if !self.enabled {
            return false;
        }
        let mut cache = self.vip_cache.write().expect("VIP 缓存锁中毒");
        let mut changed = false;
        for peer_id in queried {
            let vip = roles.get(peer_id).copied().unwrap_or(false);
            match cache.get(peer_id).copied() {
                Some(old) if old != vip => {
                    cache.insert(peer_id.clone(), vip);
                    changed = true;
                }
                None => {
                    cache.insert(peer_id.clone(), vip);
                    changed |= vip;
                }
                _ => {}
            }
        }
        // 已被淘汰/不再查询的对象不留在缓存里。
        let wanted: HashSet<&str> = queried.iter().map(String::as_str).collect();
        cache.retain(|peer, _| wanted.contains(peer.as_str()));
        if changed {
            self.version.fetch_add(1, Ordering::Release);
        }
        changed
    }

    /// 保存发布绑定的域名集合（发布/改域名/重连幂等重发时都更新）。
    pub fn set_publish_domains(&self, peer_id: &str, service_id: &str, domains: Vec<String>) {
        if !self.enabled {
            return;
        }
        let key = format!("{peer_id}\0{service_id}");
        let mut map = self.domains.write().expect("发布域名表锁中毒");
        if domains.is_empty() {
            map.remove(&key);
        } else {
            if map.len() >= 4096 && !map.contains_key(&key) {
                map.clear();
            }
            map.insert(key, domains);
        }
    }

    pub fn clear_publish_domains(&self, peer_id: &str, service_id: &str) {
        let key = format!("{peer_id}\0{service_id}");
        self.domains.write().expect("发布域名表锁中毒").remove(&key);
    }

    pub fn publish_domains(&self, peer_id: &str, service_id: &str) -> Vec<String> {
        let key = format!("{peer_id}\0{service_id}");
        self.domains
            .read()
            .expect("发布域名表锁中毒")
            .get(&key)
            .cloned()
            .unwrap_or_default()
    }

    /// 当前仍在使用的额度计数（只在内存中，重启由预留账本恢复后重建）。
    /// 供控制面筛选显示，不参与转发。
    pub fn usage(&self) -> Vec<TrafficUsage> {
        if !self.enabled {
            return Vec::new();
        }
        let rules = self.snapshot();
        let current_rules: HashSet<&str> = rules.rules().map(|rule| rule.id.as_str()).collect();
        let mut merged: HashMap<QuotaKey, (u64, u64)> = HashMap::new();
        {
            let counters = self.counters.lock().expect("额度表锁中毒");
            for (key, weak) in counters.iter() {
                if !current_rules.contains(key.rule_id.as_str()) {
                    continue;
                }
                if let Some(counter) = weak.upgrade() {
                    merged.insert(
                        key.clone(),
                        (
                            counter.used.load(Ordering::Relaxed),
                            counter.limit.load(Ordering::Relaxed),
                        ),
                    );
                }
            }
        }
        {
            // 连接关闭后在线计数已释放，但 Drop 已把最终用量交回 saved_usage；
            // 额度页仍应看到当日已计用量，不能等下一次连接才出现。
            let saved = self.saved_usage.lock().expect("用量表锁中毒");
            for (key, used) in saved.iter() {
                if let Some(entry) = merged.get_mut(key) {
                    entry.0 = entry.0.max(*used);
                    continue;
                }
                let limit = rules
                    .rules()
                    .find(|rule| rule.id == key.rule_id)
                    .and_then(|rule| rule.daily_quota.as_ref())
                    .map(|quota| quota.bytes);
                if let Some(limit) = limit {
                    merged.insert(key.clone(), (*used, limit));
                }
            }
        }
        let mut usage: Vec<_> = merged
            .into_iter()
            .map(|(key, (used_bytes, limit_bytes))| TrafficUsage {
                rule_id: key.rule_id,
                peer_id: key.peer_id,
                day: key.day,
                used_bytes,
                limit_bytes,
            })
            .collect();
        usage.sort_by(|a, b| {
            (&a.day, &a.peer_id, &a.rule_id).cmp(&(&b.day, &b.peer_id, &b.rule_id))
        });
        usage
    }

    /// 定时把在线计数合并进持久化表。只在后台阻塞线程/测试调用；短暂拿内存
    /// 锁拍快照，序列化与 fsync 在锁外完成，绝不阻塞转发路径上的计数绑定/释放。
    pub fn checkpoint_usage(&self) {
        let Some(path) = &self.usage_path else {
            return;
        };
        let live: Vec<_> = self
            .counters
            .lock()
            .expect("额度表锁中毒")
            .iter()
            .filter_map(|(key, weak)| {
                weak.upgrade()
                    .map(|counter| (key.clone(), counter.used.load(Ordering::Relaxed)))
            })
            .collect();
        let snapshot = {
            let mut saved = self.saved_usage.lock().expect("用量表锁中毒");
            let mut changed = false;
            for (key, used) in live {
                let entry = saved.entry(key).or_insert(0);
                if *entry < used {
                    *entry = used;
                    changed = true;
                }
            }
            let oldest = utc_day().saturating_sub(7);
            let before = saved.len();
            saved.retain(|key, _| key.day >= oldest);
            if saved.len() != before {
                changed = true;
            }
            if changed {
                self.mark_usage_dirty();
            }
            let generation = self.usage_generation.load(Ordering::Acquire);
            if generation == self.persisted_generation.load(Ordering::Acquire) {
                None
            } else {
                Some((saved.clone(), generation))
            }
        };
        let Some((usage, generation)) = snapshot else {
            return;
        };
        match write_usage(path, &usage) {
            Ok(()) => {
                self.persisted_generation
                    .fetch_max(generation, Ordering::AcqRel);
            }
            Err(error) => {
                tracing::warn!(%error, "保存流量额度用量失败，下个周期重试");
            }
        }
    }

    /// 节点常驻的后台维护任务：推进 UTC 日号、更新速度、按需异步落盘用量。
    pub async fn run_maintenance(self: Arc<Self>) {
        if !self.enabled {
            return;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            self.advance_day(utc_day());
            self.update_speeds();
            if self.usage_path.is_some()
                && self
                    .usage_flushing
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let manager = Arc::clone(&self);
                // 落盘是阻塞 I/O（含 fsync），必须放到阻塞线程池，不能占着
                // Tokio 工作线程或数据面锁。
                tokio::task::spawn_blocking(move || {
                    manager.checkpoint_usage();
                    manager.usage_flushing.store(false, Ordering::Release);
                });
            }
        }
    }

    fn mark_usage_dirty(&self) {
        self.usage_generation.fetch_add(1, Ordering::AcqRel);
    }

    fn advance_day(&self, day: u64) {
        self.day.fetch_max(day, Ordering::AcqRel);
    }

    /// 当前 UTC 日号。只在建连/控制面调用，可顺手从系统时钟推进一次；
    /// 数据面每块只读 `day` 原子，不调系统时钟。
    pub fn current_day(&self) -> u64 {
        let now = utc_day();
        let current = self.day.load(Ordering::Acquire);
        if now > current {
            self.day.fetch_max(now, Ordering::AcqRel);
            now
        } else {
            current
        }
    }

    pub fn open_flow(
        self: &Arc<Self>,
        mut subject: Subject,
        direction: Direction,
        day: u64,
    ) -> OpenFlow {
        let peer_id = subject.peer_id.clone();
        self.observe_peer(&peer_id);
        let meter = self.speed_meter(&peer_id);
        subject.vip = self.is_vip(&peer_id);
        // 关闭状态下不应用任何已保存规则（文件保留，重新启用后恢复）。
        let rules = if self.enabled {
            self.snapshot()
        } else {
            Arc::new(RuleSet::default())
        };
        let version = self.version.load(Ordering::Acquire);
        let mut effective = rules.compile(&subject, direction, &BTreeSet::new());
        let counters: Vec<BoundQuota> = effective
            .quotas
            .iter()
            .map(|charge| {
                let counter = self.counter(&subject, charge, day);
                counter.set_limit(charge.bytes);
                BoundQuota {
                    charge: charge.clone(),
                    exhausted: counter.exhausted(),
                    counter,
                }
            })
            .collect();
        let triggered = exhausted(&counters);
        if !triggered.is_empty() {
            effective = rules.compile(&subject, direction, &triggered);
        }
        if effective.block_new_flows {
            return OpenFlow::BlockedNewFlows;
        }
        let flow = TrafficFlow {
            manager: Arc::clone(self),
            subject,
            direction,
            meter,
            runtime: OnceLock::new(),
            evaluated_version: AtomicU64::new(version),
            evaluated_day: AtomicU64::new(day),
            active: AtomicBool::new(false),
        };
        let gates = flow.current_gates(&effective);
        let active = !counters.is_empty() || effective.rate_kbps.is_some();
        flow.active.store(active, Ordering::Release);
        let state = FlowState {
            version,
            effective,
            counters,
            gates,
            day,
        };
        let runtime = Runtime {
            state: Mutex::new(state),
        };
        let _ = flow.runtime.set(runtime);
        OpenFlow::Ready(flow)
    }

    fn snapshot(&self) -> Arc<RuleSet> {
        Arc::clone(&self.rules.read().expect("规则锁中毒"))
    }

    fn rule_gate(
        &self,
        rule_id: &str,
        peer_id: &str,
        direction: Direction,
        rate: Option<u32>,
    ) -> Arc<RateGate> {
        let key = RuleGateKey {
            rule_id: rule_id.to_owned(),
            peer_id: peer_id.to_owned(),
            direction,
        };
        let mut gates = self.gates.lock().expect("限速桶表锁中毒");
        if let Some(gate) = gates.get(&key).and_then(Weak::upgrade) {
            return gate;
        }
        if gates.len() > MAX_RULE_GATES {
            gates.retain(|_, gate| gate.strong_count() > 0);
        }
        let gate = Arc::new(RateGate::new(rate, Arc::clone(&self.rate_notify)));
        gates.insert(key, Arc::downgrade(&gate));
        gate
    }

    fn speed_meter(&self, peer_id: &str) -> Arc<SpeedMeter> {
        let now = unix_now();
        let mut speeds = self.speeds.lock().expect("速度表锁中毒");
        if let Some(meter) = speeds.get(peer_id) {
            return Arc::clone(meter);
        }
        speeds.retain(|_, meter| {
            meter
                .stats
                .try_lock()
                .map(|stats| now.saturating_sub(stats.last_seen) <= PEER_RETENTION_SECS)
                .unwrap_or(true)
        });
        let meter = Arc::new(SpeedMeter {
            total: AtomicU64::new(0),
            stats: Mutex::new(SpeedStats {
                day: self.day.load(Ordering::Acquire),
                last_total: 0,
                day_bytes: 0,
                last_at: Instant::now(),
                bytes_per_sec: 0.0,
                last_seen: now,
            }),
        });
        if speeds.len() >= MAX_TRACKED_PEERS {
            if let Some(oldest) = speeds
                .iter()
                .min_by_key(|(_, meter)| {
                    meter
                        .stats
                        .try_lock()
                        .map(|stats| stats.last_seen)
                        .unwrap_or(u64::MAX)
                })
                .map(|(peer, _)| peer.clone())
            {
                speeds.remove(&oldest);
            }
        }
        speeds.insert(peer_id.to_owned(), Arc::clone(&meter));
        meter
    }

    /// 后台按秒更新；没有新流量的对象会自然衰减到零。按日累计只在维护任务里
    /// 换算，数据面只累加 `SpeedMeter::total`。
    fn update_speeds(&self) {
        let now_day = self.day.load(Ordering::Acquire);
        let now = unix_now();
        let meters: Vec<Arc<SpeedMeter>> = self
            .speeds
            .lock()
            .expect("速度表锁中毒")
            .values()
            .cloned()
            .collect();
        for meter in meters {
            let total = meter.total.load(Ordering::Relaxed);
            let mut stats = meter.stats.lock().expect("速度均值锁中毒");
            let elapsed = stats.last_at.elapsed().as_secs_f64();
            let delta = total.saturating_sub(stats.last_total);
            if stats.day != now_day {
                stats.day = now_day;
                stats.day_bytes = delta;
                stats.last_total = total;
                stats.last_at = Instant::now();
                stats.bytes_per_sec = if elapsed > 0.0 {
                    delta as f64 / elapsed
                } else {
                    0.0
                };
                stats.last_seen = now;
            } else if elapsed >= 0.1 {
                stats.day_bytes = stats.day_bytes.saturating_add(delta);
                let instant = delta as f64 / elapsed;
                // 约一分钟时间常数，避免单个大块让“平均速度”跳变。
                let alpha = 1.0 - (-elapsed / 60.0).exp();
                stats.bytes_per_sec += alpha * (instant - stats.bytes_per_sec);
                stats.last_total = total;
                stats.last_at = Instant::now();
                stats.last_seen = now;
            } else {
                stats.last_seen = now;
            }
        }
        self.speeds
            .lock()
            .expect("速度表锁中毒")
            .retain(|_, meter| {
                meter
                    .stats
                    .try_lock()
                    .map(|stats| now.saturating_sub(stats.last_seen) <= PEER_RETENTION_SECS)
                    .unwrap_or(true)
            });
        let mut peers = self.peers.lock().expect("已见对象表锁中毒");
        prune_peer_map(&mut peers, now);
    }

    pub fn peer_traffic(&self) -> Vec<PeerTraffic> {
        if !self.enabled {
            return Vec::new();
        }
        let now_day = self.day.load(Ordering::Acquire);
        let meters: HashMap<String, Arc<SpeedMeter>> = self
            .speeds
            .lock()
            .expect("速度表锁中毒")
            .iter()
            .map(|(peer, meter)| (peer.clone(), Arc::clone(meter)))
            .collect();
        let mut ids: BTreeSet<String> = self
            .peers
            .lock()
            .expect("已见对象表锁中毒")
            .keys()
            .cloned()
            .collect();
        ids.extend(meters.keys().cloned());
        let mut rows = Vec::with_capacity(ids.len());
        for peer_id in ids {
            if let Some(meter) = meters.get(&peer_id) {
                let stats = meter.stats.lock().expect("速度均值锁中毒");
                rows.push(PeerTraffic {
                    peer_id,
                    day: stats.day,
                    total_bytes: stats.day_bytes,
                    average_bytes_per_sec: stats.bytes_per_sec,
                });
            } else {
                rows.push(PeerTraffic {
                    peer_id,
                    day: now_day,
                    total_bytes: 0,
                    average_bytes_per_sec: 0.0,
                });
            }
        }
        rows.sort_by(|a, b| (&a.day, &a.peer_id).cmp(&(&b.day, &b.peer_id)));
        rows
    }

    fn counter(
        self: &Arc<Self>,
        subject: &Subject,
        charge: &QuotaCharge,
        day: u64,
    ) -> Arc<QuotaCounter> {
        let key = QuotaKey {
            rule_id: charge.rule_id.clone(),
            peer_id: subject.peer_id.clone(),
            day,
        };
        let mut counters = self.counters.lock().expect("额度表锁中毒");
        if let Some(counter) = counters.get(&key).and_then(Weak::upgrade) {
            return counter;
        }
        if counters.len() > 4096 {
            counters.retain(|_, counter| counter.strong_count() > 0);
        }
        let used = self
            .saved_usage
            .lock()
            .expect("用量表锁中毒")
            .get(&key)
            .copied()
            .unwrap_or(0);
        let counter = Arc::new(QuotaCounter {
            used: AtomicU64::new(used),
            limit: AtomicU64::new(charge.bytes),
            key: key.clone(),
            owner: Arc::downgrade(self),
        });
        counters.insert(key, Arc::downgrade(&counter));
        counter
    }
}

fn prune_peer_map(peers: &mut HashMap<String, u64>, now: u64) {
    peers.retain(|_, last_seen| now.saturating_sub(*last_seen) <= PEER_RETENTION_SECS);
}

fn enforce_peer_limit(peers: &mut HashMap<String, u64>) {
    while peers.len() > MAX_TRACKED_PEERS {
        let Some(oldest) = peers
            .iter()
            .min_by_key(|(_, last_seen)| **last_seen)
            .map(|(peer, _)| peer.clone())
        else {
            break;
        };
        peers.remove(&oldest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use traffic_policy::{Action, Quota, Rule, Selector};

    fn subject(peer: &str, service: &str) -> Subject {
        Subject {
            peer_id: peer.into(),
            service_id: service.into(),
            domains: Vec::new(),
            destination_ip: None,
            vip: false,
        }
    }

    fn rule(id: &str, kbps: Option<u32>, quota: Option<(u64, Action)>) -> Rule {
        Rule {
            id: id.into(),
            enabled: true,
            selector: Selector::default(),
            direction: Direction::Both,
            base_rate_kbps: kbps,
            daily_quota: quota.map(|(bytes, exceeded)| Quota { bytes, exceeded }),
        }
    }

    fn set_rules(manager: &TrafficManager, rules: Vec<Rule>) {
        manager
            .replace_rules(RuleSet::new(rules).unwrap(), None)
            .unwrap();
    }

    fn ready(flow: OpenFlow) -> TrafficFlow {
        match flow {
            OpenFlow::Ready(flow) => flow,
            OpenFlow::BlockedNewFlows => panic!("连接不应被禁止"),
        }
    }

    fn gate_rate(
        manager: &TrafficManager,
        rule_id: &str,
        peer_id: &str,
        direction: Direction,
    ) -> Option<u32> {
        let key = RuleGateKey {
            rule_id: rule_id.into(),
            peer_id: peer_id.into(),
            direction,
        };
        let gates = manager.gates.lock().unwrap();
        gates
            .get(&key)
            .and_then(Weak::upgrade)
            .and_then(|gate| gate.lock().rate_kbps)
    }

    fn manager_for_day(day: u64) -> Arc<TrafficManager> {
        let manager = TrafficManager::new();
        manager.day.store(day, Ordering::Release);
        Arc::new(manager)
    }

    fn flow_counters(flow: &TrafficFlow) -> Vec<Arc<QuotaCounter>> {
        let runtime = flow.runtime();
        flow.refresh(runtime);
        runtime
            .state
            .lock()
            .unwrap()
            .counters
            .iter()
            .map(|bound| Arc::clone(&bound.counter))
            .collect()
    }

    #[test]
    fn connections_of_one_peer_share_rate_and_quota_but_another_peer_does_not() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule(
                "daily",
                Some(100),
                Some((100, Action::Throttle { kbps: 10 })),
            )],
        );
        let a1 = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        let a2 = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        let b = ready(manager.open_flow(subject("b", "web"), Direction::Upload, 1));
        assert_eq!(
            gate_rate(&manager, "daily", "a", Direction::Upload),
            Some(100)
        );
        assert!(Arc::ptr_eq(&flow_counters(&a1)[0], &flow_counters(&a2)[0]));
        assert!(!Arc::ptr_eq(&flow_counters(&a1)[0], &flow_counters(&b)[0]));

        a1.record_sent(60);
        a2.record_sent(50);
        assert_eq!(a1.effective().rate_kbps, Some(10), "合计超额后降速");
        assert_eq!(b.effective().rate_kbps, Some(100), "另一个对象不受影响");

        // 同一条规则的限速桶跨服务、跨连接共享。
        let web = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        let ssh = ready(manager.open_flow(subject("a", "ssh"), Direction::Upload, 1));
        assert_eq!(
            gate_rate(&manager, "daily", "a", Direction::Upload),
            Some(10)
        );
        assert!(web.effective().rate_kbps.is_some());
        assert!(ssh.effective().rate_kbps.is_some());
        // 两个不同 service 的 flow 引用的是同一个规则桶。
        let web_runtime = web.runtime();
        web.refresh(web_runtime);
        let ssh_runtime = ssh.runtime();
        ssh.refresh(ssh_runtime);
        let web_gate = Arc::clone(&web_runtime.state.lock().unwrap().gates[0]);
        let ssh_gate = Arc::clone(&ssh_runtime.state.lock().unwrap().gates[0]);
        assert!(Arc::ptr_eq(&web_gate, &ssh_gate));
        let _ = b;
    }

    #[test]
    fn a_rule_added_later_applies_to_connections_opened_before_any_rule() {
        let manager = manager_for_day(1);
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        flow.record_sent(10);
        manager
            .replace_rules(
                RuleSet::new([rule(
                    "daily",
                    None,
                    Some((100, Action::Throttle { kbps: 5 })),
                )])
                .unwrap(),
                None,
            )
            .unwrap();
        // 之前发的 10 字节不在规则里计；之后的 105 字节计入新规则，下一次发送前生效。
        flow.record_sent(105);
        assert_eq!(flow.effective().rate_kbps, Some(5));
        manager
            .replace_rules(RuleSet::new([rule("slow", Some(900), None)]).unwrap(), None)
            .unwrap();
        assert_eq!(flow.effective().rate_kbps, Some(900));
    }

    #[test]
    fn exhausted_quota_blocks_only_new_connections() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule("zero", None, Some((1, Action::BlockNewFlows)))],
        );
        let existing = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        existing.record_sent(1);
        assert!(matches!(
            manager.open_flow(subject("a", "web"), Direction::Both, 1),
            OpenFlow::BlockedNewFlows
        ));
    }

    #[test]
    fn new_connection_uses_throttled_rate_of_existing_gate() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule(
                "daily",
                Some(1000),
                Some((100, Action::Throttle { kbps: 10 })),
            )],
        );
        let a = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        assert_eq!(
            gate_rate(&manager, "daily", "a", Direction::Upload),
            Some(1000)
        );
        a.record_sent(150);
        // A 空闲，不调用 refresh；新连接 B 必须把复用的桶切到降速后的速率。
        let b = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        assert_eq!(
            gate_rate(&manager, "daily", "a", Direction::Upload),
            Some(10)
        );
        assert_eq!(b.effective().rate_kbps, Some(10));
    }

    #[test]
    fn changing_day_uses_new_counters_and_clears_the_trigger() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule(
                "daily",
                Some(100),
                Some((10, Action::Throttle { kbps: 5 })),
            )],
        );
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        flow.record_sent(10);
        assert_eq!(flow.effective().rate_kbps, Some(5));
        manager.advance_day(2);
        flow.set_day(2);
        assert_eq!(flow.effective().rate_kbps, Some(100));
        flow.record_sent(10);
        assert_eq!(flow.effective().rate_kbps, Some(5), "新的一天单独累计");
    }

    #[tokio::test]
    async fn day_rollover_is_detected_on_next_send_without_frame_count() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule(
                "daily",
                Some(100),
                Some((10, Action::Throttle { kbps: 5 })),
            )],
        );
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Upload, 1));
        flow.record_sent(10);
        assert_eq!(flow.effective().rate_kbps, Some(5));
        manager.advance_day(2);
        // 不需要再发满 64 帧：下一次发送前 wait_for_send 就切到新一天的计数器。
        flow.wait_for_send(1).await;
        assert_eq!(flow.effective().rate_kbps, Some(100));
        flow.record_sent(10);
        assert_eq!(flow.effective().rate_kbps, Some(5));
    }

    #[test]
    fn saved_quota_usage_is_restored_when_a_new_flow_is_bound() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-traffic-usage-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = Arc::new(TrafficManager::with_store(&path).unwrap());
        set_rules(
            &manager,
            vec![rule(
                "daily",
                Some(1_000),
                Some((50, Action::Throttle { kbps: 5 })),
            )],
        );
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, utc_day()));
        flow.record_sent(60);
        drop(flow);
        manager.checkpoint_usage();
        drop(manager);

        let restored = Arc::new(TrafficManager::with_store(&path).unwrap());
        let flow = ready(restored.open_flow(subject("a", "web"), Direction::Both, utc_day()));
        assert_eq!(flow.effective().rate_kbps, Some(5), "重启后额度不归零");
        assert_eq!(restored.usage()[0].used_bytes, 60);

        let _ = std::fs::remove_file(path.with_extension("usage.json"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn quota_usage_remains_visible_after_flows_close_and_survives_restart() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-traffic-visible-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = Arc::new(TrafficManager::with_store(&path).unwrap());
        set_rules(
            &manager,
            vec![rule("daily", None, Some((50, Action::BlockNewFlows)))],
        );
        let day = utc_day();
        let download = ready(manager.open_flow(subject("a", "web"), Direction::Download, day));
        let upload = ready(manager.open_flow(subject("a", "web"), Direction::Upload, day));
        download.record_sent(40);
        upload.record_sent(40);
        drop(download);
        drop(upload);

        let usage = manager.usage();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].used_bytes, 80, "连接关闭后仍应显示已用额度");
        manager.checkpoint_usage();

        let restored = Arc::new(TrafficManager::with_store(&path).unwrap());
        let usage = restored.usage();
        assert_eq!(usage.len(), 1, "重启后无需等新连接即可看到已保存用量");
        assert_eq!(usage[0].used_bytes, 80);
        assert!(matches!(
            restored.open_flow(subject("a", "web"), Direction::Upload, day),
            OpenFlow::BlockedNewFlows
        ));

        let _ = std::fs::remove_file(path.with_extension("usage.json"));
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn peer_average_speed_is_computed_outside_the_data_path() {
        let manager = Arc::new(TrafficManager::new());
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, utc_day()));
        flow.record_sent(1_000);
        tokio::time::sleep(Duration::from_millis(150)).await;
        manager.update_speeds();
        let rows = manager.peer_traffic();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].total_bytes, 1_000);
        assert!(rows[0].average_bytes_per_sec > 0.0);
        assert!(
            rows[0].average_bytes_per_sec < 1_000.0,
            "应按经过的时间算平均"
        );
    }

    #[test]
    fn observed_peers_are_visible_without_any_rule() {
        let manager = Arc::new(TrafficManager::new());
        manager.observe_peer("client-a");
        let rows = manager.peer_traffic();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].peer_id, "client-a");
        assert_eq!(rows[0].total_bytes, 0);
        assert_eq!(manager.known_peers(), vec!["client-a".to_owned()]);
    }

    #[test]
    fn observed_peers_are_bounded() {
        let manager = Arc::new(TrafficManager::new());
        for index in 0..(MAX_TRACKED_PEERS + 100) {
            manager.observe_peer(&format!("peer-{index}"));
        }
        assert!(manager.known_peers().len() <= MAX_TRACKED_PEERS);
        let now_day = manager.day.load(Ordering::Acquire);
        let row = manager.peer_traffic();
        assert!(row.iter().all(|row| row.day == now_day));
    }

    #[test]
    fn vip_role_from_control_plane_recompiles_existing_flows() {
        let manager = manager_for_day(1);
        let mut vip_rule = rule("only-vip", Some(100), None);
        vip_rule.selector.vip = Some(true);
        set_rules(&manager, vec![vip_rule]);
        let flow = ready(manager.open_flow(subject("vip-a", "web"), Direction::Both, 1));
        assert_eq!(flow.effective().rate_kbps, None, "查询前不预设 VIP");

        let peers = vec!["vip-a".to_owned()];
        let roles = HashMap::from([("vip-a".to_owned(), true)]);
        assert!(manager.sync_vip_roles(&peers, &roles));
        assert_eq!(flow.effective().rate_kbps, Some(100), "已建立连接也换约束");
        assert!(!manager.sync_vip_roles(&peers, &roles));
        assert!(!manager.is_vip("peer-b"), "控制面未返回的对象不是 VIP");
        // 控制面后续不再返回该对象：撤销 VIP 判定并重算。
        assert!(manager.sync_vip_roles(&peers, &HashMap::new()));
        assert!(!manager.is_vip("vip-a"));
        assert_eq!(flow.effective().rate_kbps, None);
    }

    #[test]
    fn rules_survive_restart_and_corrupt_files_are_quarantined() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-traffic-rules-{}-{}.json",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let manager = TrafficManager::with_store(&path).unwrap();
        manager
            .replace_rules(
                RuleSet::new([rule("saved", Some(321), None)]).unwrap(),
                None,
            )
            .unwrap();
        let loaded = TrafficManager::with_store(&path).unwrap();
        assert_eq!(loaded.rules().len(), 1);
        assert_eq!(loaded.rules()[0].base_rate_kbps, Some(321));
        assert!(loaded.has_rules());

        std::fs::write(&path, b"not json").unwrap();
        let recovered = TrafficManager::with_store(&path).unwrap();
        assert!(recovered.rules().is_empty(), "损坏文件不阻断启动");
        assert!(!recovered.has_rules());
        let backups: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_name().to_string_lossy().starts_with(&format!(
                    "{}.corrupt-",
                    path.file_name().unwrap().to_string_lossy()
                ))
            })
            .map(|entry| entry.path())
            .collect();
        for backup in backups {
            let _ = std::fs::remove_file(backup);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_revision_is_rejected_and_usage_survives_temporary_rule_removal() {
        let manager = manager_for_day(1);
        set_rules(
            &manager,
            vec![rule("q", None, Some((100, Action::Throttle { kbps: 5 })))],
        );
        let first = manager.revision();
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        flow.record_sent(60);
        drop(flow);
        manager.checkpoint_usage();
        assert!(manager.usage().iter().any(|row| row.used_bytes == 60));

        // 拿旧版本号保存必须失败，且不改动现有规则。
        let stale = manager.replace_rules(
            RuleSet::new([rule("other", Some(10), None)]).unwrap(),
            Some(first.saturating_sub(1)),
        );
        assert!(stale.is_err());
        assert_eq!(manager.rules().len(), 1);

        // 临时删除规则时页面不再显示该规则用量，但当日已用额度保留：
        // 同名重建后继续累计，不能靠删规则重置额度。
        let current = manager.revision();
        manager
            .replace_rules(RuleSet::new(Vec::<Rule>::new()).unwrap(), Some(current))
            .unwrap();
        assert!(manager.usage().is_empty());
        set_rules(
            &manager,
            vec![rule("q", None, Some((100, Action::Throttle { kbps: 5 })))],
        );
        let restored = manager.usage();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].used_bytes, 60);
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        assert_eq!(flow.effective().rate_kbps, None);
        flow.record_sent(50);
        assert_eq!(flow.effective().rate_kbps, Some(5));
    }

    #[test]
    fn publish_domains_are_read_live_by_listeners() {
        let manager = Arc::new(TrafficManager::new());
        assert!(manager.publish_domains("peer", "svc").is_empty());
        manager.set_publish_domains("peer", "svc", vec!["abc.example.com".to_owned()]);
        assert_eq!(
            manager.publish_domains("peer", "svc"),
            vec!["abc.example.com".to_owned()]
        );
        manager.set_publish_domains("peer", "svc", vec!["new.example.com".to_owned()]);
        assert_eq!(
            manager.publish_domains("peer", "svc"),
            vec!["new.example.com".to_owned()],
            "域名变化后已有监听器读到新值"
        );
        manager.clear_publish_domains("peer", "svc");
        assert!(manager.publish_domains("peer", "svc").is_empty());
    }

    #[test]
    fn unarmed_flow_has_no_effective_constraints() {
        let manager = Arc::new(TrafficManager::new());
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        assert_eq!(flow.effective(), Effective::default());
        flow.record_sent(1000);
        let meter = manager.speed_meter("a");
        assert!(meter.total.load(Ordering::Relaxed) >= 1000);
    }

    #[tokio::test]
    async fn unlimited_and_empty_waits_do_not_delay() {
        let manager = Arc::new(TrafficManager::new());
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Both, 1));
        let started = Instant::now();
        flow.wait_for_send(10_000_000).await;
        flow.wait_for_send(0).await;
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test]
    async fn a_rate_gate_queues_bytes_beyond_its_one_second_burst() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(RateGate::new(Some(8), notify)); // 1000 byte/s
        let gates = vec![gate];
        let started = Instant::now();
        acquire_gates(&gates, 1_000).await;
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "一秒内的突发不等待"
        );
        acquire_gates(&gates, 200).await; // 欠 200 字节，约 200ms
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(150), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    }

    #[tokio::test]
    async fn cancelled_wait_refunds_reserved_tokens() {
        let notify = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(RateGate::new(Some(8), notify)); // 1000 byte/s，最大突发 1000 字节
        let gates = vec![Arc::clone(&gate)];
        let timed =
            tokio::time::timeout(Duration::from_millis(50), acquire_gates(&gates, 5_000)).await;
        assert!(timed.is_err(), "5000 字节超过突发应等待");
        // 取消后退回预约的 5000 字节，桶应恢复到接近满桶而不是留下 -5000 欠账。
        let mut state = gate.lock();
        refill(&mut state);
        assert!(
            state.tokens > 500.0,
            "取消的预约必须退回，实际 tokens={}",
            state.tokens
        );
    }

    #[test]
    fn disabled_manager_ignores_rules_and_observations() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-traffic-disabled-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // 先正常写一条规则，再以关闭状态加载：规则保留但不生效、不接受修改。
        let enabled = TrafficManager::with_store(&path).unwrap();
        enabled
            .replace_rules(RuleSet::new([rule("slow", Some(1), None)]).unwrap(), None)
            .unwrap();
        drop(enabled);

        let disabled = Arc::new(TrafficManager::with_store_enabled(&path, false).unwrap());
        assert!(!disabled.is_enabled());
        assert!(!disabled.has_rules());
        assert_eq!(disabled.rules().len(), 1, "关闭状态仍保留已保存的规则文件");
        assert!(disabled
            .replace_rules(RuleSet::new(Vec::<Rule>::new()).unwrap(), None)
            .is_err());
        disabled.observe_peer("client-a");
        assert!(disabled.known_peers().is_empty());
        assert!(disabled.peer_traffic().is_empty());
        let flow =
            ready(disabled.open_flow(subject("client-a", "web"), Direction::Both, utc_day()));
        assert_eq!(flow.effective(), Effective::default());
        let _ = std::fs::remove_file(&path);
    }

    /// 性能红线回归：无规则快速路径每 64KB 数据块的额外开销。
    /// 运行：`cargo test -p client --lib bench_unarmed -- --ignored --nocapture`
    #[tokio::test(flavor = "current_thread")]
    #[ignore = "性能基准，需 --ignored --nocapture 显式运行"]
    async fn bench_unarmed_forwarding_overhead() {
        use std::hint::black_box;
        const CHUNKS: u64 = 200_000;
        const SIZE: u64 = 64 * 1024;
        let manager = Arc::new(TrafficManager::new());
        let flow = ready(manager.open_flow(subject("a", "web"), Direction::Upload, utc_day()));
        // 预热
        for _ in 0..1_000 {
            flow.wait_for_send(SIZE).await;
            flow.record_sent(SIZE);
        }
        let started = Instant::now();
        for _ in 0..CHUNKS {
            flow.wait_for_send(SIZE).await;
            flow.record_sent(SIZE);
            black_box(&flow);
        }
        let elapsed = started.elapsed();
        let per_chunk_ns = elapsed.as_nanos() as f64 / CHUNKS as f64;
        let equivalent_gib_s =
            (CHUNKS * SIZE) as f64 / elapsed.as_secs_f64() / (1024.0 * 1024.0 * 1024.0);
        println!(
            "traffic fast path (no rules): {per_chunk_ns:.1} ns/chunk, {equivalent_gib_s:.2} GiB/s equivalent @64KiB chunks"
        );
        assert!(per_chunk_ns < 10_000.0, "无规则快路径不应有锁/IO 级开销");

        // 有规则但该连接未命中：同样应保持无锁快路径。
        let mut other_rule = rule("other", Some(100), None);
        other_rule.selector.peers = vec!["someone-else".to_owned()];
        set_rules(&manager, vec![other_rule]);
        let started = Instant::now();
        for _ in 0..CHUNKS {
            flow.wait_for_send(SIZE).await;
            flow.record_sent(SIZE);
            black_box(&flow);
        }
        let elapsed = started.elapsed();
        let per_chunk_ns = elapsed.as_nanos() as f64 / CHUNKS as f64;
        println!("traffic fast path (rules exist, no match): {per_chunk_ns:.1} ns/chunk");
        assert!(
            per_chunk_ns < 10_000.0,
            "未命中约束的连接不应走锁/IO 慢路径"
        );
    }
}
