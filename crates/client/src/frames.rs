//! 数据面帧处理：代理 DataChannel 上的协议帧解码与分发。

use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use crate::runtime::{channel_id_label, send_own_hello};
use anyhow::Result;
use client::wireguard::exinfo::WireGuardExInfo;
use client::{
    policy::PolicyManager,
    proxy::{
        AccessListenerHandle, LoopOutbox, ProxyBridge, ProxyFrame, RouteTarget, RoutedFrame,
        TcpProxyListener, TcpProxyTarget,
    },
    service_manager::{ConnectAction, PublishAction, ServiceManager},
    session::{EndpointHelloState, SessionManager},
    storage::service_state,
    udp_proxy::{RoutedUdp, UdpProxyListener, UdpProxyTarget},
};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// 帧处理器所需的共享状态借用集。
pub struct FrameCtx<'a> {
    /// 会话表（端点自述落点与会话代次查询）。
    pub sessions: &'a mut SessionManager,
    /// 服务管理器（发布/访问请求裁决、授权校验与状态迁移）。
    pub service_manager: &'a ServiceManager,
    /// TCP 代理会话归属表：session_id → 所属 Peer。
    pub tcp_session_owner: &'a mut HashMap<String, String>,
    /// TCP 会话对应的服务 ID（入站 OpenSession 解出），用于按服务关闭会话。
    pub tcp_session_service: &'a mut HashMap<String, String>,
    /// 动态入口去重表：service_id → (proto, 实际端口)。
    pub dynamic_entries: &'a mut HashMap<String, (String, u16)>,
    /// 动态发布入口关闭句柄：`peer\\0service_id` → 监听任务。
    pub served_listeners: &'a Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
    /// 访问服务本地入口登记：行 ID → (监听端口, 会话代次)。
    pub access_listeners: &'a mut HashMap<i64, AccessListenerHandle>,
    /// 动态/访问侧 UDP 入口监听器集合。
    pub udp_proxy_listeners: &'a mut Vec<Arc<UdpProxyListener>>,
    /// 本端端点自述（入口建立后补发并翻转角色）。
    pub own_hello: &'a mut EndpointHelloState,
    /// 访问路由：passive_service_id → 托管 Peer。
    pub access_routes: &'a HashMap<i64, String>,
    /// 主动代理桥接（动态入口/访客入口的出站）。
    pub local_bridge: &'a ProxyBridge,
    /// 被动代理桥接（会话帧目标侧出站）。
    pub target_bridge: &'a ProxyBridge,
    /// TCP 代理目标组件（OpenSession → 本地服务）。
    pub proxy_target: &'a Arc<TcpProxyTarget>,
    /// UDP 代理目标组件（UDP 报文 → 本地服务）。
    pub udp_proxy_target: &'a Arc<UdpProxyTarget>,
    /// 桥接出站帧通道（**事件循环侧**：绝不阻塞，见 [`LoopOutbox`]）。
    pub proxy_out_tx: &'a LoopOutbox,
    /// UDP 出站报文通道。
    pub udp_out_tx: &'a mpsc::Sender<RoutedUdp>,
    /// 策略管理器（动态入口按策略限速）。
    pub policy_manager: &'a Arc<PolicyManager>,
    /// 用户绑定凭据（发布请求的认证要求）。
    pub verify_token: &'a Option<String>,
    /// WireGuard 组网运行时（阶段四）：提供本端公钥/虚拟 IP，
    pub wireguard: &'a Arc<client::wireguard::runtime::WireGuardRuntime>,
    /// 带宽统计监管器（阶段一）：提供统计器，并让新建的监听器拿到归属标签。
    pub bandwidth: &'a Arc<client::bandwidth::BandwidthSupervisor>,
    /// 在途测速探针（GUI 的"测速"用）：收到对端应答时回填耗时。
    pub latency_probes: &'a crate::ipc_service::LatencyProbes,
}

/// 记录动态发布入口的关闭句柄，供服务器“经我发布-断开”释放端口。
fn remember_served_listener(
    listeners: &Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
    peer_id: &str,
    service_id: &str,
    handle: Arc<tokio::sync::Notify>,
) {
    let key = format!("{peer_id}\0{service_id}");
    if let Ok(mut map) = listeners.lock() {
        map.entry(key).or_default().push(handle);
    }
}

/// 关闭某条“经我发布”的动态入口：停止监听、移除去重表与防火墙规则。
///
/// 返回被关闭的 `(proto, port)`（没有入口时返回 `None`）。与
/// `PublishRemove` 的清理逻辑保持一致，供服务端改端口时复用。
fn close_dynamic_entry(
    dynamic_entries: &mut HashMap<String, (String, u16)>,
    served_listeners: &Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>>,
    udp_proxy_listeners: &mut Vec<Arc<UdpProxyListener>>,
    peer_id: &str,
    service_id: &str,
) -> Option<(String, u16)> {
    let removed = dynamic_entries.remove(service_id);
    if let Some((proto, port)) = &removed {
        if !common::is_web_publish_proto(proto) {
            client::wireguard::firewall::remove_publish_port(proto, *port);
        }
    }
    if let Ok(mut map) = served_listeners.lock() {
        for handle in map
            .remove(&format!("{peer_id}\0{service_id}"))
            .unwrap_or_default()
        {
            handle.notify_one();
        }
    }
    if let Some((proto, port)) = &removed {
        if proto == "udp" {
            udp_proxy_listeners.retain(|listener| {
                let same_peer =
                    matches!(listener.route(), RouteTarget::Peer(peer) if peer == peer_id);
                let same_port = listener
                    .local_addr()
                    .map(|addr| addr.port() == *port)
                    .unwrap_or(false);
                !(same_peer && same_port)
            });
        }
    }
    removed
}

/// 从组网控制帧里取 `service_id`。
fn service_id_of(frame: &ProxyFrame) -> String {
    match frame {
        ProxyFrame::ServiceInfoRequest { service_id }
        | ProxyFrame::ServiceInfoReply { service_id, .. }
        | ProxyFrame::WireGuardPeerConfig { service_id, .. }
        | ProxyFrame::WireGuardPeerRemove { service_id, .. }
        | ProxyFrame::RdpSessionClose { service_id }
        | ProxyFrame::WireGuardPeerConfigAck { service_id, .. } => service_id.clone(),
        _ => String::new(),
    }
}

/// 取本端的组网身份（虚拟 IP + 密钥），未启用组网时返回 `None`。
async fn wireguard_local_identity(
    service_manager: &ServiceManager,
    runtime: &client::wireguard::runtime::WireGuardRuntime,
) -> Option<client::wireguard::handshake::LocalIdentity> {
    use client::wireguard::runtime::WireGuardStatus;
    let db = service_manager.database();
    let service = client::wireguard::bootstrap::existing_wireguard(db)
        .await
        .ok()
        .flatten()?;
    let mut identity = client::wireguard::handshake::local_identity_from_service(&service).ok()?;
    if let WireGuardStatus::Running {
        public_key,
        virtual_ip,
        ..
    } = runtime.status().await
    {
        identity.public_key = public_key;
        identity.virtual_ip = virtual_ip;
    }
    // 允许网段是**本机**策略，不能从 `_wireguard` 的全局 exinfo 带进
    identity.self_networks.clear();
    identity.remote_networks.clear();
    Some(identity)
}

/// 取指向某个被动服务的访问记录里配置的 `allowips`（多条则取并集）。
async fn access_allowips_for(
    service_manager: &ServiceManager,
    passive_service_id: &str,
) -> Option<client::wireguard::AllowIps> {
    let rows = service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|row| row.passive_service_id == passive_service_id)
        .collect::<Vec<_>>();
    let mut merged: Option<client::wireguard::AllowIps> = None;
    for row in rows {
        let Ok(parsed) = client::wireguard::AllowIps::from_exinfo(&row.exinfo) else {
            // 单条记录的 allowips 写坏了不该让整条组网链路停摆：跳过它，
            warn!(row_id = row.id, "访问记录的 allowips 解析失败，已跳过该条");
            continue;
        };
        match &mut merged {
            Some(existing) => existing.merge(&parsed),
            None => merged = Some(parsed),
        }
    }
    merged
}

/// 把对端的 WireGuard 身份写进访问记录的 `exinfo`。
async fn record_access_peer_identity(
    service_manager: &ServiceManager,
    passive_service_id: &str,
    public_key: &str,
    virtual_ip: &str,
) {
    let rows = service_manager
        .access_services()
        .await
        .into_iter()
        .filter(|row| row.passive_service_id == passive_service_id)
        .collect::<Vec<_>>();
    for row in rows {
        let mut value: serde_json::Value =
            serde_json::from_str(&row.exinfo).unwrap_or_else(|_| serde_json::json!({}));
        let Some(object) = value.as_object_mut() else {
            continue;
        };
        object.insert("_peer_public_key".to_owned(), serde_json::json!(public_key));
        object.insert("_peer_virtual_ip".to_owned(), serde_json::json!(virtual_ip));
        let _ = service_manager
            .set_access_exinfo(row.id, &value.to_string())
            .await;
    }
}

/// 取某访问记录里保存的对端 WireGuard 身份。
pub(crate) fn access_peer_identity(
    row: &client::storage::AccessService,
) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(&row.exinfo).ok()?;
    let public_key = value.get("_peer_public_key")?.as_str()?.to_owned();
    let virtual_ip = value.get("_peer_virtual_ip")?.as_str()?.to_owned();
    if public_key.is_empty() || virtual_ip.is_empty() {
        return None;
    }
    Some((public_key, virtual_ip))
}

/// 把新的路由并进既有 `_wireguard` exinfo，保留虚拟 IP 与密钥。
fn send_control_frame(proxy_out_tx: &LoopOutbox, peer: &str, frame: ProxyFrame) {
    let routed = RoutedFrame {
        target: RouteTarget::Peer(peer.to_owned()),
        frame,
    };
    if !proxy_out_tx.send(routed) {
        warn!(peer, "组网中转控制帧未送达");
    }
}

fn resend_grants_for_target(target_peer: &str, proxy_out_tx: &LoopOutbox) -> bool {
    let target_ip = client::mesh_state::get(target_peer)
        .map(|peer| format!("{}/32", client::mesh_state::bare_ip(&peer.virtual_ip)))
        .unwrap_or_default();
    let mut requesters: BTreeSet<String> = client::mesh_transit::requesters_for_target(target_peer)
        .into_iter()
        .collect();
    // 请求发出时 target 可能还没上线：target 首次握手时再按请求里的
    for (requester, targets) in client::mesh_transit::requested_entries() {
        if !target_ip.is_empty() && targets.contains(&target_ip) {
            requesters.insert(requester);
        }
    }
    let mut sent = false;
    for requester in requesters {
        let Some(peer) = client::mesh_state::get(&requester) else {
            continue;
        };
        let virtual_ip = client::mesh_state::bare_ip(&peer.virtual_ip);
        if virtual_ip.is_empty() {
            continue;
        }
        send_control_frame(
            proxy_out_tx,
            target_peer,
            ProxyFrame::MeshRouteGrant {
                requester_peer_id: requester.clone(),
                requester_virtual_ip: format!("{virtual_ip}/32"),
            },
        );
        client::mesh_transit::set_grant(&requester, target_peer, true);
        sent = true;
    }
    sent
}

/// 把请求里的 /32 目标解析成中转节点上真实存在的直连 Peer。
fn resolve_transit_targets(requester: &str, targets: &[String]) -> Vec<(String, String, String)> {
    // (target_peer_id, target_virtual_ip/32, target_public_ip)
    let peers = client::mesh_state::snapshot();
    let mut resolved = Vec::new();
    for target in targets {
        let Ok(network) = target.parse::<ipnetwork::IpNetwork>() else {
            continue;
        };
        let ipnetwork::IpNetwork::V4(network) = network else {
            continue;
        };
        if network.prefix() != 32 {
            // 普通 LAN 网段仍由用户在本端做一跳路由；这里只处理
            continue;
        }
        let ip = network.ip().to_string();
        if !client::wireguard::handshake::in_virtual_pool(&ip) {
            continue;
        }
        let Some(peer) = peers.iter().find(|peer| {
            peer.live
                && peer.peer_id != requester
                && client::mesh_state::bare_ip(&peer.virtual_ip) == ip
        }) else {
            continue;
        };
        if peer.peer_id.is_empty() || peer.virtual_ip.is_empty() {
            continue;
        }
        resolved.push((
            peer.peer_id.clone(),
            format!("{ip}/32"),
            peer.public_ip.clone(),
        ));
    }
    resolved.sort();
    resolved.dedup();
    resolved
}

/// transit 收到 requester 的请求：
pub async fn handle_route_request(
    sender: &str,
    targets: &[String],
    wireguard: &Arc<client::wireguard::runtime::WireGuardRuntime>,
    proxy_out_tx: &LoopOutbox,
) {
    let Some(requester) = client::mesh_state::get(sender) else {
        warn!(peer = sender, "中转请求来自未知 Peer");
        return;
    };
    let requester_vip = client::mesh_state::bare_ip(&requester.virtual_ip);
    if requester_vip.is_empty() {
        warn!(peer = sender, "中转请求缺少 requester 虚拟 IP");
        return;
    }

    let requested: BTreeSet<String> = targets
        .iter()
        .filter_map(|target| {
            let network = target.parse::<ipnetwork::IpNetwork>().ok()?;
            let ipnetwork::IpNetwork::V4(network) = network else {
                return None;
            };
            (network.prefix() == 32).then(|| format!("{}/32", network.ip()))
        })
        .collect();
    let _old_requested = client::mesh_transit::replace_requested(sender, requested.clone());
    let resolved = resolve_transit_targets(sender, targets);
    let new_targets: BTreeSet<String> = resolved
        .iter()
        .map(|(target, _, _)| target.clone())
        .collect();
    let old_targets = client::mesh_transit::granted_targets(sender);

    for target in old_targets.difference(&new_targets) {
        send_control_frame(
            proxy_out_tx,
            target,
            ProxyFrame::MeshRouteRelease {
                requester_peer_id: sender.to_owned(),
                requester_virtual_ip: format!("{requester_vip}/32"),
            },
        );
        client::mesh_transit::set_grant(sender, target, false);
    }

    for (target, target_vip, target_public_ip) in &resolved {
        send_control_frame(
            proxy_out_tx,
            target,
            ProxyFrame::MeshRouteGrant {
                requester_peer_id: sender.to_owned(),
                requester_virtual_ip: format!("{requester_vip}/32"),
            },
        );
        client::mesh_transit::set_grant(sender, target, true);
        info!(
            requester = sender,
            requester_vip = %requester_vip,
            target = %target,
            target_vip = %target_vip,
            target_public_ip = %target_public_ip,
            "已下发组网中转授权"
        );
    }

    if !resolved.is_empty() {
        match wireguard.enable_transit_forwarding().await {
            Ok(true) => {}
            Ok(false) => debug!("memory 后端：跳过真实中转转发"),
            Err(error) => warn!(%error, "开启组网中转转发失败"),
        }
    }
}

/// target 收到 transit 的 grant/release。
pub async fn handle_route_grant(
    sender: &str,
    requester_peer_id: &str,
    requester_virtual_ip: &str,
    release: bool,
    wireguard: &Arc<client::wireguard::runtime::WireGuardRuntime>,
) {
    let requester_ip = client::mesh_state::bare_ip(requester_virtual_ip);
    if requester_ip.is_empty() || !client::wireguard::handshake::in_virtual_pool(&requester_ip) {
        warn!(
            transit = sender,
            requester = requester_peer_id,
            requester_virtual_ip,
            "收到非法中转授权"
        );
        return;
    }
    let Some(transit) = client::mesh_state::get(sender) else {
        warn!(transit = sender, "中转授权来自未知 Peer");
        return;
    };
    if transit.public_key.is_empty() || transit.virtual_ip.is_empty() {
        return;
    }

    // 直连优先：如果 requester 已经是本机直连 Peer，不需要也不允许把
    let direct = client::mesh_state::snapshot().into_iter().any(|peer| {
        peer.live
            && peer.peer_id != sender
            && client::mesh_state::bare_ip(&peer.virtual_ip) == requester_ip
    });
    if direct {
        let old_inbound =
            client::mesh_transit::remove_inbound(sender, &format!("{requester_ip}/32"));
        let new_inbound = client::mesh_transit::inbound(sender);
        let previous = client::mesh_transit::merge_networks(&transit.allowips, &old_inbound);
        if let Err(error) = client::mesh_routes::apply_for_peer(
            wireguard,
            sender,
            &transit.allowips,
            &new_inbound,
            &previous,
        )
        .await
        {
            debug!(%error, "直连优先清理中转回程失败");
        }
        debug!(
            transit = sender,
            requester = requester_peer_id,
            requester_ip,
            "已直连，忽略中转授权（直连优先）"
        );
        return;
    }

    let old_inbound = if release {
        client::mesh_transit::remove_inbound(sender, &format!("{requester_ip}/32"))
    } else {
        client::mesh_transit::add_inbound(sender, &format!("{requester_ip}/32"))
    };
    let new_inbound = client::mesh_transit::inbound(sender);
    let previous = client::mesh_transit::merge_networks(&transit.allowips, &old_inbound);
    if let Err(error) = client::mesh_routes::apply_for_peer(
        wireguard,
        sender,
        &transit.allowips,
        &new_inbound,
        &previous,
    )
    .await
    {
        warn!(
            %error,
            transit = sender,
            requester = requester_peer_id,
            release,
            "应用组网中转路由失败"
        );
    } else {
        info!(
            transit = sender,
            requester = requester_peer_id,
            requester_ip,
            release,
            "已应用中转回程路由"
        );
    }
}

/// 解码并分发数据面上的一个代理帧。
async fn apply_pushed_default_allowips(
    service_manager: &client::service_manager::ServiceManager,
    access_routes: &std::collections::HashMap<i64, String>,
    wireguard: &std::sync::Arc<client::wireguard::runtime::WireGuardRuntime>,
    proxy_out_tx: &LoopOutbox,
    peer_id: &str,
    defaults: &[String],
) -> anyhow::Result<()> {
    let normalized = match client::wireguard::allowips::normalize_networks(defaults) {
        Ok(routes) if !routes.is_empty() => routes,
        _ => return Ok(()),
    };
    let rows = service_manager.access_services().await;
    let Some(row) = rows.into_iter().find(|row| {
        !row.exinfo.contains("\"kind\":\"rdp\"")
            && access_routes.get(&row.id).map(String::as_str) == Some(peer_id)
    }) else {
        return Ok(());
    };
    let mut value: serde_json::Value =
        serde_json::from_str(&row.exinfo).unwrap_or_else(|_| serde_json::json!({}));
    // 只有**用户显式设置过**（哪怕清空）才阻止默认值；旧数据里可能已有空的
    if value
        .get("allowips_user_set")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false)
    {
        return Ok(());
    }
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
    }
    service_manager
        .set_access_exinfo(row.id, &value.to_string())
        .await
        .map_err(|error| anyhow::anyhow!("保存默认允许网段失败: {error}"))?;
    let identity = access_peer_identity(&row).or_else(|| {
        client::mesh_state::get(peer_id).map(|peer| (peer.public_key, peer.virtual_ip))
    });
    if let Some((public_key, virtual_ip)) = identity {
        if !public_key.is_empty() && !virtual_ip.is_empty() {
            let inbound = client::mesh_transit::inbound(peer_id);
            let previous_routes = client::mesh_transit::merge_networks(&previous, &inbound);
            client::mesh_routes::apply_for_peer(
                wireguard,
                peer_id,
                &normalized,
                &inbound,
                &previous_routes,
            )
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        }
    }
    client::mesh_state::set_allowips(peer_id, normalized.clone());
    let _ = proxy_out_tx.send(RoutedFrame {
        target: RouteTarget::Peer(peer_id.to_owned()),
        frame: ProxyFrame::MeshRouteRequest {
            targets: client::mesh_transit::transit_targets(&normalized),
        },
    });
    info!(peer = %peer_id, routes = ?normalized, "已套用对端推送的默认允许网段");
    Ok(())
}

/// 访客侧收到对端 `CloseSession` 且该会话对应一条**已过代次**的访问行时，
/// 回收本端残留的访问入口并把行置回 `Disconnected`。
///
/// 死循环成因：服务方访客集合随访问结束被清空，但访客这里的行仍是
/// `Connecting/Connected` 且 `AccessListenerHandle.generation` 还匹配旧会话代次，
/// `send_pending_connect_requests` 因此永久跳过，只发裸 `OpenSession` 又被服务方
/// 拒绝，只能重启守护进程自愈。
///
/// **代次守卫**：访客本地 TCP 正常关闭也会经监听泵发 `CloseSession`（应用退出、
/// 连接错误、对端断开都走 `close_and_notify`），单凭一条入站 `CloseSession` 不能
/// 断定服务方拒绝。只有 `handle.generation != 当前会话代次`（即这条会话已换链、
/// 而入口还挂在旧代次上）才回收，避免把正常断开误判成拒绝。
async fn recycle_stale_access_grant_after_close(
    service_manager: &ServiceManager,
    access_listeners: &mut HashMap<i64, AccessListenerHandle>,
    access_routes: &HashMap<i64, String>,
    service_id: &str,
    sender: &str,
    current_generation: u64,
) {
    for row in service_manager.access_services().await {
        if row.passive_service_id != service_id {
            continue;
        }
        let already_active =
            row.state == service_state::CONNECTING || row.state == service_state::CONNECTED;
        if !already_active {
            continue;
        }
        // 代次守卫：入口仍挂当前代次说明会话仍有效，正常断开走正常收尾。
        let stale = access_listeners
            .get(&row.id)
            .is_some_and(|handle| handle.generation != current_generation);
        if !stale {
            continue;
        }
        if let Some(handle) = access_listeners.remove(&row.id) {
            handle.close();
        }
        service_manager
            .set_access_state(
                row.id,
                service_state::DISCONNECTED,
                access_routes.get(&row.id).cloned(),
            )
            .await;
        info!(
            row_id = row.id,
            service_id = %service_id,
            %sender,
            generation = current_generation,
            "对端关闭会话且入口代次已过期：回收本地入口并重置为 Disconnected，等待重新握手"
        );
    }
}

pub async fn handle_channel_data(ctx: FrameCtx<'_>, sender: String, data: Vec<u8>) -> Result<()> {
    let FrameCtx {
        sessions,
        service_manager,
        tcp_session_owner,
        tcp_session_service,
        dynamic_entries,
        served_listeners,
        access_listeners,
        udp_proxy_listeners,
        own_hello,
        access_routes,
        local_bridge,
        target_bridge,
        proxy_target,
        udp_proxy_target,
        proxy_out_tx,
        udp_out_tx,
        policy_manager,
        verify_token: _verify_token,
        wireguard,
        bandwidth,
        latency_probes,
    } = ctx;
    match ProxyFrame::decode(&data) {
        Ok(ProxyFrame::EndpointHello { node, addr, role }) => {
            debug!(%node, %addr, %role, peer = %sender, "收到对端代理端点自述");
            let addrs: Vec<String> = addr
                .split(',')
                .map(str::trim)
                .filter(|addr| !addr.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            let session = match sessions.get_mut(&sender) {
                Some(session) => session,
                None => {
                    warn!(peer = %sender, "端点自述来自无会话 Peer，已忽略");
                    return Ok(());
                }
            };
            match &mut session.remote_hello {
                // 同一对端可补发自述（动态入口）：累积去重端点。
                Some(state) => {
                    state.node = node;
                    if !role.is_empty() {
                        state.role = role;
                    }
                    for addr in addrs {
                        if !state.addrs.contains(&addr) {
                            state.addrs.push(addr);
                        }
                    }
                }
                None => {
                    session.remote_hello = Some(EndpointHelloState {
                        node,
                        role: if role.is_empty() {
                            "public".to_owned()
                        } else {
                            role
                        },
                        addrs,
                    });
                }
            }
            // 两端端点收齐且角色互补（一侧入口、一侧目标）后
            maybe_print_tcp_bound(
                &own_hello,
                session.remote_hello.as_ref(),
                session.proxy_channel_id.map(channel_id_label),
                &mut session.tcp_bound_printed,
            );
        }
        // 发布请求（对端要在我这开入口）：裁决并按结果建动态监听/应答。
        Ok(ProxyFrame::PublishService {
            service_id,
            name,
            proto,
            localaddr: _,
            localport: _,
            remoteport,
            account: _,
            cname: requested_cname,
            domains: raw_domains,
        }) => {
            // 自定义域名只允许泛域名入口的协议（HTTP/HTTPS/WS/WSS）；归一化并去重。
            let mut domains: Vec<String> = Vec::new();
            if !raw_domains.is_empty() && !common::is_web_publish_proto(&proto) {
                let frame = RoutedFrame {
                    target: RouteTarget::Peer(sender.clone()),
                    frame: ProxyFrame::PublishReject {
                        service_id,
                        reason: "只有 HTTP/HTTPS/WS/WSS 发布可以绑定自定义域名".to_owned(),
                    },
                };
                let _ = proxy_out_tx.send(frame);
                return Ok(());
            }
            for raw in &raw_domains {
                match common::normalize_custom_domain(raw) {
                    Some(domain) if !domains.contains(&domain) => domains.push(domain),
                    Some(_) => {}
                    None => {
                        let frame = RoutedFrame {
                            target: RouteTarget::Peer(sender.clone()),
                            frame: ProxyFrame::PublishReject {
                                service_id,
                                reason: format!("自定义域名格式非法: {raw}"),
                            },
                        };
                        let _ = proxy_out_tx.send(frame);
                        return Ok(());
                    }
                }
            }
            // 不能绑定服务器自有域名（或其子域名）：客户端发布到本服务器时
            // 使用 xxxx.<服务器域名> 会与服务器自己的入口/管理域名混淆。
            // 服务器自己发布到本机（self_publish）不走这里，不受此限制。
            let reserved = service_manager.server_domain_conflicts(&sender, &domains);
            if !reserved.is_empty() {
                let frame = RoutedFrame {
                    target: RouteTarget::Peer(sender.clone()),
                    frame: ProxyFrame::PublishReject {
                        service_id,
                        reason: format!(
                            "自定义域名不能绑定在服务器域名下: {}",
                            reserved.join(", ")
                        ),
                    },
                };
                let _ = proxy_out_tx.send(frame);
                return Ok(());
            }
            let conflicts = service_manager
                .custom_domain_conflicts(&sender, &service_id, &domains)
                .await;
            if !conflicts.is_empty() {
                let frame = RoutedFrame {
                    target: RouteTarget::Peer(sender.clone()),
                    frame: ProxyFrame::PublishReject {
                        service_id,
                        reason: format!("自定义域名已被其它发布占用: {}", conflicts.join(", ")),
                    },
                };
                let _ = proxy_out_tx.send(frame);
                return Ok(());
            }
            // 发布不再要求发布方绑定用户：未绑定用户按 Web Server 的
            match service_manager
                .handle_publish_request(&sender, &service_id, &name, &proto, remoteport)
                .await
            {
                PublishAction::Reject { reason, .. } => {
                    warn!(%service_id, %sender, %reason, "[Publish Rejected] 拒绝对端发布请求");
                    let frame = RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::PublishReject { service_id, reason },
                    };
                    if !proxy_out_tx.send(frame) {
                        warn!("发布拒绝应答未送达");
                    }
                }
                PublishAction::Accept {
                    service_id,
                    name,
                    proto,
                    port,
                } => {
                    debug!(%service_id, %name, port, "接受对端发布请求");
                    let traffic_manager = proxy_target
                        .traffic_manager()
                        .filter(|manager| manager.is_enabled());
                    if let Some(traffic) = &traffic_manager {
                        // 观测独立于规则开关：新节点即使一条规则都没有，页面也能
                        // 列出正在发布的客户端供勾选。
                        traffic.observe_peer(&sender);
                    }
                    let web_service = common::is_web_publish_proto(&proto);
                    // 服务端“经我发布”里可能已经改过入口端口（发布方当时
                    // 离线没收到下发）：以服务端记录为准，重连后仍用新端口。
                    let requested_port = if web_service {
                        port
                    } else {
                        match service_manager.served_publish(&sender, &service_id).await {
                            Some(record) if record.remote_port > 0 => {
                                u16::try_from(record.remote_port).unwrap_or(port)
                            }
                            _ => port,
                        }
                    };
                    // 服务端改了入口端口后，发布方会用新端口重新发送请求：
                    // 旧监听必须拆掉，否则幂等逻辑会继续复用旧端口。
                    let stale_entry = dynamic_entries
                        .get(&service_id)
                        .is_some_and(|(_, existing)| !web_service && *existing != requested_port);
                    if stale_entry {
                        if let Some(traffic) = &traffic_manager {
                            traffic.clear_publish_domains(&sender, &service_id);
                        }
                        close_dynamic_entry(
                            dynamic_entries,
                            served_listeners,
                            udp_proxy_listeners,
                            &sender,
                            &service_id,
                        );
                    }
                    // 幂等：对端重发同一服务的发布请求（重连补发）
                    let existing_port = dynamic_entries.get(&service_id).map(|(_, port)| *port);
                    let bound_port = match existing_port {
                        Some(existing) => existing,
                        None => {
                            // 入口端口候选：本端是 Server 节点且声明了端口范围
                            let candidates = if web_service {
                                vec![0]
                            } else {
                                service_manager
                                    .publish_port_candidates(requested_port)
                                    .await
                            };
                            let mut fresh_port = 0;
                            for candidate in candidates {
                                let bound = match proto.as_str() {
                                    "tcp" | "http" | "https" | "ws" | "wss" => {
                                        let bind_ip =
                                            if web_service { "127.0.0.1" } else { "0.0.0.0" };
                                        match TcpProxyListener::bind(
                                            (bind_ip, candidate),
                                            0,
                                            // 监听器服务的是发布方（该帧的发送者），
                                            local_bridge.clone_with_route(RouteTarget::Peer(
                                                sender.clone(),
                                            )),
                                        )
                                        .await
                                        {
                                            Ok(mut listener) => match listener.local_addr() {
                                                Ok(bound) => {
                                                    listener.set_target_port(bound.port());
                                                    // 这个动态入口代理的是**对端**的发布服务
                                                    listener.set_bandwidth(
                                                        Some(Arc::clone(bandwidth.tracker())),
                                                        Some((
                                                            client::bandwidth::ServiceKind::Publish,
                                                            service_id.clone(),
                                                        )),
                                                    );
                                                    if let Some(traffic) = &traffic_manager {
                                                        listener.set_published_traffic(
                                                            Arc::clone(traffic),
                                                            sender.clone(),
                                                            service_id.clone(),
                                                        );
                                                    }
                                                    // Web 发布的回环后端只给本机 HTTP(S)
                                                    if !web_service {
                                                        own_hello.addrs.push(bound.to_string());
                                                        // 入口侧角色翻转为本地代理位，
                                                        own_hello.role = "passive".to_owned();
                                                        send_own_hello(&own_hello, proxy_out_tx)
                                                            .await;
                                                        client::wireguard::firewall::allow_publish_port(
                                                            &proto,
                                                            bound.port(),
                                                        );
                                                    }
                                                    info!(%service_id, local = %bound, web_service, "[Dynamic Listen] 已为对端发布动态创建 TCP 入口");
                                                    remember_served_listener(
                                                        served_listeners,
                                                        &sender,
                                                        &service_id,
                                                        listener.shutdown_handle(),
                                                    );
                                                    let policy = policy_manager.clone();
                                                    let log_id = service_id.clone();
                                                    tokio::spawn(async move {
                                                        if let Err(error) =
                                                            listener.with_policy(policy).run().await
                                                        {
                                                            warn!(%error, service_id = %log_id, "动态 TCP 入口监听结束");
                                                        }
                                                    });
                                                    bound.port()
                                                }
                                                Err(error) => {
                                                    warn!(%error, %service_id, "无法获取动态入口地址");
                                                    0
                                                }
                                            },
                                            Err(error) => {
                                                warn!(%error, %service_id, "无法绑定动态 TCP 入口");
                                                0
                                            }
                                        }
                                    }
                                    "udp" => {
                                        match UdpProxyListener::bind(
                                            ("0.0.0.0", candidate),
                                            0,
                                            udp_out_tx.clone(),
                                        )
                                        .await
                                        {
                                            Ok(mut listener) => match listener.local_addr() {
                                                Ok(bound) => {
                                                    listener.set_remote_target_port(bound.port());
                                                    // 监听器服务的是发布方（该帧的发送者），
                                                    listener.set_route(RouteTarget::Peer(
                                                        sender.clone(),
                                                    ));
                                                    own_hello.addrs.push(bound.to_string());
                                                    own_hello.role = "passive".to_owned();
                                                    send_own_hello(&own_hello, proxy_out_tx).await;
                                                    client::wireguard::firewall::allow_publish_port(
                                                        &proto,
                                                        bound.port(),
                                                    );
                                                    info!(%service_id, local = %bound, "[Dynamic Listen] 已为对端发布动态创建 UDP 入口");
                                                    remember_served_listener(
                                                        served_listeners,
                                                        &sender,
                                                        &service_id,
                                                        listener.shutdown_handle(),
                                                    );
                                                    let listener = Arc::new(listener);
                                                    udp_proxy_listeners.push(listener.clone());
                                                    let log_id = service_id.clone();
                                                    tokio::spawn(async move {
                                                        if let Err(error) = listener.run().await {
                                                            warn!(%error, service_id = %log_id, "动态 UDP 入口监听结束");
                                                        }
                                                    });
                                                    bound.port()
                                                }
                                                Err(error) => {
                                                    warn!(%error, %service_id, "无法获取动态入口地址");
                                                    0
                                                }
                                            },
                                            Err(error) => {
                                                warn!(%error, %service_id, "无法绑定动态 UDP 入口");
                                                0
                                            }
                                        }
                                    }
                                    other => {
                                        warn!(proto = %other, %service_id, "未知协议，无法建动态入口");
                                        break;
                                    }
                                };
                                if bound != 0 {
                                    fresh_port = bound;
                                    break;
                                }
                                // 该候选端口被占用：试下一个候选。
                            }
                            if fresh_port != 0 {
                                dynamic_entries
                                    .insert(service_id.clone(), (proto.clone(), fresh_port));
                            }
                            fresh_port
                        }
                    };
                    // 记账：谁把服务发布到了**本节点**（Server 节点视角）。
                    let cname = if bound_port != 0 {
                        service_manager
                            .record_served_publish(
                                &sender,
                                &service_id,
                                &name,
                                &proto,
                                bound_port,
                                &requested_cname,
                                &domains,
                            )
                            .await
                    } else {
                        None
                    };
                    if bound_port != 0 {
                        if let Some(traffic) = &traffic_manager {
                            let resolved = service_manager
                                .served_publish_domains(&sender, Some(&service_id), bound_port)
                                .await;
                            // 首次发布、幂等重发、改域名都覆盖写入；监听器每次建连
                            // 读取当前集合，不再依赖创建时的快照。
                            traffic.set_publish_domains(&sender, &service_id, resolved);
                        }
                    }
                    if bound_port != 0 {
                        if let Some(session) = sessions.get_mut(&sender) {
                            maybe_print_tcp_bound(
                                &own_hello,
                                session.remote_hello.as_ref(),
                                session.proxy_channel_id.map(channel_id_label),
                                &mut session.tcp_bound_printed,
                            );
                        }
                    }
                    if bound_port == 0 {
                        let frame = RoutedFrame {
                            target: RouteTarget::Peer(sender.clone()),
                            frame: ProxyFrame::PublishReject {
                                service_id,
                                reason: "入口端口绑定失败".to_owned(),
                            },
                        };
                        if !proxy_out_tx.send(frame) {
                            warn!("发布拒绝应答未送达");
                        }
                    } else {
                        let frame = RoutedFrame {
                            target: RouteTarget::Peer(sender.clone()),
                            frame: ProxyFrame::PublishAck {
                                service_id,
                                port: bound_port,
                                cname: cname.clone().unwrap_or_default(),
                                domain: service_manager.http_domain(),
                                web_port: if web_service {
                                    service_manager.public_port_for(&proto)
                                } else {
                                    0
                                },
                            },
                        };
                        if !proxy_out_tx.send(frame) {
                            warn!("发布应答未送达");
                        }
                    }
                }
            }
        }
        // 发布应答：登记对端入口端口 → 本地服务的映射。
        Ok(ProxyFrame::PublishAck {
            service_id,
            port,
            cname,
            domain,
            web_port,
        }) => {
            match service_manager.publish_service(&service_id).await {
                Some(service) => {
                    let ip: IpAddr = service
                        .localaddr
                        .parse()
                        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
                    let local_port = u16::try_from(service.localport).unwrap_or(0);
                    let addr = SocketAddr::new(ip, local_port);
                    // 被动托管流量**不在** Publish/Access 统计范围内，不打
                    if service.proto == "udp" {
                        udp_proxy_target.add_target(port, addr).await;
                    } else if common::is_web_publish_proto(&service.proto) {
                        // Web 发布：本地后端可能是 HTTPS（如 Tomcat 8443），
                        proxy_target.add_web_target(port, addr).await;
                        // 发布成功后立刻在后台预热协议探测，避免第一个真实
                        let target = Arc::clone(proxy_target);
                        tokio::spawn(async move {
                            target.warm_web_target(port, addr).await;
                        });
                    } else {
                        proxy_target.add_target(port, addr).await;
                    }
                    service_manager
                        .mark_publish_connected(&service_id, port)
                        .await;
                    service_manager
                        .set_publish_web_route(&service_id, &cname, &domain, web_port)
                        .await;
                    info!(%service_id, port, local = %addr, cname = %cname, domain = %domain, "[Publish Ack] 对端已开放入口，发布服务映射建立");
                }
                None => warn!(%service_id, "收到未知服务的发布应答"),
            }
        }
        // 发布被拒：黑名单/白名单类拒绝置对应状态，其余归为认证失败。
        Ok(ProxyFrame::PublishReject { service_id, reason }) => {
            let state = if reason.contains("黑名单") {
                service_state::BLACKLISTED
            } else if reason.contains("白名单") {
                service_state::ACCESS_DENIED
            } else {
                service_state::AUTH_FAILED
            };
            service_manager
                .mark_publish_rejected(&service_id, state)
                .await;
            // 而不是只看到一个笼统的 AuthFailed 状态。
            service_manager
                .set_publish_error(&service_id, &reason)
                .await;
            warn!(%service_id, %reason, state, "[Publish Rejected] 对端拒绝了发布请求");
        }
        // 访客连接请求（ToDesk 模式）：校验 id+password 后
        Ok(ProxyFrame::PublishRemove { service_id }) => {
            if let Some(traffic) = proxy_target.traffic_manager() {
                traffic.clear_publish_domains(&sender, &service_id);
            }
            close_dynamic_entry(
                dynamic_entries,
                served_listeners,
                udp_proxy_listeners,
                &sender,
                &service_id,
            );
            service_manager
                .remove_served_publish(&sender, &service_id)
                .await;
            info!(%service_id, %sender, "[Publish Removed] 已清理对端发布的入口记录");
        }
        // 服务端改了入口端口/短码：更新本地发布记录；端口变化时立刻用新
        // 端口重新发布（服务端已关闭旧监听，新请求会重新绑定）。
        Ok(ProxyFrame::PublishUpdate {
            service_id,
            port,
            cname,
            domain,
            web_port,
        }) => match service_manager.publish_service(&service_id).await {
            Some(mut service) => {
                let port_changed =
                    port != 0 && u16::try_from(service.remoteport).unwrap_or(0) != port;
                if port_changed {
                    service.remoteport = i64::from(port);
                }
                if !cname.trim().is_empty() {
                    service.cname = cname.clone();
                    service.domain = domain.clone();
                }
                if web_port != 0 {
                    service.web_port = i64::from(web_port);
                }
                if let Err(error) = service_manager
                    .update_publish_service(service.clone())
                    .await
                {
                    warn!(%error, %service_id, "保存服务端下发的发布更新失败");
                }
                if port_changed {
                    let target = service.remotepeerid.clone();
                    if target != service_manager.own_peer_id() {
                        let frame = RoutedFrame {
                            target: RouteTarget::Peer(target.clone()),
                            frame: ProxyFrame::PublishService {
                                service_id: service.id.clone(),
                                name: service.name.clone(),
                                proto: service.proto.clone(),
                                localaddr: service.localaddr.clone(),
                                localport: u16::try_from(service.localport).unwrap_or(0),
                                remoteport: u16::try_from(service.remoteport).unwrap_or(0),
                                account: String::new(),
                                cname: service.cname.clone(),
                                domains: service
                                    .custom_domains
                                    .split(',')
                                    .map(str::trim)
                                    .filter(|value| !value.is_empty())
                                    .map(str::to_owned)
                                    .collect(),
                            },
                        };
                        if !proxy_out_tx.send(frame) {
                            warn!(%service_id, "发布端口更新未送达服务端");
                        }
                    }
                }
                info!(%service_id, port, %cname, "收到服务端下发的发布配置更新");
            }
            None => warn!(%service_id, "收到未知服务的发布更新"),
        },
        Ok(ProxyFrame::ConnectRequest {
            service_id,
            password,
        }) => {
            match service_manager
                .handle_connect_request(&sender, &service_id, &password)
                .await
            {
                ConnectAction::Accept {
                    service_id,
                    name,
                    proto,
                    localaddr,
                    localport,
                } => {
                    // 授权通过后登记服务路由：后续 OpenSession /
                    let ip: IpAddr = localaddr.parse().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
                    let addr = SocketAddr::new(ip, localport);
                    if proto == "udp" {
                        udp_proxy_target.add_service_target(&service_id, addr).await;
                    } else {
                        proxy_target.add_service_target(&service_id, addr).await;
                    }
                    info!(
                        %service_id,
                        %name,
                        %sender,
                        proto = %proto,
                        local = %addr,
                        "[Passive Connected] 访客已凭密码接入，反向代理通道就绪"
                    );
                    let frame = RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::ConnectAccept {
                            service_id,
                            proto,
                            addr: addr.to_string(),
                        },
                    };
                    if !proxy_out_tx.send(frame) {
                        warn!("连接接受应答未送达");
                    }
                }
                ConnectAction::Reject { service_id, reason } => {
                    warn!(
                        %service_id,
                        %sender,
                        %reason,
                        "[Connect Rejected] 拒绝访客连接请求"
                    );
                    let frame = RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::ConnectReject { service_id, reason },
                    };
                    if !proxy_out_tx.send(frame) {
                        warn!("连接拒绝应答未送达");
                    }
                }
            }
        }
        // 连接被接受（ToDesk 访客侧）：为每条指向该被动服务的
        Ok(ProxyFrame::ConnectAccept {
            service_id,
            proto,
            addr,
        }) => {
            // 会话代次取自该服务方的会话；无会话时为 0（保证
            let generation = sessions
                .get(&sender)
                .map(|session| session.generation)
                .unwrap_or(0);
            let rows = service_manager
                .access_services()
                .await
                .into_iter()
                .filter(|row| row.passive_service_id == service_id)
                .collect::<Vec<_>>();
            if rows.is_empty() {
                warn!(%service_id, "收到非预期的连接接受，忽略");
            }
            for access in rows {
                let requested = u16::try_from(access.local_port).unwrap_or(0);
                // 会话重建后重发的连接请求：入口监听仍在
                if let Some(handle) = access_listeners.get(&access.id).cloned() {
                    access_listeners.insert(
                        access.id,
                        AccessListenerHandle {
                            port: handle.port,
                            generation,
                            shutdown: handle.shutdown,
                        },
                    );
                    service_manager
                        .mark_access_connected(access.id, access_routes.get(&access.id).cloned())
                        .await;
                    info!(
                        row_id = access.id,
                        %service_id,
                        local_port = handle.port,
                        "[Access Listen] 会话已重建，复用既有访问入口"
                    );
                    continue;
                }
                match proto.as_str() {
                    "tcp" => {
                        let sid = service_id.clone();
                        let bound = service_manager
                            .bind_access_local_port(access.id, requested, |port| {
                                // 入口服务的是该帧的发送方（服务方），
                                let bridge = local_bridge
                                    .clone_with_route(RouteTarget::Peer(sender.clone()));
                                let sid = sid.clone();
                                // 访问入口的带宽归属：本端发起、经隧道送到
                                let bandwidth = Some(Arc::clone(bandwidth.tracker()));
                                let tag =
                                    Some((client::bandwidth::ServiceKind::Access, sid.clone()));
                                async move {
                                    let mut listener =
                                        TcpProxyListener::bind(("127.0.0.1", port), 0, bridge)
                                            .await?;
                                    let bound = listener.local_addr()?;
                                    listener.set_target_port(bound.port());
                                    listener.set_service_id(Some(sid));
                                    listener.set_bandwidth(bandwidth, tag);
                                    Ok::<_, anyhow::Error>((bound.port(), (bound, listener)))
                                }
                            })
                            .await;
                        match bound {
                            Ok((bound_port, (bound, listener))) => {
                                // 访客是本地代理侧（passive 位）。
                                own_hello.addrs.push(bound.to_string());
                                own_hello.role = "passive".to_owned();
                                send_own_hello(&own_hello, proxy_out_tx).await;
                                info!(
                                    row_id = access.id,
                                    %service_id,
                                    %addr,
                                    local = %bound,
                                    "[Access Listen] 访客本地代理已建立"
                                );
                                if let Some(session) = sessions.get_mut(&sender) {
                                    maybe_print_tcp_bound(
                                        &own_hello,
                                        session.remote_hello.as_ref(),
                                        session.proxy_channel_id.map(channel_id_label),
                                        &mut session.tcp_bound_printed,
                                    );
                                }
                                access_listeners.insert(
                                    access.id,
                                    AccessListenerHandle {
                                        port: bound_port,
                                        generation,
                                        shutdown: listener.shutdown_handle(),
                                    },
                                );
                                service_manager
                                    .mark_access_connected(
                                        access.id,
                                        access_routes.get(&access.id).cloned(),
                                    )
                                    .await;
                                let policy = policy_manager.clone();
                                tokio::spawn(async move {
                                    if let Err(error) = listener.with_policy(policy).run().await {
                                        warn!(%error, "访客本地代理监听结束");
                                    }
                                });
                            }
                            Err(error) => {
                                warn!(%error, row_id = access.id, "无法绑定访客本地代理");
                                service_manager
                                    .mark_access_rejected(
                                        access.id,
                                        access_routes.get(&access.id).cloned(),
                                    )
                                    .await;
                            }
                        }
                    }
                    "udp" => {
                        let sid = service_id.clone();
                        let bound = service_manager
                            .bind_access_local_port(access.id, requested, |port| {
                                let out_tx = udp_out_tx.clone();
                                let sid = sid.clone();
                                // 与 TCP 入口同理：访问方向的归属。
                                let bandwidth = Some(Arc::clone(bandwidth.tracker()));
                                let tag =
                                    Some((client::bandwidth::ServiceKind::Access, sid.clone()));
                                // 入口服务的是该帧的发送方（服务方），
                                let route = RouteTarget::Peer(sender.clone());
                                async move {
                                    let mut listener =
                                        UdpProxyListener::bind(("127.0.0.1", port), 0, out_tx)
                                            .await?;
                                    let bound = listener.local_addr()?;
                                    listener.set_remote_target_port(bound.port());
                                    listener.set_service_id(Some(sid));
                                    listener.set_bandwidth(bandwidth, tag);
                                    listener.set_route(route);
                                    Ok::<_, anyhow::Error>((bound.port(), (bound, listener)))
                                }
                            })
                            .await;
                        match bound {
                            Ok((bound_port, (bound, listener))) => {
                                own_hello.addrs.push(bound.to_string());
                                own_hello.role = "passive".to_owned();
                                send_own_hello(&own_hello, proxy_out_tx).await;
                                info!(
                                    row_id = access.id,
                                    %service_id,
                                    %addr,
                                    local = %bound,
                                    "[Access Listen] 访客 UDP 代理已建立"
                                );
                                let listener = Arc::new(listener);
                                let shutdown = listener.shutdown_handle();
                                udp_proxy_listeners.push(listener.clone());
                                access_listeners.insert(
                                    access.id,
                                    AccessListenerHandle {
                                        port: bound_port,
                                        generation,
                                        shutdown,
                                    },
                                );
                                service_manager
                                    .mark_access_connected(
                                        access.id,
                                        access_routes.get(&access.id).cloned(),
                                    )
                                    .await;
                                tokio::spawn(async move {
                                    if let Err(error) = listener.run().await {
                                        warn!(%error, "访客 UDP 代理监听结束");
                                    }
                                });
                            }
                            Err(error) => {
                                warn!(%error, row_id = access.id, "无法绑定访客 UDP 代理");
                                service_manager
                                    .mark_access_rejected(
                                        access.id,
                                        access_routes.get(&access.id).cloned(),
                                    )
                                    .await;
                            }
                        }
                    }
                    other => {
                        warn!(proto = %other, row_id = access.id, "访客不支持该协议");
                        service_manager
                            .mark_access_rejected(access.id, access_routes.get(&access.id).cloned())
                            .await;
                    }
                }
            }
            // —— 阶段四：组网握手触发 ——
            let frame = RoutedFrame {
                target: RouteTarget::Peer(sender.clone()),
                frame: ProxyFrame::ServiceInfoRequest {
                    service_id: service_id.clone(),
                },
            };
            if !proxy_out_tx.send(frame) {
                warn!(%service_id, "组网服务信息询问未送达");
            } else {
                debug!(%service_id, peer = %sender, "已向对端询问服务信息（组网握手）");
            }
        }
        // 宿主侧应答服务信息询问（阶段四）：这是访客唯一能得知"对面挂的
        Ok(ProxyFrame::ServiceInfoRequest { service_id }) => {
            let service = service_manager.passive_service(&service_id).await;
            let (name, proto, is_wireguard, mut public_key, mut virtual_ip) = match &service {
                Some(service) => {
                    // 只有**名字**确实是内置组网服务、且 exinfo 能解出密钥与
                    let info = if client::wireguard::exinfo::is_wireguard_service(&service.name) {
                        WireGuardExInfo::from_exinfo(&service.exinfo).ok()
                    } else {
                        None
                    };
                    match info {
                        Some(info) => (
                            service.name.clone(),
                            service.proto.clone(),
                            true,
                            info.public_key.clone(),
                            info.virtual_ip.clone(),
                        ),
                        None => (
                            service.name.clone(),
                            service.proto.clone(),
                            false,
                            String::new(),
                            String::new(),
                        ),
                    }
                }
                None => (
                    String::new(),
                    String::new(),
                    false,
                    String::new(),
                    String::new(),
                ),
            };
            if is_wireguard {
                // exinfo 里的虚拟 IP/公钥可能落后于实际隧道（换过地址、旧库
                if let client::wireguard::runtime::WireGuardStatus::Running {
                    public_key: running_key,
                    virtual_ip: running_ip,
                    ..
                } = wireguard.status().await
                {
                    if !running_key.trim().is_empty() {
                        public_key = running_key;
                    }
                    if !running_ip.trim().is_empty() {
                        virtual_ip = running_ip
                            .split('/')
                            .next()
                            .unwrap_or(&running_ip)
                            .trim()
                            .to_owned();
                    }
                }
                info!(
                    %service_id,
                    %sender,
                    public_key = %public_key,
                    virtual_ip = %virtual_ip,
                    "[WireGuard] 对端询问组网身份，已应答"
                );
            }
            let frame = RoutedFrame {
                target: RouteTarget::Peer(sender.clone()),
                frame: ProxyFrame::ServiceInfoReply {
                    service_id,
                    name,
                    proto,
                    is_wireguard,
                    public_key,
                    virtual_ip,
                },
            };
            if !proxy_out_tx.send(frame) {
                warn!("服务信息应答未送达");
            }
        }
        // 访客侧收到服务信息（阶段四）：是组网服务就把本端公钥与 allowips
        Ok(info @ ProxyFrame::ServiceInfoReply { .. }) => {
            // 测速探针：对端的**任何**服务信息应答都算一次往返（探针用的
            if let Some(waiter) = crate::ipc_service::take_latency_probe(latency_probes, &sender) {
                let elapsed = waiter.0.elapsed();
                crate::ipc_service::finish_latency_probe(waiter, elapsed);
            }
            let peer_service_id = service_id_of(&info);
            match client::wireguard::handshake::decide_from_service_info(&info) {
                client::wireguard::handshake::HandshakeDecision::Proceed {
                    peer_public_key,
                    peer_virtual_ip,
                } => {
                    // 被动方 `_wireguard.exinfo` 里的虚拟 IP 可能是旧库/旧
                    let advertised_virtual_ip = peer_virtual_ip;
                    let peer_virtual_ip = service_manager
                        .peer_virtual_ip(&sender)
                        .await
                        .filter(|ip| !ip.trim().is_empty())
                        .unwrap_or_else(|| advertised_virtual_ip.clone());
                    if peer_virtual_ip != advertised_virtual_ip {
                        info!(
                            peer = %sender,
                            advertised = %advertised_virtual_ip,
                            authoritative = %peer_virtual_ip,
                            "对端 exinfo 的虚拟 IP 已过期，使用 Web-Server 分配真源纠正"
                        );
                    }
                    // 本端身份取自自己的 `_wireguard` 被动服务：虚拟 IP 与
                    let mut local = wireguard_local_identity(service_manager, wireguard).await;
                    // 网段授权来自**访问这条服务的 AccessService** 的 exinfo
                    if let Some(mut identity) = local.take() {
                        if let Some(allowips) =
                            access_allowips_for(service_manager, &peer_service_id).await
                        {
                            identity.self_networks = allowips.self_networks;
                            identity.remote_networks = allowips.remote_networks;
                        }
                        {
                            let applied = client::wireguard::handshake::apply_routes(
                                &identity,
                                &client::wireguard::handshake::AppliedPeerConfig {
                                    peer_public_key: peer_public_key.clone(),
                                    peer_virtual_ip: peer_virtual_ip.clone(),
                                    allowips: identity.allowips(),
                                },
                                &identity.allowips(),
                            );
                            // 本端（访客）自己的 9 位组网 ID：随配置一起发给
                            let local_service_id =
                                client::wireguard::bootstrap::existing_wireguard(
                                    service_manager.database(),
                                )
                                .await
                                .ok()
                                .flatten()
                                .map(|service| service.id)
                                .unwrap_or_default();
                            let out = RoutedFrame {
                                target: RouteTarget::Peer(sender.clone()),
                                frame:
                                    client::wireguard::handshake::build_peer_config_with_local_id(
                                        &peer_service_id,
                                        &local_service_id,
                                        &identity,
                                    ),
                            };
                            let _ = applied;
                            if !proxy_out_tx.send(out) {
                                warn!(service_id = %peer_service_id, "组网配置下发未送达");
                            } else {
                                // 允许网段里若包含“另一个 Peer 的虚拟 IP”，
                                if !identity.remote_networks.is_empty() {
                                    send_control_frame(
                                        proxy_out_tx,
                                        &sender,
                                        ProxyFrame::MeshRouteRequest {
                                            targets: client::mesh_transit::transit_targets(
                                                &identity.remote_networks,
                                            ),
                                        },
                                    );
                                }
                                // **本端主动方向**：把对端加进隧道。端点优先沿用
                                let endpoint: Option<std::net::SocketAddr> = sessions
                                    .get(&sender)
                                    .and_then(|session| session.wg_endpoint);
                                if let Some(session) = sessions.get_mut(&sender) {
                                    session.wg_peer =
                                        Some((peer_public_key.clone(), peer_virtual_ip.clone()));
                                }
                                let effective_routes = client::mesh_routes::effective_from(
                                    &sender,
                                    &identity.remote_networks,
                                    &client::mesh_transit::inbound(&sender),
                                );
                                if let Err(error) = wireguard
                                    .apply_peer(
                                        &peer_public_key,
                                        &peer_virtual_ip,
                                        endpoint,
                                        &effective_routes,
                                    )
                                    .await
                                {
                                    warn!(%error, peer_ip = %peer_virtual_ip, "组网对端加入隧道失败");
                                }
                                // 两侧都要出现在「已参与组网」：本端是主动方。
                                client::mesh_state::record(client::mesh_state::MeshPeer {
                                    peer_id: sender.clone(),
                                    role: "active".to_owned(),
                                    service_id: peer_service_id.clone(),
                                    public_key: peer_public_key.clone(),
                                    virtual_ip: peer_virtual_ip.clone(),
                                    allowips: identity.remote_networks.clone(),
                                    live: true,
                                    ..client::mesh_state::MeshPeer::default()
                                });
                                // `record` 对空 allowips 是“保留旧值”（给心跳
                                client::mesh_state::set_allowips(
                                    &sender,
                                    identity.remote_networks.clone(),
                                );
                                // 直连建立后，其它对端上若还挂着这个虚拟 IP
                                if let Err(error) = client::mesh_routes::reapply_other_peers(
                                    wireguard,
                                    &sender,
                                    &peer_virtual_ip,
                                )
                                .await
                                {
                                    debug!(%error, "直连优先路由清理失败");
                                }
                                // 持久化对端身份，供离线时修改允许网段。
                                record_access_peer_identity(
                                    service_manager,
                                    &peer_service_id,
                                    &peer_public_key,
                                    &peer_virtual_ip,
                                )
                                .await;
                                info!(
                                    service_id = %peer_service_id,
                                    %sender,
                                    local_ip = %identity.virtual_ip,
                                    peer_ip = %peer_virtual_ip,
                                    self_routes = ?identity.self_networks,
                                    remote_allowed_ips = ?identity.remote_networks,
                                    "[WireGuard] 组网配置已下发"
                                );
                            }
                        }
                    } else {
                        warn!(
                            peer_ip = %peer_virtual_ip,
                            "对端是组网服务但本端未启用组网（缺少本端身份），跳过下发"
                        );
                    }
                }
                client::wireguard::handshake::HandshakeDecision::NotWireGuard { name } => {
                    debug!(%name, "对端不是组网服务，按普通访问处理");
                }
                client::wireguard::handshake::HandshakeDecision::Incomplete { reason } => {
                    warn!(%reason, "对端组网信息不完整，握手终止");
                }
            }
        }
        // 宿主侧收到组网配置（阶段四）：校验后合并进本端路由并回执。
        Ok(config @ ProxyFrame::WireGuardPeerConfig { .. }) => {
            let peer_service_id = service_id_of(&config);
            let ack = match client::wireguard::handshake::parse_peer_config(&config) {
                Ok(mut applied) => {
                    // 兼容旧客户端：旧协议会把发送方的 allowips 一起传过来。
                    applied.allowips = client::wireguard::AllowIps::default();
                    let local = wireguard_local_identity(service_manager, wireguard).await;
                    // 推送给主动方的默认允许网段（`_wireguard.exinfo.pushRoutes`）：
                    let mut pushed_defaults: Vec<String> = Vec::new();
                    // 本端 WG 隧道没起来时 `apply_peer` 会失败：此时绝不能回执
                    // `success`，否则主动方显示“组网成功”，但数据面 100% 不通、
                    // 被动方列表里也不显示对端（`has_peer=false`）。
                    let mut apply_error: Option<String> = None;
                    let message = match local {
                        Some(local) => {
                            // 被动方向：用户可能给这个对端单独设过"允许网段"；
                            let service_row = client::wireguard::bootstrap::existing_wireguard(
                                service_manager.database(),
                            )
                            .await
                            .ok()
                            .flatten();
                            let wireguard_info = service_row.as_ref().and_then(|service| {
                                client::wireguard::exinfo::WireGuardExInfo::from_exinfo(
                                    &service.exinfo,
                                )
                                .ok()
                            });
                            let push_routes = wireguard_info
                                .as_ref()
                                .map(|info| info.push_routes.clone())
                                .unwrap_or_default();
                            // pushRoutes **只下发给接入方**，不在被控端本机生效：
                            let effective_allowips = wireguard_info
                                .as_ref()
                                .and_then(|info| info.peer_allowips(&sender).cloned())
                                .unwrap_or_default();
                            pushed_defaults = push_routes;
                            let routes = client::wireguard::handshake::apply_routes(
                                &local,
                                &applied,
                                &client::wireguard::AllowIps {
                                    self_networks: Vec::new(),
                                    remote_networks: effective_allowips.clone(),
                                },
                            );
                            // **被动方向**：对端主动连本端的 `_wireguard`，它的
                            let endpoint: Option<std::net::SocketAddr> = sessions
                                .get(&sender)
                                .and_then(|session| session.wg_endpoint);
                            if let Some(session) = sessions.get_mut(&sender) {
                                session.wg_peer = Some((
                                    applied.peer_public_key.clone(),
                                    applied.peer_virtual_ip.clone(),
                                ));
                            }
                            let effective_routes = client::mesh_routes::effective_from(
                                &sender,
                                &effective_allowips,
                                &client::mesh_transit::inbound(&sender),
                            );
                            if let Err(error) = wireguard
                                .apply_peer(
                                    &applied.peer_public_key,
                                    &applied.peer_virtual_ip,
                                    endpoint,
                                    &effective_routes,
                                )
                                .await
                            {
                                warn!(
                                    %error,
                                    peer_ip = %applied.peer_virtual_ip,
                                    "组网对端加入隧道失败，回执失败"
                                );
                                apply_error = Some(format!("{error:#}"));
                            }
                            // 被动方同样要出现在「已参与组网」。列表里的
                            let guest_service_id = match &config {
                                client::proxy::ProxyFrame::WireGuardPeerConfig {
                                    local_service_id,
                                    ..
                                } => local_service_id.trim().to_owned(),
                                _ => String::new(),
                            };
                            let display_service_id = if guest_service_id.len() == 9
                                && guest_service_id.chars().all(|c| c.is_ascii_digit())
                            {
                                guest_service_id
                            } else {
                                peer_service_id.clone()
                            };
                            client::mesh_state::record(client::mesh_state::MeshPeer {
                                peer_id: sender.clone(),
                                role: "passive".to_owned(),
                                service_id: display_service_id,
                                public_key: applied.peer_public_key.clone(),
                                virtual_ip: applied.peer_virtual_ip.clone(),
                                allowips: effective_allowips.clone(),
                                live: true,
                                ..client::mesh_state::MeshPeer::default()
                            });
                            // 写进运行期快照的网段。
                            client::mesh_state::set_allowips(&sender, effective_allowips.clone());
                            if !effective_allowips.is_empty() {
                                send_control_frame(
                                    proxy_out_tx,
                                    &sender,
                                    ProxyFrame::MeshRouteRequest {
                                        targets: client::mesh_transit::transit_targets(
                                            &effective_allowips,
                                        ),
                                    },
                                );
                            }
                            // 本机若是 transit，target 重连后补发它需要的授权。
                            if resend_grants_for_target(&sender, proxy_out_tx) {
                                if let Err(error) = wireguard.enable_transit_forwarding().await {
                                    warn!(%error, "开启组网中转转发失败");
                                }
                            }
                            if let Err(error) = client::mesh_routes::reapply_other_peers(
                                wireguard,
                                &sender,
                                &applied.peer_virtual_ip,
                            )
                            .await
                            {
                                debug!(%error, "直连优先路由清理失败");
                            }
                            format!(
                                "已应用：self={:?} remote={:?}",
                                routes.self_routes, routes.remote_allowed_ips
                            )
                        }
                        None => "本端未启用组网，未应用".to_owned(),
                    };
                    // `apply_peer` 失败 = 本端隧道没就绪：回执 `success=false`，
                    // 让主动方如实报错，而不是“假成功 + ping 不通 + 列表不显示”。
                    let (success, message) = match apply_error {
                        Some(error) => (false, format!("本端组网隧道未就绪：{error}")),
                        None => (true, message),
                    };
                    RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::WireGuardPeerConfigAck {
                            service_id: peer_service_id.clone(),
                            success,
                            message,
                            default_allowips: pushed_defaults,
                        },
                    }
                }
                Err(error) => {
                    client::wireguard::handshake::warn_rejected_config(&error);
                    RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::WireGuardPeerConfigAck {
                            service_id: peer_service_id.clone(),
                            success: false,
                            message: format!("配置校验失败: {error:#}"),
                            default_allowips: Vec::new(),
                        },
                    }
                }
            };
            if !proxy_out_tx.send(ack) {
                warn!("组网配置回执未送达");
            }
        }
        Ok(ProxyFrame::WireGuardPeerConfigAck {
            service_id,
            success,
            message,
            default_allowips,
        }) => {
            if success {
                info!(%service_id, %message, "[WireGuard] 对端确认已应用组网配置");
                // 被控端推送的默认允许网段：仅当本端尚未给该对端设置过
                if !default_allowips.is_empty() {
                    if let Err(error) = apply_pushed_default_allowips(
                        service_manager,
                        access_routes,
                        wireguard,
                        proxy_out_tx,
                        &sender,
                        &default_allowips,
                    )
                    .await
                    {
                        warn!(%error, peer = %sender, "默认允许网段应用失败");
                    }
                }
            } else {
                warn!(%service_id, %message, "[WireGuard] 对端拒绝了组网配置");
            }
        }
        // 对端退出组网（主动方点“断开”或被控方在列表里断开本机）：
        Ok(ProxyFrame::WireGuardPeerRemove { service_id, reason }) => {
            let mesh_peer = client::mesh_state::get(&sender);
            if let Some(info) = mesh_peer.as_ref() {
                if !info.public_key.is_empty() {
                    let known_networks = client::mesh_transit::merge_networks(
                        &info.allowips,
                        &client::mesh_transit::inbound(&sender),
                    );
                    if let Err(error) = wireguard
                        .remove_peer(&info.public_key, &info.virtual_ip, &known_networks)
                        .await
                    {
                        warn!(%error, peer = %sender, "移除组网对端失败");
                    }
                }
            }
            // 主动方：暂停指向该 `_wireguard` 服务的访问记录（不会自动重连，
            for row in service_manager.access_services().await {
                if row.passive_service_id == service_id && row.state != service_state::STOPPED {
                    service_manager
                        .set_access_state(row.id, service_state::STOPPED, Some(sender.clone()))
                        .await;
                    info!(%service_id, peer = %sender, "对端已退出组网，访问记录已暂停");
                }
            }
            // 被动方：只回收这一条组网服务上的访客授权，不影响同一 Peer 的
            service_manager.release_visitor(&service_id, &sender).await;
            client::mesh_state::forget(&sender);
            info!(%service_id, %reason, peer = %sender, "[WireGuard] 组网对端已移除");
        }
        // 控制端主动结束远程桌面：被控端立即回收被动快照 + 相关 TCP 通道。
        Ok(ProxyFrame::RdpSessionClose { service_id }) => {
            if let Some(passive) = client::rdp::active::get() {
                if passive.peer_id == sender && passive.service_id == service_id {
                    client::rdp::active::clear();
                    service_manager.release_visitor(&service_id, &sender).await;
                }
            }
            let sessions_to_close: Vec<String> = tcp_session_service
                .iter()
                .filter(|(_, owned_service)| owned_service.as_str() == service_id)
                .map(|(session_id, _)| session_id.clone())
                .collect();
            for session_id in &sessions_to_close {
                if let Some(session) = sessions.get_mut(&sender) {
                    session.purge_session_data(session_id);
                    if let Some(quic) = session.quic.as_ref() {
                        quic.close_session(session_id);
                    }
                }
                // 对目标桥接投一条 CloseSession：关闭被控端 worker 连接，
                dispatch_proxy_frame(
                    ProxyFrame::CloseSession {
                        session_id: session_id.clone(),
                    },
                    &target_bridge,
                    &proxy_target,
                    &local_bridge,
                )
                .await;
                tcp_session_owner.remove(session_id);
                tcp_session_service.remove(session_id);
            }
            info!(
                %service_id,
                peer = %sender,
                closed = sessions_to_close.len(),
                "控制端已断开远程桌面，被动会话与通道已回收"
            );
        }
        // requester -> transit：请求把 /32 目标交给 transit 转发。
        Ok(ProxyFrame::MeshRouteRequest { targets }) => {
            handle_route_request(&sender, &targets, wireguard, proxy_out_tx).await;
        }
        // transit -> target：允许 requester 经 transit 回程。
        Ok(ProxyFrame::MeshRouteGrant {
            requester_peer_id,
            requester_virtual_ip,
        }) => {
            handle_route_grant(
                &sender,
                &requester_peer_id,
                &requester_virtual_ip,
                false,
                wireguard,
            )
            .await;
        }
        Ok(ProxyFrame::MeshRouteRelease {
            requester_peer_id,
            requester_virtual_ip,
        }) => {
            handle_route_grant(
                &sender,
                &requester_peer_id,
                &requester_virtual_ip,
                true,
                wireguard,
            )
            .await;
        }
        // 置 AuthFailed；不自动重试（密码错需人工修正后重启）。
        Ok(ProxyFrame::ConnectReject { service_id, reason }) => {
            warn!(%service_id, %reason, "[Access Rejected] 被动服务访问被拒");
            let state = if reason.contains("黑名单") || reason.contains("白名单") {
                service_state::ACCESS_DENIED
            } else {
                service_state::AUTH_FAILED
            };
            let rows = service_manager
                .access_services()
                .await
                .into_iter()
                .filter(|row| row.passive_service_id == service_id)
                .collect::<Vec<_>>();
            for access in rows {
                service_manager
                    .mark_access_rejected_state(
                        access.id,
                        state,
                        access_routes.get(&access.id).cloned(),
                    )
                    .await;
            }
        }
        Ok(frame) => {
            // 会话授权门：访客未凭密码接入的服务 ID，其
            if let ProxyFrame::OpenSession {
                session_id,
                service_id: Some(sid),
                ..
            } = &frame
            {
                if !service_manager.is_visitor_authorized(sid, &sender).await {
                    warn!(
                        %session_id,
                        service_id = %sid,
                        %sender,
                        "未授权的服务会话请求已拒绝"
                    );
                    let close = RoutedFrame {
                        target: RouteTarget::Peer(sender.clone()),
                        frame: ProxyFrame::CloseSession {
                            session_id: session_id.clone(),
                        },
                    };
                    if !proxy_out_tx.send(close) {
                        warn!("关闭会话帧未送达");
                    }
                    // 服务方拒绝 = 授权已失效。回收在**访客侧**完成：这里的
                    // `access_services` 属于被控端，没有对应的访问行，回收是空操作。
                    return Ok(());
                }
            }
            // 会话归属维护与防跨 Peer 注入：入站会话帧必须来自
            match &frame {
                ProxyFrame::OpenSession {
                    session_id,
                    target_port,
                    service_id,
                } => {
                    tcp_session_owner.insert(session_id.clone(), sender.clone());
                    if let Some(service_id) = service_id {
                        tcp_session_service.insert(session_id.clone(), service_id.clone());
                    } else {
                        tcp_session_service.remove(session_id);
                    }
                    let mut traffic_service = service_id.clone();
                    let is_published_session = service_id.is_none();
                    // 带宽归属：这条会话的字节算到哪条服务名下。
                    if is_published_session {
                        match service_manager
                            .publish_service_by_remote_port(*target_port)
                            .await
                        {
                            Some(publish_id) => {
                                traffic_service = Some(publish_id.clone());
                                proxy_target.bind_publish_session(
                                    session_id,
                                    client::bandwidth::ServiceKind::Publish,
                                    publish_id.clone(),
                                    Some(Arc::clone(bandwidth.tracker())),
                                );
                                debug!(
                                    %session_id,
                                    %sender,
                                    %publish_id,
                                    target_port,
                                    "[Bandwidth] 已绑定发布会话归属"
                                );
                            }
                            None => {
                                // 归属查不到就永远记不上统计，必须留痕：否则症状
                                debug!(
                                    %session_id,
                                    %sender,
                                    target_port,
                                    publishes = service_manager.publish_services().await.len(),
                                    "[Bandwidth] 发布会话归属未匹配（端口无对应发布服务）"
                                );
                            }
                        }
                    }
                    // 流量规则只约束发布服务；9 位 ID 被动访问会话不进这套计量。
                    if is_published_session {
                        // 来源已由当前连接确认，不能采用帧里自报的身份。
                        let mut domains = service_manager
                            .served_publish_domains(
                                &sender,
                                traffic_service.as_deref(),
                                *target_port,
                            )
                            .await;
                        if domains.is_empty() {
                            // 发布方节点的本地发布记录里保存了 PublishAck 下发的
                            // 短码/域名根与自定义域名，用于 target 侧的域名规则。
                            if let Some(publish_id) = traffic_service.as_deref() {
                                domains = service_manager.publish_domains(publish_id).await;
                            }
                        }
                        proxy_target.prepare_traffic_session(
                            session_id,
                            &sender,
                            traffic_service.as_deref(),
                            domains,
                        );
                    }
                }
                ProxyFrame::Data { session_id, .. } | ProxyFrame::CloseSession { session_id } => {
                    if let Some(owner) = tcp_session_owner.get(session_id) {
                        if owner != &sender {
                            warn!(
                                session_id = %session_id,
                                owner = %owner,
                                %sender,
                                "跨 Peer 的入站代理帧已丢弃"
                            );
                            return Ok(());
                        }
                    }
                }
                _ => {}
            }
            // 入站 CloseSession 转发后摘除归属。转发前先取出本条会话的
            // service_id 归属：访客侧借此把**已过代次**的访问行重置、触发重新握手。
            let closed_session = if let ProxyFrame::CloseSession { session_id } = &frame {
                Some(session_id.clone())
            } else {
                None
            };
            let closed_service = closed_session
                .as_ref()
                .and_then(|session_id| tcp_session_service.get(session_id).cloned());
            // 对端关闭会话：**立刻**丢掉本端待发队列里属于它的数据帧。
            if let Some(session_id) = &closed_session {
                if let Some(session) = sessions.get_mut(&sender) {
                    let dropped = session.purge_session_data(session_id);
                    if dropped > 0 {
                        info!(
                            %session_id,
                            peer = %sender,
                            dropped,
                            "对端已关闭会话：丢弃其待发数据帧，停止继续发送"
                        );
                    }
                }
            }
            dispatch_proxy_frame(frame, &target_bridge, &proxy_target, &local_bridge).await;
            if let Some(session_id) = closed_session {
                tcp_session_owner.remove(&session_id);
                tcp_session_service.remove(&session_id);
                // QUIC 流表也必须在会话关闭时回收。正常完成的 TCP 会话不会
                if let Some(session) = sessions.get_mut(&sender) {
                    if let Some(quic) = session.quic.as_ref() {
                        quic.close_session(&session_id);
                    }
                }
                // 访客侧：本条会话曾携带 service_id，且入口代次已过期时回收，
                // 让 `send_pending_connect_requests` 在下一轮重新握手。
                if let Some(service_id) = closed_service {
                    let current_generation = sessions
                        .get(&sender)
                        .map(|session| session.generation)
                        .unwrap_or(0);
                    recycle_stale_access_grant_after_close(
                        service_manager,
                        access_listeners,
                        access_routes,
                        &service_id,
                        &sender,
                        current_generation,
                    )
                    .await;
                }
            }
        }
        Err(error) => warn!(%error, "代理 DataChannel 收到无法解析的二进制帧"),
    }
    Ok(())
}

async fn dispatch_proxy_frame(
    frame: ProxyFrame,
    target_bridge: &ProxyBridge,
    proxy_target: &Arc<TcpProxyTarget>,
    local_bridge: &ProxyBridge,
) {
    let owner_id = match &frame {
        ProxyFrame::OpenSession { session_id, .. }
        | ProxyFrame::Data { session_id, .. }
        | ProxyFrame::CloseSession { session_id } => session_id.clone(),
        // 端点自述与发布/连接协议帧已在主循环拦截；真流到这里说明路由疏漏，
        ProxyFrame::EndpointHello { .. }
        | ProxyFrame::PublishService { .. }
        | ProxyFrame::PublishAck { .. }
        | ProxyFrame::PublishReject { .. }
        | ProxyFrame::PublishRemove { .. }
        | ProxyFrame::PublishUpdate { .. }
        | ProxyFrame::ConnectRequest { .. }
        | ProxyFrame::ConnectAccept { .. }
        | ProxyFrame::ConnectReject { .. }
        // 组网控制帧（阶段四）：由主循环的组网分支消费，不进数据面分发。
        | ProxyFrame::ServiceInfoRequest { .. }
        | ProxyFrame::ServiceInfoReply { .. }
        | ProxyFrame::WireGuardPeerConfig { .. }
        | ProxyFrame::WireGuardPeerRemove { .. }
        | ProxyFrame::RdpSessionClose { .. }
        | ProxyFrame::WireGuardPeerConfigAck { .. }
        | ProxyFrame::MeshRouteRequest { .. }
        | ProxyFrame::MeshRouteGrant { .. }
        | ProxyFrame::MeshRouteRelease { .. } => return,
    };

    match frame {
        // 对端请求建立到本端已发布本地服务的会话。
        ProxyFrame::OpenSession { .. } => {
            if let Err(error) = proxy_target.handle_frame(frame).await {
                warn!(%error, "被动代理会话建立失败");
            }
        }
        ProxyFrame::Data { .. } | ProxyFrame::CloseSession { .. } => {
            let payload_len = match &frame {
                ProxyFrame::Data { payload, .. } => Some(payload.len()),
                _ => None,
            };
            // 关闭时回收归属账本：OpenSession 加、CloseSession 删，
            if payload_len.is_none() {
                proxy_target.forget_session(&owner_id);
            }
            // 「这条帧属于谁」的信息了。`has_session` 也只查一次。
            let is_local = local_bridge.has_session(&owner_id).await;
            if let Some(bytes) = payload_len {
                if !is_local {
                    if let Some(sink) = proxy_target.download_sink(&owner_id) {
                        // 宿主侧会话（对端经发布/被动入口送来的字节）：这一路
                        sink.record_download(bytes);
                    }
                }
            }
            if is_local {
                // 本地应用侧会话：下行字节已由 `pump_stream` 的 from_remote
                if let Err(error) = local_bridge.handle_frame(frame).await {
                    debug!(%error, %owner_id, "本地会话投递失败");
                }
            } else if let Err(error) = target_bridge.handle_frame(frame).await {
                debug!(%error, %owner_id, "宿主会话投递失败");
            }
        }
        ProxyFrame::EndpointHello { .. }
        | ProxyFrame::PublishService { .. }
        | ProxyFrame::PublishAck { .. }
        | ProxyFrame::PublishReject { .. }
        | ProxyFrame::PublishRemove { .. }
        | ProxyFrame::PublishUpdate { .. }
        | ProxyFrame::ConnectRequest { .. }
        | ProxyFrame::ConnectAccept { .. }
        | ProxyFrame::ConnectReject { .. }
        | ProxyFrame::ServiceInfoRequest { .. }
        | ProxyFrame::ServiceInfoReply { .. }
        | ProxyFrame::WireGuardPeerConfig { .. }
        | ProxyFrame::WireGuardPeerRemove { .. }
        | ProxyFrame::RdpSessionClose { .. }
        | ProxyFrame::WireGuardPeerConfigAck { .. }
        | ProxyFrame::MeshRouteRequest { .. }
        | ProxyFrame::MeshRouteGrant { .. }
        | ProxyFrame::MeshRouteRelease { .. } => {}
    }
}

/// 两端端点收齐且角色互补（一侧本地代理、一侧目标映射）时打印
fn maybe_print_tcp_bound(
    own: &EndpointHelloState,
    remote: Option<&EndpointHelloState>,
    channel_label: Option<String>,
    printed: &mut bool,
) {
    if *printed {
        return;
    }
    let (Some(label), Some(remote)) = (channel_label, remote) else {
        return;
    };
    if own.addrs.is_empty() || remote.addrs.is_empty() || own.role == remote.role {
        return;
    }
    let (a_node, a_addrs, b_node, b_addrs) = if own.role == "passive" {
        (
            own.node.as_str(),
            own.addrs.join(","),
            remote.node.as_str(),
            remote.addrs.join(","),
        )
    } else {
        (
            remote.node.as_str(),
            remote.addrs.join(","),
            own.node.as_str(),
            own.addrs.join(","),
        )
    };
    info!(
        "[TCP Proxy Bound] {}(本地代理: {}) <==[WebRTC DataChannel ID: {}]==> {}(目标映射: {})",
        a_node, a_addrs, label, b_node, b_addrs
    );
    *printed = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_id_is_extracted_from_control_frames_only() {
        assert_eq!(
            service_id_of(&ProxyFrame::ServiceInfoRequest {
                service_id: "svc-1".into(),
            }),
            "svc-1"
        );
        assert_eq!(
            service_id_of(&ProxyFrame::WireGuardPeerConfigAck {
                service_id: "svc-2".into(),
                success: true,
                message: String::new(),
                default_allowips: Vec::new(),
            }),
            "svc-2"
        );
        assert_eq!(
            service_id_of(&ProxyFrame::Data {
                session_id: "s".into(),
                payload: vec![1, 2, 3],
            }),
            "",
            "数据帧没有 service_id"
        );
    }

    /// 访客侧收到对端 `CloseSession`、且该会话对应的访问行入口代次已过期时，
    /// 必须回收本地入口并把行置回 Disconnected，否则 `send_pending_connect_requests`
    /// 会因「已激活且 handle.generation 匹配」永久跳过，只发裸 OpenSession 又被服务方
    /// 拒绝，形成死循环（只能重启守护进程自愈）。
    ///
    /// 代次守卫是本修复的核心：入口代次与当前会话代次一致说明会话仍有效，
    /// 这条 CloseSession 只是正常断开，绝不能回收；只有代次过期（会话已换链、
    /// 入口还挂在旧代次上）才回收。这是对真实事故的属性测试。
    #[tokio::test]
    async fn stale_access_grant_recycled_only_on_generation_mismatch() {
        use crate::service_manager::AccessRoute;
        use crate::storage::{AccessService, Database};

        let manager = ServiceManager::new(Database::init(":memory:").await.expect("内存库"))
            .await
            .expect("管理器");
        let access = |passive: &str, port: i64| AccessService {
            id: 0,
            name: format!("access-{passive}"),
            passive_service_id: passive.into(),
            password: "pw".into(),
            local_port: port,
            state: service_state::CONNECTED.into(),
            exinfo: String::new(),
            updated_at: 0,
        };
        // 三条行：过期目标行、同服务的当前代次行、不同服务的无关行。
        let stale_id = manager
            .add_access_service(access("svc-target", 39001))
            .await
            .expect("过期目标行");
        let fresh_id = manager
            .add_access_service(access("svc-target", 39003))
            .await
            .expect("当前代次行");
        let other_id = manager
            .add_access_service(access("svc-other", 39002))
            .await
            .expect("无关行");
        manager
            .apply_access_routes(vec![
                AccessRoute {
                    id: stale_id,
                    peer_id: "peer_a".into(),
                    virtual_ip: "100.64.0.11".into(),
                },
                AccessRoute {
                    id: fresh_id,
                    peer_id: "peer_a".into(),
                    virtual_ip: "100.64.0.13".into(),
                },
                AccessRoute {
                    id: other_id,
                    peer_id: "peer_b".into(),
                    virtual_ip: "100.64.0.12".into(),
                },
            ])
            .await;

        let mut access_listeners: HashMap<i64, AccessListenerHandle> = HashMap::new();
        let stale_shutdown = Arc::new(tokio::sync::Notify::new());
        let fresh_shutdown = Arc::new(tokio::sync::Notify::new());
        let other_shutdown = Arc::new(tokio::sync::Notify::new());
        access_listeners.insert(
            stale_id,
            AccessListenerHandle {
                port: 39001,
                generation: 7,
                shutdown: Arc::clone(&stale_shutdown),
            },
        );
        // 同一服务但入口代次 == 当前代次（8）：会话仍有效，不得回收。
        access_listeners.insert(
            fresh_id,
            AccessListenerHandle {
                port: 39003,
                generation: 8,
                shutdown: Arc::clone(&fresh_shutdown),
            },
        );
        access_listeners.insert(
            other_id,
            AccessListenerHandle {
                port: 39002,
                generation: 7,
                shutdown: Arc::clone(&other_shutdown),
            },
        );
        let access_routes: HashMap<i64, String> = [
            (stale_id, "peer_a".to_owned()),
            (fresh_id, "peer_a".to_owned()),
            (other_id, "peer_b".to_owned()),
        ]
        .into_iter()
        .collect();

        recycle_stale_access_grant_after_close(
            &manager,
            &mut access_listeners,
            &access_routes,
            "svc-target",
            "peer_a",
            8,
        )
        .await;

        // 过期目标行的入口已被关闭并回收，状态回到 Disconnected。
        assert!(
            !access_listeners.contains_key(&stale_id),
            "代次过期的访客行残留入口必须回收"
        );
        let notified = stale_shutdown.notified();
        let ready = tokio::time::timeout(std::time::Duration::from_millis(50), notified).await;
        assert!(ready.is_ok(), "关闭句柄必须真正触发监听任务退出");
        assert_eq!(
            manager.access_service(stale_id).await.map(|row| row.state),
            Some(service_state::DISCONNECTED.to_owned()),
            "代次过期的访客行必须回到 Disconnected 才能触发重新握手"
        );
        // 当前代次行不受影响（代次守卫：正常断开不是拒绝）。
        assert!(
            access_listeners.contains_key(&fresh_id),
            "代次匹配（会话仍有效）的入口不得被回收"
        );
        assert_eq!(
            manager.access_service(fresh_id).await.map(|row| row.state),
            Some(service_state::CONNECTED.to_owned()),
            "代次匹配的访客行状态保持不变"
        );
        // 无关行不受影响。
        assert!(
            access_listeners.contains_key(&other_id),
            "无关访客行的入口不得被误回收"
        );
        assert_eq!(
            manager.access_service(other_id).await.map(|row| row.state),
            Some(service_state::CONNECTED.to_owned()),
            "无关访客行状态保持不变"
        );
    }
}
