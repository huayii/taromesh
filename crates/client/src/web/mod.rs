//! OpenWrt 内嵌 HTTP 管理界面（feature `openwrt-web`）。

mod assets;
mod auth;
// OpenWrt 专属路由功能（ubus/uci/opkg）。独立 `client-web` 只用 `web-ui`
#[cfg(feature = "openwrt-web")]
mod router;

use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Request, State,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
// 只有 OpenWrt 路由功能用到查询串。
#[cfg(feature = "openwrt-web")]
use axum::extract::Query;
use common::i18n::{tf, tr};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

/// 控制面连通性探针：`true` = 守护进程在线。
pub type ConnectedProbe = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
struct WebState {
    handler: Arc<dyn ipc::IpcHandler>,
    events: broadcast::Sender<ipc::IpcEvent>,
    /// `config.ini` 路径（用于 /api/config 读写）；无配置文件时为 None。
    config_path: Option<PathBuf>,
    /// 登录会话与失败计数（进程内）。
    auth: Arc<auth::SharedAuthState>,
    /// 守护进程在线探针（`None` = 内嵌模式，恒在线）。
    connected: Option<ConnectedProbe>,
}

/// 启动 HTTP 管理界面。绑定失败只记警告，不影响守护进程其余部分。
pub async fn start(
    addr: std::net::SocketAddr,
    handler: Arc<dyn ipc::IpcHandler>,
    events: broadcast::Sender<ipc::IpcEvent>,
    config_path: Option<PathBuf>,
    connected: Option<ConnectedProbe>,
) {
    let state = WebState {
        handler,
        events,
        config_path,
        auth: Arc::new(auth::SharedAuthState::default()),
        connected,
    };
    // `mut` 只在 openwrt-web 下需要（追加路由）；独立 client-web 无追加。
    #[allow(unused_mut)]
    let mut app = Router::new()
        // —— 登录验证 ——
        .route("/api/auth/status", get(api_auth_status))
        .route("/api/auth/setup", post(api_auth_setup))
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/logout", post(api_auth_logout))
        .route("/api/auth/reset", post(api_auth_reset))
        .route("/api/auth/enabled", post(api_auth_enabled))
        // —— 控制面 ——
        .route("/api/call", post(api_call))
        .route("/api/connected", get(api_connected))
        .route("/api/capabilities", get(api_capabilities))
        .route("/api/config", get(api_config_get).post(api_config_save))
        // —— Web 管理界面自身设置（监听地址 / 登录验证）——
        .route(
            "/api/router/settings",
            get(api_router_settings_get).post(api_router_settings_set),
        )
        .route("/ws/events", get(ws_events));
    // —— 路由功能（OpenWrt 专属）——
    #[cfg(feature = "openwrt-web")]
    {
        app = app
            .route("/api/router/status", get(api_router_status))
            .route(
                "/api/router/wan",
                get(api_router_wan_get).post(api_router_wan_set),
            )
            .route(
                "/api/router/lan",
                get(api_router_lan_get).post(api_router_lan_set),
            )
            .route(
                "/api/router/wifi",
                get(api_router_wifi_get).post(api_router_wifi_set),
            )
            .route("/api/router/wifi/scan", get(api_router_wifi_scan))
            .route("/api/router/interfaces", get(api_router_interfaces))
            .route("/api/router/exec", post(api_router_exec))
            .route(
                "/api/router/routes",
                get(api_router_routes).post(api_router_route_add),
            )
            .route("/api/router/routes/delete", post(api_router_route_delete))
            .route(
                "/api/router/forwards",
                get(api_router_forwards).post(api_router_forward_add),
            )
            .route(
                "/api/router/forwards/delete",
                post(api_router_forward_delete),
            )
            .route(
                "/api/router/dhcp-hosts",
                get(api_router_dhcp_hosts).post(api_router_dhcp_host_add),
            )
            .route(
                "/api/router/dhcp-hosts/delete",
                post(api_router_dhcp_host_delete),
            )
            .route("/api/router/diag", post(api_router_diag))
            .route(
                "/api/router/packages",
                get(api_router_packages).post(api_router_package_change),
            )
            .route("/api/update/check", get(api_update_check))
            .route("/api/update/apply", post(api_update_apply));
    }
    let app = app
        .fallback(assets::static_handler)
        // 登录会话鉴权：静态 SPA 与登录接口放行，其余 /api/* 与 /ws 需要会话。
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        // 最外层按 Accept-Language 绑定语言，鉴权失败的错误文案也走它。
        .layer(middleware::from_fn(request_lang))
        .with_state(state);

    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            tracing::info!(%addr, "Web 管理界面已监听");
            if let Err(error) = axum::serve(listener, app).await {
                tracing::warn!(%error, "Web 管理界面退出");
            }
        }
        Err(error) => tracing::warn!(%addr, %error, "Web 管理界面绑定失败"),
    }
}

/// 是否需要登录才能访问。静态资源（登录页/SPA）与登录接口永远放行。
fn requires_login(path: &str) -> bool {
    // 登录页需要先拿到状态、完成首次设置、登录/重置；登出不需要会话。
    if matches!(
        path,
        "/api/connected"
            | "/api/auth/status"
            | "/api/auth/setup"
            | "/api/auth/login"
            | "/api/auth/logout"
            | "/api/auth/reset"
    ) {
        return false;
    }
    path.starts_with("/api/") || path.starts_with("/ws/")
}

/// 从 Cookie 里取会话 token。
fn token_from_headers(headers: &header::HeaderMap) -> Option<String> {
    let value = headers.get(header::COOKIE)?.to_str().ok()?;
    let prefix = format!("{}=", auth::SESSION_COOKIE);
    value
        .split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix(&prefix).map(str::to_owned))
        .filter(|token| !token.is_empty())
}

/// 按 `Accept-Language` 给本次请求绑定错误文案语言（中文/英文，缺省英文）。
async fn request_lang(request: Request, next: Next) -> Response {
    let lang = common::i18n::from_accept_language(
        request
            .headers()
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok()),
    );
    common::i18n::scope_lang(lang, next.run(request)).await
}

/// 登录会话鉴权中间件。
async fn auth_middleware(State(state): State<WebState>, request: Request, next: Next) -> Response {
    if !requires_login(request.uri().path()) {
        return next.run(request).await;
    }
    let Some(config_path) = state.config_path.as_ref() else {
        return next.run(request).await;
    };
    let auth_config = appconfig::Config::load(config_path)
        .map(|config| config.auth)
        .unwrap_or_default();
    if !auth_config.enabled {
        return next.run(request).await;
    }
    if !auth::initialized(config_path) {
        return (
            StatusCode::PRECONDITION_REQUIRED,
            tr("No sign-in account has been set up yet; complete the initial setup first"),
        )
            .into_response();
    }
    let token = token_from_headers(request.headers());
    let authenticated = token.as_deref().is_some_and(|token| {
        state
            .auth
            .lock()
            .map(|mut guard| guard.authenticated(token))
            .unwrap_or(false)
    });
    if authenticated {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        tr("Not signed in or the session has expired"),
    )
        .into_response()
}

/// 控制面连通性检查（前端 `isConnected` 用）。
async fn api_connected(State(state): State<WebState>) -> impl IntoResponse {
    let connected = state
        .connected
        .as_ref()
        .map(|probe| probe())
        .unwrap_or(true);
    Json(serde_json::json!({ "connected": connected }))
}

/// 本管理界面所在构建的能力位：前端据此隐藏不可用的导航。
async fn api_capabilities() -> impl IntoResponse {
    Json(serde_json::json!({
        "web": true,
        "router": cfg!(feature = "openwrt-web"),
        "rdp": cfg!(feature = "rdp"),
        "server": cfg!(feature = "server"),
    }))
}

/// 读取 `config.ini`，返回与桌面版 `app_config` 命令一致的结构。
async fn api_config_get(State(state): State<WebState>) -> Response {
    let (config, instance, path, exists) = match state.config_path.as_ref() {
        Some(path) => match appconfig::Config::load(path) {
            Ok(config) => (
                config,
                appconfig::instance_id(path),
                path.to_string_lossy().into_owned(),
                true,
            ),
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    tf(
                        "Failed to read the configuration: {error}",
                        &[("error", &format!("{error:#}"))],
                    ),
                )
                    .into_response();
            }
        },
        None => (
            appconfig::Config::default(),
            String::new(),
            String::new(),
            false,
        ),
    };
    Json(serde_json::json!({
        // OpenWrt 无系统服务安装概念：前端不做"安装服务"提示。
        "ne_mode": true,
        "mode": config.service.mode.as_str(),
        "node_id": config.gui.node_id,
        "loglevel": config.gui.loglevel,
        "page_size": config.gui.page_size,
        "signal": config.service.signal,
        // 与桌面端/守护进程同源：环境变量覆盖 > 配置 > 官方默认地址。
        "auto_update_url": appconfig::resolve_update_base_url(
            std::env::var("TAROMESH_AUTO_UPDATE").ok().as_deref(),
            &config.service.auto_update_url,
        ),
        "website_url": appconfig::resolve_website_url(
            std::env::var("TAROMESH_WEBSITE_URL").ok().as_deref(),
            &config.service.website_url,
        ),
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
            // OpenWrt 不提供远程桌面。
            "enabled": false,
            "password": "",
            "port": 0,
            "shared_dir": "",
            "fps": 0,
            "quality": 0,
            "max_width": 0,
            "codec": "jpeg",
            "ffmpeg_path": "",
            "ffmpeg_encoder": "",
            "vaapi_device": "",
            "audio_enabled": false,
            "audio_device": "",
            "disable_hardware_rendering": true,
            "video_mode": "clear",
        },
        "instance": instance,
        "config_path": path,
        "exists": exists,
    }))
    .into_response()
}

/// 把配置 JSON patch 映射成 `config.ini` 的 (段, 键, 值) 写入列表。
///
/// 独立成纯函数：每个键落在哪个段由这里唯一决定，便于对映射做单测。
fn config_patch_to_writes(patch: &serde_json::Value) -> Vec<(String, String, String)> {
    // (section, key, value)
    let mut writes: Vec<(String, String, String)> = Vec::new();
    let push_str =
        |writes: &mut Vec<(String, String, String)>, section: &str, key: &str, value: &str| {
            writes.push((section.to_owned(), key.to_owned(), value.to_owned()));
        };
    for (key, section) in [
        ("signal", "Service"),
        ("control_server_url", "Service"),
        ("user_token", "Service"),
        ("relay_servers", "Service"),
        ("mode", "Service"),
        ("node_id", "Gui"),
        ("loglevel", "Gui"),
    ] {
        if let Some(value) = patch.get(key).and_then(|value| value.as_str()) {
            push_str(&mut writes, section, key, value);
        }
    }
    if let Some(value) = patch.get("page_size").and_then(|value| value.as_u64()) {
        push_str(&mut writes, "Gui", "page_size", &value.to_string());
    }
    if let Some(wireguard) = patch.get("wireguard") {
        if let Some(enabled) = wireguard.get("enabled").and_then(|value| value.as_bool()) {
            push_str(
                &mut writes,
                "Wireguard",
                "enabled",
                if enabled { "1" } else { "0" },
            );
        }
        if let Some(backend) = wireguard.get("backend").and_then(|value| value.as_str()) {
            push_str(&mut writes, "Wireguard", "backend", backend);
        }
        if let Some(mtu) = wireguard.get("mtu").and_then(|value| value.as_u64()) {
            push_str(&mut writes, "Wireguard", "mtu", &mtu.to_string());
        }
    }
    if let Some(publish) = patch.get("publish") {
        for key in ["enabled", "show_advanced_protocols"] {
            if let Some(value) = publish.get(key).and_then(|value| value.as_bool()) {
                push_str(&mut writes, "Publish", key, if value { "1" } else { "0" });
            }
        }
    }
    if let Some(traffic) = patch.get("traffic") {
        if let Some(enabled) = traffic.get("enabled").and_then(|value| value.as_bool()) {
            push_str(
                &mut writes,
                "Traffic",
                "enabled",
                if enabled { "1" } else { "0" },
            );
        }
    }
    if let Some(http) = patch.get("http") {
        if let Some(enabled) = http.get("enabled").and_then(|value| value.as_bool()) {
            push_str(
                &mut writes,
                "Http",
                "enabled",
                if enabled { "1" } else { "0" },
            );
        }
        for key in [
            "http_listen",
            "https_listen",
            "base_domain",
            "cert_mode",
            "cert_file",
            "key_file",
            "turn_sni",
            "acme_email",
            "acme_extra_domains",
            "acme_ca",
            "dns_provider",
            "dnspod_secret_id",
            "dnspod_secret_key",
            "acme_cert_dir",
        ] {
            if let Some(value) = http.get(key).and_then(|value| value.as_str()) {
                push_str(&mut writes, "Http", key, value);
            }
        }
    }
    if let Some(turn) = patch.get("turn") {
        if let Some(enabled) = turn.get("enabled").and_then(|value| value.as_bool()) {
            push_str(
                &mut writes,
                "Turn",
                "enabled",
                if enabled { "1" } else { "0" },
            );
        }
        for key in [
            "udp_listen",
            "tcp_listen",
            "internal_tcp_listen",
            "external_ip",
            "realm",
            "username",
            "password",
            "static_auth_secret",
        ] {
            if let Some(value) = turn.get(key).and_then(|value| value.as_str()) {
                push_str(&mut writes, "Turn", key, value);
            }
        }
        for key in ["relay_port_begin", "relay_port_end"] {
            if let Some(value) = turn.get(key).and_then(|value| value.as_u64()) {
                push_str(&mut writes, "Turn", key, &value.to_string());
            }
        }
    }
    if let Some(server) = patch.get("server") {
        for key in ["ipv4", "ipv6", "domain"] {
            if let Some(value) = server.get(key).and_then(|value| value.as_str()) {
                push_str(&mut writes, "Server", key, value);
            }
        }
        for key in ["port_begin", "port_end"] {
            if let Some(value) = server.get(key).and_then(|value| value.as_u64()) {
                push_str(&mut writes, "Server", key, &value.to_string());
            }
        }
    }

    writes
}

/// 写入配置：接收扁平的 JSON patch，按已知键映射到 `config.ini` 的段/键。
async fn api_config_save(State(state): State<WebState>, body: String) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    let patch: serde_json::Value = match serde_json::from_str(&body) {
        Ok(patch) => patch,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                tf(
                    "Invalid configuration format: {error}",
                    &[("error", &error.to_string())],
                ),
            )
                .into_response();
        }
    };

    let writes = config_patch_to_writes(&patch);
    if writes.is_empty() {
        return Json(serde_json::json!({ "saved": false, "reason": tr("Nothing to save") }))
            .into_response();
    }
    let pairs: Vec<(&str, &str, &str)> = writes
        .iter()
        .map(|(section, key, value)| (section.as_str(), key.as_str(), value.as_str()))
        .collect();
    match appconfig::update_file_values(path, &pairs) {
        Ok(()) => Json(serde_json::json!({ "saved": true })).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            tf(
                "Failed to write the configuration: {error}",
                &[("error", &format!("{error:#}"))],
            ),
        )
            .into_response(),
    }
}

/// 单条命令：请求体就是 `IpcCommand` 的 JSON。
async fn api_call(State(state): State<WebState>, body: String) -> Response {
    let command: ipc::IpcCommand = match serde_json::from_str(&body) {
        Ok(command) => command,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                tf(
                    "Invalid command format: {error}",
                    &[("error", &error.to_string())],
                ),
            )
                .into_response();
        }
    };
    // 请求序号仅用于 IPC 客户端配对，这里不需要，固定为 0。
    let request = ipc::IpcRequest::new(0, command);
    match state.handler.handle(request).await {
        Ok(payload) => Json(payload).into_response(),
        Err(message) => (StatusCode::BAD_REQUEST, message).into_response(),
    }
}

async fn ws_events(ws: WebSocketUpgrade, State(state): State<WebState>) -> Response {
    let receiver = state.events.subscribe();
    ws.on_upgrade(move |socket| push_events(socket, receiver))
}

/// 把守护进程事件逐条推给浏览器（文本帧 JSON）。
async fn push_events(mut socket: WebSocket, mut receiver: broadcast::Receiver<ipc::IpcEvent>) {
    loop {
        tokio::select! {
            event = receiver.recv() => match event {
                Ok(event) => {
                    let text = serde_json::to_string(&event).unwrap_or_default();
                    if socket.send(Message::Text(text)).await.is_err() {
                        break;
                    }
                }
                // 客户端处理慢导致丢帧：跳过，继续推后续事件。
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            // 忽略浏览器上行（当前没有上行事件；收到关闭则退出）。
            incoming = socket.recv() => match incoming {
                Some(Ok(_)) => continue,
                _ => break,
            },
        }
    }
}

// —— 登录验证 ——

fn session_cookie(token: &str) -> String {
    format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=43200",
        auth::SESSION_COOKIE
    )
}

fn clear_cookie() -> String {
    format!(
        "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0",
        auth::SESSION_COOKIE
    )
}

fn auth_error_response(error: auth::AuthError) -> Response {
    let message = error.message();
    let retry_after = error.retry_after();
    match error {
        auth::AuthError::Locked { .. } => {
            let mut response = (StatusCode::TOO_MANY_REQUESTS, message).into_response();
            if let Some(seconds) = retry_after {
                if let Ok(value) = header::HeaderValue::from_str(&seconds.to_string()) {
                    response.headers_mut().insert(header::RETRY_AFTER, value);
                }
            }
            response
        }
        auth::AuthError::Unauthorized(_) => (StatusCode::UNAUTHORIZED, message).into_response(),
        auth::AuthError::BadRequest(_) => (StatusCode::BAD_REQUEST, message).into_response(),
        auth::AuthError::NotInitialized => {
            (StatusCode::PRECONDITION_REQUIRED, message).into_response()
        }
        auth::AuthError::Disabled => (StatusCode::FORBIDDEN, message).into_response(),
        auth::AuthError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, message).into_response(),
    }
}

#[derive(Deserialize)]
struct SetupBody {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

#[derive(Deserialize)]
struct ResetBody {
    username: String,
    recovery_code: String,
    password: String,
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

/// 当前登录状态（登录页用它决定显示「登录 / 首次设置 / 已登录」）。
async fn api_auth_status(State(state): State<WebState>, headers: HeaderMap) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return Json(serde_json::json!({
            "enabled": false,
            "initialized": false,
            "authenticated": false,
            "username": "",
        }))
        .into_response();
    };
    let token = token_from_headers(&headers);
    Json(auth::status(path, state.auth.as_ref(), token.as_deref())).into_response()
}

/// 首次设置账号：写入凭据，返回一次性恢复码，并直接登录。
async fn api_auth_setup(State(state): State<WebState>, Json(body): Json<SetupBody>) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    match auth::setup(path, &body.username, &body.password) {
        Ok(result) => {
            let token = state
                .auth
                .lock()
                .map(|mut guard| guard.open_session())
                .unwrap_or_default();
            (
                [(header::SET_COOKIE, session_cookie(&token))],
                Json(serde_json::json!({
                    "username": result.username,
                    "recovery_code": result.recovery_code,
                })),
            )
                .into_response()
        }
        Err(error) => auth_error_response(error),
    }
}

/// 登录：校验凭据并下发会话 Cookie（失败会按指数退避锁定）。
async fn api_auth_login(State(state): State<WebState>, Json(body): Json<LoginBody>) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    match auth::login(path, state.auth.as_ref(), &body.username, &body.password) {
        Ok(result) => (
            [(header::SET_COOKIE, session_cookie(&result.token))],
            Json(serde_json::json!({ "username": result.username })),
        )
            .into_response(),
        Err(error) => auth_error_response(error),
    }
}

/// 登出：废弃当前会话并清 Cookie。
async fn api_auth_logout(State(state): State<WebState>, headers: HeaderMap) -> Response {
    if let Some(token) = token_from_headers(&headers) {
        auth::logout(state.auth.as_ref(), &token);
    }
    (
        [(header::SET_COOKIE, clear_cookie())],
        Json(serde_json::json!({ "ok": true })),
    )
        .into_response()
}

/// 用恢复码重置账号：成功后下发新的恢复码（旧码作废），需重新登录。
async fn api_auth_reset(State(state): State<WebState>, Json(body): Json<ResetBody>) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    match auth::reset(
        path,
        state.auth.as_ref(),
        &body.username,
        &body.recovery_code,
        &body.password,
    ) {
        Ok(result) => Json(serde_json::json!({
            "username": result.username,
            "recovery_code": result.recovery_code,
            "reset": true,
        }))
        .into_response(),
        Err(error) => auth_error_response(error),
    }
}

/// 开启/关闭登录验证（需已登录；未初始化时不允许关闭）。
async fn api_auth_enabled(
    State(state): State<WebState>,
    Json(body): Json<EnabledBody>,
) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    if !body.enabled && !auth::initialized(path) {
        return (
            StatusCode::BAD_REQUEST,
            tr("No sign-in account has been set up yet; cannot disable sign-in verification"),
        )
            .into_response();
    }
    match auth::set_enabled(path, state.auth.as_ref(), body.enabled) {
        Ok(()) => Json(serde_json::json!({ "enabled": body.enabled })).into_response(),
        Err(error) => auth_error_response(error),
    }
}

// —— 路由功能（OpenWrt 专属）——

#[cfg(feature = "openwrt-web")]
fn json_result(result: Result<serde_json::Value, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(message) => (StatusCode::BAD_REQUEST, message).into_response(),
    }
}

#[cfg(feature = "openwrt-web")]
async fn api_router_status() -> Response {
    json_result(router::status().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_wan_get() -> Response {
    json_result(router::wan_get().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_wan_set(Json(body): Json<router::WanInput>) -> Response {
    json_result(router::wan_set(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_lan_get() -> Response {
    json_result(router::lan_get().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_lan_set(Json(body): Json<router::LanInput>) -> Response {
    json_result(router::lan_set(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_wifi_get() -> Response {
    json_result(router::wifi_get().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_wifi_set(Json(body): Json<router::WifiInput>) -> Response {
    json_result(router::wifi_set(body).await)
}

#[cfg(feature = "openwrt-web")]
#[derive(Deserialize)]
struct ScanQuery {
    #[serde(default)]
    band: Option<String>,
}

#[cfg(feature = "openwrt-web")]
async fn api_router_wifi_scan(Query(query): Query<ScanQuery>) -> Response {
    json_result(router::wifi_scan(query.band.as_deref()).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_interfaces() -> Response {
    json_result(router::interfaces_list().await)
}

/// 终端：以 root 身份执行一条 shell 命令。
#[cfg(feature = "openwrt-web")]
async fn api_router_exec(
    State(state): State<WebState>,
    headers: HeaderMap,
    Json(body): Json<router::ExecInput>,
) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    let auth_enabled = appconfig::Config::load(path)
        .map(|config| config.auth.enabled)
        .unwrap_or(false);
    if !auth_enabled || !auth::initialized(path) {
        return (
            StatusCode::FORBIDDEN,
            tr("The terminal requires sign-in verification to be enabled and a signed-in session (Settings → Sign-in verification)"),
        )
            .into_response();
    }
    let authenticated = token_from_headers(&headers).is_some_and(|token| {
        state
            .auth
            .lock()
            .map(|mut guard| guard.authenticated(&token))
            .unwrap_or(false)
    });
    if !authenticated {
        return (
            StatusCode::UNAUTHORIZED,
            tr("Not signed in or the session has expired"),
        )
            .into_response();
    }
    json_result(router::exec(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_routes() -> Response {
    json_result(router::routes_list().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_route_add(Json(body): Json<router::RouteInput>) -> Response {
    json_result(router::route_add(body).await)
}

#[cfg(feature = "openwrt-web")]
#[derive(Deserialize)]
struct SectionBody {
    section: String,
}

#[cfg(feature = "openwrt-web")]
async fn api_router_route_delete(Json(body): Json<SectionBody>) -> Response {
    json_result(router::route_delete(&body.section).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_forwards() -> Response {
    json_result(router::forwards_list().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_forward_add(Json(body): Json<router::ForwardInput>) -> Response {
    json_result(router::forward_add(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_forward_delete(Json(body): Json<SectionBody>) -> Response {
    json_result(router::forward_delete(&body.section).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_dhcp_hosts() -> Response {
    json_result(router::dhcp_hosts_list().await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_dhcp_host_add(Json(body): Json<router::DhcpHostInput>) -> Response {
    json_result(router::dhcp_host_add(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_dhcp_host_delete(Json(body): Json<SectionBody>) -> Response {
    json_result(router::dhcp_host_delete(&body.section).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_diag(Json(body): Json<router::DiagInput>) -> Response {
    json_result(router::diagnose(body).await)
}

#[cfg(feature = "openwrt-web")]
async fn api_router_packages() -> Response {
    json_result(router::packages_list().await)
}

/// OpenWrt 更新检查：调用设备上的 `taromesh-update check`，由脚本按本机
/// 已安装版本和 CPU 架构查询更新入口并返回 JSON 清单。
///
/// 浏览器界面使用同源接口：OpenWrt 页面通常经 HTTP 局域网地址访问，
/// 直连 HTTPS 更新站点会被 CORS 拦截，且浏览器无法可靠提供 opkg 架构。
#[cfg(feature = "openwrt-web")]
async fn api_update_check(State(state): State<WebState>) -> Response {
    // 32 位 MIPS 目标没有 64 位原生原子操作；用 portable-atomic（原生平台零成本）。
    use portable_atomic::{AtomicU64, Ordering};
    static CHECK_SEQ: AtomicU64 = AtomicU64::new(0);
    let script = PathBuf::from("/usr/sbin/taromesh-update");
    if !script.is_file() {
        return (
            StatusCode::NOT_FOUND,
            tr("The update script is not installed on this device"),
        )
            .into_response();
    }
    let check_file = std::env::temp_dir().join(format!(
        "taromesh-update-check-{}-{}.json",
        std::process::id(),
        CHECK_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut command = tokio::process::Command::new(&script);
    command
        .arg("check")
        .env("TAROMESH_UPDATE_CHECK_FILE", &check_file)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(path) = state.config_path.as_ref() {
        command.env("TAROMESH_CONFIG", path);
    }
    let output =
        match tokio::time::timeout(std::time::Duration::from_secs(30), command.output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(error)) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    tf(
                        "Failed to start the updater: {error}",
                        &[("error", &error.to_string())],
                    ),
                )
                    .into_response();
            }
            Err(_) => {
                return (StatusCode::GATEWAY_TIMEOUT, tr("Update check timed out")).into_response();
            }
        };
    let body = std::fs::read(&check_file);
    let _ = std::fs::remove_file(&check_file);
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if !stdout.is_empty() {
            stdout
        } else if !stderr.is_empty() {
            stderr
        } else {
            format!("taromesh-update exited with {}", output.status)
        };
        return (StatusCode::BAD_GATEWAY, detail).into_response();
    }
    let Ok(body) = body else {
        return (
            StatusCode::BAD_GATEWAY,
            tr("Update check returned no manifest"),
        )
            .into_response();
    };
    match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(manifest) => Json(manifest).into_response(),
        Err(error) => {
            tracing::warn!(%error, "更新检查清单不是有效 JSON");
            (StatusCode::BAD_GATEWAY, tr("Invalid update check response")).into_response()
        }
    }
}

/// 后台执行 OpenWrt 自动更新脚本（下载/校验/opkg 安装，独立于数据面）。
///
/// 前端的「检查更新」与启动自动检查在需要强制/一键更新时调用这里；
/// 更新脚本重启服务会导致本连接断开，客户端随后重新连接即可。
#[cfg(feature = "openwrt-web")]
async fn api_update_apply(State(state): State<WebState>) -> Response {
    use std::sync::atomic::{AtomicBool, Ordering};
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Json(serde_json::json!({
            "accepted": false,
            "message": tr("An update is already in progress"),
        }))
        .into_response();
    }
    let script = PathBuf::from("/usr/sbin/taromesh-update");
    if !script.is_file() {
        RUNNING.store(false, Ordering::SeqCst);
        return (
            StatusCode::NOT_FOUND,
            tr("The update script is not installed on this device"),
        )
            .into_response();
    }
    let mut command = std::process::Command::new(&script);
    command.arg("apply");
    if let Some(path) = state.config_path.as_ref() {
        command.env("TAROMESH_CONFIG", path);
    }
    // 输出落日志文件，便于排查（脚本本身只写 stdout）。
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/taromesh-update.log")
        .ok();
    match log.and_then(|file| file.try_clone().ok()) {
        Some(file) => {
            if let Ok(stderr) = file.try_clone() {
                command.stdout(std::process::Stdio::from(file));
                command.stderr(std::process::Stdio::from(stderr));
            }
        }
        None => {
            command.stdout(std::process::Stdio::null());
            command.stderr(std::process::Stdio::null());
        }
    }
    command.stdin(std::process::Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
                RUNNING.store(false, Ordering::SeqCst);
            });
            Json(serde_json::json!({ "accepted": true })).into_response()
        }
        Err(error) => {
            RUNNING.store(false, Ordering::SeqCst);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                tf(
                    "Failed to start the updater: {error}",
                    &[("error", &error.to_string())],
                ),
            )
                .into_response()
        }
    }
}

#[cfg(feature = "openwrt-web")]
#[derive(Deserialize)]
struct PackageBody {
    action: String,
    name: String,
}

#[cfg(feature = "openwrt-web")]
async fn api_router_package_change(Json(body): Json<PackageBody>) -> Response {
    json_result(router::package_change(&body.action, &body.name).await)
}

#[derive(Serialize)]
struct SettingsView {
    listen: String,
    auth_enabled: bool,
    auth_initialized: bool,
}

async fn api_router_settings_get(State(state): State<WebState>) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    let config = appconfig::Config::load(path).unwrap_or_default();
    Json(SettingsView {
        listen: config.web.listen,
        auth_enabled: config.auth.enabled,
        auth_initialized: auth::initialized(path),
    })
    .into_response()
}

#[derive(Deserialize)]
struct SettingsBody {
    #[serde(default)]
    listen: Option<String>,
    #[serde(default)]
    auth_enabled: Option<bool>,
}

async fn api_router_settings_set(
    State(state): State<WebState>,
    Json(body): Json<SettingsBody>,
) -> Response {
    let Some(path) = state.config_path.as_ref() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            tr("Configuration file does not exist"),
        )
            .into_response();
    };
    let mut listen_value: Option<String> = None;
    let mut restart_required = false;
    if let Some(listen) = body.listen.as_ref() {
        let listen = listen.trim();
        if listen.parse::<std::net::SocketAddr>().is_err() {
            return (
                StatusCode::BAD_REQUEST,
                tr("The listen address must be IP:port, e.g. 0.0.0.0:7081"),
            )
                .into_response();
        }
        let current = appconfig::Config::load(path)
            .map(|config| config.web.listen)
            .unwrap_or_default();
        if current != listen {
            restart_required = true;
        }
        listen_value = Some(listen.to_owned());
    }
    if let Some(enabled) = body.auth_enabled {
        if !enabled && !auth::initialized(path) {
            return (
                StatusCode::BAD_REQUEST,
                tr("No sign-in account has been set up yet; cannot disable sign-in verification"),
            )
                .into_response();
        }
        if let Err(error) = auth::set_enabled(path, state.auth.as_ref(), enabled) {
            return auth_error_response(error);
        }
    }
    if let Some(listen) = listen_value {
        if let Err(error) = appconfig::update_file_value(path, "Web", "listen", &listen) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                tf(
                    "Failed to write the configuration: {error}",
                    &[("error", &format!("{error:#}"))],
                ),
            )
                .into_response();
        }
    }
    Json(serde_json::json!({
        "saved": true,
        "restart_required": restart_required,
    }))
    .into_response()
}
#[cfg(test)]
mod config_patch_tests {
    use super::*;

    /// 转成 `(段, 键) -> 值`，方便按段/键断言。
    fn writes_map(
        writes: &[(String, String, String)],
    ) -> std::collections::HashMap<(String, String), String> {
        writes
            .iter()
            .map(|(section, key, value)| ((section.clone(), key.clone()), value.clone()))
            .collect()
    }

    /// `[Publish]` 的开关必须落到 Publish 段：布尔写成 1/0。
    #[test]
    fn publish_switches_map_to_publish_section() {
        let writes = config_patch_to_writes(&serde_json::json!({
            "publish": { "enabled": false, "show_advanced_protocols": true }
        }));
        let map = writes_map(&writes);
        assert_eq!(
            map.get(&("Publish".into(), "enabled".into()))
                .map(String::as_str),
            Some("0")
        );
        assert_eq!(
            map.get(&("Publish".into(), "show_advanced_protocols".into()))
                .map(String::as_str),
            Some("1"),
        );

        let writes = config_patch_to_writes(&serde_json::json!({
            "publish": { "show_advanced_protocols": false }
        }));
        let map = writes_map(&writes);
        assert_eq!(
            map.get(&("Publish".into(), "show_advanced_protocols".into()))
                .map(String::as_str),
            Some("0"),
        );
        // 没给的键不该凭空生成写入。
        assert!(!map.contains_key(&("Publish".into(), "enabled".into())));
    }

    /// 未知键静默忽略，不产生写入。
    #[test]
    fn unknown_keys_are_dropped() {
        let writes = config_patch_to_writes(&serde_json::json!({
            "publish": { "nonsense": true },
            "unknown_top_level": 1,
        }));
        assert!(writes.is_empty());
    }

    #[test]
    fn traffic_switch_maps_to_traffic_section() {
        let writes = config_patch_to_writes(&serde_json::json!({
            "traffic": { "enabled": false }
        }));
        let map = writes_map(&writes);
        assert_eq!(
            map.get(&("Traffic".into(), "enabled".into()))
                .map(String::as_str),
            Some("0")
        );
        let writes = config_patch_to_writes(&serde_json::json!({
            "traffic": { "enabled": true }
        }));
        let map = writes_map(&writes);
        assert_eq!(
            map.get(&("Traffic".into(), "enabled".into()))
                .map(String::as_str),
            Some("1")
        );
    }
}
