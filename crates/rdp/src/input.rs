//! Input injection for the `_rdp` host.

use std::sync::Arc;

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};

use crate::{
    capture::{CaptureGeometry, WaylandShared},
    platform::{self, SessionKind},
    protocol::{ControlEvent, MouseButton},
};

#[cfg(target_os = "linux")]
use crate::wayland;

/// 键鼠注入的跨进程委托协议（仅 macOS）。
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HelperRequest {
    /// 捕获区域在屏幕坐标系中的位置与尺寸（用于把归一化坐标映射到绝对坐标）。
    Geometry {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// 一条控制事件，语义与 `InputInjector::apply` 完全一致。
    Event { event: ControlEvent },
}

/// appex 侧到输入注入助手的本地连接。
#[cfg(target_os = "macos")]
struct HelperClient {
    stream: Option<std::os::unix::net::UnixStream>,
}

#[cfg(target_os = "macos")]
impl HelperClient {
    /// 连接托盘/宿主 App 拉起的 `taromesh-input` 助手（socket 路径由 NE
    fn connect() -> Option<Self> {
        let path = std::env::var_os("TAROMESH_INPUT_SOCKET")?;
        let stream = match std::os::unix::net::UnixStream::connect(&path) {
            Ok(stream) => stream,
            Err(error) => {
                tracing::warn!(%error, "连接输入注入助手失败（被控端将只能观看）");
                return None;
            }
        };
        // 控制线程不能被助手拖死：写超时后放弃这条连接。
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(100)));
        Some(Self {
            stream: Some(stream),
        })
    }

    fn send(&mut self, request: &HelperRequest) {
        use std::io::Write;

        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        let Ok(mut line) = serde_json::to_string(request) else {
            return;
        };
        line.push('\n');
        if let Err(error) = stream.write_all(line.as_bytes()) {
            tracing::warn!(%error, "向输入注入助手发送控制事件失败，停止委托");
            self.stream = None;
        }
    }
}

/// macOS 辅助功能授权状态（不弹框）。
#[cfg(target_os = "macos")]
fn ax_trusted() -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    // SAFETY: 无参数、无副作用的权限查询。
    unsafe { AXIsProcessTrusted() }
}

/// 当前进程是否已获得 macOS“辅助功能”授权（供输入注入助手自检）。
#[cfg(target_os = "macos")]
pub fn accessibility_trusted() -> bool {
    ax_trusted()
}

/// 请求辅助功能授权（首次会弹系统框），返回请求后的状态。
#[cfg(target_os = "macos")]
pub fn ensure_accessibility() -> bool {
    static PROMPTED: AtomicBool = AtomicBool::new(false);
    if !ax_trusted() && !PROMPTED.swap(true, Ordering::Relaxed) {
        request_accessibility();
    }
    ax_trusted()
}

/// 输入注入助手主循环：`taromesh-input --socket <path>`。
#[cfg(target_os = "macos")]
pub fn run_helper(socket_path: &str) -> Result<(), String> {
    use std::io::BufRead;
    use std::os::unix::net::UnixListener;

    if socket_path.is_empty() {
        return Err("缺少 socket 路径".to_string());
    }
    if let Some(parent) = std::path::Path::new(socket_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // 上次异常退出可能留下 socket 文件。
    let _ = std::fs::remove_file(socket_path);
    let listener = UnixListener::bind(socket_path)
        .map_err(|error| format!("绑定 {socket_path} 失败：{error}"))?;
    // 不在这里弹辅助功能授权：只有真正收到远端控制事件时才按需请求。
    std::env::set_var("TAROMESH_INPUT_HELPER_PROCESS", "1");
    let trusted = ax_trusted();
    let status_path = std::path::Path::new(socket_path).with_file_name("input-helper.status");
    let _ = std::fs::write(
        &status_path,
        format!(
            "pid={} accessibility_trusted={trusted}\n",
            std::process::id()
        ),
    );
    let mut injector = InputInjector::new(Arc::new(WaylandShared::default()))
        .map_err(|error| format!("初始化输入注入失败：{error}"))?;
    tracing::info!(socket = socket_path, trusted, "输入注入助手已就绪");
    loop {
        let Ok((stream, _)) = listener.accept() else {
            continue;
        };
        let reader = std::io::BufReader::new(stream);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<HelperRequest>(&line) {
                Ok(HelperRequest::Event { event }) => {
                    if !ax_trusted() {
                        let _ = ensure_accessibility();
                    }
                    if !ax_trusted() {
                        continue;
                    }
                    if let Err(error) = injector.apply(&event) {
                        tracing::warn!(%error, "键鼠注入失败");
                    }
                }
                Ok(HelperRequest::Geometry {
                    x,
                    y,
                    width,
                    height,
                }) => injector.set_geometry(CaptureGeometry {
                    x,
                    y,
                    width,
                    height,
                }),
                Err(error) => tracing::warn!(%error, "输入助手收到无法解析的消息"),
            }
        }
        // 控制会话结束：释放可能按住的修饰键。
        let _ = injector.apply(&ControlEvent::ReleaseAll);
    }
}

pub struct InputInjector {
    backend: Backend,
    width: i32,
    height: i32,
    /// enigo 坐标系 / 屏幕捕获坐标系的缩放比（显示缩放不为 100% 时不同）。
    capture_scale: (f32, f32),
    geometry: Option<CaptureGeometry>,
    clipboard: Option<arboard::Clipboard>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    wayland: Arc<WaylandShared>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    last_point: Option<(f32, f32)>,
}

enum Backend {
    Enigo(Enigo),
    #[cfg(target_os = "linux")]
    Wayland,
    /// macOS：事件转发给 `client-gui --input-helper`（见 `HelperRequest`）。
    #[cfg(target_os = "macos")]
    Helper(HelperClient),
}

/// macOS 的“辅助功能”（Accessibility）授权：没有它 enigo 注入的键鼠事件
#[cfg(target_os = "macos")]
fn request_accessibility() {
    type CFRef = *const std::ffi::c_void;
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrustedWithOptions(options: CFRef) -> bool;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDictionaryCreate(
            allocator: CFRef,
            keys: *const CFRef,
            values: *const CFRef,
            num_values: isize,
            key_callbacks: CFRef,
            value_callbacks: CFRef,
        ) -> CFRef;
        fn CFRelease(value: CFRef);
        static kAXTrustedCheckOptionPrompt: CFRef;
        static kCFBooleanTrue: CFRef;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
    }
    // SAFETY: 只创建/释放一个 CFDictionary 并查询一次授权状态。
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const u8 as CFRef,
            &kCFTypeDictionaryValueCallBacks as *const u8 as CFRef,
        );
        if dict.is_null() {
            return;
        }
        let trusted = AXIsProcessTrustedWithOptions(dict);
        CFRelease(dict);
        if trusted {
            tracing::info!("已获得 macOS 辅助功能授权，键鼠注入可用");
        } else {
            tracing::warn!(
                "未获得 macOS 辅助功能授权：请在 系统设置 → 隐私与安全性 → 辅助功能 中勾选 TaroMesh，否则被控端只能观看"
            );
        }
    }
}

impl InputInjector {
    pub fn new(wayland: Arc<WaylandShared>) -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            // appex 自己的签名标识是 com.taromesh.client.ne：TCC 的辅助功能
            if std::env::var_os("TAROMESH_INPUT_HELPER_PROCESS").is_none() && !ax_trusted() {
                if let Some(client) = HelperClient::connect() {
                    tracing::info!(
                        "键鼠注入已委托给 taromesh-input 助手（appex 自身无辅助功能授权）"
                    );
                    return Ok(Self {
                        backend: Backend::Helper(client),
                        width: 0,
                        height: 0,
                        // 助手（taromesh-input，主 App 权限）自己按 1:1 的坐标
                        // 换算，这里只需要占位，避免未初始化字段。
                        capture_scale: (1.0, 1.0),
                        geometry: None,
                        clipboard: arboard::Clipboard::new().ok(),
                        wayland,
                        last_point: None,
                    });
                }
            }
        }
        let kind = platform::ensure_graphical_session();
        let (backend, width, height) = build_backend(kind, &wayland)?;
        let mut injector = Self {
            backend,
            width: width.max(1),
            height: height.max(1),
            capture_scale: (1.0, 1.0),
            geometry: None,
            clipboard: arboard::Clipboard::new().ok(),
            wayland,
            last_point: None,
        };
        // A previous controller may have disconnected between keydown and
        let _ = injector.release_all();
        #[cfg(windows)]
        tracing::info!(
            window_station = %windows_desktop_name(true),
            desktop = %windows_desktop_name(false),
            "远程桌面控制通道所在窗口站"
        );
        Ok(injector)
    }

    pub fn set_geometry(&mut self, geometry: CaptureGeometry) {
        if geometry.width > 0 && geometry.height > 0 {
            // 同一几何尺寸在每次控制事件里都会重复传入：只在变化时枚举
            // 显示器，避免把数据面（鼠标移动）拖进昂贵的系统调用。
            if self.geometry == Some(geometry) {
                return;
            }
            self.capture_scale = capture_scale(self.width, self.height, geometry);
            self.geometry = Some(geometry);
            #[cfg(target_os = "macos")]
            if let Backend::Helper(client) = &mut self.backend {
                client.send(&HelperRequest::Geometry {
                    x: geometry.x,
                    y: geometry.y,
                    width: geometry.width,
                    height: geometry.height,
                });
            }
        }
    }

    pub fn apply(&mut self, event: &ControlEvent) -> Result<()> {
        #[cfg(target_os = "macos")]
        if let Backend::Helper(client) = &mut self.backend {
            client.send(&HelperRequest::Event {
                event: event.clone(),
            });
            return Ok(());
        }
        match event {
            ControlEvent::MouseMove { x, y } => self.mouse_move(*x, *y),
            ControlEvent::MouseButton { button, down } => self.mouse_button(*button, *down),
            ControlEvent::MouseWheel { dx, dy } => self.mouse_wheel(*dx, *dy),
            ControlEvent::Key { key, code, down } => self.key(key, code, *down),
            ControlEvent::Text { text } => self.text(text),
            ControlEvent::ReleaseAll => self.release_all(),
            ControlEvent::SetCaptureSource { .. } => Ok(()),
            ControlEvent::ClipboardSet { text } => self.set_clipboard(text),
            ControlEvent::ClipboardGet => Ok(()),
            ControlEvent::ClipboardFilesGet => Ok(()),
            ControlEvent::ClipboardFilesSet { .. } => Ok(()),
            ControlEvent::ClipboardFilesStage => Ok(()),
            ControlEvent::WhiteboardStroke { .. }
            | ControlEvent::WhiteboardClear
            | ControlEvent::WhiteboardUndo
            | ControlEvent::WhiteboardVisible { .. } => Ok(()),
            ControlEvent::Ping { .. } => Ok(()),
            ControlEvent::SetVideoProfile { .. } => Ok(()),
            ControlEvent::SetCodec { .. } => Ok(()),
        }
    }

    fn mouse_move(&mut self, x: f32, y: f32) -> Result<()> {
        let x = x.clamp(0.0, 1.0);
        let y = y.clamp(0.0, 1.0);
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                let (origin_x, origin_y, _width, _height) = self
                    .geometry
                    .map(|geometry| {
                        (
                            geometry.x,
                            geometry.y,
                            geometry.width as i32,
                            geometry.height as i32,
                        )
                    })
                    .unwrap_or((0, 0, self.width, self.height));
                // 输入注入的坐标系（enigo）与屏幕捕获的坐标系可能不同：
                // Windows/部分 Linux 桌面开启显示缩放时，捕获拿到的是物理
                // 像素，而 enigo 按逻辑像素定位。按比例换算，否则鼠标会整体
                // 偏移（表现为“定位不准”甚至像只读）。
                let (scale_x, scale_y) = self.capture_scale;
                let px = (origin_x as f32 * scale_x) + x * self.width as f32;
                let py = (origin_y as f32 * scale_y) + y * self.height as f32;
                enigo
                    .move_mouse(px.round() as i32, py.round() as i32, Coordinate::Abs)
                    .context("移动鼠标失败")
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => {
                let stream = self
                    .wayland
                    .stream
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clone();
                let (last_x, last_y) = self.last_point.unwrap_or((0.5, 0.5));
                let dx = f64::from((x - last_x) * self.width as f32);
                let dy = f64::from((y - last_y) * self.height as f32);
                wayland::with_session(&self.wayland, |session| match &stream {
                    Some(stream) if session.started() => {
                        let px = f64::from(x) * f64::from(stream.width.max(1));
                        let py = f64::from(y) * f64::from(stream.height.max(1));
                        session.pointer_absolute(&stream.stream_path, px, py)
                    }
                    _ => {
                        if dx != 0.0 || dy != 0.0 {
                            session.pointer_relative(dx, dy)?;
                        }
                        Ok(())
                    }
                })?;
                self.last_point = Some((x, y));
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Backend::Helper(_) => Ok(()),
        }
    }

    fn mouse_button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                let button = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Middle => Button::Middle,
                    MouseButton::Right => Button::Right,
                    MouseButton::Back => Button::Back,
                    MouseButton::Forward => Button::Forward,
                };
                let direction = if down {
                    Direction::Press
                } else {
                    Direction::Release
                };
                enigo.button(button, direction).context("鼠标按键注入失败")
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => {
                let button = match button {
                    MouseButton::Left => 272,
                    MouseButton::Middle => 274,
                    MouseButton::Right => 273,
                    MouseButton::Back => 275,
                    MouseButton::Forward => 276,
                };
                wayland::with_session(&self.wayland, |session| {
                    session.pointer_button(button, down)
                })
            }
            #[cfg(target_os = "macos")]
            Backend::Helper(_) => Ok(()),
        }
    }

    fn mouse_wheel(&mut self, dx: f32, dy: f32) -> Result<()> {
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                if dy != 0.0 {
                    let steps = (dy / 100.0).round() as i32;
                    if steps != 0 {
                        enigo
                            .scroll(steps, Axis::Vertical)
                            .context("滚轮注入失败")?;
                    }
                }
                if dx != 0.0 {
                    let steps = (dx / 100.0).round() as i32;
                    if steps != 0 {
                        enigo
                            .scroll(steps, Axis::Horizontal)
                            .context("横向滚轮注入失败")?;
                    }
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => wayland::with_session(&self.wayland, |session| {
                if dy != 0.0 {
                    let steps = (dy / 100.0).round() as i32;
                    if steps != 0 {
                        session.pointer_axis_discrete(0, steps)?;
                    }
                }
                if dx != 0.0 {
                    let steps = (dx / 100.0).round() as i32;
                    if steps != 0 {
                        session.pointer_axis_discrete(1, steps)?;
                    }
                }
                Ok(())
            }),
            #[cfg(target_os = "macos")]
            Backend::Helper(_) => Ok(()),
        }
    }

    fn key(&mut self, key: &str, code: &str, down: bool) -> Result<()> {
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                let direction = if down {
                    Direction::Press
                } else {
                    Direction::Release
                };
                if let Some(key) = key_from_event(key, code) {
                    enigo.key(key, direction).context("键盘按键注入失败")?;
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => {
                if let Some(code) = wayland::evdev_keycode(code, key) {
                    return wayland::with_session(&self.wayland, |session| {
                        session.keycode(code, down)
                    });
                }
                if key.chars().count() == 1 {
                    if let Some(keysym) = key.chars().next().and_then(wayland::char_keysym) {
                        return wayland::with_session(&self.wayland, |session| {
                            session.keysym(keysym, down)
                        });
                    }
                }
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Backend::Helper(_) => Ok(()),
        }
    }

    fn text(&mut self, text: &str) -> Result<()> {
        match &mut self.backend {
            Backend::Enigo(enigo) => enigo.text(text).context("文本输入失败"),
            #[cfg(target_os = "linux")]
            Backend::Wayland => wayland::with_session(&self.wayland, |session| {
                for ch in text.chars() {
                    let Some(keysym) = wayland::char_keysym(ch) else {
                        continue;
                    };
                    session.keysym(keysym, true)?;
                    session.keysym(keysym, false)?;
                }
                Ok(())
            }),
            #[cfg(target_os = "macos")]
            Backend::Helper(_) => Ok(()),
        }
    }

    fn release_all(&mut self) -> Result<()> {
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                for key in [Key::Shift, Key::Control, Key::Alt, Key::Meta] {
                    let _ = enigo.key(key, Direction::Release);
                }
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => {
                let _ = wayland::with_session(&self.wayland, |session| {
                    for code in [42u32, 54, 29, 97, 56, 100, 125, 126] {
                        let _ = session.keycode(code, false);
                    }
                    Ok(())
                });
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Backend::Helper(client) => {
                // 助手进程负责释放修饰键；这里显式通知一次，避免对端断线
                client.send(&HelperRequest::Event {
                    event: ControlEvent::ReleaseAll,
                });
                Ok(())
            }
        }
    }

    pub fn set_clipboard(&mut self, text: &str) -> Result<()> {
        let clipboard = self
            .clipboard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("本机剪贴板不可用"))?;
        clipboard
            .set_text(text.to_owned())
            .context("写入本机剪贴板失败")
    }

    pub fn clipboard_text(&mut self) -> Result<String> {
        let clipboard = self
            .clipboard
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("本机剪贴板不可用"))?;
        clipboard.get_text().context("读取本机剪贴板失败")
    }

    /// Current OS clipboard file/folder list.
    pub fn clipboard_files(&mut self) -> Result<Vec<String>> {
        Ok(crate::clipboard::get_files()?
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect())
    }

    /// Replace the OS clipboard with a file/folder list.
    pub fn set_clipboard_files(&mut self, paths: &[String]) -> Result<()> {
        let paths = paths
            .iter()
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
        crate::clipboard::set_files(&paths)
    }

    /// Inject Ctrl+V after a clipboard change.
    pub fn paste(&mut self) -> Result<()> {
        #[cfg(windows)]
        {
            let before = foreground_title();
            focus_window_at_cursor();
            // SetForegroundWindow is asynchronous; give the target window a
            std::thread::sleep(std::time::Duration::from_millis(200));
            let after = foreground_title();
            tracing::info!(%before, %after, "远程桌面剪贴板粘贴");
            // Use virtual-key events directly. Enigo's Unicode path adds
            unsafe {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    keybd_event, KEYEVENTF_KEYUP, VK_CONTROL, VK_V,
                };
                keybd_event(VK_CONTROL as u8, 0, 0, 0);
                keybd_event(VK_V as u8, 0, 0, 0);
                keybd_event(VK_V as u8, 0, KEYEVENTF_KEYUP, 0);
                keybd_event(VK_CONTROL as u8, 0, KEYEVENTF_KEYUP, 0);
            }
            return Ok(());
        }
        #[cfg(not(windows))]
        match &mut self.backend {
            Backend::Enigo(enigo) => {
                enigo.key(Key::Control, Direction::Press)?;
                enigo.key(Key::Unicode('v'), Direction::Press)?;
                enigo.key(Key::Unicode('v'), Direction::Release)?;
                enigo.key(Key::Control, Direction::Release)?;
                Ok(())
            }
            #[cfg(target_os = "linux")]
            Backend::Wayland => wayland::with_session(&self.wayland, |session| {
                // KEY_LEFTCTRL=29, KEY_V=47
                session.keycode(29, true)?;
                session.keycode(47, true)?;
                session.keycode(47, false)?;
                session.keycode(29, false)?;
                Ok(())
            }),
            #[cfg(target_os = "macos")]
            Backend::Helper(client) => {
                for event in [
                    ControlEvent::Key {
                        key: "Control".into(),
                        code: "ControlLeft".into(),
                        down: true,
                    },
                    ControlEvent::Key {
                        key: "v".into(),
                        code: "KeyV".into(),
                        down: true,
                    },
                    ControlEvent::Key {
                        key: "v".into(),
                        code: "KeyV".into(),
                        down: false,
                    },
                    ControlEvent::Key {
                        key: "Control".into(),
                        code: "ControlLeft".into(),
                        down: false,
                    },
                ] {
                    client.send(&HelperRequest::Event { event });
                }
                Ok(())
            }
        }
    }
}

/// 计算 enigo 逻辑坐标与捕获物理坐标的缩放比。
///
/// `enigo_size` 是 `main_display()` 的返回值（DPI 不感知进程会被系统缩小），
/// `geometry` 是捕获源的实际像素尺寸。找到包含捕获区域的显示器，用它的
/// 物理尺寸做分母；找不到时视为 1:1。
fn capture_scale(enigo_width: i32, enigo_height: i32, geometry: CaptureGeometry) -> (f32, f32) {
    if enigo_width <= 0 || enigo_height <= 0 || geometry.width == 0 || geometry.height == 0 {
        return (1.0, 1.0);
    }
    let center_x = geometry.x + geometry.width as i32 / 2;
    let center_y = geometry.y + geometry.height as i32 / 2;
    let display = crate::capture::displays().into_iter().find(|display| {
        center_x >= display.x
            && center_x < display.x + display.width as i32
            && center_y >= display.y
            && center_y < display.y + display.height as i32
    });
    let (physical_width, physical_height) = display
        .map(|display| (display.width, display.height))
        .unwrap_or((geometry.width, geometry.height));
    if physical_width == 0 || physical_height == 0 {
        return (1.0, 1.0);
    }
    (
        enigo_width as f32 / physical_width as f32,
        enigo_height as f32 / physical_height as f32,
    )
}

fn build_backend(kind: SessionKind, wayland: &Arc<WaylandShared>) -> Result<(Backend, i32, i32)> {
    #[cfg(target_os = "linux")]
    if kind == SessionKind::Wayland {
        if wayland::ensure_session(wayland).is_ok() {
            let displays = crate::capture::displays();
            let size = displays
                .iter()
                .find(|display| display.primary)
                .or_else(|| displays.first())
                .map(|display| (display.width as i32, display.height as i32))
                .unwrap_or((1920, 1080));
            return Ok((Backend::Wayland, size.0, size.1));
        }
        // Fall through to XWayland when the compositor API is unavailable.
    }
    let _ = kind;
    let _ = wayland;
    let enigo = Enigo::new(&Settings::default()).context("初始化输入注入失败")?;
    let (width, height) = enigo.main_display().context("读取主显示器尺寸失败")?;
    Ok((Backend::Enigo(enigo), width, height))
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        // A dropped controller may have left Shift/Ctrl/Alt pressed. Release
        let _ = self.release_all();
    }
}

#[cfg(windows)]
fn foreground_title() -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};

    let handle = unsafe { GetForegroundWindow() };
    if handle.is_null() {
        return "<none>".to_owned();
    }
    let mut buffer = [0u16; 256];
    let len = unsafe { GetWindowTextW(handle, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len <= 0 {
        return "<empty>".to_owned();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

#[cfg(windows)]
fn windows_desktop_name(window_station: bool) -> String {
    use windows_sys::Win32::System::{
        StationsAndDesktops::{
            GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
        },
        Threading::GetCurrentThreadId,
    };

    let handle = unsafe {
        if window_station {
            GetProcessWindowStation()
        } else {
            GetThreadDesktop(GetCurrentThreadId())
        }
    };
    if handle.is_null() {
        return "<none>".to_owned();
    }
    let mut buffer = [0u16; 256];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            handle,
            UOI_NAME,
            buffer.as_mut_ptr() as *mut _,
            (buffer.len() * 2) as u32,
            &mut needed,
        )
    };
    if ok == 0 || needed == 0 {
        return format!("<error {}>", std::io::Error::last_os_error());
    }
    let len = (needed as usize / 2).min(buffer.len());
    String::from_utf16_lossy(&buffer[..len])
}

#[cfg(windows)]
fn focus_window_at_cursor() {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{
            GetAncestor, GetCursorPos, SetForegroundWindow, WindowFromPoint, GA_ROOT,
        },
    };

    // SAFETY: all handles are checked and only used for the duration of the
    // call. Failure is non-fatal: paste still reaches the current foreground
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let window = WindowFromPoint(point);
        if window.is_null() {
            return;
        }
        let root = GetAncestor(window, GA_ROOT);
        if !root.is_null() {
            SetForegroundWindow(root);
        }
    }
}

fn key_from_event(key: &str, code: &str) -> Option<Key> {
    if let Some(special) = special_key(code).or_else(|| special_key(key)) {
        return Some(special);
    }
    if let Some(ch) = key.chars().next().filter(|_| key.chars().count() == 1) {
        #[cfg(target_os = "windows")]
        if let Some(vk) = windows_letter(ch) {
            return Some(vk);
        }
        return Some(Key::Unicode(ch));
    }
    None
}

fn special_key(name: &str) -> Option<Key> {
    let key = match name {
        "Enter" | "Return" | "NumpadEnter" => Key::Return,
        "Backspace" => Key::Backspace,
        "Tab" => Key::Tab,
        "Escape" | "Esc" => Key::Escape,
        "Delete" | "Del" => Key::Delete,
        // macOS 没有 Insert 键，enigo 在 macOS 上也不暴露该变体；
        #[cfg(target_os = "macos")]
        "Insert" | "Ins" => Key::Help,
        #[cfg(not(target_os = "macos"))]
        "Insert" | "Ins" => Key::Insert,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" | "Prior" => Key::PageUp,
        "PageDown" | "Next" => Key::PageDown,
        "ArrowUp" | "Up" => Key::UpArrow,
        "ArrowDown" | "Down" => Key::DownArrow,
        "ArrowLeft" | "Left" => Key::LeftArrow,
        "ArrowRight" | "Right" => Key::RightArrow,
        "Shift" | "ShiftLeft" | "ShiftRight" => Key::Shift,
        "Control" | "ControlLeft" | "ControlRight" | "Ctrl" => Key::Control,
        "Alt" | "AltLeft" | "AltRight" | "Option" => Key::Alt,
        "Meta" | "MetaLeft" | "MetaRight" | "OS" | "Command" | "Cmd" => Key::Meta,
        "CapsLock" => Key::CapsLock,
        "Space" | "Spacebar" => Key::Space,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        "F13" => Key::F13,
        "F14" => Key::F14,
        "F15" => Key::F15,
        "F16" => Key::F16,
        "F17" => Key::F17,
        "F18" => Key::F18,
        "F19" => Key::F19,
        "F20" => Key::F20,
        _ => return None,
    };
    Some(key)
}

#[cfg(target_os = "windows")]
fn windows_letter(ch: char) -> Option<Key> {
    let key = match ch.to_ascii_uppercase() {
        'A' => Key::A,
        'B' => Key::B,
        'C' => Key::C,
        'D' => Key::D,
        'E' => Key::E,
        'F' => Key::F,
        'G' => Key::G,
        'H' => Key::H,
        'I' => Key::I,
        'J' => Key::J,
        'K' => Key::K,
        'L' => Key::L,
        'M' => Key::M,
        'N' => Key::N,
        'O' => Key::O,
        'P' => Key::P,
        'Q' => Key::Q,
        'R' => Key::R,
        'S' => Key::S,
        'T' => Key::T,
        'U' => Key::U,
        'V' => Key::V,
        'W' => Key::W,
        'X' => Key::X,
        'Y' => Key::Y,
        'Z' => Key::Z,
        _ => return None,
    };
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_browser_keys() {
        assert_eq!(special_key("Enter"), Some(Key::Return));
        assert_eq!(special_key("ArrowLeft"), Some(Key::LeftArrow));
        assert_eq!(special_key("ControlLeft"), Some(Key::Control));
        #[cfg(target_os = "windows")]
        assert_eq!(key_from_event("a", "KeyA"), Some(Key::A));
        #[cfg(not(target_os = "windows"))]
        assert_eq!(key_from_event("a", "KeyA"), Some(Key::Unicode('a')));
        assert_eq!(key_from_event("F1", "F1"), Some(Key::F1));
        assert_eq!(key_from_event("Unidentified", "Unidentified"), None);
    }
}
