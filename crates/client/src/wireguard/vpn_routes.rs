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
    let mut candidates: Vec<String> = Vec::new();
    for exinfo in access_exinfos {
        let Ok(value) = serde_json::from_str::<Value>(exinfo) else {
            continue;
        };
        let Some(items) = value
            .pointer("/allowips/remote")
            .and_then(Value::as_array)
        else {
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
                for networks in peers.values() {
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
            r#"{"allowips":{"self":["192.168.10.0/24"],"remote":["192.168.18.0/24"]}}"#,
            r#"{"allowips":{"remote":["10.20.0.0/16","192.168.18.0/24"]}}"#,
        ];
        let host = r#"{
            "virtual_ip":"100.64.0.2/10",
            "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "pushRoutes":["172.16.0.0/12"],
            "_peer_allowips":{"peer-a":["192.168.18.0/24","172.16.0.0/12"]}
        }"#;
        assert_eq!(
            collect_remote_routes(&access, Some(host)),
            vec!["10.20.0.0/16", "172.16.0.0/12", "192.168.18.0/24"],
            "主动接入的 remote、被动对端的 _peer_allowips 都要汇总，且去重排序"
        );
    }

    #[test]
    fn ignores_push_routes_self_networks_and_invalid_entries() {
        let access = [r#"{
            "allowips":{"self":["192.168.10.0/24"],"remote":["bad-cidr","192.168.18.0/24"]}
        }"#];
        let host = r#"{
            "virtual_ip":"100.64.0.2/10",
            "public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "pushRoutes":["172.16.0.0/12"]
        }"#;
        assert_eq!(
            collect_remote_routes(&access, Some(host)),
            vec!["192.168.18.0/24"],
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
}
