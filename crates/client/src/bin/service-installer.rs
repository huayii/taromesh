//! 服务安装器：把守护进程注册成系统服务（Windows 服务 / systemd / launchd）。

use std::path::PathBuf;
use std::process::ExitCode;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Path;

use service::{ServiceSpec, ServiceState};

/// 会被彻底吞掉——所以**写日志文件**：日志放在服务目录里，用户/我们都能
fn log_line(dir: &std::path::Path, text: &str) {
    let path = dir.join("service-install.log");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let line = format!("[{stamp}] {text}\n");
    let _ = common::log_rotate::append(&path, line.as_bytes());
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(action) = args.first().map(String::as_str) else {
        eprintln!(
            "用法: service-installer <install|restart|stop|status|uninstall> <服务目录> [--config <配置文件>] [--data-dir <运行数据目录>] [--user <运行用户>] [--home <登录用户 HOME>] [--force] [--server] [--user-token <token>]"
        );
        return ExitCode::from(2);
    };
    let Some(dir) = args.get(1).map(PathBuf::from) else {
        eprintln!("缺少服务目录参数");
        return ExitCode::from(2);
    };
    // 服务目录必须是绝对路径：systemd 的 ExecStart/WorkingDirectory 不接受
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    // 一进来就记一笔：连"参数没解析对"这种失败都能在日志里看到。
    log_line(
        &dir,
        &format!("安装器启动：action={action} dir={}", dir.display()),
    );

    // 配置文件：绿色包里在服务目录的上一级（与 GUI 同级）。
    let mut config_path: Option<PathBuf> = None;
    // 运行数据目录：安装程序把程序文件（只读）和 SQLite/日志/certs 分离
    // 时显式传入；绿色包不传，沿用服务目录。
    let mut data_dir: Option<PathBuf> = None;
    // 启动参数：服务器版要带 `--server --user-token <token>`。
    let mut launch_args: Vec<String> = Vec::new();
    let mut server_mode = false;
    let mut user_token: Option<String> = None;
    // macOS：GUI 提权安装时把登录用户的 HOME 传进来。服务仍以 root 运行
    let mut home: Option<String> = None;
    // 显式指定服务运行用户（Linux 桌面安装器传入 SUDO_USER；否则从
    // SUDO_USER/PKEXEC_UID 推导）。
    let mut run_user: Option<String> = None;
    // `--force`：服务状态是 Running 但实际卡死（IPC 连不上）时的自救——
    let mut force = false;
    let mut rest = args[2..].iter();
    while let Some(item) = rest.next() {
        match item.as_str() {
            "--config" => {
                let Some(value) = rest.next() else {
                    eprintln!("--config 缺少值");
                    return ExitCode::from(2);
                };
                config_path = Some(PathBuf::from(value));
            }
            "--data-dir" => {
                let Some(value) = rest.next() else {
                    eprintln!("--data-dir 缺少值");
                    return ExitCode::from(2);
                };
                data_dir = Some(PathBuf::from(value));
            }
            "--force" => force = true,
            "--server" => server_mode = true,
            "--user" => {
                let Some(value) = rest.next() else {
                    eprintln!("--user 缺少值");
                    return ExitCode::from(2);
                };
                let value = value.trim();
                if value.is_empty() {
                    eprintln!("--user 不能为空");
                    return ExitCode::from(2);
                }
                run_user = Some(value.to_owned());
            }
            "--home" => {
                let Some(value) = rest.next() else {
                    eprintln!("--home 缺少值");
                    return ExitCode::from(2);
                };
                home = Some(value.clone());
            }
            "--user-token" => {
                let Some(value) = rest.next() else {
                    eprintln!("--user-token 缺少值");
                    return ExitCode::from(2);
                };
                user_token = Some(value.clone());
            }
            other => {
                eprintln!("未知参数: {other}");
                return ExitCode::from(2);
            }
        }
    }

    // 运行数据目录（安装程序布局）；不存在就创建。后续日志也写到那里，
    // 避免提权安装器往 Program Files 里写运行日志。
    let data_dir = data_dir.map(|path| {
        let path = std::path::absolute(&path).unwrap_or(path);
        let _ = std::fs::create_dir_all(&path);
        path
    });
    let log_dir = data_dir.clone().unwrap_or_else(|| dir.clone());

    // 配置：显式路径 > 服务目录的上一级（绿色包布局）> 系统安装目录。
    let config_path = config_path
        .or_else(|| {
            dir.parent()
                .map(|parent| parent.join(appconfig::CONFIG_FILE_NAME))
                .filter(|path| path.exists())
        })
        .or_else(|| appconfig::system_config_path().filter(|path| path.exists()))
        // --config 也可能是相对路径；服务的工作目录固定为 service/，必须存
        .map(|path| std::path::absolute(&path).unwrap_or(path));
    let config = match config_path.as_ref() {
        Some(path) => match appconfig::Config::load(path) {
            Ok(config) => Some(config),
            Err(error) => {
                // 卸载/停止/查询必须能在配置被删坏时继续：服务名只由配置
                // **路径**派生（instance_id），不依赖文件内容。安装/重启
                // 仍要求配置可读，避免把错误配置带上线。
                if matches!(action, "uninstall" | "stop" | "status") {
                    log_line(
                        &log_dir,
                        &format!(
                            "读取配置失败（{}），继续按配置路径处理: {error:#}",
                            path.display()
                        ),
                    );
                    None
                } else {
                    eprintln!("读取配置失败: {error:#}");
                    return ExitCode::FAILURE;
                }
            }
        },
        None => None,
    };
    // 服务器模式：命令行优先，其次配置文件里的 `mode=server`。
    let server_mode = server_mode
        || config
            .as_ref()
            .map(|config| config.service.mode == appconfig::ServiceMode::Server)
            .unwrap_or(false);
    // **配置文件是唯一真源**：`mode` 与 `user_token` 都由守护进程自己读
    let has_token = user_token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some()
        || config
            .as_ref()
            .map(|config| !config.service.user_token.trim().is_empty())
            .unwrap_or(false);
    // 手动安装时显式给的参数仍然透传（临时覆盖，优先级高于配置文件）。
    if let Some(token) = user_token.filter(|value| !value.trim().is_empty()) {
        launch_args.push("--server".to_owned());
        launch_args.push("--user-token".to_owned());
        launch_args.push(token);
    } else if server_mode {
        log_line(
            &log_dir,
            if has_token {
                "Server 模式：按配置文件里的 user_token 注册（启动参数不再固化 token）"
            } else {
                "Server 模式但 user_token 为空：先以普通节点启动，等 GUI 注册/绑定用户后重启服务"
            },
        );
    }
    // 配置文件路径显式传给守护进程：服务的工作目录可能被改过，靠"往上找"
    if let Some(path) = config_path.as_ref() {
        launch_args.push("--config".to_owned());
        launch_args.push(path.to_string_lossy().into_owned());
    }
    log_line(
        &log_dir,
        &format!(
            "配置: path={:?} mode={} token={}",
            config_path
                .as_deref()
                .map(|path| path.display().to_string()),
            if server_mode { "server" } else { "normal" },
            if has_token { "已配置" } else { "未配置" },
        ),
    );

    // 服务名按实例派生：复制一份目录 = 另一个实例，服务名自动错开。
    let instance = config_path
        .as_ref()
        .map(|path| appconfig::instance_id(path))
        .unwrap_or_default();
    // macOS 显式给了 HOME 时**不设 UserName**：root 运行才能建 utun，
    let user = if cfg!(target_os = "macos")
        && home
            .as_deref()
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false)
    {
        log_line(
            &log_dir,
            "macOS：以 root 运行，HOME 使用调用方传入的登录用户目录",
        );
        None
    } else {
        run_user.or_else(current_user)
    };
    let mut spec = ServiceSpec::from_dir(&dir, user)
        .with_args(launch_args)
        .with_home(home);
    // 安装程序布局：程序文件在只读目录，SQLite/日志/rdp-shared 落到运行
    // 数据目录。显式传 `--home` 让守护进程不按可执行文件目录回退。
    if let Some(path) = data_dir.as_ref() {
        spec.working_dir = path.clone();
        if !cfg!(target_os = "macos") {
            spec.args.push("--home".to_owned());
            spec.args.push(path.to_string_lossy().into_owned());
        }
    }
    if !instance.is_empty() {
        spec.name = format!("{}-{}", service::SERVICE_NAME, instance);
        if let Some(config) = config.as_ref() {
            if !config.service.service_name.trim().is_empty() {
                spec.name = config.service.service_name.trim().to_owned();
            }
        }
    }
    let result = match action {
        "install" | "restart" => {
            if force && action == "install" {
                log_line(
                    &log_dir,
                    "install --force：强制重启已安装的服务（停 → 必要时强杀 → 启动）",
                );
            }
            let outcome = if force || action == "restart" {
                service::restart(&spec)
            } else {
                service::install(&spec)
            };
            outcome.map(|state| {
                log_line(
                    &log_dir,
                    &format!(
                        "{}完成：state={} platform={}",
                        if force || action == "restart" {
                            "强制重启"
                        } else {
                            "安装"
                        },
                        state.as_str(),
                        service::platform_hint()
                    ),
                );
                // 恢复策略必须**写进安装日志**：上一版只打 tracing，安装器
                match service::ensure_recovery(&spec) {
                    Ok(()) => log_line(&log_dir, "失败恢复策略：已配置（异常退出后自动重启）"),
                    Err(error) => log_line(&log_dir, &format!("失败恢复策略配置失败: {error:#}")),
                }
                // 托盘程序与服务同权限：安装器已是管理员，直接拉起并注册登录
                #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
                ensure_tray(&dir, config_path.as_ref(), &instance);
                println!(
                    "{}",
                    serde_json::json!({
                        "success": true,
                        "state": state.as_str(),
                        "running": state.is_running(),
                        "platform": service::platform_hint(),
                    })
                );
                ExitCode::SUCCESS
            })
        }
        "stop" => service::stop(&spec).map(|state| {
            log_line(
                &log_dir,
                &format!(
                    "停止完成：state={} platform={}",
                    state.as_str(),
                    service::platform_hint()
                ),
            );
            println!(
                "{}",
                serde_json::json!({
                    "success": true,
                    "state": state.as_str(),
                    "running": state.is_running(),
                    "platform": service::platform_hint(),
                })
            );
            ExitCode::SUCCESS
        }),
        "uninstall" => service::uninstall(&spec).map(|_| {
            #[cfg(windows)]
            kill_processes_by_path(&spec.executable);
            #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
            remove_tray(&instance);
            println!(
                "{}",
                serde_json::json!({ "success": true, "uninstalled": true })
            );
            ExitCode::SUCCESS
        }),
        "status" => service::state(&spec).map(|state| {
            // 守护进程注册失败时写入的结构化错误（user_token 无效等）：
            let last_error: Option<serde_json::Value> =
                std::fs::read_to_string(dir.join("last-startup-error.json"))
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
            println!(
                "{}",
                serde_json::json!({
                    "success": true,
                    "state": state.as_str(),
                    "running": state.is_running(),
                    "installed": state != ServiceState::NotInstalled,
                    "platform": service::platform_hint(),
                    "last_error": last_error,
                })
            );
            ExitCode::SUCCESS
        }),
        other => {
            eprintln!("未知动作: {other}");
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(code) => code,
        Err(error) => {
            // 失败也要留痕：提权进程没有控制台，不写日志就什么都查不到。
            log_line(&log_dir, &format!("操作失败: {error:#}"));
            eprintln!("操作失败: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// 当前要作为服务运行身份的用户名。
#[cfg(windows)]
fn ensure_tray(dir: &std::path::Path, config: Option<&std::path::PathBuf>, instance: &str) {
    use std::os::windows::process::CommandExt;
    let tray = dir.join("taromesh-tray.exe");
    if !tray.is_file() {
        return;
    }
    // 它持有的命名互斥体会让新托盘直接退出）。
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "taromesh-tray.exe", "/F"])
        .creation_flags(0x0800_0000)
        .output();
    let mut command = std::process::Command::new(&tray);
    command.arg("--dir").arg(dir);
    if let Some(path) = config {
        command.arg("--config").arg(path);
    }
    command.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    let _ = command.spawn();

    let task = tray_task_name(instance);
    let mut task_run = format!("\"{}\" --dir \"{}\"", tray.display(), dir.display());
    if let Some(path) = config {
        task_run.push_str(&format!(" --config \"{}\"", path.display()));
    }
    let _ = std::process::Command::new("schtasks")
        .args([
            "/Create", "/TN", &task, "/TR", &task_run, "/SC", "ONLOGON", "/RL", "HIGHEST", "/F",
        ])
        .creation_flags(0x0800_0000)
        .output();
    if let Err(error) = service::configure_windows_tray_task(&task) {
        log_line(dir, &format!("配置托盘计划任务失败: {error:#}"));
    }
}

/// 卸载时移除托盘进程与登录任务。
#[cfg(windows)]
fn remove_tray(instance: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "taromesh-tray.exe", "/F"])
        .creation_flags(0x0800_0000)
        .output();
    let _ = std::process::Command::new("schtasks")
        .args(["/Delete", "/TN", &tray_task_name(instance), "/F"])
        .creation_flags(0x0800_0000)
        .output();
}

/// 结束所有以指定可执行文件启动的进程（按完整路径匹配）。
///
/// 卸载时 SCM 只保证“删除注册项”；如果守护进程收尾超过 5 秒，或者服务
/// 注册已经不存在、只剩孤儿进程，`client.exe` 会继续运行并锁住安装目录。
/// `taskkill /IM client.exe` 名字太通用会误杀别的软件，所以这里用
/// Toolhelp 快照按**完整路径**精确定位后终止。
#[cfg(windows)]
fn kill_processes_by_path(executable: &std::path::Path) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    let target = executable
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_lowercase();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) == 0 {
            CloseHandle(snapshot);
            return;
        }
        loop {
            let process = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                entry.th32ProcessID,
            );
            if !process.is_null() {
                let mut buffer = vec![0u16; 32 * 1024];
                let mut length = buffer.len() as u32;
                if QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length) != 0 {
                    let path = String::from_utf16_lossy(&buffer[..length as usize])
                        .trim_start_matches(r"\\?\")
                        .to_lowercase();
                    if path == target {
                        let _ = TerminateProcess(process, 1);
                    }
                }
                CloseHandle(process);
            }
            if Process32NextW(snapshot, &mut entry) == 0 {
                break;
            }
        }
        CloseHandle(snapshot);
    }
}

#[cfg(windows)]
fn tray_task_name(instance: &str) -> String {
    if instance.trim().is_empty() {
        "TaroMeshTray".to_owned()
    } else {
        format!("TaroMeshTray-{instance}")
    }
}

/// Linux：写入 XDG 登录自启文件（/etc/xdg/autostart）。
#[cfg(target_os = "linux")]
fn ensure_tray(dir: &Path, config: Option<&PathBuf>, instance: &str) {
    let tray = dir.join("taromesh-tray");
    if !tray.is_file() {
        return;
    }

    let name = tray_task_name(instance);
    let mut exec = format!("\"{}\" --dir \"{}\"", tray.display(), dir.display());
    if let Some(path) = config {
        exec.push_str(&format!(" --config \"{}\"", path.display()));
    }
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=TaroMesh Tray\nExec={exec}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    );
    let _ = std::fs::create_dir_all("/etc/xdg/autostart");
    let path = Path::new("/etc/xdg/autostart").join(format!("{name}.desktop"));
    let _ = std::fs::write(path, desktop);
}

#[cfg(target_os = "linux")]
fn remove_tray(instance: &str) {
    let _ = std::process::Command::new("pkill")
        .args(["-f", "taromesh-tray"])
        .status();
    let path =
        Path::new("/etc/xdg/autostart").join(format!("{}.desktop", tray_task_name(instance)));
    let _ = std::fs::remove_file(path);
}

#[cfg(target_os = "linux")]
fn tray_task_name(instance: &str) -> String {
    if instance.trim().is_empty() {
        "taromesh-tray".to_owned()
    } else {
        format!("taromesh-tray-{instance}")
    }
}

/// macOS：写入 LaunchAgent（登录时在 Aqua 会话加载托盘），并尽力立即加载。
#[cfg(target_os = "macos")]
fn ensure_tray(dir: &Path, config: Option<&PathBuf>, instance: &str) {
    let tray = dir.join("taromesh-tray");
    if !tray.is_file() {
        return;
    }
    // 结束旧托盘实例，避免与即将加载的 LaunchAgent 冲突。
    let _ = std::process::Command::new("pkill")
        .args(["-f", "taromesh-tray"])
        .status();
    let label = tray_task_name(instance);
    let escape = |value: &str| {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut args = format!(
        "<string>{}</string><string>--dir</string><string>{}</string>",
        escape(&tray.to_string_lossy()),
        escape(&dir.to_string_lossy())
    );
    if let Some(path) = config {
        args.push_str(&format!(
            "<string>--config</string><string>{}</string>",
            escape(&path.to_string_lossy())
        ));
    }
    let plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>{label}</string>\n\
         <key>ProgramArguments</key><array>{args}</array>\n\
         <key>RunAtLoad</key><true/>\n\
         <key>KeepAlive</key><true/>\n\
         <key>LimitLoadToSessionType</key><string>Aqua</string>\n\
         </dict></plist>\n"
    );
    let _ = std::fs::create_dir_all("/Library/LaunchAgents");
    let path = Path::new("/Library/LaunchAgents").join(format!("{label}.plist"));
    let _ = std::fs::write(&path, plist);
    // 立即在控制台用户会话加载（安装器以 root 运行）。
    if let Ok(output) = std::process::Command::new("stat")
        .args(["-f", "%u", "/dev/console"])
        .output()
    {
        let uid = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !uid.is_empty() {
            let _ = std::process::Command::new("launchctl")
                .args([
                    "asuser",
                    &uid,
                    "launchctl",
                    "bootstrap",
                    &format!("gui/{uid}"),
                    &path.to_string_lossy(),
                ])
                .status();
        }
    }
}

#[cfg(target_os = "macos")]
fn remove_tray(instance: &str) {
    let label = tray_task_name(instance);
    let path = Path::new("/Library/LaunchAgents").join(format!("{label}.plist"));
    let _ = std::process::Command::new("launchctl")
        .args(["bootout", &format!("gui/{}", 0), &path.to_string_lossy()])
        .status();
    let _ = std::fs::remove_file(&path);
    let _ = std::process::Command::new("pkill")
        .args(["-f", "taromesh-tray"])
        .status();
}

#[cfg(target_os = "macos")]
fn tray_task_name(instance: &str) -> String {
    if instance.trim().is_empty() {
        "com.taromesh.tray".to_owned()
    } else {
        format!("com.taromesh.tray-{instance}")
    }
}

fn current_user() -> Option<String> {
    // polkit：PKEXEC_UID 是被提权用户的 uid。
    if let Ok(uid) = std::env::var("PKEXEC_UID") {
        if let Ok(name) = lookup_user_by_uid(&uid) {
            return Some(name);
        }
    }
    // sudo：SUDO_USER 是原用户。
    if let Ok(name) = std::env::var("SUDO_USER") {
        if !name.trim().is_empty() && name != "root" {
            return Some(name.trim().to_owned());
        }
    }
    None
}

/// 按 uid 查用户名（Linux：`getent passwd <uid>`）。
fn lookup_user_by_uid(uid: &str) -> Result<String, String> {
    let output = std::process::Command::new("getent")
        .arg("passwd")
        .arg(uid)
        .output()
        .map_err(|error| format!("执行 getent 失败: {error}"))?;
    if !output.status.success() {
        return Err(format!("uid {uid} 没有对应的用户"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.split(':').next().unwrap_or_default().trim().to_owned())
}
