//! Host graphical-session discovery.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What the current graphical session can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    X11,
    Wayland,
}

static LAST_PROBE: Mutex<Option<(Instant, SessionKind)>> = Mutex::new(None);

/// Fill in missing graphical-session environment variables and report the
pub fn ensure_graphical_session() -> SessionKind {
    if let Ok(guard) = LAST_PROBE.lock() {
        if let Some((at, kind)) = *guard {
            if at.elapsed() < Duration::from_secs(5) {
                return kind;
            }
        }
    }
    let kind = detect();
    if let Ok(mut guard) = LAST_PROBE.lock() {
        *guard = Some((Instant::now(), kind));
    }
    kind
}

/// True when a Wayland compositor is present. XWayland may also be present;
pub fn is_wayland() -> bool {
    ensure_graphical_session() == SessionKind::Wayland
}

fn detect() -> SessionKind {
    #[cfg(target_os = "linux")]
    {
        detect_linux()
    }
    #[cfg(not(target_os = "linux"))]
    {
        SessionKind::X11
    }
}

#[cfg(target_os = "linux")]
fn detect_linux() -> SessionKind {
    use std::{fs, os::unix::fs::MetadataExt, path::Path};

    // An explicitly set DISPLAY is authoritative. This keeps Xvfb tests and
    let display_set = std::env::var_os("DISPLAY").is_some_and(|value| !value.is_empty());
    let wayland_set = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|value| !value.is_empty());
    if display_set && !wayland_set {
        return SessionKind::X11;
    }
    if wayland_set && !display_set {
        return SessionKind::Wayland;
    }

    let own_uid = unsafe { libc::getuid() };
    let mut best: Option<(u32, SessionSnapshot)> = None;

    let Ok(entries) = fs::read_dir("/proc") else {
        return current_kind();
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let proc_dir = Path::new("/proc").join(pid.to_string());
        let Ok(meta) = fs::metadata(&proc_dir) else {
            continue;
        };
        if meta.uid() != own_uid {
            continue;
        }
        let Ok(environ) = fs::read(proc_dir.join("environ")) else {
            continue;
        };
        let snapshot = SessionSnapshot::parse(&environ);
        let score = snapshot.score();
        if score == 0 {
            continue;
        }
        if best
            .as_ref()
            .map_or(true, |(best_score, _)| score > *best_score)
        {
            best = Some((score, snapshot));
        }
    }

    if let Some((_, snapshot)) = best {
        snapshot.apply();
    }
    current_kind()
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
struct SessionSnapshot {
    display: Option<String>,
    wayland_display: Option<String>,
    xauthority: Option<String>,
    xdg_runtime_dir: Option<String>,
    dbus_address: Option<String>,
    session_type: Option<String>,
}

#[cfg(target_os = "linux")]
impl SessionSnapshot {
    fn parse(environ: &[u8]) -> Self {
        let mut snapshot = Self::default();
        for item in environ.split(|byte| *byte == 0) {
            let Ok(text) = std::str::from_utf8(item) else {
                continue;
            };
            let Some((key, value)) = text.split_once('=') else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            match key {
                "DISPLAY" => snapshot.display = Some(value.to_owned()),
                "WAYLAND_DISPLAY" => snapshot.wayland_display = Some(value.to_owned()),
                "XAUTHORITY" => snapshot.xauthority = Some(value.to_owned()),
                "XDG_RUNTIME_DIR" => snapshot.xdg_runtime_dir = Some(value.to_owned()),
                "DBUS_SESSION_BUS_ADDRESS" => snapshot.dbus_address = Some(value.to_owned()),
                "XDG_SESSION_TYPE" => snapshot.session_type = Some(value.to_owned()),
                _ => {}
            }
        }
        snapshot
    }

    fn score(&self) -> u32 {
        let mut score = 0;
        if self.display.is_some() {
            score += 4;
        }
        if self.wayland_display.is_some() {
            score += 8;
        }
        if self.dbus_address.is_some() {
            score += 4;
        }
        if self.xauthority.is_some() {
            score += 2;
        }
        if self.xdg_runtime_dir.is_some() {
            score += 1;
        }
        // A process that has both a compositor connection and a session bus is
        if self.display.is_some() && self.wayland_display.is_some() && self.dbus_address.is_some() {
            score += 8;
        }
        score
    }

    fn apply(&self) {
        if std::env::var_os("DISPLAY").is_none() {
            if let Some(value) = &self.display {
                std::env::set_var("DISPLAY", value);
            }
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            if let Some(value) = &self.wayland_display {
                std::env::set_var("WAYLAND_DISPLAY", value);
            }
        }
        if std::env::var_os("XAUTHORITY").is_none() {
            if let Some(value) = &self.xauthority {
                std::env::set_var("XAUTHORITY", value);
            }
        }
        if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
            if let Some(value) = &self.xdg_runtime_dir {
                std::env::set_var("XDG_RUNTIME_DIR", value);
            } else if self.dbus_address.is_some() {
                std::env::set_var(
                    "XDG_RUNTIME_DIR",
                    format!("/run/user/{}", unsafe { libc::getuid() }),
                );
            }
        }
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            if let Some(value) = &self.dbus_address {
                std::env::set_var("DBUS_SESSION_BUS_ADDRESS", value);
            } else {
                std::env::set_var(
                    "DBUS_SESSION_BUS_ADDRESS",
                    format!("unix:path=/run/user/{}/bus", unsafe { libc::getuid() }),
                );
            }
        }
        if std::env::var_os("XDG_SESSION_TYPE").is_none() {
            if let Some(value) = &self.session_type {
                std::env::set_var("XDG_SESSION_TYPE", value);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn current_kind() -> SessionKind {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE")
            .map(|value| value.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false);
    if wayland {
        SessionKind::Wayland
    } else {
        SessionKind::X11
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_kind_is_stable() {
        let first = ensure_graphical_session();
        let second = ensure_graphical_session();
        assert_eq!(first, second);
    }
}
