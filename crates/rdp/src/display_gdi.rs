//! Windows GDI 桌面捕获（DXGI Desktop Duplication 的兜底路径）。
//!
//! DXGI 桌面复制在部分环境下会永久不可用：`DuplicateOutput` 可能返回
//! `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`（同一桌面复制名额被别的程序占满）、
//! `DXGI_ERROR_UNSUPPORTED`（虚拟机显示驱动不支持），或设备创建被驱动重置打断。
//! 此时 `scrap::Capturer::new` 只会返回错误，被控端连线后没有任何画面（黑屏），
//! 而且采集循环会无限重试。
//!
//! 这里的 GDI 兜底用 `GetDC(NULL)` + `BitBlt(SRCCOPY | CAPTUREBLT)` +
//! `GetDIBits` 抓屏：没有脏矩形、每次全屏拷贝，开销比 DXGI 大，但只在 DXGI
//! 不可用时启用，保证「远程桌面永远有画面」。

use std::{ffi::c_void, io, mem::size_of, ptr};

use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
    },
    UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
};

/// 一块屏幕区域（GDI 设备坐标）的捕获器。
pub struct DisplayCapturer {
    /// 捕获区域左上角（GDI 设备坐标；进程 DPI 不感知时已按比例折算）。
    origin: (i32, i32),
    width: usize,
    height: usize,
    /// 复用的 DIB 缓冲（top-down BGRA）。
    pixels: Vec<u8>,
}

impl DisplayCapturer {
    /// `origin`/`width`/`height` 是显示器的物理像素矩形（取自 `monitor_bounds`）。
    ///
    /// 构造时把**当前线程**切到 per-monitor DPI aware v2：进程若是 DPI 不感知的，
    /// 系统会把屏幕 DC 按比例缩小，直接用物理坐标 BitBlt 只会拷到画面一角。
    /// 采集线程是专用的，线程级覆盖不会影响 GUI。
    ///
    /// 构造时立刻抓一帧：`GetDC(NULL)` 拿不到桌面（例如跑在 session 0 的服务里）
    /// 或 `BitBlt` 失败时直接返回错误，让上层判定「捕获不可用」，而不是装成
    /// 成功之后每帧失败。
    pub fn new(origin: (i32, i32), width: usize, height: usize) -> io::Result<Self> {
        if width == 0 || height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "显示器尺寸为 0",
            ));
        }
        make_thread_dpi_aware();
        let mut capturer = Self {
            origin,
            width,
            height,
            pixels: Vec::new(),
        };
        capturer.pixels = vec![0; width * height * 4];
        capturer.capture()?;
        Ok(capturer)
    }

    /// 捕获区域左上角（物理像素坐标）。
    pub fn origin(&self) -> (i32, i32) {
        self.origin
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// 显示器分辨率 / 排列变化后更新几何（物理像素矩形）。
    pub fn set_geometry(&mut self, origin: (i32, i32), width: usize, height: usize) {
        self.origin = origin;
        let width = width.max(1);
        let height = height.max(1);
        if self.width != width || self.height != height {
            self.width = width;
            self.height = height;
            self.pixels.resize(self.width * self.height * 4, 0);
        }
    }

    /// 抓一帧，返回 top-down BGRA 像素（`width * height * 4` 字节）。
    ///
    /// 缓冲在 `self.pixels` 里复用，逐帧不分配内存（数据面红线：
    /// 禁止逐帧无界内存分配）。
    pub fn capture(&mut self) -> io::Result<&[u8]> {
        let width = self.width as i32;
        let height = self.height as i32;
        if width <= 0 || height <= 0 {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "显示器不可用"));
        }
        let null_window: HWND = ptr::null_mut();
        unsafe {
            // hwnd = NULL：整个屏幕的 DC。
            let screen_dc = GetDC(null_window);
            if screen_dc.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                let error = io::Error::last_os_error();
                ReleaseDC(null_window, screen_dc);
                return Err(error);
            }
            let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
            if bitmap.is_null() {
                let error = io::Error::last_os_error();
                DeleteDC(mem_dc);
                ReleaseDC(null_window, screen_dc);
                return Err(error);
            }
            let old = SelectObject(mem_dc, bitmap as HGDIOBJ);
            // CAPTUREBLT：让 DWM 合成的分层窗口也进画面。
            let copied = BitBlt(
                mem_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                self.origin.0,
                self.origin.1,
                SRCCOPY | CAPTUREBLT,
            );
            if copied == 0 {
                let error = io::Error::last_os_error();
                SelectObject(mem_dc, old);
                DeleteObject(bitmap as HGDIOBJ);
                DeleteDC(mem_dc);
                ReleaseDC(null_window, screen_dc);
                return Err(error);
            }

            // windows-sys 的结构体是纯 POD，先清零再填必要字段。
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = std::mem::zeroed::<BITMAPINFOHEADER>();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            // 负高度 = top-down 行序，和 DXGI 路径一致。
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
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
            ReleaseDC(null_window, screen_dc);
            if lines == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(&self.pixels)
    }
}

/// 把当前线程切到 per-monitor DPI aware v2（失败则保持原样）。
///
/// 失败不影响功能：只是高 DPI 缩放下 BitBlt 可能只拷到部分画面，比完全没画面好。
fn make_thread_dpi_aware() {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 显示器在虚拟桌面里的物理像素矩形 `(x, y, width, height)`。
///
/// `scrap::Display` 报的是 DXGI 输出的物理分辨率，`MonitorFromPoint` +
/// `GetMonitorInfoW` 给出同一坐标系下的显示器矩形（多屏排列含负坐标）。
/// 拿不到监视器信息时返回 `None`，调用方退回 `scrap` 的尺寸。
pub fn monitor_bounds(origin: (i32, i32)) -> Option<(i32, i32, usize, usize)> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    };
    unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: origin.0,
                y: origin.1,
            },
            MONITOR_DEFAULTTONEAREST,
        );
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let width = info.rcMonitor.right.saturating_sub(info.rcMonitor.left);
        let height = info.rcMonitor.bottom.saturating_sub(info.rcMonitor.top);
        if width <= 0 || height <= 0 {
            return None;
        }
        Some((
            info.rcMonitor.left,
            info.rcMonitor.top,
            width as usize,
            height as usize,
        ))
    }
}
