#![cfg(target_os = "linux")]

//! Linux 桌面会话重启辅助：更新器/新 GUI 以 root 运行时，转交给调用者
//! 的桌面会话用户并带上其最小图形环境，避免 GTK 因 pkexec 清空
//! DISPLAY/WAYLAND_DISPLAY 而启动失败。

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// 启动 GUI 所需的最小环境；不转发 LD_PRELOAD 等危险变量。
const SESSION_KEYS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "XDG_SESSION_DESKTOP",
    "DESKTOP_SESSION",
    "XDG_DATA_DIRS",
];

pub fn current_euid() -> u32 {
    std::fs::metadata("/proc/self")
        .map(|meta| meta.uid())
        .unwrap_or(u32::MAX)
}

/// pkexec 设置 PKEXEC_UID；sudo 回退读取 SUDO_UID。
pub fn invoking_user_uid() -> Option<u32> {
    ["PKEXEC_UID", "SUDO_UID"].into_iter().find_map(|key| {
        std::env::var(key)
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|uid| *uid != 0)
    })
}

pub fn should_relaunch_current_exe() -> bool {
    current_euid() == 0 && invoking_user_uid().is_some()
}

/// 当前进程是 root（如旧版 updater 由 pkexec 拉起的新 GUI）时，以调用者
/// 桌面用户身份重新启动自己。
pub fn relaunch_current_exe() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("读取当前可执行文件路径失败: {error}"))?;
    let uid = invoking_user_uid()
        .ok_or_else(|| "缺少 PKEXEC_UID/SUDO_UID，无法确定桌面用户".to_owned())?;
    launch_as_session_user(&exe, uid)
}

/// 以指定桌面用户启动程序，并注入该用户图形会话的显示环境。
pub fn launch_as_session_user(program: &Path, uid: u32) -> Result<(), String> {
    let (username, gid, home) = passwd_entry(uid)
        .ok_or_else(|| format!("找不到 UID {uid} 对应的系统用户"))?;
    let mut env = find_desktop_env(uid)
        .ok_or_else(|| format!("找不到 UID {uid} 的图形会话环境（DISPLAY/WAYLAND_DISPLAY）"))?;
    env.entry("HOME".to_owned()).or_insert(home);
    env.entry("USER".to_owned()).or_insert_with(|| username.clone());
    env.entry("LOGNAME".to_owned())
        .or_insert_with(|| username.clone());
    env.entry("PATH".to_owned())
        .or_insert_with(|| "/usr/local/bin:/usr/bin:/bin".to_owned());

    let setpriv = if Path::new("/usr/bin/setpriv").is_file() {
        "/usr/bin/setpriv"
    } else {
        "setpriv"
    };
    let env_bin = if Path::new("/usr/bin/env").is_file() {
        "/usr/bin/env"
    } else {
        "env"
    };
    let mut command = Command::new(setpriv);
    command
        .arg(format!("--reuid={uid}"))
        .arg(format!("--regid={gid}"))
        .arg("--init-groups")
        .arg("--")
        .arg(env_bin)
        .arg("-i");
    for key in SESSION_KEYS {
        if let Some(value) = env.get(*key) {
            if !value.is_empty() && !value.contains('\0') {
                command.arg(format!("{key}={value}"));
            }
        }
    }
    command
        .arg(program)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map(|_| ())
        .map_err(|error| {
            format!(
                "以用户 {username} 启动 {} 失败: {error}",
                program.display()
            )
        })
}

fn passwd_entry(uid: u32) -> Option<(String, u32, String)> {
    let text = std::fs::read_to_string("/etc/passwd").ok()?;
    for line in text.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _password = parts.next()?;
        let entry_uid = parts.next()?;
        let entry_gid = parts.next()?;
        let _gecos = parts.next()?;
        let home = parts.next()?;
        if entry_uid.parse::<u32>().ok() == Some(uid) {
            return Some((
                name.to_owned(),
                entry_gid.parse::<u32>().ok()?,
                home.to_owned(),
            ));
        }
    }
    None
}

/// 在目标用户的进程里找一份带图形显示变量的环境（GNOME/KDE 的会话辅助
/// 进程通常都有 DISPLAY/WAYLAND_DISPLAY、XAUTHORITY 与 DBus 地址）。
fn find_desktop_env(uid: u32) -> Option<HashMap<String, String>> {
    let mut best: Option<(u32, HashMap<String, String>)> = None;
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(format!("/proc/{pid}")) else {
            continue;
        };
        if meta.uid() != uid {
            continue;
        }
        let Ok(bytes) = std::fs::read(format!("/proc/{pid}/environ")) else {
            continue;
        };
        let env = parse_environ(&bytes);
        let Some(score) = desktop_env_score(&env) else {
            continue;
        };
        if best.as_ref().map_or(true, |(best_score, _)| score > *best_score) {
            best = Some((score, env));
        }
    }
    best.map(|(_, env)| env)
}

fn parse_environ(bytes: &[u8]) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for item in bytes.split(|byte| *byte == 0) {
        if let Some(pos) = item.iter().position(|byte| *byte == b'=') {
            let key = String::from_utf8_lossy(&item[..pos]).into_owned();
            let value = String::from_utf8_lossy(&item[pos + 1..]).into_owned();
            env.insert(key, value);
        }
    }
    env
}

fn desktop_env_score(env: &HashMap<String, String>) -> Option<u32> {
    let has = |key: &str| env.get(key).is_some_and(|value| !value.is_empty());
    if !has("XDG_RUNTIME_DIR") {
        return None;
    }
    let wayland = has("WAYLAND_DISPLAY");
    let x11 = has("DISPLAY");
    if !wayland && !x11 {
        return None;
    }
    let mut score = 1;
    for key in SESSION_KEYS {
        if has(key) {
            score += 1;
        }
    }
    if wayland {
        score += 4;
    }
    if x11 {
        score += 2;
    }
    if has("XAUTHORITY") {
        score += 1;
    }
    if has("DBUS_SESSION_BUS_ADDRESS") {
        score += 1;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nul_separated_environ() {
        let env = parse_environ(b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XDG_RUNTIME_DIR=/run/user/1000\0");
        assert_eq!(env.get("DISPLAY").map(String::as_str), Some(":0"));
        assert_eq!(
            env.get("WAYLAND_DISPLAY").map(String::as_str),
            Some("wayland-0")
        );
    }

    #[test]
    fn session_env_requires_runtime_dir_and_display() {
        let full = parse_environ(
            b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XDG_RUNTIME_DIR=/run/user/1000\0DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus\0",
        );
        assert!(desktop_env_score(&full).is_some());
        let no_display = parse_environ(b"XDG_RUNTIME_DIR=/run/user/1000\0");
        assert!(desktop_env_score(&no_display).is_none());
        let no_runtime = parse_environ(b"DISPLAY=:0\0");
        assert!(desktop_env_score(&no_runtime).is_none());
    }

    #[test]
    fn complete_wayland_session_scores_higher_than_x11_only() {
        let wayland = parse_environ(
            b"DISPLAY=:0\0WAYLAND_DISPLAY=wayland-0\0XAUTHORITY=/run/user/1000/xauth\0XDG_RUNTIME_DIR=/run/user/1000\0DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus\0",
        );
        let x11 = parse_environ(b"DISPLAY=:0\0XDG_RUNTIME_DIR=/run/user/1000\0");
        assert!(desktop_env_score(&wayland) > desktop_env_score(&x11));
    }
}
