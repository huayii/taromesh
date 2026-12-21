//! 对端协同：候选集合计算与经信令中转的精准查询。

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use futures_util::future::BoxFuture;
use tokio::sync::mpsc;
use tracing::warn;

use crate::signal::{PendingWeb, WebRelay};
use client::service_manager::{NodeType, NodeTypeResolver};
use shared_control::protocol::SignalMessage;

/// 精准在线状态查询应答（`POST /api/v1/peers/status`，Signal 缓存优先）。
#[derive(serde::Deserialize)]
struct PeerStatusView {
    #[serde(default)]
    online: Vec<String>,
}

/// 查询官方 Server（归属内置 `system_server`）的 peer_id 集合。
pub async fn fetch_official_servers(relay: &mut WebRelay<'_>) -> Result<HashSet<String>> {
    let (status, text) = relay
        .request("POST", "/api/v1/servers/list", &BTreeMap::new(), "{}")
        .await
        .map_err(anyhow::Error::msg)
        .with_context(|| "官方 Server 列表查询经信令中转失败")?;
    if !(200..300).contains(&status) {
        anyhow::bail!("官方 Server 列表查询返回 {status}: {text}");
    }
    let value: serde_json::Value =
        serde_json::from_str(&text).context("官方 Server 列表应答无法解析")?;
    let servers = value
        .get("servers")
        .and_then(|servers| servers.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(servers
        .into_iter()
        .filter(|server| {
            server.get("account").and_then(|value| value.as_str()) == Some("system_server")
        })
        .filter_map(|server| {
            server
                .get("peer_id")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        })
        .collect())
}

/// 按 `peer_id` 集合精准查询在线状态：只提交与本端服务相关的对端，
pub async fn query_peer_status(
    relay: &mut WebRelay<'_>,
    peer_ids: &HashSet<String>,
) -> Result<HashSet<String>> {
    if peer_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let body = serde_json::json!({ "peer_ids": peer_ids }).to_string();
    let (status, text) = relay
        .request("POST", "/api/v1/peers/status", &BTreeMap::new(), &body)
        .await
        .map_err(anyhow::Error::msg)
        .with_context(|| "在线状态查询经信令中转失败")?;
    if !(200..300).contains(&status) {
        anyhow::bail!("在线状态查询失败: HTTP {status} {text}");
    }
    let view: PeerStatusView = serde_json::from_str(&text).context("在线状态查询应答无法解析")?;
    Ok(view.online.into_iter().collect())
}

/// 被动服务路由批量解析应答（`POST /api/v1/services/lookup`）。
#[derive(serde::Deserialize)]
struct LookupBatchView {
    #[serde(default)]
    routes: HashMap<String, String>,
    /// 新版 Web-Server 额外返回的托管方虚拟 IP（旧服务端缺省为空）。
    #[serde(default)]
    virtual_ips: HashMap<String, String>,
}

/// 向服务端领取本 Peer 的虚拟 IP（阶段二）。
pub async fn claim_virtual_ip(relay: &mut WebRelay<'_>) -> Option<String> {
    let (status, text) = match relay
        .request("POST", "/api/v1/peers/virtual-ip", &BTreeMap::new(), "{}")
        .await
    {
        Ok(result) => result,
        Err(error) => {
            warn!(%error, "领取虚拟 IP 经信令中转失败");
            return None;
        }
    };
    if !(200..300).contains(&status) {
        warn!(status, body = %text, "领取虚拟 IP 返回错误状态");
        return None;
    }
    let view: VirtualIpView = match serde_json::from_str(&text) {
        Ok(view) => view,
        Err(error) => {
            warn!(%error, "领取虚拟 IP 应答无法解析");
            return None;
        }
    };
    if !view.success || view.virtual_ip.trim().is_empty() {
        warn!(message = %view.message, "服务端未分配虚拟 IP");
        return None;
    }
    let address = view.virtual_ip.trim().to_owned();
    // 拿到网段外的地址就直接拒掉：组网配置会把它写进 TUN 地址与路由，
    if !is_in_virtual_pool(&address) {
        warn!(%address, "服务端返回的虚拟 IP 不在预留网段内，已拒绝");
        return None;
    }
    Some(address)
}

/// 地址是否落在预留的虚拟网段（`100.64.0.0/10`）。
pub fn is_in_virtual_pool(address: &str) -> bool {
    let bare = address.split('/').next().unwrap_or(address).trim();
    let Ok(ip) = bare.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let value = u32::from(ip);
    let base = common::VIRTUAL_IP_CGNAT_BASE;
    value >= base && value < base + common::VIRTUAL_IP_POOL_SIZE
}

/// 虚拟 IP 领取应答。
pub async fn allocate_peer_id(relay: &mut WebRelay<'_>) -> Option<String> {
    let (status, text) = match relay
        .request("POST", "/api/v1/peers/allocate-id", &BTreeMap::new(), "{}")
        .await
    {
        Ok(result) => result,
        Err(error) => {
            warn!(%error, "申请 Peer ID 失败");
            return None;
        }
    };
    if !(200..300).contains(&status) {
        warn!(status, body = %text, "申请 Peer ID 未成功");
        return None;
    }
    let view: PeerIdView = match serde_json::from_str(&text) {
        Ok(view) => view,
        Err(error) => {
            warn!(%error, "申请 Peer ID 的应答无法解析");
            return None;
        }
    };
    if !view.success || view.peer_id.trim().is_empty() {
        warn!(message = %view.message, "服务端未分配 Peer ID");
        return None;
    }
    Some(view.peer_id.trim().to_owned())
}

/// 申请 Peer ID 的应答。
#[derive(Debug, serde::Deserialize)]
struct PeerIdView {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    peer_id: String,
    #[serde(default)]
    message: String,
}

#[derive(Debug, serde::Deserialize)]
struct VirtualIpView {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    virtual_ip: String,
    #[serde(default)]
    message: String,
}

/// 按 `passive_service_id` 批量解析托管方 Peer，返回
pub async fn fetch_access_routes(
    relay: &mut WebRelay<'_>,
    ids: &[(i64, String)],
) -> Vec<(i64, String, String)> {
    if ids.is_empty() {
        return Vec::new();
    }
    // 去重提交：多条访问记录可能指向同一被动服务。
    let unique: std::collections::BTreeSet<String> = ids
        .iter()
        .map(|(_, passive_id)| passive_id.clone())
        .collect();
    let body = serde_json::json!({ "ids": unique }).to_string();
    let (status, text) = match relay
        .request("POST", "/api/v1/services/lookup", &BTreeMap::new(), &body)
        .await
    {
        Ok(result) => result,
        Err(error) => {
            warn!(%error, "访问路由批量查询经信令中转失败");
            return Vec::new();
        }
    };
    if !(200..300).contains(&status) {
        warn!(status, body = %text, "访问路由批量查询返回错误状态");
        return Vec::new();
    }
    let view: LookupBatchView = match serde_json::from_str(&text) {
        Ok(view) => view,
        Err(error) => {
            warn!(%error, "访问路由批量查询应答无法解析");
            return Vec::new();
        }
    };
    ids.iter()
        .filter_map(|(id, passive_id)| {
            view.routes
                .get(passive_id)
                .filter(|peer_id| !peer_id.is_empty())
                .map(|peer_id| {
                    (
                        *id,
                        peer_id.clone(),
                        view.virtual_ips
                            .get(passive_id)
                            .cloned()
                            .unwrap_or_default(),
                    )
                })
        })
        .collect()
}

/// 节点类型查询应答（`POST /api/v1/peers/node-info`）。
#[derive(Debug, serde::Deserialize)]
struct NodeInfoView {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    message: String,
    #[serde(default)]
    nodes: Vec<NodeInfoEntryView>,
}

/// 单个节点的类型信息。
#[derive(Debug, serde::Deserialize)]
struct NodeInfoEntryView {
    #[serde(default)]
    peer_id: String,
    #[serde(default)]
    node_type: String,
}

/// 批量查询节点类型：`peer_id` → 节点类型。
pub async fn fetch_node_types(
    relay: &mut WebRelay<'_>,
    peer_ids: &HashSet<String>,
) -> Result<HashMap<String, NodeType>> {
    if peer_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let body = serde_json::json!({ "peer_ids": peer_ids }).to_string();
    let (status, text) = relay
        .request("POST", "/api/v1/peers/node-info", &BTreeMap::new(), &body)
        .await
        .map_err(anyhow::Error::msg)
        .context("节点类型查询经信令中转失败")?;
    if !(200..300).contains(&status) {
        anyhow::bail!("节点类型查询失败: HTTP {status} {text}");
    }
    let view: NodeInfoView = serde_json::from_str(&text).context("节点类型查询应答无法解析")?;
    if !view.success {
        anyhow::bail!("节点类型查询失败: {}", view.message);
    }
    Ok(view
        .nodes
        .into_iter()
        .filter(|entry| !entry.peer_id.trim().is_empty())
        .map(|entry| {
            (
                entry.peer_id.trim().to_owned(),
                NodeType::parse(&entry.node_type),
            )
        })
        .collect())
}

#[derive(Debug, serde::Deserialize)]
struct PeerRolesView {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    message: String,
    #[serde(default)]
    peers: Vec<PeerRoleView>,
}

#[derive(Debug, serde::Deserialize)]
struct PeerRoleView {
    #[serde(default)]
    peer_id: String,
    #[serde(default)]
    vip: bool,
}

/// 批量查询 peer 所属账号是否 VIP。只把控制面明确返回的对象写进结果；
/// 请求失败返回错误，调用方保留缓存旧值，不会把失败当成“全部非 VIP”。
pub async fn fetch_vip_roles(
    relay: &mut WebRelay<'_>,
    peer_ids: &[String],
) -> Result<HashMap<String, bool>> {
    if peer_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let body = serde_json::json!({ "peer_ids": peer_ids }).to_string();
    let (status, text) = relay
        .request("POST", "/api/v1/peers/roles", &BTreeMap::new(), &body)
        .await
        .map_err(anyhow::Error::msg)
        .context("VIP 角色查询经控制面中转失败")?;
    if !(200..300).contains(&status) {
        anyhow::bail!("VIP 角色查询失败: HTTP {status} {text}");
    }
    let view: PeerRolesView = serde_json::from_str(&text).context("VIP 角色应答无法解析")?;
    if !view.success {
        anyhow::bail!("VIP 角色查询失败: {}", view.message);
    }
    Ok(view
        .peers
        .into_iter()
        .filter(|entry| !entry.peer_id.trim().is_empty())
        .map(|entry| (entry.peer_id.trim().to_owned(), entry.vip))
        .collect())
}

/// 经信令中转查询节点类型的解析器（生产实现）。
pub struct RelayNodeTypeResolver {
    ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
    pending_web: PendingWeb,
}

impl RelayNodeTypeResolver {
    /// 用信令出站通道与 pending 表构造解析器。
    pub fn new(ws_out_tx: mpsc::UnboundedSender<SignalMessage>, pending_web: PendingWeb) -> Self {
        Self {
            ws_out_tx,
            pending_web,
        }
    }
}

impl NodeTypeResolver for RelayNodeTypeResolver {
    fn resolve_many(
        &self,
        peer_ids: Vec<String>,
    ) -> BoxFuture<'static, Result<HashMap<String, NodeType>>> {
        let ws_out_tx = self.ws_out_tx.clone();
        let pending_web = self.pending_web.clone();
        Box::pin(async move {
            let ids: HashSet<String> = peer_ids.into_iter().collect();
            let mut relay = WebRelay::Background {
                tx: &ws_out_tx,
                pending: &pending_web,
            };
            fetch_node_types(&mut relay, &ids).await
        })
    }
}

/// 按 `remotepeerid` 分组聚合发布服务：每个目标 Peer 一组，组内按服务
pub fn group_publish_targets(
    services: Vec<client::storage::PublishService>,
) -> HashMap<String, Vec<client::storage::PublishService>> {
    let mut groups: HashMap<String, Vec<client::storage::PublishService>> = HashMap::new();
    for service in services {
        groups
            .entry(service.remotepeerid.clone())
            .or_default()
            .push(service);
    }
    for members in groups.values_mut() {
        members.sort_by(|a, b| a.id.cmp(&b.id));
    }
    groups
}

/// 按套餐 `max_publish_ports` 收敛发布服务集合：超出的按 ID 排序截断。
pub fn clamp_publish_services_for(
    services: Vec<client::storage::PublishService>,
    max_publish_ports: u32,
    official_servers: &HashSet<String>,
) -> Vec<client::storage::PublishService> {
    if max_publish_ports == 0 || official_servers.is_empty() {
        return services;
    }
    let (mut official, others): (Vec<_>, Vec<_>) = services
        .into_iter()
        .partition(|service| official_servers.contains(&service.remotepeerid));
    if official.len() <= max_publish_ports as usize {
        official.extend(others);
        return official;
    }
    official.sort_by(|a, b| a.id.cmp(&b.id));
    official.truncate(max_publish_ports as usize);
    official.extend(others);
    official
}

/// 本端的 Offer 目标集合：发布目标 ∪ 在线且未被**本地**黑名单拉黑的访问
pub fn compute_offer_targets(
    publish_candidates: &[client::storage::PublishService],
    access_candidates: &[client::storage::AccessService],
    access_routes: &HashMap<i64, String>,
    online: &HashSet<String>,
    blacklisted: &HashSet<String>,
    own_peer_id: &str,
) -> Vec<String> {
    let mut targets: Vec<String> = publish_candidates
        .iter()
        // 发布到本机是本地端口转发，不需要 Offer/会话；排除自己。
        .map(|service| service.remotepeerid.clone())
        .filter(|peer| own_peer_id.is_empty() || peer != own_peer_id)
        .collect();
    for access in access_candidates {
        if let Some(peer) = access_routes.get(&access.id) {
            if online.contains(peer) && !blacklisted.contains(peer) {
                targets.push(peer.clone());
            }
        }
    }
    targets.sort();
    targets.dedup();
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::storage::service_state;

    fn publish(id: &str, target: &str) -> client::storage::PublishService {
        client::storage::PublishService {
            id: id.to_owned(),
            name: format!("svc-{id}"),
            proto: "tcp".to_owned(),
            localaddr: "127.0.0.1".to_owned(),
            localport: 8080,
            remotepeerid: target.to_owned(),
            remoteport: 0,
            state: service_state::DISCONNECTED.to_owned(),
            disabled: 0,
            last_error: String::new(),
            updated_at: 0,
            cname: String::new(),
            domain: String::new(),
            web_port: 0,
            custom_domains: String::new(),
        }
    }

    /// 发布服务按 `remotepeerid` 分组聚合：每个目标 Peer 一组，组内按服务
    #[test]
    fn publish_services_group_by_remote_peer() {
        let services = vec![
            publish("b-2", "peer_b"),
            publish("a-1", "peer_a"),
            publish("b-1", "peer_b"),
            publish("c-1", "peer_c"),
        ];
        let groups = group_publish_targets(services);
        assert_eq!(groups.len(), 3, "三个目标 Peer 应各自成组");
        let ids = |peer: &str| -> Vec<String> {
            groups
                .get(peer)
                .unwrap_or_else(|| panic!("{peer} 组应存在"))
                .iter()
                .map(|service| service.id.clone())
                .collect()
        };
        assert_eq!(ids("peer_a"), vec!["a-1".to_owned()]);
        assert_eq!(
            ids("peer_b"),
            vec!["b-1".to_owned(), "b-2".to_owned()],
            "组内应按服务 ID 排序，保证确定性"
        );
        assert_eq!(ids("peer_c"), vec!["c-1".to_owned()]);
        // 每组内的服务必须全部指向该组的 remotepeerid。
        for (peer, members) in &groups {
            for service in members {
                assert_eq!(
                    &service.remotepeerid, peer,
                    "组内服务的目标 Peer 必须与分组键一致"
                );
            }
        }
    }

    /// 空输入返回空分组；单一目标时所有服务归入同一组。
    #[test]
    fn publish_grouping_handles_empty_and_single_target() {
        assert!(group_publish_targets(Vec::new()).is_empty());
        let groups = group_publish_targets(vec![publish("s1", "peer_a"), publish("s2", "peer_a")]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups["peer_a"].len(), 2);
    }

    /// `max_publish_ports = 0` 不限；非 0 时只截断官方 Server 目标，
    #[test]
    fn publish_port_limit_only_applies_to_official_servers() {
        let services = vec![publish("s1", "peer_a"), publish("s2", "peer_b")];
        let official: HashSet<String> = ["peer_a".to_owned(), "peer_b".to_owned()]
            .into_iter()
            .collect();
        assert_eq!(
            clamp_publish_services_for(services.clone(), 0, &official).len(),
            2,
            "0 = 不限"
        );
        assert_eq!(
            clamp_publish_services_for(services.clone(), 1, &official).len(),
            1,
            "两个目标都是官方 Server 时按上限截断"
        );

        let only_a: HashSet<String> = ["peer_a".to_owned()].into_iter().collect();
        assert_eq!(
            clamp_publish_services_for(services, 1, &only_a).len(),
            2,
            "自有 Server (peer_b) 的发布不占官方名额、也不被截断"
        );
        let two_official = vec![
            publish("s1", "peer_a"),
            publish("s2", "peer_a"),
            publish("s3", "peer_b"),
        ];
        assert_eq!(
            clamp_publish_services_for(two_official, 1, &only_a).len(),
            2,
            "官方目标截断到 1 条，自有目标保留"
        );
    }

    /// 发布到本机（目标 == 本端 Peer ID）是本地端口转发，不能为它发 Offer。
    #[test]
    fn offer_targets_exclude_the_local_peer() {
        let publishes = vec![publish("self-1", "self"), publish("remote-1", "peer_a")];
        let targets = compute_offer_targets(
            &publishes,
            &[],
            &HashMap::new(),
            &HashSet::new(),
            &HashSet::new(),
            "self",
        );
        assert_eq!(targets, vec!["peer_a".to_owned()]);

        // 未设置本端 ID（空串）时保持原行为，一个都不排除。
        let targets = compute_offer_targets(
            &publishes,
            &[],
            &HashMap::new(),
            &HashSet::new(),
            &HashSet::new(),
            "",
        );
        assert_eq!(
            targets,
            vec!["peer_a".to_owned(), "self".to_owned()],
            "空本端 ID 不应意外过滤目标"
        );
    }
}
