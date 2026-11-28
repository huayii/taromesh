//! `_wireguard` 服务的 `exinfo` 模型（阶段三）。

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::keys::{KeyError, KeyPair, KeyPairStorage};

/// 系统内置的 WireGuard 服务名。
pub const WIREGUARD_SERVICE_NAME: &str = "_wireguard";

/// `_wireguard` 服务的 `exinfo` 载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardExInfo {
    /// 虚拟 IP（CIDR 形态，如 `100.64.0.7/10`）。
    pub virtual_ip: String,
    /// 公钥（base64）——**发给对端**的那一半。
    pub public_key: String,
    /// 私钥（base64）——仅本地持久化，绝不外发。
    #[serde(default)]
    pub private_key: String,
    /// 被动方向每个对端的"允许 IP 网段"覆盖值：`peer_id → CIDR 列表`。
    #[serde(default, rename = "_peer_allowips")]
    pub peer_allowips: BTreeMap<String, Vec<String>>,
    /// 推送给**主动加入本机**的对端的默认允许网段（CIDR 列表）。
    #[serde(default, rename = "pushRoutes")]
    pub push_routes: Vec<String>,
}

impl WireGuardExInfo {
    /// 组装载荷。
    pub fn new(virtual_ip: &str, keys: &KeyPair) -> Self {
        Self {
            virtual_ip: virtual_ip.to_owned(),
            public_key: keys.public_key_base64(),
            private_key: keys.private_key_base64(),
            peer_allowips: BTreeMap::new(),
            push_routes: Vec::new(),
        }
    }

    /// 设置推送的默认允许网段（已校验/规范化后的 CIDR 列表）。
    pub fn set_push_routes(&mut self, routes: Vec<String>) {
        self.push_routes = routes;
    }

    /// 序列化成 `exinfo` 字符串。
    pub fn to_exinfo(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// 从 `exinfo` 字符串解析。
    pub fn from_exinfo(exinfo: &str) -> anyhow::Result<Self> {
        let parsed: Self = serde_json::from_str(exinfo)
            .with_context(|| format!("_wireguard 的 exinfo 不是合法 JSON: {exinfo}"))?;
        Ok(parsed)
    }

    /// 取出虚拟 IP 的裸地址部分（去掉 `/len`）。
    pub fn virtual_ip_addr(&self) -> anyhow::Result<std::net::Ipv4Addr> {
        let bare = self
            .virtual_ip
            .split('/')
            .next()
            .unwrap_or(&self.virtual_ip);
        Ok(bare
            .parse::<std::net::Ipv4Addr>()
            .with_context(|| format!("虚拟 IP 非法: {}", self.virtual_ip))?)
    }

    /// 取某对端的允许网段覆盖值；没有覆盖时返回 `None`。
    pub fn peer_allowips(&self, peer_id: &str) -> Option<&Vec<String>> {
        self.peer_allowips.get(peer_id)
    }

    /// 设置/清除某对端的允许网段覆盖值（空列表 = 清除）。
    pub fn set_peer_allowips(&mut self, peer_id: &str, allowips: Vec<String>) {
        if allowips.is_empty() {
            self.peer_allowips.remove(peer_id);
        } else {
            self.peer_allowips.insert(peer_id.to_owned(), allowips);
        }
    }

    /// 取出 CIDR 前缀长度；缺省按虚拟网段的 `/10` 处理。
    pub fn virtual_ip_prefix_len(&self) -> u32 {
        self.virtual_ip
            .split_once('/')
            .and_then(|(_, len)| len.parse::<u32>().ok())
            .unwrap_or(common::VIRTUAL_IP_PREFIX_LEN)
    }

    /// 还原密钥对。
    pub fn key_pair(&self) -> anyhow::Result<KeyPair> {
        if self.private_key.trim().is_empty() {
            anyhow::bail!("_wireguard 的 exinfo 缺少私钥，无法恢复 WireGuard 身份");
        }
        let storage = KeyPairStorage {
            public_key: self.public_key.clone(),
            private_key: self.private_key.clone(),
        };
        Ok(KeyPair::from_storage(&storage).map_err(KeyError::from)?)
    }
}

/// 判断一条被动服务是否是系统内置的组网服务。
pub fn is_wireguard_service(name: &str) -> bool {
    name.trim() == WIREGUARD_SERVICE_NAME
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WireGuardExInfo {
        let keys = KeyPair::generate();
        WireGuardExInfo::new("100.64.7.23/10", &keys)
    }

    #[test]
    fn exinfo_round_trip_keeps_identity() {
        let original = sample();
        let restored = WireGuardExInfo::from_exinfo(&original.to_exinfo()).expect("往返应一致");
        assert_eq!(restored, original);
        assert_eq!(
            restored
                .key_pair()
                .expect("应能还原密钥")
                .public_key_base64(),
            original.public_key
        );
    }

    /// `pushRoutes` 以用户要求的驼峰字段落盘；旧数据没有该字段时按空列表
    #[test]
    fn push_routes_round_trip_and_legacy_default() {
        let mut info = sample();
        info.set_push_routes(vec!["198.18.10.0/24".into(), "198.18.11.0/24".into()]);
        let json = info.to_exinfo();
        assert!(
            json.contains("\"pushRoutes\""),
            "字段名必须是 pushRoutes: {json}"
        );
        let restored = WireGuardExInfo::from_exinfo(&json).expect("往返");
        assert_eq!(restored.push_routes, info.push_routes);

        let legacy = WireGuardExInfo::from_exinfo(
            r#"{"virtual_ip":"100.64.7.23/10","public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa="}"#,
        )
        .expect("旧数据应可解析");
        assert!(legacy.push_routes.is_empty(), "缺省不推送任何网段");
    }

    #[test]
    fn virtual_ip_helpers_split_cidr() {
        let info = sample();
        assert_eq!(
            info.virtual_ip_addr().expect("应可解析"),
            "100.64.7.23".parse::<std::net::Ipv4Addr>().unwrap()
        );
        assert_eq!(info.virtual_ip_prefix_len(), 10);
    }

    #[test]
    fn missing_prefix_falls_back_to_pool_default() {
        let mut info = sample();
        info.virtual_ip = "100.64.7.23".into();
        assert_eq!(info.virtual_ip_prefix_len(), common::VIRTUAL_IP_PREFIX_LEN);
        assert!(info.virtual_ip_addr().is_ok());
    }

    #[test]
    fn missing_private_key_is_an_error_not_a_regen() {
        let mut info = sample();
        info.private_key = String::new();
        let error = info.key_pair().expect_err("缺私钥必须报错");
        assert!(format!("{error:#}").contains("缺少私钥"));
    }

    #[test]
    fn mismatched_keypair_is_rejected() {
        let mut info = sample();
        info.public_key = KeyPair::generate().public_key_base64();
        assert!(info.key_pair().is_err(), "公私钥不匹配必须拒绝");
    }

    #[test]
    fn garbage_exinfo_is_reported() {
        assert!(WireGuardExInfo::from_exinfo("not json").is_err());
        assert!(WireGuardExInfo::from_exinfo("{}").is_err(), "缺字段应报错");
    }

    #[test]
    fn service_name_matching_is_exact() {
        assert!(is_wireguard_service("_wireguard"));
        assert!(is_wireguard_service("  _wireguard  "), "首尾空白应容忍");
        assert!(!is_wireguard_service("_wireguard2"));
        assert!(!is_wireguard_service("wireguard"));
        assert!(!is_wireguard_service(""));
    }
}
