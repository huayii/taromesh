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
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, GetShellWindow,
        GetWindowThreadProcessId, KillTimer, LoadIconW, PostMessageW, PostQuitMessage,
        RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer, ShowWindow,
        TrackPopupMenu, TranslateMessage, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG,
        SW_RESTORE, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP,
        WM_NULL, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_OVERLAPPED,
    };

    use service::{ServiceSpec, ServiceState};

    const TRAY_CALLBACK: u32 = WM_APP + 1;
    const TIMER_ID: usize = 1;
    const MENU_OPEN: usize = 1;
    const MENU_TOGGLE: usize = 2;
    const MENU_QUIT: usize = 3;
    /// 图标重试/公开唤醒的轮询间隔；Win11 开机时资源管理器可能还没建好
    const TIMER_INTERVAL_MS: u32 = 1_000;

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
    }

    /// 往通知区加图标；成功才置标志（开机时可能失败，由定时器重试）。
    unsafe fn add_icon(state: &mut State) {
        if state.icon_added || state.hidden {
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
                if let Some(state) = state_ptr.as_ref() {
                    let mut icon = state.icon;
                    Shell_NotifyIconW(NIM_DELETE, &icon);
                    let _ = &mut icon;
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

        let class_name = wide("TaroMeshTrayWindow");
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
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
                instance,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            eprintln!("创建托盘窗口失败");
            return;
        }

        // 图标优先取 client-gui.exe 的图标，其次系统默认图标。
        let mut large = std::ptr::null_mut();
        let gui = gui_path(&dir);
        let extracted = if gui.exists() {
            let file = wide(&gui.to_string_lossy());
            unsafe { ExtractIconExW(file.as_ptr(), 0, &mut large, std::ptr::null_mut(), 1) }
        } else {
            0
        };
        let icon = if extracted > 0 && !large.is_null() {
            large
        } else {
            unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) }
        };

        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_CALLBACK;
        nid.hIcon = icon;
        let tip = wide("TaroMesh 组网与远程桌面");
        let mut tip_buffer = nid.szTip;
        let tip_len = tip.len().min(tip_buffer.len());
        tip_buffer[..tip_len].copy_from_slice(&tip[..tip_len]);
        nid.szTip = tip_buffer;

        let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
        let state = Box::new(State {
            spec,
            dir,
            hwnd,
            icon: nid,
            icon_added: false,
            hidden: false,
            show_requested,
            taskbar_created,
        });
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
}

/// 托盘控制 IPC：client-gui 保存配置后请求“重启后台服务”。
#[cfg(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "tray-linux")
))]
fn tray_log(dir: &std::path::Path, message: &str) {
    use std::io::Write;
    let path = dir.join("taromesh-tray.log");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "[{stamp}] {message}");
    }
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
    pub fn gui_candidates(dir: &Path) -> Vec<PathBuf> {
        let parent = dir.parent().unwrap_or(dir);
        vec![
            parent.join("client-gui.exe"),
            parent.join("client-gui"),
            parent.join("TaroMesh.app"),
        ]
    }

    pub fn gui_running() -> bool {
        Command::new("pgrep")
            .args(["-x", "client-gui"])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    /// 启动 GUI（若还没运行）；已运行则尽力激活到前台。
    pub fn open_or_activate(dir: &Path) {
        if gui_running() {
            activate_gui();
            return;
        }
        let Some(gui) = gui_candidates(dir).into_iter().find(|path| path.exists()) else {
            eprintln!("未找到 client-gui 可执行文件");
            return;
        };
        #[cfg(target_os = "macos")]
        let mut command = if gui.extension().and_then(|value| value.to_str()) == Some("app") {
            let mut command = Command::new("open");
            command.arg("-a").arg(&gui);
            command
        } else {
            Command::new(&gui)
        };
        #[cfg(target_os = "linux")]
        let mut command = Command::new(&gui);
        let _ = command.spawn();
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

    fn icon() -> Icon {
        // 22x22 的品牌色图标（ARGB32，网络字节序）。
        let width = 22usize;
        let height = 22usize;
        let mut data = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let border = x < 2 || y < 2 || x >= width - 2 || y >= height - 2;
                let (a, r, g, b) = if border {
                    (0xff, 0x37, 0x5f, 0xd6)
                } else {
                    (0xff, 0x60, 0x8d, 0xfa)
                };
                data.extend_from_slice(&[a as u8, r as u8, g as u8, b as u8]);
            }
        }
        Icon {
            width: width as i32,
            height: height as i32,
            data,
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
            vec![icon()]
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
        let spec = Arc::new(unix_common::service_spec(&dir, &config));
        let instance =
            appconfig::instance_id(&config.clone().unwrap_or_else(|| dir.join("config.ini")));
        let Some(lock) = acquire_instance_lock(&instance) else {
            // 已有实例（通常是 GUI 启动时拉起的那个）在跑，直接退出。
            return;
        };
        let hidden = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let show_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        crate::spawn_control_ipc(
            Arc::clone(&spec),
            instance,
            dir.clone(),
            config.clone(),
            Arc::clone(&show_requested),
        );
        let running = matches!(service::state(&spec), Ok(ServiceState::Running));
        let tray = TaroMeshTray {
            dir,
            config,
            spec: Arc::clone(&spec),
            running,
            hidden: Arc::clone(&hidden),
        };
        let service = TrayService::new(tray);
        let handle = service.handle();
        service.spawn();
        // 周期刷新「重启/启动」标签与图标可见性；服务被卸载则退出。
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let state = service::state(&spec);
            if matches!(state, Ok(ServiceState::NotInstalled)) {
                break;
            }
            // GUI 重新打开 → 图标从 Passive 恢复为 Active。
            let show = show_requested.swap(false, std::sync::atomic::Ordering::SeqCst);
            let running = matches!(state, Ok(ServiceState::Running));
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
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use crate::unix_common;

    fn icon() -> Icon {
        let width = 22usize;
        let height = 22usize;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let border = x < 2 || y < 2 || x >= width - 2 || y >= height - 2;
                let (r, g, b) = if border {
                    (0x37, 0x5f, 0xd6)
                } else {
                    (0x60, 0x8d, 0xfa)
                };
                rgba.extend_from_slice(&[r as u8, g as u8, b as u8, 0xff]);
            }
        }
        Icon::from_rgba(rgba, width as u32, height as u32).expect("图标尺寸合法")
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

    pub fn run() {
        let (dir, config) = unix_common::parse_args();
        let spec = Arc::new(unix_common::service_spec(&dir, &config));
        let instance =
            appconfig::instance_id(&config.clone().unwrap_or_else(|| dir.join("config.ini")));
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
        let separator = PredefinedMenuItem::separator();
        let _ = menu.append_items(&[&open, &separator, &toggle, &restart]);
        let _tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // 左键不弹菜单：用于打开/激活 GUI；右键才弹菜单。
            .with_menu_on_left_click(false)
            .with_tooltip(tr("TaroMesh Mesh & Remote Desktop"))
            .with_icon(icon())
            .build()
            .expect("创建 NSStatusItem 失败");

        // 菜单回调必须是 Send+Sync：只捕获可发送的路径/ServiceSpec，不捕获
        let dir_for_toggle = dir.clone();
        let spec_for_toggle = Arc::clone(&spec);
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
            _ => {}
        }));

        let dir_for_click = dir.clone();
        // 「停止/启动」标签在主线程事件循环里周期刷新（MenuItem 不跨线程）。
        let toggle_item = toggle;
        let spec_for_label = Arc::clone(&spec);
        let mut last_label = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(std::time::Instant::now);
        let event_loop = EventLoopBuilder::new().build();
        let mut next_tick = std::time::Instant::now() + std::time::Duration::from_millis(300);
        event_loop.run(move |_event, _target, control_flow| {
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
