//! Background file transfers for the remote-desktop windows.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rdp::{
    client::FileClient,
    transfer::{self, Cancel, Conflict, PlanEntry, Progress, Summary},
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::watch;

/// Event carrying [`TransferView`] snapshots.
pub const EVENT: &str = "rdp-transfer";
/// Finished jobs kept for the list; older ones are dropped on the next start.
const KEEP_FINISHED: usize = 50;
/// Local folders for clipboard downloads older than this are removed at startup.
const TEMP_TTL: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// What the windows show for one job.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct TransferView {
    pub id: u64,
    pub direction: &'static str,
    pub label: String,
    /// `scanning`, `running`, `done`, `cancelled` or `error`.
    pub state: &'static str,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub current: String,
    pub speed_bps: u64,
    pub error: String,
    pub started_ms: u64,
    pub updated_ms: u64,
    /// Final top-level names of the transferred items (for clipboard paste).
    pub names: Vec<String>,
}

impl TransferView {
    fn finished(&self) -> bool {
        matches!(self.state, "done" | "cancelled" | "error")
    }
}

struct Job {
    latest: watch::Receiver<TransferView>,
    cancel: Cancel,
}

/// Owns every transfer job of the GUI process.
#[derive(Default)]
pub struct TransferHub {
    next: AtomicU64,
    jobs: Mutex<BTreeMap<u64, Job>>,
}

/// Arguments of [`rdp_transfer_start`].
#[derive(Deserialize)]
pub struct StartArgs {
    /// `upload` (local -> remote) or `download` (remote -> local).
    pub direction: String,
    /// Loopback access port of the remote-desktop session, `127.0.0.1:port`.
    pub addr: String,
    /// Service password of the session.
    pub password: String,
    /// Short name shown in the transfer list.
    pub label: String,
    /// Upload: absolute local paths. Download: paths relative to the remote
    pub items: Vec<String>,
    /// Upload: destination folder on the remote side (relative). Download:
    pub dest: String,
    /// `overwrite` replaces existing names; anything else picks a free name.
    #[serde(default)]
    pub conflict: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn lock(hub: &TransferHub) -> Result<std::sync::MutexGuard<'_, BTreeMap<u64, Job>>, String> {
    hub.jobs.lock().map_err(|_| "传输状态锁异常".to_owned())
}

/// Start a transfer and return its id. Progress arrives as [`EVENT`] events.
#[tauri::command]
pub fn rdp_transfer_start(
    app: AppHandle,
    hub: State<'_, TransferHub>,
    args: StartArgs,
) -> Result<u64, String> {
    let direction = match args.direction.as_str() {
        "upload" => "upload",
        "download" => "download",
        other => return Err(format!("未知传输方向: {other}")),
    };
    let addr: SocketAddr = args
        .addr
        .parse()
        .map_err(|_| "远程桌面入口地址非法".to_owned())?;
    if !addr.ip().is_loopback() {
        return Err("文件连接只允许本机入口".to_owned());
    }
    if args.items.is_empty() {
        return Err("没有可传输的项目".to_owned());
    }
    if args.dest.trim().is_empty() {
        return Err("请先选择目标目录".to_owned());
    }
    let conflict = if args.conflict == "overwrite" {
        Conflict::Overwrite
    } else {
        Conflict::Rename
    };
    let id = hub.next.fetch_add(1, Ordering::Relaxed) + 1;
    let now = now_ms();
    let initial = TransferView {
        id,
        direction,
        label: args.label.clone(),
        state: "scanning",
        files_total: 0,
        files_done: 0,
        bytes_total: 0,
        bytes_done: 0,
        current: String::new(),
        speed_bps: 0,
        error: String::new(),
        started_ms: now,
        updated_ms: now,
        names: Vec::new(),
    };
    let (tx, rx) = watch::channel(initial);
    let cancel = Cancel::new();
    {
        let mut jobs = lock(&hub)?;
        prune_finished(&mut jobs);
        jobs.insert(
            id,
            Job {
                latest: rx.clone(),
                cancel: cancel.clone(),
            },
        );
    }
    tauri::async_runtime::spawn(emit_loop(app.clone(), rx));
    tauri::async_runtime::spawn(run_job(tx, args, addr, conflict, cancel));
    Ok(id)
}

fn prune_finished(jobs: &mut BTreeMap<u64, Job>) {
    let finished: Vec<u64> = jobs
        .iter()
        .filter(|(_, job)| job.latest.borrow().finished())
        .map(|(id, _)| *id)
        .collect();
    let excess = finished.len().saturating_sub(KEEP_FINISHED);
    for id in finished.into_iter().take(excess) {
        jobs.remove(&id);
    }
}

/// Request cancellation. The job ends as `cancelled` once its current chunk
#[tauri::command]
pub fn rdp_transfer_cancel(hub: State<'_, TransferHub>, id: u64) -> Result<bool, String> {
    let jobs = lock(&hub)?;
    Ok(match jobs.get(&id) {
        Some(job) => {
            job.cancel.cancel();
            true
        }
        None => false,
    })
}

/// Snapshot of every job, newest first.
#[tauri::command]
pub fn rdp_transfer_list(hub: State<'_, TransferHub>) -> Result<Vec<TransferView>, String> {
    let jobs = lock(&hub)?;
    let mut views: Vec<TransferView> = jobs
        .values()
        .map(|job| job.latest.borrow().clone())
        .collect();
    views.sort_by(|left, right| right.id.cmp(&left.id));
    Ok(views)
}

/// Forget finished jobs (running ones stay).
#[tauri::command]
pub fn rdp_transfer_clear_finished(hub: State<'_, TransferHub>) -> Result<(), String> {
    let mut jobs = lock(&hub)?;
    jobs.retain(|_, job| !job.latest.borrow().finished());
    Ok(())
}

/// Local folder that receives files copied on the remote desktop. The files
#[tauri::command]
pub fn rdp_clipboard_temp_dir(stamp: String) -> Result<String, String> {
    let stamp: String = stamp
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    if stamp.is_empty() {
        return Err("临时目录标识非法".to_owned());
    }
    let dir = clipboard_temp_root().join(stamp);
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建临时目录失败: {error}"))?;
    Ok(dir.to_string_lossy().into_owned())
}

fn clipboard_temp_root() -> PathBuf {
    std::env::temp_dir().join("taromesh-clipboard")
}

/// Remove clipboard download folders that are no longer needed.
pub fn prune_clipboard_temp() {
    let Ok(entries) = std::fs::read_dir(clipboard_temp_root()) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .map(|age| age > TEMP_TTL)
            .unwrap_or(false);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Push the latest snapshot at most every 250 ms, and always the final one.
async fn emit_loop(app: AppHandle, mut rx: watch::Receiver<TransferView>) {
    loop {
        let view = rx.borrow_and_update().clone();
        let finished = view.finished();
        if let Err(error) = app.emit(EVENT, &view) {
            tracing::debug!(%error, "传输进度派发失败");
        }
        if finished {
            break;
        }
        if rx.changed().await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Converts engine progress into published snapshots with a smoothed speed.
struct Meter {
    tx: watch::Sender<TransferView>,
    last_bytes: u64,
    last_at: Instant,
    speed: f64,
}

impl Meter {
    fn new(tx: watch::Sender<TransferView>) -> Self {
        Self {
            tx,
            last_bytes: 0,
            last_at: Instant::now(),
            speed: 0.0,
        }
    }

    fn scanned(&mut self, plan: &[PlanEntry]) {
        let totals = Progress::for_plan(plan);
        self.tx.send_modify(|view| {
            view.state = "running";
            view.files_total = totals.files_total;
            view.bytes_total = totals.bytes_total;
            view.updated_ms = now_ms();
        });
    }

    fn update(&mut self, progress: &Progress) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_at).as_secs_f64();
        if elapsed >= 0.2 {
            let delta = progress.bytes_done.saturating_sub(self.last_bytes) as f64;
            let instant = delta / elapsed;
            self.speed = if self.speed == 0.0 {
                instant
            } else {
                self.speed * 0.6 + instant * 0.4
            };
            self.last_bytes = progress.bytes_done;
            self.last_at = now;
        }
        let speed = self.speed as u64;
        self.tx.send_modify(|view| {
            view.files_done = progress.files_done;
            view.files_total = progress.files_total;
            view.bytes_done = progress.bytes_done;
            view.bytes_total = progress.bytes_total;
            view.current = progress.current.clone();
            view.speed_bps = speed;
            view.updated_ms = now_ms();
        });
    }
}

async fn run_job(
    tx: watch::Sender<TransferView>,
    args: StartArgs,
    addr: SocketAddr,
    conflict: Conflict,
    cancel: Cancel,
) {
    let outcome = execute(&tx, &args, addr, conflict, &cancel).await;
    let stopped_by_user = cancel.is_cancelled();
    tx.send_modify(|view| {
        view.speed_bps = 0;
        view.updated_ms = now_ms();
        match outcome {
            Ok(summary) => {
                view.state = "done";
                view.files_done = summary.files;
                view.bytes_done = summary.bytes;
                view.bytes_total = view.bytes_total.max(summary.bytes);
                view.current.clear();
                view.names = summary.names;
            }
            Err(error) => {
                if stopped_by_user || error == transfer::CANCELLED {
                    view.state = "cancelled";
                } else {
                    view.state = "error";
                    view.error = error;
                }
            }
        }
    });
}

async fn execute(
    tx: &watch::Sender<TransferView>,
    args: &StartArgs,
    addr: SocketAddr,
    conflict: Conflict,
    cancel: &Cancel,
) -> Result<Summary, String> {
    let mut client = FileClient::connect(addr, &args.password)
        .await
        .map_err(|error| format!("{error:#}"))?;
    let mut meter = Meter::new(tx.clone());
    if args.direction == "upload" {
        let sources: Vec<PathBuf> = args.items.iter().map(PathBuf::from).collect();
        let plan = tauri::async_runtime::spawn_blocking(move || transfer::scan_local(&sources))
            .await
            .map_err(|error| format!("{error}"))?
            .map_err(|error| format!("{error:#}"))?;
        meter.scanned(&plan);
        let mut progress = |snapshot: &Progress| meter.update(snapshot);
        transfer::upload(
            &mut client,
            &plan,
            &args.dest,
            conflict,
            cancel,
            &mut progress,
        )
        .await
        .map_err(|error| format!("{error:#}"))
    } else {
        let plan = transfer::scan_remote(&mut client, &args.items, cancel)
            .await
            .map_err(|error| format!("{error:#}"))?;
        meter.scanned(&plan);
        let mut progress = |snapshot: &Progress| meter.update(snapshot);
        transfer::download(
            &mut client,
            &plan,
            Path::new(&args.dest),
            conflict,
            cancel,
            &mut progress,
        )
        .await
        .map_err(|error| format!("{error:#}"))
    }
}
