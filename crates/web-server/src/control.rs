//! Two-tier control plane: a Web Server-hosted WebSocket signal endpoint.

use std::sync::Arc;

use axum::{
    body::Body,
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    extract::State,
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    response::IntoResponse,
    Json,
};
use dashmap::DashMap;
use shared_control::protocol::{
    PeerStateEvent, ServerNodeInfo, SignalMessage, CONTROL_PLANE_SIGNAL_ID,
};
use tokio::sync::{mpsc, Notify};
use tower::ServiceExt;
use tracing::{debug, info, warn};

use crate::{register_server_node_for_control, ServerRegisterRequest};

/// One live peer WebSocket.
#[derive(Clone)]
pub struct ControlPeer {
    pub tx: mpsc::UnboundedSender<Message>,
    pub kick: Arc<Notify>,
}

pub type ControlPeers = Arc<DashMap<String, ControlPeer>>;

/// 单条 WS 连接的 Web API 中转速限（每分钟），与独立 Signal 保持一致。
const RELAY_PER_CONNECTION_PER_MIN: u32 = 120;

pub fn new_peer_map() -> ControlPeers {
    Arc::new(DashMap::new())
}

/// `GET /ws` for the two-tier control plane.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<crate::AppState>,
    connect: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let remote_ip = connect
        .map(|axum::extract::ConnectInfo(addr)| {
            let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
            common::resolve_client_ip(
                addr.ip(),
                header("x-forwarded-for"),
                header("x-real-ip"),
            )
        })
        .unwrap_or_default();
    ws.on_upgrade(move |socket| handle_socket(socket, state, remote_ip))
}

async fn handle_socket(mut socket: WebSocket, state: crate::AppState, remote_ip: String) {
    let (sender, mut receiver) = mpsc::unbounded_channel::<Message>();
    let kick = Arc::new(Notify::new());
    let mut registered: Option<(String, u64)> = None;
    // 单连接中转计数（固定 1 分钟窗口）。
    let mut relay_window = std::time::Instant::now();
    let mut relay_count: u32 = 0;

    loop {
        tokio::select! {
            _ = kick.notified() => {
                info!(remote_ip, "control-plane peer 被管理端断开");
                break;
            }
            outbound = receiver.recv() => {
                match outbound {
                    Some(message) => {
                        if socket.send(message).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                let Message::Text(text) = message else {
                    // Ping/Pong/Binary: no control-plane payload.
                    continue;
                };
                let Ok(message) = serde_json::from_str::<SignalMessage>(&text) else {
                    warn!(remote_ip, "control-plane WebSocket 收到无法解析的帧");
                    continue;
                };
                match message {
                    SignalMessage::Register { peer_id, token, server, device } => {
                        let connected_at = unix_now();
                        let mut server_info = server.clone();
                        let mut rejection = None;
                        if let Some(info) = server_info.as_mut() {
                            backfill_server_address(info, &remote_ip);
                            let request = ServerRegisterRequest {
                                peer_id: peer_id.clone(),
                                signal_id: CONTROL_PLANE_SIGNAL_ID.to_owned(),
                                token: token.clone().unwrap_or_default(),
                                addr4: info.addr4.clone(),
                                addr6: info.addr6.clone(),
                                domain: info.domain.clone(),
                                port_range_begin: info.port_range_begin,
                                port_range_end: info.port_range_end,
                                observed_ip: remote_ip.clone(),
                            };
                            let (status, Json(response)) =
                                register_server_node_for_control(state.clone(), request).await;
                            if status.is_success() && response.success {
                                server_info = response.server;
                            } else {
                                rejection = Some(response.message);
                            }
                        }
                        // 普通 Peer 的身份校验：已绑定用户的 peer_id 只能由
                        if server_info.is_none() {
                            if let Err(message) = crate::check_peer_registration(
                                &state,
                                &peer_id,
                                token.as_deref().unwrap_or_default(),
                            )
                            .await
                            {
                                warn!(%peer_id, %message, "control-plane 注册校验被拒绝");
                                rejection = Some(message);
                            }
                        }
                        if let Some(message) = rejection {
                            let _ = send_register_success(
                                &sender,
                                false,
                                Some(message),
                                None,
                                &remote_ip,
                            );
                            continue;
                        }

                        // A connection may re-register under a new id. Drop its
                        if let Some((previous, previous_at)) =
                            registered.replace((peer_id.clone(), connected_at))
                        {
                            if previous != peer_id
                                && unregister(&state, &previous, &sender)
                            {
                                mark_offline(&state, &previous, &remote_ip, previous_at).await;
                            }
                        }

                        let conflict = state
                            .control_peers
                            .get(&peer_id)
                            .is_some_and(|existing| !existing.tx.same_channel(&sender));
                        if !conflict {
                            if let Some(previous) = state.control_peers.insert(
                                peer_id.clone(),
                                ControlPeer {
                                    tx: sender.clone(),
                                    kick: Arc::clone(&kick),
                                },
                            ) {
                                if !Arc::ptr_eq(&previous.kick, &kick) {
                                    warn!(%peer_id, "control-plane peer 已被新连接接管，踢掉旧连接");
                                    previous.kick.notify_one();
                                }
                            }
                            mark_online(&state, &peer_id, &remote_ip, connected_at, &device).await;
                        }
                        let _ = send_register_success(
                            &sender,
                            conflict,
                            None,
                            server_info,
                            &remote_ip,
                        );
                        if !conflict {
                            // The client also performs bind+me over WebRequest;
                            if let Some(token) = token {
                                if !token.trim().is_empty() {
                                    let state = state.clone();
                                    let peer_id = peer_id.clone();
                                    tokio::spawn(async move {
                                        let body = serde_json::json!({ "token": token }).to_string();
                                        let _ = local_web_request(
                                            &state,
                                            &peer_id,
                                            "POST",
                                            "/api/v1/users/bind",
                                            &Default::default(),
                                            &body,
                                        )
                                        .await;
                                    });
                                }
                            }
                        }
                    }
                    SignalMessage::SdpOffer { ref to, .. }
                    | SignalMessage::SdpAnswer { ref to, .. }
                    | SignalMessage::IceCandidate { ref to, .. }
                    | SignalMessage::QuicHello { ref to, .. } => {
                        if !forward_to_peer(&state, to, &message) {
                            let _ = sender.send(Message::Text(
                                serde_json::to_string(&SignalMessage::Error {
                                    message: format!("目标 Peer {to} 不在线"),
                                })
                                .unwrap_or_default(),
                            ));
                        }
                    }
                    SignalMessage::WebRequest {
                        request_id,
                        method,
                        path,
                        body,
                        headers,
                    } => {
                        if relay_window.elapsed() >= std::time::Duration::from_secs(60) {
                            relay_window = std::time::Instant::now();
                            relay_count = 0;
                        }
                        if relay_count >= RELAY_PER_CONNECTION_PER_MIN {
                            let _ = sender.send(Message::Text(
                                serde_json::to_string(&SignalMessage::WebResponse {
                                    request_id,
                                    status: 429,
                                    body: r#"{"success":false,"message":"中转请求过于频繁，请稍后再试"}"#
                                        .to_owned(),
                                })
                                .unwrap_or_default(),
                            ));
                            continue;
                        }
                        relay_count += 1;
                        let state = state.clone();
                        let peer_id = registered
                            .as_ref()
                            .map(|(id, _)| id.clone())
                            .unwrap_or_default();
                        let sender = sender.clone();
                        tokio::spawn(async move {
                            let (status, response_body) = if path == "/api/v1/peers/status"
                            {
                                peer_status(&state, &body)
                            } else if !web_request_allowed(&method, &path) {
                                (
                                    403,
                                    serde_json::json!({
                                        "success": false,
                                        "message": "该接口不在控制面白名单内",
                                    })
                                    .to_string(),
                                )
                            } else {
                                local_web_request(
                                    &state, &peer_id, &method, &path, &headers, &body,
                                )
                                .await
                            };
                            let _ = sender.send(Message::Text(
                                serde_json::to_string(&SignalMessage::WebResponse {
                                    request_id,
                                    status,
                                    body: response_body,
                                })
                                .unwrap_or_default(),
                            ));
                        });
                    }
                    SignalMessage::PeerCommandResult { .. } => {
                        // The standalone control plane has no separate Signal
                    }
                    SignalMessage::RegisterSuccess { .. }
                    | SignalMessage::WebResponse { .. }
                    | SignalMessage::PeerCommand { .. }
                    | SignalMessage::Error { .. } => {
                        debug!("control-plane 忽略客户端上行的管理员/回执帧");
                    }
                }
            }
        }
    }

    if let Some((peer_id, connected_at)) = registered {
        // Only the connection that still owns the map entry may publish an
        if unregister(&state, &peer_id, &sender) {
            mark_offline(&state, &peer_id, &remote_ip, connected_at).await;
        }
    }
}

fn send_register_success(
    sender: &mpsc::UnboundedSender<Message>,
    conflict: bool,
    error: Option<String>,
    server: Option<ServerNodeInfo>,
    remote_ip: &str,
) -> bool {
    let message = SignalMessage::RegisterSuccess {
        stuns: common::stun_servers_from_env(),
        conflict,
        // 二级控制面（内置在 Web Server）的拒绝几乎都是凭据/归属类永久
        retriable: false,
        error,
        support: support_contact(),
        server,
        public_ip: remote_ip.to_owned(),
    };
    sender
        .send(Message::Text(
            serde_json::to_string(&message).unwrap_or_default(),
        ))
        .is_ok()
}

/// 支持联系方式（与 `GET /api/v1/support` 同源的环境变量）。
fn support_contact() -> Option<common::SupportContact> {
    let read = |key: &str| {
        std::env::var(key)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let contact = common::SupportContact {
        email: read("TAROMESH_SUPPORT_EMAIL"),
        phone: read("TAROMESH_SUPPORT_PHONE"),
    };
    (!contact.is_empty()).then_some(contact)
}

fn forward_to_peer(state: &crate::AppState, target: &str, message: &SignalMessage) -> bool {
    let Some(peer) = state.control_peers.get(target) else {
        return false;
    };
    let Ok(json) = serde_json::to_string(message) else {
        return false;
    };
    peer.tx.send(Message::Text(json)).is_ok()
}

fn unregister(
    state: &crate::AppState,
    peer_id: &str,
    sender: &mpsc::UnboundedSender<Message>,
) -> bool {
    if let Some(entry) = state.control_peers.get(peer_id) {
        if !entry.tx.same_channel(sender) {
            return false;
        }
    }
    state.control_peers.remove(peer_id).is_some()
}

async fn mark_online(
    state: &crate::AppState,
    peer_id: &str,
    remote_ip: &str,
    connected_at: u64,
    device: &common::ClientDeviceInfo,
) {
    let event = PeerStateEvent {
        peer_id: peer_id.to_owned(),
        remote_ip: remote_ip.to_owned(),
        is_online: true,
        connected_at,
        signal_id: CONTROL_PLANE_SIGNAL_ID.to_owned(),
    };
    state.online.insert(peer_id.to_owned(), event);
    if let Err(error) = state
        .db
        .upsert_peer(peer_id, remote_ip, true, connected_at as i64)
        .await
    {
        warn!(%peer_id, %error, "控制面在线状态落库失败");
    }
    if !device.is_empty() {
        if let Err(error) = state.db.upsert_peer_device(peer_id, device).await {
            warn!(%peer_id, %error, "控制面设备信息落库失败");
        }
    }
    state.commercial.audit("peer_online", peer_id, remote_ip);
}

async fn mark_offline(state: &crate::AppState, peer_id: &str, remote_ip: &str, connected_at: u64) {
    if let Some(mut event) = state.online.get_mut(peer_id) {
        event.is_online = false;
        event.remote_ip = remote_ip.to_owned();
        event.connected_at = connected_at;
    } else {
        state.online.insert(
            peer_id.to_owned(),
            PeerStateEvent {
                peer_id: peer_id.to_owned(),
                remote_ip: remote_ip.to_owned(),
                is_online: false,
                connected_at,
                signal_id: CONTROL_PLANE_SIGNAL_ID.to_owned(),
            },
        );
    }
    if let Err(error) = state
        .db
        .upsert_peer(peer_id, remote_ip, false, unix_now() as i64)
        .await
    {
        warn!(%peer_id, %error, "控制面离线状态落库失败");
    }
    state.commercial.audit("peer_offline", peer_id, remote_ip);
}

fn peer_status(state: &crate::AppState, body: &str) -> (u16, String) {
    peer_status_from(body, |id| state.control_peers.contains_key(id))
}

/// Answer a peer-status query against any online predicate.
fn peer_status_from(body: &str, is_online: impl Fn(&str) -> bool) -> (u16, String) {
    #[derive(serde::Deserialize)]
    struct StatusQuery {
        #[serde(default)]
        peer_ids: Vec<String>,
    }
    let Ok(query) = serde_json::from_str::<StatusQuery>(body) else {
        return (
            400,
            r#"{"success":false,"message":"查询请求体无法解析"}"#.to_owned(),
        );
    };
    let mut online: Vec<String> = query
        .peer_ids
        .into_iter()
        .filter(|id| !id.is_empty())
        .filter(|id| is_online(id))
        .collect();
    online.sort();
    online.dedup();
    (200, serde_json::json!({ "online": online }).to_string())
}

/// Route a peer's WebRequest through the already-built axum Router.
async fn local_web_request(
    state: &crate::AppState,
    peer_id: &str,
    method: &str,
    path: &str,
    headers: &std::collections::BTreeMap<String, String>,
    body: &str,
) -> (u16, String) {
    let Some(api) = state.local_api.get() else {
        return (
            503,
            r#"{"success":false,"message":"控制面 API 尚未就绪"}"#.to_owned(),
        );
    };
    let Ok(method) = method.parse::<axum::http::Method>() else {
        return (
            400,
            r#"{"success":false,"message":"HTTP 方法非法"}"#.to_owned(),
        );
    };
    // 身份要带持有证明：Web Server 的 trusted_peer_id 会校验签名，
    let Some(signature) = common::peer_auth::sign(state.internal_token.value(), peer_id) else {
        return (
            403,
            r#"{"success":false,"message":"未注册的连接或内部密钥缺失，不能发起中转请求"}"#
                .to_owned(),
        );
    };
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "control-plane.local")
        .header("X-Peer-Id", peer_id)
        .header(common::peer_auth::SIGNATURE_HEADER, signature);
    if !body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    for (name, value) in headers {
        // Same fail-closed rule as the three-tier Signal relay: only the
        if name.eq_ignore_ascii_case("x-user-type") {
            if let Ok(value) = HeaderValue::from_str(value) {
                request = request.header("X-User-Type", value);
            }
        }
    }
    let Ok(request) = request.body(Body::from(body.to_owned())) else {
        return (
            400,
            r#"{"success":false,"message":"请求构造失败"}"#.to_owned(),
        );
    };
    let response = match api.clone().oneshot(request).await {
        Ok(response) => response,
        Err(error) => {
            warn!(%peer_id, %error, "控制面进程内 API 调用失败");
            return (
                502,
                r#"{"success":false,"message":"控制面 API 调用失败"}"#.to_owned(),
            );
        }
    };
    let status = response.status().as_u16();
    match axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024).await {
        Ok(bytes) => (status, String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) => {
            warn!(%peer_id, %error, "读取控制面 API 应答失败");
            (
                StatusCode::BAD_GATEWAY.as_u16(),
                r#"{"success":false,"message":"控制面应答读取失败"}"#.to_owned(),
            )
        }
    }
}

fn web_request_allowed(method: &str, path: &str) -> bool {
    // API surface used by the peer during bootstrap and normal operation.
    if path.starts_with("/api/v1/internal/") || path == "/ws" {
        return false;
    }
    matches!(
        (method, path),
        ("GET", "/api/v1/policy")
            | ("POST", "/api/v1/users/bind")
            | ("GET", "/api/v1/users/me")
            | ("POST", "/api/v1/services/register")
            | ("POST", "/api/v1/services/lookup")
            | ("POST", "/api/v1/peers/virtual-ip")
            | ("POST", "/api/v1/peers/allocate-id")
            | ("POST", "/api/v1/peers/node-info")
            | ("POST", "/api/v1/users/peers")
            | ("POST", "/api/v1/users/register")
            | ("POST", "/api/v1/users/login")
            | ("POST", "/api/v1/users/forgot")
            | ("POST", "/api/v1/users/reset")
            | ("POST", "/api/v1/users/email")
            | ("POST", "/api/v1/servers/list")
            | ("POST", "/api/v1/servers/port-check")
    )
}

fn backfill_server_address(info: &mut ServerNodeInfo, remote_ip: &str) {
    let ip = remote_ip.parse::<std::net::IpAddr>().ok();
    match ip {
        Some(std::net::IpAddr::V4(v4)) if info.addr4.trim().is_empty() => {
            info.addr4 = v4.to_string()
        }
        Some(std::net::IpAddr::V6(v6)) if info.addr6.trim().is_empty() => {
            info.addr6 = v6.to_string()
        }
        _ => {}
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_request_allowlist_matches_peer_surface() {
        assert!(web_request_allowed("GET", "/api/v1/policy"));
        assert!(web_request_allowed("POST", "/api/v1/users/bind"));
        assert!(web_request_allowed("POST", "/api/v1/services/register"));
        assert!(web_request_allowed("POST", "/api/v1/peers/node-info"));
        assert!(web_request_allowed("POST", "/api/v1/servers/port-check"));

        // Management and internal endpoints are never callable by a peer,
        assert!(!web_request_allowed(
            "POST",
            "/api/v1/internal/server/register"
        ));
        assert!(!web_request_allowed("POST", "/api/v1/internal/peer_event"));
        assert!(!web_request_allowed("GET", "/ws"));
        // Policy writes require an administrator session, not a peer socket.
        assert!(!web_request_allowed("POST", "/api/v1/policy"));
        // Unknown routes and method confusion stay closed.
        assert!(!web_request_allowed("GET", "/api/v1/users/bind"));
        assert!(!web_request_allowed("GET", "/api/v1/unknown"));
    }

    #[test]
    fn peer_status_filters_sorts_and_deduplicates() {
        let (status, body) = peer_status_from(r#"{"peer_ids":["b","a","b","","offline"]}"#, |id| {
            matches!(id, "a" | "b")
        });
        assert_eq!(status, 200);
        assert_eq!(body, r#"{"online":["a","b"]}"#);

        let (status, _) = peer_status_from("not json", |_| true);
        assert_eq!(status, 400);

        let (status, body) = peer_status_from("{}", |_| true);
        assert_eq!(status, 200);
        assert_eq!(body, r#"{"online":[]}"#);
    }

    #[test]
    fn server_address_backfill_only_fills_empty_family() {
        let mut info = ServerNodeInfo::default();
        backfill_server_address(&mut info, "203.0.113.7");
        assert_eq!(info.addr4, "203.0.113.7");
        assert_eq!(info.addr6, "");

        backfill_server_address(&mut info, "2001:db8::1");
        assert_eq!(info.addr4, "203.0.113.7");
        assert_eq!(info.addr6, "2001:db8::1");

        let mut explicit = ServerNodeInfo {
            addr4: "198.51.100.9".into(),
            ..Default::default()
        };
        backfill_server_address(&mut explicit, "203.0.113.7");
        assert_eq!(explicit.addr4, "198.51.100.9");

        // An unparsable source address must not erase or invent anything.
        backfill_server_address(&mut explicit, "not-an-ip");
        assert_eq!(explicit.addr4, "198.51.100.9");
        assert_eq!(explicit.addr6, "");
    }
}
