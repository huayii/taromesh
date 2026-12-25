//! Windows Session 0 -> interactive user session worker launch.

use std::net::SocketAddr;

use anyhow::Result;

#[cfg(windows)]
pub async fn spawn(config: &crate::rdp::worker::WorkerConfig) -> Result<(SocketAddr, u32)> {
    let pid = spawn_process(config)?;
    let address = super::worker::worker_addr(config.port);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    loop {
        if tokio::net::TcpStream::connect(address).await.is_ok() {
            return Ok((address, pid));
        }
        if std::time::Instant::now() >= deadline {
            let _ = kill(pid);
            anyhow::bail!("用户会话 Worker 未在 12 秒内就绪");
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

#[cfg(windows)]
fn spawn_process(config: &crate::rdp::worker::WorkerConfig) -> Result<u32> {
    use std::{mem::size_of, ptr};

    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{
            DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenLinkedToken,
            TokenPrimary, TOKEN_ALL_ACCESS, TOKEN_LINKED_TOKEN,
        },
        System::{
            RemoteDesktop::{
                ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
            },
            Threading::{
                CreateProcessAsUserW, GetCurrentProcessId, CREATE_NO_WINDOW, PROCESS_INFORMATION,
                STARTUPINFOW,
            },
        },
    };

    let active_session = unsafe { WTSGetActiveConsoleSessionId() };
    if active_session == u32::MAX {
        anyhow::bail!("没有活动的控制台用户会话");
    }
    let mut current_session = 0u32;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut current_session) } == 0 {
        anyhow::bail!("读取当前进程 Session 失败");
    }
    if current_session == active_session {
        anyhow::bail!("当前已在交互式会话，无需 Worker");
    }

    let mut user_token: HANDLE = ptr::null_mut();
    if unsafe { WTSQueryUserToken(active_session, &mut user_token) } == 0 {
        anyhow::bail!(
            "WTSQueryUserToken 失败（需要 SYSTEM 权限；请以 Windows 服务方式运行，或在交互式会话启动客户端）"
        );
    }
    let mut primary_token: HANDLE = ptr::null_mut();
    let duplicated = unsafe {
        DuplicateTokenEx(
            user_token,
            TOKEN_ALL_ACCESS,
            ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_token,
        )
    };
    unsafe { CloseHandle(user_token) };
    if duplicated == 0 {
        anyhow::bail!("DuplicateTokenEx 失败");
    }
    // WTSQueryUserToken 返回管理员账户被 UAC 过滤的 Medium 令牌。Medium 进程
    // 的 SendInput 会被 Windows UIPI 静默丢弃：当前台窗口以管理员运行（High
    // 完整性）时，远端只能看画面、鼠标键盘全无反应。改用它关联的 High 令牌
    // 启动用户会话 Worker（控制端本来就是 SYSTEM 服务，不降低安全性）；
    // 标准用户没有 High 关联令牌时退回原令牌（其前台程序本来也是 Medium）。
    let mut launch_token: HANDLE = primary_token;
    let primary_rid = token_integrity_rid(primary_token);
    if primary_rid.is_some_and(|rid| rid < 0x3000) {
        let mut linked: TOKEN_LINKED_TOKEN = unsafe { std::mem::zeroed() };
        let mut linked_len = 0u32;
        let got_linked = unsafe {
            GetTokenInformation(
                primary_token,
                TokenLinkedToken,
                &mut linked as *mut TOKEN_LINKED_TOKEN as *mut std::ffi::c_void,
                size_of::<TOKEN_LINKED_TOKEN>() as u32,
                &mut linked_len,
            )
        } != 0;
        if got_linked && !linked.LinkedToken.is_null() {
            if should_prefer_linked_token(
                primary_rid.unwrap_or(0x2000),
                token_integrity_rid(linked.LinkedToken).unwrap_or(0),
            ) {
                let mut elevated: HANDLE = ptr::null_mut();
                let duplicated_elevated = unsafe {
                    DuplicateTokenEx(
                        linked.LinkedToken,
                        TOKEN_ALL_ACCESS,
                        ptr::null(),
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut elevated,
                    )
                };
                if duplicated_elevated != 0 {
                    launch_token = elevated;
                }
            }
            unsafe { CloseHandle(linked.LinkedToken) };
        }
    }

    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let password = B64.encode(config.password.as_bytes());
    let shared_dir = B64.encode(config.shared_dir.to_string_lossy().as_bytes());
    let ffmpeg_path = B64.encode(config.ffmpeg_path.as_bytes());
    let audio_device = B64.encode(config.audio_device.as_bytes());
    let command = format!(
        "\"{exe}\" --rdp-worker --port {} --password-b64 {} --shared-dir-b64 {} --fps {} --quality {} --max-width {} --bitrate {} --codec {} --ffmpeg-path-b64 {} --ffmpeg-encoder {} --vaapi-device {} --audio-enabled {} --audio-device-b64 {}",
        config.port, password, shared_dir, config.fps, config.quality, config.max_width, config.bitrate_kbps, config.codec,
        ffmpeg_path, config.ffmpeg_encoder, config.vaapi_device,
        u8::from(config.audio_enabled), audio_device
    );
    let mut command_wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let desktop: Vec<u16> = "winsta0\\default"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = size_of::<STARTUPINFOW>() as u32;
    startup.lpDesktop = desktop.as_ptr() as *mut u16;
    let mut process = PROCESS_INFORMATION::default();
    let started = unsafe {
        CreateProcessAsUserW(
            launch_token,
            ptr::null(),
            command_wide.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &startup,
            &mut process,
        )
    };
    let pid = process.dwProcessId;
    unsafe {
        if launch_token != primary_token {
            CloseHandle(launch_token);
        }
        CloseHandle(primary_token);
        if !process.hProcess.is_null() {
            CloseHandle(process.hProcess);
        }
        if !process.hThread.is_null() {
            CloseHandle(process.hThread);
        }
    }
    if started == 0 {
        anyhow::bail!("CreateProcessAsUserW 启动用户会话 Worker 失败");
    }
    Ok(pid)
}

/// UIPI 修复的令牌选择：仅当主令牌低于 High 且关联令牌达到 High 时才提升；
/// High/System 主令牌绝不降级。
#[cfg_attr(not(windows), allow(dead_code))]
fn should_prefer_linked_token(primary_rid: u32, linked_rid: u32) -> bool {
    primary_rid < 0x3000 && linked_rid >= 0x3000
}

/// 读取令牌完整性级别 RID（Medium = 0x2000，High = 0x3000），失败返回 None。
#[cfg(windows)]
fn token_integrity_rid(token: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
        TOKEN_MANDATORY_LABEL,
    };

    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        return None;
    }
    let words = (needed as usize + std::mem::size_of::<usize>() - 1) / std::mem::size_of::<usize>();
    let mut buffer = vec![0usize; words];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buffer.as_mut_ptr() as *mut std::ffi::c_void,
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let label = unsafe { &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    if label.Label.Sid.is_null() {
        return None;
    }
    unsafe {
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(label.Label.Sid, u32::from(count - 1)))
    }
}

/// Terminate a worker process. Best effort: the monitor drops all references
#[cfg(windows)]
pub fn kill(pid: u32) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE},
    };
    if pid == 0 {
        return;
    }
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if !handle.is_null() {
        unsafe {
            TerminateProcess(handle, 0);
            CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
pub async fn spawn(_config: &crate::rdp::worker::WorkerConfig) -> Result<(SocketAddr, u32)> {
    anyhow::bail!("Session Worker 仅支持 Windows")
}

#[cfg(not(windows))]
pub fn kill(_pid: u32) {}

/// 把 Worker 启动失败翻译成可执行的处置提示。
///
/// Session 0 里直接以管理员（非 SYSTEM）启动客户端时，`WTSQueryUserToken`
/// 必然被拒绝；此前只在 debug 级别打一行原文，用户看到的现象是控制端
/// 握手超时，完全不知道要改用服务方式。这里按错误归类给出明确指引，
/// 由 `monitor` 在错误变化时以 WARN 输出（不刷屏、不涉及数据面）。
pub fn spawn_failure_hint(error: &str) -> &'static str {
    if error.contains("WTSQueryUserToken") || error.contains("SYSTEM") {
        "远程桌面被控端运行在 Session 0 且没有 SYSTEM 权限：请以 Windows 服务方式运行客户端，或在已登录的交互式桌面中启动"
    } else if error.contains("没有活动的控制台用户会话") {
        "当前没有已登录的交互式桌面会话：远程桌面被控端暂不可用，登录桌面后再连接"
    } else if error.contains("当前已在交互式会话") {
        "当前进程已在交互式会话，直接采集即可（不应再拉 Worker）"
    } else {
        "远程桌面用户会话 Worker 启动失败：检查服务是否以 LocalSystem 运行，以及桌面会话是否已登录"
    }
}

/// Pick a loopback port for the worker listener.
pub fn pick_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

/// True when the daemon is in a different Windows session than the active
pub fn needed() -> bool {
    #[cfg(windows)]
    {
        session_ids().is_some_and(|(current, active)| current != active)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Keep monitoring while the daemon can need a worker:
pub fn should_monitor() -> bool {
    #[cfg(windows)]
    {
        session_ids().is_some_and(|(current, active)| current == 0 || current != active)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn session_ids() -> Option<(u32, u32)> {
    use windows_sys::Win32::System::{
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
        Threading::GetCurrentProcessId,
    };
    let active = unsafe { WTSGetActiveConsoleSessionId() };
    if active == u32::MAX {
        return None;
    }
    let mut current = 0u32;
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut current) } == 0 {
        return None;
    }
    Some((current, active))
}

/// Re-spawn the user-session worker when a controller is connected, and kill
#[cfg(windows)]
pub async fn monitor(
    upstream: std::sync::Arc<std::sync::RwLock<Option<SocketAddr>>>,
    mut config: crate::rdp::worker::WorkerConfig,
    password: std::sync::Arc<std::sync::RwLock<String>>,
    demand: std::sync::Arc<rdp::host::WorkerDemand>,
) {
    let mut pid: Option<u32> = None;
    // 同一失败原因只告警一次：monitor 每秒重试，逐条 WARN 会把日志刷爆。
    let mut last_spawn_error: Option<String> = None;
    const IDLE: std::time::Duration = std::time::Duration::from_secs(30);
    loop {
        // Password changed: the worker process owns a copy of the old value,
        if demand
            .restart
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            if let Some(child_pid) = pid.take() {
                tracing::info!(pid = child_pid, "远程桌面密码已更新，重启用户会话 Worker");
                kill(child_pid);
            }
            *upstream
                .write()
                .unwrap_or_else(|poison| poison.into_inner()) = None;
        }
        let current = *upstream.read().unwrap_or_else(|poison| poison.into_inner());
        // 进程还在、端口仍被占用（僵尸 Worker）时 TCP 也能连上，必须探活；
        // 否则 monitor 认为"健康"而不再拉起，客户端每次连都收到 EOF。
        let healthy = match current {
            Some(address) => rdp::host::WorkerDemand::probe(address).await,
            None => false,
        };
        if !healthy {
            *upstream
                .write()
                .unwrap_or_else(|poison| poison.into_inner()) = None;
            pid = None;
        }
        let wanted = demand.demand.load(std::sync::atomic::Ordering::Relaxed);
        if wanted && !healthy && should_monitor() {
            match pick_port() {
                Ok(port) => {
                    config.port = port;
                    config.password = password
                        .read()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .clone();
                    match spawn(&config).await {
                        Ok((address, child_pid)) => {
                            *upstream
                                .write()
                                .unwrap_or_else(|poison| poison.into_inner()) = Some(address);
                            pid = Some(child_pid);
                            last_spawn_error = None;
                            tracing::info!(%address, %child_pid, "远程桌面用户会话 Worker 已就绪");
                        }
                        Err(error) => {
                            let message = error.to_string();
                            if last_spawn_error.as_deref() != Some(message.as_str()) {
                                tracing::warn!(
                                    %error,
                                    hint = spawn_failure_hint(&message),
                                    "无法启动远程桌面用户会话 Worker"
                                );
                                last_spawn_error = Some(message);
                            }
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "分配远程桌面 Worker 端口失败"),
            }
        }
        if !demand.is_active() {
            if let Some(idle) = demand.idle_for() {
                if idle >= IDLE {
                    demand
                        .demand
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                    if let Some(child_pid) = pid.take() {
                        tracing::info!(pid = child_pid, "远程桌面 Worker 空闲，回收进程与内存");
                        kill(child_pid);
                    }
                    *upstream
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner()) = None;
                }
            }
        }
        if !wanted && !demand.is_active() && pid.is_none() {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}

#[cfg(not(windows))]
pub async fn monitor(
    _upstream: std::sync::Arc<std::sync::RwLock<Option<SocketAddr>>>,
    _config: crate::rdp::worker::WorkerConfig,
    _password: std::sync::Arc<std::sync::RwLock<String>>,
    _demand: std::sync::Arc<rdp::host::WorkerDemand>,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_port_returns_loopback_port() {
        let port = pick_port().expect("port");
        assert!(port > 0);
    }

    /// 回归：Session 0 非 SYSTEM 启动时，必须给出"改用服务/交互式会话"的
    /// 明确提示，而不是静默等待到控制端握手超时。
    #[test]
    fn spawn_failure_hint_classifies_privilege_and_session_errors() {
        let privilege = spawn_failure_hint(
            "WTSQueryUserToken 失败（需要 SYSTEM 权限；请以 Windows 服务方式运行，或在交互式会话启动客户端）",
        );
        assert!(privilege.contains("Windows 服务"), "hint={privilege}");

        let no_session = spawn_failure_hint("没有活动的控制台用户会话");
        assert!(no_session.contains("登录"), "hint={no_session}");

        let other = spawn_failure_hint("CreateProcessAsUserW 启动用户会话 Worker 失败");
        assert!(other.contains("LocalSystem"), "hint={other}");
    }

    /// 回归：Medium Worker 的 SendInput 会被 UIPI 丢弃，必须改用管理员账户
    /// 关联的 High 令牌；但 High/System 主令牌不能被反向降级成 Medium。
    #[test]
    fn elevates_worker_only_from_medium_to_high() {
        assert!(should_prefer_linked_token(0x2000, 0x3000));
        assert!(should_prefer_linked_token(0x2000, 0x4000));
        assert!(!should_prefer_linked_token(0x3000, 0x2000));
        assert!(!should_prefer_linked_token(0x3000, 0x3000));
        assert!(!should_prefer_linked_token(0x1000, 0x2000));
        assert!(!should_prefer_linked_token(0x2000, 0x2000));
    }
}
