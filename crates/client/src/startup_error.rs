//! 守护进程跑在系统服务里（Windows 服务 / systemd / launchd），stderr 没有

use std::path::PathBuf;
use std::sync::OnceLock;

static ERROR_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn set_home(home: &str) {
    let _ = ERROR_PATH.set(PathBuf::from(home).join("last-startup-error.json"));
}

pub fn record(kind: &str, message: &str) {
    let Some(path) = ERROR_PATH.get() else {
        return;
    };
    let payload = serde_json::json!({
        "kind": kind,
        "message": message,
        "at": shared_control::models::now_secs(),
    });
    let _ = std::fs::write(path, payload.to_string());
}

/// 清除失败标记（注册成功、用户重新绑定成功之后）。
pub fn clear() {
    if let Some(path) = ERROR_PATH.get() {
        let _ = std::fs::remove_file(path);
    }
}
