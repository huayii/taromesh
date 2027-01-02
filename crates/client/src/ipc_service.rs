//! 守护进程侧的 IPC 服务：把 GUI 的命令分发到服务管理器 / 数据库 /

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use client::bandwidth::BandwidthSupervisor;
use client::proxy::{LoopOutbox, ProxyFrame, RouteTarget, RoutedFrame};
use client::service_manager::ServiceManager;
use client::storage::{service_state, AccessService, Database, PublishService};
use client::wireguard::runtime::{WireGuardRuntime, WireGuardStatus};
use common::i18n::{tf, tr};
use ipc::{IpcCommand, IpcHandler, IpcRequest, IpcResult};
use shared_control::protocol::SignalMessage;
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::signal::{
    web_request, web_request_with_headers, web_request_with_timeout, PendingWeb, WebRelay,
};

/// 在途的测速探针：`peer_id` → (发起时刻, 应答通道)。
pub type LatencyProbes = Arc<Mutex<HashMap<String, (Instant, oneshot::Sender<u64>)>>>;

/// 测速探针用的服务 ID：对端照常应答，不要求真有这个服务。
pub const LATENCY_PROBE_SERVICE_ID: &str = "__ipc_latency_probe__";

/// 测速等待应答的上限。
const LATENCY_TIMEOUT: Duration = Duration::from_secs(3);

/// 守护进程侧的 IPC 服务。
pub struct DaemonIpc {
    inner: Arc<Inner>,
}

/// Server 节点端口自检所需的静态配置（来自 config.ini，启动时快照）。
#[derive(Debug, Clone, Default)]
pub struct ServerCheckConfig {
    /// `[Server]` 入口端口范围（含首尾）。
    pub port_range: Option<(u16, u16)>,
    /// `[Http] http_listen`（`host:port`）。
    pub http_listen: String,
    /// `[Http] https_listen`（`host:port`）。
    pub https_listen: String,
    /// `[Turn] udp_listen`（`host:port`）。
    pub turn_udp_listen: String,
    /// `[Turn] tcp_listen`（`host:port`）。
    pub turn_tcp_listen: String,
    /// `[Turn] relay_port_begin/end`（本进程自己的 UDP 端口段）。
    pub turn_relay_range: Option<(u16, u16)>,
    /// 对外发布的 IPv4 / IPv6 / 域名（用于展示与控制面回探）。
    pub addr4: String,
    pub addr6: String,
    pub domain: String,
    /// 配置文件路径；检测时重新读取，避免“刚保存但没重启”时仍按旧范围
    pub config_path: Option<std::path::PathBuf>,
}

impl ServerCheckConfig {
    /// 用磁盘上的最新 config.ini 覆盖端口相关字段（地址保持运行期值）。
    fn refreshed(&self) -> Self {
        let Some(path) = self.config_path.as_ref() else {
            return self.clone();
        };
        let Ok(config) = appconfig::Config::load(path) else {
            return self.clone();
        };
        Self {
            port_range: config.server.port_range(),
            http_listen: config.http.http_listen,
            https_listen: config.http.https_listen,
            turn_udp_listen: config.turn.udp_listen,
            turn_tcp_listen: config.turn.tcp_listen,
            turn_relay_range: Some((config.turn.relay_port_begin, config.turn.relay_port_end))
                .filter(|(begin, end)| *begin > 0 && begin <= end),
            addr4: self.addr4.clone(),
            addr6: self.addr6.clone(),
            domain: if config.server.domain.trim().is_empty() {
                self.domain.clone()
            } else {
                config.server.domain.trim().to_owned()
            },
            config_path: self.config_path.clone(),
        }
    }
}

struct Inner {
    /// 本端 Peer ID。
    peer_id: String,
    /// 服务管理器（服务列表、组网、黑名单状态机）。
    service_manager: ServiceManager,
    /// 本地数据库（黑名单、密码、自定义服务器）。
    database: Database,
    /// 本端远程桌面共享目录（文件传输窗口的本地根目录）。
    rdp_shared_dir: std::path::PathBuf,
    /// 带宽统计（速度反馈开关）。
    bandwidth: Arc<BandwidthSupervisor>,
    /// 节点流量规则（只约束本节点转发的发布服务）。
    traffic: Arc<client::traffic::TrafficManager>,
    /// 组网运行时（WireGuard 状态）。
    wireguard: Arc<WireGuardRuntime>,
    /// 当前绑定的账号。
    bound_account: Arc<std::sync::Mutex<Option<String>>>,
    /// 当前生效的用户策略（发布服务数量上限等）。
    policy_manager: Arc<client::policy::PolicyManager>,
    /// 经信令中转发 Web 请求（用户绑定、节点列表、服务器列表）。
    ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
    pending_web: PendingWeb,
    /// 数据面出站（测速探针）。
    proxy_out_tx: Arc<LoopOutbox>,
    /// 在途测速探针。
    latency_probes: LatencyProbes,
    /// 重启通知：GUI 改完配置（换用户等）后让它退出，由服务管理器拉起。
    restart: Arc<tokio::sync::Notify>,
    /// 退出通知（GUI 的 Shutdown 命令）。
    shutdown: Arc<tokio::sync::Notify>,
    /// 发布服务变更"立即刷新"通知：GUI 新增/修改/恢复发布后，不必干等
    refresh_wake: Arc<tokio::sync::Notify>,
    /// 一次性强制断开集合（peer_id）。事件循环下一轮刷新会把它们当作
    force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 被动端远程桌面“断开”：只关闭该 Peer 访问本机 `_rdp` 的代理会话，
    rdp_force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// 动态发布入口的关闭句柄：`peer_id\\0service_id` → 监听任务。
    served_listeners: Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
    /// 需要在下一轮事件循环中从 `dynamic_entries` 删除的服务 ID。
    dynamic_drop: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    /// Server 节点端口自检的静态配置。
    server_check: Arc<ServerCheckConfig>,
}

impl DaemonIpc {
    /// 组装 IPC 服务。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        peer_id: String,
        service_manager: ServiceManager,
        database: Database,
        rdp_shared_dir: std::path::PathBuf,
        bandwidth: Arc<BandwidthSupervisor>,
        traffic: Arc<client::traffic::TrafficManager>,
        wireguard: Arc<WireGuardRuntime>,
        bound_account: Arc<std::sync::Mutex<Option<String>>>,
        policy_manager: Arc<client::policy::PolicyManager>,
        ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
        pending_web: PendingWeb,
        proxy_out_tx: Arc<LoopOutbox>,
        latency_probes: LatencyProbes,
        shutdown: Arc<tokio::sync::Notify>,
        restart: Arc<tokio::sync::Notify>,
        refresh_wake: Arc<tokio::sync::Notify>,
        force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        rdp_force_disconnect: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        served_listeners: Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
        dynamic_drop: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        server_check: Arc<ServerCheckConfig>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                peer_id,
                service_manager,
                database,
                rdp_shared_dir,
                bandwidth,
                traffic,
                wireguard,
                bound_account,
                policy_manager,
                ws_out_tx,
                pending_web,
                proxy_out_tx,
                latency_probes,
                shutdown,
                restart,
                refresh_wake,
                force_disconnect,
                rdp_force_disconnect,
                served_listeners,
                dynamic_drop,
                server_check,
            }),
        }
    }
}

impl IpcHandler for DaemonIpc {
    fn handle(&self, request: IpcRequest) -> ipc::HandlerFuture {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { handle_command(&inner, request.command).await })
    }
}

/// GUI 一开机就能连上，哪怕信令还没连上），真正的业务处理器要等守护
pub struct DeferredHandler {
    inner: Arc<std::sync::RwLock<Option<Arc<dyn IpcHandler>>>>,
}

impl DeferredHandler {
    /// 新建一个尚未装好处理器的转发器。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// 装上真正的处理器（守护进程就绪时调用）。
    pub fn install(&self, handler: Arc<dyn IpcHandler>) {
        if let Ok(mut guard) = self.inner.write() {
            *guard = Some(handler);
        }
    }
}

impl Default for DeferredHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl IpcHandler for DeferredHandler {
    fn handle(&self, request: IpcRequest) -> ipc::HandlerFuture {
        let handler = self.inner.read().ok().and_then(|guard| guard.clone());
        Box::pin(async move {
            match handler {
                Some(handler) => handler.handle(request).await,
                None => Err(tr("The daemon is starting, please wait").to_owned()),
            }
        })
    }
}

/// 命令分发。
async fn handle_command(inner: &Arc<Inner>, command: IpcCommand) -> IpcResult {
    match command {
        IpcCommand::Hello { version } => Ok(serde_json::json!({ "version": version })),
        IpcCommand::Status => status(inner).await,
        IpcCommand::ProbeServer => probe_server(inner).await,
        IpcCommand::Branding => Ok(serde_json::json!({
            "branding": crate::branding::get().unwrap_or_else(crate::branding::defaults),
        })),
        IpcCommand::ListPassiveServices => list_passive_services(inner).await,
        IpcCommand::ListPublishServices => list_publish_services(inner).await,
        IpcCommand::AddPublishService {
            name,
            proto,
            localaddr,
            localport,
            remotepeerid,
            remoteport,
            domains,
        } => {
            add_publish_service(
                inner,
                name,
                proto,
                localaddr,
                localport,
                remotepeerid,
                remoteport,
                domains,
            )
            .await
        }
        IpcCommand::UpdatePublishService {
            id,
            name,
            proto,
            localaddr,
            localport,
            remotepeerid,
            remoteport,
            domains,
        } => {
            update_publish_service(
                inner,
                id,
                name,
                proto,
                localaddr,
                localport,
                remotepeerid,
                remoteport,
                domains,
            )
            .await
        }
        IpcCommand::DeletePublishService { id } => delete_publish_service(inner, &id).await,
        IpcCommand::SetPublishServiceEnabled { id, enabled } => {
            set_publish_service_enabled(inner, &id, enabled).await
        }
        IpcCommand::ListAccessServices => list_access_services(inner).await,
        IpcCommand::ListBlacklist => list_blacklist(inner).await,
        IpcCommand::AddBlacklist { peer_id, reason } => {
            add_blacklist(inner, &peer_id, &reason).await
        }
        IpcCommand::RemoveBlacklist { peer_id } => remove_blacklist(inner, &peer_id).await,
        IpcCommand::DisconnectPeer { peer_id } => disconnect_peer(inner, &peer_id).await,
        IpcCommand::GetAccessControl => get_access_control(inner).await,
        IpcCommand::SetAccessControl {
            blacklist_enabled,
            whitelist_enabled,
        } => set_access_control(inner, blacklist_enabled, whitelist_enabled).await,
        IpcCommand::ListWhitelist => list_whitelist(inner).await,
        IpcCommand::AddWhitelist { peer_id, reason } => {
            add_whitelist(inner, &peer_id, &reason).await
        }
        IpcCommand::RemoveWhitelist { peer_id } => remove_whitelist(inner, &peer_id).await,
        IpcCommand::WireGuardStatus => wireguard_status(inner).await,
        IpcCommand::JoinMesh {
            service_id,
            password,
            name,
        } => join_mesh(inner, &service_id, &password, &name).await,
        IpcCommand::LeaveMesh { service_id } => leave_mesh(inner, &service_id).await,
        IpcCommand::ForgetMesh { service_id } => forget_mesh(inner, &service_id).await,
        IpcCommand::RenameAccessService { id, name } => {
            rename_access_service(inner, id, &name).await
        }
        IpcCommand::ListMeshPeers => list_mesh_peers(inner).await,
        IpcCommand::VpnRoutes => vpn_routes(inner).await,
        IpcCommand::SetMeshAllowIps { peer_id, allowips } => {
            set_mesh_allow_ips(inner, &peer_id, &allowips).await
        }
        IpcCommand::BandwidthRates => Ok(serde_json::json!({
            "services": inner
                .bandwidth
                .latest_rates()
                .into_iter()
                .map(|(kind, service_id, up, down)| serde_json::json!({
                    "kind": kind.as_str(),
                    "service_id": service_id,
                    "up": up,
                    "down": down,
                }))
                .collect::<Vec<_>>(),
        })),
        IpcCommand::ListTrafficRules => Ok(serde_json::json!({
            "rules": inner.traffic.rules(),
            "revision": inner.traffic.revision(),
            "enabled": inner.traffic.is_enabled(),
        })),
        IpcCommand::ReplaceTrafficRules {
            rules,
            expected_revision,
        } => {
            let rules = traffic_policy::RuleSet::new(rules).map_err(|error| error.to_string())?;
            let revision = inner.traffic.replace_rules(rules, expected_revision)?;
            Ok(serde_json::json!({ "rules": inner.traffic.rules(), "revision": revision }))
        }
        IpcCommand::TrafficUsage => Ok(serde_json::json!({
            "usage": inner.traffic.usage(),
            "peers": inner.traffic.peer_traffic(),
        })),
        IpcCommand::ListTrafficVipPeers => Ok(serde_json::json!({
            "peers": inner.traffic.vip_peers(),
        })),
        IpcCommand::UpdateWireGuardPassword { password } => {
            update_wireguard_password(inner, &password).await
        }
        IpcCommand::SetWireGuardPushRoutes { routes } => {
            set_wireguard_push_routes(inner, &routes).await
        }
        IpcCommand::RdpStatus => rdp_status(inner).await,
        IpcCommand::RdpConnect {
            service_id,
            password,
            name,
        } => rdp_connect(inner, &service_id, &password, &name).await,
        IpcCommand::RdpDisconnect { session_id } => rdp_disconnect(inner, &session_id).await,
        IpcCommand::RdpUpdatePassword { password } => rdp_update_password(inner, &password).await,
        IpcCommand::RdpSetProfile {
            max_width,
            quality,
            fps,
        } => rdp_set_profile(inner, max_width, quality, fps).await,
        IpcCommand::RdpRecent => rdp_recent(inner).await,
        IpcCommand::RdpForgetRecent { service_id } => rdp_forget_recent(inner, &service_id).await,
        IpcCommand::RenameRdpRecent { service_id, name } => {
            rename_rdp_recent(inner, &service_id, &name).await
        }
        IpcCommand::BindUser { token } => bind_user(inner, &token).await,
        IpcCommand::LoginUser { account, password } => login_user(inner, &account, &password).await,
        IpcCommand::ForgotPassword { email } => forgot_password(inner, &email).await,
        IpcCommand::ResetPassword {
            email,
            code,
            password,
        } => reset_password(inner, &email, &code, &password).await,
        IpcCommand::UpdateUserEmail { email } => update_user_email(inner, &email).await,
        IpcCommand::RegisterUser {
            account,
            password,
            email,
            phone,
        } => register_user(inner, &account, &password, &email, &phone).await,
        IpcCommand::Restart => restart(inner).await,
        IpcCommand::CurrentUser => current_user_info(inner).await,
        IpcCommand::ListUserNodes { token } => list_user_nodes(inner, &token).await,
        IpcCommand::ListServers => list_servers(inner).await,
        IpcCommand::ListServedPublishes => list_served_publishes(inner).await,
        IpcCommand::UpdateServedPublish {
            peer_id,
            service_id,
            remote_port,
            cname,
        } => update_served_publish(inner, &peer_id, &service_id, remote_port, cname).await,
        IpcCommand::ListAuditLogs {
            from,
            to,
            actor_id,
            event_category,
            page,
            page_size,
        } => list_audit_logs(inner, from, to, actor_id, event_category, page, page_size).await,
        IpcCommand::ListCustomServers => list_custom_servers(inner).await,
        IpcCommand::AddCustomServer { peer_id, label } => {
            add_custom_server(inner, &peer_id, &label).await
        }
        IpcCommand::RemoveCustomServer { peer_id } => remove_custom_server(inner, &peer_id).await,
        IpcCommand::MeasureLatency { peer_id } => measure_latency(inner, &peer_id).await,
        IpcCommand::SetSpeedFeedback { enabled } => set_speed_feedback(inner, enabled).await,
        IpcCommand::DetectServerAddress => detect_server_address().await,
        IpcCommand::CheckServerPorts => check_server_ports(inner).await,
        IpcCommand::Shutdown => {
            inner.shutdown.notify_waiters();
            Ok(serde_json::json!({ "shutdown": true }))
        }
        // 托盘控制通道专用：走到守护进程说明没有托盘在跑，如实回一个
        IpcCommand::ShowTray => Ok(serde_json::json!({ "shown": false, "reason": "no_tray" })),
        // 托盘控制通道专用：守护进程不执行更新。
        IpcCommand::ApplyUpdate => Err("ApplyUpdate 只能发送给 taromesh-tray".to_owned()),
    }
}

/// 守护进程的整体状态。
async fn status(inner: &Arc<Inner>) -> IpcResult {
    let wireguard = describe_wireguard(&inner.wireguard.status().await);
    // Server 模式：把本机对外地址一并给 GUI，便于“发布到本机”显示可访问地址
    // （发布目标是本机时没有远端 Server 条目可查）。
    let server = if inner.service_manager.server_node_enabled() {
        let range = inner.server_check.port_range;
        serde_json::json!({
            "addr4": inner.server_check.addr4,
            "addr6": inner.server_check.addr6,
            "domain": inner.server_check.domain,
            "port_range_begin": range.map(|(begin, _)| begin),
            "port_range_end": range.map(|(_, end)| end),
        })
    } else {
        serde_json::Value::Null
    };
    Ok(serde_json::json!({
        "peer_id": inner.peer_id,
        "wireguard": wireguard,
        "public_ip": crate::signal::public_ip(),
        "speed_feedback": inner.bandwidth.tracker().is_enabled(),
        "account": inner.bound_account.lock().ok().and_then(|value| value.clone()),
        "server": server,
    }))
}

/// 测试控制面（Signal + Web Server）连通性。
async fn probe_server(inner: &Arc<Inner>) -> IpcResult {
    let started = std::time::Instant::now();
    let (status, text) = web_request_with_timeout(
        &inner.ws_out_tx,
        &inner.pending_web,
        "GET",
        "/api/v1/support",
        "",
        std::time::Duration::from_secs(2),
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to connect to the server: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        return Err(crate::friendly_error::relay_error(status, &text));
    }
    Ok(serde_json::json!({
        "ok": true,
        "latency_ms": started.elapsed().as_millis() as u64,
    }))
}

/// 被动服务列表（含 `_wireguard` 的 9 位 ID 与访问密码）。
async fn list_passive_services(inner: &Arc<Inner>) -> IpcResult {
    let services = inner.service_manager.passive_services().await;
    Ok(serde_json::json!({
        "services": services
            .into_iter()
            .map(|service| serde_json::json!({
                "id": service.id,
                "name": service.name,
                "proto": service.proto,
                "localaddr": service.localaddr,
                "localport": service.localport,
                "password": service.password,
                "is_published": service.is_published,
                "state": service.state,
                "is_wireguard": client::wireguard::exinfo::is_wireguard_service(&service.name),
                "is_rdp": client::rdp::is_rdp_service(&service.name),
                // 组网服务额外给出「推送给主动接入方的默认允许网段」。
                "push_routes": if client::wireguard::exinfo::is_wireguard_service(&service.name) {
                    client::wireguard::exinfo::WireGuardExInfo::from_exinfo(&service.exinfo)
                        .map(|info| info.push_routes)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                },
            }))
            .collect::<Vec<_>>(),
    }))
}

/// 发布服务列表。
async fn list_publish_services(inner: &Arc<Inner>) -> IpcResult {
    let services = inner.service_manager.publish_services().await;
    Ok(serde_json::json!({
        "services": services
            .into_iter()
            .map(|service| serde_json::json!({
                "id": service.id,
                "name": service.name,
                "proto": service.proto,
                "localaddr": service.localaddr,
                "localport": service.localport,
                "remotepeerid": service.remotepeerid,
                "remoteport": service.remoteport,
                "state": service.state,
                "disabled": service.disabled != 0,
                "last_error": service.last_error,
                "updated_at": service.updated_at,
                "cname": service.cname,
                "domain": service.domain,
                "web_port": service.web_port,
                "custom_domains": service
                    .custom_domains
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>(),
    }))
}

/// 校验并归一化发布服务参数（空地址默认回环；协议只允许 tcp/udp）。
fn normalize_publish(
    name: &str,
    proto: &str,
    localaddr: &str,
    localport: u16,
    remotepeerid: &str,
    remoteport: u16,
) -> Result<(String, String, String, u16, String, u16), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(tr("Service name cannot be empty").to_owned());
    }
    let proto = proto.trim().to_ascii_lowercase();
    if !matches!(proto.as_str(), "tcp" | "udp") && !common::is_web_publish_proto(&proto) {
        return Err(tf(
            "Unsupported protocol: {proto} (only tcp / udp / http / https / ws / wss are supported)",
            &[("proto", &proto)],
        ));
    }
    if localport == 0 {
        return Err(
            tr("Local port cannot be 0 (enter the local service port to publish)").to_owned(),
        );
    }
    let localaddr = {
        let value = localaddr.trim();
        if value.is_empty() {
            "127.0.0.1".to_owned()
        } else {
            value.to_owned()
        }
    };
    if localaddr.parse::<std::net::IpAddr>().is_err() {
        return Err(tf(
            "Local address is not a valid IP: {localaddr}",
            &[("localaddr", &localaddr)],
        ));
    }
    let remotepeerid = remotepeerid.trim();
    if remotepeerid.is_empty() {
        return Err(tr("Please select a publish target (Server node)").to_owned());
    }
    Ok((
        name.to_owned(),
        proto,
        localaddr,
        localport,
        remotepeerid.to_owned(),
        remoteport,
    ))
}

/// 归一化发布表单里的自定义域名：只有走泛域名入口的协议
/// （HTTP/HTTPS/WS/WSS）允许，逐个校验并去重。
fn normalize_publish_domains(proto: &str, domains: Vec<String>) -> Result<Vec<String>, String> {
    if domains.is_empty() {
        return Ok(Vec::new());
    }
    if !common::is_web_publish_proto(proto) {
        return Err(tr("Only HTTP/HTTPS/WS/WSS publishing can bind custom domains").to_owned());
    }
    let mut normalized: Vec<String> = Vec::new();
    for raw in domains {
        let Some(domain) = common::normalize_custom_domain(&raw) else {
            return Err(tf("Invalid custom domain: {domain}", &[("domain", &raw)]));
        };
        if !normalized.contains(&domain) {
            normalized.push(domain);
        }
    }
    Ok(normalized)
}

/// 新增一条发布服务。
#[allow(clippy::too_many_arguments)]
async fn add_publish_service(
    inner: &Arc<Inner>,
    name: String,
    proto: String,
    localaddr: String,
    localport: u16,
    remotepeerid: String,
    remoteport: u16,
    domains: Vec<String>,
) -> IpcResult {
    let (name, proto, localaddr, localport, remotepeerid, remoteport) = normalize_publish(
        &name,
        &proto,
        &localaddr,
        localport,
        &remotepeerid,
        remoteport,
    )?;
    let custom_domains = normalize_publish_domains(&proto, domains)?;
    // 发布目标可以是本机：等价本地端口转发（不建 P2P 通道），由
    // `ServiceManager::ensure_publish_target_is_server` 校验本进程是否具备
    // Server 节点能力（clientd）。
    // 发布端口上限**只对官方 Server（system_server 名下）生效**；用户自己
    let max_publish_ports = inner.policy_manager.policy().max_publish_ports;
    if max_publish_ports > 0 && is_official_server(inner, &remotepeerid).await {
        let current = inner.service_manager.publish_services().await.len();
        if (current as u32) >= max_publish_ports {
            return Err(tf(
                "The number of services published to official Servers has reached the current policy limit ({max_publish_ports}). Self-hosted Servers are not subject to this limit; upgrading your plan raises the limit.",
                &[("max_publish_ports", &max_publish_ports.to_string())],
            ));
        }
    }
    let service = PublishService {
        id: format!("pub-{}", uuid::Uuid::new_v4().simple()),
        name,
        proto,
        localaddr,
        localport: i64::from(localport),
        remotepeerid,
        remoteport: i64::from(remoteport),
        state: service_state::DISCONNECTED.to_owned(),
        disabled: 0,
        last_error: String::new(),
        updated_at: 0,
        cname: String::new(),
        domain: String::new(),
        web_port: 0,
        custom_domains: custom_domains.join(","),
    };
    let id = inner
        .service_manager
        .add_publish_service(service)
        .await
        .map_err(|error| {
            tf(
                "Failed to create the publish service: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?;
    // 立刻触发一次在线状态刷新/建链，不用等 15 秒周期。
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "id": id }))
}

/// 修改一条发布服务。
#[allow(clippy::too_many_arguments)]
async fn update_publish_service(
    inner: &Arc<Inner>,
    id: String,
    name: String,
    proto: String,
    localaddr: String,
    localport: u16,
    remotepeerid: String,
    remoteport: u16,
    domains: Vec<String>,
) -> IpcResult {
    let (name, proto, localaddr, localport, remotepeerid, remoteport) = normalize_publish(
        &name,
        &proto,
        &localaddr,
        localport,
        &remotepeerid,
        remoteport,
    )?;
    let custom_domains = normalize_publish_domains(&proto, domains)?;
    // 发布目标可以是本机：等价本地端口转发（不建 P2P 通道），由
    // `ServiceManager::ensure_publish_target_is_server` 校验本进程是否具备
    // Server 节点能力（clientd）。
    let existing = inner
        .service_manager
        .publish_service(id.trim())
        .await
        .ok_or_else(|| tf("Publish service does not exist: {id}", &[("id", &id)]))?;
    // 改到官方 Server 时同样受发布端口上限约束（自有 Server 不限）。
    let max_publish_ports = inner.policy_manager.policy().max_publish_ports;
    if max_publish_ports > 0
        && remotepeerid != existing.remotepeerid
        && is_official_server(inner, &remotepeerid).await
    {
        let current = inner
            .service_manager
            .publish_services()
            .await
            .iter()
            .filter(|service| service.id != existing.id)
            .count();
        if (current as u32) >= max_publish_ports {
            return Err(tf(
                "The number of services published to official Servers has reached the current policy limit ({max_publish_ports}). Self-hosted Servers are not subject to this limit.",
                &[("max_publish_ports", &max_publish_ports.to_string())],
            ));
        }
    }
    let updated = PublishService {
        name,
        proto,
        localaddr,
        localport: i64::from(localport),
        remotepeerid,
        remoteport: i64::from(remoteport),
        // 改配置后重新发布：状态回落，成功后会再次 Connected 并回填端口。
        state: service_state::DISCONNECTED.to_owned(),
        last_error: String::new(),
        custom_domains: custom_domains.join(","),
        ..existing
    };
    inner
        .service_manager
        .update_publish_service(updated)
        .await
        .map_err(|error| {
            tf(
                "Failed to modify the publish service: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?
        .ok_or_else(|| tf("Publish service does not exist: {id}", &[("id", &id)]))?;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "id": id }))
}

/// 删除一条发布服务。
async fn delete_publish_service(inner: &Arc<Inner>, id: &str) -> IpcResult {
    let id = id.trim();
    let service = inner.service_manager.publish_service(id).await;
    let removed = inner
        .service_manager
        .remove_publish_service(id)
        .await
        .map_err(|error| {
            tf(
                "Failed to delete the publish service: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?;
    // 通知远端 Server 清理“经我发布”记录；通知丢失不影响本地删除。
    if let Some(service) = service {
        if removed && service.remotepeerid != inner.peer_id {
            let sent = inner.proxy_out_tx.send(RoutedFrame {
                target: RouteTarget::Peer(service.remotepeerid.clone()),
                frame: ProxyFrame::PublishRemove {
                    service_id: id.to_owned(),
                },
            });
            if !sent {
                warn!(service_id = id, target = %service.remotepeerid, "PublishRemove 通知未送出");
            }
        }
    }
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "id": id, "deleted": removed }))
}

/// 停止/恢复一条发布服务。
async fn set_publish_service_enabled(inner: &Arc<Inner>, id: &str, enabled: bool) -> IpcResult {
    let service = inner
        .service_manager
        .set_publish_enabled(id.trim(), enabled)
        .await
        .map_err(|error| {
            tf(
                "Failed to update the publish service: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?
        .ok_or_else(|| tf("Publish service does not exist: {id}", &[("id", &id)]))?;
    if enabled {
        inner.refresh_wake.notify_one();
    } else if service.remotepeerid == inner.peer_id {
        // 发布到本机：没有可通知的远端，但要立即关掉本地入口。
        inner.refresh_wake.notify_one();
    } else {
        // **停止发布必须通知远端 Server**：只在本地把 `disabled` 置 1 并
        let service_id = id.trim().to_owned();
        let sent = inner.proxy_out_tx.send(RoutedFrame {
            target: RouteTarget::Peer(service.remotepeerid.clone()),
            frame: ProxyFrame::PublishRemove {
                service_id: service_id.clone(),
            },
        });
        if !sent {
            warn!(
                %service_id,
                target = %service.remotepeerid,
                "停止发布的 PublishRemove 通知未送出（对端可能仍保留入口）"
            );
        }
    }
    Ok(serde_json::json!({
        "id": id,
        "enabled": enabled,
        "state": service.state,
    }))
}

fn is_rdp_access(service: &AccessService) -> bool {
    service.exinfo.contains("\"kind\":\"rdp\"")
}

async fn list_access_services(inner: &Arc<Inner>) -> IpcResult {
    if !inner.service_manager.wireguard_module_enabled() {
        return Ok(serde_json::json!({ "services": [] }));
    }
    let services = inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|service| !is_rdp_access(service));
    let mut entries = Vec::new();
    for service in services {
        let peer_id = inner
            .service_manager
            .access_route(service.id)
            .await
            .unwrap_or_default();
        entries.push(serde_json::json!({
            "id": service.id,
            "name": service.name,
            "passive_service_id": service.passive_service_id,
            "local_port": service.local_port,
            "state": service.state,
            "peer_id": peer_id,
            "password": service.password,
            "updated_at": service.updated_at,
        }));
    }
    Ok(serde_json::json!({ "services": entries }))
}

/// 当前参与组网的对端（主动 + 被动两侧）。
fn include_passive_peer(public_key: &str, live: bool, has_wg_peer: bool) -> bool {
    if public_key.trim().is_empty() {
        live
    } else {
        has_wg_peer
    }
}

/// 主机系统 VPN 需要路由的远端网段。移动端把返回的每个 CIDR 加入系统 VPN 路由，
/// 对端 LAN 的流量才会进入 TUN；基础虚拟网段 `100.64.0.0/10` 由宿主固定添加。
async fn vpn_routes(inner: &Arc<Inner>) -> IpcResult {
    if !inner.service_manager.wireguard_module_enabled() {
        return Ok(serde_json::json!({ "routes": [] }));
    }
    let access_services = inner.service_manager.access_services().await;
    let access_exinfos: Vec<&str> = access_services
        .iter()
        .filter(|service| !is_rdp_access(service))
        .filter(|service| {
            service.state == service_state::CONNECTED || service.state == service_state::CONNECTING
        })
        .map(|service| service.exinfo.as_str())
        .collect();
    let host_exinfo =
        client::wireguard::bootstrap::existing_wireguard(inner.service_manager.database())
            .await
            .ok()
            .flatten()
            .map(|service| service.exinfo);
    let live_peer_ids: Vec<String> = client::mesh_state::snapshot()
        .into_iter()
        .filter(|peer| peer.live)
        .map(|peer| peer.peer_id)
        .collect();
    let live_peer_refs: Vec<&str> = live_peer_ids.iter().map(String::as_str).collect();
    let routes = client::wireguard::vpn_routes::collect_active_remote_routes(
        &access_exinfos,
        host_exinfo.as_deref(),
        &live_peer_refs,
    );
    Ok(serde_json::json!({ "routes": routes }))
}

async fn list_mesh_peers(inner: &Arc<Inner>) -> IpcResult {
    if !inner.service_manager.wireguard_module_enabled() {
        return Ok(serde_json::json!({ "peers": [] }));
    }
    let access_rows: Vec<AccessService> = inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|service| !is_rdp_access(service))
        .collect();
    let mut routes = std::collections::HashMap::new();
    for row in &access_rows {
        routes.insert(
            row.id,
            inner
                .service_manager
                .access_route(row.id)
                .await
                .unwrap_or_default(),
        );
    }
    // 被动方的"允许网段"覆盖值存在 `_wireguard` 的 exinfo 里。
    let host_allowips =
        client::wireguard::bootstrap::existing_wireguard(inner.service_manager.database())
            .await
            .ok()
            .flatten()
            .and_then(|service| {
                client::wireguard::WireGuardExInfo::from_exinfo(&service.exinfo).ok()
            });
    let active =
        |state: &str| state == service_state::CONNECTED || state == service_state::CONNECTING;

    let mut entries: Vec<serde_json::Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let snapshot = client::mesh_state::snapshot();
    tracing::info!(count = snapshot.len(), "mesh_peers 快照");
    for peer in snapshot {
        // 同一个 Peer 可能对应**多条**访问记录：用户重连过就会留下一条
        // Stopped 的旧记录和一条 Connected 的新记录。这里必须优先取活的
        // 那条 —— 原来的 `find` 按顺序取第一条，一旦旧的排在前面就会命中
        // 已停止的记录，`include` 判成 false，列表里"已连上的对端"凭空消失
        // （表现为：ping 已经通了，组网列表却显示未参与）。
        let row = access_rows
            .iter()
            .filter(|row| {
                routes.get(&row.id).map(String::as_str) == Some(peer.peer_id.as_str())
                    || row.passive_service_id == peer.service_id
            })
            .max_by_key(|row| u8::from(active(&row.state)));
        // 又被心跳标成 live 而重新出现在「已参与」）；被动方只有运行期
        let include = match row {
            // 被动方：组网关系是否成立以 WireGuard 对端表为准，**不看**
            _ if peer.role == "passive" => include_passive_peer(
                &peer.public_key,
                peer.live,
                inner.wireguard.has_peer(&peer.public_key).await,
            ),
            Some(row) => active(&row.state),
            // 快照里 role=active 但没有对应访问记录，说明组网关系已经不存在；
            None => false,
        };
        tracing::info!(
            peer = %peer.peer_id,
            role = %peer.role,
            live = peer.live,
            has_row = row.is_some(),
            include,
            "mesh_peer 过滤"
        );
        if include {
            let (allowips, access_id, password) = match row {
                Some(row) => {
                    let parsed =
                        client::wireguard::AllowIps::from_exinfo(&row.exinfo).unwrap_or_default();
                    // 允许网段是主动方本地 AccessService 的配置；不能用握手
                    (parsed.remote_networks, row.id, row.password.clone())
                }
                None => (
                    // 被动方的允许网段只来自本机 `_peer_allowips`；没有就是
                    host_allowips
                        .as_ref()
                        .and_then(|info| info.peer_allowips(&peer.peer_id).cloned())
                        .unwrap_or_default(),
                    0,
                    String::new(),
                ),
            };
            seen.insert(peer.peer_id.clone());
            entries.push(serde_json::json!({
                "peer_id": peer.peer_id,
                "role": peer.role,
                "service_id": peer.service_id,
                "virtual_ip": client::mesh_state::bare_ip(&peer.virtual_ip),
                "public_ip": peer.public_ip,
                "transport": peer.transport,
                "allowips": allowips,
                "live": peer.live,
                "up_per_sec": peer.up_per_sec,
                "down_per_sec": peer.down_per_sec,
                "access_id": access_id,
                "password": password,
                "updated_at": peer.updated_at,
            }));
        }
    }
    // 主动方已建链但快照尚未登记（守护进程刚启动/握手进行中）也要显示。
    for row in &access_rows {
        if !active(&row.state) {
            continue;
        }
        let peer_id = routes.get(&row.id).cloned().unwrap_or_default();
        if peer_id.is_empty() || seen.contains(&peer_id) {
            continue;
        }
        let parsed = client::wireguard::AllowIps::from_exinfo(&row.exinfo).unwrap_or_default();
        let identity = crate::frames::access_peer_identity(row);
        entries.push(serde_json::json!({
            "peer_id": peer_id,
            "role": "active",
            "service_id": row.passive_service_id,
            "virtual_ip": identity
                .as_ref()
                .map(|(_, ip)| client::mesh_state::bare_ip(ip))
                .unwrap_or_default(),
            "public_ip": "",
            "transport": "",
            "allowips": parsed.remote_networks,
            "live": false,
            "up_per_sec": 0,
            "down_per_sec": 0,
            "access_id": row.id,
            "password": row.password,
            "updated_at": row.updated_at,
        }));
    }
    entries.sort_by(|left, right| {
        left["peer_id"]
            .as_str()
            .unwrap_or_default()
            .cmp(right["peer_id"].as_str().unwrap_or_default())
    });
    Ok(serde_json::json!({ "peers": entries }))
}

/// 修改某个对端的"允许 IP 网段"（空列表 = 清除），并立即下发到隧道。
async fn set_mesh_allow_ips(inner: &Arc<Inner>, peer_id: &str, allowips: &[String]) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Remote peer ID cannot be empty").to_owned());
    }
    let normalized =
        client::wireguard::allowips::normalize_networks(allowips).map_err(|error| {
            tf(
                "Invalid allowed network: {error}",
                &[("error", &error.to_string())],
            )
        })?;

    // 直连优先：目标虚拟 IP 如果已经是本机的直连对端，再把它交给
    let direct = client::mesh_routes::direct_virtual_ips(Some(peer_id));
    if let Some(cidr) = normalized
        .iter()
        .find(|cidr| direct.contains(cidr.as_str()))
    {
        return Err(tf(
            "{cidr} is already a directly connected peer of this machine; you can access it directly and do not need (and cannot) route it through {peer_id}",
            &[("cidr", cidr), ("peer_id", peer_id)],
        ));
    }

    let access_rows: Vec<AccessService> = inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|row| !is_rdp_access(row))
        .collect();
    let mut routes = std::collections::HashMap::new();
    for row in &access_rows {
        routes.insert(
            row.id,
            inner
                .service_manager
                .access_route(row.id)
                .await
                .unwrap_or_default(),
        );
    }
    let target_row = access_rows
        .iter()
        .find(|row| routes.get(&row.id).map(String::as_str) == Some(peer_id));

    // 冲突检测：收集"别的对端"已配置的网段。
    let mut others: Vec<(String, String)> = Vec::new();
    for row in &access_rows {
        let owner = routes.get(&row.id).cloned().unwrap_or_default();
        if owner == peer_id {
            continue;
        }
        let parsed = client::wireguard::AllowIps::from_exinfo(&row.exinfo).unwrap_or_default();
        for network in parsed.remote_networks {
            others.push((owner.clone(), network));
        }
    }
    let host_service =
        client::wireguard::bootstrap::existing_wireguard(inner.service_manager.database())
            .await
            .ok()
            .flatten();
    let mut host_value: Option<serde_json::Value> = None;
    if let Some(service) = &host_service {
        let value: serde_json::Value =
            serde_json::from_str(&service.exinfo).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(map) = value
            .get("_peer_allowips")
            .and_then(|item| item.as_object())
        {
            for (owner, networks) in map {
                if owner == peer_id {
                    continue;
                }
                if let Some(networks) = networks.as_array() {
                    for network in networks.iter().filter_map(|item| item.as_str()) {
                        others.push((owner.clone(), network.to_owned()));
                    }
                }
            }
        }
        host_value = Some(value);
    }
    let other_networks: Vec<String> = others.iter().map(|(_, network)| network.clone()).collect();
    if let Some((network, other)) =
        client::wireguard::allowips::find_conflict(&normalized, &other_networks)
    {
        let owner = others
            .iter()
            .find(|(_, candidate)| candidate == &other)
            .map(|(owner, _)| owner.as_str())
            .unwrap_or(tr("another peer"));
        return Err(tf(
            "Allowed network {network} conflicts with {other} of {owner}: a network can only be assigned to one peer",
            &[("network", &network), ("owner", owner), ("other", &other)],
        ));
    }

    if let Some(row) = target_row {
        // —— 主动方：写 AccessService.exinfo 并更新本端到该对端的 AllowedIPs。
        let mut value: serde_json::Value =
            serde_json::from_str(&row.exinfo).unwrap_or_else(|_| serde_json::json!({}));
        let mut parsed = client::wireguard::AllowIps::from_exinfo(&row.exinfo).unwrap_or_default();
        let previous = parsed.remote_networks.clone();
        parsed.remote_networks = normalized.clone();
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "allowips".to_owned(),
                serde_json::json!({
                    "self": parsed.self_networks,
                    "remote": parsed.remote_networks,
                }),
            );
            // 显式标记"用户设置过"：即使是空列表（主动清空），重连时也不能
            object.insert(
                "allowips_user_set".to_owned(),
                serde_json::Value::Bool(true),
            );
        }
        inner
            .service_manager
            .set_access_exinfo(row.id, &value.to_string())
            .await
            .map_err(|error| {
                tf(
                    "Failed to save allowed networks: {error}",
                    &[("error", &error.to_string())],
                )
            })?;
        let identity = crate::frames::access_peer_identity(row).or_else(|| {
            client::mesh_state::get(peer_id).map(|peer| (peer.public_key, peer.virtual_ip))
        });
        if let Some((public_key, virtual_ip)) = identity {
            if !public_key.is_empty() && !virtual_ip.is_empty() {
                let inbound = client::mesh_transit::inbound(peer_id);
                let previous_routes = client::mesh_transit::merge_networks(&previous, &inbound);
                client::mesh_routes::apply_for_peer(
                    &inner.wireguard,
                    peer_id,
                    &normalized,
                    &inbound,
                    &previous_routes,
                )
                .await
                .map_err(|error| {
                    tf(
                        "Allowed networks were saved, but applying them to the tunnel failed: {error}",
                        &[("error", &error.to_string())],
                    )
                })?;
            }
        }
        client::mesh_state::set_allowips(peer_id, normalized.clone());
        // 若配置的是“另一个 Peer 的虚拟 IP”，当前对端（transit）需要
        let _ = inner.proxy_out_tx.send(RoutedFrame {
            target: RouteTarget::Peer(peer_id.to_owned()),
            frame: ProxyFrame::MeshRouteRequest {
                targets: client::mesh_transit::transit_targets(&normalized),
            },
        });
        inner.refresh_wake.notify_one();
        return Ok(serde_json::json!({
            "peer_id": peer_id,
            "role": "active",
            "allowips": normalized,
            "applied": true,
        }));
    }

    // —— 被动方：写 `_wireguard.exinfo` 的 `_peer_allowips` 并按对端公钥下发。
    let service = host_service.ok_or_else(|| {
        tr("This node has no mesh service (_wireguard); cannot set allowed networks").to_owned()
    })?;
    let mut value = host_value.unwrap_or_else(|| serde_json::json!({}));
    if !value.is_object() {
        value = serde_json::json!({});
    }
    let previous: Vec<String> = value
        .get("_peer_allowips")
        .and_then(|item| item.as_object())
        .and_then(|map| map.get(peer_id))
        .and_then(|item| item.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    {
        let object = value
            .as_object_mut()
            .ok_or_else(|| tr("Invalid structure of the mesh service exinfo").to_owned())?;
        let mut map = object
            .get("_peer_allowips")
            .and_then(|item| item.as_object())
            .cloned()
            .unwrap_or_default();
        if normalized.is_empty() {
            map.remove(peer_id);
        } else {
            map.insert(
                peer_id.to_owned(),
                serde_json::Value::Array(
                    normalized
                        .iter()
                        .cloned()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
        object.insert("_peer_allowips".to_owned(), serde_json::Value::Object(map));
    }
    inner
        .service_manager
        .set_passive_exinfo(&service.id, &value.to_string())
        .await
        .map_err(|error| {
            tf(
                "Failed to save allowed networks: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    let peer = client::mesh_state::get(peer_id).ok_or_else(|| {
        tr("The peer has not completed the WireGuard handshake yet; cannot apply allowed networks")
            .to_owned()
    })?;
    if peer.public_key.is_empty() || peer.virtual_ip.is_empty() {
        return Err(tr(
            "The peer's WireGuard identity is not ready yet; please wait for the connection to be established and try again",
        )
        .to_owned());
    }
    let inbound = client::mesh_transit::inbound(peer_id);
    let previous_routes = client::mesh_transit::merge_networks(&previous, &inbound);
    client::mesh_routes::apply_for_peer(
        &inner.wireguard,
        peer_id,
        &normalized,
        &inbound,
        &previous_routes,
    )
    .await
    .map_err(|error| {
        tf(
            "Allowed networks were saved, but applying them to the tunnel failed: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    client::mesh_state::set_allowips(peer_id, normalized.clone());
    let _ = inner.proxy_out_tx.send(RoutedFrame {
        target: RouteTarget::Peer(peer_id.to_owned()),
        frame: ProxyFrame::MeshRouteRequest {
            targets: client::mesh_transit::transit_targets(&normalized),
        },
    });
    Ok(serde_json::json!({
        "peer_id": peer_id,
        "role": "passive",
        "allowips": normalized,
        "applied": true,
    }))
}

/// 本地黑名单。
async fn list_blacklist(inner: &Arc<Inner>) -> IpcResult {
    let entries = inner.database.list_blacklist().await.map_err(|error| {
        tf(
            "Failed to read the blacklist: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    Ok(serde_json::json!({
        "entries": entries
            .into_iter()
            .map(|entry| serde_json::json!({
                "peer_id": entry.peer_id,
                "reason": entry.reason,
                "created_at": entry.created_at,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// 加入黑名单。
async fn add_blacklist(inner: &Arc<Inner>, peer_id: &str, reason: &str) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Peer ID cannot be empty").to_owned());
    }
    inner
        .database
        .add_to_blacklist(
            peer_id,
            if reason.trim().is_empty() {
                "manual"
            } else {
                reason
            },
        )
        .await
        .map_err(|error| {
            tf(
                "Failed to write the blacklist: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    // 拉黑后该 Peer 的发布隧道即将被销毁，“经我发布”里的残留记录一并清掉。
    for service in inner
        .service_manager
        .served_publishes()
        .await
        .into_iter()
        .filter(|service| service.peer_id == peer_id)
    {
        inner
            .service_manager
            .remove_served_publish(peer_id, &service.service_id)
            .await;
    }
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "peer_id": peer_id }))
}

/// 移出黑名单。
async fn remove_blacklist(inner: &Arc<Inner>, peer_id: &str) -> IpcResult {
    let removed = inner
        .database
        .remove_from_blacklist(peer_id.trim())
        .await
        .map_err(|error| {
            tf(
                "Failed to remove from the blacklist: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "peer_id": peer_id, "removed": removed }))
}

/// 临时断开一个 Peer：清掉"经我发布"的残留记录，并把 Peer 放进一次性
async fn disconnect_peer(inner: &Arc<Inner>, peer_id: &str) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Peer ID cannot be empty").to_owned());
    }
    // 先清“经我发布”：断开会销毁当前隧道，残留记录不应继续展示。
    for service in inner
        .service_manager
        .served_publishes()
        .await
        .into_iter()
        .filter(|service| service.peer_id == peer_id)
    {
        // 主动告诉发布端“本服务器已断开发布”，让它把发布状态落为
        let _ = inner.proxy_out_tx.send(RoutedFrame {
            target: RouteTarget::Peer(peer_id.to_owned()),
            frame: ProxyFrame::PublishReject {
                service_id: service.service_id.clone(),
                reason: "服务器已断开发布（可重新发布）".to_owned(),
            },
        });
        // 释放动态入口监听端口；否则列表清了、端口还占着，发布端也不
        let key = format!("{peer_id}\0{}", service.service_id);
        let handles = inner
            .served_listeners
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&key))
            .unwrap_or_default();
        for handle in handles {
            handle.notify_one();
        }
        if let Ok(mut drop) = inner.dynamic_drop.lock() {
            drop.insert(service.service_id.clone());
        }
        inner
            .service_manager
            .remove_served_publish(peer_id, &service.service_id)
            .await;
    }
    // 被动方点“断开”：若这是一个组网访客，先通知对端移除本端配置，再强制
    let wg_service_id = inner
        .service_manager
        .passive_services()
        .await
        .into_iter()
        .find(|service| client::wireguard::exinfo::is_wireguard_service(&service.name))
        .map(|service| service.id);
    let mesh_peer = client::mesh_state::get(peer_id);
    if let (Some(wg_service_id), Some(info)) = (wg_service_id.as_ref(), mesh_peer.as_ref()) {
        let _ = inner.proxy_out_tx.send(RoutedFrame {
            target: RouteTarget::Peer(peer_id.to_owned()),
            frame: ProxyFrame::WireGuardPeerRemove {
                service_id: wg_service_id.clone(),
                reason: "对端已断开本机的组网连接".to_owned(),
            },
        });
        if !info.public_key.is_empty() {
            let known_networks = client::mesh_transit::merge_networks(
                &info.allowips,
                &client::mesh_transit::inbound(peer_id),
            );
            if let Err(error) = inner
                .wireguard
                .remove_peer(&info.public_key, &info.virtual_ip, &known_networks)
                .await
            {
                warn!(%error, peer = %peer_id, "移除组网对端失败");
            }
        }
        client::mesh_state::forget(peer_id);
        // 给这一帧留出送出时间，再拆会话——会话拆掉后就没有通道通知对端了。
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    {
        let mut forced = inner
            .force_disconnect
            .lock()
            .map_err(|_| tr("Disconnect set lock poisoned").to_owned())?;
        forced.insert(peer_id.to_owned());
    }
    inner.refresh_wake.notify_one();
    // 事件循环拿到通知后会立即刷新并重建该 Peer 的会话；这里稍微等一下
    tokio::time::sleep(Duration::from_secs(2)).await;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({
        "peer_id": peer_id,
        "disconnected": true,
    }))
}

/// 当前准入策略。
async fn get_access_control(inner: &Arc<Inner>) -> IpcResult {
    let control = inner.database.access_control().await.map_err(|error| {
        tf(
            "Failed to read the access policy: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    Ok(serde_json::json!({
        "blacklist_enabled": control.blacklist_enabled,
        "whitelist_enabled": control.whitelist_enabled,
    }))
}

/// 设置准入策略（黑名单/白名单互斥）。
async fn set_access_control(
    inner: &Arc<Inner>,
    blacklist_enabled: bool,
    whitelist_enabled: bool,
) -> IpcResult {
    inner
        .database
        .set_access_control(blacklist_enabled, whitelist_enabled)
        .await
        .map_err(|error| {
            tf(
                "Failed to save the access policy: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    // 立即重算在线目标/清理会话，而不是等 15 秒周期。
    inner.refresh_wake.notify_one();
    let control = inner.database.access_control().await.map_err(|error| {
        tf(
            "Failed to read the access policy: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    Ok(serde_json::json!({
        "blacklist_enabled": control.blacklist_enabled,
        "whitelist_enabled": control.whitelist_enabled,
    }))
}

/// 本地白名单。
async fn list_whitelist(inner: &Arc<Inner>) -> IpcResult {
    let entries = inner.database.list_whitelist().await.map_err(|error| {
        tf(
            "Failed to read the whitelist: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    Ok(serde_json::json!({
        "entries": entries
            .into_iter()
            .map(|entry| serde_json::json!({
                "peer_id": entry.peer_id,
                "reason": entry.reason,
                "created_at": entry.created_at,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// 加入白名单。
async fn add_whitelist(inner: &Arc<Inner>, peer_id: &str, reason: &str) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Peer ID cannot be empty").to_owned());
    }
    inner
        .database
        .add_to_whitelist(
            peer_id,
            if reason.trim().is_empty() {
                "manual"
            } else {
                reason
            },
        )
        .await
        .map_err(|error| {
            tf(
                "Failed to write the whitelist: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "peer_id": peer_id }))
}

/// 移出白名单。
async fn remove_whitelist(inner: &Arc<Inner>, peer_id: &str) -> IpcResult {
    let removed = inner
        .database
        .remove_from_whitelist(peer_id.trim())
        .await
        .map_err(|error| {
            tf(
                "Failed to remove from the whitelist: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "peer_id": peer_id, "removed": removed }))
}

/// 组网（WireGuard）状态。
async fn wireguard_status(inner: &Arc<Inner>) -> IpcResult {
    Ok(serde_json::json!({
        "wireguard": describe_wireguard(&inner.wireguard.status().await),
        "peer_id": inner.peer_id,
        "public_ip": crate::signal::public_ip(),
        "account": inner.bound_account.lock().ok().and_then(|value| value.clone()),
    }))
}

fn describe_wireguard(status: &WireGuardStatus) -> serde_json::Value {
    match status {
        WireGuardStatus::Stopped => serde_json::json!({ "running": false }),
        WireGuardStatus::Running {
            backend,
            iface,
            virtual_ip,
            listen_port,
            public_key,
        } => serde_json::json!({
            "running": true,
            "backend": backend,
            // macOS 的 utunN 由内核分配，实际值以这里为准。
            "iface": iface,
            "virtual_ip": client::mesh_state::bare_ip(virtual_ip),
            "listen_port": listen_port,
            "public_key": public_key,
        }),
        WireGuardStatus::Failed { reason } => {
            serde_json::json!({ "running": false, "error": reason })
        }
    }
}

/// 名称归一：去首尾空白，最多保留 64 个字符（按字符而不是字节截断，
fn normalize_access_name(name: &str) -> String {
    name.trim().chars().take(64).collect()
}

/// 生成默认名称：`wireguard1`、`Rdp1`…，取第一个未被占用的序号。
fn next_default_name<'a>(existing: impl IntoIterator<Item = &'a str>, prefix: &str) -> String {
    let names: std::collections::HashSet<&str> = existing.into_iter().collect();
    (1..)
        .map(|index| format!("{prefix}{index}"))
        .find(|candidate| !names.contains(candidate.as_str()))
        .unwrap_or_else(|| format!("{prefix}1"))
}

/// 一键参与组网：以访客身份接入对端的 `_wireguard` 服务。
async fn join_mesh(inner: &Arc<Inner>, service_id: &str, password: &str, name: &str) -> IpcResult {
    if !inner.service_manager.wireguard_module_enabled() {
        return Err(tr(
            "Mesh (WireGuard) is disabled in settings; enable it in settings and restart the background service",
        )
        .to_owned());
    }
    let service_id = service_id.trim();
    if service_id.is_empty() {
        return Err(tr("Please enter the peer's mesh ID").to_owned());
    }
    if password.trim().is_empty() {
        return Err(tr("Please enter the access password").to_owned());
    }
    // 已经接过同一个服务就不重复添加：重复的访问记录会让本地端口被
    let all_services = inner.service_manager.access_services().await;
    // 名称：客户端显式传入就用传入的；留空则按既有组网记录生成
    let wanted_name = normalize_access_name(name);
    let default_name = next_default_name(
        all_services
            .iter()
            .filter(|service| !is_rdp_access(service))
            .map(|service| service.name.as_str()),
        "wireguard",
    );
    let name = if wanted_name.is_empty() {
        default_name
    } else {
        wanted_name
    };
    let existing = all_services
        .iter()
        .find(|service| !is_rdp_access(service) && service.passive_service_id == service_id)
        .cloned();
    if let Some(existing) = existing {
        // 只有真正正在建链/已连接的记录才算"已经在这个组网里"。
        if existing.state == service_state::CONNECTING
            || existing.state == service_state::CONNECTED
            || (existing.state == service_state::DISCONNECTED
                && existing.local_port == 0
                && std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_secs() as i64)
                    .unwrap_or_default()
                    .saturating_sub(existing.updated_at)
                    <= 5)
        {
            return Ok(serde_json::json!({
                "joined": true,
                "already": true,
                "id": existing.id,
                "service_id": service_id,
            }));
        }
        let mut reactivated = existing.clone();
        reactivated.password = password.to_owned();
        reactivated.state = service_state::DISCONNECTED.to_owned();
        // 旧库记录可能没有名称：重新加入时补上默认名；已有自定义名称
        if reactivated.name.trim().is_empty() {
            reactivated.name = name.clone();
        }
        inner
            .service_manager
            .update_access_service(reactivated)
            .await
            .map_err(|error| {
                tf(
                    "Failed to update the access service: {error}",
                    &[("error", &error.to_string())],
                )
            })?;
        inner.refresh_wake.notify_one();
        return Ok(serde_json::json!({
            "joined": true,
            "already": false,
            "id": existing.id,
            "service_id": service_id,
        }));
    }
    let service = AccessService {
        id: 0,
        name,
        passive_service_id: service_id.to_owned(),
        password: password.to_owned(),
        local_port: 0,
        // 初始状态是"未连接"而不是"连接中"：会话还没有影子，真正建链由
        state: service_state::DISCONNECTED.to_owned(),
        exinfo: String::new(),
        updated_at: 0,
    };
    let id = inner
        .service_manager
        .add_access_service(service)
        .await
        .map_err(|error| {
            tf(
                "Failed to write the access service: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    // 立刻刷新一轮（不必等 15 秒周期）：新加入的组网要尽快建链。
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({
        "joined": true,
        "already": false,
        "id": id,
        "service_id": service_id,
    }))
}

async fn leave_mesh(inner: &Arc<Inner>, service_id: &str) -> IpcResult {
    let service_id = service_id.trim();
    let target = inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .find(|service| service.passive_service_id == service_id && !is_rdp_access(service));
    let Some(target) = target else {
        return Ok(serde_json::json!({ "paused": false }));
    };
    let route_peer = inner.service_manager.access_route(target.id).await;
    // 组网关系快照里保存了公钥/虚拟 IP：主动方记录的 service_id 正是对端
    let mesh_peer = client::mesh_state::snapshot()
        .into_iter()
        .find(|peer| peer.role == "active" && peer.service_id == service_id)
        .or_else(|| route_peer.as_deref().and_then(client::mesh_state::get));
    let peer_id = route_peer
        .clone()
        .or_else(|| mesh_peer.as_ref().map(|peer| peer.peer_id.clone()));
    if let Some(peer_id) = peer_id.as_deref() {
        // 通知对端移除本端：只把本端状态置 Stopped 的话，对端仍持有本端的
        let _ = inner.proxy_out_tx.send(RoutedFrame {
            target: RouteTarget::Peer(peer_id.to_owned()),
            frame: ProxyFrame::WireGuardPeerRemove {
                service_id: service_id.to_owned(),
                reason: "对端已退出组网".to_owned(),
            },
        });
        // 本端也要移除 WireGuard 对端：只摘快照/停访问行不会删隧道里的 Peer。
        if let Some(info) = mesh_peer.as_ref() {
            if !info.public_key.is_empty() {
                let known_networks = client::mesh_transit::merge_networks(
                    &info.allowips,
                    &client::mesh_transit::inbound(peer_id),
                );
                if let Err(error) = inner
                    .wireguard
                    .remove_peer(&info.public_key, &info.virtual_ip, &known_networks)
                    .await
                {
                    warn!(%error, peer = %peer_id, "移除组网对端失败");
                }
            }
        }
        // 立即从「已参与组网」摘掉（不必等下一轮会话清理/心跳）。
        client::mesh_state::forget(peer_id);
    }
    inner
        .service_manager
        .set_access_state(target.id, service_state::STOPPED, route_peer)
        .await;
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "paused": true, "id": target.id }))
}

async fn forget_mesh(inner: &Arc<Inner>, service_id: &str) -> IpcResult {
    let service_id = service_id.trim();
    let target = inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .find(|service| service.passive_service_id == service_id && !is_rdp_access(service));
    let Some(target) = target else {
        return Ok(serde_json::json!({ "removed": false }));
    };
    let removed = inner
        .service_manager
        .delete_access_service(target.id)
        .await
        .map_err(|error| {
            tf(
                "Failed to delete the access service: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "removed": removed, "id": target.id }))
}

/// 把记录顶到最前。
async fn rename_access_service(inner: &Arc<Inner>, id: i64, name: &str) -> IpcResult {
    let name = normalize_access_name(name);
    if name.is_empty() {
        return Err(tr("Name cannot be empty").to_owned());
    }
    let renamed = inner
        .service_manager
        .rename_access_service(id, &name)
        .await
        .map_err(|error| {
            tf(
                "Failed to rename the access record: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "renamed": renamed, "id": id, "name": name }))
}

/// 修改本端 `_wireguard` 服务的访问密码。
async fn update_wireguard_password(inner: &Arc<Inner>, password: &str) -> IpcResult {
    if password.trim().is_empty() {
        return Err(tr("Password cannot be empty").to_owned());
    }
    let service = inner
        .service_manager
        .passive_services()
        .await
        .into_iter()
        .find(|service| client::wireguard::exinfo::is_wireguard_service(&service.name))
        .ok_or_else(|| {
            tr("This node does not have the mesh service (_wireguard) enabled").to_owned()
        })?;
    let mut updated = service.clone();
    updated.password = password.to_owned();
    inner
        .service_manager
        .database()
        .update_passive_service(&updated)
        .await
        .map_err(|error| {
            tf(
                "Failed to update the mesh password: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    // 内存镜像同步：GUI 立刻能看到新密码，不用等服务列表重新加载。
    inner
        .service_manager
        .set_passive_password(&updated.id, &updated.password)
        .await;
    Ok(serde_json::json!({ "password": updated.password }))
}

/// 设置推送给主动组网对端的默认允许网段（`_wireguard.exinfo.pushRoutes`）。
async fn set_wireguard_push_routes(inner: &Arc<Inner>, routes: &[String]) -> IpcResult {
    let normalized = client::wireguard::allowips::normalize_networks(routes).map_err(|error| {
        tf(
            "Invalid pushed network: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let service = inner
        .service_manager
        .passive_services()
        .await
        .into_iter()
        .find(|service| client::wireguard::exinfo::is_wireguard_service(&service.name))
        .ok_or_else(|| {
            tr("This node does not have the mesh service (_wireguard) enabled").to_owned()
        })?;
    let info = client::wireguard::exinfo::WireGuardExInfo::from_exinfo(&service.exinfo).map_err(
        |error| {
            tf(
                "Invalid mesh service information: {error}",
                &[("error", &error.to_string())],
            )
        },
    )?;
    let mut warnings: Vec<String> = Vec::new();
    for (peer, networks) in &info.peer_allowips {
        if let Some((route, other)) =
            client::wireguard::allowips::find_conflict(&normalized, networks)
        {
            warnings.push(tf(
                "{route} overlaps with {other} already set for peer {peer}: that peer keeps its explicit setting, and the default only applies to new peers",
                &[("route", &route), ("peer", peer), ("other", &other)],
            ));
        }
    }
    let direct = client::mesh_routes::direct_virtual_ips(None);
    if let Some(cidr) = normalized
        .iter()
        .find(|cidr| direct.contains(cidr.as_str()))
    {
        warnings.push(tf(
            "{cidr} is the virtual IP of a directly connected peer: direct connections take priority, so the default will not apply to that target",
            &[("cidr", cidr)],
        ));
    }
    // 保留 exinfo 里其它字段（私钥、_peer_allowips 等），只替换 pushRoutes。
    let mut value: serde_json::Value =
        serde_json::from_str(&service.exinfo).unwrap_or_else(|_| serde_json::json!({}));
    let object = value
        .as_object_mut()
        .ok_or_else(|| tr("Invalid structure of the mesh service exinfo").to_owned())?;
    object.insert(
        "pushRoutes".to_owned(),
        serde_json::Value::Array(
            normalized
                .iter()
                .cloned()
                .map(serde_json::Value::String)
                .collect(),
        ),
    );
    inner
        .service_manager
        .set_passive_exinfo(&service.id, &value.to_string())
        .await
        .map_err(|error| {
            tf(
                "Failed to save pushed networks: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({
        "routes": normalized,
        "warnings": warnings,
    }))
}

/// 本端远程桌面服务状态与会话列表。
async fn rdp_status(inner: &Arc<Inner>) -> IpcResult {
    let service = inner
        .service_manager
        .passive_services()
        .await
        .into_iter()
        .find(|service| client::rdp::is_rdp_service(&service.name));
    let gateway = client::rdp::ensure_gateway().await.ok();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if let Some(demand) = client::rdp::bootstrap::worker_demand() {
        client::rdp::active::set_traffic(
            demand.up_bytes.load(std::sync::atomic::Ordering::Relaxed),
            demand.down_bytes.load(std::sync::atomic::Ordering::Relaxed),
        );
    } else if let Some(traffic) = client::rdp::bootstrap::host_traffic() {
        client::rdp::active::set_traffic(
            traffic.up_bytes.load(std::sync::atomic::Ordering::Relaxed),
            traffic
                .down_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
        );
    }
    let mut sessions: Vec<serde_json::Value> = gateway
        .as_ref()
        .map(|gateway| gateway.sessions())
        .unwrap_or_default()
        .into_iter()
        .map(|session| serde_json::to_value(session).unwrap_or_default())
        .collect();
    if let Some(passive) = client::rdp::active::get() {
        let link = client::rdp::links::get(&passive.peer_id).unwrap_or_default();
        sessions.push(serde_json::json!({
            "session_id": format!("passive-{}", passive.connected_at),
            "service_id": passive.service_id,
            "peer_id": passive.peer_id,
            "access_id": 0,
            "width": 0,
            "height": 0,
            "codec": "jpeg",
            "ws_url": "",
            "direction": "passive",
            "remote_ip": link.remote_ip,
            "transport": link.transport,
            "up_bytes": passive.up_bytes,
            "down_bytes": passive.down_bytes,
            "connected_at": passive.connected_at,
        }));
    }
    Ok(serde_json::json!({
        "enabled": service.is_some(),
        "service_id": service.as_ref().map(|service| service.id.clone()).unwrap_or_default(),
        "password": service.as_ref().map(|service| service.password.clone()).unwrap_or_default(),
        "local_port": service.as_ref().map(|service| service.localport).unwrap_or_default(),
        "published": service.as_ref().map(|service| service.is_published).unwrap_or(false),
        "state": service.as_ref().map(|service| service.state.clone()).unwrap_or_default(),
        "gateway_port": gateway.as_ref().map(|gateway| gateway.port()),
        "shared_dir": inner.rdp_shared_dir.to_string_lossy(),
        "sessions": sessions,
    }))
}

/// 用 9 位 ID + 密码连接远程桌面。
#[cfg(feature = "rdp")]
async fn rdp_connect(
    inner: &Arc<Inner>,
    service_id: &str,
    password: &str,
    name: &str,
) -> IpcResult {
    let service_id = service_id.trim();
    let password = password.trim();
    if service_id.is_empty() {
        return Err(tr("Please enter the peer's remote desktop ID").to_owned());
    }
    if password.is_empty() {
        return Err(tr("Please enter the remote desktop password").to_owned());
    }
    // `Rdp1`、`Rdp2`…（最近连接最多 10 条，编号冲突概率极低）。
    let wanted_name = normalize_access_name(name);
    let recent = inner
        .database
        .list_rdp_recent(100)
        .await
        .unwrap_or_default();
    let access_name = if !wanted_name.is_empty() {
        wanted_name
    } else {
        recent
            .iter()
            .find(|row| row.service_id == service_id && !row.name.trim().is_empty())
            .map(|row| row.name.clone())
            .unwrap_or_else(|| next_default_name(recent.iter().map(|row| row.name.as_str()), "Rdp"))
    };
    let gateway = client::rdp::ensure_gateway().await.map_err(|error| {
        tf(
            "Failed to start the remote desktop gateway: {error}",
            &[("error", &format!("{error:#}"))],
        )
    })?;
    // 同一 9 位 ID 只保留一条控制会话。旧窗口可能已经关闭但网关会话
    // 残留（WebView 崩溃/强制结束），这时直接复用“已存在”的报错会让用户
    // 永远连不上；先回收残留会话再重连。
    if let Some(stale) = gateway
        .sessions()
        .into_iter()
        .find(|session| session.service_id == service_id)
    {
        gateway.disconnect(&stale.session_id).await;
        // 给被控端一点时间释放访客锁与代理通道。
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // 宽限期避免误删正在建链（最多 35 秒）的新记录。
    let active_ids: Vec<i64> = gateway
        .sessions()
        .iter()
        .map(|session| session.access_id)
        .collect();
    let now = shared_control::models::now_secs();
    for old in inner
        .service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|service| {
            service.exinfo.contains("\"kind\":\"rdp\"")
                && (service.passive_service_id == service_id
                    || (!active_ids.contains(&service.id)
                        && now.saturating_sub(service.updated_at) > 120))
        })
    {
        let _ = inner.service_manager.delete_access_service(old.id).await;
    }

    let access_id = inner
        .service_manager
        .add_access_service(AccessService {
            id: 0,
            name: access_name.clone(),
            passive_service_id: service_id.to_owned(),
            password: password.to_owned(),
            local_port: 0,
            state: service_state::DISCONNECTED.to_owned(),
            exinfo: serde_json::json!({ "kind": "rdp" }).to_string(),
            updated_at: 0,
        })
        .await
        .map_err(|error| {
            tf(
                "Failed to create the remote desktop access service: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    inner.refresh_wake.notify_one();

    let deadline = Instant::now() + Duration::from_secs(35);
    let local_port = loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Some(access) = inner.service_manager.access_service(access_id).await else {
            return Err(tr("The remote desktop access service was removed").to_owned());
        };
        if access.state == service_state::CONNECTED && access.local_port > 0 {
            break u16::try_from(access.local_port)
                .map_err(|_| tr("Invalid remote desktop entry port").to_owned())?;
        }
        if matches!(
            access.state.as_str(),
            service_state::AUTH_FAILED
                | service_state::ACCESS_DENIED
                | service_state::PEER_OFFLINE
                | service_state::INVALID_TARGET
                | service_state::STOPPED
                | service_state::BLACKLIST_REJECTED
                | service_state::BLACKLISTED
        ) {
            let _ = inner.service_manager.delete_access_service(access_id).await;
            if matches!(
                access.state.as_str(),
                service_state::BLACKLIST_REJECTED | service_state::BLACKLISTED
            ) {
                return Err(tr(
                    "This peer is on your blacklist, so a remote desktop connection cannot be started; remove it from Access Control first",
                )
                .to_owned());
            }
            return Err(tf(
                "Remote desktop connection failed: {state}",
                &[("state", &access.state)],
            ));
        }
        if Instant::now() >= deadline {
            let _ = inner.service_manager.delete_access_service(access_id).await;
            return Err(tr(
                "Remote desktop connection timed out: make sure the peer ID is online and the password is correct",
            )
            .to_owned());
        }
    };

    let peer_id = inner
        .service_manager
        .access_route(access_id)
        .await
        .unwrap_or_default();
    let client = match rdp::client::RdpClient::connect(
        std::net::SocketAddr::from(([127, 0, 0, 1], local_port)),
        password,
    )
    .await
    {
        Ok(client) => client,
        Err(error) => {
            let _ = inner.service_manager.delete_access_service(access_id).await;
            return Err(tf(
                "Remote desktop handshake failed: {error}",
                &[("error", &format!("{error:#}"))],
            ));
        }
    };
    let _ = inner
        .database
        .upsert_rdp_recent(
            service_id,
            &access_name,
            password,
            &peer_id,
            shared_control::models::now_secs(),
        )
        .await;
    let session = gateway.add_session(
        service_id.to_owned(),
        peer_id,
        access_id,
        std::net::SocketAddr::from(([127, 0, 0, 1], local_port)),
        password.to_owned(),
        client,
        inner.service_manager.clone(),
        Arc::clone(&inner.refresh_wake),
    );
    Ok(serde_json::to_value(session).map_err(|error| {
        tf(
            "Failed to serialize the session information: {error}",
            &[("error", &error.to_string())],
        )
    })?)
}

/// OpenWrt（关闭 `rdp` feature）：不提供远程桌面连接。
#[cfg(not(feature = "rdp"))]
async fn rdp_connect(
    _inner: &Arc<Inner>,
    _service_id: &str,
    _password: &str,
    _name: &str,
) -> IpcResult {
    Err(tr("OpenWrt does not provide remote desktop functionality").to_owned())
}

/// 最近连接的远程桌面（一键回填 ID/密码）。
async fn rdp_recent(inner: &Arc<Inner>) -> IpcResult {
    let rows = inner.database.list_rdp_recent(10).await.map_err(|error| {
        tf(
            "Failed to read recent connections: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    Ok(serde_json::json!({
        "items": rows.into_iter().map(|row| serde_json::json!({
            "service_id": row.service_id,
            "name": row.name,
            "password": row.password,
            "peer_id": row.peer_id,
            "last_seen": row.last_seen,
        })).collect::<Vec<_>>()
    }))
}

async fn rdp_forget_recent(inner: &Arc<Inner>, service_id: &str) -> IpcResult {
    let removed = inner
        .database
        .remove_rdp_recent(service_id)
        .await
        .map_err(|error| {
            tf(
                "Failed to delete the recent connection: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "removed": removed }))
}

/// 重命名一条最近连接记录（`rdp_recent.service_id`）。
async fn rename_rdp_recent(inner: &Arc<Inner>, service_id: &str, name: &str) -> IpcResult {
    let service_id = service_id.trim();
    if service_id.is_empty() {
        return Err(tr("Missing remote desktop ID").to_owned());
    }
    let name = normalize_access_name(name);
    if name.is_empty() {
        return Err(tr("Name cannot be empty").to_owned());
    }
    let renamed = inner
        .database
        .rename_rdp_recent(service_id, &name)
        .await
        .map_err(|error| {
            tf(
                "Failed to rename the recent connection: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "renamed": renamed, "service_id": service_id, "name": name }))
}

/// 断开远程桌面会话并清理临时访问服务。
async fn rdp_disconnect(inner: &Arc<Inner>, session_id: &str) -> IpcResult {
    // 被动端（本机作为被控端）：GUI 的会话 ID 形如 `passive-<connected_at>`。
    if session_id.starts_with("passive-") {
        let Some(passive) = client::rdp::active::get() else {
            return Ok(serde_json::json!({ "disconnected": false, "session_id": session_id }));
        };
        if session_id != format!("passive-{}", passive.connected_at) {
            return Ok(serde_json::json!({ "disconnected": false, "session_id": session_id }));
        }
        {
            let mut forced = inner
                .rdp_force_disconnect
                .lock()
                .map_err(|_| tr("Remote desktop disconnect set lock poisoned").to_owned())?;
            forced.insert(passive.peer_id.clone());
        }
        // 先让状态列表立即消失；真正的 TCP/QUIC 会话由事件循环关闭。
        inner
            .service_manager
            .release_visitor(&passive.service_id, &passive.peer_id)
            .await;
        client::rdp::active::clear();
        inner.refresh_wake.notify_one();
        tokio::time::sleep(Duration::from_millis(200)).await;
        inner.refresh_wake.notify_one();
        return Ok(serde_json::json!({
            "disconnected": true,
            "session_id": session_id,
            "peer_id": passive.peer_id,
            "direction": "passive",
        }));
    }
    let gateway = client::rdp::ensure_gateway().await.map_err(|error| {
        tf(
            "Remote desktop gateway is unavailable: {error}",
            &[("error", &format!("{error:#}"))],
        )
    })?;
    let removed = gateway.disconnect(session_id).await;
    let Some((_access_id, peer_id, service_id)) = removed else {
        // WS 关闭时网关可能已经清理；再按 session 不在列表中返回幂等成功。
        return Ok(serde_json::json!({ "disconnected": false, "session_id": session_id }));
    };
    // 显式通知被控端：仅关闭本地代理会话时，被控端可能长时间收不到
    let _ = inner.proxy_out_tx.send(RoutedFrame {
        target: RouteTarget::Peer(peer_id),
        frame: ProxyFrame::RdpSessionClose { service_id },
    });
    inner.refresh_wake.notify_one();
    Ok(serde_json::json!({ "disconnected": true, "session_id": session_id }))
}

/// 修改本端 `_rdp` 服务的访问密码。
async fn rdp_update_password(inner: &Arc<Inner>, password: &str) -> IpcResult {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (inner, password);
        return Err(tr(
            "Mobile platforms do not provide a local RDP host (controller/viewer only)",
        )
        .to_owned());
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let password = client::rdp::bootstrap::update_password(
            inner.service_manager.database(),
            &inner.service_manager,
            password,
        )
        .await
        .map_err(|error| {
            tf(
                "Failed to update the remote desktop password: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?;
        Ok(serde_json::json!({ "password": password }))
    }
}

/// 立即把捕获参数下发给正在运行的 `_rdp` host/worker。
async fn rdp_set_profile(inner: &Arc<Inner>, max_width: u32, quality: u8, fps: u32) -> IpcResult {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (inner, max_width, quality, fps);
        return Ok(serde_json::json!({
            "applied": false,
            "reason": tr("Mobile platforms do not provide a local RDP host"),
        }));
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let applied = client::rdp::bootstrap::apply_live_profile(
            &inner.service_manager,
            max_width,
            quality,
            fps.clamp(1, 60),
        )
        .await
        .map_err(|error| {
            tf(
                "Failed to apply remote desktop quality settings: {error}",
                &[("error", &format!("{error:#}"))],
            )
        })?;
        Ok(serde_json::json!({ "applied": applied }))
    }
}

/// 用 token 绑定/切换用户。
async fn bind_user(inner: &Arc<Inner>, token: &str) -> IpcResult {
    let token = token.trim();
    if token.is_empty() {
        return Err(tr("Token cannot be empty").to_owned());
    }
    let body = serde_json::json!({ "token": token }).to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/bind",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Binding request failed: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        return Err(crate::friendly_error::relay_error(status, &text));
    }
    // 绑定后再查一次"我是谁"：能答出账号才算真的绑上。
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "GET",
        "/api/v1/users/me",
        "",
    )
    .await
    .map_err(|error| {
        tf(
            "Identity verification failed: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        return Err(crate::friendly_error::relay_error(status, &text));
    }
    let (account, role) = crate::signal::parse_account_and_role(&text)
        .ok_or_else(|| tr("Unable to parse the identity verification response").to_owned())?;
    if let Ok(mut guard) = inner.bound_account.lock() {
        *guard = Some(account.clone());
    }
    // 绑定成功后按账号角色重新拉取策略：发布服务数量上限等必须立即按
    refresh_policy_for_role(inner, &role).await;
    crate::startup_error::clear();
    let user_type = common::policy_user_type_for_role(&role);
    Ok(serde_json::json!({ "account": account, "role": role, "user_type": user_type }))
}

/// 按用户角色重新拉取 Web Server 策略并热更新（绑定/登录成功后调用）。
async fn refresh_policy_for_role(inner: &Arc<Inner>, role: &str) {
    let user_type = common::policy_user_type_for_role(role);
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("X-User-Type".to_owned(), user_type.to_owned());
    match web_request_with_headers(
        &inner.ws_out_tx,
        &inner.pending_web,
        "GET",
        "/api/v1/policy",
        &headers,
        "",
    )
    .await
    {
        Ok((status, body)) => {
            let policy = client::policy::parse_policy_response(status, &body);
            inner.policy_manager.update_policy(policy);
        }
        Err(error) => {
            tracing::warn!(%error, "按角色拉取用户策略失败，继续使用当前策略");
        }
    }
}

/// 账号 + 口令登录：成功后保存返回的绑定 token，并按角色同步策略。
async fn login_user(inner: &Arc<Inner>, account: &str, password: &str) -> IpcResult {
    let account = account.trim();
    if account.is_empty() || password.trim().is_empty() {
        return Err(tr("Account and password cannot be empty").to_owned());
    }
    let body = serde_json::json!({ "account": account, "password": password }).to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/login",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Login request failed: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let parsed: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({}));
    let message = parsed
        .get("message")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(tr("Login failed"))
        .to_owned();
    if !(200..300).contains(&status) {
        if crate::friendly_error::is_account_disabled(&message) {
            return Err(crate::friendly_error::account_disabled());
        }
        return Err(message);
    }
    let bound = parsed
        .get("account")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let token = parsed
        .get("token")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let role = parsed
        .get("role")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("Free")
        .to_owned();
    if bound.is_empty() || token.is_empty() {
        return Err(tr("The login response is missing the account or token").to_owned());
    }
    if let Ok(mut guard) = inner.bound_account.lock() {
        *guard = Some(bound.clone());
    }
    refresh_policy_for_role(inner, &role).await;
    Ok(serde_json::json!({
        "account": bound,
        "token": token,
        "role": role,
        "message": message,
    }))
}

/// 请求 Web Server 给邮箱发送找回密码验证码（邮件逻辑全在服务端）。
async fn forgot_password(inner: &Arc<Inner>, email: &str) -> IpcResult {
    let email = email.trim();
    if email.is_empty() {
        return Err(tr("Email cannot be empty").to_owned());
    }
    let body = serde_json::json!({ "email": email }).to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/forgot",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to send the verification code: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let parsed: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({}));
    if !(200..300).contains(&status) {
        let message = parsed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(tr("Failed to send the verification code"));
        return Err(message.to_owned());
    }
    Ok(parsed)
}

/// 提交邮箱验证码与新密码；验证码校验全部在 Web Server 侧完成。
async fn reset_password(inner: &Arc<Inner>, email: &str, code: &str, password: &str) -> IpcResult {
    let email = email.trim();
    let code = code.trim();
    if email.is_empty() || code.is_empty() || password.is_empty() {
        return Err(tr("Email, verification code, and new password cannot be empty").to_owned());
    }
    let body = serde_json::json!({
        "email": email,
        "code": code,
        "password": password,
    })
    .to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/reset",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to reset the password: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let parsed: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({}));
    if !(200..300).contains(&status) {
        let message = parsed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(tr("Failed to reset the password"));
        return Err(message.to_owned());
    }
    Ok(parsed)
}

/// 给已绑定用户补设/修改找回邮箱（老账号没有邮箱时用）。
async fn update_user_email(inner: &Arc<Inner>, email: &str) -> IpcResult {
    let email = email.trim();
    if email.is_empty() {
        return Err(tr("Email cannot be empty").to_owned());
    }
    let body = serde_json::json!({ "email": email }).to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/email",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to save the email: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    let parsed: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|_| serde_json::json!({}));
    if !(200..300).contains(&status) {
        let message = parsed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(tr("Failed to save the email"));
        return Err(message.to_owned());
    }
    Ok(parsed)
}

/// 注册一个新用户（自注册），并**自动绑定**它的 token。
async fn register_user(
    inner: &Arc<Inner>,
    account: &str,
    password: &str,
    email: &str,
    phone: &str,
) -> IpcResult {
    let account = account.trim();
    if account.is_empty() {
        return Err(tr("Account cannot be empty").to_owned());
    }
    // 自助注册不允许与管理员/系统身份混淆的账号名（服务端还会兜底校验）。
    // 管理员在 Web 控制台添加用户走的是另一条路径，不受此限制。
    if let Some(word) = common::account::reserved_account_fragment(account) {
        return Err(tf(
            "The account name cannot contain the reserved word \"{word}\"; please choose another name",
            &[("word", word)],
        ));
    }
    let body = serde_json::json!({
        "account": account,
        "password": password,
        "email": email,
        "phone": phone,
    })
    .to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/register",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Registration request failed: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        return Err(tf(
            "Registration failed (HTTP {status}): {text}",
            &[("status", &status.to_string()), ("text", &text)],
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
        tf(
            "Unable to parse the registration response: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !parsed
        .get("success")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        let message = parsed
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(tr("Registration failed"))
            .to_owned();
        return Err(message);
    }
    let token = parsed
        .get("token")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if token.is_empty() {
        return Err(tr("Registration succeeded but no token was returned").to_owned());
    }
    // 注册完顺手绑定：这个节点从此归该用户。
    bind_user(inner, &token).await?;
    Ok(serde_json::json!({
        "account": account,
        "token": token,
    }))
}

/// 重启守护进程（配置改完、或者刚换了用户之后用）。
async fn restart(inner: &Arc<Inner>) -> IpcResult {
    info!("收到重启指令，守护进程即将退出并由服务管理器重新拉起");
    inner.restart.notify_waiters();
    Ok(serde_json::json!({ "restarting": true }))
}

/// 当前绑定身份（账号、角色、VIP 到期/剩余天数）。
async fn current_user_info(inner: &Arc<Inner>) -> IpcResult {
    let account = inner
        .bound_account
        .lock()
        .ok()
        .and_then(|value| value.clone());
    let Some(account) = account else {
        return Ok(serde_json::json!({ "account": null }));
    };
    let mut info = serde_json::json!({ "account": account });
    if let Ok((status, text)) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "GET",
        "/api/v1/users/me",
        "",
    )
    .await
    {
        if (200..300).contains(&status) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(user) = value.get("user") {
                    for key in [
                        "account",
                        "role",
                        "vip_level",
                        "vip_expires_at",
                        "vip_days_left",
                        "settings_updated_at",
                    ] {
                        if let Some(field) = user.get(key) {
                            info[key] = field.clone();
                        }
                    }
                }
            }
        }
    }
    Ok(info)
}

/// 某个 token 名下的节点列表。
async fn list_user_nodes(inner: &Arc<Inner>, token: &str) -> IpcResult {
    let token = token.trim();
    if token.is_empty() {
        return Ok(serde_json::json!({
            "success": true,
            "account": "",
            "peers": [],
        }));
    }
    let body = serde_json::json!({ "token": token }).to_string();
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/users/peers",
        &body,
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to query user nodes: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        // "没有名下节点"，不该把整页打成错误。
        if status == 403 && text.contains("token 未绑定任何用户") {
            return Ok(serde_json::json!({
                "success": true,
                "account": "",
                "peers": [],
            }));
        }
        return Err(crate::friendly_error::relay_error(status, &text));
    }
    Ok(serde_json::from_str(&text).map_err(|error| {
        tf(
            "Unable to parse the response: {error}",
            &[("error", &error.to_string())],
        )
    })?)
}

/// 可用作发布目标的 Server 节点列表。
async fn list_servers(inner: &Arc<Inner>) -> IpcResult {
    let (status, text) = web_request(
        &inner.ws_out_tx,
        &inner.pending_web,
        "POST",
        "/api/v1/servers/list",
        "{}",
    )
    .await
    .map_err(|error| {
        tf(
            "Failed to query Server nodes: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    if !(200..300).contains(&status) {
        return Err(crate::friendly_error::relay_error(status, &text));
    }
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
        tf(
            "Unable to parse the response: {error}",
            &[("error", &error.to_string())],
        )
    })?;
    // 顺带刷新「官方 Server」集合：发布端口上限只对它们生效。
    if let Some(servers) = value.get("servers").and_then(|value| value.as_array()) {
        let official = servers
            .iter()
            .filter(|server| {
                server.get("account").and_then(|value| value.as_str()) == Some("system_server")
            })
            .filter_map(|server| {
                server
                    .get("peer_id")
                    .and_then(|value| value.as_str())
                    .map(str::to_owned)
            });
        inner.service_manager.set_official_servers(official);
    }
    Ok(value)
}

/// 目标 Peer 是否是**官方** Server（归属内置 `system_server` 账号）。
async fn is_official_server(inner: &Arc<Inner>, peer_id: &str) -> bool {
    const SYSTEM_SERVER_ACCOUNT: &str = "system_server";
    let Ok(value) = list_servers(inner).await else {
        return false;
    };
    value
        .get("servers")
        .and_then(|servers| servers.as_array())
        .is_some_and(|servers| {
            servers.iter().any(|server| {
                server.get("peer_id").and_then(|value| value.as_str()) == Some(peer_id)
                    && server.get("account").and_then(|value| value.as_str())
                        == Some(SYSTEM_SERVER_ACCOUNT)
            })
        })
}

/// 经本节点发布的远程服务（Server 节点视角）。
async fn list_served_publishes(inner: &Arc<Inner>) -> IpcResult {
    let services = inner.service_manager.served_publishes().await;
    let domain = inner.service_manager.http_domain();
    let http_port = inner.service_manager.public_http_port();
    let https_port = inner.service_manager.public_https_port();
    Ok(serde_json::json!({
        "services": services
            .into_iter()
            .map(|service| serde_json::json!({
                "peer_id": service.peer_id,
                "service_id": service.service_id,
                "name": service.name,
                "proto": service.proto,
                "remote_port": service.remote_port,
                "first_seen": service.first_seen,
                "last_seen": service.last_seen,
                "cname": service.cname,
                "domain": &domain,
                "http_port": http_port,
                "https_port": https_port,
                "custom_domains": service
                    .custom_domains
                    .split(',')
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Server 节点修改“经我发布”的入口：TCP/UDP 换端口，HTTP/HTTPS 换短码。
async fn update_served_publish(
    inner: &Arc<Inner>,
    peer_id: &str,
    service_id: &str,
    remote_port: Option<u16>,
    cname: Option<String>,
) -> IpcResult {
    let peer_id = peer_id.trim();
    let service_id = service_id.trim();
    if peer_id.is_empty() || service_id.is_empty() {
        return Err(tr("Publisher ID and service ID cannot be empty").to_owned());
    }
    let service = inner
        .service_manager
        .served_publish(peer_id, service_id)
        .await
        .ok_or_else(|| {
            tf(
                "Published service does not exist: {id}",
                &[("id", &service_id)],
            )
        })?;
    let web = common::is_web_publish_proto(&service.proto);
    let mut new_port = 0u16;
    let mut new_cname = String::new();
    if web {
        let Some(requested) = cname else {
            return Err(tr("HTTP/HTTPS publishing uses a 5-character code, not a port").to_owned());
        };
        let (updated, assigned) = inner
            .service_manager
            .set_served_publish_cname(peer_id, service_id, &requested)
            .await
            .map_err(|error| {
                tf(
                    "Failed to change the access code: {error}",
                    &[("error", &error)],
                )
            })?;
        let _ = updated;
        new_cname = assigned;
    } else {
        let Some(port) = remote_port else {
            return Err(tr("TCP/UDP publishing requires a new entry port").to_owned());
        };
        inner
            .service_manager
            .set_served_publish_port(peer_id, service_id, port)
            .await
            .map_err(|error| {
                tf(
                    "Failed to change the entry port: {error}",
                    &[("error", &error)],
                )
            })?;
        new_port = port;
        // 关闭旧入口：旧监听任务 + 事件循环里的去重表都清掉，发布方随后
        // 用新端口重新发布（服务端按请求端口重新绑定）。
        if let Ok(mut map) = inner.served_listeners.lock() {
            for handle in map
                .remove(&format!("{peer_id}\0{service_id}"))
                .unwrap_or_default()
            {
                handle.notify_one();
            }
        }
        if let Ok(mut drop) = inner.dynamic_drop.lock() {
            drop.insert(service_id.to_owned());
        }
        if let Ok(old_port) = u16::try_from(service.remote_port) {
            if old_port != 0 {
                client::wireguard::firewall::remove_publish_port(&service.proto, old_port);
            }
        }
    }
    // 发布到本机：同一进程里直接更新发布记录并让 self_publish 重建入口。
    if peer_id == inner.peer_id {
        if let Some(mut publish) = inner.service_manager.publish_service(service_id).await {
            let changed = (new_port != 0 && publish.remoteport != i64::from(new_port))
                || (!new_cname.is_empty() && publish.cname != new_cname);
            if new_port != 0 {
                publish.remoteport = i64::from(new_port);
            }
            if !new_cname.is_empty() {
                publish.cname = new_cname.clone();
                publish.domain = inner.service_manager.http_domain();
                publish.web_port = i64::from(inner.service_manager.public_port_for(&publish.proto));
            }
            if changed {
                let _ = inner.service_manager.update_publish_service(publish).await;
                inner.refresh_wake.notify_one();
            }
        }
    } else {
        let frame = RoutedFrame {
            target: RouteTarget::Peer(peer_id.to_owned()),
            frame: ProxyFrame::PublishUpdate {
                service_id: service_id.to_owned(),
                port: new_port,
                cname: new_cname.clone(),
                domain: inner.service_manager.http_domain(),
                web_port: if common::is_web_publish_proto(&service.proto) {
                    inner.service_manager.public_port_for(&service.proto)
                } else {
                    0
                },
            },
        };
        if !inner.proxy_out_tx.send(frame) {
            warn!(
                %peer_id,
                %service_id,
                "发布配置更新未送达发布方（对端可能仍显示旧端口）"
            );
        }
    }
    Ok(serde_json::json!({
        "peer_id": peer_id,
        "service_id": service_id,
        "remote_port": new_port,
        "cname": new_cname,
    }))
}

/// 本机审计日志（最多 5 天，普通版在 GUI 本地查看）。
#[allow(clippy::too_many_arguments)]
async fn list_audit_logs(
    inner: &Arc<Inner>,
    from: Option<i64>,
    to: Option<i64>,
    actor_id: Option<String>,
    event_category: Option<String>,
    page: Option<u32>,
    page_size: Option<u32>,
) -> IpcResult {
    let page = page.unwrap_or(1).max(1);
    let page_size = page_size.unwrap_or(50).clamp(1, 200);
    let filter = shared_control::models::AuditLogFilter {
        from,
        to,
        actor_id,
        event_category,
        ..Default::default()
    };
    let offset = i64::from(page - 1) * i64::from(page_size);
    let (items, total) = inner
        .database
        .query_local_audit(&filter, i64::from(page_size), offset)
        .await
        .map_err(|error| {
            tf(
                "Failed to read the audit log: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({
        "items": items,
        "total": total,
        "page": page,
        "page_size": page_size,
    }))
}

/// 用户自定义的发布目标。
async fn list_custom_servers(inner: &Arc<Inner>) -> IpcResult {
    let entries = inner
        .database
        .list_custom_servers()
        .await
        .map_err(|error| {
            tf(
                "Failed to read custom servers: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({
        "servers": entries
            .into_iter()
            .map(|entry| serde_json::json!({
                "peer_id": entry.peer_id,
                "label": entry.label,
                "created_at": entry.created_at,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// 添加自定义发布目标。
async fn add_custom_server(inner: &Arc<Inner>, peer_id: &str, label: &str) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Peer ID cannot be empty").to_owned());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default();
    inner
        .database
        .add_custom_server(peer_id, label.trim(), now)
        .await
        .map_err(|error| {
            tf(
                "Failed to write the custom server: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "peer_id": peer_id }))
}

/// 删除自定义发布目标。
async fn remove_custom_server(inner: &Arc<Inner>, peer_id: &str) -> IpcResult {
    let removed = inner
        .database
        .delete_custom_server(peer_id.trim())
        .await
        .map_err(|error| {
            tf(
                "Failed to delete the custom server: {error}",
                &[("error", &error.to_string())],
            )
        })?;
    Ok(serde_json::json!({ "peer_id": peer_id, "removed": removed }))
}

/// 测速：到目标节点的一次数据面往返。
async fn measure_latency(inner: &Arc<Inner>, peer_id: &str) -> IpcResult {
    let peer_id = peer_id.trim();
    if peer_id.is_empty() {
        return Err(tr("Peer ID cannot be empty").to_owned());
    }
    let (tx, rx) = oneshot::channel();
    inner
        .latency_probes
        .lock()
        .expect("探针表锁")
        .insert(peer_id.to_owned(), (Instant::now(), tx));
    let frame = RoutedFrame {
        target: RouteTarget::Peer(peer_id.to_owned()),
        frame: client::proxy::ProxyFrame::ServiceInfoRequest {
            service_id: LATENCY_PROBE_SERVICE_ID.to_owned(),
        },
    };
    if !inner.proxy_out_tx.send(frame) {
        inner
            .latency_probes
            .lock()
            .expect("探针表锁")
            .remove(peer_id);
        return Err(
            tr("The data-plane outbound channel is closed; cannot measure latency").to_owned(),
        );
    }
    match tokio::time::timeout(LATENCY_TIMEOUT, rx).await {
        Ok(Ok(millis)) => Ok(serde_json::json!({
            "peer_id": peer_id,
            "latency_ms": millis,
        })),
        Ok(Err(_)) => Err(tf(
            "{peer_id} did not respond to the latency probe",
            &[("peer_id", peer_id)],
        )),
        Err(_) => {
            inner
                .latency_probes
                .lock()
                .expect("探针表锁")
                .remove(peer_id);
            Err(tf(
                "Latency probe to {peer_id} timed out (the connection may not be established)",
                &[("peer_id", peer_id)],
            ))
        }
    }
}

/// 速度反馈开关。
async fn set_speed_feedback(inner: &Arc<Inner>, enabled: bool) -> IpcResult {
    inner.bandwidth.set_enabled(enabled).await;
    Ok(serde_json::json!({ "enabled": enabled }))
}

/// 取出一次测速探针（帧处理器收到对端应答时调用）：返回发起时刻与应答
pub fn take_latency_probe(
    probes: &LatencyProbes,
    peer_id: &str,
) -> Option<(Instant, oneshot::Sender<u64>)> {
    probes.lock().expect("探针表锁").remove(peer_id)
}

/// 回填一次测速结果（**不在持有探针表锁时调用**）。
pub fn finish_latency_probe(waiter: (Instant, oneshot::Sender<u64>), elapsed: Duration) -> bool {
    let (_started, sender) = waiter;
    sender.send(elapsed.as_millis() as u64).is_ok()
}

/// 探测本机对外地址：优先 STUN，其次信令观察到的公网 IP / 本地全局地址。
pub(crate) async fn detect_external_addresses() -> (String, String, String) {
    let mut ipv4 = String::new();
    let mut ipv6 = String::new();
    let mut source = Vec::new();

    // STUN：同时可能返回 IPv4 或 IPv6 映射地址。
    let stuns = common::default_stun_servers();
    if let Ok(Some(mapped)) = tokio::time::timeout(
        Duration::from_secs(4),
        crate::stun::discover_public_ip(&stuns),
    )
    .await
    {
        match mapped.ip() {
            std::net::IpAddr::V4(v4) if !v4.is_unspecified() && !v4.is_loopback() => {
                ipv4 = v4.to_string();
                source.push("STUN");
            }
            std::net::IpAddr::V6(v6) if !v6.is_unspecified() && !v6.is_loopback() => {
                ipv6 = v6.to_string();
                source.push("STUN");
            }
            _ => {}
        }
    }

    // 信令看到的公网 IP 兜底（服务端按注册连接来源回填）。
    if ipv4.is_empty() {
        let observed = crate::signal::public_ip();
        if let Ok(std::net::IpAddr::V4(v4)) = observed.parse::<std::net::IpAddr>() {
            if !v4.is_unspecified() && !v4.is_loopback() {
                ipv4 = v4.to_string();
                source.push(tr("control plane observation"));
            }
        }
    }

    // 本地全局 IPv6：没有 STUN v6 时用系统地址（排除 link-local/ULA/回环）。
    if ipv6.is_empty() {
        if let Some(std::net::IpAddr::V6(v6)) = crate::transport::get_all_local_ips()
            .into_iter()
            .find(|ip| match ip {
                std::net::IpAddr::V6(v6) => {
                    !v6.is_loopback()
                        && !v6.is_unspecified()
                        && !v6.is_unicast_link_local()
                        && !v6.is_unique_local()
                }
                _ => false,
            })
        {
            ipv6 = v6.to_string();
            source.push(tr("local global IPv6"));
        }
    }

    let source = if source.is_empty() {
        tr("Not detected").to_owned()
    } else {
        source.join(" / ")
    };
    (ipv4, ipv6, source)
}

/// IPC 版：[`detect_external_addresses`] 的 JSON 包装。
async fn detect_server_address() -> IpcResult {
    let (ipv4, ipv6, source) = detect_external_addresses().await;
    Ok(serde_json::json!({
        "ipv4": ipv4,
        "ipv6": ipv6,
        "source": source,
    }))
}

/// 解析 `host:port` / `port` 里的端口。
fn listen_port(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    value
        .rsplit_once(':')
        .map(|(_, port)| port)
        .unwrap_or(value)
        .parse::<u16>()
        .ok()
        .filter(|port| *port > 0)
}

/// 候选端口采样：范围很大时只取首尾与中间若干点，避免一次检测等待过久。
fn sample_range(begin: u16, end: u16, limit: usize) -> Vec<u16> {
    if begin == 0 || begin > end {
        return Vec::new();
    }
    let span = u32::from(end) - u32::from(begin) + 1;
    if span <= limit as u32 {
        return (begin..=end).collect();
    }
    let step = (span / limit as u32).max(1);
    let mut ports = Vec::new();
    let mut port = u32::from(begin);
    while port <= u32::from(end) && ports.len() < limit {
        ports.push(port as u16);
        port += step;
    }
    if ports.last().copied() != Some(end) {
        ports.push(end);
    }
    ports
}

/// 检测服务器节点的对外端口。
async fn check_server_ports(inner: &Arc<Inner>) -> IpcResult {
    let config = inner.server_check.refreshed();
    let Some((begin, end)) = config.port_range else {
        return Ok(serde_json::json!({
            "port_range_configured": false,
            "port_begin": serde_json::Value::Null,
            "port_end": serde_json::Value::Null,
            "entries": [],
            "message": tr("The entry port range (port_begin / port_end) has not been set. Set and save it in the \"Server Node\" card, then check the external ports."),
        }));
    };

    // 本节点自己正在使用的端口：已发布入口 + clientd 监听端口 + TURN 中继段。
    let mut own_ports: std::collections::HashSet<u16> = std::collections::HashSet::new();
    for service in inner.service_manager.served_publishes().await {
        if let Ok(port) = u16::try_from(service.remote_port) {
            if port > 0 {
                own_ports.insert(port);
            }
        }
    }
    for value in [
        &config.http_listen,
        &config.https_listen,
        &config.turn_udp_listen,
        &config.turn_tcp_listen,
    ] {
        if let Some(port) = listen_port(value) {
            own_ports.insert(port);
        }
    }
    let relay_range = config.turn_relay_range;
    if let Some((relay_begin, relay_end)) = relay_range {
        for port in sample_range(relay_begin, relay_end, 8) {
            own_ports.insert(port);
        }
    }
    let in_relay_range = |port: u16| {
        relay_range
            .map(|(begin, end)| port >= begin && port <= end)
            .unwrap_or(false)
    };

    // 去重后的候选端口：服务器自身入口（TCP）+ 端口范围采样（TCP）。
    fn push_unique(candidates: &mut Vec<(u16, &'static str)>, port: u16, proto: &'static str) {
        if !candidates.iter().any(|(existing, _)| *existing == port) {
            candidates.push((port, proto));
        }
    }
    let mut candidates: Vec<(u16, &'static str)> = Vec::new();
    for value in [
        &config.http_listen,
        &config.https_listen,
        &config.turn_tcp_listen,
    ] {
        if let Some(port) = listen_port(value) {
            push_unique(&mut candidates, port, "tcp");
        }
    }
    if let Some(port) = listen_port(&config.turn_udp_listen) {
        push_unique(&mut candidates, port, "udp");
    }
    if let Some((relay_begin, relay_end)) = relay_range {
        for port in sample_range(relay_begin, relay_end, 4) {
            push_unique(&mut candidates, port, "udp");
        }
    }
    for port in sample_range(begin, end, 32) {
        push_unique(&mut candidates, port, "tcp");
    }

    let mut entries = Vec::new();
    let mut probe_ports = Vec::new();
    for (port, proto) in candidates {
        let in_use_by_self = own_ports.contains(&port) || in_relay_range(port);
        let local_free = if in_use_by_self {
            true
        } else if proto == "tcp" {
            tokio::net::TcpListener::bind(("0.0.0.0", port))
                .await
                .is_ok()
        } else {
            tokio::net::UdpSocket::bind(("0.0.0.0", port)).await.is_ok()
        };
        // 本节点自己占用的端口（80/443/3478、已发布入口）也要做外网回探：
        if (in_use_by_self || local_free) && proto == "tcp" {
            probe_ports.push(port);
        }
        entries.push(serde_json::json!({
            "port": port,
            "proto": proto,
            "reachable": serde_json::Value::Null,
            "local_free": local_free,
            "in_use_by_self": in_use_by_self,
            "message": if in_use_by_self {
                tr("In use by this node (excluded, not treated as a conflict)")
            } else if local_free && proto == "udp" {
                tr("UDP port is free locally (no handshake, cannot be probed from outside)")
            } else if local_free {
                tr("Free locally")
            } else {
                tr("In use locally by another program")
            },
        }));
    }

    // 控制面回探：由 Web Server 从外部连接这些端口。
    let mut control_note = String::new();
    if !probe_ports.is_empty() {
        let body = serde_json::json!({ "ports": probe_ports, "proto": "tcp" }).to_string();
        match web_request_with_timeout(
            &inner.ws_out_tx,
            &inner.pending_web,
            "POST",
            "/api/v1/servers/port-check",
            &body,
            Duration::from_secs(12),
        )
        .await
        {
            Ok((status, text)) if (200..300).contains(&status) => {
                if let Ok(result) = serde_json::from_str::<serde_json::Value>(&text) {
                    if result.get("success").and_then(|value| value.as_bool()) == Some(false) {
                        control_note = result
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or(tr("The control plane rejected the port probe request"))
                            .to_owned();
                    } else if let Some(summary) =
                        result.get("message").and_then(|value| value.as_str())
                    {
                        control_note = summary.to_owned();
                    }
                    if let Some(results) = result.get("results").and_then(|value| value.as_array())
                    {
                        for item in results {
                            let Some(port) = item.get("port").and_then(|value| value.as_u64())
                            else {
                                continue;
                            };
                            let reachable = item.get("reachable").and_then(|value| value.as_bool());
                            let error = item
                                .get("error")
                                .and_then(|value| value.as_str())
                                .unwrap_or_default();
                            for entry in entries.iter_mut() {
                                if entry.get("port").and_then(|value| value.as_u64()) == Some(port)
                                {
                                    let in_use_by_self = entry
                                        .get("in_use_by_self")
                                        .and_then(|value| value.as_bool())
                                        .unwrap_or(false);
                                    entry["reachable"] = serde_json::json!(reachable);
                                    let owner = if in_use_by_self {
                                        tr("in use by this node")
                                    } else {
                                        tr("free locally")
                                    };
                                    entry["message"] = serde_json::json!(match reachable {
                                        Some(true) => tf(
                                            "Reachable from the internet ({owner})",
                                            &[("owner", owner)],
                                        ),
                                        Some(false) if error.is_empty() => tf(
                                            "Unreachable from the internet ({owner}; check port mapping/firewall)",
                                            &[("owner", owner)],
                                        ),
                                        Some(false) => tf(
                                            "Unreachable from the internet ({owner}): {error}",
                                            &[("owner", owner), ("error", error)],
                                        ),
                                        None => tf("Cannot probe ({owner})", &[("owner", owner)]),
                                    });
                                }
                            }
                        }
                    }
                } else {
                    control_note = tr(
                        "Unable to parse the control plane response; no external probe result was obtained",
                    )
                    .to_owned();
                }
            }
            Ok((status, _)) => {
                control_note = tf(
                    "Control plane probe failed (HTTP {status}); make sure the service is registered with the control plane",
                    &[("status", &status.to_string())],
                );
            }
            Err(error) => {
                control_note = tf(
                    "The control plane is not connected; the external probe was skipped: {error}",
                    &[("error", &error.to_string())],
                );
            }
        }
    } else {
        control_note = tr(
            "No TCP ports available to probe (the port range is empty or all ports are in use by this node)",
        )
        .to_owned();
    }

    let reachable = entries
        .iter()
        .filter(|entry| entry.get("reachable").and_then(|value| value.as_bool()) == Some(true))
        .count();
    let unreachable = entries
        .iter()
        .filter(|entry| entry.get("reachable").and_then(|value| value.as_bool()) == Some(false))
        .count();
    let mut message = tf(
        "Port range {begin}-{end}: checked {total} ports, {reachable} reachable from the internet, {unreachable} unreachable.",
        &[
            ("begin", &begin.to_string()),
            ("end", &end.to_string()),
            ("total", &entries.len().to_string()),
            ("reachable", &reachable.to_string()),
            ("unreachable", &unreachable.to_string()),
        ],
    );
    if !control_note.is_empty() {
        message.push(' ');
        message.push_str(&control_note);
    }

    Ok(serde_json::json!({
        "port_range_configured": true,
        "port_begin": begin,
        "port_end": end,
        "entries": entries,
        "message": message,
    }))
}

/// Web 中转的辅助：给 IPC 用的一个 `WebRelay::Background`（运行期）。
#[allow(dead_code)]
fn background_relay(inner: &Inner) -> WebRelay<'_> {
    WebRelay::Background {
        tx: &inner.ws_out_tx,
        pending: &inner.pending_web,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 默认名称按序号避让已有名称；名称归一按字符截断且不允许空白。
    #[test]
    fn access_names_default_and_normalize() {
        assert_eq!(
            super::next_default_name(Vec::<&str>::new(), "wireguard"),
            "wireguard1"
        );
        assert_eq!(
            super::next_default_name(["wireguard1", "wireguard3"], "wireguard"),
            "wireguard2"
        );
        assert_eq!(
            super::next_default_name(["Rdp1", "Rdp2", "自定义"], "Rdp"),
            "Rdp3"
        );
        assert_eq!(super::normalize_access_name("  我的服务器  "), "我的服务器");
        assert!(super::normalize_access_name("   ").is_empty());
        // 64 个字符截断（中文按字符计，不按字节）。
        let long = "中".repeat(80);
        assert_eq!(super::normalize_access_name(&long).chars().count(), 64);
    }

    /// 监听地址解析：`0.0.0.0:443` / `[::]:443` / 裸 `443` 都要拿到端口。
    #[test]
    fn listen_port_parses_host_port_forms() {
        assert_eq!(super::listen_port("0.0.0.0:443"), Some(443));
        assert_eq!(super::listen_port("[::]:443"), Some(443));
        assert_eq!(super::listen_port("3478"), Some(3478));
        assert_eq!(super::listen_port(""), None);
        assert_eq!(super::listen_port("0.0.0.0:0"), None);
        assert_eq!(super::listen_port("garbage"), None);
    }

    /// 端口范围很大时只采样有界数量，避免 GUI 一次检测等几十秒。
    #[test]
    fn sample_range_is_bounded_and_keeps_edges() {
        let ports = super::sample_range(20_000, 20_009, 32);
        assert_eq!(ports, (20_000..=20_009).collect::<Vec<_>>());

        let ports = super::sample_range(20_000, 30_000, 16);
        assert!(ports.len() <= 17, "采样必须有界: {ports:?}");
        assert_eq!(ports.first().copied(), Some(20_000));
        assert_eq!(ports.last().copied(), Some(30_000));

        assert!(super::sample_range(0, 100, 16).is_empty());
        assert!(super::sample_range(200, 100, 16).is_empty());
    }

    /// 泛域名入口的四种协议都接受；它们没有入口端口，`remoteport` 一律归一为 0。
    #[test]
    fn normalize_publish_accepts_web_protocols() {
        for proto in ["http", "https", "ws", "wss", "HTTP", "WS", "WSS"] {
            let (_, normalized, _, _, _, remoteport) =
                normalize_publish("web", proto, "127.0.0.1", 8080, "peer-b", 0)
                    .unwrap_or_else(|error| panic!("{proto} 发布应被接受: {error}"));
            assert_eq!(normalized, proto.to_ascii_lowercase());
            assert_eq!(remoteport, 0, "Web/WSS 发布入口端口固定为 0");
        }
        assert!(normalize_publish("web", "smtp", "127.0.0.1", 25, "peer-b", 0).is_err());
        assert!(normalize_publish("web", "", "127.0.0.1", 25, "peer-b", 0).is_err());
    }

    /// 入口端口只是 GUI 不提供编辑；IPC API 仍必须保留调用方显式指定的端口
    /// （旧设备迁移与「经我发布」修改都依赖它）。
    #[test]
    fn normalize_publish_preserves_api_supplied_entry_port() {
        for proto in ["tcp", "udp"] {
            for port in [0_u16, 1, 20000, 65535] {
                let (_, _, _, _, _, remoteport) =
                    normalize_publish("legacy-service", proto, "127.0.0.1", 8080, "peer-b", port)
                        .unwrap_or_else(|error| panic!("{proto} 发布应被接受: {error}"));
                assert_eq!(remoteport, port, "API 指定的入口端口必须原样保留");
            }
        }
    }

    /// WS/WSS 与 HTTP/HTTPS 一样可以绑定自定义域名；tcp/udp 一律拒绝。
    #[test]
    fn normalize_publish_domains_accepts_websocket_protocols() {
        for proto in ["http", "https", "ws", "wss"] {
            let domains = super::normalize_publish_domains(
                proto,
                vec!["Chat.Example.com".to_owned(), "chat.example.com".to_owned()],
            )
            .unwrap_or_else(|error| panic!("{proto} 应允许自定义域名: {error}"));
            assert_eq!(
                domains,
                vec!["chat.example.com".to_owned()],
                "去重 + 小写归一"
            );
        }
        assert!(super::normalize_publish_domains("tcp", vec!["a.example.com".to_owned()]).is_err());
        assert!(super::normalize_publish_domains("udp", vec!["a.example.com".to_owned()]).is_err());
    }

    /// 探针回填：`take` 之后表里必须已移除，回填发生在**锁外**。
    #[test]
    fn latency_probe_take_removes_and_finishes_after_unlock() {
        let probes: LatencyProbes = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (tx, mut rx) = oneshot::channel();
        probes
            .lock()
            .expect("探针表锁")
            .insert("peer_a".to_owned(), (Instant::now(), tx));

        let waiter = take_latency_probe(&probes, "peer_a").expect("应取到探针");
        assert!(
            probes.lock().expect("探针表锁").is_empty(),
            "take 之后表里不能残留（否则回填会再次加锁）"
        );
        assert!(finish_latency_probe(waiter, Duration::from_millis(7)));
        assert_eq!(rx.try_recv().expect("应收到测速结果"), 7);
        assert!(take_latency_probe(&probes, "peer_a").is_none());
    }

    /// 发布参数校验：空名/未知协议/0 端口/非法地址/空目标都必须拒绝；
    #[test]
    fn normalize_publish_rejects_invalid_targets_and_normalizes() {
        assert!(normalize_publish("", "tcp", "", 8080, "p", 0).is_err());
        assert!(normalize_publish("n", "ftp", "", 8080, "p", 0).is_err());
        assert!(normalize_publish("n", "tcp", "", 0, "p", 0).is_err());
        assert!(normalize_publish("n", "tcp", "not-an-ip", 8080, "p", 0).is_err());
        assert!(normalize_publish("n", "tcp", "", 8080, "", 0).is_err());

        let (name, proto, addr, port, peer, remote) =
            normalize_publish("  n  ", " TCP ", "", 8080, " peer ", 9090).expect("合法参数");
        assert_eq!(name, "n");
        assert_eq!(proto, "tcp");
        assert_eq!(addr, "127.0.0.1");
        assert_eq!(port, 8080);
        assert_eq!(peer, "peer");
        assert_eq!(remote, 9090);
    }

    #[test]
    fn rdp_access_is_flagged_by_exinfo_kind() {
        let rdp = AccessService {
            id: 1,
            name: "Rdp1".into(),
            passive_service_id: "123456789".into(),
            password: "p".into(),
            local_port: 0,
            state: "Connected".into(),
            exinfo: "{\"kind\":\"rdp\"}".into(),
            updated_at: 0,
        };
        assert!(is_rdp_access(&rdp));
        let mesh = AccessService {
            exinfo: "{\"kind\":\"wireguard\"}".into(),
            ..rdp.clone()
        };
        assert!(!is_rdp_access(&mesh));
    }

    /// 回归：同一 Peer 有多条访问记录时，必须挑**活的那条**。
    ///
    /// 用户重连会留下一条 Stopped 的旧记录 + 一条 Connected 的新记录，两条都
    /// 路由到同一个 Peer。旧实现用 `find` 取第一条，若旧的排在前面就会命中
    /// 已停止的记录，于是"已经 ping 得通"的对端在组网列表里被过滤掉。
    #[test]
    fn mesh_row_prefers_active_access_record() {
        let peer_id = "a20039";
        let rows = vec![
            AccessService {
                id: 1,
                name: "wireguard1".into(),
                passive_service_id: "468581085".into(),
                password: "123456".into(),
                local_port: 1,
                state: "Stopped".into(),
                exinfo: String::new(),
                updated_at: 0,
            },
            AccessService {
                id: 4,
                name: "wgmesh".into(),
                passive_service_id: "526407995".into(),
                password: "123456".into(),
                local_port: 2,
                state: "Connected".into(),
                exinfo: String::new(),
                updated_at: 0,
            },
        ];
        let routes: std::collections::HashMap<i64, String> =
            [(1_i64, peer_id.to_owned()), (4_i64, peer_id.to_owned())]
                .into_iter()
                .collect();
        let pick =
            |state: &str| state == service_state::CONNECTED || state == service_state::CONNECTING;
        let row = rows
            .iter()
            .filter(|row| {
                routes.get(&row.id).map(String::as_str) == Some(peer_id)
                    || row.passive_service_id == "526407995"
            })
            .max_by_key(|row| u8::from(pick(&row.state)))
            .expect("必须选中一条记录");
        assert_eq!(row.id, 4, "必须选中 Connected 的那条");
    }

    /// 组网状态的 JSON 形状是 GUI 的契约：running/virtual_ip 必须稳定。
    #[test]
    fn wireguard_status_json_shape_is_stable() {
        let stopped = describe_wireguard(&WireGuardStatus::Stopped);
        assert_eq!(stopped["running"], false);
        let running = describe_wireguard(&WireGuardStatus::Running {
            backend: "memory",
            iface: "utun4".into(),
            virtual_ip: "100.64.0.2/10".into(),
            listen_port: 51820,
            public_key: "pk".into(),
        });
        assert_eq!(running["running"], true);
        assert_eq!(running["virtual_ip"], "100.64.0.2");
        assert_eq!(running["listen_port"], 51820);
        assert_eq!(running["iface"], "utun4");
    }

    /// 被动方的成员判定：有公钥看 WG 对端表，没有才退回 live。
    #[test]
    fn passive_peer_inclusion_prefers_wireguard_peer_table() {
        // 有公钥 + 真实 WG 对端 → 是成员（即使控制面 live=false，例如 iOS NE）。
        assert!(include_passive_peer("pk", false, true));
        assert!(!include_passive_peer("pk", true, false));
        assert!(include_passive_peer("", true, false));
        assert!(!include_passive_peer("  ", false, true));
    }
}
