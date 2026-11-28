//! 组网路由配置：`allowips` 的解析与应用（阶段四）。

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// `allowips` 解析失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowIpsError {
    /// 某一项不是合法的 CIDR 或 IP。
    InvalidEntry { field: &'static str, value: String },
    /// 字段结构不对（例如 `allowips` 不是对象）。
    Shape(String),
}

impl std::fmt::Display for AllowIpsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AllowIpsError::InvalidEntry { field, value } => {
                write!(f, "allowips.{field} 里的 {value} 不是合法的 IPv4 CIDR")
            }
            AllowIpsError::Shape(detail) => write!(f, "allowips 结构不合法: {detail}"),
        }
    }
}

impl std::error::Error for AllowIpsError {}

/// 解析后的 `allowips`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowIps {
    /// 本端路由：走隧道的本地网段。
    #[serde(default)]
    pub self_networks: Vec<String>,
    /// 对端 Peer 的 AllowedIPs：交给对端投递的网段。
    #[serde(default)]
    pub remote_networks: Vec<String>,
}

impl AllowIps {
    /// 解析 `exinfo` 里的 `allowips` 段。
    pub fn parse(value: &serde_json::Value) -> Result<Self, AllowIpsError> {
        let Some(node) = value.get("allowips") else {
            return Ok(Self::default());
        };
        let node = node
            .as_object()
            .ok_or_else(|| AllowIpsError::Shape("allowips 必须是对象".into()))?;
        Ok(Self {
            self_networks: parse_list(node.get("self"), "self")?,
            remote_networks: parse_list(node.get("remote"), "remote")?,
        })
    }

    /// 从 `exinfo` 字符串解析；空串/非 JSON 视为"无配置"。
    pub fn from_exinfo(exinfo: &str) -> Result<Self, AllowIpsError> {
        if exinfo.trim().is_empty() {
            return Ok(Self::default());
        }
        let value: serde_json::Value = serde_json::from_str(exinfo)
            .map_err(|error| AllowIpsError::Shape(format!("exinfo 不是合法 JSON: {error}")))?;
        Self::parse(&value)
    }

    /// 序列化成 `exinfo` 里的 `allowips` 段。
    pub fn to_exinfo(&self) -> String {
        let payload = serde_json::json!({
            "allowips": {
                "self": self.self_networks,
                "remote": self.remote_networks,
            }
        });
        payload.to_string()
    }

    /// 本端路由（CIDR 字符串），供 TUN/路由配置使用。
    pub fn self_routes(&self) -> Vec<String> {
        self.self_networks.clone()
    }

    /// 对端 Peer 的 AllowedIPs，供 WireGuard Peer 配置使用。
    pub fn remote_allowed_ips(&self) -> Vec<String> {
        self.remote_networks.clone()
    }

    /// 合并另一份配置（同一字段按并集去重）。
    pub fn merge(&mut self, other: &AllowIps) {
        for entry in &other.self_networks {
            if !self.self_networks.contains(entry) {
                self.self_networks.push(entry.clone());
            }
        }
        for entry in &other.remote_networks {
            if !self.remote_networks.contains(entry) {
                self.remote_networks.push(entry.clone());
            }
        }
        self.self_networks.sort();
        self.remote_networks.sort();
    }
}

/// 校验并归一化用户输入的网段列表（GUI「允许 IP 网段」用）。
pub fn normalize_networks(items: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let normalized = normalize_cidr(item, "allowips")
            .map_err(|error| format!("网段「{}」不合法：{error}", item.trim()))?;
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Ok(out)
}

/// 两个 CIDR 是否重叠（含完全相同/包含关系）。
pub fn networks_overlap(left: &str, right: &str) -> bool {
    let parse = |value: &str| -> Option<(u32, u8)> {
        let (addr, len) = value.trim().split_once('/')?;
        let addr: Ipv4Addr = addr.parse().ok()?;
        let len: u8 = len.parse().ok()?;
        (len <= 32).then(|| (u32::from(addr), len))
    };
    let (Some((left_addr, left_len)), Some((right_addr, right_len))) = (parse(left), parse(right))
    else {
        return true;
    };
    let range = |addr: u32, len: u8| -> (u32, u32) {
        let mask = if len == 0 {
            0
        } else {
            u32::MAX << (32 - u32::from(len))
        };
        let start = addr & mask;
        (start, start | !mask)
    };
    let (left_start, left_end) = range(left_addr, left_len);
    let (right_start, right_end) = range(right_addr, right_len);
    left_start <= right_end && right_start <= left_end
}

/// 在一组"别的对端的网段"里找第一个与新列表冲突的项。
pub fn find_conflict(networks: &[String], others: &[String]) -> Option<(String, String)> {
    for network in networks {
        for other in others {
            if networks_overlap(network, other) {
                return Some((network.clone(), other.clone()));
            }
        }
    }
    None
}

/// 解析一段网段列表；缺字段 = 空列表。
fn parse_list(
    node: Option<&serde_json::Value>,
    field: &'static str,
) -> Result<Vec<String>, AllowIpsError> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    let Some(items) = node.as_array() else {
        return Err(AllowIpsError::Shape(format!("{field} 必须是数组")));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str() else {
            return Err(AllowIpsError::Shape(format!("{field} 的元素必须是字符串")));
        };
        out.push(normalize_cidr(text, field)?);
    }
    Ok(out)
}

/// 归一化成 `addr/len`；裸 IP 补 /32，并校验确实是 IPv4。
fn normalize_cidr(text: &str, field: &'static str) -> Result<String, AllowIpsError> {
    let trimmed = text.trim();
    let invalid = || AllowIpsError::InvalidEntry {
        field,
        value: trimmed.to_owned(),
    };
    match trimmed.split_once('/') {
        Some((addr, len)) => {
            let addr: Ipv4Addr = addr.parse().map_err(|_| invalid())?;
            let len: u8 = len.parse().map_err(|_| invalid())?;
            if len > 32 {
                return Err(invalid());
            }
            Ok(format!("{addr}/{len}"))
        }
        None => {
            let addr: Ipv4Addr = trimmed.parse().map_err(|_| invalid())?;
            Ok(format!("{addr}/32"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_example() {
        let raw = r#"{"allowips":{"self":["198.18.10.0/24","198.18.11.0/24"],
                          "remote":["198.18.20.0/24","198.18.21.0/24"]}}"#;
        let parsed = AllowIps::from_exinfo(raw).expect("应可解析");
        assert_eq!(
            parsed.self_networks,
            vec!["198.18.10.0/24", "198.18.11.0/24"]
        );
        assert_eq!(
            parsed.remote_networks,
            vec!["198.18.20.0/24", "198.18.21.0/24"]
        );
    }

    #[test]
    fn bare_ip_becomes_host_route() {
        let parsed =
            AllowIps::from_exinfo(r#"{"allowips":{"self":["10.0.0.5"]}}"#).expect("应可解析");
        assert_eq!(parsed.self_networks, vec!["10.0.0.5/32"]);
    }

    #[test]
    fn missing_or_empty_fields_are_tolerated() {
        assert!(AllowIps::from_exinfo("")
            .expect("空 exinfo")
            .self_networks
            .is_empty());
        assert!(AllowIps::from_exinfo("{}")
            .expect("无 allowips")
            .self_networks
            .is_empty());
        let empty = AllowIps::from_exinfo(r#"{"allowips":{}}"#).expect("空对象应合法");
        assert!(empty.self_networks.is_empty() && empty.remote_networks.is_empty());
    }

    #[test]
    fn self_and_remote_stay_separate() {
        // 方向性是核心语义：写反了会让包发去错误的一侧。
        let parsed = AllowIps::from_exinfo(
            r#"{"allowips":{"self":["10.0.0.0/8"],"remote":["198.18.0.0/16"]}}"#,
        )
        .expect("应可解析");
        assert_eq!(parsed.self_routes(), vec!["10.0.0.0/8"]);
        assert_eq!(parsed.remote_allowed_ips(), vec!["198.18.0.0/16"]);
    }

    #[test]
    fn invalid_entries_are_rejected_with_context() {
        for bad in [
            r#"{"allowips":{"self":["not-a-cidr"]}}"#,
            r#"{"allowips":{"remote":["198.18.1.0/33"]}}"#,
            r#"{"allowips":{"self":["::1/128"]}}"#,
            r#"{"allowips":{"self":[123]}}"#,
            r#"{"allowips":{"self":"10.0.0.0/8"}}"#,
            r#"{"allowips":"nope"}"#,
        ] {
            assert!(
                AllowIps::from_exinfo(bad).is_err(),
                "{bad} 应被拒绝：写错的网段会让隧道静默不通"
            );
        }
    }

    #[test]
    fn malformed_json_is_reported_not_panicked() {
        assert!(AllowIps::from_exinfo("{not json").is_err());
    }

    #[test]
    fn exinfo_round_trip_preserves_both_directions() {
        let original = AllowIps {
            self_networks: vec!["10.0.0.0/8".into()],
            remote_networks: vec!["198.18.5.0/24".into()],
        };
        let parsed = AllowIps::from_exinfo(&original.to_exinfo()).expect("往返应一致");
        assert_eq!(parsed, original);
    }

    #[test]
    fn user_networks_are_normalized_and_conflicts_detected() {
        let normalized = normalize_networks(&[
            "198.18.10.0/24".into(),
            " 198.18.10.0/24 ".into(),
            "10.0.0.5".into(),
        ])
        .expect("合法网段");
        assert_eq!(normalized, vec!["198.18.10.0/24", "10.0.0.5/32"]);
        assert!(normalize_networks(&["198.18.10.0/33".into()]).is_err());

        assert!(networks_overlap("198.18.10.0/24", "198.18.10.128/25"));
        assert!(networks_overlap("10.0.0.0/8", "10.1.2.3/32"));
        assert!(!networks_overlap("198.18.10.0/24", "198.18.11.0/24"));
        assert_eq!(
            find_conflict(
                &["198.18.10.0/24".into()],
                &["198.18.11.0/24".into(), "198.18.10.0/25".into()]
            ),
            Some(("198.18.10.0/24".into(), "198.18.10.0/25".into()))
        );
        assert!(find_conflict(&["198.18.10.0/24".into()], &["198.18.11.0/24".into()]).is_none());
    }

    #[test]
    fn merge_is_union_and_order_independent() {
        let mut left = AllowIps {
            self_networks: vec!["10.0.0.0/8".into()],
            remote_networks: vec![],
        };
        let right = AllowIps {
            self_networks: vec!["198.18.0.0/16".into(), "10.0.0.0/8".into()],
            remote_networks: vec!["172.16.0.0/12".into()],
        };
        left.merge(&right);
        assert_eq!(left.self_networks, vec!["10.0.0.0/8", "198.18.0.0/16"]);
        assert_eq!(left.remote_networks, vec!["172.16.0.0/12"]);

        // 反过来合并结果应一致（顺序无关）。
        let mut other = right.clone();
        other.merge(&AllowIps {
            self_networks: vec!["10.0.0.0/8".into()],
            remote_networks: vec![],
        });
        assert_eq!(other.self_networks, left.self_networks);
    }
}
