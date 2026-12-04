//! 运行期中转路由（allowips 的第二跳）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

#[derive(Default)]
struct State {
    /// requester peer -> 请求访问的 target 虚拟 IP（transit 侧）。
    requested: BTreeMap<String, BTreeSet<String>>,
    /// requester peer -> 已通知过的 target peer（transit 侧）。
    grants: BTreeMap<String, BTreeSet<String>>,
    /// transit peer -> 本机允许从其回程的 requester 虚拟 IP（target 侧）。
    inbound: BTreeMap<String, BTreeSet<String>>,
}

fn store() -> &'static Mutex<State> {
    static STORE: OnceLock<Mutex<State>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(State::default()))
}

/// 更新 requester 请求的 target 虚拟 IP 集合，返回变化前的集合。
pub fn replace_requested(requester: &str, targets: BTreeSet<String>) -> BTreeSet<String> {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    if targets.is_empty() {
        guard.requested.remove(requester);
        BTreeSet::new()
    } else {
        guard
            .requested
            .insert(requester.to_owned(), targets)
            .unwrap_or_default()
    }
}

/// 某 requester 当前请求的 target 虚拟 IP。
pub fn requested(requester: &str) -> BTreeSet<String> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .requested
        .get(requester)
        .cloned()
        .unwrap_or_default()
}

/// 记录/取消一条已经发给 target 的 grant。
pub fn set_grant(requester: &str, target_peer: &str, granted: bool) {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    let entry = guard.grants.entry(requester.to_owned()).or_default();
    if granted {
        entry.insert(target_peer.to_owned());
    } else {
        entry.remove(target_peer);
        if entry.is_empty() {
            guard.grants.remove(requester);
        }
    }
}

/// 当前所有 requester → target 虚拟 IP 的请求快照。
pub fn requested_entries() -> Vec<(String, BTreeSet<String>)> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .requested
        .iter()
        .map(|(requester, targets)| (requester.clone(), targets.clone()))
        .collect()
}

/// 某 requester 已经收到 grant 的 target peer 集合。
pub fn granted_targets(requester: &str) -> BTreeSet<String> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .grants
        .get(requester)
        .cloned()
        .unwrap_or_default()
}

/// target 重连时，需要补发的 requester peer 列表。
pub fn requesters_for_target(target_peer: &str) -> Vec<String> {
    let guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    guard
        .grants
        .iter()
        .filter(|(_, targets)| targets.contains(target_peer))
        .map(|(requester, _)| requester.clone())
        .collect()
}

/// 记录 target 侧收到的回程授权，返回变化前的集合。
pub fn add_inbound(transit_peer: &str, requester_virtual_ip: &str) -> BTreeSet<String> {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    let entry = guard.inbound.entry(transit_peer.to_owned()).or_default();
    let previous = entry.clone();
    entry.insert(requester_virtual_ip.to_owned());
    previous
}

/// 撤销 target 侧的回程授权，返回变化前的集合。
pub fn remove_inbound(transit_peer: &str, requester_virtual_ip: &str) -> BTreeSet<String> {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(entry) = guard.inbound.get_mut(transit_peer) else {
        return BTreeSet::new();
    };
    let previous = entry.clone();
    entry.remove(requester_virtual_ip);
    if entry.is_empty() {
        guard.inbound.remove(transit_peer);
    }
    previous
}

/// target 侧当前从某 transit 回程的虚拟 IP。
pub fn inbound(transit_peer: &str) -> BTreeSet<String> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .inbound
        .get(transit_peer)
        .cloned()
        .unwrap_or_default()
}

/// 清除某 requester 的全部运行期请求（会话断开时调用）。
pub fn forget_requester(requester: &str) -> BTreeSet<String> {
    let mut guard = store().lock().unwrap_or_else(|poison| poison.into_inner());
    guard.requested.remove(requester);
    guard.grants.remove(requester).unwrap_or_default()
}

/// 清除某 transit 的全部回程授权（transit 会话断开时调用）。
pub fn forget_transit(transit_peer: &str) -> BTreeSet<String> {
    store()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .inbound
        .remove(transit_peer)
        .unwrap_or_default()
}

/// 从允许网段里挑出“另一个 Peer 的虚拟 IP”（/32、且落在虚拟池）。
pub fn transit_targets(networks: &[String]) -> Vec<String> {
    let mut targets: Vec<String> = networks
        .iter()
        .filter_map(|network| {
            let network = network.parse::<ipnetwork::IpNetwork>().ok()?;
            let ipnetwork::IpNetwork::V4(network) = network else {
                return None;
            };
            if network.prefix() != 32 {
                return None;
            }
            let ip = network.ip().to_string();
            crate::wireguard::handshake::in_virtual_pool(&ip).then(|| format!("{ip}/32"))
        })
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

/// 合并两批 CIDR，去重并按字符串排序。
pub fn merge_networks(base: &[String], extra: &BTreeSet<String>) -> Vec<String> {
    let mut routes: Vec<String> = base.to_vec();
    routes.extend(extra.iter().cloned());
    routes.sort();
    routes.dedup();
    routes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn requests_and_grants_are_tracked_per_requester() {
        let requester = format!("req-{}", uuid::Uuid::new_v4().simple());
        let target = format!("target-{}", uuid::Uuid::new_v4().simple());
        assert_eq!(
            replace_requested(&requester, set(&["100.121.243.44/32"])),
            BTreeSet::new()
        );
        assert_eq!(requested(&requester), set(&["100.121.243.44/32"]));
        set_grant(&requester, &target, true);
        assert_eq!(requesters_for_target(&target), vec![requester.clone()]);
        set_grant(&requester, &target, false);
        assert!(requesters_for_target(&target).is_empty());
        replace_requested(&requester, BTreeSet::new());
        assert!(requested(&requester).is_empty());
    }

    #[test]
    fn inbound_routes_are_removed_without_leaking() {
        let transit = format!("transit-{}", uuid::Uuid::new_v4().simple());
        add_inbound(&transit, "100.106.226.181/32");
        assert_eq!(inbound(&transit), set(&["100.106.226.181/32"]));
        let previous = remove_inbound(&transit, "100.106.226.181/32");
        assert_eq!(previous, set(&["100.106.226.181/32"]));
        assert!(inbound(&transit).is_empty());
        assert!(forget_transit(&transit).is_empty());
    }

    #[test]
    fn only_virtual_peer_ips_are_sent_to_transit() {
        assert_eq!(
            transit_targets(&[
                "100.121.243.44/32".into(),
                "198.18.10.0/24".into(),
                "100.106.226.181/24".into(),
                "not-a-cidr".into(),
            ]),
            vec!["100.121.243.44/32".to_owned()]
        );
    }

    #[test]
    fn merge_network_lists_dedupes_and_sorts() {
        let merged = merge_networks(
            &["100.121.243.44/32".into(), "10.0.0.0/8".into()],
            &set(&["10.0.0.0/8", "100.106.226.181/32"]),
        );
        assert_eq!(
            merged,
            vec![
                "10.0.0.0/8".to_owned(),
                "100.106.226.181/32".to_owned(),
                "100.121.243.44/32".to_owned()
            ]
        );
    }
}
