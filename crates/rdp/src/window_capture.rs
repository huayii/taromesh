//! Top-level window capture.

use std::io;

use crate::protocol::WindowInfo;

pub fn list_windows() -> Vec<WindowInfo> {
    platform::list_windows()
}

pub struct WindowCapturer {
    platform: platform::WindowCapturer,
}

impl WindowCapturer {
    pub fn new(id: u64) -> io::Result<Self> {
        Ok(Self {
            platform: platform::WindowCapturer::new(id)?,
        })
    }

    pub fn width(&self) -> usize {
        self.platform.width()
    }

    pub fn height(&self) -> usize {
        self.platform.height()
    }

    pub fn origin(&self) -> (i32, i32) {
        self.platform.origin()
    }

    /// Return top-down BGRA pixels.
    pub fn capture(&mut self) -> io::Result<Vec<u8>> {
        self.platform.capture()
    }
}

#[cfg(windows)]
mod platform {
    use std::{ffi::c_void, io, mem::size_of};

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, RECT},
        Graphics::Gdi::{
            BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
            GetWindowDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
            DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
        },
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
            GetWindowThreadProcessId, IsWindowVisible,
        },
    };

    use crate::protocol::WindowInfo;

    pub fn list_windows() -> Vec<WindowInfo> {
        let mut out = Vec::<WindowInfo>::new();
        unsafe {
            EnumWindows(
                Some(enum_window),
                &mut out as *mut Vec<WindowInfo> as LPARAM,
            );
        }
        out
    }

    unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> i32 {
        let out = &mut *(lparam as *mut Vec<WindowInfo>);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut title = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        if copied <= 0 {
            return 1;
        }
        title.truncate(copied as usize);
        let title = String::from_utf16_lossy(&title);
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return 1;
        }
        let width = rect.right.saturating_sub(rect.left);
        let height = rect.bottom.saturating_sub(rect.top);
        if width <= 0 || height <= 0 {
            return 1;
        }
        out.push(WindowInfo {
            id: hwnd as usize as u64,
            title,
            width: width as u32,
            height: height as u32,
        });
        1
    }

    pub struct WindowCapturer {
        hwnd: HWND,
        width: usize,
        height: usize,
        pixels: Vec<u8>,
    }

    impl WindowCapturer {
        pub fn new(id: u64) -> io::Result<Self> {
            let hwnd = id as usize as HWND;
            if hwnd.is_null() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "无效窗口句柄"));
            }
            let mut capturer = Self {
                hwnd,
                width: 0,
                height: 0,
                pixels: Vec::new(),
            };
            capturer.refresh_size()?;
            Ok(capturer)
        }

        fn refresh_size(&mut self) -> io::Result<()> {
            let mut rect = RECT::default();
            let ok = unsafe { GetWindowRect(self.hwnd, &mut rect) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            let width = rect.right.saturating_sub(rect.left);
            let height = rect.bottom.saturating_sub(rect.top);
            if width <= 0 || height <= 0 {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "窗口已最小化"));
            }
            self.width = width as usize;
            self.height = height as usize;
            self.pixels.resize(self.width * self.height * 4, 0);
            Ok(())
        }

        pub fn origin(&self) -> (i32, i32) {
            let mut rect = RECT::default();
            let ok = unsafe { GetWindowRect(self.hwnd, &mut rect) };
            if ok == 0 {
                return (0, 0);
            }
            (rect.left, rect.top)
        }

        pub fn width(&self) -> usize {
            self.width
        }

        pub fn height(&self) -> usize {
            self.height
        }

        pub fn capture(&mut self) -> io::Result<Vec<u8>> {
            self.refresh_size()?;
            let width = self.width as i32;
            let height = self.height as i32;
            unsafe {
                let window_dc = GetWindowDC(self.hwnd);
                if window_dc.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let mem_dc = CreateCompatibleDC(window_dc);
                if mem_dc.is_null() {
                    ReleaseDC(self.hwnd, window_dc);
                    return Err(io::Error::last_os_error());
                }
                let bitmap = CreateCompatibleBitmap(window_dc, width, height);
                if bitmap.is_null() {
                    DeleteDC(mem_dc);
                    ReleaseDC(self.hwnd, window_dc);
                    return Err(io::Error::last_os_error());
                }
                let old = SelectObject(mem_dc, bitmap as HGDIOBJ);
                let copied = BitBlt(
                    mem_dc,
                    0,
                    0,
                    width,
                    height,
                    window_dc,
                    0,
                    0,
                    SRCCOPY | CAPTUREBLT,
                );
                if copied == 0 {
                    SelectObject(mem_dc, old);
                    DeleteObject(bitmap as HGDIOBJ);
                    DeleteDC(mem_dc);
                    ReleaseDC(self.hwnd, window_dc);
                    return Err(io::Error::last_os_error());
                }

                let mut info = BITMAPINFO::default();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negative height requests top-down rows, matching the
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                };
                let lines = GetDIBits(
                    mem_dc,
                    bitmap,
                    0,
                    height as u32,
                    self.pixels.as_mut_ptr() as *mut c_void,
                    &mut info,
                    DIB_RGB_COLORS,
                );
                SelectObject(mem_dc, old);
                DeleteObject(bitmap as HGDIOBJ);
                DeleteDC(mem_dc);
                ReleaseDC(self.hwnd, window_dc);
                if lines == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let len = self.width * self.height * 4;
            let mut out = self.pixels.clone();
            out.truncate(len);
            Ok(out)
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;

    use x11rb::{
        connection::Connection,
        protocol::xproto::{
            Atom, AtomEnum, ConnectionExt, ImageFormat, MapState, Window, WindowClass,
        },
        rust_connection::RustConnection,
    };

    use crate::protocol::WindowInfo;

    fn io_error(error: impl std::fmt::Display) -> io::Error {
        io::Error::other(error.to_string())
    }

    pub fn list_windows() -> Vec<WindowInfo> {
        let Ok((connection, screen_num)) = x11rb::connect(None) else {
            return Vec::new();
        };
        list_from(&connection, screen_num).unwrap_or_default()
    }

    fn list_from(connection: &RustConnection, screen_num: usize) -> Option<Vec<WindowInfo>> {
        let root = connection.setup().roots.get(screen_num)?.root;
        let tree = connection.query_tree(root).ok()?.reply().ok()?;
        let net_name = intern(connection, b"_NET_WM_NAME")?;
        let utf8 = intern(connection, b"UTF8_STRING")?;
        let mut out = Vec::new();
        for window in tree.children {
            let Ok(attributes) = connection.get_window_attributes(window).ok()?.reply() else {
                continue;
            };
            if attributes.map_state != MapState::VIEWABLE
                || attributes.class == WindowClass::INPUT_ONLY
                || attributes.override_redirect
            {
                continue;
            }
            let Ok(geometry) = connection.get_geometry(window).ok()?.reply() else {
                continue;
            };
            if geometry.width == 0 || geometry.height == 0 {
                continue;
            }
            let Some(title) = read_property(connection, window, net_name, utf8)
                .or_else(|| read_property(connection, window, AtomEnum::WM_NAME, AtomEnum::STRING))
            else {
                continue;
            };
            let title = title.trim_end_matches('\0').trim().to_owned();
            if title.is_empty() {
                continue;
            }
            out.push(WindowInfo {
                id: u64::from(window),
                title,
                width: u32::from(geometry.width),
                height: u32::from(geometry.height),
            });
        }
        Some(out)
    }

    fn intern(connection: &RustConnection, name: &[u8]) -> Option<Atom> {
        connection
            .intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|reply| reply.atom)
    }

    fn read_property(
        connection: &RustConnection,
        window: Window,
        property: impl Into<Atom>,
        type_: impl Into<Atom>,
    ) -> Option<String> {
        let reply = connection
            .get_property(false, window, property, type_, 0, 4096)
            .ok()?
            .reply()
            .ok()?;
        if reply.format != 8 || reply.value.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&reply.value).into_owned())
    }

    pub struct WindowCapturer {
        connection: RustConnection,
        root: Window,
        window: Window,
        width: usize,
        height: usize,
        bits_per_pixel: u8,
    }

    impl WindowCapturer {
        pub fn new(id: u64) -> io::Result<Self> {
            let (connection, screen_num) = x11rb::connect(None).map_err(io_error)?;
            let root = connection
                .setup()
                .roots
                .get(screen_num)
                .map(|screen| screen.root)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "X11 屏幕不存在"))?;
            let window = u32::try_from(id)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "无效 X11 窗口句柄"))?;
            let mut capturer = Self {
                connection,
                root,
                window,
                width: 0,
                height: 0,
                bits_per_pixel: 32,
            };
            capturer.refresh()?;
            Ok(capturer)
        }

        fn refresh(&mut self) -> io::Result<()> {
            let geometry = self
                .connection
                .get_geometry(self.window)
                .map_err(io_error)?
                .reply()
                .map_err(io_error)?;
            if geometry.width == 0 || geometry.height == 0 {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "窗口已最小化"));
            }
            self.width = usize::from(geometry.width);
            self.height = usize::from(geometry.height);
            self.bits_per_pixel = self
                .connection
                .setup()
                .pixmap_formats
                .iter()
                .find(|format| format.depth == geometry.depth)
                .map(|format| format.bits_per_pixel)
                .unwrap_or(32);
            Ok(())
        }

        pub fn origin(&self) -> (i32, i32) {
            self.connection
                .translate_coordinates(self.window, self.root, 0, 0)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| (i32::from(reply.dst_x), i32::from(reply.dst_y)))
                .unwrap_or((0, 0))
        }

        pub fn width(&self) -> usize {
            self.width
        }

        pub fn height(&self) -> usize {
            self.height
        }

        pub fn capture(&mut self) -> io::Result<Vec<u8>> {
            self.refresh()?;
            let width = u16::try_from(self.width)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "窗口过宽"))?;
            let height = u16::try_from(self.height)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "窗口过高"))?;
            let reply = self
                .connection
                .get_image(
                    ImageFormat::Z_PIXMAP,
                    self.window,
                    0,
                    0,
                    width,
                    height,
                    u32::MAX,
                )
                .map_err(io_error)?
                .reply()
                .map_err(io_error)?;
            convert_to_bgra(&reply.data, self.width, self.height, self.bits_per_pixel)
        }
    }

    fn convert_to_bgra(
        data: &[u8],
        width: usize,
        height: usize,
        bits_per_pixel: u8,
    ) -> io::Result<Vec<u8>> {
        match bits_per_pixel {
            32 => {
                let needed = width * height * 4;
                if data.len() < needed {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "X11 窗口图像数据不完整",
                    ));
                }
                // X11 TrueColor pixels are BGRX on little-endian servers.
                Ok(data[..needed].to_vec())
            }
            24 => {
                let stride = (width * 3 + 3) & !3;
                if data.len() < stride * height {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "X11 窗口图像数据不完整",
                    ));
                }
                let mut out = vec![0u8; width * height * 4];
                for y in 0..height {
                    let source = &data[y * stride..];
                    let target = &mut out[y * width * 4..(y + 1) * width * 4];
                    for x in 0..width {
                        target[x * 4] = source[x * 3];
                        target[x * 4 + 1] = source[x * 3 + 1];
                        target[x * 4 + 2] = source[x * 3 + 2];
                        target[x * 4 + 3] = 255;
                    }
                }
                Ok(out)
            }
            other => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("不支持 {other} bpp 的 X11 窗口"),
            )),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::io;

    use crate::protocol::WindowInfo;

    fn io_error(error: impl std::fmt::Display) -> io::Error {
        io::Error::other(error.to_string())
    }

    pub fn list_windows() -> Vec<WindowInfo> {
        let Ok(windows) = xcap::Window::all() else {
            return Vec::new();
        };
        let own_pid = std::process::id();
        windows
            .into_iter()
            .filter_map(|window| {
                if window.pid().ok() == Some(own_pid) || window.is_minimized().unwrap_or(true) {
                    return None;
                }
                let title = window.title().ok()?;
                if title.trim().is_empty() {
                    return None;
                }
                let width = window.width().ok()?;
                let height = window.height().ok()?;
                if width == 0 || height == 0 {
                    return None;
                }
                Some(WindowInfo {
                    id: u64::from(window.id().ok()?),
                    title,
                    width,
                    height,
                })
            })
            .collect()
    }

    pub struct WindowCapturer {
        window: xcap::Window,
        width: usize,
        height: usize,
    }

    impl WindowCapturer {
        pub fn new(id: u64) -> io::Result<Self> {
            let windows = xcap::Window::all().map_err(io_error)?;
            let window = windows
                .into_iter()
                .find(|window| window.id().ok().map(u64::from) == Some(id))
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "窗口不存在"))?;
            let mut capturer = Self {
                window,
                width: 0,
                height: 0,
            };
            capturer.refresh()?;
            Ok(capturer)
        }

        fn refresh(&mut self) -> io::Result<()> {
            let width = self.window.width().map_err(io_error)? as usize;
            let height = self.window.height().map_err(io_error)? as usize;
            if width == 0 || height == 0 {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "窗口已最小化"));
            }
            self.width = width;
            self.height = height;
            Ok(())
        }

        pub fn origin(&self) -> (i32, i32) {
            (
                self.window.x().unwrap_or_default(),
                self.window.y().unwrap_or_default(),
            )
        }

        pub fn width(&self) -> usize {
            self.width
        }

        pub fn height(&self) -> usize {
            self.height
        }

        pub fn capture(&mut self) -> io::Result<Vec<u8>> {
            let image = self.window.capture_image().map_err(io_error)?;
            let (width, height) = image.dimensions();
            self.width = width as usize;
            self.height = height as usize;
            // xcap returns RGBA; capture.rs expects ARGB byte order on macOS.
            let source = image.into_raw();
            let mut out = Vec::with_capacity(source.len());
            for pixel in source.chunks_exact(4) {
                out.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
            }
            Ok(out)
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use std::io;

    use crate::protocol::WindowInfo;

    pub fn list_windows() -> Vec<WindowInfo> {
        Vec::new()
    }

    pub struct WindowCapturer;

    impl WindowCapturer {
        pub fn new(_id: u64) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "当前平台不支持窗口捕获",
            ))
        }

        pub fn origin(&self) -> (i32, i32) {
            (0, 0)
        }

        pub fn width(&self) -> usize {
            0
        }

        pub fn height(&self) -> usize {
            0
        }

        pub fn capture(&mut self) -> io::Result<Vec<u8>> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "当前平台不支持窗口捕获",
            ))
        }
    }
}
