//! 主机的系统 VPN 需要路由的远端网段汇总。
//!
//! 移动端宿主（Android VpnService / iOS Network Extension）只有把远端网段加入
//! 系统 VPN 路由，访问对端 LAN 的流量才会进入 TUN。这里只汇总"远端"网段：
//! - 主动加入条目的 `allowips.remote`（包含对端推送的默认允许网段）；
//! - 被动对端的 `_wireguard.exinfo._peer_allowips`。
//!
//! 本机 `_wireguard.pushRoutes` 是推给接入方的默认值，不会在本机生效，不能加入
//! 这里；`allowips.self` 是本机网络，也不是应通过 VPN 的远端路由。

use std::collections::BTreeSet;

use serde_json::Value;

use super::allowips::normalize_networks;

/// 汇总主机系统 VPN 应路由的远端网段（规范化、去重、按字典序排序）。
pub fn collect_remote_routes(
    access_exinfos: &[&str],
    host_wireguard_exinfo: Option<&str>,
) -> Vec<String> {
    collect_remote_routes_inner(access_exinfos, host_wireguard_exinfo, None)
}

/// 与 [`collect_remote_routes`] 相同，但被动对端的 `_peer_allowips` 只保留
/// `live_peer_ids` 中仍然存活的组网对端。组网断开后对端配置可以保留供下次
/// 重连复用，但对应系统 VPN 路由必须立即释放。
pub fn collect_active_remote_routes(
    access_exinfos: &[&str],
    host_wireguard_exinfo: Option<&str>,
    live_peer_ids: &[&str],
) -> Vec<String> {
    collect_remote_routes_inner(
        access_exinfos,
        host_wireguard_exinfo,
        Some(&live_peer_ids.iter().copied().collect()),
    )
}

fn collect_remote_routes_inner(
    access_exinfos: &[&str],
    host_wireguard_exinfo: Option<&str>,
    live_peer_ids: Option<&BTreeSet<&str>>,
) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for exinfo in access_exinfos {
        let Ok(value) = serde_json::from_str::<Value>(exinfo) else {
            continue;
        };
        let Some(items) = value.pointer("/allowips/remote").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            if let Some(network) = item.as_str() {
                candidates.push(network.to_owned());
            }
        }
    }
    if let Some(exinfo) = host_wireguard_exinfo {
        if let Ok(value) = serde_json::from_str::<Value>(exinfo) {
            if let Some(peers) = value.pointer("/_peer_allowips").and_then(Value::as_object) {
                for (peer_id, networks) in peers {
                    if live_peer_ids.is_some_and(|live| !live.contains(peer_id.as_str())) {
                        continue;
                    }
                    if let Some(items) = networks.as_array() {
                        for item in items {
                            if let Some(network) = item.as_str() {
                                candidates.push(network.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut routes = BTreeSet::new();
    for network in candidates {
        if let Ok(normalized) = normalize_networks(std::slice::from_ref(&network)) {
            routes.extend(normalized);
        }
    }
    routes.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_EXINFO: &str = r#"{
        "virtual_ip":"100.64.0.2/10",
        "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa="
    }"#;

    #[test]
    fn collects_active_remote_networks_and_passive_peer_networks() {
        let access = [
            r#"{"allowips":{"self":["198.18.10.0/24"],"remote":["198.18.18.0/24"]}}"#,
            r#"{"allowips":{"remote":["10.20.0.0/16","198.18.18.0/24"]}}"#,
        ];
        let host = r#"{
            "virtual_ip":"100.64.0.2/10",
            "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "pushRoutes":["172.16.0.0/12"],
            "_peer_allowips":{"peer-a":["198.18.18.0/24","172.16.0.0/12"]}
        }"#;
        assert_eq!(
            collect_remote_routes(&access, Some(host)),
            vec!["10.20.0.0/16", "172.16.0.0/12", "198.18.18.0/24"],
            "主动接入的 remote、被动对端的 _peer_allowips 都要汇总，且去重排序"
        );
    }

    #[test]
    fn ignores_push_routes_self_networks_and_invalid_entries() {
        let access = [r#"{
            "allowips":{"self":["198.18.10.0/24"],"remote":["bad-cidr","198.18.18.0/24"]}
        }"#];
        let host = r#"{
            "virtual_ip":"100.64.0.2/10",
            "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "pushRoutes":["172.16.0.0/12"]
        }"#;
        assert_eq!(
            collect_remote_routes(&access, Some(host)),
            vec!["198.18.18.0/24"],
            "本机 pushRoutes、本端 self 与非法 CIDR 都不能出现在系统 VPN 路由中"
        );
    }

    #[test]
    fn malformed_and_legacy_inputs_are_safe() {
        assert!(collect_remote_routes(&[], None).is_empty());
        assert!(collect_remote_routes(&["not json"], Some("not json")).is_empty());
        assert!(collect_remote_routes(&["{}"], Some(HOST_EXINFO)).is_empty());
        assert!(collect_remote_routes(&[r#"{"name":"old"}"#], None).is_empty());
    }

    /// 回归：断开组网后，被动方保留的 `_peer_allowips` 不得继续把对端网段
    /// 加入移动端系统 VPN 路由；仍存活对端的网段必须保留。
    #[test]
    fn property_disconnected_peer_routes_are_not_reported_active() {
        let host = r#"{
            "virtual_ip":"100.64.0.2/10",
            "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "_peer_allowips":{
                "peer-live":["198.18.18.0/24"],
                "peer-gone":["10.20.0.0/16"],
                "peer-live-2":["172.16.0.0/12"]
            }
        }"#;
        let cases: [(&[&str], &[&str]); 3] = [
            (&["peer-live"], &["198.18.18.0/24"]),
            (
                &["peer-live", "peer-gone"],
                &["10.20.0.0/16", "198.18.18.0/24"],
            ),
            (&[], &[]),
        ];
        for (live, expected) in cases {
            let routes = collect_active_remote_routes(&[], Some(host), live);
            assert_eq!(routes, expected, "存活对端集合 {live:?} 应只暴露其路由");
            for (peer, network) in [
                ("peer-gone", "10.20.0.0/16"),
                ("peer-live-2", "172.16.0.0/12"),
            ] {
                assert_eq!(
                    routes.iter().any(|route| route == network),
                    live.contains(&peer),
                    "对端 {peer} 的路由应与其存活状态一致"
                );
            }
        }
        let active_access = [r#"{"allowips":{"remote":["198.18.40.0/24"]}}"#];
        assert_eq!(
            collect_active_remote_routes(&active_access, Some(host), &["peer-live"]),
            vec!["198.18.18.0/24", "198.18.40.0/24"],
            "活跃访问行与存活被动对端的网段都应保留"
        );
    }
}
