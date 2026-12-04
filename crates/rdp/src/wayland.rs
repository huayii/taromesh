//! GNOME/Wayland host backend.

#![cfg(target_os = "linux")]

use std::{
    collections::HashMap,
    io::{self, Read},
    os::fd::AsRawFd,
    process::{Child, ChildStdout, Command, Stdio},
};

use anyhow::{Context, Result};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedObjectPath,
};

/// One logical Wayland monitor as reported by XWayland RandR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaylandDisplay {
    pub connector: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Current pointer position in the captured stream, shared by the video and
#[derive(Debug, Clone)]
pub struct WaylandStreamInfo {
    pub stream_path: String,
    pub width: u32,
    pub height: u32,
}

/// Enumerate monitors through `xrandr --listmonitors` (XWayland).
pub fn displays() -> Vec<WaylandDisplay> {
    let output = Command::new("xrandr")
        .args(["--listmonitors"])
        .output()
        .ok();
    let Some(output) = output.filter(|output| output.status.success()) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((index, rest)) = line.split_once(':') else {
            continue;
        };
        let Ok(index) = index.trim().parse::<usize>() else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let Some(flags) = parts.next() else {
            continue;
        };
        let Some(geometry) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let connector = flags
            .trim_start_matches('+')
            .trim_start_matches('*')
            .to_owned();
        if connector.is_empty() {
            continue;
        }
        let Some((size, position)) = geometry.split_once('+') else {
            continue;
        };
        let Some((width, rest)) = size.split_once('/') else {
            continue;
        };
        let Some(height) = rest
            .split('x')
            .nth(1)
            .and_then(|value| value.split('/').next())
        else {
            continue;
        };
        let (x, y) = position
            .split_once('+')
            .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
            .unwrap_or((0, 0));
        let (Ok(width), Ok(height)) = (width.parse::<u32>(), height.parse::<u32>()) else {
            continue;
        };
        if width == 0 || height == 0 {
            continue;
        }
        out.push(WaylandDisplay {
            connector,
            name: name.to_owned(),
            x,
            y,
            width,
            height,
            primary: index == 0 || flags.contains('*'),
        });
    }
    out
}

/// A live Mutter ScreenCast session. Dropping it stops the compositor stream.
pub struct ScreenCast {
    conn: Connection,
    session_path: OwnedObjectPath,
    stream_path: OwnedObjectPath,
    node_id: u32,
    pub width: u32,
    pub height: u32,
}

impl ScreenCast {
    pub fn start(
        conn: Connection,
        rd_session_path: &str,
        rd_session_id: &str,
        connector: &str,
        width: u32,
        height: u32,
        start_remote: bool,
    ) -> Result<Self> {
        let control = Proxy::new(
            &conn,
            "org.gnome.Mutter.ScreenCast",
            "/org/gnome/Mutter/ScreenCast",
            "org.gnome.Mutter.ScreenCast",
        )
        .context("连接 Mutter ScreenCast 失败")?;
        // Linking the two sessions is mandatory for absolute pointer motion.
        let mut options = HashMap::<String, zbus::zvariant::OwnedValue>::new();
        let value = zbus::zvariant::Value::from(rd_session_id);
        options.insert(
            "remote-desktop-session-id".to_owned(),
            zbus::zvariant::OwnedValue::try_from(value)
                .context("编码 remote-desktop-session-id 失败")?,
        );
        let session_path: OwnedObjectPath = control
            .call("CreateSession", &options)
            .context("创建 Mutter ScreenCast 会话失败")?;
        let session = Proxy::new(
            &conn,
            "org.gnome.Mutter.ScreenCast",
            session_path.as_str(),
            "org.gnome.Mutter.ScreenCast.Session",
        )
        .context("打开 ScreenCast 会话失败")?;
        let stream_options = HashMap::<String, zbus::zvariant::OwnedValue>::new();
        let stream_path: OwnedObjectPath = session
            .call("RecordMonitor", &(connector, stream_options))
            .with_context(|| format!("记录显示器 {connector} 失败"))?;
        let stream = Proxy::new(
            &conn,
            "org.gnome.Mutter.ScreenCast",
            stream_path.as_str(),
            "org.gnome.Mutter.ScreenCast.Stream",
        )
        .context("打开 ScreenCast 流失败")?;
        // Subscribe before Start: Mutter emits PipeWireStreamAdded synchronously
        let signals = stream
            .receive_signal("PipeWireStreamAdded")
            .context("订阅 PipeWireStreamAdded 失败")?;
        if start_remote {
            // A ScreenCast session linked to RemoteDesktop must be driven
            let remote = Proxy::new(
                &conn,
                "org.gnome.Mutter.RemoteDesktop",
                rd_session_path,
                "org.gnome.Mutter.RemoteDesktop.Session",
            )
            .context("打开 RemoteDesktop 会话失败")?;
            let _: () = remote
                .call("Start", &())
                .context("启动 RemoteDesktop 会话失败")?;
        }
        let node_id = {
            let mut node = None;
            for message in signals {
                if let Ok(value) = message.body().deserialize::<u32>() {
                    node = Some(value);
                    break;
                }
            }
            node.context("Mutter 没有返回 PipeWire 节点")?
        };
        drop(stream);
        drop(session);
        Ok(Self {
            conn,
            session_path,
            stream_path,
            node_id,
            width,
            height,
        })
    }

    pub fn stream_path(&self) -> String {
        self.stream_path.as_str().to_owned()
    }

    /// Spawn the GStreamer pipe that turns the PipeWire node into packed RGB
    pub fn spawn_pipeline(&self, width: u32, height: u32) -> Result<WaylandCapture> {
        let width = align4(width.max(2));
        let height = height.max(2);
        let mut child = Command::new("gst-launch-1.0")
            .args([
                "-q",
                "pipewiresrc",
                &format!("path={}", self.node_id),
                "!",
                "queue",
                "max-size-buffers=1",
                "leaky=downstream",
                "!",
                "videoconvert",
                "!",
                "videoscale",
                "!",
                &format!("video/x-raw,format=RGB,width={width},height={height}"),
                "!",
                "fdsink",
                "fd=1",
                "sync=false",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context(
                "启动 gst-launch-1.0 失败（请安装 gstreamer1.0-tools/gstreamer1.0-pipewire）",
            )?;
        let stdout = child.stdout.take().context("读取 gst 输出失败")?;
        set_nonblocking(&stdout)?;
        Ok(WaylandCapture {
            child,
            stdout,
            width,
            height,
            stride: align4(width) as usize * 3,
            pending: Vec::with_capacity((width * height * 3) as usize),
        })
    }
}

impl Drop for ScreenCast {
    fn drop(&mut self) {
        if let Ok(session) = Proxy::new(
            &self.conn,
            "org.gnome.Mutter.ScreenCast",
            self.session_path.as_str(),
            "org.gnome.Mutter.ScreenCast.Session",
        ) {
            let _: Result<()> = session.call("Stop", &()).map_err(Into::into);
        }
    }
}

fn align4(value: u32) -> u32 {
    (value + 3) & !3
}

fn set_nonblocking(stdout: &ChildStdout) -> Result<()> {
    let fd = stdout.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        anyhow::bail!("读取 gst 输出标志失败");
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        anyhow::bail!("设置 gst 输出非阻塞失败");
    }
    Ok(())
}

/// A running `gst-launch` child that yields packed RGB frames.
pub struct WaylandCapture {
    child: Child,
    stdout: ChildStdout,
    width: u32,
    height: u32,
    stride: usize,
    pending: Vec<u8>,
}

impl WaylandCapture {
    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Read the newest complete frame without blocking. Returns `None` while
    pub fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        let frame_bytes = self.stride * self.height as usize;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            match self.stdout.read(&mut buffer) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "gst-launch 已退出",
                    ))
                }
                Ok(count) => {
                    self.pending.extend_from_slice(&buffer[..count]);
                    if self.pending.len() > frame_bytes.saturating_mul(8) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Wayland 帧缓冲失步",
                        ));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        if self.pending.len() < frame_bytes {
            return Ok(None);
        }
        // Keep only the newest complete frame; older frames are already stale.
        let mut newest = None;
        while self.pending.len() >= frame_bytes {
            let frame: Vec<u8> = self.pending.drain(..frame_bytes).collect();
            newest = Some(pack_rgb(&frame, self.width, self.height, self.stride));
        }
        Ok(newest)
    }
}

impl Drop for WaylandCapture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pack_rgb(frame: &[u8], width: u32, height: u32, stride: usize) -> Vec<u8> {
    let packed = width as usize * 3;
    if stride == packed {
        return frame.to_vec();
    }
    let mut out = Vec::with_capacity(packed * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        out.extend_from_slice(&frame[start..start + packed]);
    }
    out
}

/// One RemoteDesktop session plus the ScreenCast session linked to it.
pub struct WaylandSession {
    conn: Connection,
    rd_path: OwnedObjectPath,
    rd_id: String,
    started: bool,
    screen_cast: Option<ScreenCast>,
    stream_path: Option<String>,
}

impl std::fmt::Debug for WaylandSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WaylandSession")
            .field("rd_path", &self.rd_path)
            .field("rd_id", &self.rd_id)
            .field("started", &self.started)
            .finish()
    }
}

impl WaylandSession {
    fn create() -> Result<Self> {
        let conn = Connection::session().context("连接会话 D-Bus 失败")?;
        let control = Proxy::new(
            &conn,
            "org.gnome.Mutter.RemoteDesktop",
            "/org/gnome/Mutter/RemoteDesktop",
            "org.gnome.Mutter.RemoteDesktop",
        )
        .context("连接 Mutter RemoteDesktop 失败")?;
        let rd_path: OwnedObjectPath = control
            .call("CreateSession", &())
            .context("创建 Mutter RemoteDesktop 会话失败")?;
        let properties = Proxy::new(
            &conn,
            "org.gnome.Mutter.RemoteDesktop",
            rd_path.as_str(),
            "org.freedesktop.DBus.Properties",
        )
        .context("打开 RemoteDesktop 属性接口失败")?;
        let value: zbus::zvariant::OwnedValue = properties
            .call(
                "Get",
                &("org.gnome.Mutter.RemoteDesktop.Session", "SessionId"),
            )
            .context("读取 RemoteDesktop SessionId 失败")?;
        let rd_id: String = value
            .try_into()
            .map_err(|error| anyhow::anyhow!("SessionId 不是字符串: {error}"))?;
        drop(properties);
        drop(control);
        Ok(Self {
            conn,
            rd_path,
            rd_id,
            started: false,
            screen_cast: None,
            stream_path: None,
        })
    }

    fn proxy(&self) -> Result<Proxy<'_>> {
        Proxy::new(
            &self.conn,
            "org.gnome.Mutter.RemoteDesktop",
            self.rd_path.as_str(),
            "org.gnome.Mutter.RemoteDesktop.Session",
        )
        .context("RemoteDesktop 会话已失效")
    }

    /// Create the linked ScreenCast session, then start input injection.
    pub fn start_screen_cast(&mut self, connector: &str, width: u32, height: u32) -> Result<()> {
        // Keep the ScreenCast session and PipeWire node alive across video
        if self.screen_cast.is_none() {
            let start_remote = !self.started;
            let stream = ScreenCast::start(
                self.conn.clone(),
                self.rd_path.as_str(),
                &self.rd_id,
                connector,
                width,
                height,
                start_remote,
            )?;
            self.stream_path = Some(stream.stream_path());
            self.screen_cast = Some(stream);
        }
        self.started = true;
        Ok(())
    }

    pub fn stream_path(&self) -> Option<String> {
        self.stream_path.clone()
    }

    pub fn spawn_pipeline(&self, width: u32, height: u32) -> Result<WaylandCapture> {
        self.screen_cast
            .as_ref()
            .context("Wayland ScreenCast 尚未启动")?
            .spawn_pipeline(width, height)
    }

    pub fn started(&self) -> bool {
        self.started
    }

    pub fn pointer_absolute(&self, stream: &str, x: f64, y: f64) -> Result<()> {
        let _: () = self
            .proxy()?
            .call("NotifyPointerMotionAbsolute", &(stream, x, y))?;
        Ok(())
    }

    pub fn pointer_relative(&self, dx: f64, dy: f64) -> Result<()> {
        let _: () = self
            .proxy()?
            .call("NotifyPointerMotionRelative", &(dx, dy))?;
        Ok(())
    }

    pub fn pointer_button(&self, button: i32, down: bool) -> Result<()> {
        let _: () = self.proxy()?.call("NotifyPointerButton", &(button, down))?;
        Ok(())
    }

    pub fn pointer_axis_discrete(&self, axis: u32, steps: i32) -> Result<()> {
        let _: () = self
            .proxy()?
            .call("NotifyPointerAxisDiscrete", &(axis, steps))?;
        Ok(())
    }

    pub fn keycode(&self, keycode: u32, down: bool) -> Result<()> {
        let _: () = self
            .proxy()?
            .call("NotifyKeyboardKeycode", &(keycode, down))?;
        Ok(())
    }

    pub fn keysym(&self, keysym: u32, down: bool) -> Result<()> {
        let _: () = self
            .proxy()?
            .call("NotifyKeyboardKeysym", &(keysym, down))?;
        Ok(())
    }
}

impl Drop for WaylandSession {
    fn drop(&mut self) {
        if !self.started {
            return;
        }
        if let Ok(session) = self.proxy() {
            let _: Result<()> = session.call("Stop", &()).map_err(Into::into);
        }
    }
}

/// Create the shared RemoteDesktop session on first use.
pub fn ensure_session(shared: &crate::capture::WaylandShared) -> Result<()> {
    let mut guard = shared
        .session
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if guard.is_none() {
        *guard = Some(WaylandSession::create()?);
    }
    Ok(())
}

/// Run a closure with exclusive access to the shared Mutter session.
pub fn with_session<T>(
    shared: &crate::capture::WaylandShared,
    action: impl FnOnce(&mut WaylandSession) -> Result<T>,
) -> Result<T> {
    ensure_session(shared)?;
    let mut guard = shared
        .session
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let session = guard.as_mut().context("Wayland RemoteDesktop 会话不可用")?;
    action(session)
}

/// XKB-visible evdev keycodes (X11 keycode = evdev + 8).
pub fn evdev_keycode(code: &str, key: &str) -> Option<u32> {
    let code = match code {
        "KeyA" => 30,
        "KeyB" => 48,
        "KeyC" => 46,
        "KeyD" => 32,
        "KeyE" => 18,
        "KeyF" => 33,
        "KeyG" => 34,
        "KeyH" => 35,
        "KeyI" => 23,
        "KeyJ" => 36,
        "KeyK" => 37,
        "KeyL" => 38,
        "KeyM" => 50,
        "KeyN" => 49,
        "KeyO" => 24,
        "KeyP" => 25,
        "KeyQ" => 16,
        "KeyR" => 19,
        "KeyS" => 31,
        "KeyT" => 20,
        "KeyU" => 22,
        "KeyV" => 47,
        "KeyW" => 17,
        "KeyX" => 45,
        "KeyY" => 21,
        "KeyZ" => 44,
        "Digit1" => 2,
        "Digit2" => 3,
        "Digit3" => 4,
        "Digit4" => 5,
        "Digit5" => 6,
        "Digit6" => 7,
        "Digit7" => 8,
        "Digit8" => 9,
        "Digit9" => 10,
        "Digit0" => 11,
        "Minus" => 12,
        "Equal" => 13,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "Backslash" => 43,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "Space" => 57,
        "CapsLock" => 58,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "F11" => 87,
        "F12" => 88,
        "PrintScreen" => 99,
        "ScrollLock" => 70,
        "Pause" => 119,
        "Insert" => 110,
        "Home" => 102,
        "PageUp" => 104,
        "Delete" => 111,
        "End" => 107,
        "PageDown" => 109,
        "ArrowRight" => 106,
        "ArrowLeft" => 105,
        "ArrowDown" => 108,
        "ArrowUp" => 103,
        "NumLock" => 69,
        "NumpadDivide" => 98,
        "NumpadMultiply" => 55,
        "NumpadSubtract" => 74,
        "NumpadAdd" => 78,
        "NumpadEnter" => 96,
        "NumpadDecimal" => 83,
        "Numpad0" => 82,
        "Numpad1" => 79,
        "Numpad2" => 80,
        "Numpad3" => 81,
        "Numpad4" => 75,
        "Numpad5" => 76,
        "Numpad6" => 77,
        "Numpad7" => 71,
        "Numpad8" => 72,
        "Numpad9" => 73,
        "ShiftLeft" => 42,
        "ShiftRight" => 54,
        "ControlLeft" => 29,
        "ControlRight" => 97,
        "AltLeft" => 56,
        "AltRight" => 100,
        "MetaLeft" => 125,
        "MetaRight" => 126,
        "Escape" => 1,
        "Tab" => 15,
        "Enter" => 28,
        "Backspace" => 14,
        _ => {
            return match key {
                "Enter" => Some(28),
                "Escape" => Some(1),
                "Tab" => Some(15),
                "Backspace" => Some(14),
                "Delete" => Some(111),
                " " => Some(57),
                _ => None,
            }
        }
    };
    Some(code)
}

/// Convert a Unicode scalar to an X11 keysym. Latin-1 maps to itself; all
pub fn char_keysym(ch: char) -> Option<u32> {
    let value = u32::from(ch);
    match value {
        0 => None,
        0x20..=0x7e | 0xa0..=0xff => Some(value),
        _ => Some(0x0100_0000 | value),
    }
}

/// Fallback used by tests and the whiteboard renderer.
pub fn normalize_point(x: f32, y: f32, width: u32, height: u32) -> (f64, f64) {
    (
        f64::from(x.clamp(0.0, 1.0)) * f64::from(width.max(1)),
        f64::from(y.clamp(0.0, 1.0)) * f64::from(height.max(1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_browser_keys_to_evdev() {
        assert_eq!(evdev_keycode("KeyA", "a"), Some(30));
        assert_eq!(evdev_keycode("Enter", "Enter"), Some(28));
        assert_eq!(evdev_keycode("F12", "F12"), Some(88));
        assert_eq!(evdev_keycode("Unknown", "a"), None);
    }

    #[test]
    fn aligns_width_for_packed_rgb() {
        assert_eq!(align4(1366), 1368);
        assert_eq!(align4(1600), 1600);
    }

    #[test]
    fn parses_xrandr_monitors() {
        let line = " 0: +*Virtual-1 1600/423x900/238+0+0  Virtual-1";
        let (index, rest) = line.trim().split_once(':').unwrap();
        assert_eq!(index, "0");
        let mut parts = rest.split_whitespace();
        assert_eq!(parts.next(), Some("+*Virtual-1"));
        assert_eq!(parts.next(), Some("1600/423x900/238+0+0"));
    }
}
