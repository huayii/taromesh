//! TaroMesh 桌面 GUI（Tauri v2 后端）。

use std::path::{Path, PathBuf};

use ipc::{IpcClient, IpcCommand};
use tauri::{Emitter, Manager, State};

mod ne;
#[cfg(target_os = "macos")]
mod ne_bridge;
mod transfers;

/// 托管中的 IPC 客户端。
struct IpcState {
    client: IpcClient,
}

/// 新窗口路由：label -> (kind, session id)。
#[derive(Default)]
struct WindowRoutes(std::sync::Mutex<std::collections::HashMap<String, (String, String)>>);

/// 前端调用：把一条 IPC 命令发给守护进程。
#[tauri::command]
async fn ipc_call(state: State<'_, IpcState>, command: String) -> Result<String, String> {
    let parsed: IpcCommand =
        serde_json::from_str(&command).map_err(|error| format!("命令格式非法: {error}"))?;
    let payload = state.client.call(parsed).await?;
    serde_json::to_string(&payload).map_err(|error| format!("应答序列化失败: {error}"))
}

/// 前端调用：当前是否已连上守护进程。
#[tauri::command]
async fn ipc_connected(state: State<'_, IpcState>) -> Result<bool, String> {
    Ok(state.client.is_connected().await)
}

/// 前端调用：用系统默认浏览器打开发布服务的访问地址。
#[tauri::command]
async fn open_external_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let target = url.trim();
    if !(target.starts_with("http://") || target.starts_with("https://")) {
        return Err("只允许打开 http/https 链接".to_owned());
    }
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(target, None::<&str>)
        .map_err(|error| format!("打开浏览器失败: {error}"))
}

/// 前端调用：服务目录（绿色包里 `service` 子目录的绝对路径）。
#[tauri::command]
fn service_dir() -> String {
    // NE 模式没有“服务目录”，用 App Group 数据目录（GUI/NE 共用）代替，
    runtime_dir().to_string_lossy().into_owned()
}

/// 前端调用：读取配置文件（`config.ini`）——绿色包的真源。
#[tauri::command]
fn app_config() -> Result<String, String> {
    let path = config_path();
    let config = match path.as_ref() {
        Some(path) => appconfig::Config::load(path).map_err(|error| format!("{error:#}"))?,
        None => appconfig::Config::default(),
    };
    let instance = path
        .as_ref()
        .map(|path| appconfig::instance_id(path))
        .unwrap_or_default();
    let payload = serde_json::json!({
        // NE 内嵌构建：前端不再提示“安装系统服务”，改为等待网络扩展。
        "ne_mode": ne_mode(),
        "mode": config.service.mode.as_str(),
        "node_id": config.gui.node_id,
        "loglevel": config.gui.loglevel,
        "page_size": config.gui.page_size,
        "signal": config.service.signal,
        // 自动更新入口（环境变量 > 配置 > 官方默认；测试环境可改成任意地址）。
        "auto_update_url": appconfig::resolve_update_base_url(
            std::env::var("TAROMESH_AUTO_UPDATE").ok().as_deref(),
            &config.service.auto_update_url,
        ),
        // 官方网站地址（左上角/关于页图标与下载客户端链接跳转用）。
        "website_url": appconfig::resolve_website_url(
            std::env::var("TAROMESH_WEBSITE_URL").ok().as_deref(),
            &config.service.website_url,
        ),
        // 空 = 三级 SaaS；非空 = 二级私有化/独立部署（不显示会员/VIP 标识）。
        "control_server_url": config.service.control_server_url,
        "user_token": config.service.user_token,
        "relay_servers": config.service.relay_servers,
        "service_loglevel": config.service.loglevel,
        "database": config.service.database,
        "bandwidth_interval": config.service.bandwidth_interval,
        "server": {
            "ipv4": config.server.ipv4,
            "ipv6": config.server.ipv6,
            "domain": config.server.domain,
            "port_begin": config.server.port_begin,
            "port_end": config.server.port_end,
        },
        "http": {
            "enabled": config.http.enabled,
            "http_listen": config.http.http_listen,
            "https_listen": config.http.https_listen,
            "base_domain": config.http.base_domain,
            "cert_mode": config.http.cert_mode,
            "cert_file": config.http.cert_file,
            "key_file": config.http.key_file,
            "turn_sni": config.http.turn_sni,
            "acme_email": config.http.acme_email,
            "acme_extra_domains": config.http.acme_extra_domains,
            "acme_ca": config.http.acme_ca,
            "dns_provider": config.http.dns_provider,
            "dnspod_secret_id": config.http.dnspod_secret_id,
            "dnspod_secret_key": config.http.dnspod_secret_key,
            "acme_cert_dir": config.http.acme_cert_dir,
        },
        "turn": {
            "enabled": config.turn.enabled,
            "udp_listen": config.turn.udp_listen,
            "tcp_listen": config.turn.tcp_listen,
            "internal_tcp_listen": config.turn.internal_tcp_listen,
            "external_ip": config.turn.external_ip,
            "realm": config.turn.realm,
            "username": config.turn.username,
            "password": config.turn.password,
            "static_auth_secret": config.turn.static_auth_secret,
            "relay_port_begin": config.turn.relay_port_begin,
            "relay_port_end": config.turn.relay_port_end,
        },
        "wireguard": {
            "enabled": config.wireguard.enabled,
            "backend": config.wireguard.backend,
            "mtu": config.wireguard.mtu,
            "iface": config.wireguard.iface,
        },
        "publish": {
            "enabled": config.publish.enabled,
            "show_advanced_protocols": config.publish.show_advanced_protocols,
        },
        "traffic": {
            "enabled": config.traffic_enabled(),
        },
        "rdp": {
            "enabled": config.rdp.enabled,
            "password": config.rdp.password,
            "port": config.rdp.port,
            "shared_dir": config.rdp.shared_dir,
            "fps": config.rdp.fps,
            "quality": config.rdp.quality,
            "max_width": config.rdp.max_width,
            "codec": config.rdp.codec,
            "ffmpeg_path": config.rdp.ffmpeg_path,
            "ffmpeg_encoder": config.rdp.ffmpeg_encoder,
            "vaapi_device": config.rdp.vaapi_device,
            "audio_enabled": config.rdp.audio_enabled,
            "audio_device": config.rdp.audio_device,
            "disable_hardware_rendering": config.rdp.disable_hardware_rendering,
            "video_mode": config.rdp.video_mode,
        },
        "instance": instance,
        "config_path": path.as_ref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default(),
        "exists": path.is_some(),
    });
    Ok(payload.to_string())
}

/// 前端调用：把用户 Token 写进配置文件（`[Service] user_token`）。
#[tauri::command]
fn save_user_token(token: String) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    // appconfig 会识别并沿用原文件编码（UTF-8 BOM / UTF-16 / GBK）与换行，
    appconfig::update_file_value(&path, "Service", "user_token", token.trim())
        .map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存二级私有化控制面地址（`[Service] control_server_url`）。
#[tauri::command]
fn save_control_server(url: String) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    let value = url.trim();
    // 只接受 http(s)/ws(s) 或裸 host:port；拒绝带路径/查询串的输入，避免
    if !value.is_empty() {
        let rest = value
            .strip_prefix("https://")
            .or_else(|| value.strip_prefix("http://"))
            .or_else(|| value.strip_prefix("wss://"))
            .or_else(|| value.strip_prefix("ws://"))
            .unwrap_or(value);
        if rest.is_empty()
            || rest.contains('/')
            || rest.contains('?')
            || rest.contains('#')
            || rest.chars().any(char::is_whitespace)
        {
            return Err("服务器地址格式应为 https://host:端口（不能带路径/查询串）".to_owned());
        }
    }
    appconfig::update_file_value(&path, "Service", "control_server_url", value)
        .map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存自定义中继列表（`[Service] relay_servers`）。
#[tauri::command]
fn save_relay_servers(relay_servers: String) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    // INI 的值必须在一行：界面允许用户换行输入，保存时压成 `;` 分隔。
    let normalized = relay_servers
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(";");
    appconfig::update_file_value(&path, "Service", "relay_servers", &normalized)
        .map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存 clientd 的 `[Http]` / `[Turn]` 段。
#[tauri::command]
fn save_http_turn_config(
    http: String,
    turn: String,
    server_domain: Option<String>,
) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    let http: serde_json::Value =
        serde_json::from_str(&http).map_err(|error| format!("HTTP 配置格式非法: {error}"))?;
    let turn: serde_json::Value =
        serde_json::from_str(&turn).map_err(|error| format!("TURN 配置格式非法: {error}"))?;

    fn text(value: &serde_json::Value, key: &str) -> String {
        value
            .get(key)
            .and_then(|item| item.as_str())
            .unwrap_or_default()
            .trim()
            .to_owned()
    }
    fn number(value: &serde_json::Value, key: &str, fallback: u16) -> String {
        value
            .get(key)
            .and_then(|item| item.as_u64())
            .map(|item| item.clamp(1, u16::MAX as u64).to_string())
            .unwrap_or_else(|| fallback.to_string())
    }
    fn flag(value: &serde_json::Value, key: &str) -> String {
        if value
            .get(key)
            .and_then(|item| item.as_bool())
            .unwrap_or(false)
        {
            "1".to_owned()
        } else {
            "0".to_owned()
        }
    }

    let mut values: Vec<(String, String, String)> = vec![
        ("Http".into(), "enabled".into(), flag(&http, "enabled")),
        (
            "Http".into(),
            "http_listen".into(),
            text(&http, "http_listen"),
        ),
        (
            "Http".into(),
            "https_listen".into(),
            text(&http, "https_listen"),
        ),
        (
            "Http".into(),
            "base_domain".into(),
            text(&http, "base_domain"),
        ),
        ("Http".into(), "cert_mode".into(), text(&http, "cert_mode")),
        ("Http".into(), "cert_file".into(), text(&http, "cert_file")),
        ("Http".into(), "key_file".into(), text(&http, "key_file")),
        ("Http".into(), "turn_sni".into(), text(&http, "turn_sni")),
        (
            "Http".into(),
            "acme_email".into(),
            text(&http, "acme_email"),
        ),
        (
            "Http".into(),
            "acme_extra_domains".into(),
            text(&http, "acme_extra_domains"),
        ),
        ("Http".into(), "acme_ca".into(), text(&http, "acme_ca")),
        (
            "Http".into(),
            "dns_provider".into(),
            text(&http, "dns_provider"),
        ),
        (
            "Http".into(),
            "dnspod_secret_id".into(),
            text(&http, "dnspod_secret_id"),
        ),
        (
            "Http".into(),
            "dnspod_secret_key".into(),
            text(&http, "dnspod_secret_key"),
        ),
        (
            "Http".into(),
            "acme_cert_dir".into(),
            text(&http, "acme_cert_dir"),
        ),
        ("Turn".into(), "enabled".into(), flag(&turn, "enabled")),
        (
            "Turn".into(),
            "udp_listen".into(),
            text(&turn, "udp_listen"),
        ),
        (
            "Turn".into(),
            "tcp_listen".into(),
            text(&turn, "tcp_listen"),
        ),
        (
            "Turn".into(),
            "internal_tcp_listen".into(),
            text(&turn, "internal_tcp_listen"),
        ),
        (
            "Turn".into(),
            "external_ip".into(),
            text(&turn, "external_ip"),
        ),
        ("Turn".into(), "realm".into(), text(&turn, "realm")),
        ("Turn".into(), "username".into(), text(&turn, "username")),
        ("Turn".into(), "password".into(), text(&turn, "password")),
        (
            "Turn".into(),
            "static_auth_secret".into(),
            text(&turn, "static_auth_secret"),
        ),
        (
            "Turn".into(),
            "relay_port_begin".into(),
            number(&turn, "relay_port_begin", 49152),
        ),
        (
            "Turn".into(),
            "relay_port_end".into(),
            number(&turn, "relay_port_end", 65535),
        ),
    ];
    // base_domain 改动时同步 `[Server] domain`（前端只在“本次改过”时传值）。
    if let Some(domain) = server_domain.as_deref() {
        values.push((
            "Server".into(),
            "domain".into(),
            domain.trim().trim_matches('.').to_owned(),
        ));
    }
    let refs: Vec<(&str, &str, &str)> = values
        .iter()
        .map(|(section, key, value)| (section.as_str(), key.as_str(), value.as_str()))
        .collect();
    appconfig::update_file_values(&path, &refs).map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存 `[Server]` 段（服务器节点的对外地址 / 域名 / 端口范围）。
#[tauri::command]
fn save_server_config(server: String) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    let value: serde_json::Value =
        serde_json::from_str(&server).map_err(|error| format!("服务器配置格式非法: {error}"))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|item| item.as_str())
            .unwrap_or_default()
            .trim()
            .trim_matches('.')
            .to_owned()
    };
    let port = |key: &str| {
        value
            .get(key)
            .and_then(|item| item.as_u64())
            .filter(|port| *port > 0 && *port <= u64::from(u16::MAX))
            .map(|port| port.to_string())
            .unwrap_or_default()
    };
    let domain = text("domain");
    let values = vec![
        ("Server", "ipv4", text("ipv4")),
        ("Server", "ipv6", text("ipv6")),
        ("Server", "domain", domain),
        ("Server", "port_begin", port("port_begin")),
        ("Server", "port_end", port("port_end")),
    ];
    let refs: Vec<(&str, &str, &str)> = values
        .iter()
        .map(|(section, key, value)| (*section, *key, value.as_str()))
        .collect();
    appconfig::update_file_values(&path, &refs).map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存三个核心功能模块的启用开关。
#[tauri::command]
fn save_feature_switches(
    wireguard_enabled: bool,
    rdp_enabled: bool,
    publish_enabled: bool,
    traffic_enabled: Option<bool>,
) -> Result<String, String> {
    appconfig::validate_core_features(wireguard_enabled, rdp_enabled, publish_enabled)
        .map_err(|error| format!("{error:#}"))?;
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    let mut values: Vec<(&str, &str, &str)> = vec![
        (
            "Wireguard",
            "enabled",
            if wireguard_enabled { "1" } else { "0" },
        ),
        ("Rdp", "enabled", if rdp_enabled { "1" } else { "0" }),
        (
            "Publish",
            "enabled",
            if publish_enabled { "1" } else { "0" },
        ),
    ];
    if let Some(enabled) = traffic_enabled {
        values.push(("Traffic", "enabled", if enabled { "1" } else { "0" }));
    }
    appconfig::update_file_values(&path, &values).map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：保存 `[Rdp]` 段（一次写入整份 config.ini）。
#[tauri::command]
fn save_rdp_config(rdp: String) -> Result<String, String> {
    let path = config_path().ok_or_else(|| "找不到配置文件（config.ini）".to_owned())?;
    let value: serde_json::Value =
        serde_json::from_str(&rdp).map_err(|error| format!("远程桌面配置格式非法: {error}"))?;
    // 远程桌面的启用开关也在这里落盘：先按“本次 RDP + 现有组网/内网穿透”
    let rdp_enabled = value
        .get("enabled")
        .and_then(|item| item.as_bool())
        .unwrap_or(false);
    let current = appconfig::Config::load(&path).map_err(|error| format!("{error:#}"))?;
    appconfig::validate_core_features(
        current.wireguard.enabled,
        rdp_enabled,
        current.publish.enabled,
    )
    .map_err(|error| format!("{error:#}"))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|item| item.as_str())
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    let number = |key: &str, fallback: u32| {
        value
            .get(key)
            .and_then(|item| item.as_u64())
            .map(|item| item.to_string())
            .unwrap_or_else(|| fallback.to_string())
    };
    let flag = |key: &str| {
        if value
            .get(key)
            .and_then(|item| item.as_bool())
            .unwrap_or(false)
        {
            "1".to_owned()
        } else {
            "0".to_owned()
        }
    };
    let entries = vec![
        ("enabled".to_owned(), flag("enabled")),
        ("password".to_owned(), text("password")),
        ("port".to_owned(), number("port", 0)),
        ("shared_dir".to_owned(), text("shared_dir")),
        (
            "fps".to_owned(),
            number("fps", 30)
                .parse::<u32>()
                .unwrap_or(30)
                .clamp(1, 60)
                .to_string(),
        ),
        (
            "quality".to_owned(),
            number("quality", 70)
                .parse::<u32>()
                .unwrap_or(70)
                .clamp(1, 100)
                .to_string(),
        ),
        ("max_width".to_owned(), number("max_width", 1280)),
        ("codec".to_owned(), text("codec")),
        ("ffmpeg_path".to_owned(), text("ffmpeg_path")),
        ("ffmpeg_encoder".to_owned(), text("ffmpeg_encoder")),
        ("vaapi_device".to_owned(), text("vaapi_device")),
        ("audio_enabled".to_owned(), flag("audio_enabled")),
        ("audio_device".to_owned(), text("audio_device")),
        (
            "disable_hardware_rendering".to_owned(),
            flag("disable_hardware_rendering"),
        ),
        (
            "video_mode".to_owned(),
            if text("video_mode") == "smooth" {
                "smooth".to_owned()
            } else {
                "clear".to_owned()
            },
        ),
    ];
    let refs = entries
        .iter()
        .map(|(key, value)| ("Rdp", key.as_str(), value.as_str()))
        .collect::<Vec<_>>();
    appconfig::update_file_values(&path, &refs).map_err(|error| format!("{error:#}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 前端调用：后台服务状态（不需提权）。
#[tauri::command]
async fn service_status() -> Result<String, String> {
    // NE 模式没有 launchd/systemd 服务：网络扩展就是“服务”。
    if ne_mode() {
        return Ok(serde_json::json!({
            "success": true,
            "state": "running",
            "running": true,
            "installed": true,
            "platform": "system-extension",
        })
        .to_string());
    }
    let installer = installer_path();
    let mut command = std::process::Command::new(&installer);
    command.arg("status").arg(service_dir_path());
    // 服务名按配置路径派生：安装程序布局下配置不在服务目录的上一级，
    // 不显式传 --config 会去查错误的实例名。
    if let Some(path) = config_path() {
        command.arg("--config").arg(path);
    }
    // 状态查询以普通用户运行；把日志目录指向可写的数据目录（安装布局下
    // 程序目录在 Program Files）。
    command.arg("--data-dir").arg(runtime_dir());
    // GUI 是窗口进程、没有控制台，直接 spawn 控制台 exe 会**每次弹出一个
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command
        .output()
        .map_err(|error| format!("执行安装器失败: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() { text } else { stderr });
    }
    Ok(text)
}

/// 选择并准备更新暂存目录：优先与原安装目录同级的 <name>.update（绿色包），
/// 不可写时回退到同卷的运行数据目录（安装程序布局）。
///
/// 返回的目录必须已存在且当前用户可写；updater 下载步骤不再需要提权。
fn prepare_update_stage(root: &Path, runtime: &Path) -> Result<PathBuf, String> {
    let parent = root.parent().ok_or_else(|| "绿色目录无父目录".to_owned())?;
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| "绿色目录无名称".to_owned())?;
    let mut candidates = vec![parent.join(format!("{name}.update"))];
    let fallback = runtime.join("update-stage");
    // 回退目录不能在 root 内：updater 会先把 root 改名备份，暂存目录若
    // 跟着被移走，第二步 rename(stage, root) 就找不到源目录。
    if !fallback.starts_with(root) && !candidates.contains(&fallback) {
        candidates.push(fallback);
    }
    let mut last_error = String::new();
    for stage in candidates {
        let _ = std::fs::remove_dir_all(&stage);
        if let Err(error) = std::fs::create_dir_all(&stage) {
            last_error = format!("{}: {error}", stage.display());
            continue;
        }
        // create_dir_all 对已存在但不可写的目录也返回 Ok；实际写一个探针文件确认。
        let probe = stage.join(format!(".write-test-{}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                return Ok(stage);
            }
            Err(error) => {
                last_error = format!("{}: {error}", stage.display());
                let _ = std::fs::remove_dir_all(&stage);
            }
        }
    }
    Err(format!("无法创建可写的更新暂存目录（{last_error}）"))
}

#[cfg(test)]
mod update_stage_tests {
    use super::prepare_update_stage;
    use std::path::PathBuf;

    fn temp_base(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "taromesh-update-stage-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    /// 回归：安装在 Program Files 时，<Program Files>\TaroMesh.update 不可写，
    /// 非提权下载必须回退到运行数据目录，否则自动更新在下载阶段就 Access denied。
    #[test]
    fn installed_layout_falls_back_to_runtime_dir_when_sibling_is_blocked() {
        let base = temp_base("installed");
        let root = base.join("ProgramFiles").join("TaroMesh");
        let runtime = base.join("ProgramData").join("TaroMesh");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        // 用同名文件占位，模拟父目录不可创建目录（比 ACL 跨平台/可重复）。
        std::fs::write(base.join("ProgramFiles").join("TaroMesh.update"), b"x").unwrap();
        let stage = prepare_update_stage(&root, &runtime).unwrap();
        assert_eq!(stage, runtime.join("update-stage"));
        assert!(stage.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 绿色包：优先与原目录同级的 <name>.update，绝不把 stage 放进 root 内。
    #[test]
    fn portable_layout_prefers_sibling_stage_outside_root() {
        let base = temp_base("portable");
        let root = base.join("green").join("TaroMesh");
        let runtime = root.join("service");
        std::fs::create_dir_all(&runtime).unwrap();
        let stage = prepare_update_stage(&root, &runtime).unwrap();
        assert_eq!(stage, root.parent().unwrap().join("TaroMesh.update"));
        assert!(!stage.starts_with(&root));
        assert!(stage.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// 更新结束后是否保留更新目录（`[Service] keep_update_files`，默认 false）。
fn keep_update_files() -> bool {
    config_path()
        .and_then(|path| appconfig::Config::load(&path).ok())
        .map(|config| config.service.keep_update_files)
        .unwrap_or(false)
}

/// 自动更新器可执行文件：绿色包**根目录**（与 client-gui 同级）。
fn updater_path() -> PathBuf {
    gui_dir().join(if cfg!(windows) {
        "taromesh-updater.exe"
    } else {
        "taromesh-updater"
    })
}

/// 前端调用：检查更新（无需提权）。直接返回 `taromesh-updater check --output json`。
#[tauri::command]
async fn update_check() -> Result<String, String> {
    let updater = updater_path();
    if !updater.exists() {
        return Ok(serde_json::json!({
            "update_available": false,
            "message": "缺少更新器（taromesh-updater），此包未启用自动更新",
        })
        .to_string());
    }
    let mut command = std::process::Command::new(&updater);
    command
        .arg("check")
        .arg("--root")
        .arg(gui_dir())
        .arg("--output")
        .arg("json");
    if let Some(config) = config_path() {
        command.arg("--config").arg(config);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let output = command
        .output()
        .map_err(|error| format!("执行更新器失败: {error}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if stderr.is_empty() { text } else { stderr });
    }
    Ok(text)
}

/// 前端调用：下载并应用更新（下载非提权，应用提权）。
#[tauri::command]
async fn update_apply() -> Result<String, String> {
    let updater = updater_path();
    if !updater.exists() {
        return Err(format!("缺少更新器: {}", updater.display()));
    }
    // Windows：优先交给管理员权限的常驻托盘完成下载+应用，不弹 UAC，
    // 也不会因普通用户无法写 Program Files 而失败。旧版托盘不支持该命令时
    // 回退到下面的兼容流程（下载到可写目录 + runas 提权应用）。
    #[cfg(windows)]
    {
        let instance = config_path()
            .map(|path| appconfig::instance_id(&path))
            .unwrap_or_default();
        let endpoint = ipc::tray_endpoint_for(&instance);
        match ipc::client::call_once(
            &endpoint,
            IpcCommand::ApplyUpdate,
            std::time::Duration::from_secs(900),
        )
        .await
        {
            Ok(_) => {
                return Ok("管理员托盘正在下载并安装更新，界面将自动重启…".to_owned());
            }
            Err(error) => {
                let text = error.to_string();
                if text.contains("下载更新失败")
                    || text.contains("缺少更新器")
                    || text.contains("创建更新暂存目录")
                    || text.contains("启动更新器下载失败")
                {
                    return Err(text);
                }
                // 旧托盘不认识 ApplyUpdate 或托盘未运行：继续走旧流程。
            }
        }
    }
    let root = gui_dir();
    // 安装到 Program Files / /opt 时普通用户不能写安装目录的父目录；
    // 必须回退到同卷且用户可写的运行数据目录（ProgramData\TaroMesh /
    // /var/lib/taromesh）暂存，再由提权后的 updater 原子替换。
    let stage = prepare_update_stage(&root, &runtime_dir())?;

    // 1) 下载并解压到暂存目录（无需提权）。
    let mut download = std::process::Command::new(&updater);
    download
        .arg("download")
        .arg("--root")
        .arg(&root)
        .arg("--stage")
        .arg(&stage);
    if let Some(config) = config_path() {
        download.arg("--config").arg(config);
    }
    download.current_dir(std::env::temp_dir());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        download.creation_flags(0x0800_0000);
    }
    let status = download
        .status()
        .map_err(|error| format!("执行更新器下载失败: {error}"))?;
    if !status.success() {
        if !keep_update_files() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        return Err("下载更新失败（详见服务日志）".to_owned());
    }

    // 2) 提权应用。优先用 stage 里的新更新器（Windows/Linux 绿色 zip 根目录
    // 自带），这样交换后运行中的 exe 属于新目录，旧目录备份可正常删除。
    let staged_updater = stage.join(if cfg!(windows) {
        "taromesh-updater.exe"
    } else {
        "taromesh-updater"
    });
    let apply_updater = if staged_updater.is_file() {
        staged_updater
    } else {
        updater.clone()
    };
    // 提权失败（如用户取消 UAC/polkit）时更新器还没接手
    if let Err(error) =
        run_updater_elevated(&apply_updater, &root, &stage, config_path().as_deref())
    {
        if !keep_update_files() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        return Err(error);
    }
    Ok("正在重启以完成更新".to_owned())
}

/// 提权运行 `taromesh-updater apply`（Windows UAC / Linux pkexec / macOS osascript）。
#[cfg(target_os = "macos")]
fn current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()?.to_str()? != "app" {
        return None;
    }
    Some(app.to_path_buf())
}

fn run_updater_elevated(
    updater: &Path,
    root: &Path,
    stage: &Path,
    config: Option<&Path>,
) -> Result<(), String> {
    let args = {
        let mut args = vec![
            "apply".to_owned(),
            "--root".to_owned(),
            root.to_string_lossy().into_owned(),
            "--stage".to_owned(),
            stage.to_string_lossy().into_owned(),
            "--relaunch-gui".to_owned(),
        ];
        if let Some(config) = config {
            args.push("--config".to_owned());
            args.push(config.to_string_lossy().into_owned());
        }
        #[cfg(target_os = "macos")]
        if let Some(app) = current_app_bundle() {
            args.push("--app".to_owned());
            args.push(app.to_string_lossy().into_owned());
        }
        args
    };
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |value: &str| -> Vec<u16> {
            std::ffi::OsStr::new(value)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let program = wide(&updater.to_string_lossy());
        let directory = wide(&std::env::temp_dir().to_string_lossy());
        // 路径参数各自加引号。
        let params = args
            .iter()
            .map(|arg| {
                if arg.contains(' ') {
                    format!("\"{arg}\"")
                } else {
                    arg.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let params = wide(&params);
        let verb = wide("runas");
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                program.as_ptr(),
                params.as_ptr(),
                directory.as_ptr(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) <= 32 {
            return Err(format!("提权启动更新器失败（错误码 {}）", result as isize));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let status = std::process::Command::new("pkexec")
            .arg(updater)
            .args(&args)
            .status()
            .map_err(|error| format!("调用 pkexec 失败: {error}"))?;
        if !status.success() {
            return Err(format!("更新器退出码 {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        let mut shell = quote(&updater.to_string_lossy());
        for arg in &args {
            shell.push(' ');
            shell.push_str(&quote(arg));
        }
        let escaped = shell.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("do shell script \"{escaped}\" with administrator privileges");
        let status = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .status()
            .map_err(|error| format!("调用 osascript 失败: {error}"))?;
        if !status.success() {
            return Err(format!("更新器退出码 {status}"));
        }
        Ok(())
    }
}

/// 前端调用：安装并启动后台服务（**需要提权**）。
#[tauri::command]
async fn install_service(force: Option<bool>) -> Result<String, String> {
    if ne_mode() {
        let _ = force;
        return Ok(serde_json::json!({
            "success": true,
            "message": "当前为网络扩展模式，无需安装后台服务",
        })
        .to_string());
    }
    let installer = installer_path();
    if !installer.exists() {
        return Err(format!(
            "绿色包里缺少服务安装器: {}（请用完整构建产物）",
            installer.display()
        ));
    }
    let dir = service_dir_path();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return Err(format!("创建服务目录失败: {error}"));
    }
    let daemon = daemon_path();
    if !daemon.exists() {
        return Err(format!(
            "服务目录里缺少守护进程: {}（请用完整构建产物）",
            daemon.display()
        ));
    }
    // 配置文件路径显式传给安装器：服务的工作目录可能被改过，靠"往上找"
    let mut extra: Vec<String> = Vec::new();
    if force.unwrap_or(false) {
        // 服务状态 Running 但 IPC 连不上（上一次重启卡在收尾的僵尸进程）：
        extra.push("--force".to_owned());
    }
    if let Some(path) = config_path() {
        extra.push("--config".to_owned());
        extra.push(path.to_string_lossy().into_owned());
    }
    // 运行数据目录：绿色包里就是 service/，安装程序布局下是配置旁边的
    // ProgramData 目录。显式传过去，守护进程才不会往 Program Files 写库。
    #[cfg(not(target_os = "macos"))]
    {
        extra.push("--data-dir".to_owned());
        extra.push(runtime_dir().to_string_lossy().into_owned());
    }
    // macOS：服务以 root 运行（组网要建 utun），但 HOME 必须是登录用户，
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            extra.push("--home".to_owned());
            extra.push(home);
        }
    }
    // 提权会弹系统的授权对话框并**阻塞**到用户回答（Windows 的 UAC 是
    tauri::async_runtime::spawn_blocking(move || {
        run_installer_elevated(&installer, &dir, "install", &extra)
    })
    .await
    .map_err(|error| format!("安装任务异常: {error}"))??;
    Ok(serde_json::json!({
        "success": true,
        "message": "服务安装请求已提交，守护进程将在数秒内就绪",
    })
    .to_string())
}

/// 前端调用：重启后台服务（改完 config.ini 后应用新配置）。
#[tauri::command]
async fn restart_daemon(state: State<'_, IpcState>) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    if ne_mode() {
        let config = config_path().ok_or_else(|| "找不到 NE 配置文件".to_owned())?;
        tauri::async_runtime::spawn_blocking(move || {
            // 先停隧道；内核/NE 释放 utun 后再用新配置拉起。
            let _ = ne_bridge::stop_tunnel(5_000);
            std::thread::sleep(std::time::Duration::from_millis(800));
            ne_bridge::start_tunnel(&config, 20_000)
        })
        .await
        .map_err(|error| format!("NE 重启任务异常: {error}"))??;
        return Ok(serde_json::json!({ "restarting": true, "via": "ne" }).to_string());
    }
    let instance = config_path()
        .map(|path| appconfig::instance_id(&path))
        .unwrap_or_default();
    let endpoint = ipc::tray_endpoint_for(&instance);
    match ipc::client::call_once(
        &endpoint,
        IpcCommand::Restart,
        std::time::Duration::from_secs(30),
    )
    .await
    {
        Ok(_) => Ok(serde_json::json!({ "restarting": true, "via": "tray" }).to_string()),
        Err(tray_error) => {
            // 托盘没起（旧安装/被手动结束）时不能让用户一直等：守护进程
            state
                .client
                .call(IpcCommand::Restart)
                .await
                .map_err(|daemon_error| {
                    format!("通过托盘重启失败（{tray_error}）；直接重启守护进程也失败（{daemon_error}）")
                })?;
            Ok(serde_json::json!({ "restarting": true, "via": "daemon" }).to_string())
        }
    }
}

/// 前端启动时调用：如果托盘图标被「退出」隐藏了，让 `taromesh-tray` 重新显示。
#[tauri::command]
async fn show_tray() -> Result<bool, String> {
    let instance = config_path()
        .map(|path| appconfig::instance_id(&path))
        .unwrap_or_default();
    let endpoint = ipc::tray_endpoint_for(&instance);
    match ipc::client::call_once(
        &endpoint,
        IpcCommand::ShowTray,
        std::time::Duration::from_secs(5),
    )
    .await
    {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// GUI 启动时调用：让常驻的 `taromesh-tray` 直接启动/重启后台服务。
#[tauri::command]
async fn start_service_via_tray() -> Result<bool, String> {
    let instance = config_path()
        .map(|path| appconfig::instance_id(&path))
        .unwrap_or_default();
    let endpoint = ipc::tray_endpoint_for(&instance);
    match ipc::client::call_once(
        &endpoint,
        IpcCommand::Restart,
        std::time::Duration::from_secs(30),
    )
    .await
    {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// 初始化 GUI 日志：`[Gui] loglevel` 优先于 `TAROMESH_LOG` / `RUST_LOG`。
fn init_tracing() {
    let configured = config_path()
        .and_then(|path| appconfig::Config::load(&path).ok())
        .map(|config| config.gui.loglevel.trim().to_owned())
        .filter(|value| !value.is_empty());
    let filter = configured
        .or_else(|| {
            std::env::var("TAROMESH_LOG")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("RUST_LOG")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| "info".to_owned());
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .init();
}

/// 打开一个独立的远程桌面 / 文件传输窗口。
#[tauri::command]
async fn open_rdp_window(
    app: tauri::AppHandle,
    routes: State<'_, WindowRoutes>,
    kind: String,
    id: String,
    title: String,
) -> Result<(), String> {
    let prefix = if kind == "files" { "files" } else { "rdp" };
    if !id.chars().all(|value| value.is_ascii_alphanumeric()) {
        return Err("无效的远程桌面会话 ID".to_owned());
    }
    let label = format!("{prefix}-{id}");
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.set_focus();
        return Ok(());
    }
    routes
        .0
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(label.clone(), (prefix.to_owned(), id));
    // 必须是 async 命令：Tauri 的同步命令在某些平台由主线程执行，
    let builder =
        tauri::WebviewWindowBuilder::new(&app, label, tauri::WebviewUrl::App("index.html".into()))
            .title(title)
            .inner_size(1280.0, 820.0)
            .min_inner_size(900.0, 600.0)
            .center()
            .resizable(true);
    builder
        .build()
        .map(|_| ())
        .map_err(|error| format!("打开窗口失败: {error}"))
}

/// 当前窗口的路由；主窗口返回 `main`。
#[tauri::command]
fn window_route(window: tauri::Window, routes: State<'_, WindowRoutes>) -> Result<String, String> {
    let label = window.label();
    let route = routes
        .0
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(label)
        .cloned();
    let payload = match route {
        Some((kind, id)) => serde_json::json!({ "kind": kind, "id": id }),
        None => serde_json::json!({ "kind": "main", "id": "" }),
    };
    Ok(payload.to_string())
}

/// 关闭指定窗口（远程桌面窗口的“断开并关闭”按钮）。
#[tauri::command]
async fn close_window(app: tauri::AppHandle, label: String) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(&label) {
        window
            .close()
            .map_err(|error| format!("关闭窗口失败: {error}"))?;
    }
    Ok(())
}

/// Windows 任务栏/窗口图标：同时设置 ICON_BIG 与 ICON_SMALL，并在从休眠
/// 唤醒（WM_POWERBROADCAST）或 Explorer 重建任务栏（TaskbarCreated）后重设。
///
/// Tauri/tao 的 `window.set_icon` 在 Windows 上只发 ICON_SMALL（标题栏小图标），
/// 任务栏按钮依赖 ICON_BIG；休眠唤醒后 Explorer 重新读取窗口大图标会回落成
/// Windows 默认图标（实测复现）。这里直接构造 HICON 并两种尺寸都设置，同时
/// 子类化窗口过程监听恢复/任务栏重建消息后重放。
#[cfg(windows)]
mod win_icon {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use tauri::image::Image;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, CreateIconIndirect, DefWindowProcW, KillTimer, RegisterWindowMessageW,
        SendMessageW, SetClassLongPtrW, SetTimer, SetWindowLongPtrW, GCLP_HICON, GCLP_HICONSM,
        GWLP_WNDPROC, HICON, ICONINFO, ICON_BIG, ICON_SMALL, PBT_APMRESUMEAUTOMATIC,
        PBT_APMRESUMECRITICAL, PBT_APMRESUMESUSPEND, WM_DPICHANGED, WM_GETICON, WM_NCDESTROY,
        WM_POWERBROADCAST, WM_SETICON, WM_TIMER, WNDPROC,
    };

    struct IconPixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    }

    /// 当前使用的图标句柄（品牌 logo 变化 / 唤醒重建时更新）。
    static CURRENT_ICON: Mutex<Option<isize>> = Mutex::new(None);
    /// 原始 RGBA：唤醒后可重新构造新 HICON（避免旧句柄在 Shell 重启后失效）。
    static ICON_PIXELS: Mutex<Option<IconPixels>> = Mutex::new(None);
    /// 已子类化的窗口：hwnd -> 原窗口过程。
    static SUBCLASSED: Mutex<Option<HashMap<isize, isize>>> = Mutex::new(None);
    /// `RegisterWindowMessageW("TaskbarCreated")` 的消息号。
    static TASKBAR_CREATED: Mutex<Option<u32>> = Mutex::new(None);

    const TIMER_WATCHDOG: usize = 0x50;
    const TIMER_REAPPLY_SOON: usize = 0x51;
    const TIMER_REAPPLY_LATE: usize = 0x52;
    const WATCHDOG_MS: u32 = 3000;
    const REAPPLY_SOON_MS: u32 = 800;
    const REAPPLY_LATE_MS: u32 = 4000;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 1bpp 掩码每行字节数：按 WORD（16 像素 = 2 字节）对齐。
    fn mask_row_bytes(width: u32) -> usize {
        ((width as usize + 15) / 16) * 2
    }

    /// RGBA → 32bpp HICON：用 CreateIconIndirect + 标准 1bpp 全 0 AND 掩码，
    /// 避免 CreateIcon 对掩码长度/行对齐的隐式要求（旧实现把逐像素 alpha
    /// 当 1bpp 掩码传入，单尺寸图标在 Shell 重建/缩放时容易回落默认图标）。
    unsafe fn create_hicon(width: u32, height: u32, rgba: &[u8]) -> Result<HICON, String> {
        if width == 0 || height == 0 {
            return Err("图标尺寸为 0".to_owned());
        }
        let pixels = (width as usize) * (height as usize);
        if rgba.len() < pixels * 4 {
            return Err("图标 RGBA 数据长度不足".to_owned());
        }
        let mut bgra = Vec::with_capacity(pixels * 4);
        for chunk in rgba.chunks_exact(4) {
            let [r, g, b, a] = [chunk[0], chunk[1], chunk[2], chunk[3]];
            bgra.extend_from_slice(&[b, g, r, a]);
        }
        let hbm_color = CreateBitmap(
            width as i32,
            height as i32,
            1,
            32,
            bgra.as_ptr().cast::<std::ffi::c_void>(),
        );
        if hbm_color.is_null() {
            return Err("创建图标颜色位图失败".to_owned());
        }
        // 32bpp 图标由 alpha 通道控制透明；AND 掩码保持全 0 即可，按 1bpp
        // 行对齐到 WORD（16 像素 = 2 字节）分配。
        let row_bytes = mask_row_bytes(width);
        let mask = vec![0u8; row_bytes.saturating_mul(height as usize)];
        let hbm_mask = CreateBitmap(
            width as i32,
            height as i32,
            1,
            1,
            mask.as_ptr().cast::<std::ffi::c_void>(),
        );
        if hbm_mask.is_null() {
            DeleteObject(hbm_color as HGDIOBJ);
            return Err("创建图标掩码位图失败".to_owned());
        }
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&info);
        DeleteObject(hbm_color as HGDIOBJ);
        DeleteObject(hbm_mask as HGDIOBJ);
        if hicon.is_null() {
            return Err("创建 Windows 图标句柄失败".to_owned());
        }
        Ok(hicon)
    }

    unsafe fn set_window_icons(hwnd: HWND, hicon: HICON) {
        // ICON_SMALL 给标题栏；ICON_BIG 给任务栏与 Alt-Tab。
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, hicon as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, hicon as isize);
        // 同时写窗口类图标：Explorer/任务栏重建时若回退到类图标仍是品牌图标。
        SetClassLongPtrW(hwnd, GCLP_HICON, hicon as isize);
        SetClassLongPtrW(hwnd, GCLP_HICONSM, hicon as isize);
    }

    /// 重设当前窗口图标；`recreate=true` 时从保存的 RGBA 重建新 HICON，
    /// 避免休眠/Shell 重启后继续引用可能失效的旧句柄。
    unsafe fn reapply(hwnd: HWND, recreate: bool) {
        if recreate {
            let pixels = ICON_PIXELS.lock().ok().and_then(|guard| {
                guard
                    .as_ref()
                    .map(|image| (image.width, image.height, image.rgba.clone()))
            });
            if let Some((width, height, rgba)) = pixels {
                if let Ok(hicon) = create_hicon(width, height, &rgba) {
                    if let Ok(mut guard) = CURRENT_ICON.lock() {
                        *guard = Some(hicon as isize);
                    }
                    set_window_icons(hwnd, hicon);
                    return;
                }
            }
        }
        let hicon = CURRENT_ICON
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .unwrap_or(0);
        if hicon != 0 {
            set_window_icons(hwnd, hicon as HICON);
        }
    }

    /// 唤醒后 Explorer 可能晚于电源消息完成任务栏重建：除了立即重设，
    /// 再安排两次延迟重放兜底。
    unsafe fn schedule_reapply(hwnd: HWND) {
        SetTimer(hwnd, TIMER_REAPPLY_SOON, REAPPLY_SOON_MS, None);
        SetTimer(hwnd, TIMER_REAPPLY_LATE, REAPPLY_LATE_MS, None);
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let key = hwnd as isize;
        // 先取状态再释放锁：SendMessageW 会同步重入本过程，持锁发送会死锁。
        let (old_proc, taskbar_msg) = {
            let old = SUBCLASSED
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().and_then(|map| map.get(&key).copied()))
                .unwrap_or(0);
            let taskbar_msg = TASKBAR_CREATED
                .lock()
                .ok()
                .and_then(|guard| *guard)
                .unwrap_or(0);
            (old, taskbar_msg)
        };
        let resumed = msg == WM_POWERBROADCAST
            && matches!(
                wparam as u32,
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL
            );
        let taskbar_restarted = taskbar_msg != 0 && msg == taskbar_msg;
        if resumed || taskbar_restarted {
            reapply(hwnd, true);
            schedule_reapply(hwnd);
        } else if msg == WM_DPICHANGED {
            reapply(hwnd, false);
            schedule_reapply(hwnd);
        } else if msg == WM_TIMER {
            let id = wparam as usize;
            if id == TIMER_REAPPLY_SOON || id == TIMER_REAPPLY_LATE {
                KillTimer(hwnd, id);
                reapply(hwnd, false);
            } else if id == TIMER_WATCHDOG {
                // 兜底巡检：未收到电源广播（新式待机等）但窗口图标被清零时也能恢复。
                let current = CURRENT_ICON
                    .lock()
                    .ok()
                    .and_then(|guard| *guard)
                    .unwrap_or(0);
                if current != 0 {
                    let small = SendMessageW(hwnd, WM_GETICON, ICON_SMALL as WPARAM, 0) as isize;
                    let big = SendMessageW(hwnd, WM_GETICON, ICON_BIG as WPARAM, 0) as isize;
                    if small != current || big != current {
                        set_window_icons(hwnd, current as HICON);
                    }
                }
            }
        }
        let result = if old_proc != 0 {
            let old: WNDPROC = std::mem::transmute(old_proc);
            CallWindowProcW(old, hwnd, msg, wparam, lparam)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        };
        if msg == WM_NCDESTROY {
            if let Ok(mut guard) = SUBCLASSED.lock() {
                if let Some(map) = guard.as_mut() {
                    map.remove(&key);
                }
            }
        }
        result
    }

    pub fn apply(hwnd: isize, icon: &Image<'_>) -> Result<(), String> {
        let width = icon.width();
        let height = icon.height();
        let rgba = icon.rgba();
        unsafe {
            let hicon = create_hicon(width, height, rgba)?;
            if let Ok(mut guard) = ICON_PIXELS.lock() {
                *guard = Some(IconPixels {
                    width,
                    height,
                    rgba: rgba.to_vec(),
                });
            }
            if let Ok(mut guard) = CURRENT_ICON.lock() {
                *guard = Some(hicon as isize);
            }
            if let Ok(mut guard) = TASKBAR_CREATED.lock() {
                if guard.is_none() {
                    let msg = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
                    *guard = Some(msg);
                }
            }
            if let Ok(mut guard) = SUBCLASSED.lock() {
                let map = guard.get_or_insert_with(HashMap::new);
                if !map.contains_key(&hwnd) {
                    let previous = SetWindowLongPtrW(
                        hwnd as HWND,
                        GWLP_WNDPROC,
                        subclass_proc as *const () as usize as isize,
                    );
                    map.insert(hwnd, previous);
                }
            }
            set_window_icons(hwnd as HWND, hicon);
            SetTimer(hwnd as HWND, TIMER_WATCHDOG, WATCHDOG_MS, None);
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo};

        /// 属性化：任意宽度下 1bpp 掩码行都按 WORD 对齐且覆盖全部像素。
        #[test]
        fn mask_rows_are_word_aligned_and_cover_width() {
            for width in 1..=513u32 {
                let bytes = mask_row_bytes(width);
                assert_eq!(bytes % 2, 0, "width={width} 未按 WORD 对齐");
                assert!(bytes * 8 >= width as usize, "width={width} 掩码位数不足");
                assert!(
                    bytes * 8 < width as usize + 16,
                    "width={width} 掩码行过多浪费"
                );
            }
        }

        /// 回归：必须构造出可用的 HICON（GetIconInfo 成功且颜色/掩码位图齐全）。
        #[test]
        fn create_hicon_produces_valid_icon() {
            unsafe {
                let rgba = vec![255u8; 32 * 32 * 4];
                let hicon = create_hicon(32, 32, &rgba).expect("应能创建 HICON");
                let mut info: ICONINFO = std::mem::zeroed();
                assert_ne!(GetIconInfo(hicon, &mut info), 0, "GetIconInfo 失败");
                assert!(!info.hbmMask.is_null());
                assert!(!info.hbmColor.is_null());
                DeleteObject(info.hbmMask as HGDIOBJ);
                DeleteObject(info.hbmColor as HGDIOBJ);
                DestroyIcon(hicon);
            }
        }
    }
}

/// 把品牌 logo（PNG base64）应用到所有窗口图标（标题栏 / 任务栏）。
#[tauri::command]
fn apply_branding_logo(app: tauri::AppHandle, data: String) -> Result<(), String> {
    use base64::Engine as _;
    let trimmed = data.trim();
    let icon = if trimmed.is_empty() {
        app.default_window_icon()
            .cloned()
            .ok_or_else(|| "内置图标不存在".to_owned())?
    } else {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .map_err(|error| format!("品牌 logo 不是合法的 base64: {error}"))?;
        tauri::image::Image::from_bytes(&bytes)
            .map_err(|error| format!("品牌 logo 不是合法的 PNG: {error}"))?
    };
    let mut applied = 0usize;
    for window in app.webview_windows().values() {
        #[cfg(windows)]
        {
            if let Ok(hwnd) = window.hwnd() {
                if win_icon::apply(hwnd.0 as isize, &icon).is_ok() {
                    applied += 1;
                }
                continue;
            }
        }
        if window.set_icon(icon.clone()).is_ok() {
            applied += 1;
        }
    }
    if applied == 0 {
        return Err("没有可设置图标的窗口".to_owned());
    }
    Ok(())
}

/// 本地文件传输根目录：`[Rdp] shared_dir`，相对路径按服务目录解析。
fn local_rdp_root() -> Result<std::path::PathBuf, String> {
    let configured = config_path()
        .and_then(|path| appconfig::Config::load(&path).ok())
        .map(|config| config.rdp.shared_dir.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "rdp-shared".to_owned());
    let path = std::path::PathBuf::from(&configured);
    let root = if path.is_absolute() {
        path
    } else {
        runtime_dir().join(path)
    };
    std::fs::create_dir_all(&root).map_err(|error| format!("创建本地共享目录失败: {error}"))?;
    Ok(root)
}

#[tauri::command]
fn rdp_local_root_path() -> Result<String, String> {
    Ok(local_rdp_root()?.to_string_lossy().into_owned())
}

/// 本地文件 RPC：与远程文件通道使用完全相同的 `FileRequest/FileResponse`。
#[tauri::command]
fn rdp_local_file(request: String) -> Result<String, String> {
    let request: rdp::protocol::FileRequest =
        serde_json::from_str(&request).map_err(|error| format!("文件请求格式非法: {error}"))?;
    let shared = rdp::file::SharedDir::new(local_rdp_root()?)
        .map_err(|error| format!("打开本地共享目录失败: {error:#}"))?;
    let response = match request {
        rdp::protocol::FileRequest::List { path } => shared.list(&path),
        rdp::protocol::FileRequest::Stat { path } => shared.stat(&path),
        rdp::protocol::FileRequest::Mkdir { path } => shared.mkdir(&path),
        rdp::protocol::FileRequest::Remove { path, recursive } => shared.remove(&path, recursive),
        rdp::protocol::FileRequest::Rename { from, to } => shared.rename(&from, &to),
        rdp::protocol::FileRequest::Read { path, offset, len } => {
            shared.read_chunk(&path, offset, len)
        }
        rdp::protocol::FileRequest::Write {
            path,
            offset,
            data,
            truncate,
        } => shared.write_chunk(&path, offset, &data, truncate),
    }
    .unwrap_or_else(|error| rdp::protocol::FileResponse::Error {
        message: format!("{error:#}"),
    });
    serde_json::to_string(&response).map_err(|error| format!("文件应答序列化失败: {error}"))
}

/// 本地剪贴板文件列表（Windows CF_HDROP / Linux text/uri-list）。
#[tauri::command]
fn rdp_clipboard_files() -> Result<Vec<String>, String> {
    rdp::clipboard::get_files()
        .map(|paths| {
            paths
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        })
        .map_err(|error| format!("{error:#}"))
}

/// 把本地剪贴板设置为文件/文件夹列表。
#[tauri::command]
fn rdp_clipboard_set_files(paths: Vec<String>) -> Result<(), String> {
    let paths = paths
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    rdp::clipboard::set_files(&paths).map_err(|error| format!("{error:#}"))
}

/// macOS 菜单栏图标由独立进程 `Contents/MacOS/taromesh-tray` 持有

/// 拉起菜单栏托盘（单实例；已在运行的新进程会自己退出）。
#[cfg(target_os = "macos")]
fn spawn_tray() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let tray = dir.join("../Library/LoginItems/TaroMeshTray.app/Contents/MacOS/taromesh-tray");
    if !tray.is_file() {
        tracing::warn!(path = %tray.display(), "缺少 taromesh-tray，菜单栏图标不可用");
        return;
    }
    // 托盘默认目录是自身可执行文件所在位置（签名包内的 LoginItems/<App>.app），
    // 不能把日志写进已签名 App 包（会破坏外层签名），也读不到 App Group 里的
    // 配置。显式传入运行目录与配置，让托盘日志/状态落在可写数据目录。
    let mut command = std::process::Command::new(&tray);
    let runtime = runtime_dir();
    let _ = std::fs::create_dir_all(&runtime);
    command.arg("--dir").arg(&runtime);
    if let Some(config) = config_path() {
        command.arg("--config").arg(config);
    }
    match command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => tracing::info!(pid = child.id(), "已启动菜单栏托盘"),
        Err(error) => tracing::warn!(%error, "启动菜单栏托盘失败"),
    }
}

/// Linux 托盘：与 macOS 一样由独立进程 `taromesh-tray` 持有。
#[cfg(target_os = "linux")]
fn spawn_tray() {
    let has_session_bus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("XDG_RUNTIME_DIR")
            .map(|dir| std::path::Path::new(&dir).join("bus").exists())
            .unwrap_or(false);
    if !has_session_bus {
        tracing::info!("没有桌面会话 D-Bus，跳过托盘");
        return;
    }
    let dir = service_dir_path();
    let tray = dir.join("taromesh-tray");
    if !tray.is_file() {
        tracing::warn!(path = %tray.display(), "缺少 taromesh-tray，托盘不可用");
        return;
    }
    let mut command = std::process::Command::new(&tray);
    command.arg("--dir").arg(&dir);
    if let Some(path) = config_path() {
        command.arg("--config").arg(path);
    }
    match command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            tracing::info!(pid = child.id(), "已启动托盘");
            // 必须回收：托盘退出（用户点「退出」，或已有实例而立即返回）后
            // 否则会变成挂在 GUI 名下的 `<defunct>` 僵尸，残留进程表。
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(error) => tracing::warn!(%error, "启动托盘失败"),
    }
}

/// 拉起键鼠注入助手（`client-gui --input-helper`）。
#[cfg(target_os = "macos")]
fn spawn_input_helper() {
    let Some(socket) = ne_group_dir().map(|dir| dir.join("data").join("input.sock")) else {
        return;
    };
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        return; // 已有实例在监听
    }
    if let Some(parent) = socket.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let helper = service_dir_path().join("taromesh-input");
    if !helper.is_file() {
        tracing::warn!(path = %helper.display(), "缺少 taromesh-input，被控端将只能观看");
        return;
    }
    match std::process::Command::new(&helper)
        .arg("--socket")
        .arg(&socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => tracing::info!(pid = child.id(), "已启动键鼠注入助手"),
        Err(error) => tracing::warn!(%error, "启动键鼠注入助手失败"),
    }
}

/// 菜单栏托盘「打开」时 LaunchServices 送来的 reopen 事件：显示并聚焦窗口。
#[cfg(target_os = "macos")]
fn show_main_window(app: &tauri::AppHandle) {
    let _ = app.show();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    // 兜底：窗口被销毁但进程还在（正常流程不会出现）。
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let built = tauri::WebviewWindowBuilder::new(
            &app,
            "main",
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("TaroMesh")
        .inner_size(1120.0, 760.0)
        .min_inner_size(940.0, 620.0)
        .center()
        .resizable(true)
        .build();
        if let Ok(window) = built {
            let _ = window.show();
            let _ = window.set_focus();
        }
    });
}

/// Linux 自动更新后，旧 GUI 可能仍在等待 pkexec 更新器返回（0.1.4 老版本），
/// 新更新器又没有机会先结束它。这里在启动新一版 GUI 时结束同路径的旧进程：
/// 旧进程的 /proc/<pid>/exe 会带 " (deleted)"，路径仍与当前可执行文件一致。
#[cfg(target_os = "linux")]
fn is_same_gui_process(exe: &[u8], argv0: Option<&[u8]>, target: Option<&[u8]>) -> bool {
    if argv0 == Some(exe) {
        return true;
    }
    target
        .and_then(|bytes| bytes.strip_suffix(b" (deleted)").or(Some(bytes)))
        .is_some_and(|bytes| bytes == exe)
}

#[cfg(target_os = "linux")]
fn close_stale_gui_for_updated_binary() {
    use std::os::unix::ffi::OsStrExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe_bytes = exe.as_os_str().as_bytes();
    let myself = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == myself {
            continue;
        }
        // 旧进程的 exe 路径经过目录 rename/删除后可能变成 update-backup/...
        // (deleted)，但 argv[0] 仍是原安装路径；两种都识别。
        let argv0 = std::fs::read(entry.path().join("cmdline"))
            .ok()
            .and_then(|bytes| bytes.split(|byte| *byte == 0).next().map(<[u8]>::to_vec));
        let target = std::fs::read_link(entry.path().join("exe"))
            .ok()
            .map(|path| path.as_os_str().as_bytes().to_vec());
        if is_same_gui_process(exe_bytes, argv0.as_deref(), target.as_deref()) {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod stale_gui_tests {
    use super::is_same_gui_process;

    #[test]
    fn matches_original_argv0_after_install_dir_was_replaced() {
        let exe = b"/opt/taromesh/client-gui";
        assert!(is_same_gui_process(
            exe,
            Some(exe),
            Some(b"/opt/taromesh.update-backup-123/client-gui (deleted)")
        ));
        assert!(is_same_gui_process(
            exe,
            None,
            Some(b"/opt/taromesh/client-gui (deleted)")
        ));
        assert!(!is_same_gui_process(
            exe,
            Some(b"/tmp/other/client-gui"),
            Some(b"/tmp/other/client-gui")
        ));
    }
}

/// 启动 GUI。
pub fn run() {
    // Linux 兼容旧版 updater：旧 updater 由 pkexec 拉起新 GUI 时是 root 且
    // 没有 DISPLAY/WAYLAND_DISPLAY（GTK 会直接初始化失败）；新 GUI 在这里
    // 自动切回调用者桌面用户并带着会话环境重新启动自己。
    #[cfg(target_os = "linux")]
    if desktop_launch::should_relaunch_current_exe() {
        match desktop_launch::relaunch_current_exe() {
            Ok(()) => std::process::exit(0),
            Err(error) => {
                eprintln!("以桌面用户重新启动 GUI 失败: {error}");
                std::process::exit(1);
            }
        }
    }
    // 卸载辅助（CLI，不启动界面）：
    #[cfg(target_os = "macos")]
    {
        let args = std::env::args().collect::<Vec<_>>();
        let uninstall = args.iter().any(|arg| arg == "--uninstall");
        // 托盘「退出」调用：只停隧道，保留 VPN 配置（下次打开自动重连）。
        if args.iter().any(|arg| arg == "--ne-stop") {
            match ne_bridge::stop_tunnel_sync(15_000) {
                Ok(()) => eprintln!("已停止 TaroMesh 隧道"),
                Err(error) => eprintln!("停止隧道失败：{error}"),
            }
            return;
        }
        if uninstall || args.iter().any(|arg| arg == "--ne-deactivate") {
            // 在 main 线程上泵 run loop 同步清理（CLI 没有 NSApplication）。
            match ne_bridge::stop_and_remove_sync(15_000) {
                Ok(()) => eprintln!("已停止隧道并删除 TaroMesh VPN 配置"),
                Err(error) => eprintln!("清理 NE 配置失败：{error}"),
            }
            if uninstall {
                cleanup_local_state();
                eprintln!("已删除 TaroMesh 本地数据");
            }
            return;
        }
    }
    // NE 模式下守护进程跑在 appex/sysext 里，IPC socket 在 App Group
    #[cfg(target_os = "macos")]
    if ne_mode() {
        if let Some(socket) = ne_socket_path() {
            std::env::set_var(ipc::transport::SOCKET_ENV, socket);
        }
    }
    #[cfg(target_os = "linux")]
    close_stale_gui_for_updated_binary();
    init_tracing();
    #[cfg(target_os = "macos")]
    tracing::info!(ne_mode = ne_mode(), "GUI 启动模式");

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            app.manage(WindowRoutes::default());
            app.manage(transfers::TransferHub::default());
            tauri::async_runtime::spawn_blocking(transfers::prune_clipboard_temp);
            // 绿色包的服务目录：GUI 可执行文件旁的 `service` 子目录。
            let dir = service_dir_path();
            if let Err(error) = std::fs::create_dir_all(&dir) {
                tracing::warn!(%error, dir = %dir.display(), "服务目录创建失败");
            }
            // IPC 客户端：守护进程可能还没起，也可能中途重启——客户端按
            let ipc_endpoints = {
                let path = config_path();
                let instance = path
                    .as_ref()
                    .map(|path| appconfig::instance_id(path))
                    .unwrap_or_default();
                let port = path
                    .as_ref()
                    .and_then(|path| appconfig::Config::load(path).ok())
                    .map(|config| config.service.ipc_port)
                    .unwrap_or(ipc::transport::DEFAULT_TCP_PORT);
                ipc::transport::endpoints_for(&instance, port)
            };
            let client = IpcClient::with_endpoints(ipc_endpoints);
            app.manage(IpcState {
                client: client.clone(),
            });
            // 会话任务必须跑在 **Tokio 运行时**里（它要 await 通道与锁）。
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                client.spawn(move |event| {
                    // 守护进程 → 前端的异步事件（速度反馈等）。
                    if let Err(error) = handle.emit("ipc-event", &event) {
                        tracing::debug!(%error, "IPC 事件派发失败");
                    }
                });
            });
            // 内嵌网络扩展的 macOS 构建：启动隧道（sysext 先激活）。
            #[cfg(target_os = "macos")]
            if ne_mode() {
                // 拖到废纸篓 = 卸载：App 包消失后自动清理系统残留。
                watch_uninstall(app.handle().clone());
                // 菜单栏图标由独立托盘进程持有（GUI 关闭后仍然存在）。
                spawn_tray();
                // 键鼠注入助手：GUI 的责任进程链有辅助功能授权，appex 没有。
                spawn_input_helper();
                let menu_handle = app.handle().clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let result = start_ne_runtime();
                    if result.is_err() {
                        // 首次创建 VPN 配置要等用户点“允许”；超过 20s 的
                        tauri::async_runtime::spawn_blocking(|| {
                            for _ in 0..40 {
                                std::thread::sleep(std::time::Duration::from_secs(3));
                                if ne_bridge::status(2_000) < 0 {
                                    continue;
                                }
                                for _ in 0..3 {
                                    match start_ne_runtime() {
                                        Ok(()) => {
                                            tracing::info!("授权完成后已自动启动网络扩展隧道");
                                            return;
                                        }
                                        Err(error) => {
                                            tracing::debug!(%error, "自动重试启动网络扩展失败");
                                            std::thread::sleep(std::time::Duration::from_secs(2));
                                        }
                                    }
                                }
                                return;
                            }
                            tracing::warn!("等待 VPN 授权超时，需要重新打开 App");
                        });
                    }
                    // NE 初始化（含首次 VPN 授权）完成后再切 Accessory：
                    let ui_handle = menu_handle.clone();
                    let _ = menu_handle.run_on_main_thread(move || {
                        let _ = ui_handle
                            .set_activation_policy(tauri::ActivationPolicy::Accessory);
                    });
                    match &result {
                        Ok(()) => tracing::info!("网络扩展隧道已启动"),
                        Err(error) => tracing::error!(%error, "网络扩展启动失败"),
                    }
                    result
                });
                // 守护进程拿到服务端分配的虚拟 IP 后，转发给 NE 更新 utun
                let ne_client = app.state::<IpcState>().client.clone();
                tauri::async_runtime::spawn(async move {
                    let mut last = String::new();
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        let Ok(value) = ne_client.call(IpcCommand::WireGuardStatus).await else {
                            continue;
                        };
                        let ip = value
                            .get("wireguard")
                            .and_then(|wireguard| wireguard.get("virtual_ip"))
                            .and_then(|value| value.as_str())
                            .unwrap_or("");
                        if ip.is_empty() || ip == last.as_str() {
                            continue;
                        }
                        let current = ip.to_owned();
                        // 与 NE 共享真实 VIP：系统扩展以 root 运行时
                        // sendProviderMessage 可能拿不到应答，文件通道更可靠。
                        if let Some(path) = ne_group_dir()
                            .map(|dir| dir.join("data").join("virtual_ip"))
                        {
                            let _ = std::fs::write(path, &current);
                        }
                        let task_ip = current.clone();
                        match tauri::async_runtime::spawn_blocking(move || {
                            ne_bridge::set_virtual_ip(&task_ip)
                        })
                        .await
                        {
                            Ok(Ok(())) => {
                                tracing::info!(ip = %current, "已把虚拟 IP 下发给网络扩展");
                                last = current;
                            }
                            Ok(Err(error)) => {
                                tracing::debug!(%error, ip = %current, "下发虚拟 IP 失败（稍后重试）")
                            }
                            Err(error) => tracing::debug!(%error, "下发虚拟 IP 任务异常"),
                        }
                    }
                });
            }
            // Linux：托盘在用户会话里由 GUI 拉起（安装器的 root 环境拿不到
            #[cfg(target_os = "linux")]
            spawn_tray();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc_call,
            ipc_connected,
            open_external_url,
            service_dir,
            service_status,
            install_service,
            update_check,
            update_apply,
            app_config,
            save_user_token,
            save_control_server,
            save_relay_servers,
            save_http_turn_config,
            save_server_config,
            save_feature_switches,
            save_rdp_config,
            restart_daemon,
            show_tray,
            start_service_via_tray,
            open_rdp_window,
            window_route,
            close_window,
            apply_branding_logo,
            rdp_local_root_path,
            rdp_local_file,
            rdp_clipboard_files,
            rdp_clipboard_set_files,
            transfers::rdp_transfer_start,
            ne::ne_start,
            ne::ne_stop,
            ne::ne_status,
            ne::ne_deactivate,
            transfers::rdp_transfer_cancel,
            transfers::rdp_transfer_list,
            transfers::rdp_transfer_clear_finished,
            transfers::rdp_clipboard_temp_dir
        ])
        .on_window_event(|window, event| match event {
            // 主窗口点 X：窗口关闭后进程随之退出（GUI 不常驻），
            tauri::WindowEvent::CloseRequested { .. } if window.label() == "main" => {
                // 关闭主窗口时停止速度反馈，避免后台继续拉取统计。
                if let Some(state) = window.app_handle().try_state::<IpcState>() {
                    let client = state.client.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = client
                            .call(IpcCommand::SetSpeedFeedback { enabled: false })
                            .await;
                    });
                }
            }
            // 进程退出时同样关闭速度反馈（app 退出路径）。
            tauri::WindowEvent::Destroyed if window.label() == "main" => {
                if let Some(state) = window.app_handle().try_state::<IpcState>() {
                    let client = state.client.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = client
                            .call(IpcCommand::SetSpeedFeedback { enabled: false })
                            .await;
                    });
                }
            }
            // 用户直接关掉远程桌面窗口（点右上角 X）时前端已经卸载，
            tauri::WindowEvent::Destroyed if window.label().starts_with("rdp-") => {
                if let Some(session_id) = window.label().strip_prefix("rdp-").map(str::to_owned) {
                    if let Some(state) = window.app_handle().try_state::<IpcState>() {
                        let client = state.client.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = client.call(IpcCommand::RdpDisconnect { session_id }).await;
                        });
                    }
                }
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("启动 Tauri 应用失败")
        .run(|app, event| {
            // GUI 退出（X / Cmd+Q / AppleEvent quit）都**不停隧道**：
            #[cfg(target_os = "macos")]
            match event {
                tauri::RunEvent::Reopen { .. } => {
                    // 托盘「打开」：GUI 已运行时由 LaunchServices 送来 reopen。
                    show_main_window(app);
                }
                _ => {}
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (app, event);
            }
        });
}

/// GUI 可执行文件所在目录（绿色包的根）。
fn gui_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    #[cfg(target_os = "macos")]
    {
        if is_app_bundle_macos(&exe_dir) {
            // 绿色包形态：`.../taromesh/TaroMesh.app/Contents/MacOS/taromesh`。
            let green_root = exe_dir
                .parent() // Contents
                .and_then(|p| p.parent()) // TaroMesh.app
                .and_then(|p| p.parent()); // 绿色包根
            if let Some(root) = green_root {
                if root.join(appconfig::CONFIG_FILE_NAME).is_file() && root.join("service").is_dir()
                {
                    return root.to_path_buf();
                }
            }
            if let Some(home) = std::env::var_os("HOME") {
                let root = PathBuf::from(home).join("Library/Application Support/TaroMesh");
                if let Err(error) = ensure_packaged_runtime(&exe_dir, &root) {
                    tracing::warn!(
                        %error,
                        root = %root.display(),
                        "初始化 macOS 运行目录失败"
                    );
                }
                return root;
            }
        }
    }
    exe_dir
}

/// 是否位于 `Foo.app/Contents/MacOS`。
#[cfg(target_os = "macos")]
fn is_app_bundle_macos(exe_dir: &Path) -> bool {
    exe_dir.file_name().and_then(|name| name.to_str()) == Some("MacOS")
        && exe_dir
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            == Some("Contents")
}

/// 首次运行：把 App 内的 `Contents/Resources/taromesh` 复制到可写运行目录。
#[cfg(target_os = "macos")]
fn ensure_packaged_runtime(exe_dir: &Path, root: &Path) -> std::io::Result<()> {
    let template = exe_dir.join("../Resources/taromesh");
    if !template.is_dir() {
        return Ok(());
    }
    std::fs::create_dir_all(root)?;
    copy_missing_tree(&template, root)
}

#[cfg(target_os = "macos")]
fn copy_missing_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            std::fs::create_dir_all(&to)?;
            copy_missing_tree(&from, &to)?;
        } else if file_type.is_file() {
            // dev-ca.crt 特殊处理：包内 CA 与运行目录的不一致（重新签发/
            // 轮换）时以新包为准覆盖，否则升级后守护进程仍用旧 CA 连不上
            // 信令。其它文件维持"缺失才复制"（config.ini/数据库归用户所有）。
            if entry.file_name() == "dev-ca.crt" {
                let stale = match std::fs::read(&to) {
                    Ok(existing) => existing != std::fs::read(&from)?,
                    Err(_) => true,
                };
                if stale {
                    std::fs::copy(&from, &to)?;
                }
            } else if !to.exists() {
                std::fs::copy(&from, &to)?;
            }
        }
    }
    Ok(())
}

/// 当前是否是内嵌了网络扩展（appex 或 systemextension）的 macOS `.app` 构建。
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum NePluginKind {
    /// 本地开发：Contents/PlugIns/*.appex，以用户进程运行，共享 App Group。
    AppExtension,
    /// 分发路线：Contents/Library/SystemExtensions/*.systemextension，root 运行。
    SystemExtension,
}

#[cfg(target_os = "macos")]
fn ne_plugin_kind() -> Option<NePluginKind> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    let has_suffix = |dir: PathBuf, suffix: &str| {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .any(|entry| entry.file_name().to_string_lossy().ends_with(suffix))
            })
            .unwrap_or(false)
    };
    if has_suffix(contents.join("PlugIns"), ".appex") {
        return Some(NePluginKind::AppExtension);
    }
    if has_suffix(
        contents.join("Library/SystemExtensions"),
        ".systemextension",
    ) {
        return Some(NePluginKind::SystemExtension);
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn ne_mode() -> bool {
    ne_bridge::available() && ne_plugin_kind().is_some()
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn ne_mode() -> bool {
    false
}

/// App Group 容器：NE 与宿主共用 config.ini / IPC socket / 数据目录。
#[cfg(target_os = "macos")]
fn ne_group_dir() -> Option<PathBuf> {
    let dir = ne_bridge::group_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

#[cfg(target_os = "macos")]
fn ne_template_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("../Resources/taromesh"))
}

/// NE 模式的 config.ini：首次运行从 App 包模板复制。
#[cfg(target_os = "macos")]
pub(crate) fn ne_config_path() -> Option<PathBuf> {
    let group = ne_group_dir()?;
    let config = group.join("config.ini");
    let template = ne_template_dir();
    if !config.exists() {
        let source = template
            .as_ref()
            .map(|dir| dir.join("config.ini"))
            .filter(|path| path.is_file())?;
        let text = std::fs::read_to_string(source).ok()?;
        let rewritten = rewrite_ne_config(&text, &group.join("certs/dev-ca.crt"));
        std::fs::write(&config, rewritten).ok()?;
    } else if let Ok(text) = std::fs::read_to_string(&config) {
        // 其它用户设置保持不变。
        let rewritten = rewrite_ne_config(&text, &group.join("certs/dev-ca.crt"));
        if rewritten != text {
            let _ = std::fs::write(&config, rewritten);
        }
    }
    // 证书：不存在则从 App 包补一份；已存在则按内容比对——重新签发/轮换
    // 证书后升级 App，旧 CA 不刷新会让信令 wss 握手报
    // "certificate not valid yet / expired"。与 Android/iOS 的 bootstrap
    // 行为保持一致（跨平台统一：新包 CA 优先）。
    let ca = group.join("certs/dev-ca.crt");
    if let Some(source) = template
        .as_ref()
        .map(|dir| dir.join("service/certs/dev-ca.crt"))
        .filter(|path| path.is_file())
    {
        let stale = match std::fs::read(&ca) {
            Ok(existing) => existing != std::fs::read(&source).unwrap_or_default(),
            Err(_) => true, // 不存在或不可读 → 需要补
        };
        if stale {
            if let Some(parent) = ca.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&source, &ca);
        }
    }
    let _ = std::fs::create_dir_all(group.join("data"));
    Some(config)
}

#[cfg(target_os = "macos")]
fn rewrite_ne_config(text: &str, ca: &Path) -> String {
    let ca = ca.to_string_lossy();
    let mut out = String::with_capacity(text.len() + ca.len());
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("signal_ca_file=") {
            out.push_str(&format!("signal_ca_file={ca}"));
        } else if trimmed.starts_with("backend=") && !trimmed.starts_with("backend=fd") {
            out.push_str("backend=fd");
        } else if trimmed.starts_with("mtu=") {
            // NE 的 utun MTU 固定 1280（见 PacketTunnelProvider）；配置里的
            out.push_str("mtu=1280");
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

#[cfg(target_os = "macos")]
fn ne_socket_path() -> Option<PathBuf> {
    ne_group_dir().map(|dir| dir.join("taromesh-ipc.sock"))
}

/// 后台守护进程（appex 里的 Rust 核心）是否还活着：连一下 IPC socket。
#[cfg(target_os = "macos")]
fn ne_daemon_alive() -> bool {
    use std::os::unix::net::UnixStream;
    ne_socket_path()
        .and_then(|path| UnixStream::connect(path).ok())
        .is_some()
}

// ---------------------------------------------------------------------------

/// App Group 里的安装指纹：记录上次启动时 App 包目录的身份。
#[cfg(target_os = "macos")]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct InstallMarker {
    app_path: String,
    app_inode: u64,
    /// App 包目录的创建时间（秒）；文件系统不支持时为 0。
    #[serde(default)]
    app_created_secs: u64,
    bundle_id: String,
}

/// `Foo.app/Contents/MacOS/client-gui` → `Foo.app`；非 App 包返回 None。
#[cfg(target_os = "macos")]
fn app_bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    if contents.file_name().and_then(|name| name.to_str()) != Some("Contents") {
        return None;
    }
    let bundle = contents.parent()?;
    bundle
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| name.ends_with(".app"))
        .map(|_| bundle.to_path_buf())
}

/// (路径, inode, 创建时间秒)。inode/创建时间在复制或重新解压后会变，
#[cfg(target_os = "macos")]
fn bundle_identity() -> Option<(String, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let bundle = app_bundle_path()?;
    let meta = std::fs::metadata(&bundle).ok()?;
    let created = meta
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    Some((bundle.to_string_lossy().into_owned(), meta.ino(), created))
}

#[cfg(target_os = "macos")]
fn install_marker_path() -> Option<PathBuf> {
    ne_group_dir().map(|dir| dir.join("install.json"))
}

#[cfg(target_os = "macos")]
fn read_install_marker() -> Option<InstallMarker> {
    let text = std::fs::read_to_string(install_marker_path()?).ok()?;
    serde_json::from_str(&text).ok()
}

/// 隧道启动成功后记录当前安装，作为下次启动的比较基准。
#[cfg(target_os = "macos")]
fn write_install_marker() {
    let (Some((path, inode, created)), Some(target)) = (bundle_identity(), install_marker_path())
    else {
        return;
    };
    let marker = InstallMarker {
        app_path: path,
        app_inode: inode,
        app_created_secs: created,
        bundle_id: "com.taromesh.client".to_owned(),
    };
    match serde_json::to_vec_pretty(&marker) {
        Ok(bytes) => {
            if let Err(error) = std::fs::write(&target, bytes) {
                tracing::debug!(%error, "写入安装记录失败");
            }
        }
        Err(error) => tracing::debug!(%error, "序列化安装记录失败"),
    }
}

/// App 包是否换了一份（删除后重装 / 覆盖安装）。
#[cfg(target_os = "macos")]
fn install_fingerprint_changed() -> bool {
    let Some((_, inode, created)) = bundle_identity() else {
        return false;
    };
    let Some(marker) = read_install_marker() else {
        return false;
    };
    if marker.app_inode != inode {
        return true;
    }
    marker.app_created_secs != 0 && created != 0 && marker.app_created_secs != created
}

#[cfg(target_os = "macos")]
fn remove_path(path: &Path) {
    let result = if path.is_dir() {
        // 不跟随符号链接；个别文件删不掉时忽略（下次启动还会再清）。
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    if let Err(error) = result {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::debug!(%error, path = %path.display(), "清理残留失败");
        }
    }
}

/// 删掉 TaroMesh 在用户目录下的全部数据（VPN 配置另外由 NETunnelProviderManager
#[cfg(target_os = "macos")]
fn cleanup_local_state() {
    // 偏好设置交给 cfprefsd 删除，避免进程退出时又被内存里的值写回来。
    let _ = std::process::Command::new("/usr/bin/defaults")
        .args(["delete", "com.taromesh.client"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if let Some(group) = ne_bridge::group_dir() {
        remove_path(&group);
    }
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return;
    };
    let library = home.join("Library");
    for relative in [
        "Application Support/TaroMesh",
        "Caches/com.taromesh.client",
        "WebKit/com.taromesh.client",
        "HTTPStorages/com.taromesh.client",
        "Saved Application State/com.taromesh.client.savedState",
        "Preferences/com.taromesh.client.plist",
        "Preferences/com.taromesh.client.plist.lockfile",
        "Containers/com.taromesh.client",
        "Application Scripts/com.taromesh.client",
        "Application Scripts/group.com.taromesh",
        "Group Containers/group.com.taromesh",
    ] {
        remove_path(&library.join(relative));
    }
    for entry in ["taromesh-ipc.sock", ".taromesh.sock"] {
        let path = home.join(entry);
        let _ = std::fs::remove_file(path);
    }
}

/// 卸载看门狗：App 包被删除（拖进废纸篓 / `rm -rf`）后清理系统残留并退出。
#[cfg(target_os = "macos")]
fn watch_uninstall(app: tauri::AppHandle) {
    let Some(bundle) = app_bundle_path() else {
        return;
    };
    // 只对“安装目录”里的 App 生效。Xcode/脚本的 dev 产物在
    let home_apps = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    let installed = bundle.starts_with("/Applications")
        || home_apps
            .as_ref()
            .is_some_and(|dir| bundle.starts_with(dir));
    if !installed {
        tracing::info!(app = %bundle.display(), "App 不在安装目录，卸载看门狗不启用");
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        if bundle.exists() {
            continue;
        }
        tracing::warn!(app = %bundle.display(), "App 包已被删除，开始卸载清理");
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = tauri::async_runtime::spawn_blocking(|| {
                // 停隧道让 appex 退出，再删 VPN 配置和用户数据。
                let _ = ne_bridge::stop_tunnel(8_000);
                let _ = ne_bridge::remove_config(10_000);
                std::thread::sleep(std::time::Duration::from_millis(800));
                cleanup_local_state();
            })
            .await;
            handle.exit(0);
        });
        break;
    });
}

/// 启动 NE 隧道（在 blocking 线程里执行）。
#[cfg(target_os = "macos")]
fn start_ne_runtime() -> Result<(), String> {
    // 重新安装（App 包换了一份）：删掉上一份安装留下的 VPN 配置，下面
    let kind = ne_plugin_kind();
    if let Some(dir) = ne_group_dir() {
        let _ = std::fs::remove_file(dir.join("data").join("virtual_ip"));
    }
    if matches!(kind, Some(NePluginKind::AppExtension)) {
        if install_fingerprint_changed() {
            tracing::warn!("检测到重新安装的 App：删除旧 VPN 配置，重新请求系统授权");
            match ne_bridge::remove_config(10_000) {
                Ok(()) => write_install_marker(),
                Err(error) => tracing::warn!(%error, "删除旧 VPN 配置失败（下次启动重试）"),
            }
        } else {
            write_install_marker();
        }
    }
    // 上次点 X 只退出了 GUI，隧道还在跑：重新打开 App 时不要再
    let status = ne_bridge::status(2_000);
    if status == 3 && ne_daemon_alive() {
        tracing::info!("网络扩展隧道已连接，GUI 通过 IPC 连回后台服务");
        return Ok(());
    }
    let config =
        ne_config_path().ok_or_else(|| "App Group 容器不可用，找不到 NE 配置".to_owned())?;
    match kind {
        Some(NePluginKind::AppExtension) => {}
        Some(NePluginKind::SystemExtension) => loop {
            match ne_bridge::ensure_activated(30_000)? {
                0 => break,
                1 => {
                    tracing::info!(
                        "System Extension 等待用户批准：请在 系统设置 → 隐私与安全性 中允许 TaroMesh"
                    );
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                2 => return Err("System Extension 将在重启后生效".to_owned()),
                _ => {}
            }
        },
        None => return Err("App 包内找不到 Network Extension 插件".to_owned()),
    }
    ne_bridge::start_tunnel(&config, 20_000)
}

/// 运行数据目录（SQLite / rdp-shared / 日志）。
///
/// 绿色包：配置在 GUI 目录，运行目录就是 `service/`（历史布局）。
/// 安装程序：程序文件在只读目录，配置在 ProgramData（Windows）/ `/etc`
/// （Linux），运行数据留在配置旁边；服务安装时显式传给安装器。
fn runtime_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if ne_mode() {
        if let Some(group) = ne_group_dir() {
            let data = group.join("data");
            let _ = std::fs::create_dir_all(&data);
            return data;
        }
    }
    let green_root = gui_dir();
    // 绿色包：config.ini 就在 GUI 目录，运行数据沿用 service/。
    if let Some(config) = config_path() {
        if config.parent() == Some(green_root.as_path()) {
            return service_dir_path();
        }
    }
    // 安装程序布局：数据目录由安装清单指定（Linux: /var/lib/taromesh）。
    if let Some(dir) = appconfig::system_data_dir() {
        return dir;
    }
    if let Some(config) = config_path() {
        if let Some(dir) = config.parent() {
            if dir != green_root.as_path() {
                return dir.to_path_buf();
            }
        }
    }
    service_dir_path()
}

/// 服务目录：`<GUI 目录>/service`。
fn service_dir_path() -> PathBuf {
    gui_dir().join("service")
}

/// 配置文件路径（NE 模式走 App Group，与网络扩展共用）。
fn config_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    if ne_mode() {
        if let Some(path) = ne_config_path() {
            return Some(path);
        }
    }
    appconfig::discover(None, &gui_dir())
}

/// 守护进程可执行文件（服务目录内）。
fn daemon_path() -> PathBuf {
    let name = if cfg!(windows) {
        "client.exe"
    } else {
        "client"
    };
    service_dir_path().join(name)
}

/// 服务安装器可执行文件（服务目录内）。
fn installer_path() -> PathBuf {
    let name = if cfg!(windows) {
        "service-installer.exe"
    } else {
        "service-installer"
    };
    service_dir_path().join(name)
}

/// 提权运行安装器。
fn run_installer_elevated(
    installer: &Path,
    dir: &Path,
    action: &str,
    extra: &[String],
) -> Result<(), String> {
    #[cfg(windows)]
    {
        // 已经是管理员（托盘以管理员启动）：直接运行安装器，不再弹 UAC。
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let wide = |value: &str| -> Vec<u16> {
            std::ffi::OsStr::new(value)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        };
        let program = wide(&installer.to_string_lossy());
        let directory = wide(&std::env::temp_dir().to_string_lossy());
        // 参数里带路径，必须整体加引号。
        let mut arguments = format!("{action} \"{}\"", dir.to_string_lossy());
        for arg in extra {
            arguments.push(' ');
            arguments.push_str(&format!("\"{arg}\""));
        }
        let arguments = wide(&arguments);
        let verb = wide("runas");
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                program.as_ptr(),
                arguments.as_ptr(),
                directory.as_ptr(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW 成功返回 > 32；<= 32 是错误码。
        if (result as isize) <= 32 {
            return Err(format!("提权启动安装器失败（错误码 {}）", result as isize));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let mut command = std::process::Command::new("pkexec");
        command.arg(installer).arg(action).arg(dir);
        for arg in extra {
            command.arg(arg);
        }
        let status = command.status().map_err(|error| {
            format!(
                "调用 pkexec 失败（{error}）：请手动以管理员身份运行 {} {action} {}",
                installer.display(),
                dir.display()
            )
        })?;
        if !status.success() {
            return Err(format!("安装器退出码 {status}"));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        // macOS 没有 pkexec：用 osascript 的「以管理员身份运行」弹系统授权。
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        let mut shell = format!(
            "{} {} {}",
            quote(&installer.to_string_lossy()),
            quote(action),
            quote(&dir.to_string_lossy())
        );
        for arg in extra {
            shell.push(' ');
            shell.push_str(&quote(arg));
        }
        let escaped = shell.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("do shell script \"{escaped}\" with administrator privileges");
        let status = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .status()
            .map_err(|error| format!("调用 osascript 失败（{error}）"))?;
        if !status.success() {
            return Err(format!("安装器退出码 {status}"));
        }
        Ok(())
    }
}
