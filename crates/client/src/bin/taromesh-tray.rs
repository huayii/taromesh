#![cfg_attr(windows, windows_subsystem = "windows")]
//! TaroMesh 任务栏托盘（独立于 client-gui）。

#[cfg(windows)]
mod win {
    use common::i18n::tr;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT,
        WPARAM,
    };
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ASSIGN_PRIMARY,
        TOKEN_DUPLICATE, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, CreateProcessWithTokenW, OpenProcess, OpenProcessToken,
        CREATE_UNICODE_ENVIRONMENT, LOGON_WITH_PROFILE, PROCESS_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::Shell::{
        ExtractIconExW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, ChangeWindowMessageFilterEx, CopyIcon, CreatePopupMenu, CreateWindowExW,
        DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW,
        GetCursorPos, GetMessageW, GetShellWindow, GetWindowThreadProcessId, KillTimer, LoadIconW,
        PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
        SetTimer, ShowWindow, TrackPopupMenu, TranslateMessage, IDI_APPLICATION, MF_SEPARATOR,
        MF_STRING, MSG, MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL,
        PBT_APMRESUMESUSPEND, SW_RESTORE, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE,
        WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
        WS_OVERLAPPED,
    };

    use service::{ServiceSpec, ServiceState};

    const TRAY_CALLBACK: u32 = WM_APP + 1;
    const TIMER_ID: usize = 1;
    /// 图标状态轮询：2 秒一次，足够跟上「正在连接」的闪现节奏，
    /// 又不会让托盘自己做无谓的忙轮询。
    const TIMER_INTERVAL_MS: u32 = 1_000;
    /// 「正在连服务器」时彩色/灰的交替周期（毫秒）。
    const BLINK_PERIOD_MS: u64 = 600;
    const MENU_OPEN: usize = 1;
    const MENU_TOGGLE: usize = 2;
    const MENU_QUIT: usize = 3;

    fn wide(value: &str) -> Vec<u16> {
        wide_os(OsStr::new(value))
    }

    /// 把任意 `OsStr`（可能是非 UTF-8 的 Windows 路径）转成以 NUL 结尾的宽字符。
    fn wide_os(value: &OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn parse_args() -> (PathBuf, Option<PathBuf>) {
        let mut dir = None;
        let mut config = None;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--dir" => {
                    index += 1;
                    if let Some(value) = args.get(index) {
                        dir = Some(PathBuf::from(value));
                    }
                }
                "--config" => {
                    index += 1;
                    if let Some(value) = args.get(index) {
                        config = Some(PathBuf::from(value));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        let dir = dir.unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."))
        });
        (dir, config)
    }

    /// 与服务安装器一致的实例名推导：`taromesh-daemon-<config 路径哈希>`。
    fn service_spec(dir: &Path, config: &Option<PathBuf>) -> ServiceSpec {
        let mut spec = ServiceSpec::from_dir(dir, None);
        if let Some(path) = config {
            let instance = appconfig::instance_id(path);
            if !instance.is_empty() {
                spec.name = format!("{}-{}", service::SERVICE_NAME, instance);
                if let Ok(loaded) = appconfig::Config::load(path) {
                    let custom = loaded.service.service_name.trim();
                    if !custom.is_empty() {
                        spec.name = custom.to_owned();
                    }
                }
            }
        }
        spec
    }

    fn gui_path(dir: &Path) -> PathBuf {
        let sibling = dir
            .parent()
            .map(|parent| parent.join("client-gui.exe"))
            .unwrap_or_default();
        if sibling.exists() {
            return sibling;
        }
        dir.join("client-gui.exe")
    }

    /// 以**已登录用户**（资源管理器 shell 的令牌）启动 GUI。
    unsafe fn spawn_gui_as_logged_on_user(gui: &Path, workdir: &Path, log_dir: &Path) -> bool {
        let shell = GetShellWindow();
        if shell.is_null() {
            crate::tray_log(log_dir, "未找到资源管理器 shell 窗口");
            return false;
        }
        let mut shell_pid = 0u32;
        GetWindowThreadProcessId(shell, &mut shell_pid);
        if shell_pid == 0 {
            return false;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, shell_pid);
        if process.is_null() {
            crate::tray_log(
                log_dir,
                &format!("打开 shell 进程失败（error={}）", GetLastError()),
            );
            return false;
        }
        let mut token: HANDLE = std::ptr::null_mut();
        let opened = OpenProcessToken(
            process,
            TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY,
            &mut token,
        );
        CloseHandle(process);
        if opened == 0 || token.is_null() {
            crate::tray_log(
                log_dir,
                &format!("打开 shell 令牌失败（error={}）", GetLastError()),
            );
            return false;
        }
        let mut primary: HANDLE = std::ptr::null_mut();
        let duplicated = DuplicateTokenEx(
            token,
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        );
        CloseHandle(token);
        if duplicated == 0 || primary.is_null() {
            crate::tray_log(
                log_dir,
                &format!("复制 shell 令牌失败（error={}）", GetLastError()),
            );
            return false;
        }
        let mut environment: *mut core::ffi::c_void = std::ptr::null_mut();
        let with_env = CreateEnvironmentBlock(&mut environment, primary, 0) != 0;
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = std::mem::zeroed();
        let application = wide_os(gui.as_os_str());
        // lpCommandLine 必须可写；可执行文件路径已单独传入，这里只放带引号的路径。
        let mut command_line = wide(&format!("\"{}\"", gui.display()));
        let working_dir = wide_os(workdir.as_os_str());
        let created = CreateProcessWithTokenW(
            primary,
            LOGON_WITH_PROFILE,
            application.as_ptr(),
            command_line.as_mut_ptr(),
            if with_env {
                CREATE_UNICODE_ENVIRONMENT
            } else {
                0
            },
            if with_env {
                environment as *const core::ffi::c_void
            } else {
                std::ptr::null()
            },
            working_dir.as_ptr(),
            &startup,
            &mut info,
        );
        if with_env {
            DestroyEnvironmentBlock(environment as *const core::ffi::c_void);
        }
        CloseHandle(primary);
        if created == 0 {
            crate::tray_log(
                log_dir,
                &format!(
                    "以登录用户启动 GUI 失败：{}（error={}）",
                    gui.display(),
                    GetLastError()
                ),
            );
            return false;
        }
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
        crate::tray_log(
            log_dir,
            &format!("已以登录用户启动 GUI pid={}", info.dwProcessId),
        );
        true
    }

    /// 左键/菜单「打开」：优先激活已有主窗口，否则以普通权限启动 GUI。
    fn open_or_activate_gui(dir: &Path) {
        let title = wide("TaroMesh");
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            return;
        }
        let gui = gui_path(dir);
        if !gui.exists() {
            crate::tray_log(dir, "未找到 client-gui.exe（期望在服务目录的同级）");
            return;
        }
        let workdir = gui.parent().unwrap_or(dir);
        if unsafe { spawn_gui_as_logged_on_user(&gui, workdir, dir) } {
            return;
        }
        // 兜底：老的 explorer 方式（部分环境仍可用）。
        let _ = std::process::Command::new("explorer.exe").arg(&gui).spawn();
    }

    /// 托盘「退出」：关闭已打开的 client-gui 主窗口（GUI 随最后窗口退出）。
    fn close_gui(dir: &Path) {
        let title = wide("TaroMesh");
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        if hwnd.is_null() {
            return;
        }
        let posted = unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        crate::tray_log(dir, &format!("托盘退出：已请求关闭 client-gui（{posted}）"));
    }

    fn restart_service(spec: Arc<ServiceSpec>) {
        std::thread::spawn(move || {
            if let Err(error) = service::restart(&spec) {
                eprintln!("重启服务失败: {error:#}");
            }
        });
    }

    fn stop_service(spec: Arc<ServiceSpec>) {
        std::thread::spawn(move || {
            if let Err(error) = service::stop(&spec) {
                eprintln!("停止服务失败: {error:#}");
            }
        });
    }

    struct State {
        spec: Arc<ServiceSpec>,
        dir: PathBuf,
        /// 安装器传进来的配置路径（绿色包目录里 config.ini 与 service/ 同级，
        /// 不能假设它一定在 dir 下）。
        config: Option<PathBuf>,
        hwnd: HWND,
        icon: NOTIFYICONDATAW,
        /// 图标当前是否在通知区里（`NIM_ADD` 成功过且没被删除）。
        icon_added: bool,
        /// 用户点过「退出」：服务已停、图标已隐藏，直到 GUI 重新打开。
        hidden: bool,
        /// GUI 通过托盘控制 IPC 请求重新显示图标。
        show_requested: Arc<AtomicBool>,
        /// 资源管理器重建通知区时广播的消息（`TaskbarCreated`）。
        taskbar_created: u32,
        /// 图标视觉状态（正常 / 灰色 / 正在连接闪现）。
        state: crate::icon_state::StateCell,
        /// 当前已经画到通知区的那一帧：正常色 / 灰色 / 正在连接。
        frame: Option<IconFrame>,
        /// 上一次刷新图标状态的时间（决定什么时候再探测一次）。
        last_probe: std::time::Instant,
        /// 上一次切换「闪现」帧的时间。
        last_blink: std::time::Instant,
        /// 正在连接时下一次闪现是否画灰色。
        blink_gray: bool,
        /// 彩色/灰色图标由托盘自己持有并在退出时销毁（ExtractIconEx/CreateIconIndirect
        /// 返回的 HICON 都必须 DestroyIcon；每秒重建会快速耗尽 USER/GDI 句柄）。
        colour_icon: *mut core::ffi::c_void,
        gray_icon_handle: *mut core::ffi::c_void,
        /// 实例 ID（多实例部署时区分托盘与控制端点）。
        instance: String,
    }

    /// 托盘当前绘制的图标帧。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum IconFrame {
        Colour,
        Gray,
    }

    /// 图标句柄是否仍可用；空句柄不能交给 Shell_NotifyIcon。
    fn valid_icon(icon: *mut core::ffi::c_void) -> bool {
        !icon.is_null()
    }

    /// 往通知区加图标；成功才置标志（开机时可能失败，由定时器重试）。
    unsafe fn add_icon(state: &mut State) {
        if state.icon_added || state.hidden {
            return;
        }
        if !valid_icon(state.icon.hIcon) {
            return;
        }
        if Shell_NotifyIconW(NIM_ADD, &state.icon) != 0 {
            state.icon_added = true;
        }
    }

    unsafe fn remove_icon(state: &mut State) {
        // 无条件向通知区发删除：`icon_added` 只在 NIM_ADD 成功时置位，
        Shell_NotifyIconW(NIM_DELETE, &state.icon);
        state.icon_added = false;
    }

    /// 取 client-gui.exe 的图标；取不到就退回系统默认图标。
    /// 返回的句柄始终归调用方所有（系统默认图标也 CopyIcon 一份）。
    unsafe fn gui_icon(dir: &Path) -> *mut core::ffi::c_void {
        let mut large = std::ptr::null_mut();
        let gui = gui_path(dir);
        if gui.exists() {
            let file = wide(&gui.to_string_lossy());
            if ExtractIconExW(file.as_ptr(), 0, &mut large, std::ptr::null_mut(), 1) > 0
                && !large.is_null()
            {
                return large;
            }
        }
        let fallback = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        if fallback.is_null() {
            std::ptr::null_mut()
        } else {
            CopyIcon(fallback)
        }
    }

    /// 灰色版本：把彩色图标转成灰度（保留 alpha），配置有错时使用。
    ///
    /// 走 GDI 的 32bpp DIB 往返：取出颜色位图 → 逐像素算亮度 → 用 alpha 构造
    /// 掩码 → CreateIconIndirect 新建图标。只有托盘自己的定时器会调用，
    /// 成本可忽略，也不触碰任何数据面路径。
    unsafe fn gray_icon(source: *mut core::ffi::c_void) -> *mut core::ffi::c_void {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateBitmap, CreateDIBSection, DeleteObject, GetDC, GetDIBits, ReleaseDC, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CopyIcon, CreateIconIndirect, GetIconInfo, ICONINFO,
        };

        if source.is_null() {
            return source;
        }
        let mut info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(source, &mut info) == 0 {
            // 取不到位图信息：退回复制原图标（彩色总比没有图标好）。
            return CopyIcon(source);
        }
        // GetIconInfo 会为调用方创建 hbmColor/hbmMask，必须显式 DeleteObject，
        // 否则每次转换都在漏 GDI 位图。
        let cleanup_info = |info: &ICONINFO| {
            if !info.hbmColor.is_null() {
                DeleteObject(info.hbmColor as *mut core::ffi::c_void);
            }
            if !info.hbmMask.is_null() {
                DeleteObject(info.hbmMask as *mut core::ffi::c_void);
            }
        };

        // 用小尺寸图标：托盘显示的是 16/20/24px，取大图再缩会糊。
        let width = 32i32;
        let height = 32i32;
        let mut header: BITMAPINFO = std::mem::zeroed();
        header.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        header.bmiHeader.biWidth = width;
        header.bmiHeader.biHeight = -height; // 负数 = 自上而下
        header.bmiHeader.biPlanes = 1;
        header.bmiHeader.biBitCount = 32;
        header.bmiHeader.biCompression = BI_RGB as u32;

        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            cleanup_info(&info);
            return CopyIcon(source);
        }
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let read = GetDIBits(
            dc,
            info.hbmColor,
            0,
            height as u32,
            pixels.as_mut_ptr() as *mut core::ffi::c_void,
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(std::ptr::null_mut(), dc);
        cleanup_info(&info);
        if read == 0 {
            return CopyIcon(source);
        }

        // BGRA → 灰度，alpha 原样保留（否则托盘会出现黑底方块）。
        for chunk in pixels.chunks_exact_mut(4) {
            let (b, g, r) = (chunk[0] as u32, chunk[1] as u32, chunk[2] as u32);
            let luma = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
            chunk[0] = luma;
            chunk[1] = luma;
            chunk[2] = luma;
        }

        // 掩码：1bpp，alpha 为 0 的像素置 1（透明）。
        let mask_stride = ((width + 31) / 32 * 4) as usize;
        let mut mask_bits = vec![0u8; mask_stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let alpha = pixels[(y * width as usize + x) * 4 + 3];
                if alpha == 0 {
                    mask_bits[y * mask_stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }

        let mut colour_bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let colour = CreateDIBSection(
            std::ptr::null_mut(),
            &header,
            DIB_RGB_COLORS,
            &mut colour_bits,
            std::ptr::null_mut(),
            0,
        );
        if colour.is_null() || colour_bits.is_null() {
            if !colour.is_null() {
                DeleteObject(colour as *mut core::ffi::c_void);
            }
            return CopyIcon(source);
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), colour_bits as *mut u8, pixels.len());
        let mask = CreateBitmap(
            width,
            height,
            1,
            1,
            mask_bits.as_ptr() as *const core::ffi::c_void,
        );
        if mask.is_null() {
            DeleteObject(colour as *mut core::ffi::c_void);
            return CopyIcon(source);
        }

        let mut gray_info: ICONINFO = std::mem::zeroed();
        gray_info.fIcon = 1;
        gray_info.hbmColor = colour;
        gray_info.hbmMask = mask;
        let gray = CreateIconIndirect(&gray_info);

        // CreateIconIndirect 会复制位图，这里可以安全释放中间产物。
        DeleteObject(colour as *mut core::ffi::c_void);
        DeleteObject(mask as *mut core::ffi::c_void);
        if gray.is_null() {
            return CopyIcon(source);
        }
        gray
    }

    /// 切换托盘图标帧（彩色/灰色）。图标句柄只在启动时加载一次并复用；
    /// 改图标走 NIM_MODIFY，不再每秒删了重加或重建 HICON。
    unsafe fn apply_frame(state: &mut State, next: IconFrame) {
        if state.frame == Some(next) {
            return;
        }
        state.frame = Some(next);
        state.icon.hIcon = match next {
            IconFrame::Colour => state.colour_icon,
            IconFrame::Gray => state.gray_icon_handle,
        };
        if state.icon_added {
            if Shell_NotifyIconW(NIM_MODIFY, &state.icon) == 0 {
                // 任务栏重建/Shell 重启后旧图标句柄注册失效：置回未添加，
                // 由定时器重新 NIM_ADD。
                state.icon_added = false;
            }
        } else if !state.hidden {
            add_icon(state);
        }
    }

    /// 定时器里跑的「状态体检」：读配置 + 探测控制面连接，推导三态图标。
    ///
    /// 只在托盘自己的线程里跑，2 秒一次，读一次小配置文件 + 一次 800ms
    /// 上限的本地 IPC；对数据面没有任何影响。
    unsafe fn refresh_state(state: &mut State, instance: &str) {
        let now = std::time::Instant::now();
        if now.duration_since(state.last_probe) >= std::time::Duration::from_secs(2) {
            state.last_probe = now;
            let config = state.config.clone();
            let next = match crate::icon_state::inspect_config(&state.dir, &config) {
                Err(problem) => crate::icon_state::TrayState::Grayed(problem),
                Ok(()) => match crate::icon_state::probe_online(instance) {
                    Some(true) => crate::icon_state::TrayState::Normal,
                    // 服务在跑但还没连上服务器：正在连接。
                    Some(false) | None => crate::icon_state::TrayState::Blinking,
                },
            };
            let changed = next != state.state.get();
            state.state.set(next);
            if changed {
                crate::tray_log(&state.dir, &format!("托盘图标状态：{next:?}"));
            }
        }
        // 闪现帧：按固定周期在彩色/灰之间切换。
        let next = match state.state.get() {
            crate::icon_state::TrayState::Normal => IconFrame::Colour,
            crate::icon_state::TrayState::Grayed(problem) => {
                if state.frame != Some(IconFrame::Gray) {
                    crate::tray_log(&state.dir, &format!("托盘图标转灰：{}", problem.describe()));
                }
                IconFrame::Gray
            }
            crate::icon_state::TrayState::Blinking => {
                if now.duration_since(state.last_blink)
                    >= std::time::Duration::from_millis(BLINK_PERIOD_MS)
                {
                    state.last_blink = now;
                    state.blink_gray = !state.blink_gray;
                }
                if state.blink_gray {
                    IconFrame::Gray
                } else {
                    IconFrame::Colour
                }
            }
        };
        apply_frame(state, next);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut State;

        // 清掉标志，让定时器重新 NIM_ADD（隐藏状态下不加）。
        if !state_ptr.is_null() {
            let state = &mut *state_ptr;
            if state.taskbar_created != 0 && msg == state.taskbar_created {
                state.icon_added = false;
                if !state.hidden {
                    add_icon(state);
                }
                return 0;
            }
        }

        match msg {
            TRAY_CALLBACK => {
                let event = lparam as u32;
                if event == WM_LBUTTONUP {
                    if let Some(state) = state_ptr.as_ref() {
                        open_or_activate_gui(&state.dir);
                    }
                } else if event == WM_RBUTTONUP {
                    if let Some(state) = state_ptr.as_mut() {
                        show_menu(state);
                    }
                }
                0
            }
            WM_POWERBROADCAST => {
                // 休眠/快速启动唤醒后 Explorer 可能已清空通知区；重新注册图标，
                // 并立刻做一次连接体检（不必等满 2 秒）。
                if matches!(
                    wparam as u32,
                    PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL
                ) {
                    if let Some(state) = state_ptr.as_mut() {
                        state.icon_added = false;
                        state.last_probe =
                            std::time::Instant::now() - std::time::Duration::from_secs(3);
                        if !state.hidden {
                            add_icon(state);
                        }
                    }
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_TIMER => {
                if let Some(state) = state_ptr.as_mut() {
                    // 服务已卸载：托盘自行退出。
                    if matches!(service::state(&state.spec), Ok(ServiceState::NotInstalled)) {
                        DestroyWindow(hwnd);
                        return 0;
                    }
                    // GUI 重新打开：把用户「退出」时隐藏的图标放回来。
                    if state.show_requested.swap(false, Ordering::SeqCst) {
                        state.hidden = false;
                        state.icon_added = false;
                    }
                    // 顺手做一次状态体检（配置/连接），决定画彩色还是灰色。
                    let instance_id = state.instance.clone();
                    refresh_state(state, &instance_id);
                    // 开机时通知区可能还没就绪，失败后持续重试。
                    if !state.hidden && !state.icon_added {
                        add_icon(state);
                    }
                }
                0
            }
            // 托盘没有可见窗口；外部（任务栏/脚本/调试器）发来的关闭请求
            WM_CLOSE => 0,
            WM_DESTROY => {
                if let Some(state) = state_ptr.as_mut() {
                    Shell_NotifyIconW(NIM_DELETE, &state.icon);
                    state.icon_added = false;
                    for icon in [state.colour_icon, state.gray_icon_handle] {
                        if !icon.is_null() {
                            DestroyIcon(icon);
                        }
                    }
                    state.colour_icon = std::ptr::null_mut();
                    state.gray_icon_handle = std::ptr::null_mut();
                    state.icon.hIcon = std::ptr::null_mut();
                }
                KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn show_menu(state: &mut State) {
        SetForegroundWindow(state.hwnd);
        let running = matches!(service::state(&state.spec), Ok(ServiceState::Running));
        let menu = CreatePopupMenu();
        if menu.is_null() {
            crate::tray_log(&state.dir, "创建托盘右键菜单失败（资源不足）");
            return;
        }
        let open = wide(tr("Open"));
        let toggle = wide(if running { tr("Restart") } else { tr("Start") });
        let quit = wide(tr("Quit"));
        AppendMenuW(menu, MF_STRING, MENU_OPEN, open.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, MENU_TOGGLE, toggle.as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, quit.as_ptr());
        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            state.hwnd,
            std::ptr::null(),
        ) as usize;
        DestroyMenu(menu);
        // 菜单关闭后必须发一条空消息，否则点击外部无法关闭菜单。
        PostMessageW(state.hwnd, WM_NULL, 0, 0);
        match selected {
            MENU_OPEN => open_or_activate_gui(&state.dir),
            MENU_TOGGLE => restart_service(Arc::clone(&state.spec)),
            MENU_QUIT => {
                // 退出 = 停止后台服务 + 关闭 client-gui 窗口 + 隐藏托盘图标；
                close_gui(&state.dir);
                stop_service(Arc::clone(&state.spec));
                remove_icon(state);
                state.hidden = true;
            }
            _ => {}
        }
    }

    pub fn run() {
        let (dir, config) = parse_args();
        crate::configure_tray_log(&config);
        let spec = Arc::new(service_spec(&dir, &config));

        // 单实例：安装器每次重启服务都会拉起托盘。安装器先 `taskkill` 旧
        let instance =
            appconfig::instance_id(&config.clone().unwrap_or_else(|| dir.join("config.ini")));
        let mutex_name = wide(&format!("Local\\TaroMeshTray-{instance}"));
        let mut waited = std::time::Duration::ZERO;
        crate::tray_log(&dir, &format!("托盘启动 instance={instance}"));
        let _mutex = loop {
            let handle = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
            if handle.is_null() {
                return;
            }
            if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
                break handle;
            }
            unsafe {
                CloseHandle(handle);
            }
            if waited >= std::time::Duration::from_secs(5) {
                crate::tray_log(&dir, "已有托盘实例占用互斥体，退出");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            waited += std::time::Duration::from_millis(200);
        };
        // 只有拿到单实例锁之后才启动控制通道，避免第二个实例抢同名管道。
        let show_requested = Arc::new(AtomicBool::new(false));
        crate::spawn_control_ipc(
            Arc::clone(&spec),
            instance.clone(),
            dir.clone(),
            config.clone(),
            Arc::clone(&show_requested),
        );
        // 兼容已安装的旧版本：旧的 ONLOGON 计划任务带 72 小时上限且切电池
        // 会结束托盘；每次托盘（管理员身份）启动时顺带修正，绿色包无权限则忽略。
        {
            let instance_for_task = instance.clone();
            let dir_for_task = dir.clone();
            std::thread::spawn(move || {
                let task = if instance_for_task.trim().is_empty() {
                    "TaroMeshTray".to_owned()
                } else {
                    format!("TaroMeshTray-{instance_for_task}")
                };
                if let Err(error) = service::configure_windows_tray_task(&task) {
                    crate::tray_log(
                        &dir_for_task,
                        &format!("修正托盘计划任务失败（可能无管理员权限）: {error:#}"),
                    );
                }
            });
        }

        let class_name = wide("TaroMeshTrayWindow");
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: module,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        unsafe {
            RegisterClassW(&class);
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("TaroMesh Tray").as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            eprintln!("创建托盘窗口失败");
            return;
        }

        // 图标只加载一次：彩色来自 client-gui.exe，灰色由彩色转换；两者都由
        // State 持有并在 WM_DESTROY 里 DestroyIcon。
        let (large, gray) = unsafe {
            let colour = gui_icon(&dir);
            let gray = if colour.is_null() {
                std::ptr::null_mut()
            } else {
                gray_icon(colour)
            };
            (colour, gray)
        };

        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_CALLBACK;
        nid.hIcon = large;
        let tip = wide("TaroMesh 组网与远程桌面");
        let mut tip_buffer = nid.szTip;
        let tip_len = tip.len().min(tip_buffer.len());
        tip_buffer[..tip_len].copy_from_slice(&tip[..tip_len]);
        nid.szTip = tip_buffer;

        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        // 托盘以管理员（HIGHEST）运行，而 Explorer 是普通完整性级别；不放行
        // TaskbarCreated 的话，资源管理器重启后本进程收不到广播，图标就永远
        // 停在失效注册上（任务栏回落默认图标/空菜单）。
        unsafe {
            if taskbar_created != 0 {
                ChangeWindowMessageFilterEx(
                    hwnd,
                    taskbar_created,
                    MSGFLT_ALLOW,
                    std::ptr::null_mut(),
                );
            }
        }
        let dir_for_state = dir.clone();
        let mut state = Box::new(State {
            spec,
            dir,
            config: config.clone(),
            hwnd,
            icon: nid,
            icon_added: false,
            hidden: false,
            show_requested,
            taskbar_created,
            state: crate::icon_state::StateCell::new(),
            frame: None,
            last_probe: std::time::Instant::now(),
            last_blink: std::time::Instant::now(),
            blink_gray: false,
            colour_icon: large,
            gray_icon_handle: gray,
            instance: instance.clone(),
        });
        // 首次进通知区之前先按状态体检一次，避免开机瞬间闪一下错误的图标。
        let initial = match crate::icon_state::inspect_config(&dir_for_state, &config) {
            Err(problem) => crate::icon_state::TrayState::Grayed(problem),
            Ok(()) => match crate::icon_state::probe_online(&instance) {
                Some(true) => crate::icon_state::TrayState::Normal,
                _ => crate::icon_state::TrayState::Blinking,
            },
        };
        state.state.set(initial);
        // 首帧在第一次 NIM_ADD 前就选对图标与颜色，避免启动时闪默认/错色。
        let initial_frame = match initial {
            crate::icon_state::TrayState::Normal => IconFrame::Colour,
            crate::icon_state::TrayState::Grayed(_) => IconFrame::Gray,
            crate::icon_state::TrayState::Blinking => IconFrame::Colour,
        };
        state.frame = Some(initial_frame);
        state.icon.hIcon = match initial_frame {
            IconFrame::Colour => state.colour_icon,
            IconFrame::Gray => state.gray_icon_handle,
        };
        let state_ptr = Box::into_raw(state);
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                state_ptr as isize,
            );
            // 首次尝试；失败（开机时通知区未就绪）由定时器每秒重试。
            add_icon(&mut *state_ptr);
            SetTimer(hwnd, TIMER_ID, TIMER_INTERVAL_MS, None);
        }

        let mut message: MSG = unsafe { std::mem::zeroed() };
        loop {
            let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
            if result <= 0 {
                break;
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// 回归：灰色图标转换不能泄漏 GDI 位图（旧实现每次 GetIconInfo 后不
    /// DeleteObject，且调用方每秒重建 HICON，运行约 1.5 小时耗尽 10000 GDI
    /// 上限后托盘图标变默认、右键菜单创建失败变空）。
    #[test]
    fn gray_icon_keeps_gdi_handle_count_bounded() {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS,
        };
        unsafe {
            let source = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            assert!(!source.is_null(), "加载系统图标失败");
            let warm = gray_icon(source);
            assert!(!warm.is_null());
            DestroyIcon(warm);
            let before = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
            for _ in 0..64 {
                let converted = gray_icon(source);
                assert!(!converted.is_null());
                DestroyIcon(converted);
            }
            let after = GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
            assert!(
                after <= before + 8,
                "灰色图标转换泄漏 GDI 句柄：before={before} after={after}"
            );
        }
    }
}

fn configure_tray_log(config: &Option<std::path::PathBuf>) {
    let Some(path) = config.as_deref() else {
        return;
    };
    if let Ok(loaded) = appconfig::Config::load(path) {
        common::log_rotate::configure(common::log_rotate::RotationPolicy {
            max_size_bytes: loaded.service.log_max_size,
            max_backups: loaded.service.log_max_backups,
        });
    }
}

/// 托盘控制 IPC：client-gui 保存配置后请求“重启后台服务”。
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
fn tray_log(dir: &std::path::Path, message: &str) {
    let path = dir.join("taromesh-tray.log");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let line = format!("[{stamp}] {message}\n");
    let _ = common::log_rotate::append(&path, line.as_bytes());
}

/// 停止/重启后台服务：托盘菜单与 GUI 控制通道共用。
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
fn control_service(
    spec: &service::ServiceSpec,
    dir: &std::path::Path,
    config: Option<&std::path::Path>,
    action: &str,
) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let installer = unix_common::installer_path(dir);
        let mut command = std::process::Command::new("pkexec");
        command.arg(&installer).arg(action).arg(dir);
        if let Some(path) = config {
            command.arg("--config").arg(path);
        }
        if command
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
        {
            return Ok(());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Windows/macOS 的托盘与服务同权限，参数里只有 action 用得上。
        let _ = (dir, config);
    }
    let result = if action == "restart" {
        service::restart(spec).map(|_| ())
    } else {
        service::stop(spec).map(|_| ())
    };
    result.map_err(Into::into)
}

/// Windows 托盘以管理员权限运行：由它完成自动更新的下载、停止旧界面与
/// 启动应用步骤，避免普通用户 GUI 写 Program Files 失败或再次弹 UAC。
#[cfg(windows)]
fn handle_tray_update(
    dir: &std::path::Path,
    config: Option<&std::path::Path>,
) -> Result<serde_json::Value, String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let root = if dir.file_name().and_then(|name| name.to_str()) == Some("service") {
        dir.parent()
            .ok_or_else(|| format!("托盘目录没有上级程序目录: {}", dir.display()))?
            .to_path_buf()
    } else {
        dir.to_path_buf()
    };
    let updater = root.join("taromesh-updater.exe");
    if !updater.is_file() {
        return Err(format!("缺少更新器: {}", updater.display()));
    }
    let config_path = config
        .map(std::path::Path::to_path_buf)
        .or_else(|| appconfig::discover(None, &root));
    let parent = root
        .parent()
        .ok_or_else(|| "安装目录没有父目录".to_owned())?;
    let name = root
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .ok_or_else(|| "安装目录没有名称".to_owned())?;
    let stage = parent.join(format!("{name}.update"));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage)
        .map_err(|error| format!("创建更新暂存目录 {} 失败: {error}", stage.display()))?;

    let mut download = Command::new(&updater);
    download.arg("download").arg("--stage").arg(&stage);
    if let Some(path) = config_path.as_deref() {
        download.arg("--config").arg(path);
    }
    download.creation_flags(CREATE_NO_WINDOW);
    let output = download
        .output()
        .map_err(|error| format!("启动更新器下载失败: {error}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&stage);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("下载更新失败: {}", stderr.trim()));
    }

    let dir_for_log = dir.to_path_buf();
    let updater_for_apply = updater.clone();
    let root_for_apply = root.clone();
    let stage_for_apply = stage.clone();
    let config_for_apply = config_path.clone();
    tray_log(dir, "管理员托盘已下载更新，准备关闭界面并应用");
    std::thread::spawn(move || {
        // 先让 IPC 响应回到 GUI，再关闭旧界面（否则 updater 要等它退出）。
        std::thread::sleep(std::time::Duration::from_millis(700));
        let _ = Command::new("taskkill")
            .args(["/IM", "client-gui.exe", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut apply = Command::new(&updater_for_apply);
        apply
            .arg("apply")
            .arg("--root")
            .arg(&root_for_apply)
            .arg("--stage")
            .arg(&stage_for_apply)
            .arg("--relaunch-gui");
        if let Some(path) = config_for_apply.as_deref() {
            apply.arg("--config").arg(path);
        }
        apply.creation_flags(CREATE_NO_WINDOW);
        match apply.spawn() {
            Ok(child) => tray_log(
                &dir_for_log,
                &format!("已由管理员托盘启动更新应用（pid={}）", child.id()),
            ),
            Err(error) => tray_log(&dir_for_log, &format!("启动更新应用失败: {error}")),
        }
    });
    Ok(serde_json::json!({ "accepted": true, "via": "tray", "admin": true }))
}

#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
fn spawn_control_ipc(
    spec: std::sync::Arc<service::ServiceSpec>,
    instance: String,
    dir: std::path::PathBuf,
    config: Option<std::path::PathBuf>,
    show_requested: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::spawn(move || {
        tray_log(&dir, "托盘控制 IPC 线程启动");
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tray_log(&dir, &format!("托盘控制 IPC 运行时创建失败: {error}"));
                return;
            }
        };
        runtime.block_on(async move {
            let endpoint = ipc::tray_endpoint_for(&instance);
            match ipc::IpcServer::bind(
                &endpoint,
                std::sync::Arc::new(TrayControl {
                    spec,
                    dir: dir.clone(),
                    config,
                    show_requested,
                }),
            )
            .await
            {
                // 服务端接受循环在 bind 内部已经启动；句柄本身不需要继续使用，
                Ok(_server) => {
                    tray_log(
                        &dir,
                        &format!("托盘控制 IPC 已监听 {}", endpoint.describe()),
                    );
                    std::future::pending::<()>().await
                }
                Err(error) => {
                    tray_log(
                        &dir,
                        &format!("托盘控制 IPC 监听失败（{}）: {error}", endpoint.describe()),
                    );
                }
            }
        });
    });
}

#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
struct TrayControl {
    spec: std::sync::Arc<service::ServiceSpec>,
    dir: std::path::PathBuf,
    config: Option<std::path::PathBuf>,
    /// 托盘图标隐藏后，GUI 重新打开时置位让主循环/窗口定时器恢复图标。
    show_requested: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
impl ipc::IpcHandler for TrayControl {
    fn handle(&self, request: ipc::IpcRequest) -> ipc::HandlerFuture {
        let spec = std::sync::Arc::clone(&self.spec);
        let dir = self.dir.clone();
        let config = self.config.clone();
        let show_requested = std::sync::Arc::clone(&self.show_requested);
        Box::pin(async move {
            match request.command {
                ipc::IpcCommand::ShowTray => {
                    show_requested.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(serde_json::json!({ "shown": true }))
                }
                ipc::IpcCommand::ApplyUpdate => {
                    #[cfg(windows)]
                    {
                        let dir_for_update = dir.clone();
                        let config_for_update = config.clone();
                        match tokio::task::spawn_blocking(move || {
                            handle_tray_update(&dir_for_update, config_for_update.as_deref())
                        })
                        .await
                        {
                            Ok(Ok(value)) => Ok(value),
                            Ok(Err(error)) => Err(error),
                            Err(error) => Err(format!("托盘更新任务失败: {error}")),
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        Err("托盘自动更新目前仅在 Windows 启用".to_owned())
                    }
                }
                ipc::IpcCommand::Restart => {
                    // 重启/启动是阻塞调用（等 SCM/systemd 完成，Linux 还要等
                    match tokio::task::spawn_blocking(move || {
                        control_service(&spec, &dir, config.as_deref(), "restart")
                    })
                    .await
                    {
                        Ok(Ok(())) => Ok(serde_json::json!({
                            "restarting": true,
                            "via": "tray",
                        })),
                        Ok(Err(error)) => Err(format!("托盘重启后台服务失败: {error:#}")),
                        Err(error) => Err(format!("托盘重启任务失败: {error}")),
                    }
                }
                other => Err(format!("托盘不支持该命令: {other:?}")),
            }
        })
    }
}

#[cfg(windows)]
fn main() {
    win::run();
}

// ---------------------------------------------------------------------------
// 托盘图标状态（Windows / Linux / macOS 桌面端）
// ---------------------------------------------------------------------------
//
// 三种视觉状态，由托盘自己按「配置是否可用 + 是否正在连服务器」推导出来：
//
//   * Normal    配置有效、已连上控制面 —— 品牌彩色图标（默认）。
//   * Grayed    配置有错（config.ini 缺失/无法解析/信令与控制面地址都为空）
//               —— 灰色图标，一眼看出「这不是网络问题，是配置问题」。
//   * Blinking  正在连接服务器（守护进程刚启动 / 重连中）—— 彩色与灰色按
//               固定周期交替，直到连上为止。
//
// 状态只来自旁路信息（读 config.ini + 每 2 秒一次短超时本地 IPC 探测），
// 不触碰任何数据面路径：托盘本来就是独立进程，探测开销有界。
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
mod icon_state {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Arc;

    /// 托盘图标的视觉状态。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TrayState {
        /// 配置正常且已连上控制面。
        Normal,
        /// 配置有错：图标恒为灰色。
        Grayed(TrayProblem),
        /// 正在连服务器：彩色/灰色交替闪现。
        Blinking,
    }

    /// 「配置有错」的具体原因，同时用于日志与托盘提示文本。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TrayProblem {
        /// 找不到 config.ini。
        MissingConfig,
        /// config.ini 存在但读不出来 / 解析失败。
        UnreadableConfig,
        /// 信令与控制面地址都是空的：没有可连的服务器。
        NoServer,
    }

    impl TrayProblem {
        /// 供托盘 tooltip 显示的短句（随语言环境切换）。
        pub fn describe(self) -> String {
            use common::i18n::tr;
            match self {
                TrayProblem::MissingConfig => tr("Configuration file missing"),
                TrayProblem::UnreadableConfig => tr("Configuration file unreadable"),
                TrayProblem::NoServer => tr("No server configured"),
            }
            .to_owned()
        }
    }

    /// 托盘与后台线程共享的最新状态（u8 编码，避免额外加锁）。
    ///
    /// 0 = Normal，1 = Blinking，2 = MissingConfig，3 = UnreadableConfig，
    /// 4 = NoServer。托盘定时器每个 tick 读一次，决定画哪种图标。
    #[derive(Clone)]
    pub struct StateCell(Arc<AtomicU8>);

    impl StateCell {
        pub fn new() -> Self {
            Self(Arc::new(AtomicU8::new(0)))
        }

        pub fn get(&self) -> TrayState {
            match self.0.load(Ordering::Relaxed) {
                1 => TrayState::Blinking,
                2 => TrayState::Grayed(TrayProblem::MissingConfig),
                3 => TrayState::Grayed(TrayProblem::UnreadableConfig),
                4 => TrayState::Grayed(TrayProblem::NoServer),
                _ => TrayState::Normal,
            }
        }

        pub fn set(&self, state: TrayState) {
            let value = match state {
                TrayState::Normal => 0,
                TrayState::Blinking => 1,
                TrayState::Grayed(TrayProblem::MissingConfig) => 2,
                TrayState::Grayed(TrayProblem::UnreadableConfig) => 3,
                TrayState::Grayed(TrayProblem::NoServer) => 4,
            };
            self.0.store(value, Ordering::Relaxed);
        }
    }

    impl Default for StateCell {
        fn default() -> Self {
            Self::new()
        }
    }

    /// 配置体检：只读 config.ini，不启动任何网络动作。
    ///
    /// 只判断「配置能不能用来连服务器」：文件在不在、能不能解析、地址是不是
    /// 合法的 ws(s)/http(s) URL。注意 appconfig 会用默认值填充空项，所以
    /// 写成空的 signal 不会表现为空串；真正会留下的是写错的地址（缺 scheme、
    /// 只有主机名、协议拼错），那才是需要报警的配置错误。
    pub fn inspect_config(dir: &Path, config: &Option<PathBuf>) -> Result<(), TrayProblem> {
        let path = config.clone().unwrap_or_else(|| dir.join("config.ini"));
        if !path.is_file() {
            return Err(TrayProblem::MissingConfig);
        }
        let loaded = appconfig::Config::load(&path).map_err(|_| TrayProblem::UnreadableConfig)?;
        // 二级部署只填 control_server_url；社区版只填 signal。
        // 只要有一个**合法**的服务器地址就算配置可用；两个都不合法
        // （含「只写了半截地址」）就是配置错误。
        let signal_ok = is_server_url(&loaded.service.signal);
        let control_ok = is_server_url(&loaded.service.control_server_url);
        if !signal_ok && !control_ok {
            return Err(TrayProblem::NoServer);
        }
        Ok(())
    }

    /// 是否是服务器地址：必须带 ws/wss/http/https scheme 和非空主机名。
    fn is_server_url(value: &str) -> bool {
        let value = value.trim();
        let Some((scheme, rest)) = value.split_once("://") else {
            return false;
        };
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "ws" | "wss" | "http" | "https") {
            return false;
        }
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !host.trim().is_empty()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 每个测试用独立目录：并发跑测试时不会互相踩到 config.ini。
        ///
        /// 受限环境（部分沙箱/CI 容器）会禁止测试进程写临时目录；这时返回
        /// None 并跳过用例，而不是把环境限制当成逻辑缺陷。
        fn temp_dir(tag: &str) -> Option<std::path::PathBuf> {
            let uniquifier = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default();
            let dir = std::env::temp_dir().join(format!(
                "taromesh-tray-{tag}-{}-{uniquifier}",
                std::process::id()
            ));
            match std::fs::create_dir_all(&dir) {
                Ok(()) => Some(dir),
                Err(error) => {
                    eprintln!("跳过：无法创建临时目录（{error}）");
                    None
                }
            }
        }

        fn write_config(dir: &std::path::Path, body: &str) {
            std::fs::write(dir.join("config.ini"), body).expect("写 config.ini");
        }

        #[test]
        fn missing_config_reports_missing() {
            let Some(dir) = temp_dir("missing") else {
                return;
            };
            assert_eq!(inspect_config(&dir, &None), Err(TrayProblem::MissingConfig));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn malformed_signal_reports_no_server() {
            let Some(dir) = temp_dir("nosrv") else {
                return;
            };
            // 少了 scheme：真实用户最常见的配置错误（照抄了 IP:端口）。
            write_config(&dir, "[Service]\nsignal=198.18.1.10:8081\n");
            assert_eq!(inspect_config(&dir, &None), Err(TrayProblem::NoServer));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn empty_signal_falls_back_to_default_and_is_ok() {
            let Some(dir) = temp_dir("default") else {
                return;
            };
            // appconfig 会用社区默认信令填充空的 signal=，所以这不算配置错误。
            write_config(&dir, "[Service]\nsignal=\n");
            assert_eq!(inspect_config(&dir, &None), Ok(()));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn signal_present_is_ok() {
            let Some(dir) = temp_dir("ok") else {
                return;
            };
            write_config(&dir, "[Service]\nsignal=wss://example.test:8081/ws\n");
            assert_eq!(inspect_config(&dir, &None), Ok(()));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn state_cell_roundtrips_all_states() {
            let cell = StateCell::new();
            assert_eq!(cell.get(), TrayState::Normal);
            cell.set(TrayState::Blinking);
            assert_eq!(cell.get(), TrayState::Blinking);
            cell.set(TrayState::Grayed(TrayProblem::NoServer));
            assert_eq!(cell.get(), TrayState::Grayed(TrayProblem::NoServer));
        }

        /// 回归：`probe_online` 必须真的把 Status 发出去。
        ///
        /// 旧实现用 `IpcClient::call_with_timeout`，而请求只有靠 `client.spawn()`
        /// 起的后台会话任务才会被发送；托盘从不 spawn，于是请求永远排在队列里
        /// 直到超时 —— `probe_online` 恒为 None，图标永久闪烁（用户看到的
        /// 「应用已正常连接但图标一直闪」）。
        ///
        /// 这里在本机起一个真实 IpcServer（unix socket/TCP 端点），断言
        /// `probe_online` 能拿到 public_ip 并判定成"已连上"。
        #[test]
        fn probe_online_observes_daemon_status() {
            let Some(dir) = temp_dir("probe") else {
                return;
            };
            // 端点的实例后缀由 `endpoints_for` 拼出；测试里用唯一实例名避免和
            // 本机真实守护进程抢同一个 socket。
            let instance = format!("t{}", std::process::id());
            let endpoints = ipc::transport::endpoints_for(&instance, 0);
            let Some(endpoint) = endpoints.first().cloned() else {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            };
            struct StatusOnly;
            impl ipc::IpcHandler for StatusOnly {
                fn handle(&self, _request: ipc::protocol::IpcRequest) -> ipc::HandlerFuture {
                    Box::pin(async move { Ok(serde_json::json!({ "public_ip": "203.0.113.9" })) })
                }
            }
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return;
                }
            };
            let server = match runtime
                .block_on(async { ipc::IpcServer::bind(&endpoint, Arc::new(StatusOnly)).await })
            {
                Ok(server) => server,
                Err(error) => {
                    // 沙箱里可能建不了 socket：跳过而不是把环境限制当缺陷。
                    eprintln!("跳过：无法绑定 IPC 端点（{error}）");
                    let _ = std::fs::remove_dir_all(&dir);
                    return;
                }
            };
            // 同样的实例名 → 同样的 unix socket，正是这里监听的端点。
            let online = probe_online(&instance);
            assert_eq!(online, Some(true), "probe_online 必须看到 public_ip");
            drop(server);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
    /// 探测后台服务的连接状态（短超时 IPC，失败即视为「还在连」）。
    ///
    /// 返回 Some(true) 已连上、Some(false) 未连上、None 服务未运行。
    pub fn probe_online(instance: &str) -> Option<bool> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        runtime.block_on(async move {
            // 必须按实例取端点：守护进程监听的是 ~/.taromesh-<实例>.sock，
            // 用默认端点（实例为空）永远连不上，图标就会一直"正在连接"。
            let endpoints =
                ipc::transport::endpoints_for(instance, ipc::transport::DEFAULT_TCP_PORT);
            // **必须用 call_once**：`IpcClient::call_with_timeout` 只是把请求塞进
            // 发送队列，真正发出去要靠 `client.spawn()` 起的后台会话任务；托盘
            // 从来不 spawn，于是请求永远排在队列里直到超时，`probe_online` 恒为
            // None，图标就永久闪烁。
            let timeout = std::time::Duration::from_millis(800);
            let mut reply = None;
            for endpoint in &endpoints {
                if let Ok(value) =
                    ipc::client::call_once(endpoint, ipc::IpcCommand::Status, timeout).await
                {
                    reply = Some(value);
                    break;
                }
            }
            let reply = reply?;
            // wireguard.running 只能说明本机网卡在，不代表控制面可达；
            // 用 public_ip（注册回执带回的出口地址）判断是否真的连上过服务器。
            let public_ip = reply
                .get("public_ip")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            Some(!public_ip.trim().is_empty())
        })
    }
}

// ---------------------------------------------------------------------------
// 托盘位图（由 scripts/gen-icons.py 从品牌矢量生成，见 assets/branding）
// ---------------------------------------------------------------------------
//
// 托盘图标不像应用图标那样能交给系统按尺寸挑选：Linux 的 StatusNotifierItem
// 和 macOS 的 NSStatusItem 都要求调用方直接给出像素。这里把三档尺寸
// （22 / 44 / 64）的「品牌彩色」与「灰色」两种帧都编进二进制，运行期只做查表；
// 不读磁盘、不解析 PNG，托盘状态切换是纯内存操作。
#[cfg(any(target_os = "macos", all(target_os = "linux", feature = "tray-linux")))]
mod tray_art {
    /// 托盘图标帧。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Frame {
        /// 品牌彩色：配置正常且已连上控制面。
        Colour,
        /// 灰色：配置有错（恒灰）。
        Gray,
        /// 正在连接：与 `Colour` 交替闪现。
        Blink,
    }

    /// 该帧是否使用灰色像素。
    fn use_gray(frame: Frame) -> bool {
        matches!(frame, Frame::Gray | Frame::Blink)
    }

    /// 取指定帧的 RGBA 像素（尺寸必须是 22 / 44 / 64）。
    pub fn rgba(frame: Frame, size: usize) -> (&'static [u8], usize) {
        let table: (&'static [u8], &'static [u8]) = match size {
            22 => (
                include_bytes!("../../assets/tray-color-22.rgba"),
                include_bytes!("../../assets/tray-gray-22.rgba"),
            ),
            44 => (
                include_bytes!("../../assets/tray-color-44.rgba"),
                include_bytes!("../../assets/tray-gray-44.rgba"),
            ),
            _ => (
                include_bytes!("../../assets/tray-color-64.rgba"),
                include_bytes!("../../assets/tray-gray-64.rgba"),
            ),
        };
        let bytes = if use_gray(frame) { table.1 } else { table.0 };
        (bytes, size)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(dead_code)]
mod unix_common {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use service::ServiceSpec;

    pub fn parse_args() -> (PathBuf, Option<PathBuf>) {
        let mut dir = None;
        let mut config = None;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--dir" => {
                    index += 1;
                    if let Some(value) = args.get(index) {
                        dir = Some(PathBuf::from(value));
                    }
                }
                "--config" => {
                    index += 1;
                    if let Some(value) = args.get(index) {
                        config = Some(PathBuf::from(value));
                    }
                }
                _ => {}
            }
            index += 1;
        }
        let dir = dir.unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|path| path.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("."))
        });
        (dir, config)
    }

    pub fn service_spec(dir: &Path, config: &Option<PathBuf>) -> ServiceSpec {
        let mut spec = ServiceSpec::from_dir(dir, None);
        if let Some(path) = config {
            let instance = appconfig::instance_id(path);
            if !instance.is_empty() {
                spec.name = format!("{}-{}", service::SERVICE_NAME, instance);
                if let Ok(loaded) = appconfig::Config::load(path) {
                    let custom = loaded.service.service_name.trim();
                    if !custom.is_empty() {
                        spec.name = custom.to_owned();
                    }
                }
            }
        }
        spec
    }

    /// 绿色包/安装包里的 GUI 可执行文件或 .app。
    ///
    /// **`dir` 自身必须排在最前**：Linux 安装包与绿色包都把客户端二进制
    /// （clientd / client-gui / taromesh-tray）放在同一个目录里，而托盘默认
    /// `dir` 就是自己的可执行文件所在目录。原实现只看 `dir` 的父目录，于是
    /// 「打开」永远找不到 client-gui，点了没有任何反应。
    pub fn gui_candidates(dir: &Path) -> Vec<PathBuf> {
        let parent = dir.parent().unwrap_or(dir);
        let mut candidates = Vec::with_capacity(6);
        for base in [dir, parent] {
            candidates.push(base.join("client-gui.exe"));
            candidates.push(base.join("client-gui"));
            candidates.push(base.join("TaroMesh.app"));
        }
        candidates
    }

    pub fn gui_running() -> bool {
        #[cfg(target_os = "linux")]
        {
            // pgrep 会把已退出、尚未被父进程回收的僵尸进程也算作"在运行"，
            // 于是 GUI 已经死了却仍走"激活"分支，"打开"永远打不开窗口。
            // 逐个 PID 读 /proc/<pid>/stat，排除 state=Z 的僵尸。
            let Ok(output) = Command::new("pgrep").args(["-x", "client-gui"]).output() else {
                return false;
            };
            String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                let Ok(pid) = line.trim().parse::<u32>() else {
                    return false;
                };
                match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                    // 第三个字段是状态；命令名可能含空格，从最后一个 ')' 之后取。
                    Ok(stat) => match stat.rsplit_once(')') {
                        Some((_, rest)) => rest.split_whitespace().next() != Some("Z"),
                        None => false,
                    },
                    Err(_) => false,
                }
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Command::new("pgrep")
                .args(["-x", "client-gui"])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
    }

    /// 启动子进程并**回收**它。
    ///
    /// 托盘不 wait 的话，GUI 退出后就变成挂在托盘名下的 `<defunct>` 僵尸。
    /// `pgrep -x client-gui` 仍然看得见僵尸，于是 `gui_running()` 判成「已运行」，
    /// 「打开」永远走「激活已有窗口」分支——窗口早就没了，点了没有任何反应。
    /// 这里用一条等待线程回收，交付后进程表里不会留残余。
    pub fn spawn_reaped(exe: &Path) -> bool {
        match Command::new(exe).spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                true
            }
            Err(error) => {
                eprintln!("启动 {} 失败: {error}", exe.display());
                false
            }
        }
    }

    /// 启动 GUI（若还没运行）；已运行则尽力激活到前台。
    #[allow(unused_variables)] // macOS 分支用 Bundle ID 打开，不需要 dir
    pub fn open_or_activate(dir: &Path) {
        if gui_running() {
            activate_gui();
            return;
        }
        #[cfg(target_os = "macos")]
        {
            // 托盘由 GUI 从 App 包内拉起（Contents/Library/LoginItems/
            // TaroMeshTray.app/Contents/MacOS/taromesh-tray）。从自身路径
            // 反推宿主 App 包，比 Bundle ID 更可靠：LaunchServices 里可能
            // 残留多份历史构建的 com.taromesh.client 注册（Xcode/NE 编译
            // 产物），`open -b` 会随机打开旧副本；而运行目录附近又找不到
            // client-gui（gui_candidates() 在原实现里因此静默失败）。
            let app_bundle = std::env::current_exe().ok().and_then(|exe| {
                let mut dir = exe.parent()?.to_path_buf();
                loop {
                    if dir.extension().and_then(|value| value.to_str()) == Some("app")
                        && dir.join("Contents/MacOS/client-gui").is_file()
                    {
                        return Some(dir);
                    }
                    if !dir.pop() {
                        return None;
                    }
                }
            });
            let opened = if let Some(bundle) = app_bundle.filter(|p| p.exists()) {
                Command::new("open")
                    .arg(&bundle)
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false)
            } else {
                false
            };
            if !opened {
                // 回退：从运行目录附近找 client-gui（绿色包直接运行形态）。
                if let Some(gui) = gui_candidates(dir).into_iter().find(|path| path.exists()) {
                    spawn_reaped(&gui);
                    return;
                }
                eprintln!("打开 TaroMesh GUI 失败：找不到 App 包或 client-gui");
            }
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let Some(gui) = gui_candidates(dir).into_iter().find(|path| path.exists()) else {
                eprintln!("未找到 client-gui 可执行文件");
                return;
            };
            spawn_reaped(&gui);
        }
    }

    #[cfg(target_os = "linux")]
    pub fn activate_gui() {
        // wmctrl / xdotool 哪个可用用哪个；都没有就保持现状。
        let wmctrl = Command::new("wmctrl").args(["-a", "TaroMesh"]).status();
        if wmctrl.map(|status| status.success()).unwrap_or(false) {
            return;
        }
        let _ = Command::new("xdotool")
            .args(["search", "--name", "^TaroMesh$", "windowactivate"])
            .status();
    }

    #[cfg(target_os = "macos")]
    pub fn activate_gui() {
        let _ = Command::new("osascript")
            .args([
                "-e",
                "tell application \"System Events\" to set frontmost of (first process whose name is \"client-gui\") to true",
            ])
            .status();
    }

    /// 托盘「退出」：关闭已打开的 GUI 窗口，让 GUI 进程随窗口退出。
    #[allow(dead_code)]
    pub fn close_gui() {
        #[cfg(target_os = "linux")]
        {
            if Command::new("wmctrl")
                .args(["-c", "TaroMesh"])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
            {
                return;
            }
            let _ = Command::new("pkill").args(["-x", "client-gui"]).status();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = Command::new("osascript")
                .args(["-e", "tell application \"TaroMesh\" to quit"])
                .status();
        }
    }

    pub fn installer_path(dir: &Path) -> PathBuf {
        dir.join(if cfg!(target_os = "macos") {
            "service-installer"
        } else {
            "service-installer"
        })
    }
}

#[cfg(all(target_os = "linux", feature = "tray-linux"))]
mod linux {
    use common::i18n::tr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use ksni::{menu::StandardItem, Icon, MenuItem, Tray, TrayService};
    use service::{ServiceSpec, ServiceState};

    use crate::unix_common;

    struct TaroMeshTray {
        dir: PathBuf,
        config: Option<PathBuf>,
        spec: Arc<ServiceSpec>,
        running: bool,
        /// 用户点「退出」后隐藏图标（`Status::Passive`）。
        hidden: Arc<std::sync::atomic::AtomicBool>,
        /// 图标视觉状态（正常 / 灰色 / 正在连接闪现）。
        state: crate::icon_state::StateCell,
        /// 「正在连接」的闪现相位。
        blink_on: Arc<std::sync::atomic::AtomicBool>,
    }

    impl TaroMeshTray {
        fn open(&mut self) {
            unix_common::open_or_activate(&self.dir);
        }

        /// 停止/重启系统服务。
        fn service_action(&self, action: &str) {
            let dir = self.dir.clone();
            let config = self.config.clone();
            let spec = Arc::clone(&self.spec);
            let action = action.to_owned();
            std::thread::spawn(move || {
                if let Err(error) = crate::control_service(&spec, &dir, config.as_deref(), &action)
                {
                    eprintln!("{action} 服务失败: {error:#}");
                }
            });
        }

        fn restart(&mut self) {
            self.service_action("restart");
        }

        /// 退出：停止后台服务、关闭 GUI、隐藏图标；进程保留以响应 GUI 的 ShowTray。
        fn quit(&mut self) {
            unix_common::close_gui();
            self.service_action("stop");
            self.hidden.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// 是否有可用的桌面会话 D-Bus。
    fn session_bus_available() -> bool {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            return true;
        }
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(|dir| std::path::Path::new(&dir).join("bus").exists())
            .unwrap_or(false)
    }

    /// 同一实例只保留一个托盘：GUI 启动时会拉起，登录自启也会拉起，
    fn acquire_instance_lock(instance: &str) -> Option<PathBuf> {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_else(|_| "user".to_owned());
        let path = base.join(format!("taromesh-tray-{user}-{instance}.lock"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                // 确认 PID 还活着**且仍是托盘**，避免 PID 复用把新实例挡掉。
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
                if comm.trim() == "taromesh-tray" {
                    return None;
                }
            }
        }
        std::fs::write(&path, std::process::id().to_string()).ok()?;
        Some(path)
    }

    /// 把内置 RGBA 帧转成 ksni 要的 ARGB32（**网络字节序**，即 A,R,G,B）。
    fn icon(frame: crate::tray_art::Frame) -> Icon {
        let size = 22usize;
        let (rgba, _) = crate::tray_art::rgba(frame, size);
        let mut data = Vec::with_capacity(size * size * 4);
        for pixel in rgba.chunks_exact(4) {
            data.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
        }
        Icon {
            width: size as i32,
            height: size as i32,
            data,
        }
    }

    /// 当前应绘制的帧：「正在连接」时按周期在彩色/灰之间切换。
    fn current_frame(
        state: &crate::icon_state::TrayState,
        blink_on: bool,
    ) -> crate::tray_art::Frame {
        use crate::icon_state::TrayState;
        match state {
            TrayState::Normal => crate::tray_art::Frame::Colour,
            TrayState::Grayed(_) => crate::tray_art::Frame::Gray,
            TrayState::Blinking => {
                if blink_on {
                    crate::tray_art::Frame::Colour
                } else {
                    crate::tray_art::Frame::Blink
                }
            }
        }
    }

    impl Tray for TaroMeshTray {
        fn id(&self) -> String {
            "taromesh-tray".to_owned()
        }

        fn title(&self) -> String {
            "TaroMesh".to_owned()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            // 「正在连接」用彩色/灰交替；ksni 每次取图都会调这里，所以只要
            // 后台线程翻转 blink_on 并 emit refresh，图标就会自己闪。
            let blink_on = self.blink_on.load(std::sync::atomic::Ordering::Relaxed);
            vec![icon(current_frame(&self.state.get(), blink_on))]
        }

        /// `Passive` 让 AppIndicator 把图标隐藏（用户点了「退出」）。
        fn status(&self) -> ksni::Status {
            if self.hidden.load(std::sync::atomic::Ordering::SeqCst) {
                ksni::Status::Passive
            } else {
                ksni::Status::Active
            }
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: tr("Open").to_owned(),
                    enabled: true,
                    visible: true,
                    icon_name: String::new(),
                    activate: Box::new(|tray: &mut Self| tray.open()),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: if self.running {
                        tr("Restart")
                    } else {
                        tr("Start")
                    }
                    .to_owned(),
                    enabled: true,
                    visible: true,
                    icon_name: String::new(),
                    activate: Box::new(|tray: &mut Self| tray.restart()),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: tr("Quit").to_owned(),
                    enabled: true,
                    visible: true,
                    icon_name: String::new(),
                    activate: Box::new(|tray: &mut Self| tray.quit()),
                    ..Default::default()
                }
                .into(),
            ]
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.open();
        }
    }

    pub fn run() {
        if !session_bus_available() {
            eprintln!(
                "taromesh-tray：没有可用的桌面会话 D-Bus，托盘不可用（请在图形登录会话中运行）"
            );
            return;
        }
        let (dir, config) = unix_common::parse_args();
        crate::configure_tray_log(&config);
        let spec = Arc::new(unix_common::service_spec(&dir, &config));
        let instance =
            appconfig::instance_id(&config.clone().unwrap_or_else(|| dir.join("config.ini")));
        let Some(lock) = acquire_instance_lock(&instance) else {
            // 已有实例（通常是 GUI 启动时拉起的那个）在跑，直接退出。
            return;
        };
        let hidden = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let show_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let instance_id = instance.clone();
        crate::spawn_control_ipc(
            Arc::clone(&spec),
            instance,
            dir.clone(),
            config.clone(),
            Arc::clone(&show_requested),
        );
        let running = matches!(service::state(&spec), Ok(ServiceState::Running));
        let state_cell = crate::icon_state::StateCell::new();
        let blink_on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let tray = TaroMeshTray {
            dir: dir.clone(),
            config: config.clone(),
            spec: Arc::clone(&spec),
            running,
            hidden: Arc::clone(&hidden),
            state: state_cell.clone(),
            blink_on: Arc::clone(&blink_on),
        };
        let service = TrayService::new(tray);
        let handle = service.handle();
        service.spawn();
        // 周期刷新「重启/启动」标签、图标可见性与图标状态；服务被卸载则退出。
        //
        // 图标状态体检（读 config.ini + 一次短超时本地 IPC）每 2 秒一次；
        // 「正在连接」时把 blink_on 翻转并触发一次重绘，形成彩色/灰交替。
        let mut last_probe = std::time::Instant::now() - Duration::from_secs(10);
        loop {
            std::thread::sleep(Duration::from_millis(600));
            let service_state = service::state(&spec);
            if matches!(service_state, Ok(ServiceState::NotInstalled)) {
                break;
            }
            // GUI 重新打开 → 图标从 Passive 恢复为 Active。
            let show = show_requested.swap(false, std::sync::atomic::Ordering::SeqCst);
            let running = matches!(service_state, Ok(ServiceState::Running));

            if last_probe.elapsed() >= Duration::from_secs(2) {
                last_probe = std::time::Instant::now();
                let next = match crate::icon_state::inspect_config(&dir, &config) {
                    Err(problem) => crate::icon_state::TrayState::Grayed(problem),
                    Ok(()) => match crate::icon_state::probe_online(&instance_id) {
                        Some(true) => crate::icon_state::TrayState::Normal,
                        _ => crate::icon_state::TrayState::Blinking,
                    },
                };
                if next != state_cell.get() {
                    state_cell.set(next);
                    crate::tray_log(&dir, &format!("托盘图标状态：{next:?}"));
                    handle.update(|tray| tray.state = state_cell.clone());
                }
            }
            // 「正在连接」：翻转闪现相位并重绘。
            if state_cell.get() == crate::icon_state::TrayState::Blinking {
                let next = !blink_on.load(std::sync::atomic::Ordering::Relaxed);
                blink_on.store(next, std::sync::atomic::Ordering::Relaxed);
                handle.update(|tray| tray.blink_on = blink_on.clone());
            }

            handle.update(move |tray| {
                tray.running = running;
                if show {
                    tray.hidden
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
        let _ = std::fs::remove_file(&lock);
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use common::i18n::tr;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;

    use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use crate::unix_common;

    /// 菜单栏图标帧：22pt（@2x 也就是 44px 的源图）。
    ///
    /// macOS 的 NSStatusItem 要 18pt 左右，这里给 22pt 的源图并由系统缩放；
    /// 灰/彩两种帧来自 crate::tray_art（编译期嵌入，运行期零 I/O）。
    fn icon(frame: crate::tray_art::Frame) -> Icon {
        let size = 22usize;
        let (rgba, _) = crate::tray_art::rgba(frame, size);
        Icon::from_rgba(rgba.to_vec(), size as u32, size as u32).expect("图标尺寸合法")
    }

    /// 当前应绘制的帧：「正在连接」时按周期在彩色/灰之间切换。
    fn current_frame(
        state: &crate::icon_state::TrayState,
        blink_on: bool,
    ) -> crate::tray_art::Frame {
        use crate::icon_state::TrayState;
        match state {
            TrayState::Normal => crate::tray_art::Frame::Colour,
            TrayState::Grayed(_) => crate::tray_art::Frame::Gray,
            TrayState::Blinking => {
                if blink_on {
                    crate::tray_art::Frame::Colour
                } else {
                    crate::tray_art::Frame::Blink
                }
            }
        }
    }

    /// macOS 的服务在 launchd 下以 root 运行：经 osascript 提权执行安装器的
    fn service_action(dir: &PathBuf, action: &str) {
        let installer = unix_common::installer_path(dir);
        let dir_text = dir.to_string_lossy();
        let script = format!(
            "do shell script \"'{}' {} '{}'\" with administrator privileges",
            installer.to_string_lossy(),
            action,
            dir_text
        );
        let _ = Command::new("osascript").args(["-e", &script]).status();
    }

    /// 单实例锁：GUI 每次启动都会尝试拉起托盘，已有托盘时必须直接退出，
    /// 否则每次打开窗口都会多出一个菜单栏图标。
    fn acquire_instance_lock(dir: &std::path::Path) -> Option<PathBuf> {
        let path = dir.join("taromesh-tray.lock");
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = write!(file, "{}", std::process::id());
                    return Some(path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let alive = std::fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| text.trim().parse::<u32>().ok())
                        .map(|pid| {
                            Command::new("ps")
                                .args(["-p", &pid.to_string(), "-o", "comm="])
                                .output()
                                .ok()
                                .map(|out| {
                                    out.status.success()
                                        && String::from_utf8_lossy(&out.stdout)
                                            .trim_end()
                                            .ends_with("taromesh-tray")
                                })
                                .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if alive {
                        return None;
                    }
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => return None,
            }
        }
    }

    pub fn run() {
        let (dir, config) = unix_common::parse_args();
        crate::configure_tray_log(&config);
        let spec = Arc::new(unix_common::service_spec(&dir, &config));
        let instance =
            appconfig::instance_id(&config.clone().unwrap_or_else(|| dir.join("config.ini")));
        let Some(_instance_lock) = acquire_instance_lock(&dir) else {
            // 已有托盘在运行：GUI 重复打开时静默退出，不添加第二个状态栏图标。
            return;
        };
        let instance_id = instance.clone();
        crate::spawn_control_ipc(
            Arc::clone(&spec),
            instance,
            dir.clone(),
            config.clone(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        let menu = Menu::new();
        let open = MenuItem::with_id("open", tr("Open"), true, None);
        let toggle = MenuItem::with_id("toggle", tr("Stop"), true, None);
        let restart = MenuItem::with_id("restart", tr("Restart"), true, None);
        let quit = MenuItem::with_id("quit", tr("Quit"), true, None);
        let separator = PredefinedMenuItem::separator();
        let _ = menu.append_items(&[&open, &separator, &toggle, &restart, &quit]);
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // 左键不弹菜单：用于打开/激活 GUI；右键才弹菜单。
            .with_menu_on_left_click(false)
            .with_tooltip(tr("TaroMesh Mesh & Remote Desktop"))
            .with_icon(icon(crate::tray_art::Frame::Colour))
            .build()
            .expect("创建 NSStatusItem 失败");

        // 菜单回调必须是 Send+Sync：只捕获可发送的路径/ServiceSpec，不捕获
        // GUI 句柄。退出标志用原子量跨线程传给事件循环（tao 的 ControlFlow
        // 只能在事件循环线程里设置）。
        let dir_for_toggle = dir.clone();
        let spec_for_toggle = Arc::clone(&spec);
        let dir_for_quit = dir.clone();
        let quit_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let quit_flag_for_handler = Arc::clone(&quit_flag);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id().0.as_str() {
            "open" => unix_common::open_or_activate(&dir_for_toggle),
            "toggle" => {
                let running = matches!(
                    service::state(&spec_for_toggle),
                    Ok(service::ServiceState::Running)
                );
                service_action(&dir_for_toggle, if running { "stop" } else { "restart" });
            }
            "restart" => service_action(&dir_for_toggle, "restart"),
            // 退出：停后台服务 → 关 GUI → 移除菜单栏图标（进程随事件循环
            // 退出）。与 Windows/Linux 的「退出」语义一致：拖废纸篓前先点
            // 退出，就不会留下后台进程与图标。
            "quit" => {
                let installer = unix_common::installer_path(&dir_for_quit);
                let dir_text = dir_for_quit.to_string_lossy();
                let script = format!(
                    "do shell script \"'{}' stop '{}'\" with administrator privileges",
                    installer.to_string_lossy(),
                    dir_text
                );
                let _ = Command::new("osascript").args(["-e", &script]).status();
                unix_common::close_gui();
                quit_flag_for_handler.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            _ => {}
        }));

        let dir_for_click = dir.clone();
        // 「停止/启动」标签在主线程事件循环里周期刷新（MenuItem 不跨线程）。
        let toggle_item = toggle;
        let spec_for_label = Arc::clone(&spec);
        let mut last_label = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(std::time::Instant::now);
        // 图标状态：正常/灰色/正在连接（与 Windows、Linux 完全一致的三态）。
        let icon_state = crate::icon_state::StateCell::new();
        let tray_for_icon = tray.clone();
        let dir_for_state = dir.clone();
        let config_for_state = config.clone();
        let mut last_probe = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(std::time::Instant::now);
        let mut blink_on = true;
        let mut painted = crate::tray_art::Frame::Colour;

        let mut event_loop = EventLoopBuilder::new().build();
        // tao 默认按 Regular 启动，会在 Dock 留一个托盘进程图标；
        // 托盘只应出现在菜单栏，启动事件循环前切 Accessory 并隐藏 Dock。
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        event_loop.set_dock_visibility(false);
        let mut next_tick = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let quit_flag_for_loop = Arc::clone(&quit_flag);
        event_loop.run(move |_event, _target, control_flow| {
            // 用户点了「退出」：结束事件循环，NSStatusItem 随进程移除。
            if quit_flag_for_loop.load(std::sync::atomic::Ordering::SeqCst) {
                *control_flow = ControlFlow::Exit;
                return;
            }
            // 左键点击：打开/激活 GUI。
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    unix_common::open_or_activate(&dir_for_click);
                }
            }
            // 每 3 秒刷新一次「停止/启动」。
            if last_label.elapsed() >= std::time::Duration::from_secs(3) {
                let running = matches!(
                    service::state(&spec_for_label),
                    Ok(service::ServiceState::Running)
                );
                toggle_item.set_text(if running { tr("Stop") } else { tr("Start") });
                last_label = std::time::Instant::now();
            }
            // 图标状态体检：每 2 秒一次（读 config.ini + 一次短超时 IPC）。
            if last_probe.elapsed() >= std::time::Duration::from_secs(2) {
                last_probe = std::time::Instant::now();
                let next =
                    match crate::icon_state::inspect_config(&dir_for_state, &config_for_state) {
                        Err(problem) => crate::icon_state::TrayState::Grayed(problem),
                        Ok(()) => match crate::icon_state::probe_online(&instance_id) {
                            Some(true) => crate::icon_state::TrayState::Normal,
                            _ => crate::icon_state::TrayState::Blinking,
                        },
                    };
                if next != icon_state.get() {
                    icon_state.set(next);
                    crate::tray_log(&dir_for_state, &format!("托盘图标状态：{next:?}"));
                }
            }
            // 计算当前帧：「正在连接」时彩色/灰交替（每 600ms 一次）。
            let frame = match icon_state.get() {
                crate::icon_state::TrayState::Blinking => {
                    blink_on = !blink_on;
                    current_frame(&icon_state.get(), blink_on)
                }
                other => current_frame(&other, true),
            };
            if frame != painted {
                painted = frame;
                let _ = tray_for_icon.set_icon(Some(icon(frame)));
            }

            *control_flow = ControlFlow::WaitUntil(next_tick);
            next_tick = std::time::Instant::now() + std::time::Duration::from_millis(300);
        });
    }
}

#[cfg(all(target_os = "linux", feature = "tray-linux"))]
fn main() {
    linux::run();
}

#[cfg(all(target_os = "linux", not(feature = "tray-linux")))]
fn main() {
    eprintln!(
        "taromesh-tray：Linux 托盘未启用构建（请用 --features tray-linux，并安装 libdbus-1-dev）"
    );
}

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn main() {
    eprintln!("taromesh-tray：当前平台不支持任务栏托盘");
}
