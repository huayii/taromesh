//! Windows 服务运行模式：让守护进程能被服务控制管理器（SCM）拉起。

use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};

/// 服务名基名（与安装端 `service::SERVICE_NAME` 一致）。
pub const SERVICE_NAME: &str = "taromesh-daemon";

/// 当前进程对应的服务名（dispatcher 连上后由 service_main 读取）。
static ACTIVE_NAME: Mutex<String> = Mutex::new(String::new());

/// 拉起一个**独立**的小帮手：等 2 秒后 `sc start <服务名>`，最多重试 5 次。
pub fn spawn_restart_helper() {
    use std::os::windows::process::CommandExt;
    let name = active_name();
    // 2 秒后再试：先让本进程退出、SCM 清掉运行态。
    let script = format!(
        "timeout /t 2 /nobreak >nul & for /L %i in (1,1,5) do @(sc start \"{name}\" >nul 2>&1 & timeout /t 2 /nobreak >nul)"
    );
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let result = std::process::Command::new("cmd.exe")
        .arg("/C")
        .arg(script)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match result {
        Ok(child) => service_log(&format!(
            "已拉起重启帮手（pid={}，目标服务 {name}）",
            child.id()
        )),
        Err(error) => service_log(&format!("拉起重启帮手失败: {error}")),
    }
}

/// 日志文件句柄（进程内共享一份，panic 钩子与服务逻辑写同一个文件）。
static LOG_FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

fn log_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    Some(dir.join("service-daemon.log"))
}

/// 服务模式专用日志：带时间戳追加到 `<exe目录>/service-daemon.log`。
pub fn service_log(text: &str) {
    let Some(path) = log_path() else { return };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let line = format!("[{stamp}] {text}\n");
    // 复用共享句柄（没开过就开一次）；写失败则退回单次追加。
    let mut guard = LOG_FILE.lock().ok();
    if let Some(guard) = guard.as_mut() {
        if guard.is_none() {
            **guard = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .ok();
        }
        if let Some(file) = guard.as_mut() {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
            return;
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// 安装 panic 钩子：服务上下文里 panic 走 FFI 边界会直接 abort，
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        service_log(&format!(
            "panic: {info}\nbacktrace:\n{}",
            std::backtrace::Backtrace::force_capture()
        ));
        default(info);
    }));
}

/// 当前进程对应的服务名（service_main 里注册控制处理器用）。
fn active_name() -> String {
    ACTIVE_NAME
        .lock()
        .map(|name| name.clone())
        .unwrap_or_else(|_| SERVICE_NAME.to_owned())
}

/// 候选服务名：与 service-installer **完全相同**的推导规则，按优先级排列。
fn candidates() -> Vec<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = args
        .iter()
        .position(|arg| arg == "--config")
        .and_then(|index| args.get(index + 1).cloned())
        .map(PathBuf::from)
        .or_else(|| {
            // 安装器的发现规则：服务目录（exe 所在目录）的上一级。
            let exe = std::env::current_exe().ok()?;
            let config = exe.parent()?.parent()?.join(appconfig::CONFIG_FILE_NAME);
            config.exists().then_some(config)
        });
    names_for_config(config.as_deref())
}

/// 配置路径 → 候选服务名（与 service-installer 同规则；纯函数便于单测）。
fn names_for_config(config: Option<&std::path::Path>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    if let Some(path) = config {
        let instance = appconfig::instance_id(path);
        if !instance.is_empty() {
            let mut name = format!("{SERVICE_NAME}-{instance}");
            if let Ok(config) = appconfig::Config::load(path) {
                let custom = config.service.service_name.trim();
                if !custom.is_empty() {
                    name = custom.to_owned();
                }
            }
            names.push(name);
        }
    }
    if !names.iter().any(|name| name == SERVICE_NAME) {
        names.push(SERVICE_NAME.to_owned());
    }
    names
}

windows_service::define_windows_service!(ffi_service_main, service_main);

/// 尝试以 Windows 服务方式运行。
pub fn try_run_as_service() -> bool {
    let candidates = candidates();
    for name in &candidates {
        service_log(&format!("dispatcher 尝试候选服务名: {name}"));
        // 先写名再调 start：service_main 在 start 阻塞期间由 SCM 拉起，
        if let Ok(mut active) = ACTIVE_NAME.lock() {
            *active = name.clone();
        }
        match windows_service::service_dispatcher::start(name, ffi_service_main) {
            Ok(()) => {
                // start 阻塞到服务结束才返回：能走到这里说明服务已正常退出。
                service_log(&format!("dispatcher 正常退出: {name}"));
                return true;
            }
            Err(error) => {
                service_log(&format!("dispatcher 拒绝候选 {name}: {error}"));
            }
        }
    }
    service_log("全部候选名均非服务上下文，按普通进程启动");
    false
}

/// 服务主体：注册控制处理器 → 跑守护逻辑 → 收到停止指令就收尾。
fn service_main(_arguments: Vec<OsString>) {
    let name = active_name();
    service_log(&format!("service_main 启动: name={name}"));

    // 工作目录 = 可执行文件所在目录（绿色包：库文件跟着走）。
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
    {
        if let Err(error) = std::env::set_current_dir(&dir) {
            service_log(&format!("切换到可执行文件目录失败: {error}"));
        }
    }
    // 守护逻辑（run_daemon）的完整 tracing 也双写进同一个诊断文件：
    if let Some(path) = log_path() {
        std::env::set_var("TAROMESH_LOG_FILE", &path);
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            service_log(&format!("服务运行时创建失败: {error}"));
            return;
        }
    };
    runtime.block_on(async {
        // 停止信号：控制处理器是 `FnMut`（可能被调用多次），所以用
        let stop = Arc::new(Notify::new());
        let handler_stop = Arc::clone(&stop);
        let handler = move |control| {
            service_log(&format!("收到控制指令: {control:?}"));
            match control {
                ServiceControl::Stop | ServiceControl::Shutdown => {
                    handler_stop.notify_waiters();
                    ServiceControlHandlerResult::NoError
                }
                ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
                _ => ServiceControlHandlerResult::NotImplemented,
            }
        };
        // 注册用的名字必须等于真实服务名：错名注册失败会静默退化成
        let status_handle = match service_control_handler::register(&name, handler) {
            Ok(handle) => handle,
            Err(error) => {
                service_log(&format!("控制处理器注册失败（name={name}）: {error}"));
                return;
            }
        };
        let running = ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Running,
            controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Default::default(),
            process_id: None,
        };
        if let Err(error) = status_handle.set_service_status(running) {
            service_log(&format!("上报 Running 失败: {error}"));
        } else {
            service_log("状态: Running（SCM 已确认服务进入运行态）");
        }

        // 守护逻辑跑到结束，或收到停止指令。
        let cli_args: Vec<String> = std::env::args().skip(1).collect();
        let outcome = tokio::select! {
            result = crate::daemon::run_daemon(crate::daemon::is_clientd_binary(), &cli_args) => result,
            _ = stop.notified() => Ok(()),
        };
        match &outcome {
            Ok(()) => service_log("守护逻辑正常结束（或收到停止指令）"),
            Err(error) => service_log(&format!("守护逻辑退出异常: {error:#}")),
        }

        // GUI 请求重启：**不上报 Stopped**。SCM 看到进程异常终止才会执行
        if crate::daemon::restart_requested() {
            service_log("按请求重启：不上报 Stopped，拉起 sc start 帮手后硬退出");
            spawn_restart_helper();
            std::process::exit(1);
        }

        let stopped = ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: ServiceState::Stopped,
            controls_accepted: ServiceControlAccept::empty(),
            exit_code: match &outcome {
                Ok(()) => ServiceExitCode::Win32(0),
                Err(_) => ServiceExitCode::ServiceSpecific(1),
            },
            checkpoint: 0,
            wait_hint: Default::default(),
            process_id: None,
        };
        if let Err(error) = status_handle.set_service_status(stopped) {
            service_log(&format!("上报 Stopped 失败: {error}"));
        } else {
            service_log("状态: Stopped");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str, content: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("taromesh-svc-test-{name}.ini"));
        std::fs::write(&path, content).unwrap();
        path
    }

    /// 无配置 → 只有基名（老式无后缀安装仍能被 dispatcher 认领）。
    #[test]
    fn no_config_falls_back_to_base_name() {
        assert_eq!(names_for_config(None), vec![SERVICE_NAME.to_owned()]);
    }

    /// 有配置 → 实例 hash 派生名在前（当前安装都是这种），基名兜底在后。
    #[test]
    fn config_derives_instance_name_with_base_fallback() {
        let path = temp_config("plain", "[Service]\n");
        let names = names_for_config(Some(&path));
        assert_eq!(names.len(), 2, "候选应为 [实例名, 基名]：{names:?}");
        assert!(
            names[0].starts_with(&format!("{SERVICE_NAME}-")),
            "{names:?}"
        );
        assert_ne!(names[0], SERVICE_NAME);
        assert_eq!(names[1], SERVICE_NAME);
    }

    /// 配置 `[Service] name` 覆盖 → 覆盖名优先（安装器同样规则）。
    #[test]
    fn configured_service_name_overrides_instance_name() {
        let path = temp_config("custom", "[Service]\nname=taromesh-custom\n");
        let names = names_for_config(Some(&path));
        assert_eq!(names[0], "taromesh-custom");
        assert_eq!(names[1], SERVICE_NAME);
    }
}
