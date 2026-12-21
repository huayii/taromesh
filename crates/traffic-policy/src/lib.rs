//! 流量规则的纯计算结果。
//!
//! 这里不读时钟、不访问磁盘，也不执行限速。调用方告诉它「谁、往哪个方向、哪些
//! 额度已经用完」，它给出该连接此刻必须同时满足的全部约束。多个规则只叠加
//! 约束：速率取最小，额度各自列出，禁止动作取并集，因此输入顺序不影响结果。

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    str::FromStr,
};

use serde::{Deserialize, Serialize};

pub type RuleId = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub selector: Selector,
    #[serde(default)]
    pub direction: Direction,
    /// 不论额度是否用完都生效的速率上限。
    #[serde(default)]
    pub base_rate_kbps: Option<u32>,
    #[serde(default)]
    pub daily_quota: Option<Quota>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    pub bytes: u64,
    pub exceeded: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Throttle { kbps: u32 },
    BlockNewFlows,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Upload,
    Download,
    #[default]
    Both,
}

impl Direction {
    fn covers(self, actual: Direction) -> bool {
        self == Direction::Both || self == actual
    }
}

/// 一条规则命中的对象。同类条件之间是「或」，不同类条件之间是「且」；
/// 空列表表示不限制这一类。未知域名为空时只有显式不限域名的规则才能命中。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selector {
    #[serde(default)]
    pub peers: Vec<String>,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub domains: Vec<DomainPattern>,
    #[serde(default)]
    pub destination_ips: Vec<IpNet>,
    #[serde(default)]
    pub vip: Option<bool>,
}

impl Selector {
    pub fn matches(&self, subject: &Subject) -> bool {
        fn one_of<T: PartialEq>(wanted: &[T], actual: &T) -> bool {
            wanted.is_empty() || wanted.contains(actual)
        }

        one_of(&self.peers, &subject.peer_id)
            && one_of(&self.services, &subject.service_id)
            && (self.domains.is_empty()
                || subject
                    .domains
                    .iter()
                    .any(|domain| self.domains.iter().any(|p| p.matches(domain))))
            && (self.destination_ips.is_empty()
                || subject
                    .destination_ip
                    .is_some_and(|ip| self.destination_ips.iter().any(|net| net.contains(ip))))
            && self.vip.map_or(true, |vip| vip == subject.vip)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainPattern {
    Exact(String),
    /// `*.example.com`：匹配子域名，不匹配 `example.com` 本身。
    SubdomainOf(String),
}

impl DomainPattern {
    pub fn matches(&self, domain: &str) -> bool {
        let domain = normalize_domain(domain);
        match self {
            Self::Exact(expected) => normalize_domain(expected) == domain,
            Self::SubdomainOf(parent) => {
                let parent = normalize_domain(parent);
                domain.len() > parent.len()
                    && domain.ends_with(&parent)
                    && domain.as_bytes()[domain.len() - parent.len() - 1] == b'.'
            }
        }
    }
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_end_matches('.').to_ascii_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub peer_id: String,
    pub service_id: String,
    /// 这条发布实际绑定的全部域名；连接没有 Host 信息时按绑定集合匹配。
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub destination_ip: Option<IpAddr>,
    #[serde(default)]
    pub vip: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    network: IpAddr,
    prefix: u8,
}

impl IpNet {
    pub fn new(addr: IpAddr, prefix: u8) -> Result<Self, ParseIpNetError> {
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err(ParseIpNetError);
        }
        Ok(Self {
            network: mask(addr, prefix),
            prefix,
        })
    }

    pub fn contains(self, addr: IpAddr) -> bool {
        match (self.network, addr) {
            (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => {
                mask(addr, self.prefix) == self.network
            }
            _ => false,
        }
    }
}

fn mask(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(addr) => {
            let bits = u32::from(addr);
            let keep = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            IpAddr::V4(Ipv4Addr::from(bits & keep))
        }
        IpAddr::V6(addr) => {
            let bits = u128::from(addr);
            let keep = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            IpAddr::V6(Ipv6Addr::from(bits & keep))
        }
    }
}

impl FromStr for IpNet {
    type Err = ParseIpNetError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (addr, prefix) = value.split_once('/').ok_or(ParseIpNetError)?;
        let prefix = prefix.parse().map_err(|_| ParseIpNetError)?;
        Self::new(addr.parse().map_err(|_| ParseIpNetError)?, prefix)
    }
}

impl fmt::Display for IpNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

impl Serialize for IpNet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for IpNet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as Deserialize>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseIpNetError;

impl fmt::Display for ParseIpNetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid IP network")
    }
}

impl std::error::Error for ParseIpNetError {}

/// 一个共用 ID 的规则集合。同一 ID 的重复定义如果内容不同就无法判断该用哪条，
/// 所以直接拒绝；内容相同则合并为一条，重复提交不会改变结果。
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    rules: BTreeMap<RuleId, Rule>,
}

impl RuleSet {
    pub fn new(rules: impl IntoIterator<Item = Rule>) -> Result<Self, RuleSetError> {
        let mut ordered = BTreeMap::new();
        for rule in rules {
            if rule.base_rate_kbps == Some(0)
                || matches!(
                    rule.daily_quota,
                    Some(Quota {
                        exceeded: Action::Throttle { kbps: 0 },
                        ..
                    })
                )
            {
                return Err(RuleSetError::ZeroRate(rule.id));
            }
            match ordered.get(&rule.id) {
                Some(existing) if *existing != rule => {
                    return Err(RuleSetError::Conflict(rule.id));
                }
                Some(_) => {}
                None => {
                    ordered.insert(rule.id.clone(), rule);
                }
            }
        }
        Ok(Self { rules: ordered })
    }

    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.rules.values()
    }

    /// `triggered` 是运行时判定已经用完额度的规则 ID。额度是否用完要读流量
    /// 计数和时钟，这里只接收结论，不在匹配时重新判断。
    pub fn compile(
        &self,
        subject: &Subject,
        direction: Direction,
        triggered: &BTreeSet<RuleId>,
    ) -> Effective {
        let mut effective = Effective::default();
        for rule in self.rules.values() {
            if !rule.enabled || !rule.direction.covers(direction) || !rule.selector.matches(subject)
            {
                continue;
            }
            if let Some(kbps) = rule.base_rate_kbps {
                effective.cap_rate(rule.id.clone(), kbps);
            }
            if let Some(quota) = &rule.daily_quota {
                effective.quotas.push(QuotaCharge {
                    rule_id: rule.id.clone(),
                    bytes: quota.bytes,
                });
                if triggered.contains(&rule.id) {
                    match quota.exceeded {
                        Action::Throttle { kbps } => {
                            effective.cap_rate(rule.id.clone(), kbps);
                        }
                        Action::BlockNewFlows => {
                            effective.block_new_flows = true;
                            effective
                                .contributions
                                .push(Contribution::BlockNewFlows(rule.id.clone()));
                        }
                    }
                }
            }
        }
        effective
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleSetError {
    Conflict(RuleId),
    ZeroRate(RuleId),
}

impl fmt::Display for RuleSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(id) => write!(f, "rule {id} has conflicting definitions"),
            Self::ZeroRate(id) => write!(f, "rule {id} uses a zero rate; disable it instead"),
        }
    }
}

impl std::error::Error for RuleSetError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaCharge {
    pub rule_id: RuleId,
    pub bytes: u64,
}

/// 调用方应让这批字节同时扣减这里列出的每条额度。额度属于规则本身，命中多少
/// 条就扣多少条；限速则已经合并成一个值。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effective {
    pub rate_kbps: Option<u32>,
    pub block_new_flows: bool,
    pub quotas: Vec<QuotaCharge>,
    /// 每个生效的上限/动作为什么出现，供界面解释结果。
    pub contributions: Vec<Contribution>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contribution {
    Rate { rule_id: RuleId, kbps: u32 },
    BlockNewFlows(RuleId),
}

impl Effective {
    fn cap_rate(&mut self, rule_id: RuleId, kbps: u32) {
        self.rate_kbps = Some(self.rate_kbps.map_or(kbps, |current| current.min(kbps)));
        self.contributions
            .push(Contribution::Rate { rule_id, kbps });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subject() -> Subject {
        Subject {
            peer_id: "peer-a".into(),
            service_id: "web".into(),
            domains: vec!["Api.Example.com.".into()],
            destination_ip: Some("10.1.2.3".parse().unwrap()),
            vip: false,
        }
    }

    fn rule(id: &str, kbps: Option<u32>, quota: Option<Quota>) -> Rule {
        Rule {
            id: id.into(),
            enabled: true,
            selector: Selector::default(),
            direction: Direction::Both,
            base_rate_kbps: kbps,
            daily_quota: quota,
        }
    }

    fn set(rules: Vec<Rule>) -> RuleSet {
        RuleSet::new(rules).unwrap()
    }

    #[test]
    fn limits_take_the_smallest_rate_and_keep_every_quota_separate() {
        let rules = set(vec![
            rule("fast", Some(10_000), None),
            rule("capped", Some(2_000), None),
            rule(
                "daily",
                None,
                Some(Quota {
                    bytes: 10,
                    exceeded: Action::Throttle { kbps: 1_000 },
                }),
            ),
        ]);
        let effective = rules.compile(&subject(), Direction::Upload, &BTreeSet::new());
        assert_eq!(effective.rate_kbps, Some(2_000));
        assert_eq!(effective.quotas.len(), 1);
        assert_eq!(effective.quotas[0].bytes, 10);
    }

    #[test]
    fn compile_does_not_depend_on_rule_order_or_repetition() {
        let a = rule("a", Some(2_000), None);
        let b = rule("b", Some(1_000), None);
        let quota = rule(
            "q",
            Some(5_000),
            Some(Quota {
                bytes: 10,
                exceeded: Action::Throttle { kbps: 500 },
            }),
        );
        let triggered = BTreeSet::from(["q".to_owned()]);
        let expected = set(vec![a.clone(), b.clone(), quota.clone()]).compile(
            &subject(),
            Direction::Download,
            &triggered,
        );
        for rules in [
            vec![quota.clone(), b.clone(), a.clone()],
            vec![b.clone(), a.clone(), b.clone(), quota.clone()],
            vec![a.clone(), quota.clone(), a.clone(), b.clone()],
        ] {
            assert_eq!(
                set(rules).compile(&subject(), Direction::Download, &triggered),
                expected
            );
        }
        assert_eq!(expected.rate_kbps, Some(500));
    }

    #[test]
    fn same_id_with_a_different_definition_is_rejected_not_resolved_by_order() {
        let a = rule("x", Some(1), None);
        let b = rule("x", Some(2), None);
        assert!(RuleSet::new([a.clone(), b]).is_err());
        assert_eq!(RuleSet::new([a.clone(), a]).unwrap().rules().count(), 1);
    }

    #[test]
    fn quota_action_only_applies_while_exhausted_and_blocks_combine() {
        let mut block = rule(
            "block",
            Some(9_000),
            Some(Quota {
                bytes: 1,
                exceeded: Action::BlockNewFlows,
            }),
        );
        block.direction = Direction::Upload;
        let rules = set(vec![block]);
        let fresh = rules.compile(&subject(), Direction::Upload, &BTreeSet::new());
        assert!(!fresh.block_new_flows);
        assert_eq!(fresh.rate_kbps, Some(9_000));

        let exhausted = rules.compile(
            &subject(),
            Direction::Upload,
            &BTreeSet::from(["block".to_owned()]),
        );
        assert!(exhausted.block_new_flows);
        // 反方向既不计这条额度，也不受它影响。
        let other = rules.compile(
            &subject(),
            Direction::Download,
            &BTreeSet::from(["block".to_owned()]),
        );
        assert!(other.quotas.is_empty());
        assert!(!other.block_new_flows);
    }

    #[test]
    fn selectors_are_and_across_kinds_or_within_one_kind() {
        let mut selector = Selector {
            peers: vec!["peer-a".into(), "peer-b".into()],
            services: vec!["web".into()],
            domains: vec![DomainPattern::SubdomainOf("example.com".into())],
            destination_ips: vec!["10.1.0.0/16".parse().unwrap()],
            vip: Some(false),
        };
        let mut r = rule("r", Some(1), None);
        r.selector = selector.clone();
        let rules = set(vec![r.clone()]);
        assert!(rules
            .compile(&subject(), Direction::Both, &BTreeSet::new())
            .rate_kbps
            .is_some());

        selector.vip = Some(true);
        r.selector = selector.clone();
        assert!(set(vec![r.clone()])
            .compile(&subject(), Direction::Both, &BTreeSet::new())
            .rate_kbps
            .is_none());

        selector.vip = Some(false);
        selector.destination_ips = vec!["10.2.0.0/16".parse().unwrap()];
        r.selector = selector;
        assert!(set(vec![r])
            .compile(&subject(), Direction::Both, &BTreeSet::new())
            .rate_kbps
            .is_none());
    }

    #[test]
    fn wildcard_domains_do_not_match_the_apex_or_a_suffix_without_a_dot() {
        let wildcard = DomainPattern::SubdomainOf("Example.COM".into());
        assert!(wildcard.matches("api.example.com."));
        assert!(!wildcard.matches("example.com"));
        assert!(!wildcard.matches("badexample.com"));
        assert!(DomainPattern::Exact("api.example.com".into()).matches("API.example.com"));
    }

    #[test]
    fn ip_networks_match_only_the_same_family_and_within_the_prefix() {
        let v4: IpNet = "10.1.0.0/16".parse().unwrap();
        assert!(v4.contains("10.1.255.255".parse().unwrap()));
        assert!(!v4.contains("10.2.0.0".parse().unwrap()));
        assert!(!v4.contains("::ffff:10.1.0.1".parse().unwrap()));
        assert!(IpNet::new("10.1.2.3".parse().unwrap(), 32)
            .unwrap()
            .contains("10.1.2.3".parse().unwrap()));
        assert!("10.1.0.0/33".parse::<IpNet>().is_err());
        assert!(IpNet::from_str("10.1.0.0").is_err());
    }

    #[test]
    fn disabled_rules_contribute_nothing() {
        let mut r = rule("off", Some(1), None);
        r.enabled = false;
        let effective = set(vec![r]).compile(&subject(), Direction::Both, &BTreeSet::new());
        assert_eq!(effective, Effective::default());
    }

    #[test]
    fn zero_rates_are_rejected_so_unlimited_is_expressed_by_absence() {
        assert!(RuleSet::new([rule("zero", Some(0), None)]).is_err());
        let quota = Quota {
            bytes: 1,
            exceeded: Action::Throttle { kbps: 0 },
        };
        assert!(RuleSet::new([rule("zero-quota", None, Some(quota))]).is_err());
    }

    #[test]
    fn ip_networks_use_cidr_text_in_json() {
        let mut r = rule("net", Some(100), None);
        r.selector.destination_ips = vec!["198.18.1.0/24".parse().unwrap()];
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains(r#""198.18.1.0/24""#));
        let back: Rule = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
    }
}
