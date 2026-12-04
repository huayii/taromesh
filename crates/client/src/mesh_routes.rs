//! 计算并应用“某个组网对端最终应该拿到的 AllowedIPs”。

use std::collections::BTreeSet;

use anyhow::Result;
use tracing::debug;

use crate::mesh_state;
use crate::mesh_transit;
use crate::wireguard::runtime::WireGuardRuntime;

/// 本机所有活跃直连对端的虚拟 IP（CIDR /32）。
pub fn direct_virtual_ips(exclude: Option<&str>) -> BTreeSet<String> {
    mesh_state::snapshot()
        .into_iter()
        .filter(|peer| peer.live)
        .filter(|peer| Some(peer.peer_id.as_str()) != exclude)
        .map(|peer| format!("{}/32", mesh_state::bare_ip(&peer.virtual_ip)))
        .filter(|cidr| cidr != "/32")
        .collect()
}

fn is_direct_route(route: &str, direct: &BTreeSet<String>) -> bool {
    direct.contains(route.trim())
}

/// 合并基础允许网段与中转回程，并过滤掉已直连的目标 VIP。
pub fn effective_from(peer_id: &str, base: &[String], inbound: &BTreeSet<String>) -> Vec<String> {
    let direct = direct_virtual_ips(Some(peer_id));
    let mut routes = mesh_transit::merge_networks(base, inbound);
    routes.retain(|route| !is_direct_route(route, &direct));
    routes
}

/// 应用某对端的最终 AllowedIPs。
pub async fn apply_for_peer(
    wireguard: &WireGuardRuntime,
    peer_id: &str,
    base: &[String],
    inbound: &BTreeSet<String>,
    previous_extra: &[String],
) -> Result<()> {
    let Some(peer) = mesh_state::get(peer_id) else {
        return Ok(());
    };
    if peer.public_key.is_empty() || peer.virtual_ip.is_empty() {
        return Ok(());
    }
    let routes = effective_from(peer_id, base, inbound);
    let mut previous = mesh_transit::merge_networks(base, inbound);
    previous.extend(previous_extra.iter().cloned());
    previous.sort();
    previous.dedup();
    // 其它存活直连对端的虚拟 IP：清理本对端旧网段时不能删它们的系统路由
    let protected: Vec<String> = direct_virtual_ips(Some(peer_id)).into_iter().collect();
    wireguard
        .update_peer_allowed_ips(
            &peer.public_key,
            &peer.virtual_ip,
            &previous,
            &routes,
            &protected,
        )
        .await?;
    debug!(
        peer_id,
        routes = ?routes,
        "[MeshRoute] 已应用中转/直连路由"
    );
    Ok(())
}

/// 用当前基础配置和当前中转授权重新应用。
pub async fn apply_current(
    wireguard: &WireGuardRuntime,
    peer_id: &str,
    previous_extra: &[String],
) -> Result<()> {
    let Some(peer) = mesh_state::get(peer_id) else {
        return Ok(());
    };
    let inbound = mesh_transit::inbound(peer_id);
    apply_for_peer(wireguard, peer_id, &peer.allowips, &inbound, previous_extra).await
}

/// 直连关系建立后，把其它对端上与新直连 VIP 冲突的旧路由清掉。
pub async fn reapply_other_peers(
    wireguard: &WireGuardRuntime,
    direct_peer_id: &str,
    direct_virtual_ip: &str,
) -> Result<()> {
    let direct_cidr = format!("{}/32", mesh_state::bare_ip(direct_virtual_ip));
    for peer in mesh_state::snapshot() {
        if !peer.live || peer.peer_id == direct_peer_id {
            continue;
        }
        let inbound = mesh_transit::inbound(&peer.peer_id);
        let mut previous = mesh_transit::merge_networks(&peer.allowips, &inbound);
        previous.push(direct_cidr.clone());
        if let Err(error) = apply_for_peer(
            wireguard,
            &peer.peer_id,
            &peer.allowips,
            &inbound,
            &previous,
        )
        .await
        {
            debug!(peer_id = %peer.peer_id, %error, "直连优先清理旧中转路由失败");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_route_filter_is_exact_cidr() {
        let direct: BTreeSet<String> = ["100.121.243.44/32".to_owned()].into_iter().collect();
        assert!(is_direct_route("100.121.243.44/32", &direct));
        assert!(!is_direct_route("100.121.243.0/24", &direct));
    }

    #[test]
    fn effective_routes_remove_live_direct_vip() {
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let transit = format!("transit-{suffix}");
        let direct = format!("direct-{suffix}");
        let direct_vip = "100.121.243.44";
        mesh_state::record(mesh_state::MeshPeer {
            peer_id: direct.clone(),
            virtual_ip: format!("{direct_vip}/32"),
            live: true,
            ..mesh_state::MeshPeer::default()
        });
        let routes = effective_from(
            &transit,
            &[format!("{direct_vip}/32"), "10.0.0.0/8".into()],
            &BTreeSet::new(),
        );
        assert_eq!(routes, vec!["10.0.0.0/8".to_owned()]);
        mesh_state::forget(&direct);
    }
}
