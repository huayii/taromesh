//! 信令链路与经信令中转的 Web 请求：客户端与外界通信的全部出口。

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use client::policy::{parse_policy_response, PolicyManager};
use common::i18n::{tf, tr};
use futures_util::{SinkExt, StreamExt};
use shared_control::protocol::{ServerNodeInfo, SignalMessage};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot},
};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{self, client::IntoClientRequest, error::ProtocolError, Message},
    MaybeTlsStream, WebSocketStream,
};
use tracing::{info, warn};

/// 信令 WebSocket 的具体类型（可能带 TLS）。
pub type SignalSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// 信令读侧允许连续跳过的瞬时错误次数上限；超过即判定连接真的断了。
pub const MAX_WS_TRANSIENT_FAILURES: u32 = 5;

/// 服务端观察到的本端外网 IP（注册时由注册回执带回）。
static PUBLIC_IP: StdMutex<String> = StdMutex::new(String::new());

/// 应用开发商/服务提供商的支持联系方式（注册回执下发）。
static SUPPORT_CONTACT: StdMutex<Option<common::SupportContact>> = StdMutex::new(None);

/// 记录注册回执下发的支持联系方式；`None` 表示服务端未配置。
pub fn record_support(contact: Option<common::SupportContact>) {
    if let Ok(mut slot) = SUPPORT_CONTACT.lock() {
        *slot = contact;
    }
}

/// 取当前已知的支持联系方式（未配置/未下发时为 `None`）。
pub fn support_contact() -> Option<common::SupportContact> {
    SUPPORT_CONTACT.lock().ok().and_then(|slot| slot.clone())
}

/// 记录服务端/STUN 观察到的本端外网 IP。
pub fn record_public_ip(value: &str) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let public = is_public_ip(value);
    if let Ok(mut slot) = PUBLIC_IP.lock() {
        let existing_public = is_public_ip(&slot);
        if public || slot.is_empty() || !existing_public {
            *slot = value.to_owned();
        }
    }
}

/// 是否是"值得展示"的公网地址（排除回环、私有/共享网段与链路本地）。
fn is_public_ip(value: &str) -> bool {
    match value.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            let octets = ip.octets();
            // 100.64.0.0/10（运营商级 NAT）不属于 RFC1918，但同样不是公网。
            let shared = octets[0] == 100 && (64..=127).contains(&octets[1]);
            !(ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || shared)
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            let segments = ip.segments();
            let unique_local = (segments[0] & 0xfe00) == 0xfc00;
            let link_local = (segments[0] & 0xffc0) == 0xfe80;
            !(ip.is_loopback() || ip.is_unspecified() || unique_local || link_local)
        }
        Err(_) => false,
    }
}

/// 读取最近一次注册回执带回的外网 IP；尚未注册或旧服务端不返回时为空串。
pub fn public_ip() -> String {
    PUBLIC_IP
        .lock()
        .map(|value| value.clone())
        .unwrap_or_default()
}

/// 信令断线重连的退避参数：首次 1s，之后逐次翻倍，封顶 30s。
pub const RECONNECT_BASE_DELAY: Duration = Duration::from_secs(1);
pub const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(30);

/// 连接信令 WebSocket 并完成注册（`Register` 消息）。
pub async fn connect_and_register_signal(
    signal_url: &str,
    peer_id: &str,
    verify_token: &Option<String>,
    server: Option<ServerNodeInfo>,
) -> Result<SignalSocket> {
    let (mut ws, _) = connect_signal_socket(signal_url).await?;
    send_signal(
        &mut ws,
        &SignalMessage::Register {
            peer_id: peer_id.to_owned(),
            token: verify_token.clone(),
            server,
            device: crate::device_info::current(),
        },
    )
    .await
    .context(tr("Failed to send the signaling registration message"))?;
    Ok(ws)
}

/// 注册结果：冲突 / 被拒绝 / Server 节点回填信息。
#[derive(Debug, Clone, Default)]
pub struct RegisterOutcome {
    /// 该 `peer_id` 已被**另一条连接**占用，调用方必须换 ID（向服务端
    pub conflict: bool,
    /// 服务端**拒绝**了本次注册（`Some(消息)`）：例如 Server 节点的
    pub rejected: Option<String>,
    /// 拒绝是否可重试（`true` = 上游/网络暂不可用，退避重试；`false` =
    pub retriable: bool,
    /// 服务端下发的支持联系方式（未配置时为 `None`）。
    pub support: Option<common::SupportContact>,
    /// Server 节点注册成功后服务端回填的最终信息（地址已补全）。
    pub server: Option<ServerNodeInfo>,
}

/// 向 Signal 注册并等待注册回执。
pub async fn register_peer(
    ws: &mut SignalSocket,
    peer_id: &str,
    verify_token: &Option<String>,
    prelude: &mut VecDeque<String>,
    server: Option<ServerNodeInfo>,
) -> Result<RegisterOutcome> {
    const REGISTER_TIMEOUT: Duration = Duration::from_secs(10);

    send_signal(
        ws,
        &SignalMessage::Register {
            peer_id: peer_id.to_owned(),
            token: verify_token.clone(),
            server,
            device: crate::device_info::current(),
        },
    )
    .await
    .context(tr("Failed to send the signaling registration message"))?;

    let deadline = tokio::time::Instant::now() + REGISTER_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!(
                "{}",
                tr("Timed out waiting for the signaling registration acknowledgement")
            );
        }
        match tokio::time::timeout(remaining, ws.next()).await {
            Err(_) => anyhow::bail!(
                "{}",
                tr("Timed out waiting for the signaling registration acknowledgement")
            ),
            Ok(None) => anyhow::bail!("{}", tr("The signaling connection is closed")),
            Ok(Some(Err(error))) => {
                return Err(anyhow::Error::new(error).context(tr(
                    "Failed to read the signaling registration acknowledgement",
                )))
            }
            Ok(Some(Ok(Message::Close(_)))) => anyhow::bail!(
                "{}",
                tr("The signaling connection was closed by the remote end")
            ),
            Ok(Some(Ok(Message::Text(text)))) => {
                match serde_json::from_str::<SignalMessage>(&text) {
                    Ok(SignalMessage::RegisterSuccess {
                        conflict,
                        error,
                        retriable,
                        support,
                        server,
                        public_ip,
                        ..
                    }) => {
                        record_public_ip(&public_ip);
                        record_support(support.clone());
                        return Ok(RegisterOutcome {
                            conflict,
                            rejected: error,
                            retriable,
                            support,
                            server,
                        });
                    }
                    // 不是回执的帧（SDP Offer / ICE / Web 响应……）原样压进
                    _ => prelude.push_back(text),
                }
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// 客户端信任 Signal 的自签 CA 所用的环境变量。
pub const SIGNAL_CA_ENV: &str = "TAROMESH_SIGNAL_CA_FILE";

/// 建立信令 WebSocket 连接：`wss://` 走 rustls 校验证书，`ws://` 走明文。
async fn connect_signal_socket(
    signal_url: &str,
) -> Result<(
    WebSocketStream<MaybeTlsStream<TcpStream>>,
    tungstenite::handshake::client::Response,
)> {
    let scheme_ends_tls = signal_url.starts_with("wss://") || signal_url.starts_with("https://");
    if !scheme_ends_tls {
        return connect_async(signal_url)
            .await
            .context(tr("Failed to connect to the signaling WebSocket"));
    }
    let ca = std::env::var(SIGNAL_CA_ENV).with_context(|| {
        tf(
            "A custom CA is required for wss; set {env}",
            &[("env", SIGNAL_CA_ENV)],
        )
    })?;
    let ca_path = std::path::PathBuf::from(ca);
    let config = common::tls::client_config(Some(&ca_path)).with_context(|| {
        tf(
            "Failed to load the Signal CA certificate: {path}",
            &[("path", &ca_path.display().to_string())],
        )
    })?;
    let request = signal_url
        .into_client_request()
        .context(tr("Failed to build the signaling WebSocket request"))?;
    let (ws, response) = tokio_tungstenite::connect_async_tls_with_config(
        request,
        None,
        false,
        Some(tokio_tungstenite::Connector::Rustls(config)),
    )
    .await
    .context(tr("Failed to connect to the signaling WSS"))?;
    Ok((ws, response))
}

/// 断线后按指数退避重连信令，直到成功为止。
pub async fn connect_with_backoff(
    signal_url: &str,
    peer_id: &str,
    verify_token: &Option<String>,
    server: Option<ServerNodeInfo>,
    delay: &mut Duration,
) -> Result<SignalSocket> {
    // 本轮调用里是否已经失败过：只有失败之后才需要退避等待。
    let mut attempted = false;
    loop {
        // 移动端宿主（VpnService / Network Extension）可能在信令不可达时
        if crate::daemon::restart_requested() {
            bail!(
                "{}",
                tr("Exit/restart requested; stopping signaling reconnection")
            );
        }
        if attempted {
            info!(?delay, "信令断线，按退避间隔尝试重连");
            tokio::select! {
                _ = tokio::time::sleep(*delay) => {}
                _ = crate::daemon::wait_for_restart() => {
                    bail!("{}", tr("Exit/restart requested; stopping signaling reconnection"));
                }
            }
            if crate::daemon::restart_requested() {
                bail!(
                    "{}",
                    tr("Exit/restart requested; stopping signaling reconnection")
                );
            }
        } else {
            info!(%peer_id, "信令断线，立即重连（首次尝试不退避）");
        }
        attempted = true;
        match connect_and_register_signal(signal_url, peer_id, verify_token, server.clone()).await {
            Ok(ws) => {
                info!(%peer_id, "信令重连成功，已重新注册");
                *delay = RECONNECT_BASE_DELAY;
                return Ok(ws);
            }
            Err(error) => {
                // `%error` 只打印最外层上下文（“连接信令 WSS 失败”）；
                warn!(
                    error = %format!("{error:#}"),
                    delay_secs = delay.as_secs(),
                    "信令重连失败，继续退避重试"
                );
                *delay = (*delay * 2).min(RECONNECT_MAX_DELAY);
            }
        }
    }
}

/// 向信令 WebSocket 写一条消息；瞬时错误（ICMP 回灌 / 对端正常关闭）只
pub async fn send_signal(ws: &mut SignalSocket, message: &SignalMessage) -> Result<()> {
    const SEND_TIMEOUT: Duration = Duration::from_secs(5);
    let text = serde_json::to_string(message)?;
    match tokio::time::timeout(SEND_TIMEOUT, ws.send(Message::Text(text))).await {
        Ok(Ok(())) => Ok(()),
        // 10054 / 对端已关闭：跳过这一条即可。信令链路的真正死亡随后会被
        Ok(Err(error)) if is_transient_signal_error(&error) => {
            warn!(%error, "信令消息发送遇到瞬时错误，已跳过");
            Ok(())
        }
        Ok(Err(error)) => Err(error).context("信令 WebSocket 发送失败"),
        Err(_) => {
            warn!("发送信令帧超时（5s），已丢弃；事件循环继续");
            Ok(())
        }
    }
}

/// WebSocket 层的瞬时错误：底层 I/O 的 ICMP 回灌（WSAECONNRESET 等），
pub fn is_transient_signal_error(error: &tungstenite::Error) -> bool {
    match error {
        tungstenite::Error::Io(io) => client::is_transient_io_error(io),
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => true,
        // 服务端重启时最常见的一种：TCP 被直接断掉，没走 WebSocket 的
        tungstenite::Error::Protocol(ProtocolError::ResetWithoutClosingHandshake) => true,
        _ => false,
    }
}

// ---------- 经信令中转请求 Web Server ----------

/// 中转请求的 pending 表：`request_id` → 应答通道（HTTP 状态码, 正文）。
pub type PendingWeb = Arc<std::sync::Mutex<HashMap<String, oneshot::Sender<(u16, String)>>>>;

/// 经 Signal 中转调用 Web Server（白名单内的接口），同步等待应答。
pub async fn web_request(
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending: &PendingWeb,
    method: &str,
    path: &str,
    body: &str,
) -> std::result::Result<(u16, String), String> {
    web_request_with_headers(ws_out_tx, pending, method, path, &BTreeMap::new(), body).await
}

/// [`web_request`] 的带头版本：白名单放行的请求头（当前仅 `X-User-Type`）
pub async fn web_request_with_headers(
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending: &PendingWeb,
    method: &str,
    path: &str,
    headers: &BTreeMap<String, String>,
    body: &str,
) -> std::result::Result<(u16, String), String> {
    web_request_with_headers_timeout(
        ws_out_tx,
        pending,
        method,
        path,
        headers,
        body,
        Duration::from_secs(5),
    )
    .await
}

/// 带自定义超时的中转请求：连通性探测这类「只想知道通不通」的调用用短
pub async fn web_request_with_timeout(
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending: &PendingWeb,
    method: &str,
    path: &str,
    body: &str,
    timeout: Duration,
) -> std::result::Result<(u16, String), String> {
    web_request_with_headers_timeout(
        ws_out_tx,
        pending,
        method,
        path,
        &BTreeMap::new(),
        body,
        timeout,
    )
    .await
}

async fn web_request_with_headers_timeout(
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending: &PendingWeb,
    method: &str,
    path: &str,
    headers: &BTreeMap<String, String>,
    body: &str,
    timeout: Duration,
) -> std::result::Result<(u16, String), String> {
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let (tx, rx) = oneshot::channel();
    pending
        .lock()
        .expect("pending 表锁")
        .insert(request_id.clone(), tx);
    ws_out_tx
        .send(SignalMessage::WebRequest {
            request_id: request_id.clone(),
            method: method.to_owned(),
            path: path.to_owned(),
            body: body.to_owned(),
            headers: headers.clone(),
        })
        .map_err(|_| tr("The signaling outbound channel is closed").to_owned())?;
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(_)) => Err(tr("The relay response channel was closed early").to_owned()),
        Err(_) => {
            pending.lock().expect("pending 表锁").remove(&request_id);
            Err(tr("Timed out waiting for the relay response").to_owned())
        }
    }
}

/// 启动期经信令中转的**同步** Web 请求：事件循环尚未接管，本函数直接
pub async fn startup_web_request(
    ws: &mut SignalSocket,
    prelude: &mut VecDeque<String>,
    method: &str,
    path: &str,
    headers: &BTreeMap<String, String>,
    body: &str,
) -> std::result::Result<(u16, String), String> {
    const WEB_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let message = SignalMessage::WebRequest {
        request_id: request_id.clone(),
        method: method.to_owned(),
        path: path.to_owned(),
        body: body.to_owned(),
        headers: headers.clone(),
    };
    send_signal(ws, &message)
        .await
        .map_err(|error| error.to_string())?;
    let deadline = tokio::time::Instant::now() + WEB_REQUEST_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err("启动期中转请求等待超时".to_owned());
        }
        let next = tokio::time::timeout(remaining, ws.next()).await;
        match next {
            Err(_) => return Err("启动期中转请求等待超时".to_owned()),
            Ok(None) => return Err(tr("The signaling connection is closed").to_owned()),
            Ok(Some(Err(error))) => return Err(format!("信令读取失败: {error}")),
            Ok(Some(Ok(Message::Close(_)))) => {
                return Err("信令连接已被对端关闭".to_owned());
            }
            Ok(Some(Ok(Message::Text(text)))) => {
                match serde_json::from_str::<SignalMessage>(&text) {
                    Ok(SignalMessage::WebResponse {
                        request_id: received,
                        status,
                        body,
                    }) if received == request_id => return Ok((status, body)),
                    // 其余帧（注册回执 / SDP / ICE / 无主应答……）原样
                    _ => prelude.push_back(text),
                }
            }
            // Ping/Pong/Binary：启动期不需要，忽略（tungstenite 自动应 Pong）。
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// 经信令中转访问 Web Server 的两种投递方式（统一入口）。
pub enum WebRelay<'a> {
    Startup {
        ws: &'a mut SignalSocket,
        prelude: &'a mut VecDeque<String>,
    },
    Background {
        tx: &'a mpsc::UnboundedSender<SignalMessage>,
        pending: &'a PendingWeb,
    },
}

impl WebRelay<'_> {
    /// 发起一次中转请求并同步等待应答（状态码, 正文）。
    pub async fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &BTreeMap<String, String>,
        body: &str,
    ) -> std::result::Result<(u16, String), String> {
        match self {
            WebRelay::Startup { ws, prelude } => {
                startup_web_request(&mut **ws, &mut **prelude, method, path, headers, body).await
            }
            WebRelay::Background { tx, pending } => {
                web_request_with_headers(*tx, *pending, method, path, headers, body).await
            }
        }
    }
}

/// `/api/v1/users/me` 应答中的用户（绑定链路的验证依据）。
#[derive(serde::Deserialize)]
struct MyUser {
    account: String,
    role: String,
}

/// `UserOpResponse` 中与本客户端相关的部分。
#[derive(serde::Deserialize)]
struct MyUserResponse {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    user: Option<MyUser>,
}

/// 解析身份验证应答；`success` 为假或缺少用户详情都视为失败。
fn parse_my_user(body: &str) -> Result<MyUser> {
    let response: MyUserResponse = serde_json::from_str(body)?;
    if !response.success {
        bail!("应答标记为失败");
    }
    response.user.context("应答缺少用户详情")
}

/// 解析 `/users/me` 应答中的账号与角色。
pub fn parse_account_and_role(body: &str) -> Option<(String, String)> {
    let user = parse_my_user(body).ok()?;
    Some((user.account, user.role))
}

/// 拉取并记录应用品牌信息（About 页面 / 动态图标）。
pub async fn fetch_branding(
    ws_out_tx: &mpsc::UnboundedSender<SignalMessage>,
    pending_web: &PendingWeb,
) {
    match web_request(ws_out_tx, pending_web, "GET", "/api/v1/branding", "").await {
        Ok((status, text)) if (200..300).contains(&status) => {
            match serde_json::from_str::<common::Branding>(&text) {
                Ok(branding) => {
                    tracing::info!(
                        name = %branding.name,
                        email = %branding.email,
                        phone = %branding.phone,
                        text = %branding.text,
                        logo_len = branding.logo_base64.len(),
                        "品牌信息已更新"
                    );
                    crate::branding::record(branding)
                }
                Err(error) => warn!(%error, "品牌信息应答无法解析，沿用内置默认值"),
            }
        }
        Ok((status, _)) => warn!(status, "拉取品牌信息失败，沿用内置默认值"),
        Err(error) => warn!(%error, "拉取品牌信息失败，沿用内置默认值"),
    }
}

/// 注册成功后的完整认证链：绑定 token → 查询自己的用户信息 →
pub async fn verify_identity(
    token: String,
    ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
    pending_web: PendingWeb,
    policy_manager: Arc<PolicyManager>,
    bound_account: Arc<std::sync::Mutex<Option<String>>>,
) {
    let bind_body = serde_json::json!({ "token": token }).to_string();
    match web_request(
        &ws_out_tx,
        &pending_web,
        "POST",
        "/api/v1/users/bind",
        &bind_body,
    )
    .await
    {
        Ok((status, body)) if (200..300).contains(&status) => {
            info!(body = %body, "已绑定用户");
        }
        Ok((status, body)) => {
            warn!(status, body = %body, "绑定用户失败");
            // 4xx 是服务端对这份凭据的**明确否定**（不存在 / 已失效 /
            if (400..500).contains(&status) {
                if crate::friendly_error::is_account_disabled(&body) {
                    crate::startup_error::record(
                        "registration",
                        &crate::friendly_error::account_disabled(),
                    );
                    return;
                }
                let brief: String = body.trim().chars().take(160).collect();
                crate::startup_error::record(
                    "registration",
                    &format!(
                        "绑定凭据无效：{brief}。请在「用户」页重新登录或填写有效 Token，然后重启后台服务。"
                    ),
                );
            }
        }
        Err(error) => warn!(%error, "绑定用户失败"),
    }
    // 身份验证：能答出账号/角色就证明绑定链路（注册上报或 bind）已走通。
    match web_request(&ws_out_tx, &pending_web, "GET", "/api/v1/users/me", "").await {
        Ok((200, body)) => match parse_my_user(&body) {
            Ok(user) => {
                // 记录绑定账号：发布服务时随 PublishService 携带，
                *bound_account.lock().expect("账户锁") = Some(user.account.clone());
                // 绑定即同步：按角色拉取该用户套餐的策略并热更新，
                let user_type = common::policy_user_type_for_role(&user.role);
                let mut headers = BTreeMap::new();
                headers.insert("X-User-Type".to_owned(), user_type.to_owned());
                let policy = match web_request_with_headers(
                    &ws_out_tx,
                    &pending_web,
                    "GET",
                    "/api/v1/policy",
                    &headers,
                    "",
                )
                .await
                {
                    Ok((status, body)) => parse_policy_response(status, &body),
                    Err(error) => {
                        warn!(%error, "按用户套餐拉取策略失败，降级为 no_user");
                        parse_policy_response(502, &error)
                    }
                };
                let quota = policy.max_connections;
                policy_manager.update_policy(policy);
                info!(
                    account = %user.account,
                    role = %user.role,
                    user_type,
                    quota,
                    "[Auth & Bind] 当前 Peer 已以用户 [{}] 身份成功上线并同步云端策略！（角色: {}, 配额: {quota}连接）",
                    user.account,
                    user.role
                );
            }
            Err(error) => warn!(%error, body = %body, "身份验证应答无法解析"),
        },
        Ok((status, body)) => {
            if crate::friendly_error::is_account_disabled(&body) {
                crate::startup_error::record(
                    "registration",
                    &crate::friendly_error::account_disabled(),
                );
            }
            warn!(status, body = %body, "身份验证未通过");
        }
        Err(error) => warn!(%error, "身份验证请求失败"),
    }
    // 绑定校验完成后再拉一次品牌信息：Web Server 可按部署/用户下发定制的
    fetch_branding(&ws_out_tx, &pending_web).await;
}

/// `/api/v1/services/register` 应答中与凭据相关的部分。
#[derive(serde::Deserialize)]
struct ServiceRegistrationResponse {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    id: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    message: String,
}

/// 解析注册应答；`success` 为假或缺少 id/password 都视为失败。
pub fn parse_registration_response(body: &str) -> Result<(String, String)> {
    let response: ServiceRegistrationResponse = serde_json::from_str(body)?;
    if !response.success {
        bail!("应答标记为失败: {}", response.message);
    }
    if response.id.is_empty() || response.password.is_empty() {
        bail!("应答缺少 id/password 凭据");
    }
    Ok((response.id, response.password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_response_requires_both_credentials() {
        let (id, password) =
            parse_registration_response(r#"{"success":true,"id":"123456789","password":"secret"}"#)
                .expect("完整应答应解析");
        assert_eq!(id, "123456789");
        assert_eq!(password, "secret");

        assert!(
            parse_registration_response(r#"{"success":true,"id":"123456789"}"#).is_err(),
            "缺 password 必须失败"
        );
        assert!(
            parse_registration_response(r#"{"success":false,"message":"bad"}"#).is_err(),
            "success=false 必须失败"
        );
        assert!(parse_registration_response("not json").is_err());
    }

    #[test]
    fn account_and_role_ignore_failed_or_incomplete_bodies() {
        let body = r#"{"success":true,"user":{"account":"alice","role":"VIP"}}"#;
        assert_eq!(
            parse_account_and_role(body),
            Some(("alice".to_owned(), "VIP".to_owned()))
        );
        assert_eq!(
            parse_account_and_role(r#"{"success":false,"user":null}"#),
            None
        );
        assert_eq!(parse_account_and_role(r#"{"success":true}"#), None);
    }

    #[test]
    fn connection_closed_and_reset_are_transient() {
        assert!(is_transient_signal_error(
            &tungstenite::Error::ConnectionClosed
        ));
        assert!(is_transient_signal_error(&tungstenite::Error::Protocol(
            ProtocolError::ResetWithoutClosingHandshake
        )));
        // 协议错误（例如对端发来非法帧）不应该触发无限重连。
        assert!(!is_transient_signal_error(&tungstenite::Error::Protocol(
            ProtocolError::WrongHttpMethod
        )));
    }
}
