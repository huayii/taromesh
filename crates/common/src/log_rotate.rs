//! 日志文件按大小滚动 + 时间戳备份 + 保留个数上限（全平台共用）。
//!
//! 设计约束：
//! - 只操作 `TAROMESH_LOG_FILE` 这一条诊断日志；不进入数据面逐包路径。
//! - 超过 `max_size_bytes` 时把当前文件重命名为 `<日志名>.<UTC时间戳>`
//!   （同一秒内重复滚动追加 `-1`、`-2`… 避免覆盖），再新建空文件继续写。
//! - 备份只保留最新 `max_backups` 个，自动删除最旧的（`0` = 不保留备份）。
//! - 进度写入按进程内全局表复用文件句柄，避免每条日志重新 open。

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// 默认单文件大小上限：20 MiB。
pub const DEFAULT_MAX_SIZE_BYTES: u64 = 20 * 1024 * 1024;
/// 默认历史备份个数上限。
pub const DEFAULT_MAX_BACKUPS: usize = 10;

/// 滚动策略（大小上限 + 备份个数上限）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RotationPolicy {
    pub max_size_bytes: u64,
    pub max_backups: usize,
}

impl Default for RotationPolicy {
    fn default() -> Self {
        Self {
            max_size_bytes: DEFAULT_MAX_SIZE_BYTES,
            max_backups: DEFAULT_MAX_BACKUPS,
        }
    }
}

impl RotationPolicy {
    /// 清理非法值：大小 0 回落到默认 20 MiB。
    pub fn sanitized(mut self) -> Self {
        if self.max_size_bytes == 0 {
            self.max_size_bytes = DEFAULT_MAX_SIZE_BYTES;
        }
        self
    }
}

struct OpenState {
    file: Option<File>,
    size: u64,
}

fn files() -> &'static Mutex<HashMap<PathBuf, OpenState>> {
    static FILES: OnceLock<Mutex<HashMap<PathBuf, OpenState>>> = OnceLock::new();
    FILES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn policy() -> &'static Mutex<RotationPolicy> {
    static POLICY: OnceLock<Mutex<RotationPolicy>> = OnceLock::new();
    POLICY.get_or_init(|| Mutex::new(RotationPolicy::default()))
}

/// 设置全局滚动策略（守护进程加载配置后调用一次）。
pub fn configure(policy_value: RotationPolicy) {
    let policy_value = policy_value.sanitized();
    let mut guard = policy()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    *guard = policy_value;
}

/// 当前生效的策略（测试/诊断用）。
pub fn current_policy() -> RotationPolicy {
    *policy().lock().unwrap_or_else(|poison| poison.into_inner())
}

/// 打开（或复用）日志文件，验证其可写；不写入任何内容。
pub fn ensure_ready(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut guard = files().lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(state) = guard.get_mut(path) {
        if state.file.is_some() {
            return Ok(());
        }
    }
    let state = open_state(path)?;
    guard.insert(path.to_path_buf(), state);
    Ok(())
}

fn open_state(path: &Path) -> io::Result<OpenState> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    Ok(OpenState {
        file: Some(file),
        size,
    })
}

/// 追加写入日志；超过大小上限时自动轮转并清理最旧备份。
///
/// 失败返回错误，但调用方（tracing writer / 诊断日志）应把它当作旁路失败
/// 处理，绝不能影响主流程。
pub fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    append_with_policy(path, bytes, current_policy())
}

/// 以显式策略追加（单测用，避免并行测试修改全局策略互相干扰）。
fn append_with_policy(path: &Path, bytes: &[u8], policy_value: RotationPolicy) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut guard = files().lock().unwrap_or_else(|poison| poison.into_inner());
    if !guard.contains_key(path) {
        guard.insert(path.to_path_buf(), open_state(path)?);
    }
    let state = guard
        .get_mut(path)
        .expect("刚刚插入或已存在日志文件状态");
    if state.file.is_none() {
        let reopened = open_state(path)?;
        *state = reopened;
    }
    if state.size > 0 && state.size.saturating_add(bytes.len() as u64) > policy_value.max_size_bytes
    {
        // 旋转失败时 rotate 会重新打开原文件继续追加；不能因为滚动失败丢掉本行日志。
        let _ = rotate(path, state, policy_value);
    }
    let result = match state.file.as_mut() {
        Some(file) => file.write_all(bytes).and_then(|()| file.flush()),
        None => Err(io::Error::other("日志文件句柄未打开")),
    };
    if result.is_ok() {
        state.size = state.size.saturating_add(bytes.len() as u64);
    }
    result
}

/// 把当前文件重命名为带时间戳的备份并新建空文件。
fn rotate(path: &Path, state: &mut OpenState, policy_value: RotationPolicy) -> io::Result<()> {
    // 先关闭句柄：Windows 上打开中的文件不能重命名。
    if let Some(mut file) = state.file.take() {
        let _ = file.flush();
        drop(file);
    }
    let now = SystemTime::now();
    let backup = next_backup_path(path, now);
    let renamed = match fs::rename(path, &backup) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            // 重命名失败（权限/占用）：重新打开原文件继续写，返回错误让调用方
            // 知道本轮未完成滚动，但不丢失日志。
            *state = open_state(path)?;
            return Err(error);
        }
    };
    if renamed {
        let _ = prune_backups(path, policy_value.max_backups);
    }
    let reopened = open_state(path)?;
    *state = reopened;
    Ok(())
}

/// 生成不冲突的备份路径：`<原路径>.<YYYYMMDD-HHMMSS>`，同秒冲突追加 `-N`。
fn next_backup_path(path: &Path, now: SystemTime) -> PathBuf {
    let timestamp = format_utc_timestamp(now);
    let base = path.as_os_str();
    let mut candidate = OsString::from(base);
    candidate.push(format!(".{timestamp}"));
    let mut candidate_path = PathBuf::from(candidate);
    let mut suffix = 1u64;
    while candidate_path.exists() {
        let mut name = OsString::from(base);
        name.push(format!(".{timestamp}-{suffix}"));
        candidate_path = PathBuf::from(name);
        suffix = suffix.saturating_add(1);
    }
    candidate_path
}

/// 备份文件名匹配：`<file_name>.<YYYYMMDD-HHMMSS>[-N]`。
fn backup_sort_key(file_name: &str, original_name: &str) -> Option<(String, u64)> {
    let prefix = format!("{original_name}.");
    let rest = file_name.strip_prefix(&prefix)?;
    let bytes = rest.as_bytes();
    // YYYYMMDD-HHMMSS = 8 位数字 + '-' + 6 位数字（共 15 字节）。
    if bytes.len() < 15 {
        return None;
    }
    if !bytes[..8].iter().all(u8::is_ascii_digit) || bytes[8] != b'-' {
        return None;
    }
    if !bytes[9..15].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let timestamp = rest[..15].to_owned();
    let tail = &rest[15..];
    if tail.is_empty() {
        return Some((timestamp, 0));
    }
    let collision = tail.strip_prefix('-')?;
    if collision.is_empty() || !collision.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = collision.parse::<u64>().ok()?;
    Some((timestamp, number))
}

/// 清理超过 `max_backups` 的旧备份（按时间戳从旧到新删除）。
fn prune_backups(path: &Path, max_backups: usize) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let Some(original_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    let mut backups: Vec<(String, u64, PathBuf)> = Vec::new();
    for entry in fs::read_dir(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })? {
        let Ok(entry) = entry else { continue };
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        if let Some((timestamp, collision)) = backup_sort_key(file_name, original_name) {
            backups.push((timestamp, collision, entry.path()));
        }
    }
    backups.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    if backups.len() <= max_backups {
        return Ok(());
    }
    let remove_count = backups.len() - max_backups;
    for (_, _, stale) in backups.into_iter().take(remove_count) {
        let _ = fs::remove_file(stale);
    }
    Ok(())
}

/// 把系统时间格式化成 UTC `YYYYMMDD-HHMMSS`（不引入额外时间依赖）。
fn format_utc_timestamp(now: SystemTime) -> String {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let second_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = second_of_day / 3_600;
    let minute = (second_of_day % 3_600) / 60;
    let second = second_of_day % 60;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// 天数（自 1970-01-01）→ 公历年月日（Howard Hinnant 算法）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 }.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_log(name: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "taromesh-logrotate-{}-{}-{}",
            std::process::id(),
            id,
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("创建临时目录");
        dir.join("taromesh.log")
    }

    fn backups_of(path: &Path) -> Vec<PathBuf> {
        let original = path.file_name().unwrap().to_str().unwrap();
        let mut result: Vec<PathBuf> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| backup_sort_key(name, original).is_some())
            })
            .collect();
        result.sort();
        result
    }

    /// 测试清理：丢弃全局文件表里的句柄，Windows 上才能删除临时目录。
    fn forget(path: &Path) {
        files()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(path);
    }

    #[test]
    fn timestamp_formatting_matches_known_instants() {
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH),
            "19700101-000000"
        );
        assert_eq!(
            format_utc_timestamp(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)),
            "20231114-221320"
        );
    }

    #[test]
    fn backup_name_matching_is_strict() {
        assert_eq!(
            backup_sort_key("taromesh.log.20261215-113045", "taromesh.log"),
            Some(("20261215-113045".to_owned(), 0))
        );
        assert_eq!(
            backup_sort_key("taromesh.log.20261215-113045-2", "taromesh.log"),
            Some(("20261215-113045".to_owned(), 2))
        );
        for invalid in [
            "taromesh.log",
            "taromesh.log.bak",
            "taromesh.log.20261215",
            "taromesh.log.20261215-11304",
            "taromesh.log.20261215-113045-",
            "taromesh.log.20261215-113045-x",
            "other.log.20261215-113045",
        ] {
            assert_eq!(backup_sort_key(invalid, "taromesh.log"), None, "{invalid}");
        }
    }

    #[test]
    fn size_limit_rotates_and_keeps_only_newest_backups() {
        let path = temp_log("limit");
        let policy = RotationPolicy {
            max_size_bytes: 64,
            max_backups: 2,
        };
        // 每次写 40 字节：第 1 次不滚，第 2 次滚一次，以此类推。
        for index in 0..8u32 {
            let line = format!("line-{index:04} 0123456789abcdefghijklmnopqrstuvwxyz\n");
            append_with_policy(&path, line.as_bytes(), policy).expect("写入日志");
            let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            assert!(size <= 64, "当前日志不应超过上限：{size}");
        }
        let backups = backups_of(&path);
        assert_eq!(backups.len(), 2, "最多保留 max_backups 个备份");
        // 最新写入仍在当前文件里。
        let current = fs::read_to_string(&path).unwrap();
        assert!(current.contains("line-0007"), "{current}");
        // 备份内容按时间递增且在清理后保留最新两份（同秒冲突用 -N 区分）。
        let names: Vec<String> = backups
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(names[0] < names[1], "{names:?}");
        forget(&path);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn zero_backups_discards_rotated_file() {
        let path = temp_log("zero");
        let policy = RotationPolicy {
            max_size_bytes: 16,
            max_backups: 0,
        };
        append_with_policy(&path, b"0123456789abcdef", policy).unwrap();
        append_with_policy(&path, b"second-line-data", policy).unwrap();
        assert!(backups_of(&path).is_empty(), "max_backups=0 不应保留备份");
        assert_eq!(fs::read_to_string(&path).unwrap(), "second-line-data");
        forget(&path);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
