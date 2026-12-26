//! 跨平台"把守护进程注册成系统服务"的统一封装。

use std::path::{Path, PathBuf};

use anyhow::Result;

/// 服务名（Windows 服务名 / systemd unit 名 / launchd label 的尾段）。
pub const SERVICE_NAME: &str = "taromesh-daemon";

/// 服务在用户界面上显示的名字。
pub const DISPLAY_NAME: &str = "TaroMesh Daemon";

/// 描述服务用途。
pub const DESCRIPTION: &str = "TaroMesh P2P 组网与发布守护进程";

/// 修正 Windows 托盘登录任务的电源/超时设置。
///
/// `schtasks /Create` 生成的默认任务带 72 小时运行上限，且会在切到电池时
/// 结束进程——休眠唤醒/拔电后托盘会凭空消失。这里把任务改为无限时长、允许
/// 电池运行、失败自动重启；需要管理员权限（安装器/托盘本身就是提权运行）。
#[cfg(windows)]
pub fn configure_windows_tray_task(task_name: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if task_name.is_empty() || task_name.contains('\'') || task_name.contains('"') {
        anyhow::bail!("非法托盘任务名: {task_name}");
    }
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         $s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries \
           -StartWhenAvailable -ExecutionTimeLimit ([TimeSpan]::Zero) \
           -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) \
           -MultipleInstances IgnoreNew; \
         Set-ScheduledTask -TaskName '{task_name}' -Settings $s | Out-Null"
    );
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !output.status.success() {
        anyhow::bail!(
            "配置计划任务 {task_name} 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// 服务描述（安装到系统里的那一份）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    /// 服务名。
    pub name: String,
    /// 显示名。
    pub display_name: String,
    /// 描述。
    pub description: String,
    /// 守护进程可执行文件的完整路径。
    pub executable: PathBuf,
    /// 工作目录（守护进程的 SQLite 库等相对路径文件落在这里）。
    pub working_dir: PathBuf,
    /// 以哪个用户身份运行（Linux/macOS；`None` = 系统默认）。
    pub user: Option<String>,
    /// 运行时的 `HOME`（macOS launchd 用）。
    pub home: Option<String>,
    /// 启动参数（服务端版的 `--server --user-token <token>` 等）。
    pub args: Vec<String>,
}

impl ServiceSpec {
    /// 按"服务目录"构造：优先 `<dir>/clientd(.exe)`（服务器版独立守护
    pub fn from_dir(dir: &Path, user: Option<String>) -> Self {
        let clientd = dir.join(if cfg!(windows) {
            "clientd.exe"
        } else {
            "clientd"
        });
        let executable = if clientd.exists() {
            clientd
        } else {
            dir.join(if cfg!(windows) {
                "client.exe"
            } else {
                "client"
            })
        };
        Self {
            name: SERVICE_NAME.to_owned(),
            display_name: DISPLAY_NAME.to_owned(),
            description: DESCRIPTION.to_owned(),
            executable,
            working_dir: dir.to_path_buf(),
            user,
            home: None,
            args: Vec::new(),
        }
    }

    /// 追加启动参数。
    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    /// 指定运行时 HOME（macOS root 服务 + GUI 用户 socket）。
    pub fn with_home(mut self, home: Option<String>) -> Self {
        self.home = home;
        self
    }
}

/// 服务运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    /// 没装。
    NotInstalled,
    /// 装了但没跑。
    Stopped,
    /// 正在启动。
    Starting,
    /// 在跑。
    Running,
    /// 状态未知（查询失败）。
    Unknown,
}

impl ServiceState {
    /// 状态名（给日志与 UI 用）。
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceState::NotInstalled => "not-installed",
            ServiceState::Stopped => "stopped",
            ServiceState::Starting => "starting",
            ServiceState::Running => "running",
            ServiceState::Unknown => "unknown",
        }
    }

    /// 是否在运行。
    pub fn is_running(self) -> bool {
        matches!(self, ServiceState::Running | ServiceState::Starting)
    }
}

/// 当前平台的机制名（给 UI 提示用）。
pub fn platform_hint() -> &'static str {
    if cfg!(windows) {
        "Windows 服务"
    } else if cfg!(target_os = "macos") {
        "launchd"
    } else {
        "systemd"
    }
}

/// 安装决策。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPlan {
    /// 服务已在运行：什么都不做（幂等）。
    Keep,
    /// 服务装了但没跑（或状态未知）：**先卸载再重装**。
    Reinstall,
}

/// 按当前状态决定安装动作（纯函数，便于单测）。
pub fn install_plan(state: ServiceState) -> InstallPlan {
    match state {
        ServiceState::Running => InstallPlan::Keep,
        _ => InstallPlan::Reinstall,
    }
}

/// 安装并启动服务。
pub fn install(spec: &ServiceSpec) -> Result<ServiceState> {
    let current = state(spec)?;
    match install_plan(current) {
        InstallPlan::Keep => {
            tracing::info!(name = %spec.name, "服务已在运行，无需重装");
            return Ok(ServiceState::Running);
        }
        InstallPlan::Reinstall => {
            // 已安装但没跑（或状态未知）：卸载失败必须带出来——静默吞掉
            uninstall(spec)?;
            // 注册项的删除是异步生效的（SCM 标记后还要等句柄释放）：
            for _ in 0..50 {
                if state(spec)? == ServiceState::NotInstalled {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    install_impl(spec)?;
    Ok(state(spec)?)
}

/// 服务名是否属于本家族（`taromesh-daemon` 及其实例派生名）。
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn is_family_name(name: &str) -> bool {
    if name == SERVICE_NAME || name.starts_with(&format!("{SERVICE_NAME}-")) {
        return true;
    }
    const LEGACY_SERVICE_NAMES: &[&str] = &["nodedock-daemon", "reburn-daemon"];
    LEGACY_SERVICE_NAMES
        .iter()
        .any(|legacy| name == *legacy || name.starts_with(&format!("{legacy}-")))
}

/// 路径等价比较（大小写不敏感；能规范化就先规范化）。
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn same_binary(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| -> String {
        std::fs::canonicalize(path)
            .ok()
            .unwrap_or_else(|| path.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// 判定一个"别处注册的服务"是否是**同一份守护进程**的重复注册：
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn is_stale_duplicate(name: &str, binary: &Path, spec: &ServiceSpec) -> bool {
    name != spec.name
        && is_family_name(name)
        && (same_binary(binary, &spec.executable) || same_parent_dir(binary, &spec.executable))
}

/// 同一服务目录下的同家族注册也视为历史重复项：安装/卸载目录被更新器
/// 替换后，路径规范化偶尔可能失败，但可执行文件都来自同一 service 目录。
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn same_parent_dir(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| -> String {
        let parent = path.parent().unwrap_or(path);
        std::fs::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// 从启动命令行里取出可执行文件路径（SCM 的 binaryPathName、systemd 的
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
// macOS 的 launchd 分支直接从 plist 的 ProgramArguments 取路径，不走命令行
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn command_binary(command: &str) -> PathBuf {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some((path, _)) = rest.split_once('"') {
            return PathBuf::from(path);
        }
    }
    PathBuf::from(trimmed.split_whitespace().next().unwrap_or(""))
}

pub fn stale_service_names(spec: &ServiceSpec) -> Result<Vec<String>> {
    imp::stale_service_names_impl(spec)
}

/// 卸载服务（没装也算成功）。
pub fn uninstall(spec: &ServiceSpec) -> Result<()> {
    uninstall_impl(spec)?;
    for name in stale_service_names(spec)? {
        tracing::info!(%name, "清理指向同一守护进程的历史注册");
        uninstall_impl(&ServiceSpec {
            name,
            ..spec.clone()
        })?;
    }
    Ok(())
}

/// 查询服务状态。
pub fn state(spec: &ServiceSpec) -> Result<ServiceState> {
    state_impl(spec)
}

/// 确保服务配置了失败恢复动作（Windows；其它平台是 no-op）。
pub fn ensure_recovery(spec: &ServiceSpec) -> Result<()> {
    #[cfg(windows)]
    {
        imp::configure_recovery(spec)
    }
    #[cfg(not(windows))]
    {
        let _ = spec;
        Ok(())
    }
}

/// 强制重启服务：停 →（超时则强杀进程）→ 启动。
pub fn restart(spec: &ServiceSpec) -> Result<ServiceState> {
    imp::restart_impl(spec)?;
    state(spec)
}

/// 停止服务（不卸载）。托盘菜单「停止」使用；停止后可再次 `install/restart`
pub fn stop(spec: &ServiceSpec) -> Result<ServiceState> {
    imp::stop_impl(spec)?;
    state(spec)
}

/// 失败恢复动作（动作码, 延迟毫秒）：服务异常退出后由 SCM 自动重启。
pub fn recovery_plan() -> Vec<(u32, u32)> {
    vec![(1, 5_000), (1, 10_000), (1, 30_000)]
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_service::service::{
        ServiceAccess, ServiceErrorControl, ServiceInfo, ServiceStartType,
        ServiceState as WinState, ServiceType,
    };
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    /// 只读的管理器句柄：**普通用户也要能查状态**。
    fn manager_read() -> Result<ServiceManager> {
        Ok(ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT,
        )?)
    }

    /// 管理用的管理器句柄（需要管理员）。
    fn manager_admin() -> Result<ServiceManager> {
        Ok(ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT
                | ServiceManagerAccess::CREATE_SERVICE
                | ServiceManagerAccess::ENUMERATE_SERVICE,
        )?)
    }

    pub(super) fn state_impl(spec: &ServiceSpec) -> Result<ServiceState> {
        let manager = manager_read()?;
        let Ok(service) = manager.open_service(&spec.name, ServiceAccess::QUERY_STATUS) else {
            // 打不开 = 没注册（或权限不够）；按"没装"处理。
            return Ok(ServiceState::NotInstalled);
        };
        let status = service.query_status()?;
        Ok(match status.current_state {
            WinState::Running => ServiceState::Running,
            WinState::StartPending => ServiceState::Starting,
            WinState::Stopped => ServiceState::Stopped,
            _ => ServiceState::Unknown,
        })
    }

    /// Windows 防火墙入站规则名（按服务实例区分，卸载时可精确删除）。
    fn firewall_rule_name(spec: &ServiceSpec) -> String {
        format!("TaroMesh ({})", spec.name)
    }

    /// 为守护进程登记入站放行规则。
    fn add_firewall_rules(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let name = firewall_rule_name(spec);
        let program = spec.executable.to_string_lossy().into_owned();
        // 同名规则先删再加，保证 install/restart 幂等（netsh add 不会覆盖，
        let _ = std::process::Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={name}"),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let output = std::process::Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={name}"),
                "dir=in",
                "action=allow",
                &format!("program={program}"),
                "enable=yes",
                "profile=any",
                "protocol=any",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(output) if output.status.success() => {
                tracing::info!(rule = %name, "Windows 防火墙入站规则已登记");
                Ok(())
            }
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                tracing::warn!(rule = %name, %stderr, "Windows 防火墙规则登记失败（不影响安装）");
                Ok(())
            }
            Err(error) => {
                tracing::warn!(rule = %name, %error, "无法执行 netsh 登记防火墙规则（不影响安装）");
                Ok(())
            }
        }
    }

    /// 删除本服务实例登记的入站规则（幂等；规则不存在时 netsh 也返回成功）。
    fn remove_firewall_rules(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let name = firewall_rule_name(spec);
        let output = std::process::Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={name}"),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        match output {
            Ok(output) if output.status.success() => {
                tracing::info!(rule = %name, "Windows 防火墙入站规则已删除");
            }
            Ok(_) | Err(_) => {
                // 规则不存在 / 无权限：卸载不能因此失败。
            }
        }
        Ok(())
    }

    pub(super) fn install_impl(spec: &ServiceSpec) -> Result<()> {
        if !spec.executable.exists() {
            anyhow::bail!("守护进程可执行文件不存在: {}", spec.executable.display());
        }
        let manager = manager_admin()?;
        let info = ServiceInfo {
            name: spec.name.clone().into(),
            display_name: spec.display_name.clone().into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: spec.executable.clone(),
            launch_arguments: spec.args.iter().map(Into::into).collect(),
            dependencies: vec![],
            // 账号留空 = LocalSystem：不需要口令，图形化安装流程不必让
            account_name: None,
            account_password: None,
        };
        let _service = manager.create_service(&info, ServiceAccess::CHANGE_CONFIG)?;
        // 立刻启动：装完就该能用。
        let service = manager.open_service(
            &spec.name,
            ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )?;
        service.start::<&str>(&[])?;
        add_firewall_rules(spec)?;
        tracing::info!(name = %spec.name, "Windows 服务已安装并启动");
        Ok(())
    }

    /// 停止服务（不卸载）：先走 SCM Stop；超时仍未停就强杀进程。
    pub(super) fn stop_impl(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;

        let manager = manager_admin()?;
        let Ok(service) = manager.open_service(
            &spec.name,
            ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
        ) else {
            return Ok(());
        };
        let mut last_pid: Option<u32> = None;
        if let Ok(status) = service.query_status() {
            last_pid = status.process_id.or(last_pid);
            if status.current_state != WinState::Stopped {
                let _ = service.stop();
            }
        }
        for _ in 0..50 {
            match service.query_status() {
                Ok(status) => {
                    if let Some(pid) = status.process_id {
                        last_pid = Some(pid);
                    }
                    if status.current_state == WinState::Stopped {
                        return Ok(());
                    }
                }
                Err(_) => return Ok(()),
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if let Some(pid) = last_pid {
            let _ = std::process::Command::new("taskkill")
                .arg("/F")
                .arg("/PID")
                .arg(pid.to_string())
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .output();
        }
        Ok(())
    }

    /// 强制重启：停 →（超时则强杀进程）→ 启动。
    pub(super) fn restart_impl(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;

        let manager = manager_admin()?;
        let Ok(service) = manager.open_service(
            &spec.name,
            ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        ) else {
            // 没装过：直接当安装处理。
            return install_impl(spec);
        };

        let mut last_pid: Option<u32> = None;
        if let Ok(status) = service.query_status() {
            last_pid = status.process_id.or(last_pid);
            if status.current_state != WinState::Stopped {
                let _ = service.stop();
            }
        }
        let mut stopped = false;
        for _ in 0..50 {
            match service.query_status() {
                Ok(status) => {
                    if let Some(pid) = status.process_id {
                        last_pid = Some(pid);
                    }
                    if status.current_state == WinState::Stopped {
                        stopped = true;
                        break;
                    }
                }
                // 查询失败通常是服务已经被删/进程没了。
                Err(_) => {
                    stopped = true;
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !stopped {
            if let Some(pid) = last_pid {
                // 进程卡死时 SCM 的 Stop 不会强制终止它。
                let _ = std::process::Command::new("taskkill")
                    .arg("/F")
                    .arg("/PID")
                    .arg(pid.to_string())
                    .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                    .output();
                for _ in 0..50 {
                    match service.query_status() {
                        Ok(status) if status.current_state == WinState::Stopped => break,
                        Err(_) => break,
                        _ => std::thread::sleep(std::time::Duration::from_millis(100)),
                    }
                }
            }
        }
        let service = manager.open_service(
            &spec.name,
            ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )?;
        // 强杀之后 SCM 可能还认为服务在"停止中"，start 会短暂失败：重试几次。
        let mut last_error = None;
        for _ in 0..5 {
            match service.start::<&str>(&[]) {
                Ok(()) => {
                    last_error = None;
                    break;
                }
                Err(error) => {
                    last_error = Some(error);
                    std::thread::sleep(std::time::Duration::from_millis(800));
                }
            }
        }
        if let Some(error) = last_error {
            anyhow::bail!("启动服务失败: {error}");
        }
        // 等它进入 running/starting（最多 10 秒），把真实状态带回去。
        for _ in 0..100 {
            if state(spec).map(|state| state.is_running()).unwrap_or(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        add_firewall_rules(spec)?;
        tracing::info!(name = %spec.name, "Windows 服务已强制重启");
        Ok(())
    }

    /// 写失败恢复动作（WinAPI 失败时回退到 `sc.exe failure`）。
    pub(super) fn configure_recovery(spec: &ServiceSpec) -> Result<()> {
        match configure_recovery_api(spec) {
            Ok(()) => {
                tracing::info!(name = %spec.name, "Windows 服务失败恢复策略已配置（WinAPI）");
                Ok(())
            }
            Err(api_error) => {
                tracing::warn!(%api_error, name = %spec.name, "WinAPI 配置恢复策略失败，改用 sc.exe");
                configure_recovery_sc(spec).map_err(|sc_error| {
                    anyhow::anyhow!("WinAPI 失败: {api_error}; sc.exe 失败: {sc_error}")
                })
            }
        }
    }

    /// 用 `sc.exe failure/failureflag` 配置恢复动作（管理员令牌下运行）。
    fn configure_recovery_sc(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;
        fn run(args: &[&str]) -> Result<()> {
            let output = std::process::Command::new("sc.exe")
                .args(args)
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .output()
                .map_err(|error| anyhow::anyhow!("执行 sc.exe 失败: {error}"))?;
            if !output.status.success() {
                let text = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                anyhow::bail!("sc {} 失败: {}", args.first().unwrap_or(&"?"), text.trim());
            }
            Ok(())
        }
        run(&[
            "failure",
            &spec.name,
            "reset=",
            "86400",
            "actions=",
            "restart/5000/restart/10000/restart/30000",
        ])?;
        // 非崩溃失败（服务自己上报 Stopped 但退出码非零）也要触发恢复。
        run(&["failureflag", &spec.name, "1"])?;
        tracing::info!(name = %spec.name, "Windows 服务失败恢复策略已配置（sc.exe）");
        Ok(())
    }

    fn configure_recovery_api(spec: &ServiceSpec) -> Result<()> {
        use windows_service::service::ServiceAccess;
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::System::Services::{
            ChangeServiceConfig2W, SC_ACTION, SERVICE_CONFIG_FAILURE_ACTIONS,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, SERVICE_FAILURE_ACTIONSW,
            SERVICE_FAILURE_ACTIONS_FLAG,
        };

        let manager = manager_admin()?;
        let service = manager.open_service(&spec.name, ServiceAccess::CHANGE_CONFIG)?;
        let plan = recovery_plan();
        let mut actions: Vec<SC_ACTION> = plan
            .iter()
            .map(|(kind, delay)| SC_ACTION {
                Type: *kind as i32,
                Delay: *delay,
            })
            .collect();
        let mut failure = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86_400,
            lpRebootMsg: std::ptr::null_mut(),
            lpCommand: std::ptr::null_mut(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };
        let ok = unsafe {
            ChangeServiceConfig2W(
                service.raw_handle() as *mut std::ffi::c_void,
                SERVICE_CONFIG_FAILURE_ACTIONS,
                &mut failure as *mut _ as *mut _,
            )
        };
        if ok == 0 {
            anyhow::bail!("ChangeServiceConfig2(FAILURE_ACTIONS) 失败: {}", unsafe {
                GetLastError()
            });
        }
        let mut flag = SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: 1,
        };
        let ok = unsafe {
            ChangeServiceConfig2W(
                service.raw_handle() as *mut std::ffi::c_void,
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                &mut flag as *mut _ as *mut _,
            )
        };
        if ok == 0 {
            anyhow::bail!(
                "ChangeServiceConfig2(FAILURE_ACTIONS_FLAG) 失败: {}",
                unsafe { GetLastError() }
            );
        }
        Ok(())
    }

    pub(super) fn uninstall_impl(spec: &ServiceSpec) -> Result<()> {
        use std::os::windows::process::CommandExt;
        // 先删防火墙规则：即使服务已经被手工删掉，规则也要清理干净。
        remove_firewall_rules(spec)?;
        let manager = manager_admin()?;
        let Ok(service) =
            manager.open_service(&spec.name, ServiceAccess::STOP | ServiceAccess::DELETE)
        else {
            return Ok(());
        };
        // 运行中的服务要先停：删除运行中的服务会失败。
        let mut last_pid: Option<u32> = None;
        let mut stopped = true;
        if let Ok(status) = service.query_status() {
            last_pid = status.process_id.or(last_pid);
            if status.current_state != WinState::Stopped {
                let _ = service.stop();
                stopped = false;
                // 等它真的停下来（最多 5 秒）。
                for _ in 0..50 {
                    match service.query_status() {
                        Ok(status) => {
                            if let Some(pid) = status.process_id {
                                last_pid = Some(pid);
                            }
                            if status.current_state == WinState::Stopped {
                                stopped = true;
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Err(_) => {
                            stopped = true;
                            break;
                        }
                    }
                }
            }
        }
        // 卸载时不能像普通 stop 那样 5 秒就放弃：强杀卡住的守护进程，
        // 否则旧卸载器删掉程序目录后服务仍留在 SCM 里。
        if !stopped {
            if let Some(pid) = last_pid {
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/PID", &pid.to_string()])
                    .creation_flags(0x0800_0000)
                    .output();
                for _ in 0..50 {
                    match service.query_status() {
                        Ok(status) if status.current_state == WinState::Stopped => break,
                        Err(_) => break,
                        _ => std::thread::sleep(std::time::Duration::from_millis(100)),
                    }
                }
            }
        }
        // SCM 删除注册项可能瞬时返回 ERROR_SERVICE_MARKED_FOR_DELETE，重试。
        let mut last_error = None;
        for _ in 0..30 {
            match service.delete() {
                Ok(()) => {
                    last_error = None;
                    break;
                }
                Err(error) => {
                    last_error = Some(error);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        if let Some(error) = last_error {
            anyhow::bail!("删除 Windows 服务失败（{}）: {error}", spec.name);
        }
        tracing::info!(name = %spec.name, "Windows 服务已卸载");
        Ok(())
    }

    /// Windows 没有高层枚举 API（windows-service 0.7 缺 list），走原生
    pub(super) fn stale_service_names_impl(spec: &ServiceSpec) -> Result<Vec<String>> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_MORE_DATA};
        use windows_sys::Win32::System::Services::{
            CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
            QueryServiceConfigW, SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT,
            SC_MANAGER_ENUMERATE_SERVICE, SERVICE_QUERY_CONFIG, SERVICE_STATE_ALL, SERVICE_WIN32,
        };
        // SCM 句柄（windows-service 的句柄是私有的，原生调用得自己开）。
        let scm = unsafe {
            OpenSCManagerW(
                std::ptr::null(),
                std::ptr::null(),
                SC_MANAGER_CONNECT | SC_MANAGER_ENUMERATE_SERVICE,
            )
        };
        if scm.is_null() {
            anyhow::bail!("OpenSCManager 失败（错误码 {}）", unsafe {
                GetLastError()
            });
        }
        struct ScmHandle(*mut std::ffi::c_void);
        impl Drop for ScmHandle {
            fn drop(&mut self) {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
        let _scm = ScmHandle(scm);

        // 两段式枚举：先拿所需字节数，再一次取完。
        let mut bytes_needed = 0u32;
        let mut services_returned = 0u32;
        let mut resume = 0u32;
        let _ = unsafe {
            EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                std::ptr::null_mut(),
                0,
                &mut bytes_needed,
                &mut services_returned,
                &mut resume,
                std::ptr::null(),
            )
        };
        if bytes_needed == 0 {
            return Ok(Vec::new());
        }
        // 取满缓冲；期间服务列表变多（ERROR_MORE_DATA）就按新的大小重来，
        let mut buffer = vec![0u8; bytes_needed as usize];
        let mut ok = 0i32;
        for _attempt in 0..3 {
            resume = 0;
            ok = unsafe {
                EnumServicesStatusExW(
                    scm,
                    SC_ENUM_PROCESS_INFO,
                    SERVICE_WIN32,
                    SERVICE_STATE_ALL,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut bytes_needed,
                    &mut services_returned,
                    &mut resume,
                    std::ptr::null(),
                )
            };
            if ok != 0 {
                break;
            }
            let error = unsafe { GetLastError() };
            if error == ERROR_MORE_DATA && bytes_needed as usize > buffer.len() {
                buffer.resize(bytes_needed as usize, 0);
                continue;
            }
            anyhow::bail!("EnumServicesStatusExW 失败（错误码 {error}）");
        }
        if ok == 0 {
            anyhow::bail!("EnumServicesStatusExW 重试 3 次仍失败");
        }

        // 每项是 ENUM_SERVICE_STATUS_PROCESSW（56 字节 @x64），紧跟着名字字符串区。
        #[repr(C)]
        struct EnumServiceStatusProcessW {
            lp_service_name: *mut u16,
            lp_display_name: *mut u16,
            service_status_process: ServiceStatusProcessRaw,
        }
        #[repr(C)]
        struct ServiceStatusProcessRaw {
            _dw_service_type: u32,
            _dw_current_state: u32,
            _dw_controls_accepted: u32,
            _dw_win32_exit_code: u32,
            _dw_service_specific_exit_code: u32,
            _dw_check_point: u32,
            _dw_wait_hint: u32,
            _dw_process_id: u32,
            _dw_service_flags: u32,
        }
        let stride = std::mem::size_of::<EnumServiceStatusProcessW>();
        let mut stale = Vec::new();
        for index in 0..services_returned as usize {
            let base = index * stride;
            if base + stride > buffer.len() {
                break;
            }
            let entry: EnumServiceStatusProcessW =
                unsafe { std::ptr::read_unaligned(buffer.as_ptr().add(base) as *const _) };
            if entry.lp_service_name.is_null() {
                continue;
            }
            let name = unsafe { wide_to_string(entry.lp_service_name) };
            if name == spec.name || !is_family_name(&name) {
                continue;
            }
            // 逐个查 binaryPathName（服务句柄不用留，查完即关）。
            let svc = unsafe {
                OpenServiceW(
                    scm,
                    entry.lp_service_name as *const u16,
                    SERVICE_QUERY_CONFIG,
                )
            };
            if svc.is_null() {
                continue;
            }
            // QueryServiceConfigW 两段式：先拿大小，再一次取完。
            let mut cfg_bytes = 0u32;
            let _ = unsafe { QueryServiceConfigW(svc, std::ptr::null_mut(), 0, &mut cfg_bytes) };
            if cfg_bytes == 0 {
                unsafe { CloseServiceHandle(svc) };
                continue;
            }
            let mut cfg_buf = vec![0u8; cfg_bytes as usize];
            let ok = unsafe {
                QueryServiceConfigW(
                    svc,
                    cfg_buf.as_mut_ptr() as *mut _,
                    cfg_bytes,
                    &mut cfg_bytes,
                )
            };
            unsafe { CloseServiceHandle(svc) };
            if ok == 0 {
                continue;
            }
            // QUERY_SERVICE_CONFIGW：头 3 个 DWORD（type/start/error）之后
            #[repr(C)]
            struct QueryServiceConfigWRaw {
                _dw_service_type: u32,
                _dw_start_type: u32,
                _dw_error_control: u32,
                lp_binary_path_name: *mut u16,
            }
            let cfg: QueryServiceConfigWRaw =
                unsafe { std::ptr::read_unaligned(cfg_buf.as_ptr() as *const _) };
            let binary_ptr = cfg.lp_binary_path_name;
            if binary_ptr.is_null() {
                continue;
            }
            // SCM 里存的 lpBinaryPathName 是**整条启动命令行**（exe + 参数），
            let binary = command_binary(&unsafe { wide_to_string(binary_ptr) });
            if is_stale_duplicate(&name, &binary, spec) {
                stale.push(name);
            }
        }
        Ok(stale)
    }

    /// 宽字符串 → String（SCM 返回的都是 UTF-16）。
    unsafe fn wide_to_string(ptr: *const u16) -> String {
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;

    /// systemd unit 文件的落点。
    fn unit_path(name: &str) -> PathBuf {
        PathBuf::from("/etc/systemd/system").join(format!("{name}.service"))
    }

    /// 跑一条系统命令，失败时把 stderr 带回来。
    fn run(program: &str, args: &[&str]) -> Result<(bool, String)> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|error| anyhow::anyhow!("执行 {program} 失败: {error}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok((output.status.success(), text))
    }

    pub(super) fn state_impl(spec: &ServiceSpec) -> Result<ServiceState> {
        if !unit_path(&spec.name).exists() {
            return Ok(ServiceState::NotInstalled);
        }
        // `systemctl is-active` 对"非 active"的状态会**返回非零退出码**，
        let (_ok, text) = run("systemctl", &["is-active", &spec.name])?;
        let text = text.trim();
        Ok(match text {
            "active" => ServiceState::Running,
            "activating" | "reloading" => ServiceState::Starting,
            "inactive" | "failed" | "deactivating" => ServiceState::Stopped,
            "" => ServiceState::Unknown,
            _ => ServiceState::Unknown,
        })
    }

    pub(super) fn install_impl(spec: &ServiceSpec) -> Result<()> {
        if !spec.executable.exists() {
            anyhow::bail!("守护进程可执行文件不存在: {}", spec.executable.display());
        }
        // HOME 必须显式写进 unit：系统级 systemd 服务默认**不设置 HOME**，
        let home = spec.user.as_deref().and_then(user_home);
        let unit = unit_file(spec, home.as_deref());
        std::fs::write(unit_path(&spec.name), unit)?;

        let (ok, text) = run("systemctl", &["daemon-reload"])?;
        if !ok {
            anyhow::bail!("systemctl daemon-reload 失败: {text}");
        }
        let (ok, text) = run("systemctl", &["enable", "--now", &spec.name])?;
        if !ok {
            anyhow::bail!("systemctl enable --now 失败: {text}");
        }
        tracing::info!(name = %spec.name, "systemd 服务已安装并启动");
        Ok(())
    }

    /// systemd unit 文本（纯函数，便于单测）。
    pub(crate) fn unit_file(spec: &ServiceSpec, home: Option<&str>) -> String {
        let mut unit = String::new();
        unit.push_str("[Unit]\n");
        unit.push_str(&format!("Description={}\n", spec.description));
        unit.push_str("After=network-online.target\n");
        unit.push_str("Wants=network-online.target\n\n");
        unit.push_str("[Service]\n");
        unit.push_str("Type=simple\n");
        // ExecStart 只能有一条：参数接在可执行文件后面（逐个加引号）。
        let mut exec = quote(&spec.executable.to_string_lossy());
        for arg in &spec.args {
            exec.push(' ');
            exec.push_str(&quote(arg));
        }
        unit.push_str(&format!("ExecStart={exec}\n"));
        // **不要给 WorkingDirectory 加引号**：systemd 对 WorkingDirectory=
        unit.push_str(&format!(
            "WorkingDirectory={}\n",
            spec.working_dir.to_string_lossy()
        ));
        // 重启策略：GUI 的"重启守护进程"（换用户/改配置）就是靠它生效。
        unit.push_str("Restart=on-failure\n");
        unit.push_str("RestartSec=3\n");
        if let Some(user) = spec.user.as_deref() {
            unit.push_str(&format!("User={user}\n"));
        }
        if let Some(home) = home.filter(|value| !value.trim().is_empty()) {
            unit.push_str(&format!("Environment=HOME={}\n", quote(home)));
        }
        // Linux 服务默认以普通用户运行；创建 TUN、配置地址/路由需要
        if spec
            .user
            .as_deref()
            .is_some_and(|user| !user.trim().is_empty())
        {
            unit.push_str("AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW\n");
            unit.push_str("CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW\n");
        }
        // systemd 服务没有控制台；把守护进程日志落到 service 目录，和 Windows
        let log_path = spec.working_dir.join("service-daemon.log");
        unit.push_str(&format!(
            "Environment=TAROMESH_LOG_FILE={}\n",
            quote(&log_path.to_string_lossy())
        ));
        unit.push_str("Environment=TAROMESH_LOG=info\n\n");
        unit.push_str("[Install]\n");
        unit.push_str("WantedBy=multi-user.target\n");
        unit
    }

    /// systemd 参数引号：反斜杠与双引号转义，整体包在双引号里。
    fn quote(value: &str) -> String {
        let mut escaped = String::with_capacity(value.len() + 2);
        escaped.push('"');
        for character in value.chars() {
            match character {
                '\\' | '"' => {
                    escaped.push('\\');
                    escaped.push(character);
                }
                _ => escaped.push(character),
            }
        }
        escaped.push('"');
        escaped
    }

    /// 用户名 → 主目录（`getent passwd <user>` 的第六段）。
    fn user_home(user: &str) -> Option<String> {
        let output = std::process::Command::new("getent")
            .arg("passwd")
            .arg(user)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        text.trim()
            .split(':')
            .nth(5)
            .map(str::trim)
            .filter(|home| !home.is_empty())
            .map(str::to_owned)
    }

    /// 停止服务（systemd）：`systemctl stop`（不 disable）。
    pub(super) fn stop_impl(spec: &ServiceSpec) -> Result<()> {
        let (ok, text) = run("systemctl", &["stop", &spec.name])?;
        if !ok {
            anyhow::bail!("systemctl stop 失败: {text}");
        }
        Ok(())
    }

    /// 强制重启（systemd）：`systemctl restart`（Restart=on-failure 的
    /// 常规路径之外，给"进程卡住但服务状态仍是 active"兜底）。
    pub(super) fn restart_impl(spec: &ServiceSpec) -> Result<()> {
        let (ok, text) = run("systemctl", &["restart", &spec.name])?;
        if !ok {
            anyhow::bail!("systemctl restart 失败: {text}");
        }
        Ok(())
    }

    pub(super) fn uninstall_impl(spec: &ServiceSpec) -> Result<()> {
        let _ = run("systemctl", &["stop", &spec.name]);
        let _ = run("systemctl", &["disable", &spec.name]);
        let path = unit_path(&spec.name);
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let _ = run("systemctl", &["daemon-reload"]);
        tracing::info!(name = %spec.name, "systemd 服务已卸载");
        Ok(())
    }

    /// 找出指向同一可执行文件、但名字不同的服务（历史注册，装时要清掉）。
    pub(super) fn stale_service_names_impl(spec: &ServiceSpec) -> Result<Vec<String>> {
        let mut stale = Vec::new();
        let Ok(entries) = std::fs::read_dir("/etc/systemd/system") else {
            return Ok(stale);
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(unit) = file_name
                .to_string_lossy()
                .strip_suffix(".service")
                .map(str::to_owned)
            else {
                continue;
            };
            if !is_family_name(&unit) || unit == spec.name {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Some(exec) = text
                .lines()
                .find_map(|line| line.strip_prefix("ExecStart="))
            else {
                continue;
            };
            if is_stale_duplicate(&unit, &command_binary(exec), spec) {
                stale.push(unit);
            }
        }
        Ok(stale)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    /// launchd plist 的落点（系统级守护）。
    fn plist_path(name: &str) -> PathBuf {
        PathBuf::from("/Library/LaunchDaemons").join(format!("com.taromesh.{name}.plist"))
    }

    /// launchd 的 label。
    fn label(name: &str) -> String {
        format!("com.taromesh.{name}")
    }

    fn run(program: &str, args: &[&str]) -> Result<(bool, String)> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|error| anyhow::anyhow!("执行 {program} 失败: {error}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok((output.status.success(), text))
    }

    /// XML 文本转义（plist 里的路径/用户名）。
    fn xml_escape(value: &str) -> String {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    /// 用户名 → 主目录（macOS 没有 getent，走 `dscl`）。
    fn user_home(user: &str) -> Option<String> {
        let output = std::process::Command::new("dscl")
            .arg(".")
            .arg("-read")
            .arg(format!("/Users/{user}"))
            .arg("NFSHomeDirectory")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        text.trim()
            .strip_prefix("NFSHomeDirectory:")
            .map(str::trim)
            .filter(|home| !home.is_empty())
            .map(str::to_owned)
    }

    pub(super) fn state_impl(spec: &ServiceSpec) -> Result<ServiceState> {
        if !plist_path(&spec.name).exists() {
            return Ok(ServiceState::NotInstalled);
        }
        let (ok, text) = run(
            "launchctl",
            &["print", &format!("system/{}", label(&spec.name))],
        )?;
        if !ok {
            return Ok(ServiceState::Stopped);
        }
        Ok(if text.contains("state = running") {
            ServiceState::Running
        } else {
            ServiceState::Stopped
        })
    }

    pub(super) fn install_impl(spec: &ServiceSpec) -> Result<()> {
        if !spec.executable.exists() {
            anyhow::bail!("守护进程可执行文件不存在: {}", spec.executable.display());
        }
        let mut plist = String::new();
        plist.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        plist.push_str(
            "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        );
        plist.push_str("<plist version=\"1.0\">\n<dict>\n");
        plist.push_str(&format!(
            "  <key>Label</key><string>{}</string>\n",
            label(&spec.name)
        ));
        plist.push_str("  <key>ProgramArguments</key>\n  <array>\n");
        plist.push_str(&format!(
            "    <string>{}</string>\n",
            xml_escape(&spec.executable.to_string_lossy())
        ));
        for arg in &spec.args {
            plist.push_str(&format!("    <string>{}</string>\n", xml_escape(arg)));
        }
        plist.push_str("  </array>\n");
        plist.push_str(&format!(
            "  <key>WorkingDirectory</key><string>{}</string>\n",
            xml_escape(&spec.working_dir.to_string_lossy())
        ));
        // 以装它的用户运行，并把 HOME 显式带进环境：IPC 的 Unix socket 在
        let home_env = spec.user.as_deref().and_then(user_home).or_else(|| {
            spec.home
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
        if let Some(user) = spec.user.as_deref() {
            plist.push_str(&format!(
                "  <key>UserName</key><string>{}</string>\n",
                xml_escape(user)
            ));
        }
        // launchd 没有控制台：诊断日志同样落 service 目录（与 Windows/Linux 一致），
        // 由守护进程按 config.ini 的 log_max_size/log_max_backups 滚动。
        let log_path = spec.working_dir.join("service-daemon.log");
        plist.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        if let Some(home) = home_env.as_deref() {
            plist.push_str(&format!(
                "    <key>HOME</key><string>{}</string>\n",
                xml_escape(home)
            ));
        }
        plist.push_str(&format!(
            "    <key>TAROMESH_LOG_FILE</key><string>{}</string>\n",
            xml_escape(&log_path.to_string_lossy())
        ));
        plist.push_str("  </dict>\n");
        plist.push_str("  <key>RunAtLoad</key><true/>\n");
        plist.push_str("  <key>KeepAlive</key><true/>\n");
        plist.push_str("  <key>ProcessType</key><string>Background</string>\n");
        plist.push_str("</dict>\n</plist>\n");
        std::fs::write(plist_path(&spec.name), plist)?;
        let (ok, _text) = run(
            "launchctl",
            &[
                "bootstrap",
                "system",
                &plist_path(&spec.name).to_string_lossy(),
            ],
        )?;
        if !ok {
            // 已加载过：先 bootout 再 bootstrap。
            let _ = run(
                "launchctl",
                &["bootout", &format!("system/{}", label(&spec.name))],
            );
            let (ok, text) = run(
                "launchctl",
                &[
                    "bootstrap",
                    "system",
                    &plist_path(&spec.name).to_string_lossy(),
                ],
            )?;
            if !ok {
                anyhow::bail!("launchctl bootstrap 失败: {text}");
            }
        }
        tracing::info!(name = %spec.name, "launchd 守护已安装并启动");
        Ok(())
    }

    /// 停止服务（launchd）：`bootout` 才会真正停住（plist 里
    pub(super) fn stop_impl(spec: &ServiceSpec) -> Result<()> {
        let (ok, text) = run(
            "launchctl",
            &["bootout", &format!("system/{}", label(&spec.name))],
        )?;
        if !ok {
            anyhow::bail!("launchctl bootout 失败: {text}");
        }
        Ok(())
    }

    /// 强制重启（launchd）：`kickstart -k` 会先杀掉再拉起；若服务已被
    pub(super) fn restart_impl(spec: &ServiceSpec) -> Result<()> {
        let (ok, text) = run(
            "launchctl",
            &["kickstart", "-k", &format!("system/{}", label(&spec.name))],
        )?;
        if !ok {
            tracing::warn!(error = %text, "kickstart 失败，尝试重新加载 launchd 服务");
            return install_impl(spec);
        }
        Ok(())
    }

    pub(super) fn uninstall_impl(spec: &ServiceSpec) -> Result<()> {
        let _ = run(
            "launchctl",
            &["bootout", &format!("system/{}", label(&spec.name))],
        );
        let path = plist_path(&spec.name);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        tracing::info!(name = %spec.name, "launchd 守护已卸载");
        Ok(())
    }

    pub(super) fn stale_service_names_impl(spec: &ServiceSpec) -> Result<Vec<String>> {
        let mut stale = Vec::new();
        let Ok(entries) = std::fs::read_dir("/Library/LaunchDaemons") else {
            return Ok(stale);
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let Some(rest) = file_name
                .strip_prefix("com.taromesh.")
                .and_then(|s| s.strip_suffix(".plist"))
            else {
                continue;
            };
            let unit = rest.to_owned();
            if !is_family_name(&unit) || unit == spec.name {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            // ProgramArguments 数组里的第一个 <string> 就是可执行文件。
            let binary = text
                .lines()
                .skip_while(|line| !line.contains("<key>ProgramArguments</key>"))
                .skip(1)
                .take_while(|line| !line.contains("</array>"))
                .find_map(|line| {
                    let trimmed = line.trim();
                    trimmed
                        .strip_prefix("<string>")
                        .and_then(|s| s.strip_suffix("</string>"))
                })
                .map(PathBuf::from)
                .unwrap_or_default();
            if is_stale_duplicate(&unit, &binary, spec) {
                stale.push(unit);
            }
        }
        Ok(stale)
    }
}

use imp::{install_impl, state_impl, uninstall_impl};

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    use super::*;

    /// 移动平台没有系统服务管理器：Network Extension / VpnService 由宿主 App
    pub(super) fn state_impl(_spec: &ServiceSpec) -> Result<ServiceState> {
        Ok(ServiceState::NotInstalled)
    }

    pub(super) fn install_impl(_spec: &ServiceSpec) -> Result<()> {
        anyhow::bail!("移动平台不支持系统服务安装（请使用 Network Extension / VpnService）")
    }

    pub(super) fn uninstall_impl(_spec: &ServiceSpec) -> Result<()> {
        Ok(())
    }

    pub(super) fn restart_impl(_spec: &ServiceSpec) -> Result<()> {
        anyhow::bail!("移动平台不支持系统服务重启")
    }

    pub(super) fn stop_impl(_spec: &ServiceSpec) -> Result<()> {
        anyhow::bail!("移动平台不支持系统服务停止")
    }

    pub(super) fn stale_service_names_impl(_spec: &ServiceSpec) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 状态名与"是否在跑"的判定。
    #[test]
    fn state_names_and_running_flag() {
        assert!(ServiceState::Running.is_running());
        assert!(ServiceState::Starting.is_running());
        assert!(!ServiceState::Stopped.is_running());
        assert!(!ServiceState::NotInstalled.is_running());
        assert_eq!(ServiceState::NotInstalled.as_str(), "not-installed");
    }

    /// 服务描述：可执行文件在工作目录里（守护进程的 SQLite 库跟着走）。
    #[test]
    fn spec_places_the_executable_inside_the_service_dir() {
        let dir = PathBuf::from("/opt/taromesh/service");
        let spec = ServiceSpec::from_dir(&dir, Some("alice".to_owned()));
        assert_eq!(spec.working_dir, dir);
        assert!(spec.executable.starts_with(&dir));
        assert!(spec.executable.ends_with(if cfg!(windows) {
            "client.exe"
        } else {
            "client"
        }));
        assert_eq!(spec.name, SERVICE_NAME);
    }

    /// 安装决策：已在跑 → 不动；装了没跑 → 卸载重装。
    #[test]
    fn install_plan_reinstalls_when_stopped_but_keeps_when_running() {
        assert_eq!(install_plan(ServiceState::Running), InstallPlan::Keep);
        assert_eq!(install_plan(ServiceState::Stopped), InstallPlan::Reinstall);
        assert_eq!(
            install_plan(ServiceState::NotInstalled),
            InstallPlan::Reinstall
        );
        assert_eq!(install_plan(ServiceState::Starting), InstallPlan::Reinstall);
        assert_eq!(install_plan(ServiceState::Unknown), InstallPlan::Reinstall);
    }

    /// 失败恢复策略：三次重启、延迟递增（GUI 的"重启守护进程"依赖它生效）。
    #[test]
    fn recovery_plan_restarts_with_backoff() {
        let plan = recovery_plan();
        assert_eq!(plan.len(), 3, "三个恢复动作");
        assert!(
            plan.iter().all(|(kind, _)| *kind == 1),
            "动作必须是 RESTART"
        );
        let delays: Vec<u32> = plan.iter().map(|(_, delay)| *delay).collect();
        assert!(
            delays.windows(2).all(|pair| pair[0] < pair[1]),
            "重启延迟应递增: {delays:?}"
        );
    }

    /// Linux unit：带空格的路径必须加引号；HOME 与 User 必须同时写进 unit
    #[cfg(target_os = "linux")]
    #[test]
    fn systemd_unit_quotes_paths_and_carries_home() {
        let dir = PathBuf::from("/opt/TaroMesh App/service");
        let mut spec = ServiceSpec::from_dir(&dir, Some("alice".to_owned()));
        spec.name = "taromesh-daemon-ca4752fe".to_owned();
        spec.args = vec![
            "--config".to_owned(),
            "/opt/TaroMesh App/config.ini".to_owned(),
        ];
        let unit = imp::unit_file(&spec, Some("/home/alice"));
        assert!(
            unit.contains(
                r#"ExecStart="/opt/TaroMesh App/service/client" "--config" "/opt/TaroMesh App/config.ini""#
            ),
            "ExecStart 必须逐项加引号:\n{unit}"
        );
        assert!(
            unit.contains("WorkingDirectory=/opt/TaroMesh App/service"),
            "WorkingDirectory 不能加引号（systemd 会当成非绝对路径）:\n{unit}"
        );
        assert!(unit.contains("User=alice"), "必须指定运行用户:\n{unit}");
        assert!(
            unit.contains(r#"Environment=HOME="/home/alice""#),
            "必须带 HOME（IPC socket 落点）:\n{unit}"
        );
        assert!(
            unit.contains("AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW"),
            "普通用户服务必须获得 TUN/路由能力:\n{unit}"
        );
        assert!(
            unit.contains(
                r#"Environment=TAROMESH_LOG_FILE="/opt/TaroMesh App/service/service-daemon.log""#
            ),
            "systemd 服务必须落可读日志文件:\n{unit}"
        );
        assert!(
            unit.contains("Restart=on-failure"),
            "必须有重启策略:\n{unit}"
        );
    }

    /// 服务器版的启动参数：服务注册项里要带 `--server --user-token`。
    #[test]
    fn server_edition_launch_args_are_carried_by_the_spec() {
        let dir = PathBuf::from("/opt/taromesh/service");
        let spec = ServiceSpec::from_dir(&dir, None).with_args(vec![
            "--server".to_owned(),
            "--user-token".to_owned(),
            "tk-1".to_owned(),
        ]);
        assert_eq!(spec.args.len(), 3);
        assert_eq!(spec.args[0], "--server");
        assert_eq!(spec.args[1], "--user-token");
        assert_eq!(spec.args[2], "tk-1");
    }

    /// 只读、不需要管理员（普通用户也能 `EnumServicesStatusEx`，同 `sc query`）；
    #[test]
    #[cfg(windows)]
    #[ignore = "需要真机 SCM（只读枚举本机已注册的 taromesh-daemon 家族）"]
    fn enumerates_real_scm_for_stale_duplicates() {
        let dir = PathBuf::from(r"E:\projects\taromesh\client-gui\dist\taromesh\service");
        let mut spec = ServiceSpec::from_dir(&dir, None);
        spec.name = format!("{SERVICE_NAME}-ca4752fe");
        let stale = stale_service_names(&spec).expect("SCM 枚举失败");
        eprintln!("stale registrations = {stale:?}");
        assert!(!stale.iter().any(|name| name == &spec.name));
        for name in &stale {
            assert!(is_family_name(name));
        }
    }

    /// 重复注册判定：名字不同 + exe 相同 = 必须清掉；别的实例（exe 不同）保留。
    #[test]
    fn stale_duplicate_requires_same_binary_and_different_name() {
        let dir = if cfg!(windows) {
            PathBuf::from(r"C:\opt\taromesh\service")
        } else {
            PathBuf::from("/opt/taromesh/service")
        };
        let exe_name = if cfg!(windows) {
            "client.exe"
        } else {
            "client"
        };
        // spec 是**实例化**后的名字（真实安装里由配置路径 hash 派生）。
        let mut spec = ServiceSpec::from_dir(&dir, None);
        spec.name = format!("{SERVICE_NAME}-ca4752fe");
        let exe = dir.join(exe_name);
        let other_dir = if cfg!(windows) {
            PathBuf::from(r"C:\opt\other-instance\service")
        } else {
            PathBuf::from("/opt/other-instance/service")
        };
        let other_exe = other_dir.join(exe_name);

        assert!(is_stale_duplicate("taromesh-daemon", &exe, &spec));
        assert!(is_stale_duplicate("taromesh-daemon-00000000", &exe, &spec));
        // 自己不算。
        assert!(!is_stale_duplicate(&spec.name, &exe, &spec));
        // 别的实例（目录不同 → exe 不同）→ 保留，多实例互不影响。
        assert!(!is_stale_duplicate(
            "taromesh-daemon-4e892aca",
            &other_exe,
            &spec
        ));
        // 非本家族的名字（别人的服务恰好同路径也不动）。
        assert!(!is_stale_duplicate("someone-else", &exe, &spec));
    }

    /// 启动命令行里取可执行路径：引号、参数都要剥干净。
    #[test]
    fn command_binary_strips_quotes_and_arguments() {
        assert_eq!(
            command_binary(r#""C:\x\client.exe" --config "y.ini""#),
            PathBuf::from(r"C:\x\client.exe")
        );
        assert_eq!(
            command_binary("/usr/bin/client --config /y.ini"),
            PathBuf::from("/usr/bin/client")
        );
        assert_eq!(command_binary("   "), PathBuf::from(""));
    }
}
