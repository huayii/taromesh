mod assets;
mod audit;
mod config;
mod control;
mod mailer;
mod ratelimit;
mod storage;
mod update;
mod virtual_ip;

use std::{
    collections::{HashMap, HashSet},
    env,
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, Method, StatusCode},
    middleware,
    response::IntoResponse,
    routing::{delete, get, post, put},
    Json, Router,
};
use common::i18n::{tf, tr};
use common::{default_relay_servers, stun_servers_from_env};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use shared_control::protocol::{
    CacheInvalidateRequest, PeerStateEvent, PolicyUpdatedEvent, RelayServer, ServerNodeInfo,
    SignalNodeAddr, SignalPeerSync, SignalRegisterAck, SignalRegisterRequest, StunServer,
    UserPolicy, NODE_TYPE_NODE, NODE_TYPE_SERVER,
};
use std::sync::Arc;
use tokio::sync::oneshot;
use tower_http::cors::{Any, CorsLayer};
use tracing::{debug, info, warn};

use crate::storage::{
    is_valid_role, Database, PeerBinding, SignalNodeRecord, UserRow, JWT_SECRET_ENV,
    SIGNAL_STATUS_OFFLINE, SIGNAL_STATUS_ONLINE,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer_id: String,
    pub role: String,
    pub user_type: String,
    pub public_address: String,
    pub policy: String,
    pub status: String,
    pub services: Vec<u16>,
    /// 节点类型：`node`（普通节点）/ `server`（Server 节点）。
    #[serde(default = "default_node_type")]
    pub node_type: String,
    /// 绑定用户（未绑定为空串）。前端据此显示归属，非管理员也只会看到
    #[serde(default)]
    pub account: String,
    /// 最近一次注册上报的客户端 APP 版本。
    #[serde(default)]
    pub app_version: String,
    /// 操作系统名称（Windows/macOS/Linux/Android/iOS）。
    #[serde(default)]
    pub os_name: String,
    /// 操作系统版本。
    #[serde(default)]
    pub os_version: String,
    /// 主网卡 MAC 地址。
    #[serde(default)]
    pub mac_address: String,
}

/// 节点类型的缺省值（老客户端/老库里没有这个概念）。
fn default_node_type() -> String {
    NODE_TYPE_NODE.to_owned()
}

/// `GET /api/v1/signals` 的单个 Signal 节点条目。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalInfo {
    pub id: String,
    pub address: String,
    pub status: String,
    pub last_sync_at: i64,
    /// 该 Signal 当前承载的**在线** Peer 数（按 `PeerStateEvent::signal_id`
    pub peer_count: usize,
}

/// 用户记录的对外形态：`token` 不出现在这里（凭据只在创建时回显一次），
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserView {
    pub account: String,
    pub email: String,
    pub phone: String,
    /// **此刻生效**的角色（VIP 到期后自动显示为 Free）。
    pub role: String,
    pub vip_level: i64,
    pub created_at: i64,
    /// VIP 到期时间（Unix 秒）；0 = 无。
    #[serde(default)]
    pub vip_expires_at: i64,
    /// VIP 剩余天数（向上取整）；非 VIP 为 `null`。
    #[serde(default)]
    pub vip_days_left: Option<i64>,
    /// 设置最后变更时间（客户端启动时据此判断是否需要重新加载）。
    #[serde(default)]
    pub settings_updated_at: i64,
    /// 管理员是否已禁用该账号（禁用后禁止登录/绑定/注册）。
    #[serde(default)]
    pub disabled: bool,
    pub peers: Vec<PeerRef>,
}

/// 用户关联的一条 Peer：`status` 取自实时在线池（`Online`/`Offline`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerRef {
    pub peer_id: String,
    pub status: String,
}

/// `POST /api/v1/users` 的创建请求；除 `account` 外全部可选。
#[derive(Debug, Clone, Deserialize)]
pub struct CreateUserRequest {
    pub account: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub vip_level: i64,
    #[serde(default)]
    pub token: String,
    /// 登录口令（可选）：留空 = 该账号只能用 token 绑定登录。
    #[serde(default)]
    pub password: String,
    /// VIP 有效期（天）。角色为 VIP 且未指定时默认 30 天。
    #[serde(default)]
    pub vip_days: i64,
}

/// VIP 未显式填写有效期时的默认天数。
pub(crate) const DEFAULT_VIP_DAYS: i64 = 30;

/// 计算 VIP 到期时间（Unix 秒）；非 VIP 返回 0。
fn vip_expiry_for(role: &str, vip_days: i64, now: i64) -> i64 {
    if !role.eq_ignore_ascii_case(storage::ROLE_VIP) {
        return 0;
    }
    let days = if vip_days > 0 {
        vip_days
    } else {
        DEFAULT_VIP_DAYS
    };
    now.saturating_add(days.saturating_mul(86_400))
}

/// 角色是否享有 VIP 等价能力（企业用户与 VIP 同策略，仅绑定节点数默认不限）。
fn role_has_vip_capabilities(role: &str) -> bool {
    matches!(
        common::policy_user_type_for_role(role),
        "vip_user" | "enterprise_user"
    )
}

/// 创建用户的响应：`user` 里回显一次 token，之后只能重新签发。
#[derive(Debug, Clone, Serialize)]
pub struct CreateUserResponse {
    pub success: bool,
    pub message: String,
    pub user: UserView,
    pub token: String,
}

/// `POST /api/v1/users/bind` 的请求体：只带 token，Peer 身份由
#[derive(Debug, Clone, Deserialize)]
pub struct BindUserRequest {
    pub token: String,
}

/// 绑定 / 身份验证的响应。
#[derive(Debug, Clone, Serialize)]
pub struct UserOpResponse {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserView>,
}

/// `POST /api/v1/internal/peers/sync`（全量对账快照）的应用结果。
#[derive(Debug, Clone, Serialize)]
pub struct PeerSyncResponse {
    pub success: bool,
    /// 快照里被置为上线的 Peer 数。
    pub upserted: usize,
    /// 归属本 Signal、但快照里已消失而被补标离线的 Peer 数。
    pub offline_marked: usize,
}

/// `POST /api/v1/peers/virtual-ip` 的应答：调用方 Peer 的虚拟 IPv4。
#[derive(Debug, serde::Serialize)]
pub struct VirtualIpView {
    pub success: bool,
    /// 点分十进制虚拟地址（如 `100.64.7.23`）；失败时为空串。
    pub virtual_ip: String,
    pub message: String,
}

/// `POST /api/v1/peers/allocate-id`：分配一个**全局唯一**的 Peer ID。
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct PeerIdView {
    pub success: bool,
    /// 分配到的 Peer ID（失败时为空）。
    pub peer_id: String,
    pub message: String,
}

/// `POST /api/v1/internal/server/register` 的请求体：Signal 代 Peer 申报
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ServerRegisterRequest {
    pub peer_id: String,
    pub signal_id: String,
    /// 注册到目标用户的凭据（`--user-token`）。
    #[serde(default)]
    pub token: String,
    #[serde(default)]
    pub addr4: String,
    #[serde(default)]
    pub addr6: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub port_range_begin: Option<u16>,
    #[serde(default)]
    pub port_range_end: Option<u16>,
    /// Signal 观察到的注册连接来源地址（客户端自己看不到的公网地址）。
    #[serde(default)]
    pub observed_ip: String,
}

/// Server 节点登记的应答。
#[derive(Debug, serde::Serialize)]
pub struct ServerRegisterResponse {
    pub success: bool,
    pub message: String,
    /// 登记后生效的节点信息（地址已回填、端口范围已记录）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerNodeInfo>,
}

/// `POST /api/v1/peers/node-info` 的请求体：批量查节点类型。
#[derive(Debug, serde::Deserialize)]
pub struct NodeInfoRequest {
    #[serde(default)]
    pub peer_ids: Vec<String>,
}

/// 单个节点的类型信息。
#[derive(Debug, serde::Serialize)]
pub struct NodeInfoEntry {
    pub peer_id: String,
    /// `node`（普通节点）/ `server`（Server 节点）。
    pub node_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub addr4: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub addr6: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub domain: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_range_begin: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_range_end: Option<u16>,
}

/// 批量节点类型查询的应答。
#[derive(Debug, serde::Serialize)]
pub struct NodeInfoResponse {
    pub success: bool,
    pub message: String,
    pub nodes: Vec<NodeInfoEntry>,
}

/// `POST /api/v1/users/register` 的请求体：自注册一个新用户。
#[derive(Debug, serde::Deserialize)]
pub struct RegisterUserRequest {
    /// 账号名（唯一）。
    pub account: String,
    /// 登录口令（会哈希后存库，不存明文）。
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
}

/// `POST /api/v1/users/register` 的应答。
#[derive(Debug, serde::Serialize)]
pub struct RegisterUserResponse {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// 新用户的绑定 token（**只在这里返回一次**）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// `POST /api/v1/users/peers` 的请求体：按 token 查该用户名下的节点。
#[derive(Debug, serde::Deserialize)]
pub struct UserPeersRequest {
    #[serde(default)]
    pub token: String,
}

/// 用户名下的一个节点。
#[derive(Debug, serde::Serialize)]
pub struct UserPeerEntry {
    pub peer_id: String,
    /// 是否在线（以 Signal 上报的在线表为准）。
    pub online: bool,
    /// 节点类型：`node` / `server`。
    pub node_type: String,
    pub remote_ip: String,
    /// 该节点注册的 `_wireguard` 组网服务 ID（可直接用于加入组网）；
    #[serde(default)]
    pub mesh_service_id: String,
}

/// `POST /api/v1/users/peers` 的应答。
#[derive(Debug, serde::Serialize)]
pub struct UserPeersResponse {
    pub success: bool,
    pub message: String,
    pub account: String,
    pub peers: Vec<UserPeerEntry>,
}

/// `POST /api/v1/servers/list` 的应答：可用作发布目标的 Server 节点。
#[derive(Debug, serde::Serialize)]
pub struct ServerListEntry {
    pub peer_id: String,
    pub online: bool,
    pub addr4: String,
    pub addr6: String,
    pub domain: String,
    pub port_range_begin: Option<u16>,
    pub port_range_end: Option<u16>,
    /// 该 Server 注册到哪个用户名下（`system_server` 是内置账号）。
    pub account: String,
}

/// `POST /api/v1/servers/list` 的应答。
#[derive(Debug, serde::Serialize)]
pub struct ServerListResponse {
    pub success: bool,
    pub message: String,
    pub servers: Vec<ServerListEntry>,
}

/// 公开查询接口的滥用防护参数（见 [`ratelimit`]）。
const LOOKUP_PER_CALLER_PER_MIN: u32 = 60;
const LOOKUP_GLOBAL_PER_MIN: u32 = 600;
const ALLOCATE_PER_CALLER_PER_MIN: u32 = 6;
const ALLOCATE_GLOBAL_PER_MIN: u32 = 120;
/// 自助注册的滥用防护：口令哈希是 bcrypt cost 12（单次约 250ms），
const REGISTER_PER_CALLER_PER_MIN: u32 = 3;
const REGISTER_GLOBAL_PER_MIN: u32 = 30;
/// 被动服务注册：每次签发 9 位全局 ID（可被枚举/占号），按 Peer 限流。
const SERVICE_REGISTER_PER_CALLER_PER_MIN: u32 = 10;
const SERVICE_REGISTER_GLOBAL_PER_MIN: u32 = 300;
/// 虚拟 IP 领取：同一 Peer 幂等（重复调用返回同一地址），6 次/分足够
const CLAIM_IP_PER_CALLER_PER_MIN: u32 = 6;
const CLAIM_IP_GLOBAL_PER_MIN: u32 = 120;
/// 单次批量查询的 id 上限：超过直接 400，避免一次请求把库扫一遍。
const MAX_LOOKUP_IDS: usize = 64;

/// 分配 Peer ID 的处理器。
async fn allocate_peer_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
) -> axum::response::Response {
    if let Some(retry) = throttled(
        &state.allocate_limits,
        &state.allocate_global_limits,
        &headers,
        connect,
    ) {
        warn!(%retry, "分配 Peer ID 触发限流");
        return ratelimit::too_many_requests(retry);
    }
    let view = match state.db.allocate_peer_id(unix_now()).await {
        Ok(peer_id) => {
            info!(%peer_id, "已分配 Peer ID");
            PeerIdView {
                success: true,
                peer_id,
                message: "Virtual IP assigned".into(),
            }
        }
        Err(error) => {
            warn!(%error, "分配 Peer ID 失败");
            PeerIdView {
                success: false,
                peer_id: String::new(),
                message: format!("分配失败: {error}"),
            }
        }
    };
    Json(view).into_response()
}

/// `POST /api/v1/internal/peer/register_check` 的请求体。
#[derive(Debug, Deserialize)]
struct PeerRegisterCheckRequest {
    peer_id: String,
    #[serde(default)]
    user_token: String,
}

#[derive(Debug, Serialize)]
struct PeerRegisterCheckResponse {
    success: bool,
    allowed: bool,
    message: String,
}

/// `POST /api/v1/internal/peer/register_check`：控制面注册前的身份校验。
async fn peer_register_check(
    State(state): State<AppState>,
    Json(request): Json<PeerRegisterCheckRequest>,
) -> (StatusCode, Json<PeerRegisterCheckResponse>) {
    match check_peer_registration(&state, &request.peer_id, &request.user_token).await {
        Ok(()) => (
            StatusCode::OK,
            Json(PeerRegisterCheckResponse {
                success: true,
                allowed: true,
                message: String::new(),
            }),
        ),
        Err(message) => (
            StatusCode::OK,
            Json(PeerRegisterCheckResponse {
                success: true,
                allowed: false,
                message,
            }),
        ),
    }
}

/// 注册校验的共用逻辑（HTTP 端点与二级控制面都走这里）。
pub(crate) async fn check_peer_registration(
    state: &AppState,
    peer_id: &str,
    user_token: &str,
) -> Result<(), String> {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("peer_id cannot be empty").to_owned());
    }
    // 临时 ID 不承载任何长期权限，放行（见 common::is_provisional_peer_id）。
    if common::is_provisional_peer_id(peer_id) {
        return Ok(());
    }
    let binding = state
        .db
        .binding_by_peer(peer_id)
        .await
        .map_err(|error| format!("读取 Peer 绑定失败: {error}"))?;
    let Some(binding) = binding else {
        // 未绑定：没有可被接管的账号。带禁用账号 token 的仍要拒绝，
        // 否则客户端重启后不会立刻显示"用户已禁用"。
        let token = user_token.trim();
        if !token.is_empty() {
            if let Ok(Some(user)) = state.db.token_owner(token).await {
                if user.disabled != 0 {
                    return Err(tr("Account is disabled").to_owned());
                }
            }
        }
        return Ok(());
    };
    let token = user_token.trim();
    if token.is_empty() {
        return Err(format!(
            "Peer {peer_id} 已绑定用户 {}，注册必须携带该用户的 token",
            binding.account
        ));
    }
    match state.db.token_owner(token).await {
        Ok(Some(user)) if user.account == binding.account => {
            if user.disabled != 0 {
                Err(tr("Account is disabled").to_owned())
            } else {
                Ok(())
            }
        }
        Ok(Some(user)) => Err(format!(
            "Peer {peer_id} 已绑定用户 {}，与 token 归属用户 {} 不一致",
            binding.account, user.account
        )),
        Ok(None) => Err("注册 token 无效或已失效".into()),
        Err(error) => Err(format!("读取用户失败: {error}")),
    }
}

/// `POST /api/v1/internal/server/register`：登记 Server 节点。
async fn register_server_node(
    State(state): State<AppState>,
    Json(request): Json<ServerRegisterRequest>,
) -> (StatusCode, Json<ServerRegisterResponse>) {
    register_server_node_impl(state, request, false).await
}

/// Trusted entry point for the Web Server's own `/ws` handler.
pub(crate) async fn register_server_node_for_control(
    state: AppState,
    request: ServerRegisterRequest,
) -> (StatusCode, Json<ServerRegisterResponse>) {
    register_server_node_impl(state, request, true).await
}

async fn register_server_node_impl(
    state: AppState,
    request: ServerRegisterRequest,
    trusted_control: bool,
) -> (StatusCode, Json<ServerRegisterResponse>) {
    let reject = |status: StatusCode, message: String| {
        (
            status,
            Json(ServerRegisterResponse {
                success: false,
                message,
                server: None,
            }),
        )
    };
    let peer_id = request.peer_id.trim();
    if peer_id.is_empty() {
        return reject(
            StatusCode::BAD_REQUEST,
            tr("peer_id cannot be empty").to_owned(),
        );
    }
    // —— Signal 身份校验（fail-closed）——
    let signal_id = request.signal_id.trim();
    // The standalone control plane has no separate Signal node. Its WebSocket
    if !trusted_control && !state.signal_whitelist.contains_key(signal_id) {
        warn!(%signal_id, %peer_id, "拒绝非白名单 Signal 的 Server 节点登记");
        return reject(
            StatusCode::FORBIDDEN,
            format!("Signal 节点 {signal_id} 不在接入白名单中"),
        );
    }
    // —— user_token 校验 ——
    let token = request.token.trim();
    if token.is_empty() {
        return reject(StatusCode::BAD_REQUEST, tr("Missing user_token").to_owned());
    }
    let user = match state.db.token_owner(token).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            warn!(%peer_id, "Server 节点注册的 user_token 无效或不存在");
            return reject(
                StatusCode::FORBIDDEN,
                "user_token 无效或不存在，注册失败".into(),
            );
        }
        Err(error) => {
            warn!(%error, %peer_id, "按 token 查找用户失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    };
    if user.disabled != 0 {
        return reject(StatusCode::FORBIDDEN, tr("Account is disabled").to_owned());
    }
    if !common::is_provisional_peer_id(peer_id) {
        if let Err(message) = check_binding_limit(&state, &user, Some(peer_id)).await {
            return reject(StatusCode::CONFLICT, message);
        }
    }
    // —— 归属一致性：已绑到别的用户就是"不匹配" ——
    match state.db.binding_by_peer(peer_id).await {
        Ok(Some(binding)) if binding.account != user.account => {
            warn!(
                %peer_id,
                bound = %binding.account,
                requested = %user.account,
                "Server 节点的 user_token 与既有绑定用户不匹配"
            );
            return reject(
                StatusCode::FORBIDDEN,
                format!(
                    "user_token 与该节点已绑定的用户 {} 不匹配，注册失败",
                    binding.account
                ),
            );
        }
        Ok(_) => {}
        Err(error) => {
            warn!(%error, %peer_id, "读取节点绑定失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    }
    // —— 落库：绑定 + Server 节点记录 ——
    let provisional = common::is_provisional_peer_id(peer_id);
    let now = unix_now();
    if !provisional {
        if let Err(error) = state.db.upsert_binding(peer_id, &user.account, now).await {
            warn!(%error, %peer_id, "写入 Server 节点用户绑定失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入数据库失败: {error}"),
            );
        }
    }
    let info = ServerNodeInfo {
        addr4: request.addr4.trim().to_owned(),
        addr6: request.addr6.trim().to_owned(),
        domain: request.domain.trim().to_owned(),
        port_range_begin: request.port_range_begin,
        port_range_end: request.port_range_end,
    };
    // 不拿 observed_ip 回填：Server 节点注册经 Signal 中转，服务端看到的
    if !provisional {
        if let Err(error) = state
            .db
            .upsert_server_node(peer_id, &info, &user.account, now)
            .await
        {
            warn!(%error, %peer_id, "写入 Server 节点记录失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入数据库失败: {error}"),
            );
        }
        // 同一账号、同一可达地址的旧 Peer 已离线 → 这是同一台机器的旧身份
        if !info.addr4.trim().is_empty() {
            retire_stale_server_identity(&state, &user.account, peer_id, info.addr4.trim()).await;
        }
    }
    info!(
        %peer_id,
        account = %user.account,
        addr4 = %info.addr4,
        addr6 = %info.addr6,
        domain = %info.domain,
        port_range = ?info.port_range(),
        "Server 节点已登记"
    );
    (
        StatusCode::OK,
        Json(ServerRegisterResponse {
            success: true,
            message: format!("Server 节点 {peer_id} 已注册到账号 {}", user.account),
            server: Some(info),
        }),
    )
}

/// 清理同一台机器因 Peer ID 漂移留下的旧身份。
async fn retire_stale_server_identity(
    state: &AppState,
    account: &str,
    current_peer: &str,
    addr4: &str,
) {
    let nodes = match state.db.list_server_nodes().await {
        Ok(nodes) => nodes,
        Err(error) => {
            warn!(%error, %current_peer, "读取 Server 节点列表失败，跳过旧身份清理");
            return;
        }
    };
    for node in nodes {
        let old = node.peer_id;
        if old == current_peer
            || node.token_account != account
            || node.addr4.trim().is_empty()
            || node.addr4.trim() != addr4
        {
            continue;
        }
        let online = state
            .online
            .get(&old)
            .map(|entry| entry.is_online)
            .unwrap_or(false);
        if online {
            continue;
        }
        match state.db.reassign_peer_services(&old, current_peer).await {
            Ok(moved) if moved > 0 => info!(
                old_peer = %old,
                %current_peer,
                moved,
                "旧身份的被动服务已迁移到当前 Peer"
            ),
            Ok(_) => {}
            Err(error) => {
                warn!(%error, old_peer = %old, %current_peer, "迁移旧身份被动服务失败");
                continue;
            }
        }
        if let Err(error) = state.db.remove_binding(&old).await {
            warn!(%error, old_peer = %old, "删除旧身份用户绑定失败");
        }
        if let Err(error) = state.db.delete_server_node(&old).await {
            warn!(%error, old_peer = %old, "删除旧身份 Server 节点记录失败");
        }
        if let Err(error) = state.db.delete_peer(&old).await {
            warn!(%error, old_peer = %old, "删除旧身份在线快照失败");
        }
        if let Err(error) = state.db.delete_peer_virtual_ip(&old).await {
            warn!(%error, old_peer = %old, "释放旧身份虚拟 IP 失败");
        }
        state.online.remove(&old);
        state.meta.remove(&old);
        info!(
            old_peer = %old,
            %current_peer,
            %account,
            %addr4,
            "已清理同一台机器漂移产生的旧 Peer 身份"
        );
    }
}

/// `POST /api/v1/users/register`：自注册一个新用户，返回它的绑定 token。
async fn register_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
    Json(request): Json<RegisterUserRequest>,
) -> (StatusCode, Json<RegisterUserResponse>) {
    let fail = |status: StatusCode, message: String| {
        (
            status,
            Json(RegisterUserResponse {
                success: false,
                message,
                account: None,
                token: None,
            }),
        )
    };
    if let Some(retry) = throttled(
        &state.register_limits,
        &state.register_global_limits,
        &headers,
        connect,
    ) {
        warn!(%retry, "自助注册触发限流");
        return fail(
            StatusCode::TOO_MANY_REQUESTS,
            format!("注册过于频繁，请在 {retry} 秒后再试"),
        );
    }
    let account = request.account.trim();
    if account.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            tr("Username cannot be empty").to_owned(),
        );
    }
    if !valid_account(account) {
        return fail(
            StatusCode::BAD_REQUEST,
            "账号只能包含字母、数字、下划线或连字符，长度 3-32 位".into(),
        );
    }
    // 自助注册（客户端建号）禁止与管理员/系统身份混淆的名字。
    // 管理员在 Web 控制台手动添加用户（`create_user`）不受此限制。
    if let Some(word) = common::account::reserved_account_fragment(account) {
        return fail(
            StatusCode::BAD_REQUEST,
            format!("用户名不能包含保留词 \"{word}\"（避免与管理员/系统身份混淆）"),
        );
    }
    if request.password.trim().len() < 6 {
        return fail(
            StatusCode::BAD_REQUEST,
            "口令至少 6 位（只用于登录管理面）".into(),
        );
    }
    // 邮箱是找回密码的唯一通道：注册时必须填写正确格式。
    let email = request.email.trim();
    if !valid_email(email) {
        return fail(
            StatusCode::BAD_REQUEST,
            "请填写正确的邮箱地址（用于找回密码）".into(),
        );
    }
    // 电话选填；填了就必须是像样的联系方式，不能塞任意文本。
    if !valid_phone(request.phone.trim()) {
        return fail(
            StatusCode::BAD_REQUEST,
            "电话格式不正确（可填 +区号、数字、空格、连字符或括号）".into(),
        );
    }
    let existing = match state.db.user_by_account(account).await {
        Ok(existing) => existing,
        Err(error) => {
            warn!(%error, account, "查用户失败");
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    };
    if existing.is_some() {
        return fail(
            StatusCode::CONFLICT,
            tf("Account {account} already exists", &[("account", account)]),
        );
    }
    match state.db.user_by_email(email).await {
        Ok(Some(_)) => {
            return fail(
                StatusCode::CONFLICT,
                format!("邮箱 {email} 已被其他账号使用"),
            )
        }
        Ok(None) => {}
        Err(error) => {
            warn!(%error, email, "按邮箱查用户失败");
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    }
    // 绑定 token：随机生成（uuid），用户拿它绑定自己的 Peer。
    let token = uuid::Uuid::new_v4().simple().to_string();
    let hash = match storage::hash_password(request.password.trim()) {
        Ok(hash) => hash,
        Err(error) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("口令哈希失败: {error}"),
            );
        }
    };
    if let Err(error) = state
        .db
        .create_user(
            account,
            email,
            request.phone.trim(),
            storage::ROLE_FREE,
            0,
            &token,
            &hash,
            unix_now(),
        )
        .await
    {
        warn!(%error, account, "创建用户失败");
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入数据库失败: {error}"),
        );
    }
    info!(account, "已注册新用户");
    state.audit.record_event(
        account,
        "",
        "user",
        "register",
        account,
        "success",
        serde_json::json!({ "role": storage::ROLE_FREE }),
    );
    (
        StatusCode::OK,
        Json(RegisterUserResponse {
            success: true,
            message: format!("账号 {account} 注册成功"),
            account: Some(account.to_owned()),
            token: Some(token),
        }),
    )
}

/// 邮箱格式校验：够用即可，不为一个找回流程引入正则依赖。
fn valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.is_empty()
        || email.len() > 254
        || email.chars().any(char::is_whitespace)
        || email.matches('@').count() != 1
    {
        return false;
    }
    let Some((local, domain)) = email.rsplit_once('@') else {
        return false;
    };
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || domain.split('.').any(str::is_empty)
    {
        return false;
    }
    email
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "@._+-".contains(character))
}

/// 账号名格式校验（自助注册）。
fn valid_account(account: &str) -> bool {
    (3..=32).contains(&account.len())
        && account.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

/// 电话格式校验（选填）：空串合法；否则只允许数字、`+`、空格、连字符
fn valid_phone(phone: &str) -> bool {
    let phone = phone.trim();
    if phone.is_empty() {
        return true;
    }
    phone.len() <= 24
        && phone.chars().filter(char::is_ascii_digit).count() >= 6
        && phone.chars().all(|character| {
            character.is_ascii_digit() || matches!(character, '+' | '-' | ' ' | '(' | ')')
        })
}

/// `POST /api/v1/users/login`：账号 + 口令换取绑定 token。
#[derive(Debug, Clone, Deserialize)]
pub struct UserLoginRequest {
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserLoginResponse {
    pub success: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl UserLoginResponse {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            success: false,
            message: message.into(),
            account: None,
            token: None,
            role: None,
        }
    }
}

async fn login_peer_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<UserLoginRequest>,
) -> (StatusCode, Json<UserLoginResponse>) {
    let account = request.account.trim();
    let password = request.password.trim();
    if account.is_empty() || password.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(UserLoginResponse::failed("账号和密码不能为空")),
        );
    }
    // 与 token 绑定走同一条身份链：登录成功即把当前 Peer 绑定到该用户。
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(UserLoginResponse::failed(message)),
            )
        }
    };
    // 账号不存在与口令错误统一返回同一句，避免枚举账号。
    let now = unix_now();
    if let Some(seconds) = state.login_limits.locked_for(account, now) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(UserLoginResponse::failed(login_locked_message(seconds))),
        );
    }
    let user = match state.db.user_by_account(account).await {
        Ok(user) => user,
        Err(error) => {
            warn!(%error, account, "登录查询用户失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserLoginResponse::failed(tr("Failed to read the database"))),
            );
        }
    };
    let hash = match state.db.password_hash_of(account).await {
        Ok(hash) => hash.unwrap_or_default(),
        Err(error) => {
            warn!(%error, account, "登录查询口令哈希失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserLoginResponse::failed(tr("Failed to read the database"))),
            );
        }
    };
    let Some(user) = user else {
        state.login_limits.record_failure(account, now);
        return (
            StatusCode::UNAUTHORIZED,
            Json(UserLoginResponse::failed("账号或密码错误")),
        );
    };
    if hash.is_empty() || !storage::verify_password(password, &hash) {
        state.login_limits.record_failure(account, now);
        return (
            StatusCode::UNAUTHORIZED,
            Json(UserLoginResponse::failed("账号或密码错误")),
        );
    }
    if user.disabled != 0 {
        return (
            StatusCode::FORBIDDEN,
            Json(UserLoginResponse::failed(tr("Account is disabled"))),
        );
    }
    let token = match state.db.token_of(account).await {
        Ok(token) => token.filter(|value| !value.trim().is_empty()),
        Err(error) => {
            warn!(%error, account, "登录读取 token 失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserLoginResponse::failed(tr("Failed to read the database"))),
            );
        }
    };
    let token = match token {
        Some(token) => token,
        None => {
            // 极少数没有 token 的账号（手工建库）在首次口令登录时补发。
            let token = uuid::Uuid::new_v4().simple().to_string();
            if let Err(error) = state.db.update_user_token(account, &token).await {
                warn!(%error, account, "补发 token 失败");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(UserLoginResponse::failed("签发 token 失败")),
                );
            }
            token
        }
    };
    if !common::is_provisional_peer_id(&peer_id) {
        if let Err(message) = check_binding_limit(&state, &user, Some(&peer_id)).await {
            return (
                StatusCode::CONFLICT,
                Json(UserLoginResponse::failed(message)),
            );
        }
    }
    info!(account, "用户账号口令登录成功");
    state.login_limits.record_success(account);
    state.audit.record_event(
        account,
        "",
        "auth",
        "peer.login",
        account,
        "success",
        serde_json::json!({ "peer_id": peer_id, "role": user.role }),
    );
    if !common::is_provisional_peer_id(&peer_id) {
        if let Err(error) = state
            .db
            .upsert_binding(&peer_id, &user.account, unix_now())
            .await
        {
            warn!(%error, %peer_id, account = %user.account, "登录后绑定 Peer 失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserLoginResponse::failed("绑定 Peer 失败")),
            );
        }
    }
    (
        StatusCode::OK,
        Json(UserLoginResponse {
            success: true,
            message: "Signed in".to_owned(),
            account: Some(user.account),
            token: Some(token),
            role: Some(user.role),
        }),
    )
}

/// `POST /api/v1/users/forgot`：按邮箱下发找回密码验证码。
#[derive(Debug, Clone, Deserialize)]
pub struct ForgotPasswordRequest {
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ForgotPasswordResponse {
    pub success: bool,
    pub message: String,
    /// 仅 `TAROMESH_SMTP_DRY_RUN=1` 时返回，供自动化测试/本地诊断。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug_code: Option<String>,
}

impl ForgotPasswordResponse {
    fn accepted(message: impl Into<String>, debug_code: Option<String>) -> Self {
        Self {
            success: true,
            message: message.into(),
            debug_code,
        }
    }
}

async fn forgot_password(
    State(state): State<AppState>,
    Json(request): Json<ForgotPasswordRequest>,
) -> (StatusCode, Json<ForgotPasswordResponse>) {
    let email = request.email.trim();
    if !valid_email(email) {
        return (
            StatusCode::BAD_REQUEST,
            Json(ForgotPasswordResponse {
                success: false,
                message: "Invalid email format".to_owned(),
                debug_code: None,
            }),
        );
    }
    // 同一邮箱 60 秒内只发一次，避免被当成短信轰炸入口。
    let now = unix_now();
    if let Ok(Some(record)) = state.db.password_reset(email).await {
        if now.saturating_sub(record.sent_at) < 60 {
            return (
                StatusCode::OK,
                Json(ForgotPasswordResponse::accepted(
                    "如果该邮箱已注册，验证码已发送，请查收（10 分钟内有效）",
                    None,
                )),
            );
        }
    }
    let user = match state.db.user_by_email(email).await {
        Ok(user) => user,
        Err(error) => {
            warn!(%error, email, "找回密码查询邮箱失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ForgotPasswordResponse {
                    success: false,
                    message: tr("Failed to read the database").to_owned(),
                    debug_code: None,
                }),
            );
        }
    };
    // 不暴露邮箱是否注册：不存在也返回同样的成功提示。
    let Some(user) = user else {
        return (
            StatusCode::OK,
            Json(ForgotPasswordResponse::accepted(
                "如果该邮箱已注册，验证码已发送，请查收（10 分钟内有效）",
                None,
            )),
        );
    };
    let code = format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000);
    let hash = storage::hash_reset_code(email, &code);
    if let Err(error) = state
        .db
        .save_password_reset(email, &user.account, &hash, now + 600, now)
        .await
    {
        warn!(%error, email, "保存找回密码验证码失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ForgotPasswordResponse {
                success: false,
                message: "Failed to generate the verification code".to_owned(),
                debug_code: None,
            }),
        );
    }
    if let Err(error) = mailer::send_reset_code(&state.smtp, email, &code).await {
        // 常见是 SMTP 授权码错误，运维据此修配置。
        warn!(%error, email, "发送找回密码邮件失败");
    }
    let debug_code = state.smtp.dry_run.then(|| code.clone());
    (
        StatusCode::OK,
        Json(ForgotPasswordResponse::accepted(
            "如果该邮箱已注册，验证码已发送，请查收（10 分钟内有效）",
            debug_code,
        )),
    )
}

/// `POST /api/v1/users/reset`：校验邮箱验证码并重置口令。
#[derive(Debug, Clone, Deserialize)]
pub struct ResetPasswordRequest {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResetPasswordResponse {
    pub success: bool,
    pub message: String,
}

impl ResetPasswordResponse {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            success: false,
            message: message.into(),
        }
    }
}

async fn reset_password(
    State(state): State<AppState>,
    Json(request): Json<ResetPasswordRequest>,
) -> (StatusCode, Json<ResetPasswordResponse>) {
    use subtle::ConstantTimeEq;
    let email = request.email.trim();
    let code = request.code.trim();
    let password = request.password.trim();
    if !valid_email(email) {
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("Invalid email format")),
        );
    }
    if code.len() != 6 || !code.chars().all(|character| character.is_ascii_digit()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("验证码应为 6 位数字")),
        );
    }
    if password.len() < 6 {
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("新密码至少 6 位")),
        );
    }
    let record = match state.db.password_reset(email).await {
        Ok(record) => record,
        Err(error) => {
            warn!(%error, email, "读取找回密码验证码失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ResetPasswordResponse::failed(tr(
                    "Failed to read the database",
                ))),
            );
        }
    };
    let Some(record) = record else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("验证码无效或已过期")),
        );
    };
    if record.expires_at <= unix_now() {
        let _ = state.db.delete_password_reset(email).await;
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("验证码已过期，请重新获取")),
        );
    }
    if record.attempts >= 5 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(ResetPasswordResponse::failed(
                "验证码尝试次数过多，请重新获取",
            )),
        );
    }
    let expected = storage::hash_reset_code(email, code);
    if expected
        .as_bytes()
        .ct_eq(record.code_hash.as_bytes())
        .unwrap_u8()
        != 1
    {
        let _ = state.db.bump_password_reset_attempts(email).await;
        return (
            StatusCode::BAD_REQUEST,
            Json(ResetPasswordResponse::failed("验证码错误")),
        );
    }
    let hash = match storage::hash_password(password) {
        Ok(hash) => hash,
        Err(error) => {
            warn!(%error, email, "新密码哈希失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ResetPasswordResponse::failed("重置密码失败")),
            );
        }
    };
    match state.db.update_user_password(&record.account, &hash).await {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ResetPasswordResponse::failed(tr("Account does not exist"))),
            )
        }
        Err(error) => {
            warn!(%error, account = %record.account, "更新密码失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ResetPasswordResponse::failed("重置密码失败")),
            );
        }
    }
    let _ = state.db.delete_password_reset(email).await;
    info!(account = %record.account, email, "用户通过邮箱验证码重置密码成功");
    (
        StatusCode::OK,
        Json(ResetPasswordResponse {
            success: true,
            message: "Password reset; sign in with the new password".to_owned(),
        }),
    )
}

/// `POST /api/v1/users/email`：给已绑定用户补设/修改找回邮箱。
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateEmailRequest {
    #[serde(default)]
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateEmailResponse {
    pub success: bool,
    pub message: String,
    pub email: String,
}

async fn update_user_email(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<UpdateEmailRequest>,
) -> (StatusCode, Json<UpdateEmailResponse>) {
    let reject = |status: StatusCode, message: &str| {
        (
            status,
            Json(UpdateEmailResponse {
                success: false,
                message: message.to_owned(),
                email: String::new(),
            }),
        )
    };
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => return reject(StatusCode::BAD_REQUEST, &message),
    };
    let binding = match state.db.binding_by_peer(&peer_id).await {
        Ok(Some(binding)) => binding,
        Ok(None) => {
            return reject(
                StatusCode::UNAUTHORIZED,
                tr("The current peer is not bound to any user"),
            )
        }
        Err(error) => {
            warn!(%error, %peer_id, "查询 Peer 绑定失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                tr("Failed to read the database"),
            );
        }
    };
    let email = request.email.trim();
    if !valid_email(email) {
        return reject(StatusCode::BAD_REQUEST, "Invalid email format");
    }
    if let Ok(Some(existing)) = state.db.user_by_email(email).await {
        if existing.account != binding.account {
            return reject(
                StatusCode::CONFLICT,
                tr("This email is already used by another account"),
            );
        }
    }
    match state.db.update_user_email(&binding.account, email).await {
        Ok(true) => {
            info!(account = %binding.account, email, "用户补设找回邮箱");
            (
                StatusCode::OK,
                Json(UpdateEmailResponse {
                    success: true,
                    message: "Recovery email saved".to_owned(),
                    email: email.to_owned(),
                }),
            )
        }
        Ok(false) => reject(StatusCode::NOT_FOUND, tr("Account does not exist")),
        Err(error) => {
            warn!(%error, account = %binding.account, "保存找回邮箱失败");
            reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                tr("Failed to write the database"),
            )
        }
    }
}

/// `POST /api/v1/users/peers`：按 token 查该用户名下的节点列表。
async fn user_peers(
    State(state): State<AppState>,
    Json(request): Json<UserPeersRequest>,
) -> (StatusCode, Json<UserPeersResponse>) {
    let token = request.token.trim();
    // 普通端允许不绑定用户：没有 token 或 token 尚未绑定（例如还没登录）
    if token.is_empty() {
        return (
            StatusCode::OK,
            Json(UserPeersResponse {
                success: true,
                message: "Not bound to a user".into(),
                account: String::new(),
                peers: Vec::new(),
            }),
        );
    }
    let user = match state.db.token_owner(token).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return (
                StatusCode::OK,
                Json(UserPeersResponse {
                    success: true,
                    message: "Not bound to a user".into(),
                    account: String::new(),
                    peers: Vec::new(),
                }),
            )
        }
        Err(error) => {
            warn!(%error, "按 token 查找用户失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserPeersResponse {
                    success: false,
                    message: format!("读取数据库失败: {error}"),
                    account: String::new(),
                    peers: Vec::new(),
                }),
            );
        }
    };
    if user.disabled != 0 {
        return (
            StatusCode::FORBIDDEN,
            Json(UserPeersResponse {
                success: false,
                message: tr("Account is disabled").to_owned(),
                account: String::new(),
                peers: Vec::new(),
            }),
        );
    }
    let bindings = match state.db.list_bindings().await {
        Ok(bindings) => bindings,
        Err(error) => {
            warn!(%error, "读取绑定列表失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserPeersResponse {
                    success: false,
                    message: format!("读取数据库失败: {error}"),
                    account: String::new(),
                    peers: Vec::new(),
                }),
            );
        }
    };
    let mut peers = Vec::new();
    for binding in bindings
        .into_iter()
        .filter(|item| item.account == user.account)
    {
        let online = state
            .online
            .get(&binding.peer_id)
            .map(|event| event.is_online)
            .unwrap_or(false);
        let remote_ip = state
            .online
            .get(&binding.peer_id)
            .map(|event| event.remote_ip.clone())
            .unwrap_or_default();
        let node_type = match state.db.is_server_node(&binding.peer_id).await {
            Ok(true) => NODE_TYPE_SERVER.to_owned(),
            _ => NODE_TYPE_NODE.to_owned(),
        };
        // 该节点名下名为 `_wireguard` 的服务 ID：客户端"我的节点"里的
        let mesh_service_id = match state.db.list_peer_services(&binding.peer_id).await {
            Ok(services) => services
                .into_iter()
                .find(|service| service.name == "_wireguard")
                .map(|service| service.id)
                .unwrap_or_default(),
            Err(error) => {
                warn!(%error, peer_id = %binding.peer_id, "读取节点服务列表失败");
                String::new()
            }
        };
        peers.push(UserPeerEntry {
            peer_id: binding.peer_id,
            online,
            node_type,
            remote_ip,
            mesh_service_id,
        });
    }
    peers.sort_by(|left, right| left.peer_id.cmp(&right.peer_id));
    (
        StatusCode::OK,
        Json(UserPeersResponse {
            success: true,
            message: format!("账号 {} 名下有 {} 个节点", user.account, peers.len()),
            account: user.account,
            peers,
        }),
    )
}

/// `POST /api/v1/servers/list`：可用作发布目标的 Server 节点列表。
async fn list_servers(State(state): State<AppState>) -> (StatusCode, Json<ServerListResponse>) {
    let records = match state.db.list_server_nodes().await {
        Ok(records) => records,
        Err(error) => {
            warn!(%error, "读取 Server 节点列表失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ServerListResponse {
                    success: false,
                    message: format!("读取数据库失败: {error}"),
                    servers: Vec::new(),
                }),
            );
        }
    };
    let mut servers = Vec::new();
    for record in records {
        let online = state
            .online
            .get(&record.peer_id)
            .map(|event| event.is_online)
            .unwrap_or(false);
        let range = record.port_range();
        servers.push(ServerListEntry {
            peer_id: record.peer_id,
            online,
            addr4: record.addr4,
            addr6: record.addr6,
            domain: record.domain,
            port_range_begin: range.map(|(begin, _)| begin),
            port_range_end: range.map(|(_, end)| end),
            account: record.token_account,
        });
    }
    servers.sort_by(|left, right| left.peer_id.cmp(&right.peer_id));
    (
        StatusCode::OK,
        Json(ServerListResponse {
            success: true,
            message: format!("共 {} 个 Server 节点", servers.len()),
            servers,
        }),
    )
}

/// `POST /api/v1/servers/port-check` 的请求体。
#[derive(Debug, Deserialize)]
struct PortCheckRequest {
    /// 待探测端口（由 Server 节点自己从 `[Server] port_begin/end` 与入口
    #[serde(default)]
    ports: Vec<u16>,
    /// 协议：目前只支持 TCP 外网回探。
    #[serde(default)]
    proto: String,
}

#[derive(Debug, Serialize)]
struct PortCheckEntry {
    port: u16,
    reachable: bool,
    error: String,
}

#[derive(Debug, Serialize)]
struct PortCheckResponse {
    success: bool,
    message: String,
    results: Vec<PortCheckEntry>,
}

/// 从控制面所在主机回探一个 TCP 端口是否可达。
async fn probe_tcp_port(host: String, port: u16) -> Result<(), String> {
    let addrs = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    .map_err(|_| "DNS 解析超时".to_owned())?
    .map_err(|error| format!("DNS 解析失败: {error}"))?;
    let mut last = "没有可用地址".to_owned();
    // 只试前两个地址：既覆盖双栈/IPv4 轮询，又把单端口耗时限制在 6 秒内
    for address in addrs.take(2) {
        match tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::TcpStream::connect(address),
        )
        .await
        {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(error)) => last = error.to_string(),
            Err(_) => last = "连接超时".to_owned(),
        }
    }
    Err(last)
}

/// `POST /api/v1/servers/port-check`：Server 节点端口自检。
async fn server_port_check(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<PortCheckRequest>,
) -> (StatusCode, Json<PortCheckResponse>) {
    let fail = |status: StatusCode, message: String| {
        (
            status,
            Json(PortCheckResponse {
                success: false,
                message,
                results: Vec::new(),
            }),
        )
    };
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(error) => return fail(StatusCode::FORBIDDEN, error),
    };
    let record = match state.db.server_node(&peer_id).await {
        Ok(Some(record)) => record,
        Ok(None) => {
            return fail(
                StatusCode::FORBIDDEN,
                "该 Peer 不是已登记的 Server 节点，不能发起端口自检".to_owned(),
            )
        }
        Err(error) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取节点失败: {error}"),
            )
        }
    };
    let host = if !record.addr4.trim().is_empty() {
        record.addr4.trim().to_owned()
    } else if !record.addr6.trim().is_empty() {
        record.addr6.trim().to_owned()
    } else if !record.domain.trim().is_empty() {
        record.domain.trim().to_owned()
    } else {
        return fail(
            StatusCode::BAD_REQUEST,
            "该 Server 节点还没有登记对外地址（addr4/addr6/domain）".to_owned(),
        );
    };
    if !request.proto.eq_ignore_ascii_case("tcp") {
        return fail(
            StatusCode::BAD_REQUEST,
            "目前只能从控制面回探 TCP 端口（UDP 无握手，无法可靠判断）".to_owned(),
        );
    }
    let mut ports: Vec<u16> = request.ports.into_iter().filter(|port| *port > 0).collect();
    ports.sort_unstable();
    ports.dedup();
    ports.truncate(64);
    if ports.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            tr("No ports pending detection").to_owned(),
        );
    }

    let mut tasks = tokio::task::JoinSet::new();
    for port in ports {
        let host = host.clone();
        tasks.spawn(async move { (port, probe_tcp_port(host, port).await) });
    }
    let mut results = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        match joined {
            Ok((port, Ok(()))) => results.push(PortCheckEntry {
                port,
                reachable: true,
                error: String::new(),
            }),
            Ok((port, Err(error))) => results.push(PortCheckEntry {
                port,
                reachable: false,
                error,
            }),
            Err(error) => {
                warn!(%error, "端口回探任务异常退出");
            }
        }
    }
    results.sort_by_key(|entry| entry.port);
    let reachable = results.iter().filter(|entry| entry.reachable).count();
    let unreachable = results.len() - reachable;
    (
        StatusCode::OK,
        Json(PortCheckResponse {
            success: true,
            message: format!(
                "控制面从外部回探 {host} 的 {} 个 TCP 端口：可达 {reachable}，不可达 {unreachable}",
                results.len()
            ),
            results,
        }),
    )
}

/// `GET /api/v1/support`：返回应用开发商/服务提供商的支持联系方式。
async fn get_support_contact() -> Json<common::SupportContact> {
    let read = |key: &str| {
        env::var(key)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_default()
    };
    Json(common::SupportContact {
        email: read("TAROMESH_SUPPORT_EMAIL"),
        phone: read("TAROMESH_SUPPORT_PHONE"),
    })
}

/// `GET /api/v1/branding`：应用品牌信息（名称/Logo/联系方式/自定义文案）。
async fn get_branding(State(state): State<AppState>, headers: HeaderMap) -> Json<common::Branding> {
    // 已绑定用户的 Peer（Signal 已注入签名过的 X-Peer-Id）拿到的是
    let account = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => state
            .db
            .binding_by_peer(&peer_id)
            .await
            .ok()
            .flatten()
            .map(|binding| binding.account),
        Err(_) => None,
    };
    match account {
        Some(account) => Json(branding_for_account(&state, &account).await.0),
        None => Json(system_branding()),
    }
}

/// 系统默认品牌（config.ini `[WebServer]` / 环境变量）。
fn system_branding() -> common::Branding {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let read = |key: &str| {
        env::var(key)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_default()
    };
    let name = {
        let value = read("TAROMESH_BRANDING_NAME");
        if value.is_empty() {
            "TaroMesh".to_owned()
        } else {
            value
        }
    };
    let email = {
        let value = read("TAROMESH_BRANDING_EMAIL");
        if value.is_empty() {
            read("TAROMESH_SUPPORT_EMAIL")
        } else {
            value
        }
    };
    let phone = {
        let value = read("TAROMESH_BRANDING_PHONE");
        if value.is_empty() {
            read("TAROMESH_SUPPORT_PHONE")
        } else {
            value
        }
    };
    let text = {
        let value = read("TAROMESH_BRANDING_TEXT");
        if value.is_empty() {
            "安全组网 · 远程桌面".to_owned()
        } else {
            value
        }
    };
    // Logo 文件按需读取并 base64 编码；读不到就下发空串，客户端用内置图标。
    let logo_base64 = {
        let path = read("TAROMESH_BRANDING_LOGO_FILE");
        if path.is_empty() {
            String::new()
        } else {
            std::fs::read(&path)
                .map(|bytes| STANDARD.encode(bytes))
                .unwrap_or_default()
        }
    };
    common::Branding {
        name,
        email,
        phone,
        text,
        logo_base64,
    }
}

/// 品牌 logo 的落盘目录（默认运行目录下的 `img/`）。
fn branding_image_dir() -> std::path::PathBuf {
    env::var("TAROMESH_IMG_DIR")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("img"))
}

/// 账号名 → 安全文件名（只保留 ASCII 字母/数字/-/_）。
fn safe_file_stem(account: &str) -> String {
    let stem: String = account
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() {
        "user".to_owned()
    } else {
        stem
    }
}

/// 组装某账号的品牌信息，返回 `(branding, editable, custom)`。
async fn branding_for_account(state: &AppState, account: &str) -> (common::Branding, bool, bool) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let system = system_branding();
    let user = state.db.user_by_account(account).await.ok().flatten();
    let role = user
        .as_ref()
        .map(|user| storage::effective_role(&user.role, user.vip_expires_at, unix_now()))
        .unwrap_or_else(|| storage::ROLE_FREE.to_owned());
    let editable = role_has_vip_capabilities(&role);
    let custom = state.db.user_branding(account).await.ok().flatten();
    let Some(row) = custom.as_ref() else {
        return (system, editable, false);
    };
    let pick = |value: &str, fallback: &str| {
        if value.trim().is_empty() {
            fallback.to_owned()
        } else {
            value.trim().to_owned()
        }
    };
    let logo_base64 = if row.logo_file.trim().is_empty() {
        system.logo_base64.clone()
    } else {
        let path = branding_image_dir().join(row.logo_file.trim());
        std::fs::read(&path)
            .map(|bytes| STANDARD.encode(bytes))
            .unwrap_or_default()
    };
    (
        common::Branding {
            name: pick(&row.name, &system.name),
            email: pick(&row.email, &system.email),
            phone: pick(&row.phone, &system.phone),
            text: pick(&row.text, &system.text),
            logo_base64,
        },
        editable,
        true,
    )
}

/// `GET /api/v1/account/branding`：查看自己的品牌设置。
async fn get_my_branding(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({ "success": false, "message": tr("Not signed in or the session has expired") }),
            ),
        );
    };
    let (branding, editable, custom) = branding_for_account(&state, &account).await;
    let defaults = system_branding();
    let row = state.db.user_branding(&account).await.ok().flatten();
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "message": "ok",
            "account": account,
            "editable": editable,
            "custom": custom,
            "branding": branding,
            "defaults": defaults,
            // 表单用：区分「用户没填，沿用系统默认」与「用户显式清空」。
            "name": row.as_ref().map(|row| row.name.clone()).unwrap_or_default(),
            "email": row.as_ref().map(|row| row.email.clone()).unwrap_or_default(),
            "phone": row.as_ref().map(|row| row.phone.clone()).unwrap_or_default(),
            "text": row.as_ref().map(|row| row.text.clone()).unwrap_or_default(),
            "logo_file": row.as_ref().map(|row| row.logo_file.clone()).unwrap_or_default(),
        })),
    )
}

/// `PUT /api/v1/account/branding` 的请求体。
#[derive(Debug, Clone, serde::Deserialize)]
struct SaveMyBrandingRequest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    text: String,
}

/// `PUT /api/v1/account/branding`：VIP 用户保存自己的品牌信息。
async fn save_my_branding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<SaveMyBrandingRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({ "success": false, "message": tr("Not signed in or the session has expired") }),
            ),
        );
    };
    let (_, editable, _) = branding_for_account(&state, &account).await;
    if !editable {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "success": false,
                "message": tr("Only VIP users can customize branding; showing the system default"),
            })),
        );
    }
    let logo_file = state
        .db
        .user_branding(&account)
        .await
        .ok()
        .flatten()
        .map(|row| row.logo_file)
        .unwrap_or_default();
    let now = unix_now();
    if let Err(error) = state
        .db
        .save_user_branding(
            &account,
            request.name.trim(),
            request.email.trim(),
            request.phone.trim(),
            request.text.trim(),
            &logo_file,
            now,
        )
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "success": false, "message": format!("保存失败: {error}") })),
        );
    }
    let _ = state.db.mark_settings_updated(&account, now).await;
    info!(%account, "用户已保存品牌信息");
    maybe_restart_user_peers(&state, &account).await;
    let (branding, _, _) = branding_for_account(&state, &account).await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "message": tr("Branding saved; online peers will restart automatically to load the new settings"),
            "branding": branding,
        })),
    )
}

/// `POST /api/v1/account/branding/logo` 的请求体：PNG base64（可带 data URL 前缀）。
#[derive(Debug, Clone, serde::Deserialize)]
struct UploadLogoRequest {
    #[serde(default)]
    data: String,
}

/// 单张 logo 的上限：2 MB（base64 前），避免把 Web Server 运行目录写爆。
const MAX_LOGO_BYTES: usize = 2 * 1024 * 1024;

/// `POST /api/v1/account/branding/logo`：上传/替换自己的 logo。
async fn upload_my_branding_logo(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<UploadLogoRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({ "success": false, "message": tr("Not signed in or the session has expired") }),
            ),
        );
    };
    let (_, editable, _) = branding_for_account(&state, &account).await;
    if !editable {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "success": false,
                "message": tr("Only VIP users can customize the branding logo"),
            })),
        );
    }
    let raw = request.data.trim();
    let raw = raw
        .strip_prefix("data:image/png;base64,")
        .or_else(|| raw.strip_prefix("data:image/jpeg;base64,"))
        .unwrap_or(raw);
    let bytes = match STANDARD.decode(raw) {
        Ok(bytes) => bytes,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    serde_json::json!({ "success": false, "message": tr("The logo is not valid base64") }),
                ),
            )
        }
    };
    if bytes.is_empty() || bytes.len() > MAX_LOGO_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "success": false,
                "message": format!("logo 大小必须在 1 字节 ~ {} 字节之间", MAX_LOGO_BYTES),
            })),
        );
    }
    let dir = branding_image_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                serde_json::json!({ "success": false, "message": format!("创建 img 目录失败: {error}") }),
            ),
        );
    }
    let file_name = format!("{}-logo.png", safe_file_stem(&account));
    let path = dir.join(&file_name);
    if let Err(error) = std::fs::write(&path, &bytes) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                serde_json::json!({ "success": false, "message": format!("写入 logo 失败: {error}") }),
            ),
        );
    }
    // 保留其余字段，只更新 logo_file。
    let existing = state.db.user_branding(&account).await.ok().flatten();
    let now = unix_now();
    let (name, email, phone, text) = existing
        .map(|row| (row.name, row.email, row.phone, row.text))
        .unwrap_or_default();
    if let Err(error) = state
        .db
        .save_user_branding(&account, &name, &email, &phone, &text, &file_name, now)
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(
                serde_json::json!({ "success": false, "message": format!("保存 logo 失败: {error}") }),
            ),
        );
    }
    let _ = state.db.mark_settings_updated(&account, now).await;
    info!(%account, path = %path.display(), "用户已上传品牌 logo");
    maybe_restart_user_peers(&state, &account).await;
    let (branding, _, _) = branding_for_account(&state, &account).await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "message": tr("Logo saved; online peers will restart automatically to load the new settings"),
            "file": file_name,
            "branding": branding,
        })),
    )
}

/// 给某账号名下所有**在线 Peer** 下发一次 `restart`，返回成功投递数量。
/// 禁用账号时调用方直接 await，确保管理端收到响应时通知已经发出。
async fn restart_online_peers(state: &AppState, account: &str) -> usize {
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let mut targets: Vec<String> = bindings
        .into_iter()
        .filter(|binding| binding.account == account)
        .filter(|binding| {
            state
                .online
                .get(&binding.peer_id)
                .map(|event| event.is_online)
                .unwrap_or(false)
        })
        .map(|binding| binding.peer_id)
        .collect();
    targets.sort();
    targets.dedup();
    let mut notified = 0usize;
    for peer_id in targets {
        match dispatch_peer_command(state, &peer_id, "restart", &[]).await {
            Ok(()) => {
                notified += 1;
                info!(%account, %peer_id, "已通知 Peer 重启以加载新设置");
            }
            Err(error) => warn!(%account, %peer_id, %error, "通知 Peer 重启失败"),
        }
    }
    notified
}

/// VIP/Admin/System 修改设置后，给该账号名下**所有在线 Peer** 下发一次
async fn maybe_restart_user_peers(state: &AppState, account: &str) {
    let user = match state.db.user_by_account(account).await {
        Ok(Some(user)) => user,
        _ => return,
    };
    let role = storage::effective_role(&user.role, user.vip_expires_at, unix_now());
    if !role_has_vip_capabilities(&role) {
        return;
    }
    let state = state.clone();
    let account = account.to_owned();
    tokio::spawn(async move {
        let _ = restart_online_peers(&state, &account).await;
    });
}

/// 向在线 Peer 投递一条管理命令（不等待执行结果）。
async fn dispatch_peer_command(
    state: &AppState,
    peer_id: &str,
    command: &str,
    args: &[String],
) -> Result<(), String> {
    let signal_id = state
        .online
        .get(peer_id)
        .map(|event| event.signal_id.clone())
        .ok_or_else(|| format!("Peer {peer_id} 不在线"))?;
    let base = state
        .signal_base(&signal_id)
        .or_else(|| {
            state
                .signal_nodes
                .get(&signal_id)
                .map(|record| signal_base_for_node(state, &signal_id, &record.address))
        })
        .ok_or_else(|| format!("Signal {signal_id} 未配置或未登记"))?;
    let url = format!(
        "{}/api/v1/internal/peer_command",
        base.trim_end_matches('/')
    );
    let payload = serde_json::json!({
        "request_id": format!("cmd-{}", uuid::Uuid::new_v4().simple()),
        "peer_id": peer_id,
        "command": command,
        "args": args,
    });
    let client = signal_client(Duration::from_secs(3), state.internal_token.value())?;
    let response = client
        .post(&url)
        .json(&payload)
        .send()
        .await
        .map_err(|error| format!("无法连接 Signal: {error}"))?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("Signal 拒绝投递: {}", response.status()))
    }
}

/// `POST /api/v1/peers/node-info`：批量查节点类型（Peer 面接口）。
async fn node_info(
    State(state): State<AppState>,
    Json(request): Json<NodeInfoRequest>,
) -> (StatusCode, Json<NodeInfoResponse>) {
    let mut nodes = Vec::new();
    for peer_id in request.peer_ids.iter().map(|id| id.trim()) {
        if peer_id.is_empty() {
            continue;
        }
        match state.db.server_node(peer_id).await {
            Ok(Some(record)) => {
                let range = record.port_range();
                nodes.push(NodeInfoEntry {
                    peer_id: peer_id.to_owned(),
                    node_type: NODE_TYPE_SERVER.to_owned(),
                    addr4: record.addr4,
                    addr6: record.addr6,
                    domain: record.domain,
                    port_range_begin: range.map(|(begin, _)| begin),
                    port_range_end: range.map(|(_, end)| end),
                });
            }
            Ok(None) => nodes.push(NodeInfoEntry {
                peer_id: peer_id.to_owned(),
                node_type: NODE_TYPE_NODE.to_owned(),
                addr4: String::new(),
                addr6: String::new(),
                domain: String::new(),
                port_range_begin: None,
                port_range_end: None,
            }),
            Err(error) => {
                warn!(%error, %peer_id, "查询节点类型失败");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(NodeInfoResponse {
                        success: false,
                        message: format!("读取数据库失败: {error}"),
                        nodes: Vec::new(),
                    }),
                );
            }
        }
    }
    (
        StatusCode::OK,
        Json(NodeInfoResponse {
            success: true,
            message: format!("已返回 {} 个节点类型", nodes.len()),
            nodes,
        }),
    )
}

#[derive(Debug, Deserialize)]
struct PeerRolesRequest {
    #[serde(default)]
    peer_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
struct PeerRoleEntry {
    peer_id: String,
    /// 控制面认定的账号角色；不是客户端自报值。
    role: String,
    vip: bool,
}

#[derive(Debug, Serialize)]
struct PeerRolesResponse {
    success: bool,
    message: String,
    peers: Vec<PeerRoleEntry>,
}

/// `POST /api/v1/peers/roles`：批量查询 peer 所属账号的角色。
/// 节点据此判断 VIP，不能由管理员手工填写一份本地名单。
async fn peer_roles(
    State(state): State<AppState>,
    Json(request): Json<PeerRolesRequest>,
) -> (StatusCode, Json<PeerRolesResponse>) {
    let mut peers = Vec::new();
    for peer_id in request
        .peer_ids
        .iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
    {
        match state.db.get_peer_meta(peer_id).await {
            Ok(Some(meta)) => {
                let vip = role_has_vip_capabilities(&meta.role);
                peers.push(PeerRoleEntry {
                    peer_id: peer_id.to_owned(),
                    role: meta.role,
                    vip,
                });
            }
            Ok(None) => {}
            Err(error) => {
                warn!(%error, %peer_id, "查询 peer 角色失败");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(PeerRolesResponse {
                        success: false,
                        message: format!("读取数据库失败: {error}"),
                        peers: Vec::new(),
                    }),
                );
            }
        }
    }
    (
        StatusCode::OK,
        Json(PeerRolesResponse {
            success: true,
            message: format!("已返回 {} 个 peer 角色", peers.len()),
            peers,
        }),
    )
}

impl VirtualIpView {
    fn failed(message: String) -> Self {
        Self {
            success: false,
            virtual_ip: String::new(),
            message,
        }
    }
}

/// Signal Server 推不到的业务属性（角色/套餐），按 `peer_id` 关联。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerMeta {
    pub role: String,
    pub user_type: String,
    pub policy: String,
    pub services: Vec<u16>,
}

impl Default for PeerMeta {
    fn default() -> Self {
        Self {
            role: "node".into(),
            user_type: "no_user".into(),
            policy: "no_user".into(),
            services: Vec::new(),
        }
    }
}

/// 同一账号允许的连续失败次数与锁定时长。
const LOGIN_MAX_FAILURES: u32 = 5;
const LOGIN_LOCK_SECS: i64 = 300;

#[derive(Default, Clone, Copy)]
struct LoginAttempt {
    failures: u32,
    locked_until: i64,
}

/// 进程内登录失败节流。Web Server 多实例部署时每个实例各自计数；
#[derive(Default)]
struct LoginLimiter {
    attempts: std::sync::Mutex<HashMap<String, LoginAttempt>>,
}

impl LoginLimiter {
    fn key(account: &str) -> String {
        account.trim().to_ascii_lowercase()
    }

    /// 返回剩余锁定秒数；锁定已过期时顺带清空计数。
    fn locked_for(&self, account: &str, now: i64) -> Option<i64> {
        let key = Self::key(account);
        let mut attempts = self.attempts.lock().expect("登录节流锁毒化");
        let Some(entry) = attempts.get_mut(&key) else {
            return None;
        };
        if entry.locked_until > now {
            return Some(entry.locked_until - now);
        }
        if entry.locked_until != 0 {
            // 只清理已经到期的锁定；未锁定的失败计数必须保留，直到成功
            attempts.remove(&key);
        }
        None
    }

    fn record_failure(&self, account: &str, now: i64) {
        let key = Self::key(account);
        let mut attempts = self.attempts.lock().expect("登录节流锁毒化");
        let entry = attempts.entry(key).or_default();
        entry.failures = entry.failures.saturating_add(1);
        if entry.failures >= LOGIN_MAX_FAILURES {
            entry.locked_until = now + LOGIN_LOCK_SECS;
            entry.failures = 0;
        }
    }

    fn record_success(&self, account: &str) {
        let key = Self::key(account);
        if let Ok(mut attempts) = self.attempts.lock() {
            attempts.remove(&key);
        }
    }
}

/// 按 `Accept-Language` 给本次请求绑定错误文案语言（中文/英文，缺省英文）。
async fn request_lang(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let lang = common::i18n::from_accept_language(
        request
            .headers()
            .get(axum::http::header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok()),
    );
    common::i18n::scope_lang(lang, next.run(request)).await
}

/// 统一的锁定响应文案（不透露账号是否存在）。
fn login_locked_message(seconds: i64) -> String {
    let minutes = (seconds.max(1) + 59) / 60;
    tf(
        "Too many failed sign-in attempts. Try again in {minutes} minutes.",
        &[("minutes", &minutes.to_string())],
    )
}

#[derive(Clone)]
struct AppState {
    /// 全局在线 Peer 状态池：Signal Server 通过 `/api/v1/internal/peer_event`
    online: Arc<DashMap<String, PeerStateEvent>>,
    /// 管理操作（升级）产生的业务属性。
    meta: Arc<DashMap<String, PeerMeta>>,
    /// 登录失败节流：同一账号连续失败 5 次后锁定 5 分钟。管理员入口和
    login_limits: Arc<LoginLimiter>,
    /// 公开查询接口的滥用防护（进程内固定窗口，按调用方 + 全局各一层）。
    lookup_limits: Arc<ratelimit::RateLimiter>,
    lookup_global_limits: Arc<ratelimit::RateLimiter>,
    /// 分配 Peer ID 的滥用防护：调用方此时还没有身份，按 `X-Peer-Id`/IP。
    allocate_limits: Arc<ratelimit::RateLimiter>,
    allocate_global_limits: Arc<ratelimit::RateLimiter>,
    /// 自助注册（bcrypt）与被动服务注册（9 位 ID 签发）的滥用防护。
    register_limits: Arc<ratelimit::RateLimiter>,
    register_global_limits: Arc<ratelimit::RateLimiter>,
    service_register_limits: Arc<ratelimit::RateLimiter>,
    service_register_global_limits: Arc<ratelimit::RateLimiter>,
    /// 虚拟 IP 领取的滥用防护。
    claim_ip_limits: Arc<ratelimit::RateLimiter>,
    claim_ip_global_limits: Arc<ratelimit::RateLimiter>,
    /// Signal 接入白名单：`signal_id -> 基地址（http(s)://host:port）`。
    signal_whitelist: Arc<DashMap<String, String>>,
    /// 已登记 Signal 节点的运行时状态（`signal_nodes` 表的内存镜像）。
    signal_nodes: Arc<DashMap<String, SignalNodeRecord>>,
    /// Signal 节点的 UDP 通知地址（`signal_id -> host:udp_port`）。
    signal_udp: Arc<DashMap<String, String>>,
    /// 管理命令的 pending 表：`request_id → 结果回传通道`。
    pending_commands: Arc<DashMap<String, oneshot::Sender<PeerCommandResultBody>>>,
    /// 二级模式（Web Server 直接托管 `/ws`）的在线 Peer 连接表。
    control_peers: control::ControlPeers,
    /// 进程内自调用 Router：二级 WebSocket 的 WebRequest 直接走本机
    local_api: Arc<std::sync::OnceLock<Router>>,
    /// 商业版审计/License 扩展位；社区版为 no-op/社区 gate。
    commercial: shared_control::commercial::CommercialHooks,
    /// 节点信息 / 用户策略的落盘（`TAROMESH_WEB_DB`，默认
    db: Arc<Database>,
    /// 非阻塞审计写入队列（`TAROMESH_AUDIT_ENABLED=0` 时禁用）。
    audit: audit::AuditService,
    /// 会话票据的签名密钥（`WEB_JWT_SECRET`，未配置则随机生成一次）。
    session_secret: Arc<String>,
    /// `/api/v1/internal/*` 的共享密钥（见 [`common::internal_token`]）。
    internal_token: Arc<common::internal_token::InternalToken>,
    /// 找回密码邮件发送配置（SMTP）。所有发信/验证逻辑都在 Web Server。
    smtp: mailer::SmtpConfig,
    /// 自动更新制品服务（目录/通道/CDN 前缀）。
    update: update::UpdateService,
    /// 更新检查的限流（每调用方 + 全局）。下载另设一组。
    update_check_limits: Arc<ratelimit::RateLimiter>,
    update_check_global_limits: Arc<ratelimit::RateLimiter>,
    update_download_limits: Arc<ratelimit::RateLimiter>,
    update_download_global_limits: Arc<ratelimit::RateLimiter>,
}

/// 允许接入的 Signal 节点白名单的环境变量名。
pub const SIGNAL_NODES_ENV: &str = "TAROMESH_SIGNAL_NODES";

/// 把一个 Signal 节点配置值规范成内部 API 基地址。
fn signal_base_from_value(value: &str) -> Option<String> {
    let value = value.trim().trim_end_matches('/');
    if value.is_empty() {
        return None;
    }
    let (scheme, rest) = if let Some(rest) = value.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = value.strip_prefix("http://") {
        ("http", rest)
    } else if let Some(rest) = value.strip_prefix("wss://") {
        ("https", rest)
    } else if let Some(rest) = value.strip_prefix("ws://") {
        ("http", rest)
    } else if value.contains("://") {
        return None;
    } else {
        ("https", value)
    };
    let authority = rest.split('/').next().unwrap_or_default().trim();
    if authority.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{authority}"))
}

/// 从内部 API 基地址提取 Signal 注册时上报的 `host:port`。
fn signal_address_from_base(base: &str) -> String {
    base.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base)
        .trim_end_matches('/')
        .to_owned()
}

/// 解析白名单：`id=base-url` 条目列表 → `id -> base-url`。
fn signal_nodes_from(value: &str) -> HashMap<String, String> {
    let mut allowed = HashMap::new();
    for raw in value.split(',') {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((id, address)) = entry.split_once('=') else {
            warn!(entry, "{SIGNAL_NODES_ENV} 条目缺少 '='，已跳过");
            continue;
        };
        let (id, address) = (id.trim(), address.trim());
        if id.is_empty() || address.is_empty() {
            warn!(entry, "{SIGNAL_NODES_ENV} 条目 id 或地址为空，已跳过");
            continue;
        }
        let Some(base) = signal_base_from_value(address) else {
            warn!(entry, "{SIGNAL_NODES_ENV} 条目地址协议不受支持，已跳过");
            continue;
        };
        if allowed.insert(id.to_owned(), base).is_some() {
            warn!(%id, "{SIGNAL_NODES_ENV} 中 id 重复，以后者为准");
        }
    }
    allowed
}

/// 读取 `TAROMESH_SIGNAL_NODES`；未设置或空白 → 空表（拒绝所有注册）。
fn signal_nodes_from_env() -> HashMap<String, String> {
    match env::var(SIGNAL_NODES_ENV) {
        Ok(value) => signal_nodes_from(&value),
        Err(_) => HashMap::new(),
    }
}

/// 对齐时给"刚连上"的节点留的宽限窗口（秒）。
const ALIGN_OFFLINE_GRACE: i64 = 5;

/// 判定 Signal 节点离线的静默阈值（秒）。
const SIGNAL_NODE_STALE_SECS: i64 = 90;

/// 后台清扫间隔：与信号心跳同量级即可（首 tick 立即执行，
const SIGNAL_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

impl AppState {
    /// 整体替换接入白名单（启动装载与测试夹具用）。
    fn set_signal_whitelist(&self, nodes: HashMap<String, String>) {
        self.signal_whitelist.clear();
        for (id, base) in nodes {
            self.signal_whitelist.insert(id, base);
        }
    }

    /// 允许一个 Signal 注册：`id -> 基地址（scheme://host:port）`。
    fn allow_signal(&self, id: &str, base: &str) {
        self.signal_whitelist.insert(id.to_owned(), base.to_owned());
    }

    /// 撤销一个 Signal 的注册权限（删除节点时调用）。
    fn revoke_signal(&self, id: &str) {
        self.signal_whitelist.remove(id);
    }

    /// 取白名单里的基地址（校验/对齐/断连都用这一处，避免各读一份）。
    fn signal_base(&self, id: &str) -> Option<String> {
        self.signal_whitelist
            .get(id)
            .map(|entry| entry.value().clone())
    }
}

/// 把库里已登记的 Signal 节点并入白名单（env 同 id 优先）。
fn merge_persisted_signal_nodes(state: &AppState) {
    let persisted: Vec<(String, String)> = state
        .signal_nodes
        .iter()
        .map(|entry| (entry.id.clone(), entry.address.clone()))
        .collect();
    for (id, address) in persisted {
        if state.signal_whitelist.contains_key(&id) {
            continue;
        }
        if let Some(base) = signal_base_from_value(&address) {
            state.allow_signal(&id, &base);
        }
    }
}

impl AppState {
    /// 打开数据库并把已持久化的**节点信息**与 **Signal 节点登记表**装回内存。
    async fn new(
        db: Database,
        internal_token: common::internal_token::InternalToken,
    ) -> anyhow::Result<Self> {
        // 会话密钥优先取 `WEB_JWT_SECRET`；未配置时随机生成，保证即便忘了
        let session_secret = env::var(storage::JWT_SECRET_ENV)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| {
                let secret = uuid::Uuid::new_v4().simple().to_string();
                warn!("{JWT_SECRET_ENV} 未配置：已生成随机会话密钥，服务重启后需重新登录");
                secret
            });
        let db = Arc::new(db);
        let audit = audit::AuditService::start(Arc::clone(&db));
        let state = Self {
            online: Arc::new(DashMap::new()),
            meta: Arc::new(DashMap::new()),
            login_limits: Arc::new(LoginLimiter::default()),
            lookup_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                LOOKUP_PER_CALLER_PER_MIN,
            )),
            lookup_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                LOOKUP_GLOBAL_PER_MIN,
            )),
            allocate_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                ALLOCATE_PER_CALLER_PER_MIN,
            )),
            allocate_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                ALLOCATE_GLOBAL_PER_MIN,
            )),
            register_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                REGISTER_PER_CALLER_PER_MIN,
            )),
            register_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                REGISTER_GLOBAL_PER_MIN,
            )),
            service_register_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                SERVICE_REGISTER_PER_CALLER_PER_MIN,
            )),
            service_register_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                SERVICE_REGISTER_GLOBAL_PER_MIN,
            )),
            claim_ip_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                CLAIM_IP_PER_CALLER_PER_MIN,
            )),
            claim_ip_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                CLAIM_IP_GLOBAL_PER_MIN,
            )),
            // 默认空表 = 拒绝一切注册；main() 启动时按 TAROMESH_SIGNAL_NODES 覆盖。
            signal_whitelist: Arc::new(DashMap::new()),
            signal_nodes: Arc::new(DashMap::new()),
            signal_udp: Arc::new(DashMap::new()),
            pending_commands: Arc::new(DashMap::new()),
            db,
            audit,
            session_secret: Arc::new(session_secret),
            internal_token: Arc::new(internal_token),
            smtp: mailer::SmtpConfig::from_env(),
            update: update::UpdateService::from_env(),
            update_check_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                update::CHECK_PER_CALLER_PER_MIN,
            )),
            update_check_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                update::CHECK_GLOBAL_PER_MIN,
            )),
            update_download_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                update::DOWNLOAD_PER_CALLER_PER_MIN,
            )),
            update_download_global_limits: Arc::new(ratelimit::RateLimiter::per_minute(
                update::DOWNLOAD_GLOBAL_PER_MIN,
            )),
            control_peers: control::new_peer_map(),
            local_api: Arc::new(std::sync::OnceLock::new()),
            commercial: shared_control::commercial::CommercialHooks::from_env(),
        };

        // 恢复节点在线快照（`signal_id` 不落盘，首次对账/心跳填回）。
        for record in state.db.list_peers().await? {
            info!(peer_id = %record.peer_id, is_online = record.is_online, "从数据库恢复节点");
            state.online.insert(
                record.peer_id.clone(),
                PeerStateEvent {
                    peer_id: record.peer_id,
                    remote_ip: record.remote_ip,
                    is_online: record.is_online,
                    connected_at: record.last_seen.max(0) as u64,
                    // `peers_meta` 不持久化归属列：重启后归属是空的，
                    signal_id: String::new(),
                },
            );
        }
        // 恢复 Peer 的管理属性（role/user_type/policy/services）。
        for (peer_id, meta) in state.db.list_peer_meta().await? {
            state.meta.insert(peer_id, meta);
        }
        // 恢复 Signal 节点登记表；可能残留上一次运行的 Online 状态，
        for record in state.db.list_signal_nodes().await? {
            info!(id = %record.id, status = %record.status, "从数据库恢复 Signal 节点");
            state.signal_nodes.insert(record.id.clone(), record);
        }
        // Optional server-side retention. Unlike the client's fixed 5-day local
        if let Ok(raw) = env::var("TAROMESH_AUDIT_RETENTION_DAYS") {
            if let Ok(days) = raw.trim().parse::<i64>() {
                if days > 0 {
                    let cutoff = unix_now() - days * 86_400;
                    match state.db.purge_audit_logs_before(cutoff).await {
                        Ok(removed) if removed > 0 => {
                            info!(removed, days, "已清理过期审计日志")
                        }
                        Ok(_) => {}
                        Err(error) => warn!(%error, "清理过期审计日志失败"),
                    }
                }
            }
        }
        Ok(state)
    }

    /// 测试专用：每个用例一个独立内存库，互不干扰。
    #[cfg(test)]
    async fn test() -> Self {
        let mut state = Self::new(
            Database::init(":memory:").await.expect("打开内存库失败"),
            common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
        )
        .await
        .expect("初始化测试状态失败");
        // 测试用固定密钥：同一进程内签发/校验必须一致，且不依赖环境变量。
        state.session_secret = Arc::new("test-session-secret".to_owned());
        // 单元测试绝不真正发信；忘记密码用例只看 dry-run 行为。
        state.smtp.dry_run = true;
        // 单测会在同一个 state 上连续调用几十次（如虚拟 IP 批量用例），
        let unlimited = || Arc::new(ratelimit::RateLimiter::per_minute(0));
        state.register_limits = unlimited();
        state.register_global_limits = unlimited();
        state.service_register_limits = unlimited();
        state.service_register_global_limits = unlimited();
        state.claim_ip_limits = unlimited();
        state.claim_ip_global_limits = unlimited();
        state.update_check_limits = unlimited();
        state.update_check_global_limits = unlimited();
        state.update_download_limits = unlimited();
        state.update_download_global_limits = unlimited();
        // 测试用临时制品目录，避免污染工作区。
        state.update.artifact_dir =
            std::env::temp_dir().join(format!("taromesh-update-test-{}", std::process::id()));
        state
    }
}

// ---------- 会话签发与鉴权中间件 ----------

/// 单元测试用的内部 API 共享密钥（测试路由与出站客户端都带它）。
#[cfg(test)]
const TEST_INTERNAL_TOKEN: &str = "test-internal-token";

/// 会话票据有效期（秒）：12 小时。
const SESSION_TTL_SECS: i64 = 12 * 3600;

/// `POST /api/v1/auth/login` 的请求体。
#[derive(Debug, Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

/// 登录成功后的会话信息（也是 `GET /api/v1/auth/me` 的应答）。
#[derive(Debug, Serialize)]
struct SessionInfo {
    token: String,
    username: String,
    role: String,
    /// VIP 等级（0 = 非 VIP）。
    vip_level: i64,
    /// VIP 到期时间（Unix 秒）；0 = 无。
    vip_expires_at: i64,
    /// VIP 剩余天数（向上取整）；非 VIP 为 `null`。
    vip_days_left: Option<i64>,
}

/// 当前 Unix 秒。
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs() as i64)
        .unwrap_or_default()
}

/// 签发会话票据。
fn issue_session(state: &AppState, user: &storage::UserRow) -> SessionInfo {
    let now = now_secs();
    let expires_at = now + SESSION_TTL_SECS;
    // 角色以库里**此刻生效**的为准（VIP 过期自动降级为 Free）。
    let role = storage::effective_role(&user.role, user.vip_expires_at, now);
    SessionInfo {
        token: storage::sign_session(&user.account, &role, expires_at, &state.session_secret),
        username: user.account.clone(),
        role: role.clone(),
        vip_level: user.vip_level,
        vip_expires_at: user.vip_expires_at,
        vip_days_left: storage::vip_days_left(&role, user.vip_expires_at, now),
    }
}

/// 登录：口令正确才签发票据。
async fn auth_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
    Json(request): Json<LoginRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let username = request.username.trim();
    let audit_ip = audit::request_ip(&headers, connect.map(|value| value.0));
    let audit_failure = |status: &'static str, reason: &'static str| {
        let state = state.clone();
        let username = username.to_owned();
        let audit_ip = audit_ip.clone();
        async move {
            state.audit.record_event(
                &username,
                &audit_ip,
                "auth",
                "login",
                &username,
                status,
                serde_json::json!({ "reason": reason, "role": "" }),
            );
        }
    };
    if username.is_empty() || request.password.is_empty() {
        audit_failure("denied", "empty_credentials").await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Invalid username or password") })),
        );
    }
    let now = unix_now();
    if let Some(seconds) = state.login_limits.locked_for(username, now) {
        audit_failure("denied", "locked").await;
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "message": login_locked_message(seconds) })),
        );
    }
    let Some(hash) = state
        .db
        .password_hash_of(username)
        .await
        .ok()
        .flatten()
        .filter(|hash| !hash.is_empty())
    else {
        // 账号不存在（或没有口令）：仍走一次哈希校验，把响应时间对齐到
        let _ = storage::verify_password(&request.password, DUMMY_HASH);
        state.login_limits.record_failure(username, now);
        audit_failure("failure", "unknown_account").await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Invalid username or password") })),
        );
    };
    if !storage::verify_password(&request.password, &hash) {
        state.login_limits.record_failure(username, now);
        audit_failure("failure", "bad_password").await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Invalid username or password") })),
        );
    }
    let Some(user) = state.db.user_by_account(username).await.ok().flatten() else {
        state.login_limits.record_failure(username, now);
        audit_failure("failure", "unknown_account").await;
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Invalid username or password") })),
        );
    };
    if user.disabled != 0 {
        audit_failure("denied", "account_disabled").await;
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "message": tr("Account is disabled") })),
        );
    }
    info!(%user.account, role = %user.role, "管理员/用户登录成功");
    state.login_limits.record_success(username);
    state.audit.record_event(
        &user.account,
        &audit_ip,
        "auth",
        "login",
        &user.account,
        "success",
        serde_json::json!({ "role": user.role }),
    );
    (
        StatusCode::OK,
        Json(serde_json::to_value(issue_session(&state, &user)).unwrap()),
    )
}

/// 账号不存在时用来"空转"的哈希，避免用响应时间枚举账号。
const DUMMY_HASH: &str = "$2b$12$K3JNi5wYkXw8nQ2pZq7hS0eR5tYw9uI0oP3jK7mN2qVxC4aZ8bG6d";

/// 校验当前会话（前端刷新页面时确认票据还有效）。
async fn auth_me(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, .. } | AuthOutcome::User { username, .. } => {
            // 票据只证明身份；VIP 状态以库里此刻的记录为准。
            let Some(user) = state.db.user_by_account(&username).await.ok().flatten() else {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(
                        serde_json::json!({ "message": tr("Not signed in or the session has expired") }),
                    ),
                );
            };
            let now = now_secs();
            let role = storage::effective_role(&user.role, user.vip_expires_at, now);
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "username": user.account,
                    "role": role,
                    "vip_level": user.vip_level,
                    "vip_expires_at": user.vip_expires_at,
                    "vip_days_left": storage::vip_days_left(&role, user.vip_expires_at, now),
                })),
            )
        }
        AuthOutcome::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Not signed in or the session has expired") })),
        ),
    }
}

/// 鉴权结果：区分"是谁"与"能不能写"。
#[derive(Debug, Clone, PartialEq, Eq)]
enum AuthOutcome {
    /// 管理员：可读可写。
    Admin { username: String, role: String },
    /// 普通用户：只读。
    User { username: String, role: String },
    /// 无有效票据。
    Unauthorized,
}

/// 从 `Authorization: Bearer <token>` 解析身份。
async fn authenticate(state: &AppState, headers: &HeaderMap) -> AuthOutcome {
    let Some(token) = bearer_token(headers) else {
        return AuthOutcome::Unauthorized;
    };
    let Some((account, _role)) = storage::verify_session(&token, &state.session_secret, now_secs())
    else {
        return AuthOutcome::Unauthorized;
    };
    // 查库确认账号仍在、角色以库为准（数据库是进程内池，微秒级）。
    let role = match state.db.user_by_account(&account).await {
        Ok(Some(user)) if user.disabled == 0 => user.role,
        _ => return AuthOutcome::Unauthorized,
    };
    if role.eq_ignore_ascii_case(storage::ROLE_ADMIN) {
        AuthOutcome::Admin {
            username: account,
            role,
        }
    } else {
        AuthOutcome::User {
            username: account,
            role,
        }
    }
}

/// 取出 `Authorization: Bearer <token>` 里的 token。
fn bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_owned())
    }
}

/// 管理面的鉴权中间件：必须是管理员会话。
async fn require_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { .. } => next.run(request).await,
        AuthOutcome::User { .. } => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "message": tr("Administrator privileges required") })),
        )
            .into_response(),
        AuthOutcome::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Not signed in or the session has expired") })),
        )
            .into_response(),
    }
}

/// 内部 API（`/api/v1/internal/*`）的鉴权中间件：必须带正确 `X-Internal-Token`。
async fn require_internal_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let provided = headers
        .get(common::internal_token::TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if common::internal_token::matches(state.internal_token.value(), provided) {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(
            serde_json::json!({ "message": tr("Internal APIs require a valid X-Internal-Token") }),
        ),
    )
        .into_response()
}

#[derive(Debug, Serialize)]
struct PeerActionResponse {
    success: bool,
    message: String,
}

#[derive(Debug, Deserialize)]
struct UserUpgradeRequest {
    peer_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct DisconnectRequest {
    peer_id: String,
}

#[derive(Debug, Serialize)]
struct UserUpgradeResponse {
    success: bool,
    message: String,
    user_type: String,
    policy: String,
}

/// 测试用的 Coturn 中继配置。`config` 的 TCP 443 是 `tls-listening-port`，
fn taromesh_relays() -> Vec<RelayServer> {
    default_relay_servers()
}

/// 初始管理员口令：显式配置优先，否则生成随机值。
fn initial_admin_password(explicit: Option<&str>) -> (String, bool) {
    match explicit.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => (value.to_owned(), true),
        None => (storage::generate_secret(), false),
    }
}

/// 解析内部 API 共享密钥并播报来源。
fn resolve_internal_token(
) -> Result<common::internal_token::InternalToken, Box<dyn std::error::Error>> {
    use common::internal_token::{TokenSource, TOKEN_ENV};
    let token = common::internal_token::resolve().map_err(|error| {
        format!(
            "解析内部 API 共享密钥失败（{TOKEN_ENV} / {}）: {error}",
            common::internal_token::default_token_path().display()
        )
    })?;
    let path = token
        .path()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    match token.source() {
        TokenSource::Env => info!(env = TOKEN_ENV, "内部 API 共享密钥来自环境变量"),
        TokenSource::File => info!(path = %path, "内部 API 共享密钥已从文件加载"),
        TokenSource::GeneratedFile => warn!(
            path = %path,
            "未配置 {TOKEN_ENV}：已生成随机内部 API 共享密钥并落盘；             独立部署的 Signal 必须读取同一文件，或两侧配置同一个 {TOKEN_ENV}"
        ),
    }
    Ok(token)
}

/// 用 `TAROMESH_LOG` 初始化日志过滤。config.ini 的 `[WebServer] loglevel`
fn init_tracing() {
    let filter = env::var("TAROMESH_LOG")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "info".to_owned());
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .init();
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // 会写入 TAROMESH_LOG，并覆盖外部环境变量。
    config::load_and_apply()?;
    init_tracing();
    // 内部 API 共享密钥：显式配置优先，否则读/建与可执行文件同目录的
    let internal_token = resolve_internal_token()?;
    let state = AppState::new(Database::from_env().await?, internal_token).await?;
    // SMTP 未配置不是致命错误（其余功能照常），但找回密码会 100% 失败：
    if !state.smtp.is_configured() && !state.smtp.dry_run {
        warn!("SMTP 未配置（TAROMESH_SMTP_HOST/FROM/USER/PASSWORD）：账号找回密码功能不可用");
    }
    // 默认管理员播种：`admin` 不存在时建号。
    let explicit_admin_password = env::var("WEB_ADMIN_PASSWORD").ok();
    let (admin_password, admin_password_from_env) =
        initial_admin_password(explicit_admin_password.as_deref());
    match state
        .db
        .seed_default_admin(&admin_password, now_secs())
        .await
    {
        Ok(true) if admin_password_from_env => {
            warn!(
                account = storage::DEFAULT_ADMIN_ACCOUNT,
                "已按 WEB_ADMIN_PASSWORD 播种管理员账号"
            );
        }
        Ok(true) => {
            warn!(
                account = storage::DEFAULT_ADMIN_ACCOUNT,
                password = %admin_password,
                "未配置 WEB_ADMIN_PASSWORD：已生成随机初始管理员口令（只打印这一次），请立即登录并修改"
            );
        }
        Ok(false) => {}
        Err(error) => {
            return Err(format!("播种默认管理员失败: {error:#}").into());
        }
    }
    // 内置系统 Server 账号播种：`system_server` 不存在时建号。
    match state.db.seed_system_server_user(now_secs()).await {
        Ok(seed) => {
            if seed.created {
                warn!(
                    account = storage::SYSTEM_SERVER_ACCOUNT,
                    token = %seed.token.clone().unwrap_or_default(),
                    "已创建内置 system_server 账号（Token 只打印这一次；用 TAROMESH_SYSTEM_SERVER_TOKEN 可显式指定）"
                );
            } else if seed.token_changed {
                warn!(
                    account = storage::SYSTEM_SERVER_ACCOUNT,
                    token = %seed.token.clone().unwrap_or_default(),
                    "system_server 的 Token 原为公开默认值，已轮换为新值——请更新 Server 节点的 user_token"
                );
            }
            if seed.password_rotated {
                warn!(
                    account = storage::SYSTEM_SERVER_ACCOUNT,
                    "system_server 的历史默认口令已失效（改为随机值）；需要口令登录请设置 TAROMESH_SYSTEM_SERVER_PASSWORD"
                );
            }
        }
        Err(error) => {
            return Err(format!("播种内置系统 Server 账号失败: {error:#}").into());
        }
    }
    // Signal 接入白名单：空表 = 拒绝一切注册（fail-closed），必须显眼地喊出来，
    state.set_signal_whitelist(signal_nodes_from_env());
    // GUI 新增/改地址的 Signal 会落库到 signal_nodes；启动时把库里已有、
    merge_persisted_signal_nodes(&state);
    if state.signal_whitelist.is_empty() {
        warn!("{SIGNAL_NODES_ENV} 未配置或为空：Signal 注册将被全部拒绝（403），策略推送不可用");
    } else {
        info!(
            count = state.signal_whitelist.len(),
            "已加载 Signal 接入白名单"
        );
    }
    // 白名单里配置过、库里还没记录的节点播种成 Offline（"已配置但未接入"）；
    let whitelisted: Vec<(String, String)> = state
        .signal_whitelist
        .iter()
        .map(|entry| (entry.key().clone(), entry.value().clone()))
        .collect();
    for (id, base) in whitelisted {
        if state.signal_nodes.contains_key(&id) {
            continue;
        }
        let address = signal_address_from_base(&base);
        if let Err(error) = state.db.seed_signal_node(&id, &address).await {
            warn!(%error, %id, "播种 Signal 节点记录失败");
        }
        state.signal_nodes.insert(
            id.clone(),
            SignalNodeRecord {
                id: id.clone(),
                address: address.clone(),
                status: SIGNAL_STATUS_OFFLINE.to_owned(),
                last_sync_at: 0,
            },
        );
    }
    // 拆库后的启动对齐放后台：Signal 可能还没起、也可能在另一台机器上，
    tokio::spawn(align_with_signal(state.clone()));
    // Signal 节点的在线状态同样后台维护：没有心跳就翻离线，
    tokio::spawn(sweep_signal_nodes_loop(state.clone()));
    // VIP 到期检查：每 5 分钟把过期 VIP 降级为 Free（需求 #3），并让
    tokio::spawn(vip_expiry_loop(state.clone()));
    // 受保护的管理面：一律要票据，且**只放行管理员**（读也一样）。
    let protected = Router::new()
        // 审计日志含登录 IP、管理操作明细，读/导出只给管理员。
        .route("/api/v1/audit/logs", get(audit::list_logs))
        .route("/api/v1/audit/logs/export", get(audit::export_logs))
        .route("/api/v1/policy", post(save_policy).put(save_policy))
        // 集群全景：所有已登记 Signal 的状态与 Peer 承载数。
        .route(
            "/api/v1/signals",
            get(get_signals)
                .post(save_signal)
                .put(save_signal)
                .delete(delete_signal),
        )
        // 用户管理：列表/创建/修改/删除。
        .route(
            "/api/v1/users",
            get(get_users_filtered)
                .post(create_user)
                .put(update_user)
                .delete(delete_user),
        )
        .route("/api/v1/users/batch-delete", post(batch_delete_users))
        .route("/api/v1/users/disable", post(disable_users))
        .route("/api/v1/users/enable", post(enable_users))
        .route("/api/v1/users/batch-disable", post(disable_users))
        .route("/api/v1/users/batch-enable", post(enable_users))
        .route("/api/v1/peers/batch-delete", post(batch_delete_peers))
        .route("/api/v1/user/upgrade", post(upgrade_user))
        // 解绑 Peer↔用户：管理面操作，必须带管理员票据。曾放在公开
        .route("/api/v1/users/unbind", post(unbind_user))
        // 各套餐的节点数量上限（默认 100；0 = 不限）。
        .route(
            "/api/v1/policy/max-peers",
            get(get_policy_max_peers).put(save_policy_max_peers),
        )
        // 自动更新制品管理：登记（external/元数据）、上传（multipart）、
        .route(
            "/api/v1/update/artifacts",
            get(update::list_artifacts).post(update::create_artifact),
        )
        // 上传端点放在 artifacts 之外的独立前缀，避免与 `/artifacts/:id`
        .route("/api/v1/update/upload", post(update::upload_artifact))
        .route(
            "/api/v1/update/artifacts/:id",
            put(update::update_artifact).delete(update::delete_artifact),
        )
        .route(
            "/api/v1/update/artifacts/:id/publish",
            post(update::publish_artifact),
        )
        .layer(middleware::from_fn_with_state(state.clone(), require_admin))
        // Outermost layer: records both successful and denied management
        .layer(middleware::from_fn_with_state(
            state.clone(),
            audit::middleware,
        ));

    // 内部 API（/api/v1/internal/*）：只有 Signal 会调用，全部要求
    let internal = Router::new()
        // Signal 转发的 Peer 命令执行结果，回填 command_peer 的 pending 表。
        .route(
            "/api/v1/internal/peer_command_result",
            post(peer_command_result),
        )
        .route("/api/v1/internal/peer_event", post(peer_event))
        .route("/api/v1/internal/peer_device", post(peer_device))
        // Signal 接入注册：白名单校验不过一律 403（见 signal_register）。
        .route("/api/v1/internal/signal/register", post(signal_register))
        // 精准在线状态查询的上游端点（Signal 差集复核用）：只回指定
        .route("/api/v1/internal/peer_status", post(internal_peer_status))
        // 注册前身份校验：已绑定用户的 peer_id 只能由该用户 token 注册。
        .route(
            "/api/v1/internal/peer/register_check",
            post(peer_register_check),
        )
        // Signal 全量 Peer 对账快照（注册成功后/收到对账请求时上报）。
        .route("/api/v1/internal/peers/sync", post(peers_sync))
        // Server 节点登记：校验 user_token 并记录节点类型/地址/端口范围。
        .route(
            "/api/v1/internal/server/register",
            post(register_server_node),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_internal_token,
        ));

    // 会话级（管理员 + 普通用户）：普通用户只能看到/操作自己名下的 Peer，
    let session = Router::new()
        .route("/api/v1/peers", get(get_peers_scoped_filtered))
        .route("/api/v1/peers/disconnect", post(disconnect_peer_scoped))
        // 管理命令：经 Signal 下发到在线 Peer 执行（拉黑/解拉黑/列出
        .route("/api/v1/peers/command", post(command_peer_scoped))
        .route(
            "/api/v1/account/profile",
            get(get_my_profile).put(update_my_profile),
        )
        .route(
            "/api/v1/account/policy",
            get(get_my_policy).put(save_my_policy),
        )
        .route(
            "/api/v1/account/branding",
            get(get_my_branding).put(save_my_branding),
        )
        .route(
            "/api/v1/account/branding/logo",
            post(upload_my_branding_logo),
        )
        // 节点自助管理：分页列表、预分配、删除（删除会通知在线设备重置 Token）。
        .route(
            "/api/v1/account/peers",
            get(get_account_peers).post(add_account_peer),
        )
        .route(
            "/api/v1/account/peers/:peer_id",
            delete(delete_account_peer),
        )
        // 账单：创建订单 / 查询订单状态。
        .route("/api/v1/billing/orders", post(create_billing_order))
        .route("/api/v1/billing/orders/:order_id", get(get_billing_order))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_session,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            audit::middleware,
        ));

    let app = Router::new()
        // 登录/会话：唯一的免鉴权入口（其余管理面都要求有效票据）。
        .route("/api/v1/auth/login", post(auth_login))
        .route("/api/v1/auth/me", get(auth_me))
        // Commercial clients upload local audit batches through Signal's
        .route("/api/v1/audit/ingest", post(audit::ingest))
        // 二级单体控制面：Web Server 本身托管 Peer WebSocket 信令。
        .route("/ws", get(control::ws_handler))
        // 策略读取是 Peer 面的公开读（客户端只带 X-User-Type 经 Signal 中转
        .route("/api/v1/policy", get(get_policy))
        // 内部 API（Signal 专用）单独成组，统一在下面挂 X-Internal-Token 鉴权。
        .merge(internal)
        .route("/api/v1/users/bind", post(bind_user))
        .route("/api/v1/users/me", get(get_my_user))
        // 被动服务注册（ToDesk）：经 Signal 中转调用，签发全局唯一凭据。
        .route("/api/v1/services/register", post(register_service))
        // 虚拟 IPv4 领取（L3 组网的寻址前提）：Peer 面接口，身份来自
        .route("/api/v1/peers/virtual-ip", post(claim_virtual_ip))
        // 分配 Peer ID：客户端首次启动（无 `--node-id`）时领取，
        .route("/api/v1/peers/allocate-id", post(allocate_peer_id))
        // 节点类型查询（Peer 面）：客户端据此校验发布目标必须是 server
        .route("/api/v1/peers/node-info", post(node_info))
        .route("/api/v1/peers/roles", post(peer_roles))
        // 用户名下的节点列表（GUI 登录后展示"我注册了哪些节点"）。
        .route("/api/v1/users/peers", post(user_peers))
        // 自助注册（服务器版 GUI 首次启动引导用）：返回新用户的绑定 token。
        .route("/api/v1/users/register", post(register_user))
        // 账号 + 口令登录（替代手动粘贴 token）；失败统一 401，不区分账号
        .route("/api/v1/users/login", post(login_peer_user))
        .route("/api/v1/users/forgot", post(forgot_password))
        .route("/api/v1/users/reset", post(reset_password))
        // 老账号补设找回邮箱（登录后可调用，身份由 X-Peer-Id 的绑定关系确定）。
        .route("/api/v1/users/email", post(update_user_email))
        // 可用作发布目标的 Server 节点列表（GUI 的发布页候选）。
        .route("/api/v1/servers/list", post(list_servers))
        .route("/api/v1/servers/port-check", post(server_port_check))
        // 会话级接口（普通用户也放行，按资源归属校验）。
        .merge(session)
        // 应用开发商/服务提供商支持联系方式（公开，无鉴权）：客户端在
        .route("/api/v1/support", get(get_support_contact))
        // 应用品牌信息（名称/Logo/联系方式/文案）：About 页面与动态图标用。
        .route("/api/v1/branding", get(get_branding))
        // 账单回调（聚合支付 → 网站 → 本接口）：用独立密钥校验，不走会话。
        .route("/api/v1/billing/activate", post(billing_activate))
        // 被动服务路由查询（访客侧）：按服务 ID 反查托管方 Peer 与在线
        .route(
            "/api/v1/services/lookup",
            get(lookup_service).post(lookup_services),
        )
        // 自动更新（公开、限流）：客户端/移动端查询版本与下载制品。
        .route("/api/v1/update/check", get(update::update_check))
        .route(
            "/api/v1/update/download/id/:id",
            get(update::update_download_by_id),
        )
        .route(
            "/api/v1/update/download/:platform/:arch/:version",
            get(update::update_download),
        )
        // 黑名单不再有服务器侧接口：拉黑/解拉黑/查询全部经 Signal 的
        .merge(protected)
        .fallback(assets::static_handler)
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
                .allow_headers(Any),
        )
        // 按 Accept-Language 为本次请求选择 API 错误文案语言（缺省英文）。
        .layer(middleware::from_fn(request_lang))
        .with_state(state.clone());
    // WebSocket 的 WebRequest 通过进程内 Router 调 API。必须先完成
    let _ = state.local_api.set(app.clone());

    let port = env::var("WEB_SERVER_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(7080);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    // HTTPS 开关：证书与私钥成对配置才启用 TLS；只配一半直接拒绝启动。
    let tls = common::tls::tls_paths("WEB_TLS_CERT_FILE", "WEB_TLS_KEY_FILE")
        .map_err(|error| format!("{error}"))?;
    match tls {
        Some((cert, key)) => {
            let config = common::tls::server_config(&cert, &key)
                .map_err(|error| format!("加载 TLS 证书失败: {error:#}"))?;
            let acceptor = tokio_rustls::TlsAcceptor::from(config);
            info!("用户策略服务监听 0.0.0.0:{port}（HTTPS/TLS）");
            serve_tls(listener, app, acceptor).await?;
        }
        None => {
            info!("用户策略服务监听 0.0.0.0:{port}（明文 HTTP；配置 WEB_TLS_CERT_FILE/KEY_FILE 启用 HTTPS）");
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await?;
        }
    }
    Ok(())
}

/// 在已握手的 TLS 流上逐连接托管 HTTP/1.1 服务（axum 0.7 无 TLS 变体）。
async fn serve_tls(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    acceptor: tokio_rustls::TlsAcceptor,
) -> Result<(), Box<dyn std::error::Error>> {
    use tower::Service;
    loop {
        let (stream, peer) = listener.accept().await?;
        let acceptor = acceptor.clone();
        let app = app.clone();
        tokio::spawn(async move {
            let tls = match acceptor.accept(stream).await {
                Ok(tls) => tls,
                Err(error) => {
                    warn!(%peer, %error, "TLS 握手失败，断开该连接");
                    return;
                }
            };
            let io = hyper_util::rt::TokioIo::new(tls);
            let service = app.clone().into_service::<axum::body::Body>();
            let conn = hyper::server::conn::http1::Builder::new().serve_connection(
                io,
                hyper::service::service_fn(
                    move |mut request: hyper::Request<hyper::body::Incoming>| {
                        let mut service = service.clone();
                        // Keep the router's `ConnectInfo` extractor working on
                        request
                            .extensions_mut()
                            .insert(axum::extract::ConnectInfo(peer));
                        async move {
                            match service.call(request.map(axum::body::Body::new)).await {
                                Ok(response) => Ok::<_, std::convert::Infallible>(response),
                                Err(never) => match never {},
                            }
                        }
                    },
                ),
            );
            if let Err(error) = conn.with_upgrades().await {
                debug!(%peer, %error, "HTTPS 连接结束");
            }
        });
    }
}

/// 读取某个套餐的策略。
async fn get_policy(State(state): State<AppState>, headers: HeaderMap) -> Json<UserPolicy> {
    // 身份优先：Signal 注入的 `X-Peer-Id` 带签名，能查到绑定用户时以
    let mut user_type = headers
        .get("X-User-Type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("no_user")
        .to_owned();
    let mut per_user = None;
    if let Ok(peer_id) = trusted_peer_id(&state, &headers) {
        // 已验签的 Peer：角色只认库里的绑定关系。没有绑定时强制 no_user，
        user_type = "no_user".to_owned();
        if let Ok(Some(binding)) = state.db.binding_by_peer(&peer_id).await {
            if let Ok(Some(user)) = state.db.user_by_account(&binding.account).await {
                let role = storage::effective_role(&user.role, user.vip_expires_at, unix_now());
                user_type = common::policy_user_type_for_role(&role).to_owned();
                per_user = state.db.user_policy(&binding.account).await.ok().flatten();
            }
        }
    }
    let mut policy = match state.db.load_policy(&user_type).await {
        Ok(Some(policy)) => policy,
        Ok(None) => mock_policy(&user_type),
        Err(error) => {
            warn!(%error, %user_type, "读取数据库策略失败，回退内置默认");
            mock_policy(&user_type)
        }
    };
    // 用户自己的 Relay/STUN 覆盖（非空才覆盖；空 = 沿用角色默认）。
    if let Some((relays, stuns)) = per_user {
        if !relays.is_empty() {
            policy.relays = relays;
        }
        if !stuns.is_empty() {
            policy.stuns = stuns;
        }
    }
    Json(policy)
}

#[derive(Debug, Deserialize)]
struct PolicySaveRequest {
    user_type: String,
    max_connections: u32,
    max_publish_ports: u32,
    /// `null` / 字段缺省 = 不限速；`0` = 封禁（不下发任何字节）。
    #[serde(default)]
    rate_limit_kbps: Option<u32>,
    /// 中继服务器列表：给了数组（可为空 = 不配中继）就校验后落盘；
    #[serde(default)]
    relays: Option<Vec<RelayServer>>,
    /// STUN 服务器列表：同上；显式保存空列表会被拒绝——空列表会静默
    #[serde(default)]
    stuns: Option<Vec<StunServer>>,
}

/// 校验并规范化中继列表：去空白、拒绝空 URL 与非 `turn:`/`turns:` scheme。
fn prepare_relays(input: Vec<RelayServer>) -> Result<Vec<RelayServer>, String> {
    let mut relays = Vec::with_capacity(input.len());
    for (index, relay) in input.into_iter().enumerate() {
        let position = index + 1;
        let url = relay.url.trim().to_owned();
        let username = relay.username.trim().to_owned();
        let credential = relay.credential.trim().to_owned();
        if url.is_empty() {
            return Err(format!("第 {position} 个中继的 URL 不能为空"));
        }
        if !(url.starts_with("turn:") || url.starts_with("turns:")) {
            return Err(format!(
                "第 {position} 个中继 URL 必须以 turn:/turns: 开头: {url}"
            ));
        }
        relays.push(RelayServer {
            url,
            username,
            credential,
        });
    }
    Ok(relays)
}

/// 校验并规范化 STUN 列表：去空白、拒绝空 URL 与非 `stun:`/`stuns:` scheme。
fn prepare_stuns(input: Vec<StunServer>) -> Result<Vec<StunServer>, String> {
    let mut stuns = Vec::with_capacity(input.len());
    for (index, stun) in input.into_iter().enumerate() {
        let position = index + 1;
        let url = stun.url.trim().to_owned();
        if url.is_empty() {
            return Err(format!("第 {position} 个 STUN 服务器的 URL 不能为空"));
        }
        if !(url.starts_with("stun:") || url.starts_with("stuns:")) {
            return Err(format!(
                "第 {position} 个 STUN URL 必须以 stun:/stuns: 开头: {url}"
            ));
        }
        stuns.push(StunServer { url });
    }
    Ok(stuns)
}

#[derive(Debug, Serialize)]
struct PolicySaveResponse {
    success: bool,
    message: String,
    /// 落盘后的真实值，前端直接用它刷新表单，避免"以为存了其实没存"。
    policy: UserPolicy,
}

/// 保存某个套餐的策略到数据库，`GET /api/v1/policy` 随即读到新值。
async fn save_policy(
    State(state): State<AppState>,
    Json(request): Json<PolicySaveRequest>,
) -> (StatusCode, Json<PolicySaveResponse>) {
    let existing = state
        .db
        .load_policy(&request.user_type)
        .await
        .unwrap_or(None);
    if !common::POLICY_USER_TYPES.contains(&request.user_type.as_str()) {
        return policy_save_rejected(
            &request.user_type,
            &existing,
            format!("未知的套餐类型: {}", request.user_type),
        );
    }

    let relays = match request.relays {
        Some(relays) => match prepare_relays(relays) {
            Ok(relays) => relays,
            Err(message) => return policy_save_rejected(&request.user_type, &existing, message),
        },
        None => existing
            .as_ref()
            .map(|policy| policy.relays.clone())
            .unwrap_or_else(default_relay_servers),
    };
    let stuns = match request.stuns {
        Some(stuns) => match prepare_stuns(stuns) {
            Ok(stuns) if stuns.is_empty() => {
                return policy_save_rejected(
                    &request.user_type,
                    &existing,
                    "STUN 列表不能为空（清空会关掉客户端的公网映射探测）".into(),
                );
            }
            Ok(stuns) => stuns,
            Err(message) => return policy_save_rejected(&request.user_type, &existing, message),
        },
        None => existing
            .as_ref()
            .map(|policy| policy.stuns.clone())
            .filter(|stuns| !stuns.is_empty())
            .unwrap_or_else(stun_servers_from_env),
    };
    let policy = UserPolicy {
        max_connections: request.max_connections,
        max_publish_ports: request.max_publish_ports,
        // None = 不限速（落库为 NULL，绝不能写 0）；Some(0) = 封禁。
        rate_limit_kbps: request.rate_limit_kbps,
        relays,
        stuns,
    };
    // 记录「该角色的设置已变更」，并给这些用户的在线 Peer 在下次启动时
    {
        let now = unix_now();
        if let Ok(users) = state.db.list_users().await {
            for user in users {
                let role = storage::effective_role(&user.role, user.vip_expires_at, now);
                if common::policy_user_type_for_role(&role) == request.user_type {
                    let _ = state.db.mark_settings_updated(&user.account, now).await;
                }
            }
        }
    }

    if let Err(error) = state
        .db
        .save_policy(&request.user_type, &policy, unix_now())
        .await
    {
        warn!(%error, user_type = %request.user_type, "策略写入数据库失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(PolicySaveResponse {
                success: false,
                message: format!("策略写入数据库失败: {error}"),
                policy,
            }),
        );
    }

    // 策略本体已落盘，再通知所有在线 Signal 刷新缓存。
    let (pushed, failed) = push_policy_to_signals(&state, &request.user_type, &policy).await;

    info!(
        user_type = %request.user_type,
        max_connections = policy.max_connections,
        rate_limit_kbps = ?policy.rate_limit_kbps,
        relays = policy.relays.len(),
        stuns = policy.stuns.len(),
        pushed,
        failed,
        "用户策略已保存"
    );
    (
        StatusCode::OK,
        Json(PolicySaveResponse {
            success: true,
            message: format!(
                "套餐 {} 的策略已保存（Signal 策略推送：成功 {pushed}、失败 {failed}）",
                request.user_type
            ),
            policy,
        }),
    )
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default() as i64
}

/// `policy` 字段回显**当前已存值**（没存过则回退内置默认），让前端刷新
fn policy_save_rejected(
    user_type: &str,
    existing: &Option<UserPolicy>,
    message: String,
) -> (StatusCode, Json<PolicySaveResponse>) {
    warn!(%user_type, %message, "策略保存被拒：中继/STUN 列表校验失败");
    let policy = existing.clone().unwrap_or_else(|| mock_policy(user_type));
    (
        StatusCode::BAD_REQUEST,
        Json(PolicySaveResponse {
            success: false,
            message,
            policy,
        }),
    )
}

// ---------- Signal 接入注册与状态维护 ----------

/// Signal Server 的接入注册（启动与心跳重注册时调用）。
async fn signal_register(
    State(state): State<AppState>,
    Json(request): Json<SignalRegisterRequest>,
) -> (StatusCode, Json<SignalRegisterAck>) {
    let signal_id = request.signal_id.trim();
    let address = request.address.trim();

    let Some(expected) = state.signal_base(signal_id) else {
        warn!(%signal_id, %address, "拒绝未在白名单中的 Signal 注册");
        return (
            StatusCode::FORBIDDEN,
            Json(SignalRegisterAck {
                success: false,
                message: format!(
                    "signal_id={signal_id} address={address} 不在接入白名单\
                     （{SIGNAL_NODES_ENV} 未配置或不含该条目）"
                ),
                nodes: Vec::new(),
            }),
        );
    };
    if signal_address_from_base(&expected) != address {
        let expected_address = signal_address_from_base(&expected);
        warn!(%signal_id, %address, expected = %expected_address, "Signal 注册地址与白名单不一致");
        return (
            StatusCode::FORBIDDEN,
            Json(SignalRegisterAck {
                success: false,
                message: format!(
                    "signal_id={signal_id} 上报地址 {address} 与白名单配置 {expected_address} 不一致"
                ),
                nodes: Vec::new(),
            }),
        );
    }

    // 记录本节点上报的 UDP 通知地址（可为空）：供其它节点发送尽力而为的通知。
    let udp_address = request.udp_address.trim();
    if udp_address.is_empty() {
        state.signal_udp.remove(signal_id);
    } else {
        state
            .signal_udp
            .insert(signal_id.to_owned(), udp_address.to_owned());
    }

    // 心跳重注册（每 30s 一次）只在状态翻转时 info 播报，稳态降为 debug，
    let was_online = state
        .signal_nodes
        .get(signal_id)
        .map(|node| node.status == SIGNAL_STATUS_ONLINE)
        .unwrap_or(false);
    if was_online {
        debug!(%signal_id, %address, "Signal 心跳注册通过白名单校验");
    } else {
        info!(%signal_id, %address, "Signal 注册通过白名单校验");
        state.audit.record_event(
            signal_id,
            "",
            "node",
            "signal.register",
            signal_id,
            "success",
            serde_json::json!({ "address": address }),
        );
    }
    let record = SignalNodeRecord {
        id: signal_id.to_owned(),
        address: address.to_owned(),
        status: SIGNAL_STATUS_ONLINE.to_owned(),
        last_sync_at: unix_now(),
    };
    update_signal_node(&state, &record).await;

    // 下发当前在线节点表：Signal 据此刷新节点间广播目标（含自己的 UDP 地址）。
    let nodes = online_node_table(&state);
    (
        StatusCode::OK,
        Json(SignalRegisterAck {
            success: true,
            message: format!("Signal {signal_id} 注册成功"),
            nodes,
        }),
    )
}

/// 更新一个 Signal 节点记录：内存为准，数据库尽力而为。
async fn update_signal_node(state: &AppState, node: &SignalNodeRecord) {
    if let Err(error) = state
        .db
        .upsert_signal_node(&node.id, &node.address, &node.status, node.last_sync_at)
        .await
    {
        warn!(%error, id = %node.id, "Signal 节点状态写入数据库失败（下次心跳自愈）");
    }
    state.signal_nodes.insert(node.id.clone(), node.clone());
}

/// 当前在线 Signal 节点表（供注册应答下发给各节点作广播目标）。
fn online_node_table(state: &AppState) -> Vec<SignalNodeAddr> {
    state
        .signal_nodes
        .iter()
        .filter(|entry| entry.value().status == SIGNAL_STATUS_ONLINE)
        .map(|entry| {
            let node = entry.value();
            SignalNodeAddr {
                id: node.id.clone(),
                http: signal_base_for_node(state, &node.id, &node.address),
                udp: state
                    .signal_udp
                    .get(&node.id)
                    .map(|udp| udp.clone())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// 已登记的 Signal 节点集群列表（`GET /api/v1/signals`）。
async fn get_signals(State(state): State<AppState>) -> Json<Vec<SignalInfo>> {
    // DashMap 迭代顺序不保证，按 id 排序返回，方便前端与测试稳定比对。
    let mut nodes: Vec<SignalInfo> = state
        .signal_nodes
        .iter()
        .map(|entry| {
            let node = entry.value();
            SignalInfo {
                id: node.id.clone(),
                address: node.address.clone(),
                status: node.status.clone(),
                last_sync_at: node.last_sync_at,
                peer_count: 0,
            }
        })
        .collect();
    // 在线池先做一次归属统计，避免每个节点各扫一遍全表。
    let mut counts: HashMap<String, usize> = HashMap::new();
    for entry in state.online.iter() {
        let event = entry.value();
        if event.is_online && !event.signal_id.is_empty() {
            *counts.entry(event.signal_id.clone()).or_default() += 1;
        }
    }
    for node in &mut nodes {
        node.peer_count = counts.get(&node.id).copied().unwrap_or(0);
    }
    nodes.sort_by(|left, right| left.id.cmp(&right.id));
    Json(nodes)
}

/// `POST/PUT /api/v1/signals` 的请求体：新增或修改一个 Signal 节点。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct SignalSaveRequest {
    pub id: String,
    pub address: String,
}

/// `POST/PUT /api/v1/signals`：新增或修改一个 Signal 节点。
async fn save_signal(
    State(state): State<AppState>,
    Json(request): Json<SignalSaveRequest>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let id = request.id.trim().to_owned();
    let address = request.address.trim().to_owned();
    if id.is_empty() || address.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "Signal ID and address are both required".into(),
            }),
        );
    }
    // 归一化成白名单格式；拒绝 ftp:// 之类的未知协议。
    let Some(base) = signal_base_from_value(&address) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: format!("地址协议不受支持: {address}（需要 http(s):// 或裸 host:port）"),
            }),
        );
    };
    // 入库地址保留 scheme：否则管理员添加的 http:// 节点重启后会按 https
    let display = base.clone();
    // 已存在的节点只在地址变化时重置状态；同地址重复保存保持原状态。
    let existing = state.signal_nodes.get(&id).map(|node| node.clone());
    let unchanged = existing
        .as_ref()
        .is_some_and(|node| node.address == display);
    let record = SignalNodeRecord {
        id: id.clone(),
        address: display.clone(),
        status: if unchanged {
            existing
                .as_ref()
                .map(|node| node.status.clone())
                .unwrap_or_default()
        } else {
            SIGNAL_STATUS_OFFLINE.to_owned()
        },
        last_sync_at: if unchanged {
            existing.as_ref().map(|node| node.last_sync_at).unwrap_or(0)
        } else {
            0
        },
    };
    // 白名单是鉴权数据：先写库，成功后才改内存。
    if let Err(error) = state
        .db
        .upsert_signal_node(
            &record.id,
            &record.address,
            &record.status,
            record.last_sync_at,
        )
        .await
    {
        warn!(%error, %id, "Signal 节点落库失败，拒绝保存");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(PeerActionResponse {
                success: false,
                message: format!("Signal {id} 保存失败: {error}"),
            }),
        );
    }
    state.signal_nodes.insert(id.clone(), record);
    state.allow_signal(&id, &base);
    info!(%id, %base, "Signal 节点已保存并加入接入白名单");
    (
        StatusCode::OK,
        Json(PeerActionResponse {
            success: true,
            message: format!("Signal {id} 已保存"),
        }),
    )
}

/// `DELETE /api/v1/signals?id=xxx`：删除一个已登记的 Signal 节点。
async fn delete_signal(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let Some(id) = params.get("id").map(|value| value.trim().to_owned()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "Missing id parameter".into(),
            }),
        );
    };
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "id parameter cannot be empty".into(),
            }),
        );
    }
    match state.db.delete_signal_node(&id).await {
        Ok(true) => {
            state.signal_nodes.remove(&id);
            state.revoke_signal(&id);
            info!(%id, "Signal 节点已删除并移出接入白名单");
            (
                StatusCode::OK,
                Json(PeerActionResponse {
                    success: true,
                    message: format!("Signal {id} 已删除"),
                }),
            )
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(PeerActionResponse {
                success: false,
                message: format!("Signal {id} 不存在"),
            }),
        ),
        Err(error) => {
            warn!(%error, %id, "删除 Signal 节点失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(PeerActionResponse {
                    success: false,
                    message: format!("删除失败: {error}"),
                }),
            )
        }
    }
}

/// 把超过 [`SIGNAL_NODE_STALE_SECS`] 未同步的 Online 节点翻成 Offline。
async fn sweep_signal_nodes(state: &AppState) {
    let now = unix_now();
    let stale: Vec<SignalNodeRecord> = state
        .signal_nodes
        .iter()
        .filter(|entry| {
            let node = entry.value();
            node.status == SIGNAL_STATUS_ONLINE
                && now.saturating_sub(node.last_sync_at) > SIGNAL_NODE_STALE_SECS
        })
        .map(|entry| entry.value().clone())
        .collect();
    for mut node in stale {
        info!(id = %node.id, "Signal 节点超时未同步，标记为离线");
        node.status = SIGNAL_STATUS_OFFLINE.to_owned();
        update_signal_node(state, &node).await;
    }
}

/// 周期清扫循环；首个 tick 立即执行，顺带纠正重启前进程留下的 Online 残留。
async fn vip_expiry_loop(state: AppState) {
    let mut ticker = tokio::time::interval(Duration::from_secs(300));
    loop {
        ticker.tick().await;
        let now = unix_now();
        match state.db.downgrade_expired_vips(now).await {
            Ok(accounts) => {
                for account in accounts {
                    info!(%account, "VIP 已到期，自动降级为 Free");
                    maybe_restart_user_peers_for_downgrade(&state, &account).await;
                }
            }
            Err(error) => warn!(%error, "VIP 到期检查失败"),
        }
    }
}

/// 降级后的重启通知：角色已经是 Free，不能再走 VIP 判断，这里直接投递。
async fn maybe_restart_user_peers_for_downgrade(state: &AppState, account: &str) {
    let state = state.clone();
    let account = account.to_owned();
    tokio::spawn(async move {
        let _ = restart_online_peers(&state, &account).await;
    });
}

async fn sweep_signal_nodes_loop(state: AppState) {
    let mut interval = tokio::time::interval(SIGNAL_SWEEP_INTERVAL);
    loop {
        interval.tick().await;
        sweep_signal_nodes(&state).await;
    }
}

// ---------- 策略主动推送 ----------

/// 把刚保存的策略推给所有**在线**的 Signal 节点，更新其本地缓存。
async fn push_policy_to_signals(
    state: &AppState,
    user_type: &str,
    policy: &UserPolicy,
) -> (usize, usize) {
    // 先取快照再 await：不能拿着 DashMap 的引用跨 await，否则会与
    let online: Vec<SignalNodeRecord> = state
        .signal_nodes
        .iter()
        .filter(|entry| entry.value().status == SIGNAL_STATUS_ONLINE)
        .map(|entry| entry.value().clone())
        .collect();

    let event = PolicyUpdatedEvent {
        user_type: user_type.to_owned(),
        policy: policy.clone(),
    };
    let (mut pushed, mut failed) = (0usize, 0usize);
    for node in &online {
        let base = signal_base_for_node(state, &node.id, &node.address);
        match post_policy_updated(&base, &event, state.internal_token.value()).await {
            Ok(()) => {
                pushed += 1;
                let mut node = node.clone();
                node.last_sync_at = unix_now();
                update_signal_node(state, &node).await;
            }
            Err(message) => {
                failed += 1;
                warn!(id = %node.id, address = %node.address, %message, "策略推送失败");
                let mut node = node.clone();
                node.status = SIGNAL_STATUS_OFFLINE.to_owned();
                update_signal_node(state, &node).await;
            }
        }
    }
    (pushed, failed)
}

/// 向一个 Signal 节点推送策略事件（`POST /api/v1/internal/policy_updated`）。
async fn post_policy_updated(
    base: &str,
    event: &PolicyUpdatedEvent,
    internal_token: &str,
) -> Result<(), String> {
    let url = format!(
        "{}/api/v1/internal/policy_updated",
        base.trim_end_matches('/')
    );
    let client = signal_client(Duration::from_secs(3), internal_token)?;
    let response = client
        .post(&url)
        .json(event)
        .send()
        .await
        .map_err(|error| format!("无法连接 Signal 节点: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Signal 节点返回 {}", response.status()));
    }
    Ok(())
}

/// 异步向所有在线 Signal 推送缓存失效（发完即忘，不阻塞调用方响应）。
fn invalidate_signals_async(state: &AppState, keys: Vec<String>) {
    if keys.is_empty() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move { invalidate_signals(&state, keys).await });
}

/// 向所有在线 Signal 推送缓存失效键（尽力而为，失败只告警，TTL 兜底）。
async fn invalidate_signals(state: &AppState, keys: Vec<String>) {
    let online: Vec<SignalNodeRecord> = state
        .signal_nodes
        .iter()
        .filter(|entry| entry.value().status == SIGNAL_STATUS_ONLINE)
        .map(|entry| entry.value().clone())
        .collect();
    if online.is_empty() {
        return;
    }
    let request = CacheInvalidateRequest { keys };
    let token = state.internal_token.value().to_owned();
    for node in online {
        let base = signal_base_for_node(state, &node.id, &node.address);
        if let Err(message) = post_cache_invalidate(&base, &request, &token).await {
            warn!(id = %node.id, %message, "缓存失效推送失败（等待 TTL 兜底）");
        }
    }
}

/// 向一个 Signal 节点推送缓存失效（`POST /api/v1/internal/cache_invalidate`）。
async fn post_cache_invalidate(
    base: &str,
    request: &CacheInvalidateRequest,
    internal_token: &str,
) -> Result<(), String> {
    let url = format!(
        "{}/api/v1/internal/cache_invalidate",
        base.trim_end_matches('/')
    );
    let client = signal_client(Duration::from_secs(3), internal_token)?;
    let response = client
        .post(&url)
        .json(request)
        .send()
        .await
        .map_err(|error| format!("无法连接 Signal 节点: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Signal 节点返回 {}", response.status()));
    }
    Ok(())
}

/// 取一个 Signal 节点的内部 API 基地址。
fn signal_base_for_node(state: &AppState, id: &str, address: &str) -> String {
    state
        .signal_base(id)
        .or_else(|| signal_base_from_value(address))
        .unwrap_or_else(|| format!("https://{address}"))
}

/// 拆库后的启动对齐：后台重试直到与 Signal Server 对上一次。
async fn align_with_signal(state: AppState) {
    const RETRY_MIN: Duration = Duration::from_secs(2);
    const RETRY_MAX: Duration = Duration::from_secs(30);

    let mut delay = RETRY_MIN;
    let mut announced = false;
    loop {
        match align_once(&state).await {
            Ok(()) => {
                info!("已与 Signal Server 完成启动对齐（黑名单推送 + 在线表拉取）");
                return;
            }
            Err(error) if !announced => {
                warn!(%error, "与 Signal Server 对齐失败，稍后重试");
                announced = true;
            }
            Err(error) => debug!(%error, "与 Signal Server 对齐失败，稍后重试"),
        }
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(RETRY_MAX);
    }
}

/// 对齐的单次尝试：从 **所有** `TAROMESH_SIGNAL_NODES` 拉在线表并合并，
async fn align_once(state: &AppState) -> Result<(), String> {
    let snapshot_at = unix_now();
    let mut endpoints: Vec<(String, String)> = state
        .signal_whitelist
        .iter()
        .map(|entry| (entry.key().clone(), entry.value().clone()))
        .collect();
    endpoints.sort_by(|left, right| left.0.cmp(&right.0));
    if endpoints.is_empty() {
        return Err(format!("{SIGNAL_NODES_ENV} 未配置，无法对齐"));
    }

    // 聚合所有 Signal 的在线 Peer。同一 peer_id 出现在多个节点时保留
    let mut merged: HashMap<String, PeerStateEvent> = HashMap::new();
    let mut reachable = 0usize;
    for (id, base) in &endpoints {
        match fetch_signal_peers(base, state.internal_token.value()).await {
            Ok(peers) => {
                reachable += 1;
                for event in peers {
                    merged.insert(event.peer_id.clone(), event);
                }
            }
            Err(error) => {
                warn!(id = %id, base = %base, %error, "拉取 Signal 在线表失败，忽略该节点");
            }
        }
    }
    if reachable == 0 {
        return Err("所有配置的 Signal 节点均不可达".to_owned());
    }
    let peers: Vec<PeerStateEvent> = merged.into_values().collect();

    // Signal 当前在线的节点：本地快照按这份覆盖，补上重启期间错过的上线。
    let live: HashSet<String> = peers.iter().map(|event| event.peer_id.clone()).collect();
    for event in peers {
        let peer_id = event.peer_id.clone();
        if let Err(error) = state
            .db
            .upsert_peer(&peer_id, &event.remote_ip, true, snapshot_at)
            .await
        {
            warn!(%error, %peer_id, "对齐节点状态写入数据库失败");
        }
        state.online.insert(peer_id, event);
    }

    // 快照里没有、且连接时刻早于快照的节点：期间掉线没上报到，补标离线。
    let stale: Vec<String> = state
        .online
        .iter()
        .filter(|entry| {
            let event = entry.value();
            event.is_online
                && !live.contains(entry.key())
                && i64::try_from(event.connected_at).unwrap_or(i64::MAX) + ALIGN_OFFLINE_GRACE
                    <= snapshot_at
        })
        .map(|entry| entry.key().clone())
        .collect();
    for peer_id in stale {
        let Some(mut event) = state.online.get_mut(&peer_id) else {
            continue;
        };
        event.is_online = false;
        let remote_ip = event.remote_ip.clone();
        if let Err(error) = state
            .db
            .upsert_peer(&peer_id, &remote_ip, false, snapshot_at)
            .await
        {
            warn!(%error, %peer_id, "对齐节点状态写入数据库失败");
        }
    }

    // 对账：向所有配置的 Signal 节点发对账请求，要求它们全量上报当前
    for (id, base) in &endpoints {
        match post_reconcile(base, state.internal_token.value()).await {
            Ok(()) => debug!(id = %id, "对账请求已发送"),
            Err(message) => {
                warn!(id = %id, base = %base, %message, "对账请求发送失败");
            }
        }
    }
    Ok(())
}

/// 信任 Signal 自签证书所用的环境变量。
const SIGNAL_CA_ENV: &str = "SIGNAL_CA_FILE";

/// 构造访问 Signal 节点的 HTTP 客户端。
fn signal_client(timeout: Duration, internal_token: &str) -> Result<reqwest::Client, String> {
    // 每一条出站调用都带内部 API 密钥：Signal 侧对 /api/v1/internal/* 的
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::HeaderName::from_static(common::internal_token::TOKEN_HEADER),
        reqwest::header::HeaderValue::from_str(internal_token)
            .map_err(|error| format!("内部 API 共享密钥不是合法的请求头值: {error}"))?,
    );
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .default_headers(headers);
    if let Ok(ca_path) = env::var(SIGNAL_CA_ENV) {
        let pem = std::fs::read(&ca_path)
            .map_err(|error| format!("读取 Signal CA 证书 {ca_path} 失败: {error}"))?;
        let certificate = reqwest::Certificate::from_pem(&pem)
            .map_err(|error| format!("解析 Signal CA 证书 {ca_path} 失败: {error}"))?;
        builder = builder.add_root_certificate(certificate);
    }
    builder
        .build()
        .map_err(|error| format!("构造 HTTP 客户端失败: {error}"))
}

/// 向一个 Signal 节点发送对账请求（`POST /api/v1/internal/reconcile`）。
async fn post_reconcile(base: &str, internal_token: &str) -> Result<(), String> {
    let url = format!("{}/api/v1/internal/reconcile", base.trim_end_matches('/'));
    let client = signal_client(Duration::from_secs(3), internal_token)?;
    let response = client
        .post(&url)
        .send()
        .await
        .map_err(|error| format!("无法连接 Signal 节点: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Signal 节点返回 {}", response.status()));
    }
    Ok(())
}

/// 拉取 Signal 的当前在线登记表。
async fn fetch_signal_peers(
    base: &str,
    internal_token: &str,
) -> Result<Vec<PeerStateEvent>, String> {
    let client = signal_client(Duration::from_secs(3), internal_token)?;
    let response = client
        .get(signal_peers_url(base))
        .send()
        .await
        .map_err(|error| format!("无法连接 Signal Server: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Signal 在线表接口返回 {}", response.status()));
    }
    response
        .json()
        .await
        .map_err(|error| format!("解析 Signal 在线表失败: {error}"))
}

/// Signal 的在线登记表地址。
fn signal_peers_url(base: &str) -> String {
    format!("{}/api/v1/internal/peers", base.trim_end_matches('/'))
}

#[cfg(test)]
async fn get_peers(State(state): State<AppState>) -> Json<Vec<PeerInfo>> {
    Json(peers_snapshot(&state, None).await)
}

/// 组装 Peer 快照；`only_account` 为 `Some` 时只返回该账号名下的 Peer
async fn peers_snapshot(state: &AppState, only_account: Option<&str>) -> Vec<PeerInfo> {
    // 绑定关系与用户角色是「节点属于谁、按什么套餐」的唯一真源。
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let users = state.db.list_users().await.unwrap_or_default();
    let device_meta: HashMap<String, shared_control::models::PeerMetaRecord> = state
        .db
        .list_peers()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|record| (record.peer_id.clone(), record))
        .collect();
    let now = unix_now();
    let account_of_peer: HashMap<String, String> = bindings
        .iter()
        .map(|binding| (binding.peer_id.clone(), binding.account.clone()))
        .collect();
    let role_of_account: HashMap<String, String> = users
        .iter()
        .map(|user| {
            (
                user.account.clone(),
                storage::effective_role(&user.role, user.vip_expires_at, now),
            )
        })
        .collect();

    let mut peers: Vec<PeerInfo> = state
        .online
        .iter()
        .filter(|entry| match only_account {
            Some(account) => account_of_peer
                .get(&entry.value().peer_id)
                .is_some_and(|owner| owner == account),
            None => true,
        })
        .map(|entry| {
            let event = entry.value();
            let device = device_meta.get(&event.peer_id);
            let meta = state.meta.get(&event.peer_id);
            let meta = meta.as_deref().cloned().unwrap_or_default();
            // 绑定了用户就以该用户**此刻**的角色为准；未绑定才回退到
            let account = account_of_peer.get(&event.peer_id).cloned();
            let (role, user_type) = match account
                .as_ref()
                .and_then(|account| role_of_account.get(account))
            {
                Some(role) => {
                    let user_type = common::policy_user_type_for_role(role).to_owned();
                    (role.clone(), user_type)
                }
                None => (meta.role, meta.user_type),
            };
            PeerInfo {
                peer_id: event.peer_id.clone(),
                role,
                user_type: user_type.clone(),
                public_address: event.remote_ip.clone(),
                policy: user_type,
                status: online_label(event.is_online),
                services: meta.services,
                node_type: default_node_type(),
                account: account.unwrap_or_default(),
                app_version: device
                    .map(|row| row.app_version.clone())
                    .unwrap_or_default(),
                os_name: device.map(|row| row.os_name.clone()).unwrap_or_default(),
                os_version: device.map(|row| row.os_version.clone()).unwrap_or_default(),
                mac_address: device
                    .map(|row| row.mac_address.clone())
                    .unwrap_or_default(),
            }
        })
        .collect();
    // 节点类型：只有显式以 Server 模式注册过的才是 `server`。
    let ids: Vec<String> = peers.iter().map(|peer| peer.peer_id.clone()).collect();
    let types = state.db.node_types(&ids).await.unwrap_or_default();
    for peer in &mut peers {
        if let Some(node_type) = types.get(&peer.peer_id) {
            peer.node_type = node_type.clone();
        }
    }
    peers.sort_by(|left, right| left.peer_id.cmp(&right.peer_id));
    peers
}

fn online_label(is_online: bool) -> String {
    if is_online {
        "Online".into()
    } else {
        "Offline".into()
    }
}

// ---------- 管理端列表分页 / 条件过滤（* 为通配符，不区分大小写） ----------

#[derive(Debug, Default, Deserialize)]
struct AdminListQuery {
    page: Option<usize>,
    page_size: Option<usize>,
    q: Option<String>,
    keyword: Option<String>,
    account: Option<String>,
    email: Option<String>,
    phone: Option<String>,
    role: Option<String>,
    status: Option<String>,
    peer_id: Option<String>,
    disabled: Option<String>,
    user_type: Option<String>,
    node_type: Option<String>,
    policy: Option<String>,
    public_address: Option<String>,
    app_version: Option<String>,
    os_name: Option<String>,
    os_version: Option<String>,
    mac_address: Option<String>,
}

impl AdminListQuery {
    fn is_active(&self) -> bool {
        self.page.is_some()
            || self.page_size.is_some()
            || [
                &self.q,
                &self.keyword,
                &self.account,
                &self.email,
                &self.phone,
                &self.role,
                &self.status,
                &self.peer_id,
                &self.disabled,
                &self.user_type,
                &self.node_type,
                &self.policy,
                &self.public_address,
                &self.app_version,
                &self.os_name,
                &self.os_version,
                &self.mac_address,
            ]
            .iter()
            .any(|value| value.as_deref().is_some_and(|text| !text.trim().is_empty()))
    }
}

/// `*` 匹配任意长度片段；不含 `*` 时按不区分大小写的子串匹配。
fn wildcard_match(value: &str, pattern: &str) -> bool {
    let pattern = pattern.trim().to_lowercase();
    if pattern.is_empty() {
        return true;
    }
    let value = value.to_lowercase();
    if !pattern.contains('*') {
        return value.contains(&pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let anchored_start = !pattern.starts_with('*');
    let mut rest = value.as_str();
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if index == 0 && anchored_start {
            if !rest.starts_with(part) {
                return false;
            }
            rest = &rest[part.len()..];
        } else if let Some(position) = rest.find(part) {
            rest = &rest[position + part.len()..];
        } else {
            return false;
        }
    }
    if !pattern.ends_with('*') {
        let tail = parts.last().copied().unwrap_or_default();
        if !tail.is_empty() && !value.ends_with(tail) {
            return false;
        }
    }
    true
}

fn query_matches(value: &str, pattern: &Option<String>) -> bool {
    match pattern.as_deref() {
        Some(pattern) if !pattern.trim().is_empty() => wildcard_match(value, pattern),
        _ => true,
    }
}

fn matches_disabled_filter(disabled: bool, pattern: &Option<String>) -> bool {
    let Some(pattern) = pattern.as_deref().map(str::trim).filter(|p| !p.is_empty()) else {
        return true;
    };
    let wanted = match pattern.to_lowercase().as_str() {
        "true" | "1" | "yes" | "disabled" | "禁用" | "已禁用" => Some(true),
        "false" | "0" | "no" | "enabled" | "启用" | "已启用" => Some(false),
        _ => None,
    };
    match wanted {
        Some(value) => value == disabled,
        None => wildcard_match(if disabled { "disabled" } else { "enabled" }, pattern),
    }
}

fn user_matches_query(user: &UserView, query: &AdminListQuery) -> bool {
    let status = if user.disabled { "disabled" } else { "enabled" };
    let status_alias = if user.disabled {
        "disabled 已禁用"
    } else {
        "enabled 已启用"
    };
    let peers_joined = user
        .peers
        .iter()
        .map(|peer| peer.peer_id.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(keyword) = query.keyword.as_deref().or(query.q.as_deref()) {
        if !keyword.trim().is_empty()
            && ![
                user.account.as_str(),
                user.email.as_str(),
                user.phone.as_str(),
                user.role.as_str(),
                status_alias,
                peers_joined.as_str(),
            ]
            .iter()
            .any(|value| wildcard_match(value, keyword))
        {
            return false;
        }
    }
    query_matches(&user.account, &query.account)
        && query_matches(&user.email, &query.email)
        && query_matches(&user.phone, &query.phone)
        && query_matches(&user.role, &query.role)
        && match query.status.as_deref() {
            Some(pattern) if !pattern.trim().is_empty() => {
                wildcard_match(status, pattern) || wildcard_match(status_alias, pattern)
            }
            _ => true,
        }
        && matches_disabled_filter(user.disabled, &query.disabled)
        && match query.peer_id.as_deref() {
            Some(pattern) if !pattern.trim().is_empty() => user
                .peers
                .iter()
                .any(|peer| wildcard_match(&peer.peer_id, pattern)),
            _ => true,
        }
}

fn peer_matches_query(peer: &PeerInfo, query: &AdminListQuery) -> bool {
    let joined = [
        peer.peer_id.as_str(),
        peer.role.as_str(),
        peer.user_type.as_str(),
        peer.policy.as_str(),
        peer.public_address.as_str(),
        peer.status.as_str(),
        peer.node_type.as_str(),
        peer.account.as_str(),
        peer.app_version.as_str(),
        peer.os_name.as_str(),
        peer.os_version.as_str(),
        peer.mac_address.as_str(),
    ]
    .join(" ");
    if let Some(keyword) = query.keyword.as_deref().or(query.q.as_deref()) {
        if !keyword.trim().is_empty() && !wildcard_match(&joined, keyword) {
            return false;
        }
    }
    query_matches(&peer.peer_id, &query.peer_id)
        && query_matches(&peer.account, &query.account)
        && query_matches(&peer.role, &query.role)
        && query_matches(&peer.user_type, &query.user_type)
        && query_matches(&peer.policy, &query.policy)
        && query_matches(&peer.status, &query.status)
        && query_matches(&peer.node_type, &query.node_type)
        && query_matches(&peer.public_address, &query.public_address)
        && query_matches(&peer.app_version, &query.app_version)
        && query_matches(&peer.os_name, &query.os_name)
        && query_matches(&peer.os_version, &query.os_version)
        && query_matches(&peer.mac_address, &query.mac_address)
}

fn paginate_items<T>(items: Vec<T>, query: &AdminListQuery) -> (usize, usize, usize, Vec<T>) {
    let total = items.len();
    let page_size = query.page_size.unwrap_or(20).clamp(1, 200);
    let page = query.page.unwrap_or(1).max(1);
    let start = (page - 1).saturating_mul(page_size);
    let page_items = items.into_iter().skip(start).take(page_size).collect();
    (total, page, page_size, page_items)
}

#[derive(Debug, Serialize)]
struct AdminUsersResponse {
    success: bool,
    total: usize,
    page: usize,
    page_size: usize,
    users: Vec<UserView>,
}

#[derive(Debug, Serialize)]
struct AdminPeersResponse {
    success: bool,
    total: usize,
    page: usize,
    page_size: usize,
    peers: Vec<PeerInfo>,
}

// ---------- 普通用户（非管理员）的会话级接口 ----------

/// 会话级鉴权中间件：管理员与普通用户都放行，未登录拒绝。
async fn require_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { .. } | AuthOutcome::User { .. } => next.run(request).await,
        AuthOutcome::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "message": tr("Not signed in or the session has expired") })),
        )
            .into_response(),
    }
}

/// Peer 是否属于某个账号（用于普通用户的越权拦截）。
async fn peer_owned_by(state: &AppState, peer_id: &str, account: &str) -> bool {
    match state.db.binding_by_peer(peer_id).await {
        Ok(Some(binding)) => binding.account == account,
        _ => false,
    }
}

/// `GET /api/v1/peers`（会话级）：管理员看到全部，普通用户只看到自己名下的节点。
async fn get_peers_scoped(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<Vec<PeerInfo>>) {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { .. } => (StatusCode::OK, Json(peers_snapshot(&state, None).await)),
        AuthOutcome::User { username, .. } => (
            StatusCode::OK,
            Json(peers_snapshot(&state, Some(&username)).await),
        ),
        AuthOutcome::Unauthorized => (StatusCode::UNAUTHORIZED, Json(Vec::new())),
    }
}

/// `GET /api/v1/peers` 的管理端扩展：带筛选/分页参数时返回分页信封，
/// 不带参数时保持历史数组响应（老前端与 E2E 兼容）。
async fn get_peers_scoped_filtered(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<AdminListQuery>,
) -> axum::response::Response {
    if !query.is_active() {
        let (status, Json(peers)) = get_peers_scoped(State(state), headers).await;
        return (status, Json(peers)).into_response();
    }
    let (status, Json(peers)) = get_peers_scoped(State(state), headers).await;
    if status != StatusCode::OK {
        return (status, Json(Vec::<PeerInfo>::new())).into_response();
    }
    let filtered: Vec<PeerInfo> = peers
        .into_iter()
        .filter(|peer| peer_matches_query(peer, &query))
        .collect();
    let (total, page, page_size, peers) = paginate_items(filtered, &query);
    Json(AdminPeersResponse {
        success: true,
        total,
        page,
        page_size,
        peers,
    })
    .into_response()
}

/// `POST /api/v1/peers/disconnect`（会话级）：普通用户只能断开自己名下的 Peer。
async fn disconnect_peer_scoped(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<DisconnectRequest>,
) -> (StatusCode, Json<PeerActionResponse>) {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { .. } => {}
        AuthOutcome::User { username, .. } => {
            if !peer_owned_by(&state, &request.peer_id, &username).await {
                return (
                    StatusCode::FORBIDDEN,
                    Json(PeerActionResponse {
                        success: false,
                        message: "You cannot disconnect a peer that does not belong to you".into(),
                    }),
                );
            }
        }
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(PeerActionResponse {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                }),
            )
        }
    }
    disconnect_peer(State(state), Json(request)).await
}

/// `POST /api/v1/peers/command`（会话级）：普通用户只能管理自己名下的 Peer。
async fn command_peer_scoped(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<PeerCommandRequest>,
) -> (StatusCode, Json<PeerCommandResponse>) {
    match authenticate(&state, &headers).await {
        AuthOutcome::Admin { .. } => {}
        AuthOutcome::User { username, .. } => {
            if !peer_owned_by(&state, &request.peer_id, &username).await {
                return (
                    StatusCode::FORBIDDEN,
                    Json(PeerCommandResponse {
                        success: false,
                        message: "You cannot manage a peer that does not belong to you".into(),
                        result: String::new(),
                    }),
                );
            }
        }
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(PeerCommandResponse {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                    result: String::new(),
                }),
            )
        }
    }
    command_peer(State(state), Json(request)).await
}

/// 当前会话的身份（账号、角色、是否管理员）；未登录返回 `None`。
async fn session_identity(state: &AppState, headers: &HeaderMap) -> Option<(String, String, bool)> {
    match authenticate(state, headers).await {
        AuthOutcome::Admin { username, role } => Some((username, role, true)),
        AuthOutcome::User { username, role } => Some((username, role, false)),
        AuthOutcome::Unauthorized => None,
    }
}

/// `GET /api/v1/account/profile`：查看自己的用户资料。
async fn get_my_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<UserOpResponse>) {
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(UserOpResponse {
                success: false,
                message: tr("Not signed in or the session has expired").to_owned(),
                user: None,
            }),
        );
    };
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    match state.db.user_by_account(&account).await {
        Ok(Some(user)) => {
            let view = build_user_view(&state, user, &bindings);
            (
                StatusCode::OK,
                Json(UserOpResponse {
                    success: true,
                    message: "ok".into(),
                    user: Some(view),
                }),
            )
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(UserOpResponse {
                success: false,
                message: tf(
                    "Account {account} does not exist",
                    &[("account", account.as_str())],
                ),
                user: None,
            }),
        ),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(UserOpResponse {
                success: false,
                message: format!("读取数据库失败: {error}"),
                user: None,
            }),
        ),
    }
}

/// `PUT /api/v1/account/profile` 的请求体：只允许改邮箱/手机号/口令。
#[derive(Debug, Clone, serde::Deserialize)]
struct UpdateMyProfileRequest {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    phone: Option<String>,
    #[serde(default)]
    password: Option<String>,
    /// 修改口令时的当前口令（可选；提供则校验）。
    #[serde(default)]
    current_password: Option<String>,
}

/// `PUT /api/v1/account/profile`：普通用户修改自己的基本资料。
async fn update_my_profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<UpdateMyProfileRequest>,
) -> (StatusCode, Json<UserOpResponse>) {
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(UserOpResponse {
                success: false,
                message: tr("Not signed in or the session has expired").to_owned(),
                user: None,
            }),
        );
    };
    let fail = |status: StatusCode, message: String| {
        (
            status,
            Json(UserOpResponse {
                success: false,
                message,
                user: None,
            }),
        )
    };
    let existing = match state.db.user_by_account(&account).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return fail(
                StatusCode::NOT_FOUND,
                tf(
                    "Account {account} does not exist",
                    &[("account", account.as_str())],
                ),
            )
        }
        Err(error) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            )
        }
    };
    let email = request.email.clone().unwrap_or(existing.email.clone());
    let phone = request.phone.clone().unwrap_or(existing.phone.clone());
    if !email.trim().is_empty() && !valid_email(email.trim()) {
        return fail(
            StatusCode::BAD_REQUEST,
            tr("Please enter a valid email address").to_owned(),
        );
    }
    if let Some(password) = request.password.as_deref() {
        let password = password.trim();
        if !password.is_empty() {
            if password.len() < 6 {
                return fail(
                    StatusCode::BAD_REQUEST,
                    tr("The new password must be at least 6 characters").to_owned(),
                );
            }
            // 提供当前口令时先校验，防止会话被劫持后静默改密。
            if let Some(current) = request.current_password.as_deref() {
                let hash = state
                    .db
                    .password_hash_of(&account)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                if !storage::verify_password(current, &hash) {
                    return fail(
                        StatusCode::UNAUTHORIZED,
                        tr("The current password is incorrect").to_owned(),
                    );
                }
            }
        }
    }
    // 只改邮箱/手机号；角色、VIP 等级、token 原样保留。
    match state
        .db
        .update_user(
            &account,
            &email,
            &phone,
            &existing.role,
            existing.vip_level,
            None,
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::NOT_FOUND,
                tf(
                    "Account {account} does not exist",
                    &[("account", account.as_str())],
                ),
            )
        }
        Err(error) => {
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入数据库失败: {error}"),
            )
        }
    }
    if let Some(password) = request.password.as_deref() {
        let password = password.trim();
        if !password.is_empty() {
            match storage::hash_password(password) {
                Ok(hash) => {
                    if let Err(error) = state.db.update_user_password(&account, &hash).await {
                        return fail(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("写入口令失败: {error}"),
                        );
                    }
                }
                Err(error) => {
                    return fail(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("口令哈希失败: {error}"),
                    )
                }
            }
        }
    }
    let now = unix_now();
    let _ = state.db.mark_settings_updated(&account, now).await;
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let updated = state.db.user_by_account(&account).await.unwrap_or(None);
    let Some(updated) = updated else {
        return fail(
            StatusCode::NOT_FOUND,
            tf(
                "Account {account} does not exist",
                &[("account", account.as_str())],
            ),
        );
    };
    let view = build_user_view(&state, updated, &bindings);
    info!(%account, "用户已修改自己的资料");
    (
        StatusCode::OK,
        Json(UserOpResponse {
            success: true,
            message: "Profile updated".into(),
            user: Some(view),
        }),
    )
}

/// `GET /api/v1/account/policy`：查看自己的 Relay/STUN（角色配额只读展示）。
async fn get_my_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some((account, session_role, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({ "success": false, "message": tr("Not signed in or the session has expired") }),
            ),
        );
    };
    // 到期 VIP 立刻按 Free 展示配额（不等后台降级任务落盘）。
    let role = state
        .db
        .user_by_account(&account)
        .await
        .ok()
        .flatten()
        .map(|user| storage::effective_role(&user.role, user.vip_expires_at, unix_now()))
        .unwrap_or(session_role);
    let user_type = common::policy_user_type_for_role(&role);
    let base = state
        .db
        .load_policy(user_type)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| mock_policy(user_type));
    let overrides = state.db.user_policy(&account).await.ok().flatten();
    let (relays, stuns) = match overrides {
        Some((relays, stuns)) => (
            if relays.is_empty() {
                base.relays
            } else {
                relays
            },
            if stuns.is_empty() { base.stuns } else { stuns },
        ),
        None => (base.relays, base.stuns),
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "message": "ok",
            "account": account,
            "role": role,
            "user_type": user_type,
            "max_connections": base.max_connections,
            "max_publish_ports": base.max_publish_ports,
            "rate_limit_kbps": base.rate_limit_kbps,
            "relays": relays,
            "stuns": stuns,
        })),
    )
}

/// `PUT /api/v1/account/policy` 的请求体：只允许改 Relay/STUN。
#[derive(Debug, Clone, serde::Deserialize)]
struct SaveMyPolicyRequest {
    #[serde(default)]
    relays: Option<Vec<RelayServer>>,
    #[serde(default)]
    stuns: Option<Vec<StunServer>>,
}

/// `PUT /api/v1/account/policy`：保存自己的 Relay/STUN。
async fn save_my_policy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<SaveMyPolicyRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some((account, _, _)) = session_identity(&state, &headers).await else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                serde_json::json!({ "success": false, "message": tr("Not signed in or the session has expired") }),
            ),
        );
    };
    let fail = |status: StatusCode, message: String| {
        (
            status,
            Json(serde_json::json!({ "success": false, "message": message })),
        )
    };
    // 自定义 STUN/TURN 是 VIP 专属能力，Free 用户一律拒绝。
    if !account_is_vip_editable(&state, &account).await {
        return fail(
            StatusCode::FORBIDDEN,
            "只有 VIP 用户可以自定义 Relay/STUN".into(),
        );
    }
    let existing = state.db.user_policy(&account).await.ok().flatten();
    let relays = match request.relays {
        Some(relays) => match prepare_relays(relays) {
            Ok(relays) => relays,
            Err(message) => return fail(StatusCode::BAD_REQUEST, message),
        },
        None => existing
            .as_ref()
            .map(|(relays, _)| relays.clone())
            .unwrap_or_default(),
    };
    let stuns = match request.stuns {
        Some(stuns) => match prepare_stuns(stuns) {
            Ok(stuns) if stuns.is_empty() => {
                return fail(
                    StatusCode::BAD_REQUEST,
                    "STUN 列表不能为空（清空会关掉客户端的公网映射探测）".into(),
                )
            }
            Ok(stuns) => stuns,
            Err(message) => return fail(StatusCode::BAD_REQUEST, message),
        },
        None => existing
            .as_ref()
            .map(|(_, stuns)| stuns.clone())
            .unwrap_or_default(),
    };
    let now = unix_now();
    if let Err(error) = state
        .db
        .save_user_policy(&account, &relays, &stuns, now)
        .await
    {
        return fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("保存失败: {error}"),
        );
    }
    let _ = state.db.mark_settings_updated(&account, now).await;
    info!(%account, relays = relays.len(), stuns = stuns.len(), "用户已保存自己的 Relay/STUN 设置");
    // VIP/Admin 修改设置后立即通知其在线 Peer 重启（需求 #7）。
    maybe_restart_user_peers(&state, &account).await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "success": true,
            "message": tr("Saved; online peers will restart automatically to load the new settings"),
            "relays": relays,
            "stuns": stuns,
        })),
    )
}

/// Signal Server 推送的节点上下线事件（内部接口，仅限本机调用）。
async fn peer_event(
    State(state): State<AppState>,
    Json(event): Json<PeerStateEvent>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let is_online = event.is_online;
    // 节点信息落盘：这是 Web Server 自己的快照，重启后仍能看到最后的
    if let Err(error) = state
        .db
        .upsert_peer(&event.peer_id, &event.remote_ip, is_online, unix_now())
        .await
    {
        warn!(%error, peer_id = %event.peer_id, "节点状态写入数据库失败");
    }
    if is_online {
        info!(peer_id = %event.peer_id, remote_ip = %event.remote_ip, "Signal 节点上线");
        state.online.insert(event.peer_id.clone(), event);
    } else {
        info!(peer_id = %event.peer_id, "Signal 节点下线");
        // 保留离线记录（而不是直接删除），这样 GUI 仍能看到该节点最后的
        match state.online.get_mut(&event.peer_id) {
            Some(mut existing) => existing.is_online = false,
            None => {
                state.online.insert(event.peer_id.clone(), event);
            }
        }
    }
    (
        StatusCode::OK,
        Json(PeerActionResponse {
            success: true,
            message: if is_online {
                "节点已标记为在线".into()
            } else {
                "节点已标记为下线".into()
            },
        }),
    )
}

/// Signal Server 随注册上报的客户端设备信息（内部接口）。
#[derive(Debug, Deserialize)]
struct PeerDeviceRequest {
    peer_id: String,
    #[serde(flatten)]
    device: common::ClientDeviceInfo,
}

async fn peer_device(
    State(state): State<AppState>,
    Json(request): Json<PeerDeviceRequest>,
) -> (StatusCode, Json<PeerActionResponse>) {
    if request.peer_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "peer_id 不能为空".into(),
            }),
        );
    }
    if let Err(error) = state
        .db
        .upsert_peer_device(&request.peer_id, &request.device)
        .await
    {
        warn!(%error, peer_id = %request.peer_id, "节点设备信息写入数据库失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(PeerActionResponse {
                success: false,
                message: format!("设备信息保存失败: {error}"),
            }),
        );
    }
    (
        StatusCode::OK,
        Json(PeerActionResponse {
            success: true,
            message: "节点设备信息已保存".into(),
        }),
    )
}

/// Signal 的**全量** Peer 上报（`POST /api/v1/internal/peers/sync`，对账快照）。
async fn peers_sync(
    State(state): State<AppState>,
    Json(sync): Json<SignalPeerSync>,
) -> (StatusCode, Json<PeerSyncResponse>) {
    if sync.signal_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerSyncResponse {
                success: false,
                upserted: 0,
                offline_marked: 0,
            }),
        );
    }
    let snapshot_at = unix_now();
    let snapshot: HashSet<String> = sync
        .peers
        .iter()
        .map(|event| event.peer_id.clone())
        .collect();

    // 快照内的 Peer 全部置为在线；归属统一按报文头的 signal_id 写入，
    for mut event in sync.peers {
        event.signal_id = sync.signal_id.clone();
        let connected_at = i64::try_from(event.connected_at).unwrap_or(snapshot_at);
        if let Err(error) = state
            .db
            .upsert_peer(&event.peer_id, &event.remote_ip, true, connected_at)
            .await
        {
            warn!(%error, peer_id = %event.peer_id, "对账快照写入数据库失败");
        }
        state.online.insert(event.peer_id.clone(), event);
    }

    // 归属本 Signal、在线、但快照里已消失的 Peer：补标离线。
    let stale: Vec<String> = state
        .online
        .iter()
        .filter(|entry| {
            let event = entry.value();
            event.is_online
                && event.signal_id == sync.signal_id
                && !snapshot.contains(entry.key())
                && i64::try_from(event.connected_at).unwrap_or(i64::MAX) + ALIGN_OFFLINE_GRACE
                    <= snapshot_at
        })
        .map(|entry| entry.key().clone())
        .collect();
    for peer_id in &stale {
        let Some(mut event) = state.online.get_mut(peer_id) else {
            continue;
        };
        event.is_online = false;
        let remote_ip = event.remote_ip.clone();
        if let Err(error) = state
            .db
            .upsert_peer(peer_id, &remote_ip, false, snapshot_at)
            .await
        {
            warn!(%error, %peer_id, "对账快照写入数据库失败");
        }
    }

    info!(
        signal_id = %sync.signal_id,
        upserted = snapshot.len(),
        offline_marked = stale.len(),
        "已应用 Signal 全量 Peer 快照"
    );
    (
        StatusCode::OK,
        Json(PeerSyncResponse {
            success: true,
            upserted: snapshot.len(),
            offline_marked: stale.len(),
        }),
    )
}

/// 断开某个 Peer：转发给 Signal Server 踢掉其 WebSocket，成功后再把本地状态置为离线。
async fn disconnect_peer(
    State(state): State<AppState>,
    Json(request): Json<DisconnectRequest>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let peer_id = &request.peer_id;
    // 未知节点直接 404，避免无谓的跨进程调用。
    if !state.online.contains_key(peer_id) {
        return (
            StatusCode::NOT_FOUND,
            Json(PeerActionResponse {
                success: false,
                message: format!("没有找到 Peer {peer_id}"),
            }),
        );
    }

    let signal_id = state
        .online
        .get(peer_id)
        .map(|event| event.signal_id.clone())
        .unwrap_or_default();
    if signal_id.is_empty() {
        return (
            StatusCode::BAD_GATEWAY,
            Json(PeerActionResponse {
                success: false,
                message: format!("无法确定 Peer {peer_id} 所属的 Signal"),
            }),
        );
    }
    let Some(signal_base) = state.signal_base(&signal_id).or_else(|| {
        state
            .signal_nodes
            .get(&signal_id)
            .map(|record| signal_base_for_node(&state, &signal_id, &record.address))
    }) else {
        return (
            StatusCode::BAD_GATEWAY,
            Json(PeerActionResponse {
                success: false,
                message: format!("Signal {signal_id} 未配置或未登记"),
            }),
        );
    };
    let url = signal_disconnect_url(&signal_base);
    let response: Result<reqwest::Response, String> = async {
        let client = signal_client(Duration::from_secs(3), state.internal_token.value())?;
        client
            .post(&url)
            .json(&request)
            .send()
            .await
            .map_err(|error| format!("调用 Signal 断开接口失败: {error}"))
    }
    .await;

    match response {
        Ok(response) if response.status().is_success() => {
            info!(peer_id = %peer_id, "Signal 已断开该 Peer");
            if let Some(mut event) = state.online.get_mut(peer_id) {
                event.is_online = false;
            }
            (
                StatusCode::OK,
                Json(PeerActionResponse {
                    success: true,
                    message: format!("Peer {peer_id} 已断开"),
                }),
            )
        }
        Ok(response) => {
            warn!(peer_id = %peer_id, status = %response.status(), "Signal 断开接口返回错误");
            (
                StatusCode::BAD_GATEWAY,
                Json(PeerActionResponse {
                    success: false,
                    message: format!("Signal 断开失败: {}", response.status()),
                }),
            )
        }
        Err(error) => {
            warn!(peer_id = %peer_id, %error, "调用 Signal 断开接口失败");
            (
                StatusCode::BAD_GATEWAY,
                Json(PeerActionResponse {
                    success: false,
                    message: format!("无法连接 Signal Server: {error}"),
                }),
            )
        }
    }
}

/// 管理命令的等待时长：Peer 端执行（本地数据库读写）很快，留足余量即可。
const PEER_COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// `POST /api/v1/peers/command` 的请求体。
#[derive(Debug, Deserialize)]
struct PeerCommandRequest {
    /// 命令的执行者（必须是在线 Peer）：命令在它的本地数据库上生效。
    peer_id: String,
    /// 命令名（Peer 侧白名单 fail-closed）：
    command: String,
    /// 命令参数（如黑名单的目标 `peer_id`）；无参数命令为空数组。
    #[serde(default)]
    args: Vec<String>,
}

/// Signal 转发的 Peer 命令执行结果（`POST /api/v1/internal/peer_command_result`）。
#[derive(Debug, Clone, Deserialize, Serialize)]
struct PeerCommandResultBody {
    request_id: String,
    success: bool,
    result: String,
}

/// 管理命令的应答体：Peer 的执行结果 + 可展示文本。
#[derive(Debug, Serialize)]
struct PeerCommandResponse {
    success: bool,
    message: String,
    result: String,
}

/// 向在线 Peer 下发管理命令（拉黑/解拉黑/列出黑名单）。
async fn command_peer(
    State(state): State<AppState>,
    Json(request): Json<PeerCommandRequest>,
) -> (StatusCode, Json<PeerCommandResponse>) {
    command_peer_with_timeout(state, request, PEER_COMMAND_TIMEOUT).await
}

/// [`command_peer`] 的可注入等待时长版：测试用短超时验证清理路径。
async fn command_peer_with_timeout(
    state: AppState,
    request: PeerCommandRequest,
    timeout: Duration,
) -> (StatusCode, Json<PeerCommandResponse>) {
    if !state.online.contains_key(&request.peer_id) {
        return (
            StatusCode::NOT_FOUND,
            Json(PeerCommandResponse {
                success: false,
                message: format!("Peer {} 不在线", request.peer_id),
                result: String::new(),
            }),
        );
    }

    // 归属 Signal：按上报的 signal_id 查白名单/登记表；没有 signal_id 或
    let signal_id = state
        .online
        .get(&request.peer_id)
        .map(|event| event.signal_id.clone())
        .unwrap_or_default();
    let signal_base = if signal_id.is_empty() {
        Err(format!("无法确定 Peer {} 所属的 Signal", request.peer_id))
    } else {
        state
            .signal_base(&signal_id)
            .or_else(|| {
                state
                    .signal_nodes
                    .get(&signal_id)
                    .map(|record| signal_base_for_node(&state, &signal_id, &record.address))
            })
            .ok_or_else(|| format!("Signal {signal_id} 未配置或未登记"))
    };
    let signal_base = match signal_base {
        Ok(base) => base,
        Err(message) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(PeerCommandResponse {
                    success: false,
                    message,
                    result: String::new(),
                }),
            );
        }
    };

    let request_id = format!("cmd-{}", uuid::Uuid::new_v4().simple());
    let (result_tx, result_rx) = oneshot::channel();
    state.pending_commands.insert(request_id.clone(), result_tx);

    // 先投递、再等结果：投递失败（Peer 不在线/Signal 不可达）当场清理
    let url = format!(
        "{}/api/v1/internal/peer_command",
        signal_base.trim_end_matches('/')
    );
    let payload = serde_json::json!({
        "request_id": &request_id,
        "peer_id": &request.peer_id,
        "command": &request.command,
        "args": &request.args,
    });
    let delivered: Result<(), (StatusCode, String)> = async {
        let client = signal_client(Duration::from_secs(3), state.internal_token.value())
            .map_err(|error| (StatusCode::BAD_GATEWAY, error))?;
        let response = client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|error| (StatusCode::BAD_GATEWAY, format!("无法连接 Signal: {error}")))?;
        // Signal 对"Peer 不在线"回 404：如实透传，别报成含糊的 502。
        if response.status().as_u16() == 404 {
            return Err((
                StatusCode::NOT_FOUND,
                format!("Peer {} 不在线", request.peer_id),
            ));
        }
        if !response.status().is_success() {
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("Signal 拒绝投递: {}", response.status()),
            ));
        }
        Ok(())
    }
    .await;
    if let Err((status, message)) = delivered {
        state.pending_commands.remove(&request_id);
        warn!(%request_id, %message, "管理命令投递失败");
        return (
            status,
            Json(PeerCommandResponse {
                success: false,
                message,
                result: String::new(),
            }),
        );
    }

    match tokio::time::timeout(timeout, result_rx).await {
        Ok(Ok(result)) => (
            StatusCode::OK,
            Json(PeerCommandResponse {
                success: result.success,
                message: if result.success {
                    "命令执行完成".into()
                } else {
                    "命令执行失败".into()
                },
                result: result.result,
            }),
        ),
        Ok(Err(_)) => {
            // 结果通道被提前丢弃：Signal 侧转发失败（只告警不重试）。
            state.pending_commands.remove(&request_id);
            warn!(%request_id, "命令结果回传通道已关闭");
            (
                StatusCode::BAD_GATEWAY,
                Json(PeerCommandResponse {
                    success: false,
                    message: "The result channel is closed".into(),
                    result: String::new(),
                }),
            )
        }
        Err(_) => {
            state.pending_commands.remove(&request_id);
            warn!(%request_id, "管理命令执行超时");
            (
                StatusCode::GATEWAY_TIMEOUT,
                Json(PeerCommandResponse {
                    success: false,
                    message: format!("命令执行超时（{}s）", timeout.as_secs()),
                    result: String::new(),
                }),
            )
        }
    }
}

/// Peer 命令执行结果的回填入口（Signal 转发）。
async fn peer_command_result(
    State(state): State<AppState>,
    Json(result): Json<PeerCommandResultBody>,
) -> (StatusCode, Json<serde_json::Value>) {
    match state.pending_commands.remove(&result.request_id) {
        Some((_, tx)) => {
            let success = result.success;
            let _ = tx.send(result);
            (
                StatusCode::OK,
                Json(serde_json::json!({ "success": success })),
            )
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "success": false,
                "message": tr("request_id does not exist or has timed out"),
            })),
        ),
    }
}

/// Signal Server 的强制断开地址。
fn signal_disconnect_url(base: &str) -> String {
    format!("{}/api/v1/internal/disconnect", base.trim_end_matches('/'))
}

async fn upgrade_user(
    State(state): State<AppState>,
    Json(request): Json<UserUpgradeRequest>,
) -> (axum::http::StatusCode, Json<UserUpgradeResponse>) {
    if !state.online.contains_key(&request.peer_id) {
        return (
            axum::http::StatusCode::NOT_FOUND,
            Json(UserUpgradeResponse {
                success: false,
                message: format!("没有找到 Peer {}", request.peer_id),
                user_type: "no_user".into(),
                policy: "no_user".into(),
            }),
        );
    }

    // 读-改-写：先拷贝现有属性（保留 role/services），改套餐后先落库。
    let mut meta = state
        .meta
        .get(&request.peer_id)
        .map(|entry| entry.value().clone())
        .unwrap_or_default();
    meta.user_type = "vip_user".into();
    meta.policy = "vip_user".into();
    // 白名单之外的另一类管理状态：写库失败就不改内存，避免重启后静默回滚。
    if let Err(error) = state.db.set_peer_meta(&request.peer_id, &meta).await {
        warn!(%error, peer_id = %request.peer_id, "升级 Peer 落库失败");
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(UserUpgradeResponse {
                success: false,
                message: format!("升级失败: {error}"),
                user_type: meta.user_type,
                policy: meta.policy,
            }),
        );
    }
    state.meta.insert(request.peer_id.clone(), meta);
    // 套餐变了：该 Peer 的 users/me（角色/配额）缓存立即失效。
    invalidate_signals_async(
        &state,
        vec![common::cache_keys::user_me_key(&request.peer_id)],
    );

    (
        axum::http::StatusCode::OK,
        Json(UserUpgradeResponse {
            success: true,
            message: format!("Peer {} 已升级为 VIP", request.peer_id),
            user_type: "vip_user".into(),
            policy: "vip_user".into(),
        }),
    )
}

// ---------- 用户注册、绑定与身份验证 ----------

/// 组装用户视图：关联 Peer 来自绑定表，实时状态查在线池。
fn build_user_view(state: &AppState, user: UserRow, bindings: &[PeerBinding]) -> UserView {
    let now = unix_now();
    let role = storage::effective_role(&user.role, user.vip_expires_at, now);
    let vip_days_left = storage::vip_days_left(&user.role, user.vip_expires_at, now);
    let peers = bindings
        .iter()
        .filter(|binding| binding.account == user.account)
        .map(|binding| PeerRef {
            peer_id: binding.peer_id.clone(),
            status: state
                .online
                .get(&binding.peer_id)
                .map(|event| online_label(event.is_online))
                .unwrap_or_else(|| "Offline".into()),
        })
        .collect();
    UserView {
        account: user.account,
        email: user.email,
        phone: user.phone,
        role,
        vip_level: user.vip_level,
        created_at: user.created_at,
        vip_expires_at: user.vip_expires_at,
        vip_days_left,
        settings_updated_at: user.settings_updated_at,
        disabled: user.disabled != 0,
        peers,
    }
}

/// 从 `X-Peer-Id` + `X-Peer-Signature` 取可信的 Peer 身份。
pub(crate) fn trusted_peer_id(state: &AppState, headers: &HeaderMap) -> Result<String, String> {
    let peer_id = headers
        .get("x-peer-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| tr("Missing X-Peer-Id header").to_owned())?;
    let signature = headers
        .get(common::peer_auth::SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| tr("Missing X-Peer-Signature header").to_owned())?;
    if !common::peer_auth::verify(state.internal_token.value(), peer_id, signature) {
        return Err(tr("Invalid peer identity signature").to_owned());
    }
    Ok(peer_id.to_owned())
}

/// `GET /api/v1/users`：系统注册的用户列表、角色与关联 Peer。
async fn get_users(State(state): State<AppState>) -> (StatusCode, Json<Vec<UserView>>) {
    let users = match state.db.list_users().await {
        Ok(users) => users,
        Err(error) => {
            warn!(%error, "读取用户表失败");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(Vec::new()));
        }
    };
    let bindings = match state.db.list_bindings().await {
        Ok(bindings) => bindings,
        Err(error) => {
            warn!(%error, "读取用户绑定表失败");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(Vec::new()));
        }
    };
    let views = users
        .into_iter()
        .map(|user| build_user_view(&state, user, &bindings))
        .collect();
    (StatusCode::OK, Json(views))
}

/// `GET /api/v1/users` 的管理端扩展：带筛选/分页参数时返回分页信封，
/// 不带参数时保持历史数组响应。
async fn get_users_filtered(
    State(state): State<AppState>,
    axum::extract::Query(query): axum::extract::Query<AdminListQuery>,
) -> axum::response::Response {
    if !query.is_active() {
        let (status, Json(users)) = get_users(State(state)).await;
        return (status, Json(users)).into_response();
    }
    let (status, Json(users)) = get_users(State(state)).await;
    if status != StatusCode::OK {
        return (
            status,
            Json(AdminUsersResponse {
                success: false,
                total: 0,
                page: 1,
                page_size: 0,
                users: Vec::new(),
            }),
        )
            .into_response();
    }
    let filtered: Vec<UserView> = users
        .into_iter()
        .filter(|user| user_matches_query(user, &query))
        .collect();
    let (total, page, page_size, users) = paginate_items(filtered, &query);
    Json(AdminUsersResponse {
        success: true,
        total,
        page,
        page_size,
        users,
    })
    .into_response()
}

/// `POST /api/v1/users`：创建用户（管理端接口）。
async fn create_user(
    State(state): State<AppState>,
    Json(request): Json<CreateUserRequest>,
) -> (StatusCode, Json<CreateUserResponse>) {
    let account = request.account.trim().to_owned();
    let fail = |message: String, account: &str, token: &str| {
        (
            StatusCode::BAD_REQUEST,
            Json(CreateUserResponse {
                success: false,
                message,
                user: UserView {
                    account: account.to_owned(),
                    email: request.email.clone(),
                    phone: request.phone.clone(),
                    role: request.role.clone(),
                    vip_level: request.vip_level,
                    created_at: 0,
                    vip_expires_at: 0,
                    vip_days_left: None,
                    settings_updated_at: 0,
                    disabled: false,
                    peers: Vec::new(),
                },
                token: token.to_owned(),
            }),
        )
    };
    if account.is_empty() {
        return fail(
            tr("Username cannot be empty").to_owned(),
            &account,
            &request.token,
        );
    }
    let role = if request.role.trim().is_empty() {
        crate::storage::ROLE_FREE.to_owned()
    } else {
        request.role.trim().to_owned()
    };
    if !is_valid_role(&role) {
        return fail(
            format!("角色 {role} 不合法，必须是 System/Free/VIP/Enterprise/Admin 之一"),
            &account,
            &request.token,
        );
    }
    if request.vip_level < 0 {
        return fail(
            tr("VIP level cannot be negative").to_owned(),
            &account,
            &request.token,
        );
    }
    if request.vip_days < 0 {
        return fail(
            tr("VIP validity cannot be negative").to_owned(),
            &account,
            &request.token,
        );
    }
    // 口令是登录管理面的唯一凭据：给了就必须足够长，否则该账号建了也
    if !request.password.trim().is_empty() && request.password.trim().len() < 6 {
        return fail(
            tr("Password must be at least 6 characters").to_owned(),
            &account,
            &request.token,
        );
    }

    // token 空则自动签发（绑定凭据必须唯一，冲突由部分唯一索引兜底）。
    let token = if request.token.trim().is_empty() {
        format!("tk-{}", uuid::Uuid::new_v4().simple())
    } else {
        request.token.trim().to_owned()
    };
    // 失败响应的统一骨架：查重/查库失败共用，只换状态码与文案。
    let fail_with = |status: StatusCode, message: String| {
        (
            status,
            Json(CreateUserResponse {
                success: false,
                message,
                user: UserView {
                    account: account.clone(),
                    email: request.email.clone(),
                    phone: request.phone.clone(),
                    role: role.clone(),
                    vip_level: request.vip_level,
                    created_at: 0,
                    vip_expires_at: 0,
                    vip_days_left: None,
                    settings_updated_at: 0,
                    disabled: false,
                    peers: Vec::new(),
                },
                token: token.clone(),
            }),
        )
    };
    // 查重（单连接池 + 查后即插，无并发窗口）。重复类错误回 409，
    match state.db.user_by_account(&account).await {
        Ok(None) => {}
        Ok(Some(_)) => {
            return fail_with(
                StatusCode::CONFLICT,
                tf(
                    "Account {account} already exists",
                    &[("account", account.as_str())],
                ),
            )
        }
        Err(error) => {
            warn!(%error, %account, "查询用户表失败");
            return fail_with(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    }
    match state.db.token_owner(&token).await {
        Ok(None) => {}
        Ok(Some(owner)) => {
            return fail_with(
                StatusCode::CONFLICT,
                format!("token 已被用户 {} 使用", owner.account),
            )
        }
        Err(error) => {
            warn!(%error, "查询 token 归属失败");
            return fail_with(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    }

    // 口令：留空 = 该账号只能走 token 绑定登录；给了就存 bcrypt 哈希。
    let password_hash = if request.password.is_empty() {
        String::new()
    } else {
        match storage::hash_password(&request.password) {
            Ok(hash) => hash,
            Err(error) => {
                warn!(%error, "口令哈希失败");
                return fail_with(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("口令哈希失败: {error}"),
                );
            }
        }
    };

    let created_at = unix_now();
    let vip_expires_at = vip_expiry_for(&role, request.vip_days, created_at);
    if let Err(error) = state
        .db
        .create_user(
            &account,
            &request.email,
            &request.phone,
            &role,
            request.vip_level,
            &token,
            &password_hash,
            created_at,
        )
        .await
    {
        warn!(%error, %account, "创建用户写入数据库失败");
        return fail_with(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入数据库失败: {error}"),
        );
    }
    if vip_expires_at > 0 {
        if let Err(error) = state.db.set_user_vip_expiry(&account, vip_expires_at).await {
            warn!(%error, %account, "写入 VIP 到期时间失败");
        }
    }
    if let Err(error) = state.db.mark_settings_updated(&account, created_at).await {
        warn!(%error, %account, "写入设置版本时间失败");
    }
    let vip_days_left = storage::vip_days_left(&role, vip_expires_at, created_at);
    info!(
        %account,
        %role,
        vip_level = request.vip_level,
        vip_expires_at,
        "已创建用户"
    );
    (
        StatusCode::OK,
        Json(CreateUserResponse {
            success: true,
            message: format!("用户 {account} 创建成功"),
            user: UserView {
                account,
                email: request.email,
                phone: request.phone,
                role,
                vip_level: request.vip_level,
                created_at,
                vip_expires_at,
                vip_days_left,
                settings_updated_at: created_at,
                disabled: false,
                peers: Vec::new(),
            },
            token,
        }),
    )
}

/// `PUT /api/v1/users` 的请求体：按 `account` 定位并修改用户资料。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct UpdateUserRequest {
    pub account: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub vip_level: Option<i64>,
    /// `None` = 保持原凭据；`Some(..)` = 改写（空串即清空）。
    #[serde(default)]
    pub token: Option<String>,
    /// VIP 有效期（天）。给了就按「当前时间 + 天数」重新计算到期时间；
    #[serde(default)]
    pub vip_days: Option<i64>,
    /// 新口令（可选，至少 6 位）；`None`/空串 = 保持原口令不变。
    #[serde(default)]
    pub password: Option<String>,
    /// 管理员禁用/启用开关；`None` = 保持原状态。
    #[serde(default)]
    pub disabled: Option<bool>,
}

/// `PUT /api/v1/users`：修改用户资料（管理端接口）。
async fn update_user(
    State(state): State<AppState>,
    Json(request): Json<UpdateUserRequest>,
) -> (StatusCode, Json<CreateUserResponse>) {
    let account = request.account.trim().to_owned();
    let fail = |status: StatusCode, message: String| {
        (
            status,
            Json(CreateUserResponse {
                success: false,
                message,
                user: UserView {
                    account: account.clone(),
                    email: request.email.clone().unwrap_or_default(),
                    phone: request.phone.clone().unwrap_or_default(),
                    role: request.role.clone().unwrap_or_default(),
                    vip_level: request.vip_level.unwrap_or(0),
                    created_at: 0,
                    vip_expires_at: 0,
                    vip_days_left: None,
                    settings_updated_at: 0,
                    disabled: false,
                    peers: Vec::new(),
                },
                token: request.token.clone().unwrap_or_default(),
            }),
        )
    };
    if account.is_empty() {
        return fail(
            StatusCode::BAD_REQUEST,
            tr("Username cannot be empty").to_owned(),
        );
    }
    // 读原值：未提供的字段沿用它。
    let existing = match state.db.user_by_account(&account).await {
        Ok(row) => row,
        Err(error) => {
            warn!(%error, %account, "查询用户表失败");
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    };
    let Some(existing) = existing else {
        return fail(
            StatusCode::NOT_FOUND,
            tf(
                "Account {account} does not exist",
                &[("account", account.as_str())],
            ),
        );
    };
    let email = request.email.clone().unwrap_or(existing.email);
    let phone = request.phone.clone().unwrap_or(existing.phone);
    let role = match &request.role {
        Some(role) => {
            let role = role.trim().to_owned();
            if !is_valid_role(&role) {
                return fail(
                    StatusCode::BAD_REQUEST,
                    format!("角色 {role} 不合法，必须是 System/Free/VIP/Enterprise/Admin 之一"),
                );
            }
            role
        }
        None => existing.role.clone(),
    };
    let vip_level = match request.vip_level {
        Some(level) => {
            if level < 0 {
                return fail(
                    StatusCode::BAD_REQUEST,
                    tr("VIP level cannot be negative").to_owned(),
                );
            }
            level
        }
        None => existing.vip_level,
    };
    if request.vip_days.is_some_and(|days| days < 0) {
        return fail(
            StatusCode::BAD_REQUEST,
            tr("VIP validity cannot be negative").to_owned(),
        );
    }
    if let Some(password) = request.password.as_deref() {
        if !password.trim().is_empty() && password.trim().len() < 6 {
            return fail(
                StatusCode::BAD_REQUEST,
                tr("Password must be at least 6 characters").to_owned(),
            );
        }
    }
    let now = unix_now();
    let mut disabled = existing.disabled != 0;
    // 到期时间：改成非 VIP → 清零；VIP 且给了天数 → 按天数顺延；
    let vip_expires_at = if !role.eq_ignore_ascii_case(storage::ROLE_VIP) {
        0
    } else if let Some(days) = request.vip_days {
        now.saturating_add(days.max(1).saturating_mul(86_400))
    } else if existing.role.eq_ignore_ascii_case(storage::ROLE_VIP) && existing.vip_expires_at > 0 {
        existing.vip_expires_at
    } else {
        now.saturating_add(DEFAULT_VIP_DAYS.saturating_mul(86_400))
    };
    // token：`None` 保持原凭据，`Some(..)` 改写；改写前查重避免撞他人。
    let new_token = match &request.token {
        Some(token) => {
            let token = token.trim().to_owned();
            if !token.is_empty() {
                match state.db.token_owner(&token).await {
                    Ok(None) => {}
                    Ok(Some(owner)) if owner.account != account => {
                        return fail(
                            StatusCode::CONFLICT,
                            format!("凭据已被用户 {} 占用", owner.account),
                        );
                    }
                    Ok(_) => {}
                    Err(error) => {
                        warn!(%error, %account, "查询用户表失败");
                        return fail(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("读取数据库失败: {error}"),
                        );
                    }
                }
            }
            Some(token)
        }
        None => None,
    };
    // 新口令（可选）：只存 bcrypt 哈希；空串视为「不改」。
    let new_password_hash = match request.password.as_deref().map(str::trim) {
        Some(password) if !password.is_empty() => match storage::hash_password(password) {
            Ok(hash) => Some(hash),
            Err(error) => {
                warn!(%error, %account, "口令哈希失败");
                return fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("口令哈希失败: {error}"),
                );
            }
        },
        _ => None,
    };
    match state
        .db
        .update_user(
            &account,
            &email,
            &phone,
            &role,
            vip_level,
            new_token.as_deref(),
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                StatusCode::NOT_FOUND,
                tf(
                    "Account {account} does not exist",
                    &[("account", account.as_str())],
                ),
            )
        }
        Err(error) => {
            warn!(%error, %account, "修改用户写入数据库失败");
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入数据库失败: {error}"),
            );
        }
    }
    if vip_expires_at != existing.vip_expires_at {
        if let Err(error) = state.db.set_user_vip_expiry(&account, vip_expires_at).await {
            warn!(%error, %account, "写入 VIP 到期时间失败");
        }
    }
    if let Some(hash) = new_password_hash {
        if let Err(error) = state.db.update_user_password(&account, &hash).await {
            warn!(%error, %account, "写入新口令失败");
            return fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入口令失败: {error}"),
            );
        }
    }
    if let Some(next_disabled) = request.disabled {
        if next_disabled != disabled {
            if let Err(error) = state
                .db
                .set_user_disabled(&account, next_disabled, now)
                .await
            {
                warn!(%error, %account, "写入用户禁用状态失败");
                return fail(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("写入禁用状态失败: {error}"),
                );
            }
            disabled = next_disabled;
            if disabled {
                restart_online_peers(&state, &account).await;
            }
        }
    }
    if let Err(error) = state.db.mark_settings_updated(&account, now).await {
        warn!(%error, %account, "写入设置版本时间失败");
    }
    let vip_days_left = storage::vip_days_left(&role, vip_expires_at, now);
    info!(%account, %role, vip_level, vip_expires_at, "已修改用户资料");
    (
        StatusCode::OK,
        Json(CreateUserResponse {
            success: true,
            message: format!("用户 {account} 修改成功"),
            user: UserView {
                account,
                email,
                phone,
                role,
                vip_level,
                created_at: existing.created_at,
                vip_expires_at,
                vip_days_left,
                settings_updated_at: now,
                disabled,
                peers: Vec::new(),
            },
            token: new_token.unwrap_or_default(),
        }),
    )
}

/// `DELETE /api/v1/users?account=xxx`：删除用户及其 Peer 绑定（管理端）。
async fn delete_user(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let Some(account) = params.get("account").map(|value| value.trim().to_owned()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "Missing account parameter".into(),
            }),
        );
    };
    if account.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "account parameter cannot be empty".into(),
            }),
        );
    }
    match state.db.delete_user(&account).await {
        Ok(true) => {
            info!(%account, "已删除用户");
            (
                StatusCode::OK,
                Json(PeerActionResponse {
                    success: true,
                    message: format!("用户 {account} 已删除"),
                }),
            )
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(PeerActionResponse {
                success: false,
                message: tf(
                    "Account {account} does not exist",
                    &[("account", account.as_str())],
                ),
            }),
        ),
        Err(error) => {
            warn!(%error, %account, "删除用户失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(PeerActionResponse {
                    success: false,
                    message: format!("删除失败: {error}"),
                }),
            )
        }
    }
}

// ---------- 管理端用户批量操作（删除 / 禁用 / 启用） ----------

#[derive(Debug, Default, Deserialize)]
struct BatchAccountsRequest {
    #[serde(default)]
    accounts: Vec<String>,
    #[serde(default)]
    account: Option<String>,
}

impl BatchAccountsRequest {
    fn normalized(&self) -> Vec<String> {
        let mut accounts: Vec<String> = Vec::new();
        for raw in self.accounts.iter().chain(self.account.iter()) {
            let account = raw.trim();
            if !account.is_empty() && !accounts.iter().any(|item| item == account) {
                accounts.push(account.to_owned());
            }
        }
        accounts
    }
}

#[derive(Debug, Default, Serialize)]
struct BatchActionResponse {
    success: bool,
    message: String,
    #[serde(default)]
    updated: usize,
    #[serde(default)]
    deleted: usize,
    /// 成功投递通知的在线 Peer 数。
    #[serde(default)]
    notified: usize,
    #[serde(default)]
    missing: Vec<String>,
}

/// `POST /api/v1/users/batch-delete`：批量删除用户及其绑定。
async fn batch_delete_users(
    State(state): State<AppState>,
    Json(request): Json<BatchAccountsRequest>,
) -> (StatusCode, Json<BatchActionResponse>) {
    let accounts = request.normalized();
    if accounts.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(BatchActionResponse {
                success: false,
                message: "accounts cannot be empty".into(),
                ..Default::default()
            }),
        );
    }
    let mut deleted = 0usize;
    let mut missing = Vec::new();
    for account in &accounts {
        match state.db.delete_user(account).await {
            Ok(true) => {
                deleted += 1;
                info!(%account, "已批量删除用户");
            }
            Ok(false) => missing.push(account.clone()),
            Err(error) => {
                warn!(%error, %account, "批量删除用户失败");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(BatchActionResponse {
                        success: false,
                        message: format!("删除失败: {error}"),
                        updated: 0,
                        deleted,
                        notified: 0,
                        missing,
                    }),
                );
            }
        }
    }
    let status = if deleted > 0 {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    (
        status,
        Json(BatchActionResponse {
            success: deleted > 0,
            message: format!("已删除 {deleted} 个用户"),
            updated: 0,
            deleted,
            notified: 0,
            missing,
        }),
    )
}

async fn set_users_disabled_impl(
    state: AppState,
    request: BatchAccountsRequest,
    disabled: bool,
) -> (StatusCode, Json<BatchActionResponse>) {
    let accounts = request.normalized();
    if accounts.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(BatchActionResponse {
                success: false,
                message: "accounts cannot be empty".into(),
                ..Default::default()
            }),
        );
    }
    let now = unix_now();
    let mut updated_accounts = Vec::new();
    let mut missing = Vec::new();
    for account in &accounts {
        match state.db.set_user_disabled(account, disabled, now).await {
            Ok(true) => updated_accounts.push(account.clone()),
            Ok(false) => missing.push(account.clone()),
            Err(error) => {
                warn!(%error, %account, "更新用户禁用状态失败");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(BatchActionResponse {
                        success: false,
                        message: format!("保存禁用状态失败: {error}"),
                        updated: updated_accounts.len(),
                        deleted: 0,
                        notified: 0,
                        missing,
                    }),
                );
            }
        }
    }
    let mut notified = 0usize;
    if disabled {
        for account in &updated_accounts {
            notified += restart_online_peers(&state, account).await;
        }
    }
    let updated = updated_accounts.len();
    let status = if updated > 0 {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    let action = if disabled { "禁用" } else { "启用" };
    (
        status,
        Json(BatchActionResponse {
            success: updated > 0,
            message: format!("已{action} {updated} 个用户，通知 {notified} 个在线节点重启"),
            updated,
            deleted: 0,
            notified,
            missing,
        }),
    )
}

/// `POST /api/v1/users/disable` / `/users/batch-disable`：批量禁用并通知在线节点重启。
async fn disable_users(
    State(state): State<AppState>,
    Json(request): Json<BatchAccountsRequest>,
) -> (StatusCode, Json<BatchActionResponse>) {
    set_users_disabled_impl(state, request, true).await
}

/// `POST /api/v1/users/enable` / `/users/batch-enable`：批量启用用户。
async fn enable_users(
    State(state): State<AppState>,
    Json(request): Json<BatchAccountsRequest>,
) -> (StatusCode, Json<BatchActionResponse>) {
    set_users_disabled_impl(state, request, false).await
}

// ---------- 管理端节点批量删除 ----------

#[derive(Debug, Default, Deserialize)]
struct BatchPeersRequest {
    #[serde(default)]
    peer_ids: Vec<String>,
    #[serde(default)]
    peer_id: Option<String>,
}

impl BatchPeersRequest {
    fn normalized(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for raw in self.peer_ids.iter().chain(self.peer_id.iter()) {
            let peer_id = raw.trim();
            if !peer_id.is_empty() && !ids.iter().any(|item| item == peer_id) {
                ids.push(peer_id.to_owned());
            }
        }
        ids
    }
}

/// `POST /api/v1/peers/batch-delete`：删除节点记录/绑定/服务并通知在线设备清除登录信息。
async fn batch_delete_peers(
    State(state): State<AppState>,
    Json(request): Json<BatchPeersRequest>,
) -> (StatusCode, Json<BatchActionResponse>) {
    let peer_ids = request.normalized();
    if peer_ids.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(BatchActionResponse {
                success: false,
                message: "peer_ids cannot be empty".into(),
                ..Default::default()
            }),
        );
    }
    let mut deleted = 0usize;
    let mut notified = 0usize;
    let mut missing = Vec::new();
    for peer_id in &peer_ids {
        let online = state
            .online
            .get(peer_id)
            .map(|event| event.is_online)
            .unwrap_or(false);
        let mut removed = state.online.remove(peer_id).is_some();
        removed |= state.meta.remove(peer_id).is_some();
        let mut db_error = None;
        for result in [
            state.db.remove_binding(peer_id).await,
            state.db.delete_peer(peer_id).await,
            state.db.delete_server_node(peer_id).await,
            state.db.delete_peer_virtual_ip(peer_id).await,
        ] {
            match result {
                Ok(affected) => removed |= affected,
                Err(error) => db_error = Some(error),
            }
        }
        match state.db.delete_peer_services(peer_id).await {
            Ok(affected) => removed |= affected > 0,
            Err(error) => db_error = Some(error),
        }
        if let Some(error) = db_error {
            warn!(%error, %peer_id, "删除节点记录失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(BatchActionResponse {
                    success: false,
                    message: format!("删除节点失败: {error}"),
                    updated: 0,
                    deleted,
                    notified,
                    missing,
                }),
            );
        }
        if !removed {
            missing.push(peer_id.clone());
            continue;
        }
        deleted += 1;
        invalidate_signals_async(&state, common::cache_keys::peer_self_keys(peer_id).to_vec());
        if online {
            match dispatch_peer_command(&state, peer_id, "reset_token", &[]).await {
                Ok(()) => notified += 1,
                Err(error) => warn!(%peer_id, %error, "通知在线设备清除登录信息失败"),
            }
        }
        info!(%peer_id, "已删除节点");
    }
    let status = if deleted > 0 {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    (
        status,
        Json(BatchActionResponse {
            success: deleted > 0,
            message: format!("已删除 {deleted} 个节点，通知 {notified} 个在线节点清除登录信息"),
            updated: 0,
            deleted,
            notified,
            missing,
        }),
    )
}

/// `POST /api/v1/users/unbind`：解绑某个 Peer 与用户的绑定关系（管理端）。
async fn unbind_user(
    State(state): State<AppState>,
    Json(params): Json<serde_json::Value>,
) -> (StatusCode, Json<PeerActionResponse>) {
    let peer_id = params
        .get("peer_id")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_default()
        .to_owned();
    if peer_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(PeerActionResponse {
                success: false,
                message: "Missing peer_id".into(),
            }),
        );
    }
    match state.db.remove_binding(&peer_id).await {
        Ok(true) => {
            info!(%peer_id, "已解绑 Peer 与用户");
            invalidate_signals_async(
                &state,
                common::cache_keys::peer_self_keys(&peer_id).to_vec(),
            );
            (
                StatusCode::OK,
                Json(PeerActionResponse {
                    success: true,
                    message: format!("Peer {peer_id} 已解绑"),
                }),
            )
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(PeerActionResponse {
                success: false,
                message: format!("Peer {peer_id} 未绑定任何用户"),
            }),
        ),
        Err(error) => {
            warn!(%error, %peer_id, "解绑失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(PeerActionResponse {
                    success: false,
                    message: tf("Unbind failed: {error}", &[("error", &error.to_string())]),
                }),
            )
        }
    }
}

/// `POST /api/v1/users/bind`：用 token 把调用方 Peer 绑定到用户。
async fn bind_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<BindUserRequest>,
) -> (StatusCode, Json<UserOpResponse>) {
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(UserOpResponse {
                    success: false,
                    message,
                    user: None,
                }),
            )
        }
    };
    let token = request.token.trim();
    if token.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(UserOpResponse {
                success: false,
                message: tr("token cannot be empty").to_owned(),
                user: None,
            }),
        );
    }
    let user = match state.db.token_owner(token).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(UserOpResponse {
                    success: false,
                    message: tr("token is not bound to any user").to_owned(),
                    user: None,
                }),
            )
        }
        Err(error) => {
            warn!(%error, "按 token 查找用户失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(UserOpResponse {
                    success: false,
                    message: format!("读取数据库失败: {error}"),
                    user: None,
                }),
            );
        }
    };
    if user.disabled != 0 {
        return (
            StatusCode::FORBIDDEN,
            Json(UserOpResponse {
                success: false,
                message: tr("Account is disabled").to_owned(),
                user: None,
            }),
        );
    }
    if !common::is_provisional_peer_id(&peer_id) {
        if let Err(message) = check_binding_limit(&state, &user, Some(&peer_id)).await {
            return (
                StatusCode::CONFLICT,
                Json(UserOpResponse {
                    success: false,
                    message,
                    user: None,
                }),
            );
        }
    }
    // 改绑合法：同一 Peer 可以换到另一个用户（旧绑定被覆盖）。
    if common::is_provisional_peer_id(&peer_id) {
        return (
            StatusCode::OK,
            Json(UserOpResponse {
                success: true,
                message: format!("Peer {peer_id} 是占位 ID，绑定已跳过"),
                user: None,
            }),
        );
    }
    if let Err(error) = state
        .db
        .upsert_binding(&peer_id, &user.account, unix_now())
        .await
    {
        warn!(%error, %peer_id, "写入用户绑定失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(UserOpResponse {
                success: false,
                message: format!("写入数据库失败: {error}"),
                user: None,
            }),
        );
    }
    // 绑定变了：让该 Peer 的用户/节点列表缓存立即失效（TTL 之外再加事件）。
    invalidate_signals_async(
        &state,
        common::cache_keys::peer_self_keys(&peer_id).to_vec(),
    );
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let view = build_user_view(&state, user, &bindings);
    info!(%peer_id, account = %view.account, "Peer 已绑定用户");
    let bind_ip = audit::request_ip(&headers, None);
    state.audit.record_event(
        &view.account,
        &bind_ip,
        "user",
        "peer.bind",
        &peer_id,
        "success",
        serde_json::json!({ "account": view.account }),
    );
    (
        StatusCode::OK,
        Json(UserOpResponse {
            success: true,
            message: format!("Peer {peer_id} 已绑定账号 {}", view.account),
            user: Some(view),
        }),
    )
}

/// `GET /api/v1/users/me`：按 `X-Peer-Id` 查该 Peer 绑定的用户。
async fn get_my_user(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<UserOpResponse>) {
    let reject = |status: StatusCode, message: String| {
        (
            status,
            Json(UserOpResponse {
                success: false,
                message,
                user: None,
            }),
        )
    };
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => return reject(StatusCode::BAD_REQUEST, message),
    };
    let binding = match state.db.binding_by_peer(&peer_id).await {
        Ok(binding) => binding,
        Err(error) => {
            warn!(%error, %peer_id, "读取用户绑定失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    };
    let Some(binding) = binding else {
        return reject(
            StatusCode::NOT_FOUND,
            format!("Peer {peer_id} 未绑定任何用户"),
        );
    };
    let user = match state.db.user_by_account(&binding.account).await {
        Ok(Some(user)) => user,
        Ok(None) => {
            // 绑定行还在、用户行没了：只可能被手工删过。按未绑定处理。
            return reject(
                StatusCode::NOT_FOUND,
                format!("绑定的账号 {} 不存在", binding.account),
            );
        }
        Err(error) => {
            warn!(%error, account = %binding.account, "读取用户失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("读取数据库失败: {error}"),
            );
        }
    };
    if user.disabled != 0 {
        return reject(StatusCode::FORBIDDEN, tr("Account is disabled").to_owned());
    }
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let view = build_user_view(&state, user, &bindings);
    debug!(%peer_id, account = %view.account, role = %view.role, "Peer 身份验证通过");
    (
        StatusCode::OK,
        Json(UserOpResponse {
            success: true,
            message: "Identity verified".into(),
            user: Some(view),
        }),
    )
}

/// `POST /api/v1/services/register` 的请求体。
#[derive(Debug, Clone, serde::Deserialize)]
pub struct RegisterServiceRequest {
    /// 访问密码；缺省/空串表示让服务端自动生成一个随机密码。
    #[serde(default)]
    pub password: String,
    /// 服务名。`_wireguard` 表示组网页可直接加入的组网服务；
    #[serde(default)]
    pub name: String,
    /// 已签发的服务 ID。带上它表示"只为这条已有服务补写名称"（升级老库时
    #[serde(default)]
    pub id: String,
}

/// 生成随机访问密码：8 位大小写字母+数字混合（见
fn generate_service_password() -> String {
    common::generate_service_password()
}

/// 签发全局唯一的 9 位纯数字服务 ID（`100000000`–`999999999`）。
async fn generate_unique_service_id(db: &storage::Database) -> anyhow::Result<String> {
    const MAX_ATTEMPTS: usize = 8;
    for _ in 0..MAX_ATTEMPTS {
        let id = common::generate_service_id_candidate();
        match db.peer_service_by_id(&id).await {
            Ok(None) => return Ok(id),
            Ok(Some(_)) => continue,
            Err(error) => return Err(anyhow::anyhow!("查重服务 ID 失败: {error}")),
        }
    }
    anyhow::bail!("连续 {MAX_ATTEMPTS} 次生成的服务 ID 均与已有记录冲突")
}

/// `POST /api/v1/services/register` 的应答：签发的 id + password 访问凭据。
#[derive(Debug, serde::Serialize)]
pub struct ServiceRegistrationView {
    pub success: bool,
    pub id: String,
    pub password: String,
    pub message: String,
}

impl ServiceRegistrationView {
    fn failed(message: String) -> Self {
        Self {
            success: false,
            id: String::new(),
            password: String::new(),
            message,
        }
    }
}

/// `POST /api/v1/services/register`：Peer 经 Signal 中转注册托管的被动
async fn register_service(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RegisterServiceRequest>,
) -> (StatusCode, Json<ServiceRegistrationView>) {
    let reject = |status: StatusCode, message: String| {
        (status, Json(ServiceRegistrationView::failed(message)))
    };
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => return reject(StatusCode::BAD_REQUEST, message),
    };
    // 9 位 ID 是全局命名空间：不限流时一个 Peer 就能批量占号。
    if let Some(retry) = throttled(
        &state.service_register_limits,
        &state.service_register_global_limits,
        &headers,
        None,
    ) {
        warn!(%retry, %peer_id, "被动服务注册触发限流");
        return reject(
            StatusCode::TOO_MANY_REQUESTS,
            format!("注册过于频繁，请在 {retry} 秒后再试"),
        );
    }
    // 补写名称：老版本注册的服务没有 name 列，客户端升级后带 id 重新登记，
    let existing_id = request.id.trim();
    // 已存在的服务 ID 可能被别的节点缓存过其归属（迁移/补写名称）：先失效。
    if !existing_id.is_empty() {
        invalidate_signals_async(
            &state,
            vec![common::cache_keys::service_lookup_key(existing_id)],
        );
    }
    if !existing_id.is_empty() {
        match state.db.peer_service_by_id(existing_id).await {
            Ok(Some(record)) if record.peer_id == peer_id => {
                if let Err(error) = state
                    .db
                    .set_peer_service_name(existing_id, request.name.trim())
                    .await
                {
                    warn!(%error, %existing_id, "补写服务名失败");
                    return reject(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("写入数据库失败: {error}"),
                    );
                }
                return (
                    StatusCode::OK,
                    Json(ServiceRegistrationView {
                        success: true,
                        id: existing_id.to_owned(),
                        password: request.password,
                        message: "Service name updated".to_owned(),
                    }),
                );
            }
            Ok(Some(record)) => {
                // 服务 ID 已存在但挂在**另一个 Peer** 名下。
                let old_peer = record.peer_id.clone();
                let old_online = state
                    .online
                    .get(&old_peer)
                    .map(|entry| entry.is_online)
                    .unwrap_or(false);
                let same_account = match (
                    state.db.binding_by_peer(&old_peer).await,
                    state.db.binding_by_peer(&peer_id).await,
                ) {
                    (Ok(Some(old)), Ok(Some(current))) => old.account == current.account,
                    _ => false,
                };
                if old_online || !same_account {
                    warn!(
                        %peer_id,
                        %existing_id,
                        old_peer = %old_peer,
                        old_online,
                        same_account,
                        "服务 ID 已属于其它在位节点，拒绝当前 Peer 抢占"
                    );
                    return reject(
                        StatusCode::FORBIDDEN,
                        tr("This service ID does not belong to the current node").to_owned(),
                    );
                }
                if let Err(error) = state.db.reassign_peer_service(existing_id, &peer_id).await {
                    warn!(%error, %peer_id, %existing_id, "迁移被动服务归属失败");
                    return reject(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("写入数据库失败: {error}"),
                    );
                }
                if let Err(error) = state
                    .db
                    .set_peer_service_name(existing_id, request.name.trim())
                    .await
                {
                    warn!(%error, %existing_id, "迁移后补写服务名失败");
                }
                info!(
                    %peer_id,
                    old_peer = %old_peer,
                    %existing_id,
                    "同一用户下旧 Peer 已离线：服务 ID 已迁移到当前 Peer"
                );
                return (
                    StatusCode::OK,
                    Json(ServiceRegistrationView {
                        success: true,
                        id: existing_id.to_owned(),
                        password: request.password,
                        message: "Service ID migrated to the current node".to_owned(),
                    }),
                );
            }
            Ok(None) => {
                // Web Server 的数据库被重建、而客户端的 passive_services
                if existing_id.len() != 9 || !existing_id.chars().all(|c| c.is_ascii_digit()) {
                    return reject(
                        StatusCode::BAD_REQUEST,
                        "服务 ID 必须是 9 位数字".to_owned(),
                    );
                }
                if let Err(error) = state
                    .db
                    .register_peer_service(existing_id, &peer_id, request.name.trim(), unix_now())
                    .await
                {
                    warn!(%error, %peer_id, %existing_id, "重新登记被动服务失败");
                    return reject(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("写入数据库失败: {error}"),
                    );
                }
                info!(
                    %peer_id,
                    %existing_id,
                    "已把客户端保留的旧服务 ID 重新登记到 Peer 名下"
                );
                let ip = audit::request_ip(&headers, None);
                state.audit.record_event(
                    &peer_id,
                    &ip,
                    "service",
                    "register.restore",
                    existing_id,
                    "success",
                    serde_json::json!({ "name": request.name }),
                );
                return (
                    StatusCode::OK,
                    Json(ServiceRegistrationView {
                        success: true,
                        id: existing_id.to_owned(),
                        password: request.password,
                        message: "Service ID restored".to_owned(),
                    }),
                );
            }
            Err(error) => {
                warn!(%error, %existing_id, "查询服务 ID 失败");
                return reject(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("读取数据库失败: {error}"),
                );
            }
        }
    }
    // 密码：用户自定义优先，留空则服务端生成随机密码（8 位大小写字母
    let password = {
        let custom = request.password.trim();
        if custom.is_empty() {
            generate_service_password()
        } else {
            custom.to_owned()
        }
    };
    // 服务 ID：9 位纯数字（`100000000`–`999999999`），对照库中已有记录
    let id = match generate_unique_service_id(&state.db).await {
        Ok(id) => id,
        Err(error) => {
            warn!(%error, %peer_id, "签发服务 ID 失败");
            return reject(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("签发服务 ID 失败: {error}"),
            );
        }
    };
    if let Err(error) = state
        .db
        .register_peer_service(&id, &peer_id, request.name.trim(), unix_now())
        .await
    {
        warn!(%error, %peer_id, "登记被动服务失败");
        return reject(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入数据库失败: {error}"),
        );
    }
    let registered = state
        .db
        .list_peer_services(&peer_id)
        .await
        .map(|services| services.len())
        .unwrap_or(0);
    info!(
        %peer_id,
        service_id = %id,
        registered,
        "被动服务已注册，签发访问凭据"
    );
    let ip = audit::request_ip(&headers, None);
    state.audit.record_event(
        &peer_id,
        &ip,
        "service",
        "register",
        &id,
        "success",
        serde_json::json!({
            "name": request.name,
            "registered": registered,
        }),
    );
    (
        StatusCode::OK,
        Json(ServiceRegistrationView {
            success: true,
            id,
            password,
            message: "Service registered".into(),
        }),
    )
}

/// `POST /api/v1/peers/virtual-ip`：领取（或取回）本 Peer 的虚拟 IPv4。
async fn claim_virtual_ip(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<VirtualIpView>) {
    let peer_id = match trusted_peer_id(&state, &headers) {
        Ok(peer_id) => peer_id,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(VirtualIpView::failed(message)),
            )
        }
    };
    // 幂等接口：正常重试远低于 6 次/分；限流挡的是批量占号。
    if let Some(retry) = throttled(
        &state.claim_ip_limits,
        &state.claim_ip_global_limits,
        &headers,
        None,
    ) {
        warn!(%retry, %peer_id, "虚拟 IP 领取触发限流");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(VirtualIpView::failed(format!(
                "请求过于频繁，请在 {retry} 秒后再试"
            ))),
        );
    }
    match state.db.ensure_peer_virtual_ip(&peer_id, unix_now()).await {
        Ok(address) => {
            info!(%peer_id, %address, "Peer 取得虚拟 IPv4");
            // 该接口是**幂等领取**：同一 Peer 永远拿到同一地址（见
            (
                StatusCode::OK,
                Json(VirtualIpView {
                    success: true,
                    virtual_ip: address,
                    message: "Virtual IP assigned".into(),
                }),
            )
        }
        Err(error) => {
            warn!(%error, %peer_id, "分配虚拟 IPv4 失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(VirtualIpView::failed(format!("分配虚拟 IP 失败: {error}"))),
            )
        }
    }
}

/// `GET /api/v1/services/lookup?id=<service_id>` 的应答：托管方 Peer 与
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ServiceLookupView {
    pub found: bool,
    pub peer_id: String,
    pub online: bool,
    pub message: String,
}

/// `GET /api/v1/services/lookup`：按被动服务 ID 反查托管方 Peer 及其在线
async fn lookup_service(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    if let Some(retry) = throttled(
        &state.lookup_limits,
        &state.lookup_global_limits,
        &headers,
        connect,
    ) {
        warn!(%retry, "服务查询触发限流");
        return ratelimit::too_many_requests(retry);
    }
    let Some(id) = params
        .get("id")
        .map(String::as_str)
        .filter(|id| !id.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ServiceLookupView {
                found: false,
                peer_id: String::new(),
                online: false,
                message: "Missing id parameter".into(),
            }),
        )
            .into_response();
    };
    match state.db.peer_service_by_id(id).await {
        Ok(Some(record)) => {
            // 在线状态取 Signal 实时登记表；缺席（从未上线/已过期清退）
            let online = state
                .online
                .get(&record.peer_id)
                .map(|entry| entry.value().is_online)
                .unwrap_or(false);
            (
                StatusCode::OK,
                Json(ServiceLookupView {
                    found: true,
                    peer_id: record.peer_id,
                    online,
                    message: "ok".into(),
                }),
            )
                .into_response()
        }
        Ok(None) => (
            StatusCode::OK,
            Json(ServiceLookupView {
                found: false,
                peer_id: String::new(),
                online: false,
                message: "Service is not registered".into(),
            }),
        )
            .into_response(),
        Err(error) => {
            warn!(%error, service_id = %id, "被动服务路由查询失败");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ServiceLookupView {
                    found: false,
                    peer_id: String::new(),
                    online: false,
                    message: format!("数据库查询失败: {error}"),
                }),
            )
                .into_response()
        }
    }
}

/// 公开接口限流：先按调用方、再按进程级全局各扣一次配额。
fn throttled(
    limits: &ratelimit::RateLimiter,
    global: &ratelimit::RateLimiter,
    headers: &HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
) -> Option<i64> {
    let now = unix_now();
    let key = ratelimit::caller_key(headers, connect.map(|value| value.0));
    limits
        .check(&key, now)
        .or_else(|| global.check("global", now))
}

/// `POST /api/v1/services/lookup` 批量解析请求体（客户端经 Signal 中转用；
#[derive(Debug, serde::Deserialize)]
struct LookupBatchRequest {
    #[serde(default)]
    ids: Vec<String>,
}

/// `POST /api/v1/services/lookup` 批量解析应答：只含**已登记**服务的
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct LookupBatchView {
    routes: std::collections::HashMap<String, String>,
    /// 托管方当前分配的虚拟 IPv4：`passive_service_id → virtual_ip`。
    virtual_ips: std::collections::HashMap<String, String>,
}

/// 批量被动服务路由解析：客户端按自身 AccessService 相关的 id 一次性
async fn lookup_services(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect: Option<ConnectInfo<std::net::SocketAddr>>,
    Json(request): Json<LookupBatchRequest>,
) -> axum::response::Response {
    if let Some(retry) = throttled(
        &state.lookup_limits,
        &state.lookup_global_limits,
        &headers,
        connect,
    ) {
        warn!(%retry, "批量服务查询触发限流");
        return ratelimit::too_many_requests(retry);
    }
    // 批量上限：正常客户端一次只查自己 AccessService 指向的少数 id；
    if request.ids.len() > MAX_LOOKUP_IDS {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "message": format!("单次最多查询 {MAX_LOOKUP_IDS} 个服务 ID"),
            })),
        )
            .into_response();
    }
    let mut routes = std::collections::HashMap::new();
    let mut virtual_ips = std::collections::HashMap::new();
    for id in request.ids {
        if id.is_empty() {
            continue;
        }
        match state.db.peer_service_by_id(&id).await {
            Ok(Some(record)) if !record.peer_id.is_empty() => {
                let peer_id = record.peer_id;
                routes.insert(id.clone(), peer_id.clone());
                match state.db.peer_virtual_ip(&peer_id).await {
                    Ok(Some(virtual_ip)) if !virtual_ip.trim().is_empty() => {
                        virtual_ips.insert(id, virtual_ip);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        warn!(%error, service_id = %id, "批量查询托管方虚拟 IP 失败，跳过该字段");
                    }
                }
            }
            Ok(_) => {
                warn!(service_id = %id, "被动服务未在 Web-Server 登记，批量解析跳过");
            }
            Err(error) => warn!(%error, service_id = %id, "批量路由查询失败，跳过该行"),
        }
    }
    Json(LookupBatchView {
        routes,
        virtual_ips,
    })
    .into_response()
}

/// `POST /api/v1/internal/peer_status` 请求体：要复核的 peer_id 列表
#[derive(Debug, serde::Deserialize)]
struct PeerStatusQuery {
    #[serde(default)]
    peer_ids: Vec<String>,
}

/// `POST /api/v1/internal/peer_status` 应答：指定 peer_id 中当前在线的
#[derive(Debug, serde::Serialize)]
struct PeerStatusView {
    online: Vec<String>,
}

/// 精准在线状态复核（Signal 差集专用）：只回答指定 peer_id 是否在线，
async fn internal_peer_status(
    State(state): State<AppState>,
    Json(request): Json<PeerStatusQuery>,
) -> Json<PeerStatusView> {
    let online: Vec<String> = request
        .peer_ids
        .iter()
        .filter(|peer_id| {
            state
                .online
                .get(peer_id.as_str())
                .map(|entry| entry.value().is_online)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    Json(PeerStatusView { online })
}

// ============ 账户节点自助管理（会话级） ============

fn max_peers_setting_key(user_type: &str) -> String {
    format!("max_peers:{user_type}")
}

/// 各套餐默认允许绑定的节点数（0 = 不限，no_user 固定为 0）。
pub(crate) fn default_max_peers_for_user_type(user_type: &str) -> u32 {
    match user_type {
        "free_user" => 5,
        "vip_user" => 10,
        // 企业用户默认不限制绑定节点数（管理员仍可在策略页调整）。
        "enterprise_user" => 0,
        _ => 0,
    }
}

/// 读取某套餐的绑定节点上限（0 表示不限；no_user 固定为 0 且不可修改）。
async fn max_peers_for_user_type(state: &AppState, user_type: &str) -> u32 {
    if user_type == "no_user" {
        return 0;
    }
    let default = default_max_peers_for_user_type(user_type);
    match state
        .db
        .get_setting(&max_peers_setting_key(user_type))
        .await
    {
        Ok(Some(raw)) => raw.trim().parse::<u32>().unwrap_or(default),
        _ => default,
    }
}

/// 绑定/改绑/注册前的数量校验：0 = 不限；同一 Peer 重绑到同一账号不重复占额。
async fn check_binding_limit(
    state: &AppState,
    user: &UserRow,
    peer_id: Option<&str>,
) -> Result<(), String> {
    let role = storage::effective_role(&user.role, user.vip_expires_at, unix_now());
    let user_type = common::policy_user_type_for_role(&role);
    let max = max_peers_for_user_type(state, user_type).await;
    if max == 0 {
        return Ok(());
    }
    let bindings = state.db.list_bindings().await.unwrap_or_default();
    if let Some(peer_id) = peer_id {
        if bindings
            .iter()
            .any(|binding| binding.peer_id == peer_id && binding.account == user.account)
        {
            return Ok(());
        }
    }
    let current = bindings
        .iter()
        .filter(|binding| binding.account == user.account)
        .count();
    if current >= max as usize {
        return Err(tf(
            "User {account} has reached the bound peer limit ({max}); unbind an idle peer or upgrade the plan",
            &[("account", user.account.as_str()), ("max", &max.to_string())],
        ));
    }
    Ok(())
}

/// 账号当前是否可编辑 VIP 专属设置（有效角色为 VIP/Admin/System/Enterprise）。
async fn account_is_vip_editable(state: &AppState, account: &str) -> bool {
    state
        .db
        .user_by_account(account)
        .await
        .ok()
        .flatten()
        .map(|user| {
            role_has_vip_capabilities(&storage::effective_role(
                &user.role,
                user.vip_expires_at,
                unix_now(),
            ))
        })
        .unwrap_or(false)
}

#[derive(Debug, Serialize)]
struct AccountPeerEntry {
    peer_id: String,
    online: bool,
    /// 最近在线时间（Unix 秒）；从未上线为 0。
    last_seen: i64,
    remote_ip: String,
    node_type: String,
    /// 该节点 `_wireguard` 组网服务 ID（未启用为空串）。
    mesh_service_id: String,
    app_version: String,
    os_name: String,
    os_version: String,
    mac_address: String,
}

#[derive(Debug, Serialize)]
struct AccountPeersResponse {
    success: bool,
    message: String,
    total: usize,
    page: usize,
    page_size: usize,
    /// 当前套餐允许的最大节点数（0 = 不限）。
    max_peers: u32,
    peers: Vec<AccountPeerEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct AccountPeersQuery {
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    page_size: Option<usize>,
}

fn account_peers_unauthorized() -> (StatusCode, Json<AccountPeersResponse>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(AccountPeersResponse {
            success: false,
            message: tr("Not signed in or the session has expired").to_owned(),
            total: 0,
            page: 1,
            page_size: 0,
            max_peers: 0,
            peers: Vec::new(),
        }),
    )
}

/// `GET /api/v1/account/peers?page=&page_size=`（会话级）：当前账号名下节点，分页 + 最近在线。
async fn get_account_peers(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<AccountPeersQuery>,
) -> (StatusCode, Json<AccountPeersResponse>) {
    let (username, role) = match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, role } | AuthOutcome::User { username, role } => {
            (username, role)
        }
        AuthOutcome::Unauthorized => return account_peers_unauthorized(),
    };
    let user_type = common::policy_user_type_for_role(&role).to_owned();
    let max_peers = max_peers_for_user_type(&state, &user_type).await;

    let bindings = state.db.list_bindings().await.unwrap_or_default();
    let mut owned: Vec<String> = bindings
        .into_iter()
        .filter(|binding| binding.account == username)
        .map(|binding| binding.peer_id)
        .collect();
    owned.sort();

    let total = owned.len();
    let page_size = query.page_size.unwrap_or(20).clamp(1, 200);
    let page = query.page.unwrap_or(1).max(1);
    let start = (page - 1).saturating_mul(page_size);
    let page_ids: Vec<String> = owned.iter().skip(start).take(page_size).cloned().collect();

    let mut meta_map: HashMap<String, shared_control::models::PeerMetaRecord> = HashMap::new();
    if let Ok(rows) = state.db.list_peers().await {
        for row in rows {
            meta_map.insert(row.peer_id.clone(), row);
        }
    }
    let types = state.db.node_types(&page_ids).await.unwrap_or_default();

    let mut peers = Vec::with_capacity(page_ids.len());
    for peer_id in &page_ids {
        let online = state
            .online
            .get(peer_id)
            .map(|event| event.is_online)
            .unwrap_or(false);
        let live_ip = state
            .online
            .get(peer_id)
            .map(|event| event.remote_ip.clone())
            .unwrap_or_default();
        let meta = meta_map.get(peer_id);
        let last_seen = meta.map(|row| row.last_seen).unwrap_or(0);
        let meta_ip = meta.map(|row| row.remote_ip.clone()).unwrap_or_default();
        let node_type = types
            .get(peer_id)
            .cloned()
            .unwrap_or_else(default_node_type);
        let mesh_service_id = state
            .db
            .list_peer_services(peer_id)
            .await
            .map(|services| {
                services
                    .into_iter()
                    .find(|service| service.name == "_wireguard")
                    .map(|service| service.id)
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        peers.push(AccountPeerEntry {
            peer_id: peer_id.clone(),
            online,
            last_seen,
            remote_ip: if live_ip.is_empty() { meta_ip } else { live_ip },
            node_type,
            mesh_service_id,
            app_version: meta.map(|row| row.app_version.clone()).unwrap_or_default(),
            os_name: meta.map(|row| row.os_name.clone()).unwrap_or_default(),
            os_version: meta.map(|row| row.os_version.clone()).unwrap_or_default(),
            mac_address: meta.map(|row| row.mac_address.clone()).unwrap_or_default(),
        });
    }

    (
        StatusCode::OK,
        Json(AccountPeersResponse {
            success: true,
            message: format!("账号 {username} 名下有 {total} 个节点"),
            total,
            page,
            page_size,
            max_peers,
            peers,
        }),
    )
}

#[derive(Debug, Default, Deserialize)]
struct AddAccountPeerRequest {
    /// 预留的动态标签（当前仅记录用途，不落库）。
    #[serde(default)]
    #[allow(dead_code)]
    label: String,
}

#[derive(Debug, Serialize)]
struct AddAccountPeerResponse {
    success: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer_id: Option<String>,
}

/// `POST /api/v1/account/peers`（会话级）：预分配一个节点 ID 并绑定到当前账号。
async fn add_account_peer(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(_request): Json<AddAccountPeerRequest>,
) -> (StatusCode, Json<AddAccountPeerResponse>) {
    let (username, role) = match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, role } | AuthOutcome::User { username, role } => {
            (username, role)
        }
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(AddAccountPeerResponse {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                    peer_id: None,
                }),
            )
        }
    };
    let user_type = common::policy_user_type_for_role(&role).to_owned();
    let max_peers = max_peers_for_user_type(&state, &user_type).await;
    let current = state
        .db
        .list_bindings()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|binding| binding.account == username)
        .count();
    if max_peers != 0 && current >= max_peers as usize {
        return (
            StatusCode::CONFLICT,
            Json(AddAccountPeerResponse {
                success: false,
                message: format!("已达到节点上限（{max_peers}），请删除闲置节点或升级套餐"),
                peer_id: None,
            }),
        );
    }
    let now = unix_now();
    let peer_id = match state.db.allocate_peer_id(now).await {
        Ok(id) => id,
        Err(error) => {
            warn!(%error, "分配节点 ID 失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(AddAccountPeerResponse {
                    success: false,
                    message: format!("分配节点 ID 失败: {error}"),
                    peer_id: None,
                }),
            );
        }
    };
    if let Err(error) = state.db.upsert_binding(&peer_id, &username, now).await {
        warn!(%error, "写入节点绑定失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(AddAccountPeerResponse {
                success: false,
                message: format!("写入绑定失败: {error}"),
                peer_id: None,
            }),
        );
    }
    (
        StatusCode::OK,
        Json(AddAccountPeerResponse {
            success: true,
            message: format!("已创建节点 {peer_id}；在设备上使用本账号 Token 登录即可完成绑定"),
            peer_id: Some(peer_id),
        }),
    )
}

#[derive(Debug, Serialize)]
struct DeleteAccountPeerResponse {
    success: bool,
    message: String,
    /// 是否已向在线设备下发 `reset_token` 通知。
    notified: bool,
}

/// `DELETE /api/v1/account/peers/:peer_id`（会话级）：删除绑定并按需通知在线设备。
async fn delete_account_peer(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(peer_id): axum::extract::Path<String>,
) -> (StatusCode, Json<DeleteAccountPeerResponse>) {
    let username = match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, .. } | AuthOutcome::User { username, .. } => username,
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(DeleteAccountPeerResponse {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                    notified: false,
                }),
            )
        }
    };
    if !peer_owned_by(&state, &peer_id, &username).await {
        return (
            StatusCode::NOT_FOUND,
            Json(DeleteAccountPeerResponse {
                success: false,
                message: "The node does not exist or does not belong to the current account".into(),
                notified: false,
            }),
        );
    }
    let online = state
        .online
        .get(&peer_id)
        .map(|event| event.is_online)
        .unwrap_or(false);
    if let Err(error) = state.db.remove_binding(&peer_id).await {
        warn!(%error, %peer_id, "删除节点绑定失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(DeleteAccountPeerResponse {
                success: false,
                message: format!("删除失败: {error}"),
                notified: false,
            }),
        );
    }
    invalidate_signals_async(
        &state,
        common::cache_keys::peer_self_keys(&peer_id).to_vec(),
    );
    let mut notified = false;
    if online {
        match dispatch_peer_command(&state, &peer_id, "reset_token", &[]).await {
            Ok(()) => notified = true,
            Err(error) => warn!(%peer_id, %error, "通知在线设备重置 token 失败"),
        }
    }
    (
        StatusCode::OK,
        Json(DeleteAccountPeerResponse {
            success: true,
            message: if online {
                "节点已删除，并已通知设备清除登录信息".into()
            } else {
                "节点已删除，设备下次启动时将自动清除登录信息".into()
            },
            notified,
        }),
    )
}

// ============ 账单 / VIP 激活 ============

const BILLING_SECRET_ENV: &str = "TAROMESH_BILLING_SECRET";
const VIP_YEAR_SECS: i64 = 365 * 24 * 3600;

fn valid_plan(plan: &str) -> bool {
    matches!(plan, "vip_year" | "deploy_once")
}

#[derive(Debug, Deserialize)]
struct CreateOrderRequest {
    plan: String,
    #[serde(default)]
    amount: i64,
}

#[derive(Debug, Serialize)]
struct OrderView {
    success: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    order_id: Option<String>,
    plan: String,
    amount: i64,
    status: String,
}

/// `POST /api/v1/billing/orders`（会话级）：创建一笔待支付订单。
async fn create_billing_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<CreateOrderRequest>,
) -> (StatusCode, Json<OrderView>) {
    let username = match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, .. } | AuthOutcome::User { username, .. } => username,
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(OrderView {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                    order_id: None,
                    plan: request.plan,
                    amount: request.amount,
                    status: "error".into(),
                }),
            )
        }
    };
    if !valid_plan(&request.plan) {
        return (
            StatusCode::BAD_REQUEST,
            Json(OrderView {
                success: false,
                message: "Unknown plan".into(),
                order_id: None,
                plan: request.plan,
                amount: request.amount,
                status: "error".into(),
            }),
        );
    }
    let amount = request.amount.max(0);
    let order_id = format!("ord-{}", uuid::Uuid::new_v4().simple());
    if let Err(error) = state
        .db
        .insert_billing_order(&order_id, &username, &request.plan, amount, unix_now())
        .await
    {
        warn!(%error, "创建订单失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(OrderView {
                success: false,
                message: format!("创建订单失败: {error}"),
                order_id: None,
                plan: request.plan,
                amount,
                status: "error".into(),
            }),
        );
    }
    (
        StatusCode::OK,
        Json(OrderView {
            success: true,
            message: "Order created".into(),
            order_id: Some(order_id),
            plan: request.plan,
            amount,
            status: "pending".into(),
        }),
    )
}

/// `GET /api/v1/billing/orders/:id`（会话级）：查询自己名下订单状态。
async fn get_billing_order(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Path(order_id): axum::extract::Path<String>,
) -> (StatusCode, Json<OrderView>) {
    let username = match authenticate(&state, &headers).await {
        AuthOutcome::Admin { username, .. } | AuthOutcome::User { username, .. } => username,
        AuthOutcome::Unauthorized => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(OrderView {
                    success: false,
                    message: tr("Not signed in or the session has expired").to_owned(),
                    order_id: None,
                    plan: String::new(),
                    amount: 0,
                    status: "error".into(),
                }),
            )
        }
    };
    match state.db.billing_order(&order_id).await {
        Ok(Some((account, plan, amount, status, _trade, _paid))) if account == username => (
            StatusCode::OK,
            Json(OrderView {
                success: true,
                message: String::new(),
                order_id: Some(order_id),
                plan,
                amount,
                status,
            }),
        ),
        Ok(_) => (
            StatusCode::NOT_FOUND,
            Json(OrderView {
                success: false,
                message: "Order does not exist".into(),
                order_id: None,
                plan: String::new(),
                amount: 0,
                status: "error".into(),
            }),
        ),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(OrderView {
                success: false,
                message: format!("读取订单失败: {error}"),
                order_id: None,
                plan: String::new(),
                amount: 0,
                status: "error".into(),
            }),
        ),
    }
}

#[derive(Debug, Deserialize)]
struct ActivateOrderRequest {
    order_id: String,
    #[serde(default)]
    trade_no: String,
    /// 实际支付金额（分）。>0 时用于与订单金额核对，防止低额支付激活高额订单。
    #[serde(default)]
    amount: i64,
}

#[derive(Debug, Serialize)]
struct ActivateOrderResponse {
    success: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    vip_expires_at: Option<i64>,
}

/// `POST /api/v1/billing/activate`：支付回调（聚合支付 → 网站 → 本接口）。
async fn billing_activate(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<ActivateOrderRequest>,
) -> (StatusCode, Json<ActivateOrderResponse>) {
    let secret = std::env::var(BILLING_SECRET_ENV).unwrap_or_default();
    if secret.trim().is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ActivateOrderResponse {
                success: false,
                message: "The billing callback secret is not configured on the server".into(),
                vip_expires_at: None,
            }),
        );
    }
    let provided = headers
        .get("x-billing-secret")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if !common::internal_token::matches(secret.trim(), provided) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ActivateOrderResponse {
                success: false,
                message: "Invalid callback secret".into(),
                vip_expires_at: None,
            }),
        );
    }
    let order = match state.db.billing_order(&request.order_id).await {
        Ok(Some(order)) => order,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(ActivateOrderResponse {
                    success: false,
                    message: "Order does not exist".into(),
                    vip_expires_at: None,
                }),
            )
        }
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ActivateOrderResponse {
                    success: false,
                    message: format!("读取订单失败: {error}"),
                    vip_expires_at: None,
                }),
            )
        }
    };
    let (account, plan, order_amount, status, _trade, _paid) = order;
    if request.amount > 0 && request.amount != order_amount {
        return (
            StatusCode::BAD_REQUEST,
            Json(ActivateOrderResponse {
                success: false,
                message: "Payment amount does not match the order".into(),
                vip_expires_at: None,
            }),
        );
    }
    if status == "paid" {
        let expires = state
            .db
            .user_by_account(&account)
            .await
            .ok()
            .flatten()
            .map(|user| user.vip_expires_at)
            .unwrap_or(0);
        return (
            StatusCode::OK,
            Json(ActivateOrderResponse {
                success: true,
                message: "Order activated".into(),
                vip_expires_at: Some(expires),
            }),
        );
    }
    let now = unix_now();
    let mut vip_expires_at = None;
    if plan == "vip_year" {
        match state.db.extend_vip(&account, now, VIP_YEAR_SECS).await {
            Ok(Some(expires)) => vip_expires_at = Some(expires),
            Ok(None) => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(ActivateOrderResponse {
                        success: false,
                        message: tr("Account does not exist").into(),
                        vip_expires_at: None,
                    }),
                )
            }
            Err(error) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(ActivateOrderResponse {
                        success: false,
                        message: format!("升级 VIP 失败: {error}"),
                        vip_expires_at: None,
                    }),
                )
            }
        }
    }
    if let Err(error) = state
        .db
        .mark_billing_order_paid(&request.order_id, &request.trade_no, now)
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ActivateOrderResponse {
                success: false,
                message: format!("更新订单状态失败: {error}"),
                vip_expires_at,
            }),
        );
    }
    if plan == "vip_year" {
        let _ = state.db.mark_settings_updated(&account, now).await;
        maybe_restart_user_peers(&state, &account).await;
    }
    (
        StatusCode::OK,
        Json(ActivateOrderResponse {
            success: true,
            message: "Activated".into(),
            vip_expires_at,
        }),
    )
}

// ============ 管理面：各套餐节点上限 ============

#[derive(Debug, Serialize)]
struct MaxPeersView {
    no_user: u32,
    free_user: u32,
    vip_user: u32,
    enterprise_user: u32,
}

async fn get_policy_max_peers(State(state): State<AppState>) -> Json<MaxPeersView> {
    Json(MaxPeersView {
        no_user: max_peers_for_user_type(&state, "no_user").await,
        free_user: max_peers_for_user_type(&state, "free_user").await,
        vip_user: max_peers_for_user_type(&state, "vip_user").await,
        enterprise_user: max_peers_for_user_type(&state, "enterprise_user").await,
    })
}

#[derive(Debug, Deserialize)]
struct SaveMaxPeersRequest {
    user_type: String,
    max_peers: u32,
}

#[derive(Debug, Serialize)]
struct SaveMaxPeersResponse {
    success: bool,
    message: String,
}

async fn save_policy_max_peers(
    State(state): State<AppState>,
    Json(request): Json<SaveMaxPeersRequest>,
) -> (StatusCode, Json<SaveMaxPeersResponse>) {
    if !matches!(
        request.user_type.as_str(),
        "no_user" | "free_user" | "vip_user" | "enterprise_user"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(SaveMaxPeersResponse {
                success: false,
                message: "Unknown plan type".into(),
            }),
        );
    }
    if request.user_type == "no_user" {
        return (
            StatusCode::BAD_REQUEST,
            Json(SaveMaxPeersResponse {
                success: false,
                message: "no_user 固定为 0，不能修改".into(),
            }),
        );
    }
    if request.max_peers > 100_000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(SaveMaxPeersResponse {
                success: false,
                message: "Node limit is too large".into(),
            }),
        );
    }
    if let Err(error) = state
        .db
        .set_setting(
            &max_peers_setting_key(&request.user_type),
            &request.max_peers.to_string(),
            unix_now(),
        )
        .await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(SaveMaxPeersResponse {
                success: false,
                message: format!("保存失败: {error}"),
            }),
        );
    }
    (
        StatusCode::OK,
        Json(SaveMaxPeersResponse {
            success: true,
            message: format!(
                "{} 的节点上限已设为 {}",
                request.user_type, request.max_peers
            ),
        }),
    )
}

fn mock_policy(user_type: &str) -> UserPolicy {
    // 出厂默认不限速（管理员可在控制台配 [Publish]/策略页改）；最大连接数 no_user=100 / free_user=200 /
    // vip_user 与 enterprise_user 都是 0=不限连接/发布端口。
    match user_type {
        "free_user" => UserPolicy {
            max_connections: 200,
            max_publish_ports: 2,
            rate_limit_kbps: None,
            relays: taromesh_relays(),
            stuns: stun_servers_from_env(),
        },
        "vip_user" | "enterprise_user" => UserPolicy {
            max_connections: 0,
            max_publish_ports: 0,
            rate_limit_kbps: None,
            relays: taromesh_relays(),
            stuns: stun_servers_from_env(),
        },
        _ => UserPolicy {
            max_connections: 100,
            max_publish_ports: 1,
            rate_limit_kbps: None,
            relays: taromesh_relays(),
            stuns: stun_servers_from_env(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_policies_match_user_types() {
        let guest = mock_policy("no_user");
        assert_eq!(guest.max_connections, 100);
        assert_eq!(guest.max_publish_ports, 1);
        assert_eq!(guest.rate_limit_kbps, None, "所有角色都不限速");
        // 出厂中继为空：真实中继由部署方在策略里配置（默认值不得写死地址）。
        assert!(guest.relays.is_empty(), "no_user 出厂不应带中继");

        let free = mock_policy("free_user");
        assert_eq!(free.max_connections, 200);
        assert_eq!(free.max_publish_ports, 2);
        assert_eq!(free.rate_limit_kbps, None, "所有角色都不限速");
        assert!(free.relays.is_empty(), "free_user 出厂不应带中继");

        let vip = mock_policy("vip_user");
        // 0 = 不限（客户端 check_connection_limit 对 0 放行）。
        assert_eq!(vip.max_connections, 0);
        assert_eq!(vip.max_publish_ports, 0);
        assert_eq!(vip.rate_limit_kbps, None);
        assert!(vip.relays.is_empty(), "vip_user 出厂不应带中继");

        let enterprise = mock_policy("enterprise_user");
        assert_eq!(enterprise.max_connections, vip.max_connections);
        assert_eq!(enterprise.max_publish_ports, vip.max_publish_ports);
        assert_eq!(enterprise.rate_limit_kbps, vip.rate_limit_kbps);
        assert_eq!(enterprise.relays, vip.relays);

        assert_eq!(mock_policy("unknown").max_connections, 100);

        // 三个套餐都必须下发 STUN 列表（默认或 TAROMESH_STUN_SERVERS 覆盖值）。
        assert!(!guest.stuns.is_empty(), "no_user 缺少 stuns");
        assert!(!free.stuns.is_empty(), "free_user 缺少 stuns");
        assert!(!vip.stuns.is_empty(), "vip_user 缺少 stuns");
        assert!(!enterprise.stuns.is_empty(), "enterprise_user 缺少 stuns");
    }

    #[tokio::test]
    async fn peers_upgrade_updates_state() {
        let state = AppState::test().await;

        // 没有写死的 Mock 数据，初始列表必须为空。
        let Json(peers) = get_peers(State(state.clone())).await;
        assert!(peers.is_empty(), "初始不应有假数据");

        // 节点必须先由 Signal Server 上报进来。
        let (status, _) = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "edge-a".into(),
                remote_ip: "10.0.0.9".into(),
                is_online: true,
                connected_at: 1_700_000_100,
                signal_id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, Json(response)) = upgrade_user(
            State(state.clone()),
            Json(UserUpgradeRequest {
                peer_id: "edge-a".into(),
            }),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(response.success);
        let Json(peers) = get_peers(State(state.clone())).await;
        let edge = peers
            .iter()
            .find(|peer| peer.peer_id == "edge-a")
            .expect("升级不应移除记录");
        assert_eq!(edge.user_type, "vip_user");
        assert_eq!(edge.policy, "vip_user");
        // 升级必须落库：同一个库再开一次 AppState（模拟重启）后仍然生效。
        let rows = state.db.list_peer_meta().await.expect("读取 peers_meta");
        let persisted = rows
            .iter()
            .find(|(peer_id, _)| peer_id == "edge-a")
            .expect("升级必须写入 peers_meta");
        assert_eq!(persisted.1.user_type, "vip_user");
        assert_eq!(persisted.1.policy, "vip_user");
        // 业务字段不会丢：remote_ip 仍来自 Signal 上报。
        assert_eq!(edge.public_address, "10.0.0.9");

        // 未知节点操作应返回 404。
        let (status, _) = upgrade_user(
            State(state),
            Json(UserUpgradeRequest {
                peer_id: "ghost".into(),
            }),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    }

    /// 重启后必须恢复升级结果：`peers_meta` 的 role/user_type/policy/services
    #[tokio::test]
    async fn peer_meta_survives_restart() -> anyhow::Result<()> {
        let path = temp_db_path("peer-meta");
        {
            let state = AppState::new(
                Database::init(&path).await?,
                common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
            )
            .await?;
            state.online.insert(
                "edge-a".into(),
                PeerStateEvent {
                    peer_id: "edge-a".into(),
                    remote_ip: "10.0.0.9".into(),
                    is_online: true,
                    connected_at: 1,
                    signal_id: String::new(),
                },
            );
            let (status, _) = upgrade_user(
                State(state),
                Json(UserUpgradeRequest {
                    peer_id: "edge-a".into(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }

        let state = AppState::new(
            Database::init(&path).await?,
            common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
        )
        .await?;
        let meta = state.meta.get("edge-a").expect("重启后必须恢复管理属性");
        assert_eq!(meta.user_type, "vip_user");
        assert_eq!(meta.policy, "vip_user");
        drop(meta);
        Ok(())
    }

    #[tokio::test]
    async fn missing_header_defaults_to_no_user() {
        let state = AppState::test().await;
        let Json(policy) = get_policy(State(state), HeaderMap::new()).await;
        assert_eq!(policy.max_connections, 100);
        // 策略接口的 JSON 报文必须带非空 stuns 字段：客户端全靠它配置
        assert!(!policy.stuns.is_empty(), "策略响应缺少 STUN 列表字段 stuns");
    }

    /// 需求 #2：已绑定 `system_server` 的节点必须显示真实角色，而不是默认
    #[tokio::test]
    async fn peers_reflect_bound_user_role_and_scope_to_owner() {
        let state = AppState::test().await;
        state
            .db
            .create_user("owner", "", "", storage::ROLE_SYSTEM, 0, "tk-owner", "", 1)
            .await
            .expect("建号");
        state
            .db
            .upsert_binding("a20006", "owner", 1)
            .await
            .expect("绑定");
        state.online.insert(
            "a20006".into(),
            PeerStateEvent {
                peer_id: "a20006".into(),
                remote_ip: "10.0.0.6".into(),
                is_online: true,
                connected_at: 1,
                signal_id: "sig-1".into(),
            },
        );

        let all = peers_snapshot(&state, None).await;
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].role, storage::ROLE_SYSTEM);
        assert_eq!(
            all[0].user_type, "vip_user",
            "System 账号必须按 vip_user 显示，不再回落 no_user"
        );
        assert_eq!(all[0].account, "owner");

        assert!(
            peers_snapshot(&state, Some("someone-else"))
                .await
                .is_empty(),
            "普通用户看不到别人的 Peer"
        );
        assert_eq!(peers_snapshot(&state, Some("owner")).await.len(), 1);
    }

    /// 需求 #1/#4：带上签名身份的 Peer 以**库里的角色**取策略，且自己的
    #[tokio::test]
    async fn get_policy_uses_identity_role_and_per_user_overrides() {
        let state = AppState::test().await;
        state
            .db
            .create_user(
                "vip-peer-owner",
                "",
                "",
                storage::ROLE_VIP,
                1,
                "tk-vip",
                "",
                1,
            )
            .await
            .expect("建号");
        state
            .db
            .set_user_vip_expiry("vip-peer-owner", unix_now() + 86_400)
            .await
            .expect("设置有效期");
        state
            .db
            .upsert_binding("vip-peer", "vip-peer-owner", 1)
            .await
            .expect("绑定");
        state
            .db
            .save_user_policy(
                "vip-peer-owner",
                &[RelayServer {
                    url: "turn:custom.example.com:3478?transport=udp".into(),
                    username: "u".into(),
                    credential: "p".into(),
                }],
                &[StunServer {
                    url: "stun:custom.example.com:3478".into(),
                }],
                unix_now(),
            )
            .await
            .expect("保存用户覆盖");

        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "vip-peer".parse().expect("header"));
        headers.insert(
            common::peer_auth::SIGNATURE_HEADER,
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "vip-peer")
                .expect("签名")
                .parse()
                .expect("header"),
        );
        // 伪造一个更低的套餐：必须被身份对应的真实角色覆盖。
        headers.insert("X-User-Type", "no_user".parse().expect("header"));
        let Json(policy) = get_policy(State(state), headers).await;
        assert_eq!(policy.max_connections, 0, "VIP 不限连接数");
        assert_eq!(policy.relays.len(), 1);
        assert_eq!(
            policy.relays[0].url,
            "turn:custom.example.com:3478?transport=udp"
        );
        assert_eq!(policy.stuns[0].url, "stun:custom.example.com:3478");
    }

    /// 未绑定用户但持有合法 Peer 签名的节点，不能自报 vip_user 提权。
    #[tokio::test]
    async fn unbound_signed_peer_cannot_self_declare_vip() {
        let state = AppState::test().await;
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "ghost".parse().expect("header"));
        headers.insert(
            common::peer_auth::SIGNATURE_HEADER,
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "ghost")
                .expect("签名")
                .parse()
                .expect("header"),
        );
        headers.insert("X-User-Type", "vip_user".parse().expect("header"));
        let Json(policy) = get_policy(State(state), headers).await;
        assert_eq!(
            policy.max_connections, 100,
            "未绑定节点必须按 no_user 限额，不能自报 VIP"
        );
    }

    /// 端口自检必须要求可信 Peer 身份：没有签名头一律 403。
    #[tokio::test]
    async fn server_port_check_requires_signed_peer_identity() {
        let state = AppState::test().await;
        let (status, Json(response)) = server_port_check(
            State(state),
            HeaderMap::new(),
            Json(PortCheckRequest {
                ports: vec![80],
                proto: "tcp".to_owned(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!response.success);
        assert!(
            response.message.contains("X-Peer-Id"),
            "{}",
            response.message
        );
    }

    /// 只有登记过的 Server 节点才能让控制面向它的地址回探。
    #[tokio::test]
    async fn server_port_check_rejects_ordinary_peers() {
        let state = AppState::test().await;
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "ordinary".parse().expect("header"));
        headers.insert(
            common::peer_auth::SIGNATURE_HEADER,
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "ordinary")
                .expect("签名")
                .parse()
                .expect("header"),
        );
        let (status, Json(response)) = server_port_check(
            State(state),
            headers,
            Json(PortCheckRequest {
                ports: vec![80],
                proto: "tcp".to_owned(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!response.success);
        assert!(
            response.message.contains("Server 节点"),
            "{}",
            response.message
        );
    }

    /// 已登记 Server 节点：控制面回探本机监听端口应可达，未监听端口不可达。
    #[tokio::test]
    async fn server_port_check_probes_registered_address() {
        let state = AppState::test().await;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("监听");
        let open_port = listener.local_addr().expect("地址").port();
        // 先借系统分配一个空闲端口，再立即释放，作为“未监听”样本。
        let probe = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("临时监听");
        let closed_port = probe.local_addr().expect("临时地址").port();
        drop(probe);
        state
            .db
            .upsert_server_node(
                "srv-1",
                &ServerNodeInfo {
                    addr4: "127.0.0.1".to_owned(),
                    addr6: String::new(),
                    domain: String::new(),
                    port_range_begin: Some(open_port),
                    port_range_end: Some(open_port),
                },
                "system_server",
                1,
            )
            .await
            .expect("登记 Server 节点");
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "srv-1".parse().expect("header"));
        headers.insert(
            common::peer_auth::SIGNATURE_HEADER,
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "srv-1")
                .expect("签名")
                .parse()
                .expect("header"),
        );
        let (status, Json(response)) = server_port_check(
            State(state),
            headers,
            Json(PortCheckRequest {
                ports: vec![open_port, closed_port],
                proto: "tcp".to_owned(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success, "{}", response.message);
        let open = response
            .results
            .iter()
            .find(|entry| entry.port == open_port)
            .expect("应包含监听端口");
        assert!(open.reachable, "本机监听端口应可达: {}", open.error);
        let closed = response
            .results
            .iter()
            .find(|entry| entry.port == closed_port)
            .expect("应包含未监听端口");
        assert!(!closed.reachable, "未监听端口不应可达");
        drop(listener);
    }

    /// 需求 #5：非 VIP 只读系统默认品牌；VIP 保存后可读到自己的品牌。
    #[tokio::test]
    async fn branding_is_editable_only_for_vip() {
        let state = AppState::test().await;
        state
            .db
            .create_user("free1", "", "", storage::ROLE_FREE, 0, "tk-free", "", 1)
            .await
            .expect("建号");
        let (free_branding, free_editable, free_custom) =
            branding_for_account(&state, "free1").await;
        assert!(!free_editable, "非 VIP 不可编辑品牌");
        assert!(!free_custom);
        assert!(!free_branding.name.is_empty(), "非 VIP 仍拿到系统默认品牌");

        state
            .db
            .create_user("vip1", "", "", storage::ROLE_VIP, 1, "tk-vip", "", 1)
            .await
            .expect("建号");
        state
            .db
            .set_user_vip_expiry("vip1", unix_now() + 86_400)
            .await
            .expect("有效期");
        state
            .db
            .save_user_branding("vip1", "MyBrand", "a@b.com", "400", "text", "", 1)
            .await
            .expect("保存品牌");
        let (vip_branding, vip_editable, vip_custom) = branding_for_account(&state, "vip1").await;
        assert!(vip_editable && vip_custom);
        assert_eq!(vip_branding.name, "MyBrand");
    }

    /// 需求 #3/#6：创建用户可设登录口令与 VIP 有效期，口令可校验。
    #[tokio::test]
    async fn create_user_stores_password_and_vip_expiry() {
        let state = AppState::test().await;
        let (status, Json(response)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                account: "newvip".into(),
                email: "new@example.com".into(),
                phone: String::new(),
                role: storage::ROLE_VIP.into(),
                vip_level: 1,
                token: String::new(),
                password: "secret1".into(),
                vip_days: 7,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success, "{}", response.message);
        assert!(response.user.vip_expires_at > unix_now());
        let hash = state
            .db
            .password_hash_of("newvip")
            .await
            .expect("查询")
            .expect("口令");
        assert!(
            storage::verify_password("secret1", &hash),
            "新用户必须能登录"
        );
        assert!(!storage::verify_password("wrong", &hash));
    }

    #[test]
    fn internal_urls_default_to_configured_ports() {
        // 默认基地址 8081（Signal Server），且尾部斜杠被规整掉。
        assert_eq!(
            signal_disconnect_url("http://127.0.0.1:8081"),
            "http://127.0.0.1:8081/api/v1/internal/disconnect"
        );
        assert_eq!(
            signal_disconnect_url("http://127.0.0.1:9999/"),
            "http://127.0.0.1:9999/api/v1/internal/disconnect"
        );
    }

    /// 起一个空路由的桩 Signal Server，返回它的基地址。
    async fn stub_signal() -> String {
        stub_base(axum::Router::new()).await
    }

    /// 起一个只提供在线表接口的桩 Signal Server。
    async fn stub_signal_with_peers(peers: Vec<PeerStateEvent>) -> String {
        use axum::{routing::get, Router};
        let app = Router::new().route(
            "/api/v1/internal/peers",
            get(move || {
                let peers = peers.clone();
                async move { axum::Json(peers) }
            }),
        );
        stub_base(app).await
    }

    /// 调用返回 `Response` 的 handler 并解析 JSON（限流改造后的 lookup 系列用）。
    async fn parse_json<T: serde::de::DeserializeOwned>(
        response: axum::response::Response,
    ) -> (StatusCode, T) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("读取响应体");
        match serde_json::from_slice(&bytes) {
            Ok(value) => (status, value),
            Err(error) => panic!(
                "解析响应失败（status={status}）: {error}; body={}",
                String::from_utf8_lossy(&bytes)
            ),
        }
    }

    async fn stub_base(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("绑定桩端口失败");
        let addr = listener.local_addr().expect("读取桩地址失败");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn event(peer_id: &str, remote_ip: &str, connected_at: i64) -> PeerStateEvent {
        PeerStateEvent {
            peer_id: peer_id.into(),
            remote_ip: remote_ip.into(),
            is_online: true,
            connected_at: connected_at.max(0) as u64,
            signal_id: String::new(),
        }
    }

    /// 拆库后的核心契约：在线表**拉回来**、本地状态**推下去**，一次都不少。
    #[tokio::test]
    async fn align_pulls_online_peers() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();
        // 本地还停在"在线"、但 Signal 快照里没有的节点（期间掉线没上报）。
        state
            .online
            .insert("ghost-a".into(), event("ghost-a", "10.0.0.1", now - 3600));

        let base = stub_signal_with_peers(vec![event("fresh-a", "10.0.0.2", now)]).await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        align_once(&state)
            .await
            .unwrap_or_else(|error| panic!("对齐应成功: {error}"));

        let fresh = state.online.get("fresh-a").expect("拉回的在线节点应入库");
        assert!(fresh.is_online);
        assert_eq!(fresh.remote_ip, "10.0.0.2");
        drop(fresh);

        let ghost = state.online.get("ghost-a").expect("离线记录应保留");
        assert!(!ghost.is_online, "快照里没有的旧在线节点应标成离线");
        drop(ghost);

        let records = state.db.list_peers().await?;
        let ghost = records
            .iter()
            .find(|record| record.peer_id == "ghost-a")
            .expect("落盘离线状态");
        assert!(!ghost.is_online, "对齐结果必须落盘，否则下次重启又错");
        Ok(())
    }

    /// 宽限窗口：刚连上的节点不能因为快照还没包含它就被误标离线。
    #[tokio::test]
    async fn align_keeps_recently_connected_peers_online() -> anyhow::Result<()> {
        let state = AppState::test().await;
        state
            .online
            .insert("newbie".into(), event("newbie", "10.0.0.3", unix_now()));

        let base = stub_signal_with_peers(Vec::new()).await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        align_once(&state)
            .await
            .unwrap_or_else(|error| panic!("对齐应成功: {error}"));

        let newbie = state.online.get("newbie").expect("节点仍在");
        assert!(
            newbie.is_online,
            "5s 宽限内的节点可能只是事件还没到，不能抢先标离线"
        );
        Ok(())
    }

    /// 对齐必须从所有配置的 Signal 拉取并合并快照；单个节点不可达时忽略，
    #[tokio::test]
    async fn align_merges_all_signal_nodes_and_ignores_unreachable() -> anyhow::Result<()> {
        let now = unix_now();
        let base_a = stub_signal_with_peers(vec![event("peer-a", "10.0.0.11", now)]).await;
        let base_b = stub_signal_with_peers(vec![event("peer-b", "10.0.0.12", now)]).await;
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from(&format!(
            "sig-a={base_a},sig-b={base_b},sig-dead=http://127.0.0.1:9"
        )));

        align_once(&state)
            .await
            .expect("至少一个 Signal 可达就应成功");

        assert!(state.online.get("peer-a").expect("peer-a 应合并").is_online);
        assert!(state.online.get("peer-b").expect("peer-b 应合并").is_online);
        Ok(())
    }

    /// Signal 不可达时必须返回 Err，让外层继续退避重试而不是当作对齐完成。
    #[tokio::test]
    async fn align_fails_closed_when_signal_unreachable() {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=http://127.0.0.1:9"));

        let result = align_once(&state).await;
        assert!(result.is_err(), "拉不到快照就不能算对齐完成");
    }

    #[tokio::test]
    async fn disconnect_unknown_peer_returns_404() {
        // 未知节点不应触发对 Signal 的跨进程调用，直接 404。
        let state = AppState::test().await;

        let (status, Json(response)) = disconnect_peer(
            State(state.clone()),
            Json(DisconnectRequest {
                peer_id: "ghost".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!response.success);

        // 已知节点才会去调 Signal；Signal 不可达时应返回 502 而非误报成功，
        let _ = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "node-a".into(),
                remote_ip: "10.0.0.7".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: String::new(),
            }),
        )
        .await;
        let (status, Json(response)) = disconnect_peer(
            State(state.clone()),
            Json(DisconnectRequest {
                peer_id: "node-a".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "Signal 不可达应报 502");
        assert!(!response.success);
        let Json(peers) = get_peers(State(state)).await;
        let node = peers
            .iter()
            .find(|peer| peer.peer_id == "node-a")
            .expect("节点仍在列表中");
        assert_eq!(node.status, "Online", "Signal 不可达时不能误标记为离线");
    }

    #[tokio::test]
    async fn disconnect_succeeds_against_stub_signal() {
        let state = AppState::test().await;
        // 空路由桩没有挂 disconnect 接口，所以会拿到 404 → 转成 502。
        let base = stub_signal().await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        let _ = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "node-a".into(),
                remote_ip: "10.0.0.7".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: "sig-1".into(),
            }),
        )
        .await;
        let (status, Json(response)) = disconnect_peer(
            State(state.clone()),
            Json(DisconnectRequest {
                peer_id: "node-a".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(!response.success);
    }

    /// 命令通道的服务器侧契约：投递成功后按 `request_id` 回填执行结果；
    #[tokio::test]
    async fn command_peer_roundtrip_via_result_fill() {
        use axum::{routing::post, Router};
        let captured = Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
        let recorded = Arc::clone(&captured);
        let app = Router::new().route(
            "/api/v1/internal/peer_command",
            post(move |Json(body): Json<serde_json::Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    *recorded.lock().expect("锁毒化") = body;
                    axum::Json(serde_json::json!({"success": true}))
                }
            }),
        );
        let state = AppState::test().await;
        let base = stub_base(app).await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        state.online.insert(
            "edge-a".into(),
            PeerStateEvent {
                peer_id: "edge-a".into(),
                remote_ip: "10.0.0.8".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: "sig-1".into(),
            },
        );

        let handler_state = State(state.clone());
        let task = tokio::spawn(async move {
            command_peer(
                handler_state,
                Json(PeerCommandRequest {
                    peer_id: "edge-a".into(),
                    command: "blacklist_list".into(),
                    args: Vec::new(),
                }),
            )
            .await
        });

        // 等桩收到投递，取出 request_id 后模拟 Signal 回填结果。
        let request_id = loop {
            let body = captured.lock().expect("锁毒化").clone();
            if let Some(id) = body.get("request_id").and_then(|value| value.as_str()) {
                break id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        // 未知 request_id 的回填：404，且不干扰上面的 pending。
        let (status, _) = peer_command_result(
            State(state.clone()),
            Json(PeerCommandResultBody {
                request_id: "cmd-does-not-exist".into(),
                success: true,
                result: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, _) = peer_command_result(
            State(state.clone()),
            Json(PeerCommandResultBody {
                request_id,
                success: true,
                result: "本地黑名单为空".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, response) = task.await.expect("命令任务崩溃");
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert_eq!(response.result, "本地黑名单为空");
    }

    #[tokio::test]
    async fn command_peer_offline_maps_to_404_and_clears_pending() {
        let state = AppState::test().await;

        let (status, response) = command_peer(
            State(state.clone()),
            Json(PeerCommandRequest {
                peer_id: "ghost".into(),
                command: "blacklist_list".into(),
                args: Vec::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "Peer 不在线应如实透传 404");
        assert!(!response.success);
        assert!(
            state.pending_commands.is_empty(),
            "失败的命令不得遗留 pending"
        );
    }

    /// 等待超时：pending 被清理，返回 504，之后到达的结果只能被拒收。
    #[tokio::test]
    async fn command_peer_timeout_cleans_pending() {
        use axum::{routing::post, Router};
        let captured = Arc::new(std::sync::Mutex::new(serde_json::Value::Null));
        let recorded = Arc::clone(&captured);
        let app = Router::new().route(
            "/api/v1/internal/peer_command",
            post(move |Json(body): Json<serde_json::Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    *recorded.lock().expect("锁毒化") = body;
                    axum::Json(serde_json::json!({"success": true}))
                }
            }),
        );
        let state = AppState::test().await;
        let base = stub_base(app).await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        state.online.insert(
            "edge-a".into(),
            PeerStateEvent {
                peer_id: "edge-a".into(),
                remote_ip: "10.0.0.8".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: "sig-1".into(),
            },
        );

        let handler_state = state.clone();
        let task = tokio::spawn(async move {
            // 注入 300ms 的短超时，避免测试真等 10s。
            command_peer_with_timeout(
                handler_state,
                PeerCommandRequest {
                    peer_id: "edge-a".into(),
                    command: "blacklist_list".into(),
                    args: Vec::new(),
                },
                Duration::from_millis(300),
            )
            .await
        });

        let request_id = loop {
            let body = captured.lock().expect("锁毒化").clone();
            if let Some(id) = body.get("request_id").and_then(|value| value.as_str()) {
                break id.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        // 超时到达：命令侧拿到 504 并清理 pending。
        let (status, response) = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("命令任务未在限时内结束")
            .expect("命令任务崩溃");
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "结果未回填应超时");
        assert!(!response.success);
        assert!(
            state.pending_commands.is_empty(),
            "超时后 pending 必须被清理"
        );

        // 迟到的结果回填被拒收（404），不会凭空造出一条应答。
        let (status, _) = peer_command_result(
            State(state),
            Json(PeerCommandResultBody {
                request_id,
                success: true,
                result: "迟到了".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn peer_event_marks_signal_nodes_online_and_offline() {
        let state = AppState::test().await;

        // Signal 注册：新增一条节点，状态为 Online。
        let (status, Json(response)) = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "node-a".into(),
                remote_ip: "10.0.0.7".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);

        let Json(peers) = get_peers(State(state.clone())).await;
        let node = peers
            .iter()
            .find(|peer| peer.peer_id == "node-a")
            .expect("上线事件应让节点出现在 /api/v1/peers 中");
        assert_eq!(node.status, "Online");
        assert_eq!(node.public_address, "10.0.0.7");
        // Signal 不下发业务字段，取默认值。
        assert_eq!(node.user_type, "no_user");

        // Signal 断开：节点保留，但状态翻成 Offline。
        let (_, Json(response)) = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "node-a".into(),
                remote_ip: "10.0.0.7".into(),
                is_online: false,
                connected_at: 1_700_000_000,
                signal_id: String::new(),
            }),
        )
        .await;
        assert!(response.success);

        let Json(peers) = get_peers(State(state.clone())).await;
        let node = peers
            .iter()
            .find(|peer| peer.peer_id == "node-a")
            .expect("下线后节点仍应保留以便展示最后状态");
        assert_eq!(node.status, "Offline");

        // 上报是幂等的：同一 peer_id 的新事件覆盖旧状态。
        let (status, _) = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "node-a".into(),
                remote_ip: "10.0.0.8".into(),
                is_online: true,
                connected_at: 1_700_000_200,
                signal_id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let Json(peers) = get_peers(State(state)).await;
        assert_eq!(
            peers.iter().filter(|peer| peer.peer_id == "node-a").count(),
            1,
            "同一 peer_id 的重复上报不应产生重复条目"
        );
        let node = peers
            .iter()
            .find(|peer| peer.peer_id == "node-a")
            .expect("覆盖后节点仍在列表中");
        assert_eq!(node.status, "Online");
        assert_eq!(node.public_address, "10.0.0.8");
    }

    /// 每个用例独立的临时库文件，避免并行用例互相覆盖。
    fn temp_db_path(tag: &str) -> String {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        std::env::temp_dir()
            .join(format!(
                "taromesh-web-{}-{tag}-{unique}.db",
                std::process::id()
            ))
            .to_string_lossy()
            .into_owned()
    }

    /// 带 `X-User-Type` 的请求头，`get_policy` 用它区分套餐。
    fn policy_headers(user_type: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("X-User-Type", user_type.parse().expect("合法 header 值"));
        headers
    }

    // ---------- 登录与 RBAC ----------

    /// 起一个与 `main()` 同构的路由：登录/会话在外，管理面挂 `require_admin`。
    async fn protected_router(state: AppState) -> String {
        let protected = Router::new()
            .route("/api/v1/peers", get(get_peers))
            .route("/api/v1/users", get(get_users))
            .route("/api/v1/peers/command", post(command_peer))
            // 策略写入也属管理面。
            .route("/api/v1/policy", post(save_policy).put(save_policy))
            // layer 作用于本Router 上**全部**路由（merge 进来的也在内）。
            .layer(middleware::from_fn_with_state(state.clone(), require_admin));
        let app = Router::new()
            .route("/api/v1/auth/login", post(auth_login))
            .route("/api/v1/auth/me", get(auth_me))
            // 策略读取公开（Peer 面只带 X-User-Type 经 Signal 中转拉取）：
            .route("/api/v1/policy", get(get_policy))
            .merge(protected)
            .with_state(state);
        stub_base(app).await
    }

    /// 登录并取回票据；口令错误时返回 401。
    async fn login(base: &str, username: &str, password: &str) -> (u16, serde_json::Value) {
        let response = reqwest::Client::new()
            .post(format!("{base}/api/v1/auth/login"))
            .json(&serde_json::json!({ "username": username, "password": password }))
            .send()
            .await
            .expect("登录请求");
        let status = response.status().as_u16();
        let body = response.json().await.unwrap_or(serde_json::Value::Null);
        (status, body)
    }

    /// 测试访问底层连接池（仅用于直接写库的场景，如角色降级）。
    fn pool_of(state: &AppState) -> &sqlx::AnyPool {
        state.db.pool()
    }

    /// 带票据的请求头。
    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("合法 header 值"),
        );
        headers
    }

    // ---------- 内部 API 鉴权 ----------

    /// 内部 API（/api/v1/internal/*）必须带正确的 X-Internal-Token：
    #[tokio::test]
    async fn internal_routes_require_shared_secret() {
        let state = AppState::test().await;
        let app = Router::new()
            .route("/api/v1/internal/peer_status", post(internal_peer_status))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                require_internal_token,
            ))
            .with_state(state);
        let base = stub_base(app).await;
        let client = reqwest::Client::new();
        let body = serde_json::json!({ "peer_ids": [] });

        let missing = client
            .post(format!("{base}/api/v1/internal/peer_status"))
            .json(&body)
            .send()
            .await
            .expect("请求");
        assert_eq!(
            missing.status().as_u16(),
            StatusCode::UNAUTHORIZED.as_u16(),
            "缺少 X-Internal-Token 必须 401"
        );

        let wrong = client
            .post(format!("{base}/api/v1/internal/peer_status"))
            .header(common::internal_token::TOKEN_HEADER, "not-the-token")
            .json(&body)
            .send()
            .await
            .expect("请求");
        assert_eq!(
            wrong.status().as_u16(),
            StatusCode::UNAUTHORIZED.as_u16(),
            "错误密钥必须 401"
        );

        let ok = client
            .post(format!("{base}/api/v1/internal/peer_status"))
            .header(common::internal_token::TOKEN_HEADER, TEST_INTERNAL_TOKEN)
            .json(&body)
            .send()
            .await
            .expect("请求");
        assert_eq!(
            ok.status().as_u16(),
            StatusCode::OK.as_u16(),
            "正确密钥应放行"
        );
    }

    /// 初始管理员口令：没配置就随机（绝不回落到 admin）。
    #[test]
    fn initial_admin_password_randomizes_when_unset() {
        let (random, from_env) = initial_admin_password(None);
        assert!(!from_env);
        assert_eq!(random.len(), 32, "随机口令应足够长");
        assert!(random.chars().all(|c| c.is_ascii_hexdigit()));
        let (blank, from_env) = initial_admin_password(Some("   "));
        assert!(!from_env, "空白配置等于没配");
        assert_ne!(random, blank, "每次生成都必须是新值");

        let (explicit, from_env) = initial_admin_password(Some("  s3cret  "));
        assert!(from_env);
        assert_eq!(explicit, "s3cret", "显式配置应去空白后采用");
    }

    /// 登录闭环：`admin/admin` 能签发票据，`auth/me` 能认回来。
    #[tokio::test]
    async fn audit_ingest_accepts_only_bound_peers_and_writes_rows() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let hash = storage::hash_password("audit-password")?;
        state
            .db
            .create_user(
                "audit_user",
                "",
                "",
                storage::ROLE_FREE,
                0,
                "audit-token",
                &hash,
                unix_now(),
            )
            .await?;
        state
            .db
            .upsert_binding("peer_audit", "audit_user", unix_now())
            .await?;
        let app = Router::new()
            .route("/api/v1/audit/ingest", post(audit::ingest))
            .with_state(state.clone());
        let base = stub_base(app).await;

        let payload = serde_json::json!({
            "token": "audit-token",
            "peer_id": "peer_audit",
            "events": [{
                "timestamp": unix_now(),
                "event_category": "service",
                "action": "access.connected",
                "target": "svc-1",
                "status": "success",
                "details": { "port": 19090 }
            }]
        });
        let audit_signature =
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "peer_audit").expect("签发");
        let response = reqwest::Client::new()
            .post(format!("{base}/api/v1/audit/ingest"))
            .header("X-Peer-Id", "peer_audit")
            .header(
                common::peer_auth::SIGNATURE_HEADER,
                audit_signature.as_str(),
            )
            .json(&payload)
            .send()
            .await?;
        assert_eq!(response.status().as_u16(), 200);
        // 没有签名 = 直连伪造设备身份，必须拒绝。
        let spoofed = reqwest::Client::new()
            .post(format!("{base}/api/v1/audit/ingest"))
            .header("X-Peer-Id", "peer_audit")
            .json(&payload)
            .send()
            .await?;
        assert_eq!(
            spoofed.status().as_u16(),
            400,
            "缺 X-Peer-Signature 的直连请求必须被拒"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (items, total) = state
            .db
            .query_audit_logs(&shared_control::models::AuditLogFilter::default(), 10, 0)
            .await?;
        assert_eq!(total, 1);
        assert_eq!(items[0].actor_id, "peer_audit");
        assert_eq!(items[0].details["account"], "audit_user");

        let unbound_signature =
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, "peer_unbound").expect("签发");
        let rejected = reqwest::Client::new()
            .post(format!("{base}/api/v1/audit/ingest"))
            .header("X-Peer-Id", "peer_unbound")
            .header(common::peer_auth::SIGNATURE_HEADER, unbound_signature)
            .json(&serde_json::json!({
                "token": "audit-token",
                "events": []
            }))
            .send()
            .await?;
        assert_eq!(rejected.status().as_u16(), 403);
        let bad_token = reqwest::Client::new()
            .post(format!("{base}/api/v1/audit/ingest"))
            .header("X-Peer-Id", "peer_audit")
            .header(
                common::peer_auth::SIGNATURE_HEADER,
                audit_signature.as_str(),
            )
            .json(&serde_json::json!({
                "token": "not-the-token",
                "events": []
            }))
            .send()
            .await?;
        assert_eq!(bad_token.status().as_u16(), 401);
        Ok(())
    }

    #[tokio::test]
    async fn login_with_default_admin_returns_usable_session() {
        let state = AppState::test().await;
        state
            .db
            .seed_default_admin("admin", now_secs())
            .await
            .expect("播种");
        let base = protected_router(state.clone()).await;

        let (status, body) = login(&base, "admin", "admin").await;
        assert_eq!(
            status,
            StatusCode::OK.as_u16(),
            "admin/admin 应登录成功: {body}"
        );
        let token = body["token"].as_str().expect("应返回 token").to_owned();
        assert_eq!(body["username"], "admin");
        assert_eq!(body["role"], storage::ROLE_ADMIN);

        // 票据可用于访问受保护接口。
        let response = reqwest::Client::new()
            .get(format!("{base}/api/v1/peers"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("读取节点列表");
        assert_eq!(response.status().as_u16(), StatusCode::OK.as_u16());

        // auth/me 能把身份认回来。
        let (status, Json(me)) = auth_me(State(state.clone()), bearer(&token)).await;
        assert_eq!(status, StatusCode::OK.as_u16());
        assert_eq!(me["username"], "admin");
        assert_eq!(me["role"], storage::ROLE_ADMIN);
    }

    /// 口令错误、账号不存在都必须回 401 且文案一致（不可枚举账号）。
    #[tokio::test]
    async fn login_rejects_wrong_password_and_unknown_account() {
        let state = AppState::test().await;
        state
            .db
            .seed_default_admin("admin", now_secs())
            .await
            .expect("播种");
        let base = protected_router(state).await;

        let (status, wrong_password) = login(&base, "admin", "not-admin").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
        let (status, unknown_account) = login(&base, "ghost", "whatever").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
        assert_eq!(
            wrong_password["message"], unknown_account["message"],
            "两种失败必须回同一句文案，否则就是账号枚举接口"
        );

        // 空口令也拒。
        let (status, _) = login(&base, "admin", "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
    }

    /// 连续 5 次失败后锁定 5 分钟；锁定期间即使口令正确也返回 429。
    #[tokio::test]
    async fn login_locks_after_five_failures() {
        let state = AppState::test().await;
        state
            .db
            .seed_default_admin("admin", now_secs())
            .await
            .expect("播种");
        let base = protected_router(state).await;

        for _ in 0..5 {
            let (status, _) = login(&base, "admin", "not-admin").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED.as_u16());
        }
        let (status, body) = login(&base, "admin", "admin").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS.as_u16());
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("分钟") || message.contains("minutes"),
            "应提示等待时间: {body}"
        );
    }

    #[test]
    fn login_limiter_success_resets_failures() {
        let limiter = LoginLimiter::default();
        let now = unix_now();
        for _ in 0..4 {
            limiter.record_failure("alice", now);
        }
        limiter.record_success("alice");
        assert!(limiter.locked_for("alice", now).is_none());
        for _ in 0..4 {
            limiter.record_failure("alice", now);
        }
        assert!(
            limiter.locked_for("alice", now).is_none(),
            "成功后的新计数应从 1 开始，4 次不应锁定"
        );
        limiter.record_failure("alice", now);
        assert!(limiter.locked_for("alice", now).is_some());
    }

    /// 无票据 / 伪造票据 → 401；票据有效但角色非 admin 的写操作 → 403。
    #[tokio::test]
    async fn rbac_gates_writes_by_role() {
        let state = AppState::test().await;
        state
            .db
            .seed_default_admin("admin", now_secs())
            .await
            .expect("播种");
        state
            .db
            .create_user("viewer", "", "", storage::ROLE_FREE, 0, "", "", 1)
            .await
            .expect("建号");
        // 给普通用户一个口令，让他能登录（拿到合法票据、只是角色不够）。
        sqlx::query("UPDATE users SET password_hash = $1 WHERE account = 'viewer'")
            .bind(storage::hash_password("viewer-pw").expect("哈希"))
            .execute(pool_of(&state))
            .await
            .expect("写口令哈希");

        let base = protected_router(state.clone()).await;
        let client = reqwest::Client::new();

        // 策略读取必须保持公开：客户端只带 X-User-Type 经 Signal 中转拉取，
        let public_read = client
            .get(format!("{base}/api/v1/policy"))
            .send()
            .await
            .expect("读");
        assert_eq!(
            public_read.status().as_u16(),
            StatusCode::OK.as_u16(),
            "GET /api/v1/policy 是 Peer 面读路径，必须免鉴权"
        );

        // 1) 无票据读/写都被拒（策略 GET 除外，那是公开读）。
        let anon_get = client
            .get(format!("{base}/api/v1/peers"))
            .send()
            .await
            .expect("读");
        assert_eq!(
            anon_get.status().as_u16(),
            StatusCode::UNAUTHORIZED.as_u16(),
            "无票据必须 401"
        );
        let anon_post = client
            .post(format!("{base}/api/v1/policy"))
            .json(&serde_json::json!({ "user_type": "no_user", "max_connections": 10, "max_publish_ports": 4, "rate_limit_kbps": null }))
            .send()
            .await
            .expect("写");
        assert_eq!(
            anon_post.status().as_u16(),
            StatusCode::UNAUTHORIZED.as_u16(),
            "无票据写必须 401"
        );

        // 2) 伪造票据 → 401。
        let forged = client
            .get(format!("{base}/api/v1/peers"))
            .header("Authorization", "Bearer forged.token")
            .send()
            .await
            .expect("读");
        assert_eq!(
            forged.status().as_u16(),
            StatusCode::UNAUTHORIZED.as_u16(),
            "伪造票据必须 401"
        );

        // 3) 普通用户：管理面读、写都 403（不再有"登录即可读全局节点表"）。
        let (status, body) = login(&base, "viewer", "viewer-pw").await;
        assert_eq!(status, StatusCode::OK.as_u16(), "普通用户应能登录: {body}");
        let viewer_token = body["token"].as_str().expect("token").to_owned();

        let viewer_get = client
            .get(format!("{base}/api/v1/peers"))
            .header("Authorization", format!("Bearer {viewer_token}"))
            .send()
            .await
            .expect("读");
        assert_eq!(
            viewer_get.status().as_u16(),
            StatusCode::FORBIDDEN.as_u16(),
            "普通用户读全局节点表必须 403（越权读）"
        );
        let viewer_users = client
            .get(format!("{base}/api/v1/users"))
            .header("Authorization", format!("Bearer {viewer_token}"))
            .send()
            .await
            .expect("读");
        assert_eq!(
            viewer_users.status().as_u16(),
            StatusCode::FORBIDDEN.as_u16(),
            "普通用户读用户列表必须 403（含邮箱/手机号等 PII）"
        );

        let viewer_post = client
            .post(format!("{base}/api/v1/policy"))
            .header("Authorization", format!("Bearer {viewer_token}"))
            .json(&serde_json::json!({ "user_type": "no_user", "max_connections": 10, "max_publish_ports": 4, "rate_limit_kbps": null }))
            .send()
            .await
            .expect("写");
        assert_eq!(
            viewer_post.status().as_u16(),
            StatusCode::FORBIDDEN.as_u16(),
            "普通用户写操作必须 403"
        );

        // 4) 管理员：读写都放行。
        let (status, body) = login(&base, "admin", "admin").await;
        assert_eq!(status, StatusCode::OK.as_u16());
        let admin_token = body["token"].as_str().expect("token").to_owned();
        let admin_post = client
            .post(format!("{base}/api/v1/policy"))
            .header("Authorization", format!("Bearer {admin_token}"))
            .json(&serde_json::json!({ "user_type": "no_user", "max_connections": 10, "max_publish_ports": 4, "rate_limit_kbps": null }))
            .send()
            .await
            .expect("写");
        assert_eq!(
            admin_post.status().as_u16(),
            StatusCode::OK.as_u16(),
            "管理员应可写"
        );
        let admin_read = client
            .get(format!("{base}/api/v1/users"))
            .header("Authorization", format!("Bearer {admin_token}"))
            .send()
            .await
            .expect("读");
        assert_eq!(
            admin_read.status().as_u16(),
            StatusCode::OK.as_u16(),
            "管理员应可读用户列表"
        );
    }

    /// 票据里的角色不是权限真源：库里降级后必须立刻失去写权限。
    #[tokio::test]
    async fn role_demotion_takes_effect_without_relogin() {
        let state = AppState::test().await;
        state
            .db
            .seed_default_admin("admin", now_secs())
            .await
            .expect("播种");
        let base = protected_router(state.clone()).await;
        let client = reqwest::Client::new();

        let (status, body) = login(&base, "admin", "admin").await;
        assert_eq!(status, StatusCode::OK.as_u16());
        let token = body["token"].as_str().expect("token").to_owned();
        let auth = format!("Bearer {token}");

        // 管理员此刻可写。
        let before = client
            .post(format!("{base}/api/v1/policy"))
            .header("Authorization", &auth)
            .json(&serde_json::json!({ "user_type": "no_user", "max_connections": 10, "max_publish_ports": 4, "rate_limit_kbps": null }))
            .send()
            .await
            .expect("写");
        assert_eq!(before.status().as_u16(), StatusCode::OK.as_u16());

        // 库里把 admin 降级为普通角色，但票据本身仍然"没过期"。
        sqlx::query("UPDATE users SET role = $1 WHERE account = 'admin'")
            .bind(storage::ROLE_FREE)
            .execute(pool_of(&state))
            .await
            .expect("降级");

        let after = client
            .post(format!("{base}/api/v1/policy"))
            .header("Authorization", &auth)
            .json(&serde_json::json!({ "user_type": "no_user", "max_connections": 10, "max_publish_ports": 4, "rate_limit_kbps": null }))
            .send()
            .await
            .expect("写");
        assert_eq!(
            after.status().as_u16(),
            StatusCode::FORBIDDEN.as_u16(),
            "降级后必须立刻失去写权限，不能等票据过期"
        );
    }

    /// 只有口令、没有 token 的账号不能通过口令登录（token 绑定体系不受影响）。
    #[tokio::test]
    async fn token_only_account_cannot_login_by_password() {
        let state = AppState::test().await;
        state
            .db
            .create_user("peer_only", "", "", storage::ROLE_FREE, 0, "tk", "", 1)
            .await
            .expect("建号");
        let base = protected_router(state).await;

        let (status, _) = login(&base, "peer_only", "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // 口令留空也不该被"任何非空口令"匹配上。
        let (status, _) = login(&base, "peer_only", "tk").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// 重启（重新打开同一个库 + `AppState::new`）之后，
    #[tokio::test]
    async fn startup_restores_persisted_peers() -> anyhow::Result<()> {
        let path = temp_db_path("restore");
        {
            let db = Database::init(&path).await?;
            db.upsert_peer("live-peer", "10.0.0.9", true, 1_700_000_100)
                .await?;
        }

        // 重新打开同一个文件 = Web Server 重启。
        let state = AppState::new(
            Database::init(&path).await?,
            common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
        )
        .await?;

        let Json(peers) = get_peers(State(state)).await;
        let live = peers
            .iter()
            .find(|peer| peer.peer_id == "live-peer")
            .expect("节点信息应从数据库恢复");
        assert_eq!(live.public_address, "10.0.0.9");
        assert_eq!(live.status, "Online", "恢复出来的在线状态应与落盘一致");

        std::fs::remove_file(&path).ok();
        Ok(())
    }

    /// 节点上下线都要写进 `peers_meta`，且是覆盖而不是追加。
    #[tokio::test]
    async fn peer_event_persists_peers_meta() -> anyhow::Result<()> {
        let state = AppState::test().await;

        let _ = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "persist-a".into(),
                remote_ip: "10.0.0.30".into(),
                is_online: true,
                connected_at: 1_700_000_100,
                signal_id: String::new(),
            }),
        )
        .await;
        let records = state.db.list_peers().await?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].peer_id, "persist-a");
        assert_eq!(records[0].remote_ip, "10.0.0.30");
        assert!(records[0].is_online);

        let _ = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "persist-a".into(),
                remote_ip: "10.0.0.30".into(),
                is_online: false,
                connected_at: 1_700_000_200,
                signal_id: String::new(),
            }),
        )
        .await;
        let records = state.db.list_peers().await?;
        assert_eq!(records.len(), 1, "上下线必须覆盖同一行");
        assert!(!records[0].is_online);
        Ok(())
    }

    #[tokio::test]
    async fn peer_device_metadata_is_exposed_in_peer_snapshot() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let _ = peer_event(
            State(state.clone()),
            Json(PeerStateEvent {
                peer_id: "device-peer".into(),
                remote_ip: "203.0.113.20".into(),
                is_online: true,
                connected_at: 1_700_000_300,
                signal_id: String::new(),
            }),
        )
        .await;
        let (status, Json(response)) = peer_device(
            State(state.clone()),
            Json(PeerDeviceRequest {
                peer_id: "device-peer".into(),
                device: common::ClientDeviceInfo {
                    app_version: "0.1.4".into(),
                    os_name: "Windows".into(),
                    os_version: "10.0.26100".into(),
                    mac_address: "AA:BB:CC:DD:EE:FF".into(),
                },
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        let Json(peers) = get_peers(State(state)).await;
        let peer = peers
            .iter()
            .find(|peer| peer.peer_id == "device-peer")
            .expect("节点应在快照中");
        assert_eq!(peer.public_address, "203.0.113.20");
        assert_eq!(peer.app_version, "0.1.4");
        assert_eq!(peer.os_name, "Windows");
        assert_eq!(peer.os_version, "10.0.26100");
        assert_eq!(peer.mac_address, "AA:BB:CC:DD:EE:FF");
        Ok(())
    }

    /// 用户策略的写入 → 落盘 → 读回全链路。
    #[tokio::test]
    async fn save_policy_persists_and_get_policy_reads_it_back() -> anyhow::Result<()> {
        let state = AppState::test().await;

        // 没保存过时仍走内置默认，行为与改造前一致。
        let Json(before) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(before.max_connections, 0, "VIP 默认不限连接数");

        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "vip_user".into(),
                max_connections: 42,
                max_publish_ports: 3,
                rate_limit_kbps: Some(768),
                relays: None,
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert_eq!(saved.policy.max_connections, 42);

        let Json(after) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(after.max_connections, 42, "保存后 GET 必须读到新值");
        assert_eq!(after.max_publish_ports, 3);
        assert_eq!(after.rate_limit_kbps, Some(768), "保存的限速值必须原样生效");
        assert!(
            after.relays.is_empty(),
            "出厂中继为空时，保存策略也不能凭空写回固定地址"
        );
        assert!(!after.stuns.is_empty(), "保存策略不应清空 STUN 列表");

        // 再存 None = 恢复不限速；必须落成 NULL，而不是 0（0 表示封禁）。
        let (status, _) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "vip_user".into(),
                max_connections: 42,
                max_publish_ports: 3,
                rate_limit_kbps: None,
                relays: None,
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let Json(after) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(after.rate_limit_kbps, None, "显式存 None 必须回到不限速");

        // 其它套餐不受影响，仍取内置默认。
        let Json(other) = get_policy(State(state), policy_headers("free_user")).await;
        assert_eq!(other.max_connections, 200);
        Ok(())
    }

    /// 中继/STUN 列表的接收 → 校验 → 持久化，以及非法输入的 400 拒绝。
    #[tokio::test]
    async fn save_policy_persists_custom_relays_and_stuns() -> anyhow::Result<()> {
        let state = AppState::test().await;

        // 自定义 relays + stuns：校验通过、去空白后原样落盘。
        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "vip_user".into(),
                max_connections: 42,
                max_publish_ports: 3,
                rate_limit_kbps: None,
                relays: Some(vec![
                    RelayServer {
                        // 前后空白应被清洗掉再落盘。
                        url: " turn:turn.example.com:3478?transport=udp ".into(),
                        username: " alice ".into(),
                        credential: " secret ".into(),
                    },
                    RelayServer {
                        url: "turns:turn.example.com:443?transport=tcp".into(),
                        username: String::new(),
                        credential: String::new(),
                    },
                ]),
                stuns: Some(vec![
                    StunServer {
                        url: "stun:s1.example.com:3478".into(),
                    },
                    StunServer {
                        url: "stun:s2.example.com:19302".into(),
                    },
                ]),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);

        let Json(after) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(
            after.relays,
            vec![
                RelayServer {
                    url: "turn:turn.example.com:3478?transport=udp".into(),
                    username: "alice".into(),
                    credential: "secret".into(),
                },
                RelayServer {
                    url: "turns:turn.example.com:443?transport=tcp".into(),
                    username: String::new(),
                    credential: String::new(),
                },
            ],
            "自定义中继列表应去空白并原样读回"
        );
        assert_eq!(after.stuns.len(), 2, "自定义 STUN 列表应持久化");
        assert_eq!(after.stuns[0].url, "stun:s1.example.com:3478");

        // 非法 scheme：400 且不落盘（GET 仍是上次保存的好值）。
        let (status, Json(rejected)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "vip_user".into(),
                max_connections: 1,
                max_publish_ports: 1,
                rate_limit_kbps: None,
                relays: Some(vec![RelayServer {
                    url: "http://not-a-turn.example".into(),
                    username: String::new(),
                    credential: String::new(),
                }]),
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!rejected.success);
        assert!(
            rejected.message.contains("turn:/turns:"),
            "应给出可读原因: {}",
            rejected.message
        );
        let Json(after) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(after.max_connections, 42, "校验失败不能落盘");

        // 显式清空 STUN 列表：400（空列表会静默关掉客户端的 Srflx 探测）。
        let (status, Json(rejected)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "free_user".into(),
                max_connections: 5,
                max_publish_ports: 1,
                rate_limit_kbps: None,
                relays: Some(vec![]),
                stuns: Some(vec![]),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(rejected.message.contains("STUN"), "{}", rejected.message);

        // 合法的空中继列表：允许（= 不配中继，仅走直连）。
        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "free_user".into(),
                max_connections: 5,
                max_publish_ports: 1,
                rate_limit_kbps: None,
                relays: Some(vec![]),
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.policy.relays.is_empty(), "空数组应原样保存为不配中继");
        assert!(
            !saved.policy.stuns.is_empty(),
            "stuns 缺省应保留/回退默认列表"
        );
        Ok(())
    }

    // ---------- Signal 注册白名单 ----------

    /// 白名单解析：正常条目、空白容忍、畸形跳过、空配置、重复 id。
    #[test]
    fn signal_nodes_from_parses_whitelist() {
        let allowed =
            signal_nodes_from(" sig-1=http://127.0.0.1:8081 , sig-2=198.18.1.100:8081 ,,");
        assert_eq!(allowed.len(), 2);
        assert_eq!(allowed["sig-1"], "http://127.0.0.1:8081");
        assert_eq!(
            allowed["sig-2"], "https://198.18.1.100:8081",
            "裸地址默认 https"
        );

        // wss/ws 映射为 https/http；路径被去掉。
        let allowed =
            signal_nodes_from("sig-1=wss://127.0.0.1:8081/ws,sig-2=ws://127.0.0.1:8082/ws");
        assert_eq!(allowed["sig-1"], "https://127.0.0.1:8081");
        assert_eq!(allowed["sig-2"], "http://127.0.0.1:8082");

        // 畸形条目（缺 '='、id/地址为空）跳过——只会让白名单更窄（fail-closed）。
        let allowed = signal_nodes_from("no-equals,sig-3=,=8081,sig-4=ftp://127.0.0.1:9");
        assert!(allowed.is_empty(), "畸形条目不应被放进来: {allowed:?}");

        // 空配置 = 空白名单 = 拒绝所有注册（与 STUN 的"空配置回退默认"相反）。
        assert!(signal_nodes_from("").is_empty());
        assert!(signal_nodes_from(" , ,").is_empty());

        // 重复 id 以后者为准。
        let allowed = signal_nodes_from("sig-1=http://10.0.0.1:1,sig-1=http://10.0.0.2:2");
        assert_eq!(allowed["sig-1"], "http://10.0.0.2:2");
    }

    /// 未配置 `TAROMESH_SIGNAL_NODES`（测试态空白名单）时拒绝一切注册。
    #[tokio::test]
    async fn signal_register_fails_closed_without_whitelist() {
        let state = AppState::test().await;
        assert!(state.signal_whitelist.is_empty(), "默认应为空白名单");

        let (status, Json(response)) = signal_register(
            State(state.clone()),
            Json(SignalRegisterRequest {
                signal_id: "sig-1".into(),
                address: "127.0.0.1:8081".into(),
                udp_address: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "空白名单必须拒绝注册");
        assert!(!response.success);
        assert!(state.signal_nodes.is_empty());
    }

    /// 403"）；改地址后旧地址立即失效；删除后立即撤销权限。
    #[tokio::test]
    async fn save_and_delete_signal_sync_whitelist() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (status, Json(saved)) = save_signal(
            State(state.clone()),
            Json(SignalSaveRequest {
                id: "sig-x".into(),
                address: "127.0.0.1:18081".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert_eq!(
            state.signal_base("sig-x").as_deref(),
            Some("https://127.0.0.1:18081"),
            "裸 host:port 必须按安全默认补 https"
        );

        let register = |address: &str| {
            signal_register(
                State(state.clone()),
                Json(SignalRegisterRequest {
                    signal_id: "sig-x".into(),
                    address: address.into(),
                    udp_address: String::new(),
                }),
            )
        };
        let (status, Json(reg)) = register("127.0.0.1:18081").await;
        assert_eq!(
            status,
            StatusCode::OK,
            "新增 Signal 必须能注册: {}",
            reg.message
        );

        // 改地址：旧地址立刻 403，新地址通过。
        let (status, _) = save_signal(
            State(state.clone()),
            Json(SignalSaveRequest {
                id: "sig-x".into(),
                address: "http://127.0.0.1:18082".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = register("127.0.0.1:18081").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "旧地址必须失效");
        let (status, _) = register("127.0.0.1:18082").await;
        assert_eq!(status, StatusCode::OK, "新地址必须放行");

        // 删除：白名单 / 内存 / 库三处一起清。
        let (status, Json(deleted)) = delete_signal(
            State(state.clone()),
            axum::extract::Query(HashMap::from([("id".to_string(), "sig-x".to_string())])),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(deleted.success);
        assert!(state.signal_base("sig-x").is_none());
        assert!(!state.signal_nodes.contains_key("sig-x"));
        assert!(state.db.list_signal_nodes().await?.is_empty());
        let (status, _) = register("127.0.0.1:18082").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "删除后必须立刻失效");

        // 非法协议：400，且不进白名单。
        let (status, _) = save_signal(
            State(state.clone()),
            Json(SignalSaveRequest {
                id: "sig-y".into(),
                address: "ftp://127.0.0.1:1".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(state.signal_base("sig-y").is_none());
        Ok(())
    }

    /// 重启后，库里已登记、env 没配的 Signal 必须并回白名单（否则 GUI 添加的
    #[tokio::test]
    async fn persisted_signal_is_merged_into_whitelist_on_restart() -> anyhow::Result<()> {
        let path = temp_db_path("signal-merge");
        {
            let state = AppState::new(
                Database::init(&path).await?,
                common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
            )
            .await?;
            let (status, _) = save_signal(
                State(state),
                Json(SignalSaveRequest {
                    id: "sig-x".into(),
                    address: "http://127.0.0.1:18081".into(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }

        let state = AppState::new(
            Database::init(&path).await?,
            common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
        )
        .await?;
        assert!(
            state.signal_nodes.contains_key("sig-x"),
            "节点登记应从库里恢复"
        );
        // 模拟 main(): 先装 env 白名单（这里为空），再并入持久化节点。
        state.set_signal_whitelist(HashMap::new());
        merge_persisted_signal_nodes(&state);
        assert_eq!(
            state.signal_base("sig-x").as_deref(),
            Some("http://127.0.0.1:18081"),
            "管理员保存的 http 地址不能在重启后退化成 https"
        );
        let (status, _) = signal_register(
            State(state),
            Json(SignalRegisterRequest {
                signal_id: "sig-x".into(),
                address: "127.0.0.1:18081".into(),
                udp_address: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        Ok(())
    }

    /// 白名单的双重校验：id 与地址都对上才放行，否则 403 且不留记录。
    #[tokio::test]
    async fn signal_register_enforces_whitelist() -> anyhow::Result<()> {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=https://127.0.0.1:8081"));

        // id 不在白名单：403。
        let (status, Json(response)) = signal_register(
            State(state.clone()),
            Json(SignalRegisterRequest {
                signal_id: "ghost".into(),
                address: "127.0.0.1:8081".into(),
                udp_address: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!response.success);

        // id 对、地址与白名单不一致：同样 403。
        let (status, Json(response)) = signal_register(
            State(state.clone()),
            Json(SignalRegisterRequest {
                signal_id: "sig-1".into(),
                address: "1.2.3.4:8081".into(),
                udp_address: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!response.success);
        assert!(
            state.signal_nodes.is_empty(),
            "被拒绝的注册不应留下任何记录"
        );
        assert!(state.db.list_signal_nodes().await?.is_empty());

        // 两者都匹配：200，状态 Online、落盘、进入 GET 列表。
        let (status, Json(response)) = signal_register(
            State(state.clone()),
            Json(SignalRegisterRequest {
                signal_id: "sig-1".into(),
                address: "127.0.0.1:8081".into(),
                udp_address: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        let node = state.signal_nodes.get("sig-1").expect("注册成功应入库");
        assert_eq!(node.status, SIGNAL_STATUS_ONLINE);
        assert_eq!(node.address, "127.0.0.1:8081");
        assert!(node.last_sync_at >= unix_now() - 1, "注册应刷新同步时间");
        drop(node);
        assert_eq!(state.db.list_signal_nodes().await?.len(), 1);

        let Json(nodes) = get_signals(State(state)).await;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].id, "sig-1");
        assert_eq!(nodes[0].status, SIGNAL_STATUS_ONLINE);
        assert_eq!(nodes[0].peer_count, 0, "尚无归属该节点的在线 Peer");
        Ok(())
    }

    /// 重启后恢复登记表，且陈旧的 Online 状态会被清扫纠正。
    #[tokio::test]
    async fn signal_nodes_restore_after_restart_then_sweep() -> anyhow::Result<()> {
        let path = temp_db_path("signal-restore");
        {
            let db = Database::init(&path).await?;
            db.upsert_signal_node(
                "sig-1",
                "127.0.0.1:8081",
                SIGNAL_STATUS_ONLINE,
                1_700_000_000,
            )
            .await?;
        }

        let state = AppState::new(
            Database::init(&path).await?,
            common::internal_token::InternalToken::for_test(TEST_INTERNAL_TOKEN),
        )
        .await?;
        let node = state.signal_nodes.get("sig-1").expect("重启后应恢复");
        assert_eq!(node.status, SIGNAL_STATUS_ONLINE);
        assert_eq!(node.last_sync_at, 1_700_000_000);
        drop(node);

        // 上次运行留下的 Online 早已超时：清扫必须翻成离线并落盘。
        sweep_signal_nodes(&state).await;
        let node = state.signal_nodes.get("sig-1").expect("清扫后仍在");
        assert_eq!(node.status, SIGNAL_STATUS_OFFLINE);
        drop(node);
        let rows = state.db.list_signal_nodes().await?;
        assert_eq!(rows[0].status, SIGNAL_STATUS_OFFLINE);
        std::fs::remove_file(&path).ok();
        Ok(())
    }

    // ---------- 策略主动推送 ----------

    /// 起一个记录策略推送的桩 Signal Server，返回 `(基地址, 收到的事件槽)`。
    async fn stub_signal_policy_sink() -> (String, Arc<std::sync::Mutex<Vec<PolicyUpdatedEvent>>>) {
        use axum::{routing::post, Router};
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = Arc::clone(&received);
        let app = Router::new().route(
            "/api/v1/internal/policy_updated",
            post(move |Json(event): Json<PolicyUpdatedEvent>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().expect("锁毒化").push(event);
                    axum::Json(serde_json::json!({"success": true}))
                }
            }),
        );
        (stub_base(app).await, received)
    }

    fn signal_node(id: &str, address: &str, status: &str, last_sync_at: i64) -> SignalNodeRecord {
        SignalNodeRecord {
            id: id.into(),
            address: address.into(),
            status: status.into(),
            last_sync_at,
        }
    }

    /// 保存策略 → 遍历在线 Signal → 逐个 POST `/api/v1/internal/policy_updated`。
    #[tokio::test]
    async fn save_policy_pushes_to_online_signal_nodes() -> anyhow::Result<()> {
        let (base, received) = stub_signal_policy_sink().await;
        let address = base.trim_start_matches("http://").to_owned();
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from(&format!(
            "sig-1={base},sig-2=http://127.0.0.1:9"
        )));
        let now = unix_now();
        state.signal_nodes.insert(
            "sig-1".into(),
            signal_node("sig-1", &address, SIGNAL_STATUS_ONLINE, now - 600),
        );
        // 离线节点不进推送名单（地址故意指向不可达端口）。
        state.signal_nodes.insert(
            "sig-2".into(),
            signal_node("sig-2", "127.0.0.1:9", SIGNAL_STATUS_OFFLINE, now - 600),
        );

        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "free_user".into(),
                max_connections: 33,
                max_publish_ports: 4,
                rate_limit_kbps: Some(512),
                relays: None,
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert!(
            saved.message.contains("成功 1、失败 0"),
            "返回文案应带推送计数: {}",
            saved.message
        );

        let received = received.lock().expect("锁毒化");
        assert_eq!(received.len(), 1, "只有在线节点收到推送");
        assert_eq!(received[0].user_type, "free_user");
        assert_eq!(received[0].policy.max_connections, 33);
        assert_eq!(
            received[0].policy.rate_limit_kbps,
            Some(512),
            "限速值必须随推送下发到 Signal 缓存"
        );
        assert!(
            !received[0].policy.stuns.is_empty(),
            "推送必须携带完整策略（STUN 列表）"
        );
        drop(received);

        // 推送成功刷新同步时间；离线节点保持不动。
        let node = state.signal_nodes.get("sig-1").expect("节点仍在");
        assert_eq!(node.status, SIGNAL_STATUS_ONLINE);
        assert!(node.last_sync_at > now - 600, "推送成功应刷新同步时间");
        drop(node);
        let node = state.signal_nodes.get("sig-2").expect("离线节点仍在");
        assert_eq!(node.status, SIGNAL_STATUS_OFFLINE);
        Ok(())
    }

    /// 节点不可达：保存仍然成功（缓存推送是尽力而为），
    #[tokio::test]
    async fn save_policy_marks_unreachable_signal_node_offline() -> anyhow::Result<()> {
        let state = AppState::test().await;
        state.signal_nodes.insert(
            "sig-x".into(),
            signal_node("sig-x", "127.0.0.1:9", SIGNAL_STATUS_ONLINE, unix_now()),
        );

        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "vip_user".into(),
                max_connections: 42,
                max_publish_ports: 3,
                rate_limit_kbps: None,
                relays: None,
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "推送失败不能让保存报错");
        assert!(saved.success);
        assert!(
            saved.message.contains("成功 0、失败 1"),
            "失败计数应如实上报: {}",
            saved.message
        );

        let node = state.signal_nodes.get("sig-x").expect("节点仍在");
        assert_eq!(node.status, SIGNAL_STATUS_OFFLINE);
        drop(node);
        let rows = state.db.list_signal_nodes().await?;
        assert_eq!(rows[0].status, SIGNAL_STATUS_OFFLINE, "离线状态必须落盘");
        Ok(())
    }

    /// 超时未心跳的 Online 节点被清扫成 Offline；新鲜节点与已离线节点不动。
    #[tokio::test]
    async fn sweep_marks_stale_signal_nodes_offline() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();
        state.signal_nodes.insert(
            "stale-a".into(),
            signal_node("stale-a", "127.0.0.1:8081", SIGNAL_STATUS_ONLINE, now - 600),
        );
        state.signal_nodes.insert(
            "fresh-a".into(),
            signal_node("fresh-a", "127.0.0.1:8082", SIGNAL_STATUS_ONLINE, now),
        );
        state.signal_nodes.insert(
            "off-a".into(),
            signal_node("off-a", "127.0.0.1:8083", SIGNAL_STATUS_OFFLINE, 0),
        );

        sweep_signal_nodes(&state).await;

        assert_eq!(
            state.signal_nodes.get("stale-a").expect("仍在").status,
            SIGNAL_STATUS_OFFLINE
        );
        assert_eq!(
            state.signal_nodes.get("fresh-a").expect("仍在").status,
            SIGNAL_STATUS_ONLINE,
            "心跳新鲜的节点不能被误标离线"
        );
        assert_eq!(
            state.signal_nodes.get("off-a").expect("仍在").status,
            SIGNAL_STATUS_OFFLINE
        );
        let rows = state.db.list_signal_nodes().await?;
        let stale = rows
            .iter()
            .find(|row| row.id == "stale-a")
            .expect("应有 stale-a");
        assert_eq!(stale.status, SIGNAL_STATUS_OFFLINE, "清扫结果必须落盘");
        Ok(())
    }

    /// 带归属的事件构造：`signal_id` 是对账与承载数统计的依据。
    fn owned_event(
        peer_id: &str,
        remote_ip: &str,
        connected_at: i64,
        signal_id: &str,
    ) -> PeerStateEvent {
        PeerStateEvent {
            signal_id: signal_id.into(),
            ..event(peer_id, remote_ip, connected_at)
        }
    }

    /// 构造带 `X-Peer-Id` + `X-Peer-Signature` 的请求头。
    fn peer_headers(peer_id: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", peer_id.parse().expect("合法头值"));
        let signature =
            common::peer_auth::sign(TEST_INTERNAL_TOKEN, peer_id).expect("测试密钥应能签发");
        headers.insert(
            common::peer_auth::SIGNATURE_HEADER,
            signature.parse().expect("合法签名头值"),
        );
        headers
    }

    // ---------- 用户注册、绑定与身份验证 ----------

    /// 用户管理全链路：创建（含查重与校验）→ 列表 → 绑定 → 身份验证。
    #[tokio::test]
    async fn users_api_crud_bind_and_me() -> anyhow::Result<()> {
        let state = AppState::test().await;

        // 账号必填、角色必须在枚举内、VIP 等级不能为负。
        let (status, Json(response)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                account: "   ".into(),
                ..default_user("ghost")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.success);

        let (status, Json(response)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                role: "root".into(),
                ..default_user("bad-role")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "非法角色必须被拒绝");
        assert!(!response.success);

        let (status, Json(response)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                vip_level: -1,
                ..default_user("bad-vip")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.success);

        // 正常创建：不带 token 自动签发，角色缺省 Free。
        let (status, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                email: "a@x.com".into(),
                phone: "13800000000".into(),
                vip_level: 3,
                ..default_user("alice")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(created.success);
        assert_eq!(created.user.account, "alice");
        assert_eq!(created.user.email, "a@x.com");
        assert_eq!(created.user.phone, "13800000000");
        assert_eq!(
            created.user.role,
            crate::storage::ROLE_FREE,
            "角色缺省 Free"
        );
        assert_eq!(created.user.vip_level, 3);
        assert!(created.token.starts_with("tk-"), "空 token 应自动签发");
        let alice_token = created.token.clone();

        // 账号重复 / token 重复：409（与字段非法的 400 区分）。
        let (status, _) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: "tk-other".into(),
                ..default_user("alice")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "账号重复应 409");
        let (status, _) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: alice_token.clone(),
                ..default_user("bob")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "token 重复应 409");

        // 显式角色 + 显式 token。
        let (status, Json(created_bob)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                role: crate::storage::ROLE_VIP.into(),
                token: "tk-bob".into(),
                ..default_user("bob")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(created_bob.user.role, crate::storage::ROLE_VIP);
        assert_eq!(created_bob.token, "tk-bob");

        // 列表：按账号排序，token 不出现在视图里。
        let (_, Json(users)) = get_users(State(state.clone())).await;
        assert_eq!(users.len(), 2);
        assert_eq!(users[0].account, "alice");
        assert_eq!(users[1].account, "bob");
        let dumped = serde_json::to_string(&users).expect("序列化");
        assert!(
            !dumped.contains(&alice_token),
            "token 不得出现在用户列表响应里"
        );

        // 绑定：缺头 / 空 token / 未知 token / 正常绑定。
        let (status, Json(response)) = bind_user(
            State(state.clone()),
            HeaderMap::new(),
            Json(BindUserRequest {
                token: alice_token.clone(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "缺 X-Peer-Id 必须拒绝");
        assert!(!response.success);

        let (status, Json(response)) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest { token: "  ".into() }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "空 token 必须拒绝");
        assert!(!response.success);

        let (status, Json(response)) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: "tk-missing".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!response.success);

        let (status, Json(bound)) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: alice_token.clone(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(bound.success);
        let alice = bound.user.expect("绑定成功应带回用户");
        assert_eq!(alice.account, "alice");
        assert_eq!(alice.peers.len(), 1);
        assert_eq!(alice.peers[0].peer_id, "peer_a");
        assert_eq!(
            alice.peers[0].status, "Offline",
            "peer_a 未在线，关联状态如实显示 Offline"
        );

        // 身份验证：绑定前后对比。
        let (status, Json(response)) =
            get_my_user(State(state.clone()), peer_headers("peer_z")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "未绑定的 Peer 验证不过");
        assert!(!response.success);

        let (status, Json(response)) =
            get_my_user(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        let me = response.user.expect("验证通过应带回用户");
        assert_eq!(me.account, "alice");
        assert_eq!(me.peers.len(), 1, "me 里同样带关联 Peer");

        // 改绑：peer_a 换到 bob，alice 的关联里不再有它。
        let (status, Json(bound)) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: "tk-bob".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bound.user.expect("改绑应带回用户").account, "bob");
        let (_, Json(users)) = get_users(State(state.clone())).await;
        assert!(users[0].peers.is_empty(), "改绑后 alice 不再关联 peer_a");
        assert_eq!(users[1].peers.len(), 1);
        Ok(())
    }

    /// P0：光有 `X-Peer-Id` 不算身份——直连 Web Server 伪造该头必须被
    #[tokio::test]
    async fn peer_identity_requires_valid_signature() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (_, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: "tk-alice".into(),
                ..default_user("alice")
            }),
        )
        .await;
        assert!(created.success);
        let (status, _) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: "tk-alice".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // ① 伪造：只带 X-Peer-Id，没有签名。
        let mut spoofed = HeaderMap::new();
        spoofed.insert("x-peer-id", "peer_a".parse().expect("头值"));
        let (status, Json(response)) = get_my_user(State(state.clone()), spoofed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "缺签名必须拒绝");
        assert!(!response.success);

        // ② 签名属于另一个 peer_id：同样不算数。
        let mut mismatched = HeaderMap::new();
        mismatched.insert("x-peer-id", "peer_a".parse().expect("头值"));
        let other = common::peer_auth::sign(TEST_INTERNAL_TOKEN, "peer_b").expect("签发");
        mismatched.insert(
            common::peer_auth::SIGNATURE_HEADER,
            other.parse().expect("头值"),
        );
        let (status, Json(response)) = get_my_user(State(state.clone()), mismatched).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "签名与 peer_id 不匹配必须拒绝"
        );
        assert!(!response.success);

        // ③ 正确签名：放行并返回绑定用户。
        let (status, Json(response)) =
            get_my_user(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            response.user.expect("应带回用户").account,
            "alice",
            "签名正确时身份照旧可用"
        );
        Ok(())
    }

    /// 注册校验：已绑定用户的 peer_id 只能由该用户的 token 注册。
    #[tokio::test]
    async fn peer_registration_check_requires_matching_token() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (_, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: "tk-alice".into(),
                ..default_user("alice")
            }),
        )
        .await;
        assert!(created.success);
        let (status, _) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: "tk-alice".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // 未绑定的 peer_id：没有可接管的账号，放行。
        assert!(
            check_peer_registration(&state, "peer_free", "")
                .await
                .is_ok(),
            "未绑定的 Peer ID 应允许首次注册"
        );
        // 临时占位 ID：放行。
        assert!(
            check_peer_registration(&state, "tmp-1a2b3c", "")
                .await
                .is_ok(),
            "临时 Peer ID 不承载长期权限"
        );
        // 已绑定但没带 token：冒充别人的核心路径，必须拒绝。
        let error = check_peer_registration(&state, "peer_a", "")
            .await
            .expect_err("已绑定 Peer 不带 token 必须拒绝");
        assert!(error.contains("token"), "拒绝原因应说明缺 token: {error}");
        // token 无效：拒绝。
        assert!(check_peer_registration(&state, "peer_a", "tk-missing")
            .await
            .is_err());
        // token 归属另一个用户：拒绝（换 token 不能改归属）。
        let (_, Json(other)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: "tk-bob".into(),
                ..default_user("bob")
            }),
        )
        .await;
        assert!(other.success);
        assert!(check_peer_registration(&state, "peer_a", "tk-bob")
            .await
            .is_err());
        // 正确的 token：放行。
        assert!(check_peer_registration(&state, "peer_a", "tk-alice")
            .await
            .is_ok());

        // HTTP 端点：允许/拒绝都回 200 + allowed 标记（控制面据此决定）。
        let (status, Json(view)) = peer_register_check(
            State(state.clone()),
            Json(PeerRegisterCheckRequest {
                peer_id: "peer_a".into(),
                user_token: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(view.success && !view.allowed);
        assert!(!view.message.is_empty());
        let (_, Json(view)) = peer_register_check(
            State(state.clone()),
            Json(PeerRegisterCheckRequest {
                peer_id: "peer_a".into(),
                user_token: "tk-alice".into(),
            }),
        )
        .await;
        assert!(view.allowed);
        Ok(())
    }

    fn default_user(account: &str) -> CreateUserRequest {
        CreateUserRequest {
            account: account.into(),
            email: String::new(),
            phone: String::new(),
            role: String::new(),
            vip_level: 0,
            token: String::new(),
            password: String::new(),
            vip_days: 0,
        }
    }

    /// 被动服务注册（ToDesk）：签发全局唯一 id；缺 `X-Peer-Id` 必须拒绝，
    #[tokio::test]
    async fn register_service_issues_unique_credentials() -> anyhow::Result<()> {
        let state = AppState::test().await;

        // 缺 X-Peer-Id：无法确认身份，拒绝。
        let (status, Json(response)) = register_service(
            State(state.clone()),
            HeaderMap::new(),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.success);

        // 正常注册（留空密码 → 服务端自动生成）：签发 9 位纯数字 id +
        let (status, Json(first)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(first.success);
        assert!(
            first.id.len() == 9 && first.id.chars().all(|c| c.is_ascii_digit()),
            "服务 ID 必须是 9 位纯数字，得到 {}",
            first.id
        );
        let first_value: u64 = first.id.parse().expect("ID 可解析为数字");
        assert!(
            (100_000_000..=999_999_999).contains(&first_value),
            "ID 必须落在 100000000–999999999"
        );
        assert_eq!(first.password.len(), 8, "密码必须是 8 位");
        assert!(
            first.password.chars().any(|c| c.is_ascii_digit()),
            "密码缺数字"
        );
        assert!(
            first.password.chars().any(|c| c.is_ascii_uppercase()),
            "密码缺大写字母"
        );
        assert!(
            first.password.chars().any(|c| c.is_ascii_lowercase()),
            "密码缺小写字母"
        );

        let (status, Json(second)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(second.success);
        assert_ne!(first.id, second.id, "两次注册的 id 必须不同");
        assert_ne!(first.password, second.password, "密码同样不能撞");

        // 用户自带密码：服务端必须原样签发，不覆盖。
        let (status, Json(custom)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: "my-own-pw".into(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(custom.success);
        assert_eq!(custom.password, "my-own-pw", "自定义密码应被原样采用");

        // 凭据按 Peer 隔离：另一个 Peer 查不到 peer_a 的注册。
        let mine = state.db.list_peer_services("peer_a").await?;
        assert_eq!(mine.len(), 3, "peer_a 注册了三条服务");
        let others = state.db.list_peer_services("peer_b").await?;
        assert!(others.is_empty(), "未注册的 Peer 名下应为空");
        Ok(())
    }

    /// Web Server 数据库重建后，客户端带着已存在的 9 位服务 ID 重新登记：
    #[tokio::test]
    async fn register_service_adopts_missing_id_after_db_rebuild() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (status, Json(first)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: "_wireguard".into(),
                password: "old-pw".into(),
                id: "123456789".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(first.success);
        assert_eq!(first.id, "123456789");
        assert_eq!(first.password, "old-pw");
        let service = state
            .db
            .peer_service_by_id("123456789")
            .await?
            .expect("旧 ID 应已登记");
        assert_eq!(service.peer_id, "peer_a");
        assert_eq!(service.name, "_wireguard");

        // 同一 Peer 再登记：只补名称，不换 ID。
        let (status, Json(renamed)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: "_wireguard2".into(),
                password: "old-pw".into(),
                id: "123456789".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(renamed.success);
        assert_eq!(renamed.id, "123456789");

        // 其他 Peer 抢同一个 ID：拒。
        let (status, Json(rejected)) = register_service(
            State(state.clone()),
            peer_headers("peer_b"),
            Json(RegisterServiceRequest {
                name: "_wireguard".into(),
                password: "pw".into(),
                id: "123456789".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!rejected.success);
        Ok(())
    }

    /// 同一用户、同一台机器的 Peer ID 漂移后，旧 Peer 已离线时允许把
    #[tokio::test]
    async fn register_service_reclaims_id_from_offline_same_account_peer() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();
        state
            .db
            .create_user("alice", "", "", storage::ROLE_VIP, 0, "tk-alice", "", now)
            .await?;
        state.db.upsert_binding("peer_old", "alice", now).await?;
        state.db.upsert_binding("peer_new", "alice", now).await?;
        state
            .db
            .register_peer_service("123456789", "peer_old", "_rdp", now)
            .await?;

        // 旧 Peer 仍在线：拒绝抢占。
        state.online.insert(
            "peer_old".to_owned(),
            PeerStateEvent {
                peer_id: "peer_old".to_owned(),
                remote_ip: "127.0.0.1".to_owned(),
                is_online: true,
                connected_at: now.max(0) as u64,
                signal_id: "sig-1".to_owned(),
            },
        );
        let (status, Json(rejected)) = register_service(
            State(state.clone()),
            peer_headers("peer_new"),
            Json(RegisterServiceRequest {
                name: "_rdp".into(),
                password: "pw".into(),
                id: "123456789".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "旧 Peer 在线时不能迁移");
        assert!(!rejected.success);

        // 旧 Peer 离线：迁移到当前 Peer，9 位 ID 保持有效。
        state.online.remove("peer_old");
        let (status, Json(moved)) = register_service(
            State(state.clone()),
            peer_headers("peer_new"),
            Json(RegisterServiceRequest {
                name: "_rdp".into(),
                password: "pw".into(),
                id: "123456789".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(moved.success);
        assert_eq!(moved.id, "123456789");
        let service = state
            .db
            .peer_service_by_id("123456789")
            .await?
            .expect("服务记录应存在");
        assert_eq!(service.peer_id, "peer_new");
        Ok(())
    }

    /// 同一账号、同一 addr4 的旧身份（离线）应被清理：服务迁移、绑定/
    #[tokio::test]
    async fn stale_server_identity_is_retired_only_when_offline_and_same_address(
    ) -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();
        let info = ServerNodeInfo {
            addr4: "198.18.1.10".to_owned(),
            addr6: String::new(),
            domain: String::new(),
            port_range_begin: None,
            port_range_end: None,
        };
        state
            .db
            .upsert_server_node("peer_old", &info, "alice", now)
            .await?;
        state
            .db
            .upsert_server_node("peer_new", &info, "alice", now)
            .await?;
        // 同账号但不同地址：绝不清理。
        let remote = ServerNodeInfo {
            addr4: "198.18.1.99".to_owned(),
            ..info.clone()
        };
        state
            .db
            .upsert_server_node("peer_remote", &remote, "alice", now)
            .await?;
        state
            .db
            .register_peer_service("123456789", "peer_old", "_rdp", now)
            .await?;
        state.db.upsert_binding("peer_old", "alice", now).await?;
        state
            .db
            .assign_peer_virtual_ip("peer_old", "100.64.0.9", now)
            .await?;
        state
            .db
            .upsert_peer("peer_old", "127.0.0.1", false, now)
            .await?;

        // 旧 Peer 在线：不清理。
        state.online.insert(
            "peer_old".to_owned(),
            PeerStateEvent {
                peer_id: "peer_old".to_owned(),
                remote_ip: "127.0.0.1".to_owned(),
                is_online: true,
                connected_at: 0,
                signal_id: "sig-1".to_owned(),
            },
        );
        retire_stale_server_identity(&state, "alice", "peer_new", "198.18.1.10").await;
        assert!(
            state.db.server_node("peer_old").await?.is_some(),
            "在线旧身份不能被清理"
        );

        // 旧 Peer 离线：清理并迁移服务。
        state.online.remove("peer_old");
        retire_stale_server_identity(&state, "alice", "peer_new", "198.18.1.10").await;
        assert!(state.db.server_node("peer_old").await?.is_none());
        assert!(state.db.binding_by_peer("peer_old").await?.is_none());
        assert!(state.db.peer_virtual_ip("peer_old").await?.is_none());
        assert!(
            state
                .db
                .list_peers()
                .await?
                .iter()
                .all(|peer| peer.peer_id != "peer_old"),
            "旧身份的在线快照应被删除"
        );
        assert_eq!(
            state
                .db
                .peer_service_by_id("123456789")
                .await?
                .expect("服务应迁移到新 Peer")
                .peer_id,
            "peer_new"
        );
        assert!(
            state.db.server_node("peer_new").await?.is_some(),
            "当前身份不能被误删"
        );
        assert!(
            state.db.server_node("peer_remote").await?.is_some(),
            "同账号不同地址的节点不能被误删"
        );
        Ok(())
    }

    /// 被动服务路由查询（访客侧）：按服务 ID 反查托管方 Peer 与在线状态；
    #[tokio::test]
    async fn lookup_service_resolves_owner_and_online() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();

        // 注册一条服务，拿到签发的 id。
        let (status, Json(issued)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(issued.success);

        // 缺 id 参数：400。
        let (status, response) = parse_json::<ServiceLookupView>(
            lookup_service(
                State(state.clone()),
                HeaderMap::new(),
                None,
                axum::extract::Query(HashMap::new()),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.found);

        // 未登记的服务：found=false（不报错，便于访客侧按"路由不可用"处理）。
        let mut params = HashMap::new();
        params.insert("id".to_owned(), "missing-service".to_owned());
        let (status, response) = parse_json::<ServiceLookupView>(
            lookup_service(
                State(state.clone()),
                HeaderMap::new(),
                None,
                axum::extract::Query(params),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!response.found);
        assert!(response.peer_id.is_empty());

        // 托管方在线：found + peer_id + online=true。
        state.online.insert(
            "peer_a".into(),
            PeerStateEvent {
                is_online: true,
                ..owned_event("peer_a", "10.0.0.1", now, "sig-1")
            },
        );
        let mut params = HashMap::new();
        params.insert("id".to_owned(), issued.id.clone());
        let (status, response) = parse_json::<ServiceLookupView>(
            lookup_service(
                State(state.clone()),
                HeaderMap::new(),
                None,
                axum::extract::Query(params),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.found);
        assert_eq!(response.peer_id, "peer_a");
        assert!(response.online, "托管方在线应为 true");
        assert!(
            !response.peer_id.contains(&issued.password),
            "路由查询不应泄露密码"
        );

        // 托管方离线：found 但 online=false。
        state.online.insert(
            "peer_a".into(),
            PeerStateEvent {
                is_online: false,
                ..owned_event("peer_a", "10.0.0.1", now, "sig-1")
            },
        );
        let mut params = HashMap::new();
        params.insert("id".to_owned(), issued.id);
        let (status, response) = parse_json::<ServiceLookupView>(
            lookup_service(
                State(state.clone()),
                HeaderMap::new(),
                None,
                axum::extract::Query(params),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.found);
        assert_eq!(response.peer_id, "peer_a");
        assert!(!response.online, "托管方离线应为 false");
        Ok(())
    }

    /// 批量路由解析（`POST /api/v1/services/lookup`，Signal 中转的客户端用）：
    #[tokio::test]
    async fn lookup_services_batch_resolves_registered_ids() -> anyhow::Result<()> {
        let state = AppState::test().await;

        let (status, Json(issued_a)) = register_service(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, Json(issued_b)) = register_service(
            State(state.clone()),
            peer_headers("peer_b"),
            Json(RegisterServiceRequest {
                name: String::new(),
                password: String::new(),
                id: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let virtual_a = state
            .db
            .ensure_peer_virtual_ip("peer_a", unix_now())
            .await?;

        let (_, view) = parse_json::<LookupBatchView>(
            lookup_services(
                State(state.clone()),
                HeaderMap::new(),
                None,
                Json(LookupBatchRequest {
                    ids: vec![
                        issued_a.id.clone(),
                        "missing-service".to_owned(),
                        String::new(),
                        issued_b.id.clone(),
                        issued_a.id.clone(),
                    ],
                }),
            )
            .await,
        )
        .await;
        assert_eq!(view.routes.len(), 2, "只回已登记的两条路由");
        assert_eq!(
            view.virtual_ips.get(&issued_a.id),
            Some(&virtual_a),
            "批量应答必须带托管方的分配真源虚拟 IP"
        );
        assert!(
            !view.virtual_ips.contains_key(&issued_b.id),
            "没有领取虚拟 IP 的 Peer 不应凭空得到地址"
        );
        assert_eq!(
            view.routes.get(&issued_a.id).map(String::as_str),
            Some("peer_a")
        );
        assert_eq!(
            view.routes.get(&issued_b.id).map(String::as_str),
            Some("peer_b")
        );
        assert!(
            !view.routes.contains_key("missing-service"),
            "未登记的服务不应出现在路由表里"
        );

        // 空 body（缺 ids 字段）也能解析：返回空路由表。
        let request: LookupBatchRequest =
            serde_json::from_value(serde_json::json!({})).expect("缺 ids 字段应可反序列化");
        let (_, view) = parse_json::<LookupBatchView>(
            lookup_services(State(state.clone()), HeaderMap::new(), None, Json(request)).await,
        )
        .await;
        assert!(view.routes.is_empty());
        Ok(())
    }

    /// P0：公开查询接口必须限流，且不同 Peer 分桶（经 Signal 中转共享
    #[tokio::test]
    async fn lookup_is_rate_limited_per_peer() {
        let mut state = AppState::test().await;
        state.lookup_limits = Arc::new(ratelimit::RateLimiter::per_minute(2));
        let params = || {
            let mut params = HashMap::new();
            params.insert("id".to_owned(), "missing-service".to_owned());
            params
        };
        let peer_headers = |peer_id: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-peer-id", peer_id.parse().expect("header"));
            headers
        };
        let peer_a = peer_headers("peer_a");
        let peer_b = peer_headers("peer_b");

        for _ in 0..2 {
            let (status, _) = parse_json::<ServiceLookupView>(
                lookup_service(
                    State(state.clone()),
                    peer_a.clone(),
                    None,
                    axum::extract::Query(params()),
                )
                .await,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        let (status, _) = parse_json::<serde_json::Value>(
            lookup_service(
                State(state.clone()),
                peer_a.clone(),
                None,
                axum::extract::Query(params()),
            )
            .await,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "同一调用方超限必须 429"
        );

        let (status, _) = parse_json::<ServiceLookupView>(
            lookup_service(
                State(state.clone()),
                peer_b,
                None,
                axum::extract::Query(params()),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "另一个 Peer 的配额必须独立");
    }

    /// P1：自助注册（bcrypt）与虚拟 IP 领取都必须限流，且限流发生在
    #[tokio::test]
    async fn register_and_claim_virtual_ip_are_rate_limited() {
        let mut state = AppState::test().await;
        state.register_limits = Arc::new(ratelimit::RateLimiter::per_minute(2));
        state.claim_ip_limits = Arc::new(ratelimit::RateLimiter::per_minute(1));

        for index in 0..2 {
            let (status, _) = register_user(
                State(state.clone()),
                HeaderMap::new(),
                None,
                Json(RegisterUserRequest {
                    account: format!("limited-{index}"),
                    password: "secret123".into(),
                    email: format!("limited-{index}@example.com"),
                    phone: String::new(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "配额内应放行");
        }
        let (status, _) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "limited-over".into(),
                password: "secret123".into(),
                email: "limited-over@example.com".into(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

        let (status, _) = claim_virtual_ip(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::OK);
        let (status, view) = claim_virtual_ip(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(!view.success, "限流时不得发放地址");
    }

    /// 自助注册（客户端建号）拒绝管理员/系统保留词；管理员在 Web 控制台
    /// 添加用户（`create_user`）不受此限制。
    #[tokio::test]
    async fn self_registration_rejects_reserved_words_but_admin_creation_allows_them() {
        let state = AppState::test().await;
        for account in ["admin", "my-root", "System01", "superuser-x"] {
            let (status, Json(response)) = register_user(
                State(state.clone()),
                HeaderMap::new(),
                None,
                Json(RegisterUserRequest {
                    account: account.into(),
                    password: "secret123".into(),
                    email: format!("{account}@example.com"),
                    phone: String::new(),
                }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{account} 含保留词，自助注册必须拒绝"
            );
            assert!(!response.success);
            assert!(response.token.is_none(), "被拒绝的注册不应签发 token");
        }

        // 普通名字仍可自助注册。
        let (status, Json(response)) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "alice-01".into(),
                password: "secret123".into(),
                email: "alice-01@example.com".into(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);

        // 管理员建号：同名片段不受限制（Web 控制台路径）。
        let (status, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                email: "root-ops@example.com".into(),
                ..default_user("root-ops")
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "管理员添加用户不应被保留词限制: {created:?}"
        );
        assert!(created.success);
    }

    /// P0：分配 Peer ID 必须有上限（首次启动/重装 1 次足够）。
    #[tokio::test]
    async fn allocate_peer_id_is_rate_limited() {
        let mut state = AppState::test().await;
        state.allocate_limits = Arc::new(ratelimit::RateLimiter::per_minute(1));
        let mut headers = HeaderMap::new();
        headers.insert("x-peer-id", "peer_a".parse().expect("header"));

        let (status, view) = parse_json::<PeerIdView>(
            allocate_peer_id(State(state.clone()), headers.clone(), None).await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(view.success);

        let (status, _) =
            parse_json::<serde_json::Value>(allocate_peer_id(State(state), headers, None).await)
                .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }

    /// P0：批量查询有单次 id 上限，避免一次请求把库扫一遍。
    #[tokio::test]
    async fn lookup_batch_rejects_oversized_requests() {
        let state = AppState::test().await;
        let request = LookupBatchRequest {
            ids: (0..=MAX_LOOKUP_IDS)
                .map(|index| format!("{index:09}"))
                .collect(),
        };
        let (status, body) = parse_json::<serde_json::Value>(
            lookup_services(State(state), HeaderMap::new(), None, Json(request)).await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            body["message"].as_str().unwrap_or_default().contains("64"),
            "拒绝信息要说明上限: {body}"
        );
    }

    // ---------- 虚拟 IPv4 领取 ----------

    /// 幂等：同一 Peer 反复领取拿到同一个地址；换 Peer 拿到不同地址。
    #[tokio::test]
    async fn claim_virtual_ip_is_idempotent_and_unique_per_peer() {
        let state = AppState::test().await;

        let (status, Json(first)) =
            claim_virtual_ip(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(first.success);
        assert!(!first.virtual_ip.is_empty(), "成功应答必须带回地址");

        let (_, Json(second)) =
            claim_virtual_ip(State(state.clone()), peer_headers("peer_a")).await;
        assert!(
            second.success && second.virtual_ip == first.virtual_ip,
            "同一 Peer 重复领取必须是同一个地址: {} vs {}",
            first.virtual_ip,
            second.virtual_ip
        );

        let (_, Json(other)) = claim_virtual_ip(State(state.clone()), peer_headers("peer_b")).await;
        assert!(other.success);
        assert_ne!(
            other.virtual_ip, first.virtual_ip,
            "不同 Peer 不能拿到同一个虚拟 IP"
        );
    }

    /// 缺 `X-Peer-Id` → 400：没有可信身份就不知道"给谁分配"。
    #[tokio::test]
    async fn claim_virtual_ip_requires_trusted_peer_id() {
        let state = AppState::test().await;
        let (status, Json(response)) = claim_virtual_ip(State(state), HeaderMap::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.success);
        assert!(
            response.virtual_ip.is_empty(),
            "失败应答不得凭空造一个地址出来"
        );
    }

    /// 批量领取的地址全部落在 CGNAT /10 的可分配区间，且互不重复——
    #[tokio::test]
    async fn claim_virtual_ip_never_returns_reserved_addresses() {
        let state = AppState::test().await;
        let mut seen = std::collections::HashSet::new();
        for index in 0..64 {
            let peer_id = format!("peer_{index}");
            let (status, Json(view)) =
                claim_virtual_ip(State(state.clone()), peer_headers(&peer_id)).await;
            assert_eq!(status, StatusCode::OK);
            let octets: Vec<u32> = view
                .virtual_ip
                .split('.')
                .map(|octet| octet.parse::<u32>().expect("点分十进制 octet"))
                .collect();
            assert_eq!(octets.len(), 4, "必须是点分十进制: {}", view.virtual_ip);
            let host = octets[3];
            assert!(
                (2..=254).contains(&host),
                "第 {index} 个地址落在保留主机位: {}",
                view.virtual_ip
            );
            assert!(
                (64..=127).contains(&octets[1]),
                "第 {index} 个地址不在 CGNAT /10 内: {}",
                view.virtual_ip
            );
            assert!(octets[0] == 100 && octets[2] <= 255);
            assert!(seen.insert(view.virtual_ip.clone()), "地址重复了");
        }
    }

    /// 路由必须挂在**免会话**的 Router 上：Peer 没有管理员票据，一旦被
    #[tokio::test]
    async fn virtual_ip_route_is_reachable_without_session_ticket() {
        let state = AppState::test().await;
        // 与 `main()` 同构：管理面挂 `require_admin`，Peer 面接口挂在外层。
        let protected = Router::new()
            .route("/api/v1/peers", get(get_peers))
            .layer(middleware::from_fn_with_state(state.clone(), require_admin));
        let base = stub_base(
            Router::new()
                .route("/api/v1/peers/virtual-ip", post(claim_virtual_ip))
                .merge(protected)
                .with_state(state),
        )
        .await;

        // 无 Authorization 头、空 body（客户端只带控制面注入的身份头）。
        let signature = common::peer_auth::sign(TEST_INTERNAL_TOKEN, "peer_a").expect("签发");
        let response = reqwest::Client::new()
            .post(format!("{base}/api/v1/peers/virtual-ip"))
            .header("X-Peer-Id", "peer_a")
            .header(common::peer_auth::SIGNATURE_HEADER, signature)
            .send()
            .await
            .expect("领取虚拟 IP");
        assert_eq!(
            response.status().as_u16(),
            StatusCode::OK.as_u16(),
            "Peer 面接口挂在 protected 上就永远拿不到地址"
        );
        let body: serde_json::Value = response.json().await.expect("应答是 JSON");
        assert_eq!(body["success"], serde_json::json!(true));
        assert!(
            !body["virtual_ip"].as_str().unwrap_or_default().is_empty(),
            "应答必须带回虚拟 IP: {body}"
        );

        // 缺 X-Peer-Id（直连、没过 Signal）：400，不凭空分配。
        let response = reqwest::Client::new()
            .post(format!("{base}/api/v1/peers/virtual-ip"))
            .send()
            .await
            .expect("领取虚拟 IP");
        assert_eq!(response.status().as_u16(), StatusCode::BAD_REQUEST.as_u16());
    }

    /// 精准在线状态复核（`POST /api/v1/internal/peer_status`，Signal 差集
    #[tokio::test]
    async fn internal_peer_status_answers_only_queried_peers() {
        let state = AppState::test().await;
        let now = unix_now();
        state.online.insert(
            "peer_a".into(),
            PeerStateEvent {
                is_online: true,
                ..owned_event("peer_a", "10.0.0.1", now, "sig-1")
            },
        );
        state.online.insert(
            "peer_b".into(),
            PeerStateEvent {
                is_online: false,
                ..owned_event("peer_b", "10.0.0.2", now, "sig-1")
            },
        );
        let Json(view) = internal_peer_status(
            State(state.clone()),
            Json(PeerStatusQuery {
                peer_ids: vec![
                    "peer_a".to_owned(),
                    "peer_b".to_owned(),
                    "peer_unknown".to_owned(),
                    String::new(),
                ],
            }),
        )
        .await;
        assert_eq!(view.online, vec!["peer_a".to_owned()]);

        // 空列表：空应答，不报错。
        let Json(view) = internal_peer_status(
            State(state.clone()),
            Json(PeerStatusQuery { peer_ids: vec![] }),
        )
        .await;
        assert!(view.online.is_empty());
    }

    /// `GET /api/v1/signals` 的核心价值：Peer 承载数按 `signal_id` 归属统计。
    #[tokio::test]
    async fn signals_endpoint_counts_peers_by_origin() {
        let state = AppState::test().await;
        let now = unix_now();
        state.signal_nodes.insert(
            "sig-1".into(),
            signal_node("sig-1", "127.0.0.1:8081", SIGNAL_STATUS_ONLINE, now),
        );
        state.signal_nodes.insert(
            "sig-2".into(),
            signal_node("sig-2", "127.0.0.1:8082", SIGNAL_STATUS_OFFLINE, now - 600),
        );
        // sig-1 名下 2 在线 + 1 离线；sig-2 名下 1 在线；另有 1 个无归属。
        state
            .online
            .insert("p1".into(), owned_event("p1", "10.0.0.1", now, "sig-1"));
        state
            .online
            .insert("p2".into(), owned_event("p2", "10.0.0.2", now, "sig-1"));
        state.online.insert(
            "p3".into(),
            PeerStateEvent {
                is_online: false,
                ..owned_event("p3", "10.0.0.3", now - 3600, "sig-1")
            },
        );
        state
            .online
            .insert("p4".into(), owned_event("p4", "10.0.0.4", now, "sig-2"));
        state
            .online
            .insert("p5".into(), event("p5", "10.0.0.5", now));

        let Json(nodes) = get_signals(State(state)).await;
        assert_eq!(nodes.len(), 2, "按 id 排序");
        assert_eq!(nodes[0].id, "sig-1");
        assert_eq!(nodes[0].status, SIGNAL_STATUS_ONLINE);
        assert_eq!(nodes[0].peer_count, 2, "离线与他节点的 Peer 都不算");
        assert_eq!(nodes[1].id, "sig-2");
        assert_eq!(nodes[1].peer_count, 1);
    }

    // ---------- 全量对账 ----------

    /// 对账快照的应用语义：只动**本节点名下**的 Peer，宽限期内的不动。
    #[tokio::test]
    async fn peers_sync_applies_snapshot_with_attribution() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let now = unix_now();
        // p-old：sig-1 名下、连接已久，快照里没有了 → 应补标离线。
        state.online.insert(
            "p-old".into(),
            owned_event("p-old", "10.0.0.1", now - 3600, "sig-1"),
        );
        // p-other：sig-2 名下 → 本快照无权处置。
        state.online.insert(
            "p-other".into(),
            owned_event("p-other", "10.0.0.2", now - 3600, "sig-2"),
        );
        // p-fresh：sig-1 名下但刚连上（宽限期内）→ 不动，它的事件可能还在路上。
        state.online.insert(
            "p-fresh".into(),
            owned_event("p-fresh", "10.0.0.3", now, "sig-1"),
        );

        let sync = SignalPeerSync {
            signal_id: "sig-1".into(),
            peers: vec![
                // 快照里仍在线的（连接时刻刷新为最近）。
                PeerStateEvent {
                    signal_id: String::new(),
                    ..event("p-fresh", "10.0.0.3", now)
                },
                // 新加入的。
                PeerStateEvent {
                    signal_id: String::new(),
                    ..event("p-new", "10.0.0.4", now)
                },
            ],
        };
        let (status, Json(response)) = peers_sync(State(state.clone()), Json(sync)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert_eq!(response.upserted, 2);
        assert_eq!(response.offline_marked, 1, "只有 p-old 被补标离线");

        assert!(
            !state.online.get("p-old").expect("离线记录保留").is_online,
            "快照里消失的本节点 Peer 应补标离线"
        );
        assert!(
            state
                .online
                .get("p-other")
                .expect("他节点 Peer 仍在")
                .is_online,
            "其他 Signal 名下的 Peer 不能被清掉"
        );
        assert!(
            state.online.get("p-fresh").expect("宽限期内仍在").is_online,
            "宽限期内的 Peer 不能被抢先翻掉"
        );
        let new_peer = state.online.get("p-new").expect("快照里的 Peer 应在线");
        assert!(new_peer.is_online);
        assert_eq!(
            new_peer.signal_id, "sig-1",
            "归属按报文头写入，漏填的单条事件也不留无主记录"
        );
        drop(new_peer);
        let rows = state.db.list_peers().await?;
        let old = rows
            .iter()
            .find(|row| row.peer_id == "p-old")
            .expect("有 p-old");
        assert!(!old.is_online, "补标离线必须落盘");
        Ok(())
    }

    /// 空归属的快照没有处置依据：400 拒绝，不碰任何状态。
    #[tokio::test]
    async fn peers_sync_rejects_empty_signal_id() {
        let state = AppState::test().await;
        state.online.insert("p1".into(), event("p1", "10.0.0.1", 0));
        let (status, Json(response)) = peers_sync(
            State(state.clone()),
            Json(SignalPeerSync {
                signal_id: String::new(),
                peers: vec![event("p2", "10.0.0.2", 0)],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!response.success);
        assert!(state.online.get("p1").expect("仍在").is_online);
        assert!(!state.online.contains_key("p2"), "拒绝的快照不能生效");
    }

    /// 启动对账：向**所有**已知 Signal 节点发对账请求；死节点不拖住对齐。
    #[tokio::test]
    async fn align_reconcile_requests_all_known_nodes() -> anyhow::Result<()> {
        use axum::{routing::post, Router};
        let reconciled = Arc::new(std::sync::Mutex::new(0usize));
        let counted = Arc::clone(&reconciled);
        let stub = Router::new()
            .route(
                "/api/v1/internal/peers",
                axum::routing::get(|| async { axum::Json(Vec::<PeerStateEvent>::new()) }),
            )
            .route(
                "/api/v1/internal/reconcile",
                post(move || {
                    let counted = Arc::clone(&counted);
                    async move {
                        *counted.lock().expect("锁毒化") += 1;
                        axum::Json(serde_json::json!({"success": true}))
                    }
                }),
            );
        let base = stub_base(stub).await;

        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from(&format!(
            "sig-1={base},sig-dead=http://127.0.0.1:9"
        )));
        let address = base.trim_start_matches("http://").to_owned();
        state.signal_nodes.insert(
            "sig-1".into(),
            signal_node("sig-1", &address, SIGNAL_STATUS_ONLINE, unix_now()),
        );
        // 死节点（连接必被拒的端口）：对账失败只告警，不能拖住对齐。
        state.signal_nodes.insert(
            "sig-dead".into(),
            signal_node("sig-dead", "127.0.0.1:9", SIGNAL_STATUS_OFFLINE, 0),
        );

        align_once(&state).await.expect("对账失败不应拖住对齐");
        // 桩是异步处理，稍等计数落定。
        for _ in 0..50 {
            if *reconciled.lock().expect("锁毒化") >= 1 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            *reconciled.lock().expect("锁毒化"),
            1,
            "活着的节点收到一次对账请求；死节点不重试拖时间"
        );
        Ok(())
    }

    // ---------- Server 节点：播种 / 登记 / 类型查询 ----------

    /// 内置 `system_server` 账号：首次播种用**随机** Token（不再是公开默认值），
    #[tokio::test]
    async fn system_server_user_is_seeded_with_a_random_usable_token() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let seed = state
            .db
            .seed_system_server_user(unix_now())
            .await
            .expect("播种");
        assert!(seed.created, "首次播种应建号");
        let token = seed.token.clone().expect("新建时必须返回新 Token");
        assert_ne!(
            token,
            storage::SYSTEM_SERVER_TOKEN,
            "不能再用仓库里公开的默认 Token"
        );
        assert_eq!(token.len(), 32, "随机 Token 应为 32 位十六进制");
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()));

        let owner = state
            .db
            .token_owner(&token)
            .await?
            .expect("内置账号的 Token 必须可查");
        assert_eq!(owner.account, storage::SYSTEM_SERVER_ACCOUNT);
        assert_eq!(owner.role, storage::ROLE_SYSTEM);

        let hash = state
            .db
            .password_hash_of(storage::SYSTEM_SERVER_ACCOUNT)
            .await?
            .expect("system_server 账号应存在");
        assert!(
            !storage::verify_password(storage::SYSTEM_SERVER_PASSWORD, &hash),
            "随机口令不能被历史默认口令命中"
        );

        let again = state
            .db
            .seed_system_server_user(unix_now())
            .await
            .expect("重复播种");
        assert!(!again.created, "重复播种不应重建账号");
        assert!(!again.token_changed, "已有的随机 Token 不应被再次轮换");
        assert!(again.token.is_none(), "没改动就不该返回 Token");
        assert!(
            state.db.token_owner(&token).await?.is_some(),
            "重复播种后旧 Token 必须继续有效"
        );
        Ok(())
    }

    /// 存量库里仍是公开默认 Token / 默认口令的账号，启动播种时必须被轮换。
    #[tokio::test]
    async fn system_server_legacy_defaults_are_rotated() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let legacy_hash = storage::hash_password(storage::SYSTEM_SERVER_PASSWORD)?;
        state
            .db
            .create_user(
                storage::SYSTEM_SERVER_ACCOUNT,
                "",
                "",
                storage::ROLE_SYSTEM,
                0,
                storage::SYSTEM_SERVER_TOKEN,
                &legacy_hash,
                unix_now(),
            )
            .await?;

        let seed = state.db.seed_system_server_user(unix_now()).await?;
        assert!(!seed.created, "账号本来就存在");
        assert!(seed.token_changed, "公开默认 Token 必须被轮换");
        assert!(seed.password_rotated, "历史默认口令必须被轮换");
        let token = seed.token.expect("轮换后应返回新 Token");
        assert_ne!(token, storage::SYSTEM_SERVER_TOKEN);
        assert!(
            state.db.token_owner(&token).await?.is_some(),
            "新 Token 必须立刻可用"
        );
        assert!(
            state
                .db
                .token_owner(storage::SYSTEM_SERVER_TOKEN)
                .await?
                .is_none(),
            "公开默认 Token 必须失效"
        );
        let hash = state
            .db
            .password_hash_of(storage::SYSTEM_SERVER_ACCOUNT)
            .await?
            .unwrap_or_default();
        assert!(
            !storage::verify_password(storage::SYSTEM_SERVER_PASSWORD, &hash),
            "历史默认口令必须失效"
        );
        Ok(())
    }

    /// 显式配置（config.ini / 环境变量）优先：Token 与口令按配置生效，
    #[tokio::test]
    async fn system_server_explicit_credentials_are_applied() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let seed = state
            .db
            .seed_system_server_with(
                unix_now(),
                Some("ops-token".to_owned()),
                Some("ops-password".to_owned()),
            )
            .await?;
        assert_eq!(seed.token.as_deref(), Some("ops-token"));
        assert!(seed.created);
        let hash = state
            .db
            .password_hash_of(storage::SYSTEM_SERVER_ACCOUNT)
            .await?
            .unwrap_or_default();
        assert!(storage::verify_password("ops-password", &hash));

        let again = state
            .db
            .seed_system_server_with(unix_now(), Some("ops-token".to_owned()), None)
            .await?;
        assert!(!again.token_changed, "显式配置同值不应触发轮换");
        assert!(again.token.is_none());

        let rotated = state
            .db
            .seed_system_server_with(unix_now(), Some("ops-token-2".to_owned()), None)
            .await?;
        assert!(rotated.token_changed, "显式换值应视为运营轮换");
        assert!(
            state.db.token_owner("ops-token").await?.is_none(),
            "旧 Token 必须失效"
        );
        assert!(state.db.token_owner("ops-token-2").await?.is_some());
        Ok(())
    }

    /// Server 节点登记：Token 无效/不存在、与既有绑定不匹配、Signal 不在
    #[tokio::test]
    async fn server_node_registration_rejects_invalid_credentials() {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=https://127.0.0.1:8081"));
        state
            .db
            .create_user(
                "alice",
                "",
                "",
                storage::ROLE_VIP,
                0,
                "tk-alice",
                "",
                unix_now(),
            )
            .await
            .expect("建用户");

        // Token 不存在 → 403。
        let (status, Json(response)) = register_server_node(
            State(state.clone()),
            Json(ServerRegisterRequest {
                peer_id: "peer_a".into(),
                signal_id: "sig-1".into(),
                token: "tk-nope".into(),
                addr4: String::new(),
                addr6: String::new(),
                domain: String::new(),
                port_range_begin: None,
                port_range_end: None,
                observed_ip: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!response.success);
        assert!(
            !state.db.is_server_node("peer_a").await.expect("查节点类型"),
            "被拒绝的登记不得留下 Server 节点记录"
        );

        // Signal 不在白名单 → 403（fail-closed）。
        let (status, _) = register_server_node(
            State(state.clone()),
            Json(ServerRegisterRequest {
                peer_id: "peer_a".into(),
                signal_id: "ghost".into(),
                token: "tk-alice".into(),
                addr4: String::new(),
                addr6: String::new(),
                domain: String::new(),
                port_range_begin: None,
                port_range_end: None,
                observed_ip: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Token 与既有绑定不匹配 → 403（先绑到 bob，再用 alice 的 token）。
        state
            .db
            .create_user(
                "bob",
                "",
                "",
                storage::ROLE_FREE,
                0,
                "tk-bob",
                "",
                unix_now(),
            )
            .await
            .expect("建用户");
        state
            .db
            .upsert_binding("peer_a", "bob", unix_now())
            .await
            .expect("写绑定");
        let (status, Json(response)) = register_server_node(
            State(state.clone()),
            Json(ServerRegisterRequest {
                peer_id: "peer_a".into(),
                signal_id: "sig-1".into(),
                token: "tk-alice".into(),
                addr4: String::new(),
                addr6: String::new(),
                domain: String::new(),
                port_range_begin: None,
                port_range_end: None,
                observed_ip: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(
            response.message.contains("不匹配"),
            "错误信息应说明不匹配: {}",
            response.message
        );
    }

    /// 保留的 `control-plane` Signal ID 只能由进程内的 `/ws` 处理器使用。
    #[tokio::test]
    async fn control_plane_signal_id_is_only_trusted_in_process() {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=https://127.0.0.1:8081"));
        state
            .db
            .create_user(
                "alice",
                "",
                "",
                storage::ROLE_VIP,
                0,
                "tk-alice",
                "",
                unix_now(),
            )
            .await
            .expect("建用户");

        let request = ServerRegisterRequest {
            peer_id: "peer_ctl".into(),
            signal_id: shared_control::protocol::CONTROL_PLANE_SIGNAL_ID.into(),
            token: "tk-alice".into(),
            addr4: "127.0.0.1".into(),
            addr6: String::new(),
            domain: String::new(),
            port_range_begin: Some(19000),
            port_range_end: Some(19010),
            observed_ip: String::new(),
        };

        let (status, Json(response)) =
            register_server_node(State(state.clone()), Json(request.clone())).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "HTTP 路径不得接受保留的控制面 Signal ID"
        );
        assert!(!response.success);
        assert!(!state
            .db
            .is_server_node("peer_ctl")
            .await
            .expect("查节点类型"));

        let (status, Json(response)) =
            register_server_node_for_control(state.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert!(state
            .db
            .is_server_node("peer_ctl")
            .await
            .expect("查节点类型"));
        assert_eq!(
            response.server.expect("成功应答带回节点信息").port_range(),
            Some((19000, 19010))
        );
    }

    /// Server 节点登记成功：记录落库、绑定到 token 的用户、节点类型随之
    #[tokio::test]
    async fn server_node_registration_records_the_node_without_observed_ip_fallback() {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=https://127.0.0.1:8081"));
        state
            .db
            .create_user(
                "alice",
                "",
                "",
                storage::ROLE_VIP,
                0,
                "tk-alice",
                "",
                unix_now(),
            )
            .await
            .expect("建用户");

        let (status, Json(response)) = register_server_node(
            State(state.clone()),
            Json(ServerRegisterRequest {
                peer_id: "peer_srv".into(),
                signal_id: "sig-1".into(),
                token: "tk-alice".into(),
                addr4: String::new(),
                addr6: String::new(),
                domain: "srv.example.com".into(),
                port_range_begin: Some(20000),
                port_range_end: Some(20100),
                observed_ip: "203.0.113.9".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        let server = response.server.expect("成功应答必须带回节点信息");
        assert_eq!(
            server.addr4, "",
            "客户端没给地址时不得回填 Signal 观察到的来源地址"
        );
        assert_eq!(server.domain, "srv.example.com");
        assert_eq!(server.port_range(), Some((20000, 20100)));

        let record = state
            .db
            .server_node("peer_srv")
            .await
            .expect("查记录")
            .expect("记录应存在");
        assert_eq!(record.token_account, "alice");
        assert_eq!(record.port_range(), Some((20000, 20100)));
        assert!(
            state.db.is_server_node("peer_srv").await.expect("查类型"),
            "登记后应被认作 server 节点"
        );
        let binding = state
            .db
            .binding_by_peer("peer_srv")
            .await
            .expect("查绑定")
            .expect("应已绑定到 token 的用户");
        assert_eq!(binding.account, "alice");
        assert_eq!(state.db.list_server_nodes().await.expect("列节点").len(), 1);
    }

    /// 节点类型查询：显式登记过的才是 `server`，其余一律 `node`（默认
    #[tokio::test]
    async fn node_info_reports_server_and_normal_nodes() {
        let state = AppState::test().await;
        state.set_signal_whitelist(signal_nodes_from("sig-1=https://127.0.0.1:8081"));
        state
            .db
            .create_user(
                "alice",
                "",
                "",
                storage::ROLE_VIP,
                0,
                "tk-alice",
                "",
                unix_now(),
            )
            .await
            .expect("建用户");
        let (status, _) = register_server_node(
            State(state.clone()),
            Json(ServerRegisterRequest {
                peer_id: "peer_srv".into(),
                signal_id: "sig-1".into(),
                token: "tk-alice".into(),
                addr4: "198.51.100.7".into(),
                addr6: String::new(),
                domain: String::new(),
                port_range_begin: Some(30000),
                port_range_end: Some(30010),
                observed_ip: "203.0.113.9".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, Json(response)) = node_info(
            State(state.clone()),
            Json(NodeInfoRequest {
                peer_ids: vec!["peer_srv".into(), "peer_plain".into()],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        let server = response
            .nodes
            .iter()
            .find(|entry| entry.peer_id == "peer_srv")
            .expect("应返回 Server 节点");
        assert_eq!(server.node_type, NODE_TYPE_SERVER);
        assert_eq!(server.addr4, "198.51.100.7");
        assert_eq!(server.port_range_begin, Some(30000));
        assert_eq!(server.port_range_end, Some(30010));
        let plain = response
            .nodes
            .iter()
            .find(|entry| entry.peer_id == "peer_plain")
            .expect("应返回普通节点");
        assert_eq!(plain.node_type, NODE_TYPE_NODE);
    }

    #[test]
    fn account_format_rejects_special_characters() {
        for good in ["abc", "user_1", "a-b-c", "Z9x"] {
            assert!(valid_account(good), "{good} 应合法");
        }
        for bad in [
            "",
            "ab",
            "a b",
            "user@x",
            "中文账号",
            "../etc",
            "a.b",
            "a/b",
            "abcdefghijklmnopqrstuvwxyz0123456",
        ] {
            assert!(!valid_account(bad), "{bad} 应非法");
        }
    }

    #[test]
    fn optional_phone_is_validated() {
        for good in ["", "13800138000", "+86 138-0013-8000", "(010) 12345678"] {
            assert!(valid_phone(good), "{good} 应合法");
        }
        for bad in [
            "abc",
            "12345",
            "13800138000<script>",
            "+",
            "1234567890123456789012345",
        ] {
            assert!(!valid_phone(bad), "{bad} 应非法");
        }
    }

    #[test]
    fn email_format_is_validated() {
        for good in ["a@b.co", "user@example.com", "user.name+tag@example.com"] {
            assert!(valid_email(good), "{good} 应合法");
        }
        for bad in ["", "a", "a@b", "a@.com", "a@b.", "a b@c.com", "a@@b.com"] {
            assert!(!valid_email(bad), "{bad} 应非法");
        }
    }

    #[tokio::test]
    async fn account_password_login_and_email_reset_flow() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let email = "alice-reset@example.com";
        let hash = storage::hash_password("secret123")?;
        state
            .db
            .create_user(
                "alice-reset",
                email,
                "",
                storage::ROLE_FREE,
                0,
                "alice-reset-token",
                &hash,
                unix_now(),
            )
            .await?;

        // 账号 + 口令登录。
        let (status, Json(login)) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_alice"),
            Json(UserLoginRequest {
                account: "alice-reset".into(),
                password: "secret123".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(login.success);
        assert_eq!(login.token.as_deref(), Some("alice-reset-token"));

        // 错误口令统一 401。
        let (status, _) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_alice"),
            Json(UserLoginRequest {
                account: "alice-reset".into(),
                password: "wrong".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // 邮箱发送验证码（测试环境 dry-run，直接返回 code）。
        let (status, Json(forgot)) = forgot_password(
            State(state.clone()),
            Json(ForgotPasswordRequest {
                email: email.into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let code = forgot.debug_code.expect("dry-run 应返回验证码");
        assert_eq!(code.len(), 6);

        // 错误验证码不通过。
        let wrong = if code == "000000" { "000001" } else { "000000" };
        let (status, _) = reset_password(
            State(state.clone()),
            Json(ResetPasswordRequest {
                email: email.into(),
                code: wrong.into(),
                password: "newsecret".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // 正确验证码重置成功，旧密码失效、新密码可登录。
        let (status, Json(reset)) = reset_password(
            State(state.clone()),
            Json(ResetPasswordRequest {
                email: email.into(),
                code: code.clone(),
                password: "newsecret".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(reset.success);
        let (status, _) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_alice"),
            Json(UserLoginRequest {
                account: "alice-reset".into(),
                password: "secret123".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, Json(login)) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_alice"),
            Json(UserLoginRequest {
                account: "alice-reset".into(),
                password: "newsecret".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(login.token.as_deref(), Some("alice-reset-token"));
        Ok(())
    }

    #[tokio::test]
    async fn peer_login_also_locks_after_five_failures() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (status, _) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "lockme".into(),
                password: "secret123".into(),
                email: "lockme@example.com".into(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        for _ in 0..5 {
            let (status, _) = login_peer_user(
                State(state.clone()),
                peer_headers("peer_lock"),
                Json(UserLoginRequest {
                    account: "lockme".into(),
                    password: "wrong".into(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        let (status, Json(login)) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_lock"),
            Json(UserLoginRequest {
                account: "lockme".into(),
                password: "secret123".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(!login.success);
        assert!(
            login.message.contains("分钟") || login.message.contains("minutes"),
            "{}",
            login.message
        );
        Ok(())
    }

    #[tokio::test]
    async fn registration_requires_a_valid_unique_email() -> anyhow::Result<()> {
        let state = AppState::test().await;
        let (status, _) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "no-mail".into(),
                password: "secret123".into(),
                email: String::new(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let (status, Json(first)) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "with-mail".into(),
                password: "secret123".into(),
                email: "with-mail@example.com".into(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(first.success);

        let (status, _) = register_user(
            State(state.clone()),
            HeaderMap::new(),
            None,
            Json(RegisterUserRequest {
                account: "other-mail".into(),
                password: "secret123".into(),
                email: "with-mail@example.com".into(),
                phone: String::new(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        Ok(())
    }
    #[test]
    fn wildcard_filter_supports_star_and_substring() {
        assert!(wildcard_match("edge-a20001", "edge*"));
        assert!(wildcard_match("edge-a20001", "*20001"));
        assert!(wildcard_match("edge-a20001", "edge*0001"));
        assert!(wildcard_match("VIP", "v*"));
        assert!(wildcard_match("anything", "*"));
        assert!(wildcard_match("abc", "b"), "无星号按子串匹配");
        assert!(!wildcard_match("edge-a20001", "server*"));
        assert!(!wildcard_match("edge-a20001", "edge*9999"));
        assert!(!wildcard_match("edge-a20001", "20001*"));
    }

    #[tokio::test]
    async fn admin_lists_filter_and_paginate_with_wildcards() {
        let state = AppState::test().await;
        for (account, role, email) in [
            ("alice", storage::ROLE_FREE, "alice@example.com"),
            ("alicia", storage::ROLE_VIP, "alicia@example.com"),
            ("bob", storage::ROLE_FREE, "bob@other.com"),
        ] {
            let (status, _) = create_user(
                State(state.clone()),
                Json(CreateUserRequest {
                    email: email.into(),
                    role: role.into(),
                    ..default_user(account)
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        // 过滤：不区分大小写 + * 通配，且只在指定字段里匹配。
        let (status, page) = parse_json::<serde_json::Value>(
            get_users_filtered(
                State(state.clone()),
                axum::extract::Query(AdminListQuery {
                    account: Some("ali*".into()),
                    email: Some("*example.com".into()),
                    ..Default::default()
                }),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["total"], 2);
        assert_eq!(page["users"].as_array().expect("users").len(), 2);
        let (_, paged) = parse_json::<serde_json::Value>(
            get_users_filtered(
                State(state.clone()),
                axum::extract::Query(AdminListQuery {
                    page: Some(2),
                    page_size: Some(2),
                    ..Default::default()
                }),
            )
            .await,
        )
        .await;
        assert_eq!(paged["total"], 3);
        assert_eq!(paged["page"], 2);
        assert_eq!(paged["page_size"], 2);
        assert_eq!(paged["users"].as_array().expect("users").len(), 1);
        let (_, role_filtered) = parse_json::<serde_json::Value>(
            get_users_filtered(
                State(state.clone()),
                axum::extract::Query(AdminListQuery {
                    keyword: Some("vip".into()),
                    ..Default::default()
                }),
            )
            .await,
        )
        .await;
        assert_eq!(role_filtered["total"], 1);
        assert_eq!(role_filtered["users"][0]["account"], "alicia");

        // 节点过滤：Peer ID / 账号 / 状态 / OS 通配。
        state
            .db
            .create_user("owner", "", "", storage::ROLE_SYSTEM, 0, "tk-owner", "", 1)
            .await
            .expect("建号");
        state
            .db
            .upsert_binding("edge-100", "owner", 1)
            .await
            .expect("绑定");
        state
            .db
            .upsert_binding("server-200", "owner", 1)
            .await
            .expect("绑定");
        state.online.insert(
            "edge-100".into(),
            PeerStateEvent {
                peer_id: "edge-100".into(),
                remote_ip: "10.0.0.1".into(),
                is_online: true,
                connected_at: 1,
                signal_id: String::new(),
            },
        );
        state.online.insert(
            "server-200".into(),
            PeerStateEvent {
                peer_id: "server-200".into(),
                remote_ip: "10.0.0.2".into(),
                is_online: false,
                connected_at: 1,
                signal_id: String::new(),
            },
        );
        state
            .db
            .create_user("admin", "", "", storage::ROLE_ADMIN, 0, "", "", 1)
            .await
            .expect("建管理员");
        let token = storage::sign_session(
            "admin",
            storage::ROLE_ADMIN,
            unix_now() + 3600,
            &state.session_secret,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("头"),
        );
        let (status, peers_page) = parse_json::<serde_json::Value>(
            get_peers_scoped_filtered(
                State(state.clone()),
                headers.clone(),
                axum::extract::Query(AdminListQuery {
                    peer_id: Some("edge*".into()),
                    status: Some("online".into()),
                    ..Default::default()
                }),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(peers_page["total"], 1);
        assert_eq!(peers_page["peers"][0]["peer_id"], "edge-100");
        let (_, no_match) = parse_json::<serde_json::Value>(
            get_peers_scoped_filtered(
                State(state.clone()),
                headers,
                axum::extract::Query(AdminListQuery {
                    account: Some("nobody*".into()),
                    ..Default::default()
                }),
            )
            .await,
        )
        .await;
        assert_eq!(no_match["total"], 0);
    }

    #[tokio::test]
    async fn disabled_user_blocks_bind_login_and_notifies_online_peers() {
        let state = AppState::test().await;
        let (status, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                token: "tk-alice".into(),
                password: "secret123".into(),
                ..default_user("alice")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!created.user.disabled);
        let (status, _) = bind_user(
            State(state.clone()),
            peer_headers("peer_a"),
            Json(BindUserRequest {
                token: "tk-alice".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        // 桩 Signal：接收 /peer_command，记录下发给 Peer 的命令。
        let received = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let received_clone = Arc::clone(&received);
        let signal = axum::Router::new().route(
            "/api/v1/internal/peer_command",
            post(move |axum::Json(payload): axum::Json<serde_json::Value>| {
                let received = Arc::clone(&received_clone);
                async move {
                    received.lock().expect("锁").push(payload);
                    axum::Json(serde_json::json!({ "success": true }))
                }
            }),
        );
        let base = stub_base(signal).await;
        state.set_signal_whitelist(signal_nodes_from(&format!("sig-1={base}")));
        state.online.insert(
            "peer_a".into(),
            PeerStateEvent {
                peer_id: "peer_a".into(),
                remote_ip: "10.0.0.1".into(),
                is_online: true,
                connected_at: 1,
                signal_id: "sig-1".into(),
            },
        );

        let (status, Json(response)) = disable_users(
            State(state.clone()),
            Json(BatchAccountsRequest {
                accounts: vec!["alice".into()],
                account: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert_eq!(response.updated, 1);
        assert_eq!(response.notified, 1, "在线 Peer 应立即被通知重启");
        {
            let commands = received.lock().expect("锁");
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0]["peer_id"], "peer_a");
            assert_eq!(commands[0]["command"], "restart");
        }

        let (_, Json(users)) = get_users(State(state.clone())).await;
        assert!(users[0].disabled, "列表必须显示为已禁用");

        let (status, Json(bound)) = bind_user(
            State(state.clone()),
            peer_headers("peer_b"),
            Json(BindUserRequest {
                token: "tk-alice".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!bound.success);
        assert!(
            bound.message.to_lowercase().contains("disabled") || bound.message.contains("禁用"),
            "{}",
            bound.message
        );
        let (status, Json(me)) = get_my_user(State(state.clone()), peer_headers("peer_a")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(me.user.is_none());
        let reason = check_peer_registration(&state, "peer_a", "tk-alice")
            .await
            .expect_err("禁用账号注册必须拒绝");
        assert!(
            reason.to_lowercase().contains("disabled") || reason.contains("禁用"),
            "{reason}"
        );
        let (status, Json(login)) = login_peer_user(
            State(state.clone()),
            peer_headers("peer_b"),
            Json(UserLoginRequest {
                account: "alice".into(),
                password: "secret123".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!login.success);

        let token = storage::sign_session(
            "alice",
            storage::ROLE_FREE,
            unix_now() + 3600,
            &state.session_secret,
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("头"),
        );
        assert_eq!(
            authenticate(&state, &headers).await,
            AuthOutcome::Unauthorized
        );

        // 重新启用后恢复登录/绑定能力。
        let (status, Json(enabled)) = enable_users(
            State(state.clone()),
            Json(BatchAccountsRequest {
                accounts: vec!["alice".into()],
                account: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(enabled.success);
        assert_eq!(enabled.updated, 1);
        let (status, _) = bind_user(
            State(state.clone()),
            peer_headers("peer_b"),
            Json(BindUserRequest {
                token: "tk-alice".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn bound_peer_limit_defaults_and_enforcement() {
        assert_eq!(default_max_peers_for_user_type("no_user"), 0);
        assert_eq!(default_max_peers_for_user_type("free_user"), 5);
        assert_eq!(default_max_peers_for_user_type("vip_user"), 10);
        assert_eq!(default_max_peers_for_user_type("enterprise_user"), 0);
        let state = AppState::test().await;
        assert_eq!(max_peers_for_user_type(&state, "no_user").await, 0);
        assert_eq!(max_peers_for_user_type(&state, "free_user").await, 5);
        assert_eq!(max_peers_for_user_type(&state, "vip_user").await, 10);
        assert_eq!(max_peers_for_user_type(&state, "enterprise_user").await, 0);
        let Json(view) = get_policy_max_peers(State(state.clone())).await;
        assert_eq!(
            (
                view.no_user,
                view.free_user,
                view.vip_user,
                view.enterprise_user
            ),
            (0, 5, 10, 0)
        );

        // no_user 固定 0 且不可修改。
        let (status, Json(saved)) = save_policy_max_peers(
            State(state.clone()),
            Json(SaveMaxPeersRequest {
                user_type: "no_user".into(),
                max_peers: 1,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!saved.success);
        assert_eq!(max_peers_for_user_type(&state, "no_user").await, 0);

        let (status, Json(saved)) = save_policy_max_peers(
            State(state.clone()),
            Json(SaveMaxPeersRequest {
                user_type: "free_user".into(),
                max_peers: 2,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert_eq!(max_peers_for_user_type(&state, "free_user").await, 2);

        for (account, role, token) in [
            ("freeuser", storage::ROLE_FREE, "tk-free"),
            ("vipuser", storage::ROLE_VIP, "tk-vip"),
        ] {
            let (status, _) = create_user(
                State(state.clone()),
                Json(CreateUserRequest {
                    role: role.into(),
                    token: token.into(),
                    ..default_user(account)
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        // Free 已被管理员设为 2：前两个 Peer 绑定成功，第三个被拒；原 Peer 重绑不占新名额。
        for peer in ["free-p1", "free-p2"] {
            let (status, _) = bind_user(
                State(state.clone()),
                peer_headers(peer),
                Json(BindUserRequest {
                    token: "tk-free".into(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "绑定 {peer} 应成功");
        }
        let (status, Json(rebound)) = bind_user(
            State(state.clone()),
            peer_headers("free-p1"),
            Json(BindUserRequest {
                token: "tk-free".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "同一 Peer 重绑不重复占额");
        assert!(rebound.success);
        let (status, Json(limited)) = bind_user(
            State(state.clone()),
            peer_headers("free-p3"),
            Json(BindUserRequest {
                token: "tk-free".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!limited.success);
        assert!(
            limited.message.contains("2"),
            "提示应包含上限: {}",
            limited.message
        );
        assert!(
            state
                .db
                .binding_by_peer("free-p3")
                .await
                .expect("查绑定")
                .is_none(),
            "超限绑定不得落库"
        );

        // VIP 默认 10：前 10 个成功，第 11 个失败。
        for index in 0..10 {
            let peer = format!("vip-p{index}");
            let (status, _) = bind_user(
                State(state.clone()),
                peer_headers(&peer),
                Json(BindUserRequest {
                    token: "tk-vip".into(),
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "VIP 第 {} 个绑定应成功", index + 1);
        }
        let (status, Json(limited)) = bind_user(
            State(state.clone()),
            peer_headers("vip-p10"),
            Json(BindUserRequest {
                token: "tk-vip".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!limited.success);
        // 0 = 不限：把 VIP 设为 0 后继续绑定成功。
        let (status, _) = save_policy_max_peers(
            State(state.clone()),
            Json(SaveMaxPeersRequest {
                user_type: "vip_user".into(),
                max_peers: 0,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = bind_user(
            State(state.clone()),
            peer_headers("vip-p10"),
            Json(BindUserRequest {
                token: "tk-vip".into(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "0 表示不限制");
    }

    #[tokio::test]
    async fn batch_delete_cleans_users_and_peers() {
        let state = AppState::test().await;
        for account in ["alice", "bob", "charlie"] {
            let (status, _) = create_user(State(state.clone()), Json(default_user(account))).await;
            assert_eq!(status, StatusCode::OK);
        }
        for (peer, account) in [("p1", "alice"), ("p2", "bob")] {
            state
                .db
                .upsert_binding(peer, account, 1)
                .await
                .expect("绑定");
            state
                .db
                .upsert_peer(peer, "10.0.0.1", true, 1)
                .await
                .expect("节点");
            state.online.insert(
                peer.into(),
                PeerStateEvent {
                    peer_id: peer.into(),
                    remote_ip: "10.0.0.1".into(),
                    is_online: false,
                    connected_at: 1,
                    signal_id: String::new(),
                },
            );
        }
        let (status, Json(response)) = batch_delete_peers(
            State(state.clone()),
            Json(BatchPeersRequest {
                peer_ids: vec!["p1".into(), "ghost".into(), "p1".into()],
                peer_id: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert_eq!(response.deleted, 1);
        assert_eq!(response.missing, vec!["ghost".to_string()]);
        assert!(state.db.binding_by_peer("p1").await.expect("查").is_none());
        assert!(state
            .db
            .list_peers()
            .await
            .expect("列")
            .iter()
            .all(|p| p.peer_id != "p1"));
        assert!(!state.online.contains_key("p1"));
        assert!(state.online.contains_key("p2"), "未选中的节点不受影响");

        let (status, Json(response)) = batch_delete_users(
            State(state.clone()),
            Json(BatchAccountsRequest {
                accounts: vec!["alice".into(), "bob".into()],
                account: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(response.success);
        assert_eq!(response.deleted, 2);
        let remaining = state.db.list_users().await.expect("列用户");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].account, "charlie");
        assert!(
            state.db.binding_by_peer("p2").await.expect("查").is_none(),
            "删除用户必须同时删除其绑定"
        );
    }
    #[tokio::test]
    async fn enterprise_user_has_vip_policy_and_unlimited_bindings() {
        let state = AppState::test().await;
        let vip = mock_policy("vip_user");
        let enterprise = mock_policy("enterprise_user");
        assert_eq!(enterprise.max_connections, vip.max_connections);
        assert_eq!(enterprise.max_publish_ports, vip.max_publish_ports);
        assert_eq!(enterprise.rate_limit_kbps, vip.rate_limit_kbps);
        assert_eq!(enterprise.relays, vip.relays);
        assert_eq!(enterprise.stuns, vip.stuns);
        assert_eq!(
            common::policy_user_type_for_role(storage::ROLE_ENTERPRISE),
            "enterprise_user"
        );

        // 未注册的套餐类型不能写入策略。
        let (status, Json(rejected)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "root".into(),
                max_connections: 1,
                max_publish_ports: 1,
                rate_limit_kbps: None,
                relays: None,
                stuns: None,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!rejected.success);

        let (status, Json(created)) = create_user(
            State(state.clone()),
            Json(CreateUserRequest {
                role: storage::ROLE_ENTERPRISE.into(),
                token: "tk-enterprise".into(),
                ..default_user("enterprise1")
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(created.user.role, storage::ROLE_ENTERPRISE);

        // 企业用户默认不限制绑定节点数：连续绑定 12 个都应成功。
        for index in 0..12 {
            let peer = format!("ent-p{index}");
            let (status, _) = bind_user(
                State(state.clone()),
                peer_headers(&peer),
                Json(BindUserRequest {
                    token: "tk-enterprise".into(),
                }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::OK,
                "企业用户第 {} 个绑定应成功",
                index + 1
            );
        }
        for index in 0..12 {
            let peer = format!("ent-p{index}");
            state.online.insert(
                peer.clone(),
                PeerStateEvent {
                    peer_id: peer,
                    remote_ip: "10.0.0.1".into(),
                    is_online: true,
                    connected_at: 1,
                    signal_id: String::new(),
                },
            );
        }
        assert!(account_is_vip_editable(&state, "enterprise1").await);
        assert!(check_binding_limit(
            &state,
            &state
                .db
                .user_by_account("enterprise1")
                .await
                .expect("查")
                .expect("存在"),
            Some("ent-p-new"),
        )
        .await
        .is_ok());

        let peers = peers_snapshot(&state, None).await;
        assert_eq!(peers.len(), 12);
        assert!(peers.iter().all(|peer| {
            peer.role == storage::ROLE_ENTERPRISE
                && peer.user_type == "enterprise_user"
                && peer.policy == "enterprise_user"
        }));

        // enterprise_user 策略可独立保存并读回。
        let (status, Json(saved)) = save_policy(
            State(state.clone()),
            Json(PolicySaveRequest {
                user_type: "enterprise_user".into(),
                max_connections: 321,
                max_publish_ports: 4,
                rate_limit_kbps: None,
                relays: Some(Vec::new()),
                stuns: Some(common::default_stun_servers()),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert_eq!(saved.policy.max_connections, 321);
        let Json(loaded) =
            get_policy(State(state.clone()), policy_headers("enterprise_user")).await;
        assert_eq!(loaded.max_connections, 321);
        assert_eq!(loaded.max_publish_ports, 4);
        let Json(vip_loaded) = get_policy(State(state.clone()), policy_headers("vip_user")).await;
        assert_eq!(
            vip_loaded.max_connections, 0,
            "保存企业策略不能影响 VIP 默认值"
        );

        // 企业用户绑定节点数默认 0（不限），且管理端可调整。
        let (status, Json(saved)) = save_policy_max_peers(
            State(state.clone()),
            Json(SaveMaxPeersRequest {
                user_type: "enterprise_user".into(),
                max_peers: 3,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(saved.success);
        assert_eq!(max_peers_for_user_type(&state, "enterprise_user").await, 3);
    }
}
