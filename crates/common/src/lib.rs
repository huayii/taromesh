use serde::{Deserialize, Serialize};

/// 自助注册的账号名规则（保留词校验）。
pub mod account;

/// 轻量多语言（中文/英文）：用户可见文案、CLI 帮助与 API 错误。
pub mod i18n;

/// TLS 基础设施（证书加载 / rustls 配置构造），三端共用。
pub mod tls;

/// Web Server ↔ Signal 内部 API 的共享密钥（/api/v1/internal/* 的鉴权）。
pub mod internal_token;

/// Peer 身份的持有证明（控制面签发 `X-Peer-Signature`，Web Server 校验）。
pub mod peer_auth;

/// 诊断日志按大小滚动 + 时间戳备份 + 保留个数上限（全平台共用）。
pub mod log_rotate;

/// 节点类型：普通节点。
pub const NODE_TYPE_NODE: &str = "node";

/// 节点类型：Server 节点（对外提供发布入口的节点）。
pub const NODE_TYPE_SERVER: &str = "server";

/// 临时 Peer ID 的前缀：客户端首次启动、还没拿到正式 ID 时用它占位注册。
pub const PROVISIONAL_PEER_ID_PREFIX: &str = "tmp-";

/// 该 Peer ID 是否只是占位用的临时 ID。
pub fn is_provisional_peer_id(peer_id: &str) -> bool {
    peer_id.trim().starts_with(PROVISIONAL_PEER_ID_PREFIX)
}

/// 发布服务协议：是否走 Server 的泛域名入口（HTTP/HTTPS/WS/WSS）。
///
/// 这四类协议都由 80/443 的反向代理按 Host 路由到发布方回环端口，不占
/// 公网动态端口、不建防火墙规则、没有入口端口可改。WS/WSS 的握手就是
/// HTTP 升级请求，数据面复用同一条 TCP 双向透传，入口侧无需区分。
pub fn is_web_publish_proto(proto: &str) -> bool {
    matches!(
        proto.trim().to_ascii_lowercase().as_str(),
        "http" | "https" | "ws" | "wss"
    )
}

/// 发布服务协议：是否使用 TLS 泛域名入口（HTTPS/WSS，都落在 443）。
pub fn is_tls_publish_proto(proto: &str) -> bool {
    matches!(proto.trim().to_ascii_lowercase().as_str(), "https" | "wss")
}

/// 语义版本字符串比较（`major.minor.patch[-pre][+build]`）。
pub fn version_compare(a: &str, b: &str) -> std::cmp::Ordering {
    fn split(v: &str) -> (&str, Option<&str>) {
        let v = v.trim();
        let v = v.split('+').next().unwrap_or(v);
        match v.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (v, None),
        }
    }
    fn numeric_segments(core: &str) -> Vec<u64> {
        core.split('.')
            .map(|seg| {
                let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse().unwrap_or(0)
            })
            .collect()
    }

    let (a_core, a_pre) = split(a);
    let (b_core, b_pre) = split(b);
    let a_seg = numeric_segments(a_core);
    let b_seg = numeric_segments(b_core);
    let len = a_seg.len().max(b_seg.len());
    for i in 0..len {
        let x = a_seg.get(i).copied().unwrap_or(0);
        let y = b_seg.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    use std::cmp::Ordering;
    match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => x.cmp(y),
    }
}

/// Server 节点的注册信息（客户端 → 服务端 → 客户端回填）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerNodeInfo {
    /// 对外 IPv4。留空 = 由服务端按注册连接的来源地址回填（公网/NAT 后的
    #[serde(default)]
    pub addr4: String,
    /// 对外 IPv6。留空 = 同上，按来源地址的族回填。
    #[serde(default)]
    pub addr6: String,
    /// 绑定的域名（可空）：域名与地址并存，域名优先用于对外访问。
    #[serde(default)]
    pub domain: String,
    /// 允许的入口端口范围下界（含）。与上界都给出且下界 ≤ 上界时才生效。
    #[serde(default)]
    pub port_range_begin: Option<u16>,
    /// 允许的入口端口范围上界（含）。
    #[serde(default)]
    pub port_range_end: Option<u16>,
}

impl ServerNodeInfo {
    /// 生效的端口范围：两端都给出、下界 ≤ 上界、下界非 0 时才返回。
    pub fn port_range(&self) -> Option<(u16, u16)> {
        match (self.port_range_begin, self.port_range_end) {
            (Some(begin), Some(end)) if begin > 0 && begin <= end => Some((begin, end)),
            _ => None,
        }
    }
}

/// 应用开发商/服务提供商的支持联系方式（随注册回执下发给客户端）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupportContact {
    /// 支持邮箱（可空）。
    #[serde(default)]
    pub email: String,
    /// 支持电话（可空）。
    #[serde(default)]
    pub phone: String,
}

impl SupportContact {
    /// 是否配置了至少一种联系方式。
    pub fn is_empty(&self) -> bool {
        self.email.trim().is_empty() && self.phone.trim().is_empty()
    }
}

/// 应用品牌信息（商业化定制用）：名称、Logo、联系方式与自定义文案。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branding {
    /// 软件名称。
    #[serde(default)]
    pub name: String,
    /// 支持邮箱。
    #[serde(default)]
    pub email: String,
    /// 支持电话。
    #[serde(default)]
    pub phone: String,
    /// 自定义说明文字（About 页展示）。
    #[serde(default)]
    pub text: String,
    /// Logo（PNG，base64，可空）。
    #[serde(default)]
    pub logo_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SignalMessage {
    Register {
        peer_id: String,
        token: Option<String>,
        /// Server 节点注册信息：`None` = 普通节点。
        #[serde(default)]
        server: Option<ServerNodeInfo>,
        /// 客户端设备信息（旧客户端缺省为空，不影响注册）。
        #[serde(default)]
        device: ClientDeviceInfo,
    },
    /// 注册成功的回执：顺带下发当前配置的 STUN 服务器列表，让客户端在
    RegisterSuccess {
        #[serde(default)]
        stuns: Vec<StunServer>,
        /// 该 `peer_id` 已被**其它**连接占用。
        #[serde(default)]
        conflict: bool,
        /// 失败）。有值即代表本次注册未生效，客户端必须提示并终止启动。
        #[serde(default)]
        error: Option<String>,
        /// 拒绝是否可重试：`true` 表示上游（Web Server）暂不可达这类**临时**
        #[serde(default)]
        retriable: bool,
        /// 应用开发商/服务提供商的支持联系方式（服务端下发，客户端在
        #[serde(default)]
        support: Option<SupportContact>,
        /// Server 节点注册成功后回填的最终信息：地址已由服务端按连接来源
        #[serde(default)]
        server: Option<ServerNodeInfo>,
        /// 服务端观察到的本端外网 IP（注册连接的来源地址）。
        #[serde(default)]
        public_ip: String,
    },
    SdpOffer {
        from: String,
        to: String,
        offer: String,
        /// 发送方服务端观察到/自探测到的外网地址，仅用于展示（旧客户端/服务端可缺省）。
        #[serde(default)]
        public_ip: String,
    },
    SdpAnswer {
        from: String,
        to: String,
        answer: String,
        /// 发送方服务端观察到/自探测到的外网地址，仅用于展示（旧客户端/服务端可缺省）。
        #[serde(default)]
        public_ip: String,
    },
    IceCandidate {
        from: String,
        to: String,
        candidate: String,
    },
    /// QUIC 数据面的连接参数通告。
    QuicHello {
        from: String,
        to: String,
        /// 本端 QUIC 监听的 UDP 端口（与 srflx 地址的主机部分组合使用）。
        port: u16,
        /// 自签证书的 SHA-256 指纹，小写十六进制。
        fingerprint: String,
        /// 对端是否支持 **QUIC 独立控制流**（Phase 1）。
        #[serde(default)]
        control: bool,
        /// 对端是否支持 **UDP over QUIC DATAGRAM**（Phase 3）。
        #[serde(default)]
        datagram: bool,
    },
    Error {
        message: String,
    },
    /// 客户端 → Signal：把原本要直连 Web Server 的请求（升级 VIP、身份
    WebRequest {
        /// 关联 id：应答按它回填到客户端的 pending 表。
        request_id: String,
        /// HTTP 方法：`GET` / `POST`。
        method: String,
        /// 相对路径（必须与白名单完全一致），例如 `/api/v1/users/bind`。
        path: String,
        /// 请求体（JSON 文本）；GET 时为空串。
        #[serde(default)]
        body: String,
        /// 附加请求头（如策略拉取所需的 `X-User-Type`）。
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        headers: std::collections::BTreeMap<String, String>,
    },
    /// Signal → 客户端：[`SignalMessage::WebRequest`] 的应答。
    WebResponse {
        request_id: String,
        status: u16,
        body: String,
    },
    /// 管理端 → Signal → 目标 Peer：下发管理命令（拉黑/解拉黑/列出黑名单）。
    PeerCommand {
        /// 关联 id：执行结果按它回填到 Web Server 的 pending 表。
        request_id: String,
        /// 命令名；Peer 侧按白名单解析（fail-closed）：
        command: String,
        /// 命令参数（如黑名单的目标 `peer_id`）；无参数命令为空数组。
        #[serde(default)]
        args: Vec<String>,
    },
    /// 目标 Peer → Signal → 管理端：[`SignalMessage::PeerCommand`] 的执行结果。
    PeerCommandResult {
        request_id: String,
        success: bool,
        result: String,
    },
}

/// 客户端随注册上报的设备信息。全部字段带默认值以兼容旧服务端/旧客户端。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDeviceInfo {
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub os_name: String,
    #[serde(default)]
    pub os_version: String,
    #[serde(default)]
    pub mac_address: String,
}

impl ClientDeviceInfo {
    pub fn is_empty(&self) -> bool {
        self.app_version.trim().is_empty()
            && self.os_name.trim().is_empty()
            && self.os_version.trim().is_empty()
            && self.mac_address.trim().is_empty()
    }
}

/// Resolve the real peer IP for a WebSocket connection.
///
/// Forwarded headers are only trusted when the immediate peer is the local
/// reverse proxy (loopback). A direct public connection cannot spoof its IP.
/// The first valid address in `X-Forwarded-For` wins, then `X-Real-IP`.
pub fn resolve_client_ip(
    peer: std::net::IpAddr,
    forwarded_for: Option<&str>,
    real_ip: Option<&str>,
) -> String {
    let loopback = peer.is_loopback()
        || matches!(peer, std::net::IpAddr::V6(ipv6) if ipv6.to_ipv4_mapped().is_some_and(|ipv4| ipv4.is_loopback()));
    if loopback {
        if let Some(ip) = forwarded_for
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .find_map(|value| value.parse::<std::net::IpAddr>().ok())
        {
            return ip.to_string();
        }
        if let Some(ip) = real_ip
            .map(str::trim)
            .and_then(|value| value.parse::<std::net::IpAddr>().ok())
        {
            return ip.to_string();
        }
    }
    peer.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPolicy {
    pub max_connections: u32,
    pub max_publish_ports: u32,
    pub rate_limit_kbps: Option<u32>,
    pub relays: Vec<RelayServer>,
    /// 全局公共 STUN 服务器列表；老服务端不下发该字段时回退到默认列表。
    #[serde(default = "default_stun_servers")]
    pub stuns: Vec<StunServer>,
}

/// 把用户角色（`System`/`Free`/`VIP`/`Enterprise`/`Admin`）映射为策略接口的
pub fn policy_user_type_for_role(role: &str) -> &'static str {
    match role.trim().to_ascii_lowercase().as_str() {
        "free" => "free_user",
        "vip" | "admin" | "system" => "vip_user",
        "enterprise" => "enterprise_user",
        _ => "no_user",
    }
}

/// 控制面支持的全部套餐类型（策略设置页、Signal 缓存预热共用）。
pub const POLICY_USER_TYPES: [&str; 4] = ["no_user", "free_user", "vip_user", "enterprise_user"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayServer {
    pub url: String,
    pub username: String,
    pub credential: String,
}

/// 单个 STUN 服务器配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StunServer {
    pub url: String, // 例如 "stun:stun.cloudflare.com:3478"
}

/// 自定义中继列表环境变量：格式与 config.ini 的 `relay_servers` 相同。
pub const RELAY_SERVERS_ENV: &str = "TAROMESH_RELAY_SERVERS";

pub const LEGACY_RELAY_SERVERS_ENV: &str = "TAROMESH_TURN_LIST";

/// 解析 `url|username|credential` 形式的中继列表。
pub fn parse_relay_servers(raw: &str) -> Vec<RelayServer> {
    raw.split(|ch| ch == ';' || ch == '\n' || ch == '\r')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let mut parts = entry.split('|');
            let url = parts.next().unwrap_or_default().trim().to_owned();
            let scheme = url.to_ascii_lowercase();
            if !scheme.starts_with("turn:") && !scheme.starts_with("turns:") {
                return None;
            }
            Some(RelayServer {
                url,
                username: parts.next().unwrap_or_default().trim().to_owned(),
                credential: parts.next().unwrap_or_default().trim().to_owned(),
            })
        })
        .collect()
}

/// 读取中继环境变量（新变量优先；新变量没有可用条目时回退旧变量）。
pub fn relay_servers_from_env() -> Vec<RelayServer> {
    for key in [RELAY_SERVERS_ENV, LEGACY_RELAY_SERVERS_ENV] {
        let Ok(raw) = std::env::var(key) else {
            continue;
        };
        let parsed = parse_relay_servers(&raw);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    Vec::new()
}

/// 按给定顺序合并中继列表并去重（同一 URL 只保留最先出现的一条）。
pub fn merge_relay_servers(servers: impl IntoIterator<Item = RelayServer>) -> Vec<RelayServer> {
    let mut seen = std::collections::HashSet::new();
    let mut merged = Vec::new();
    for mut relay in servers {
        relay.url = relay.url.trim().to_owned();
        relay.username = relay.username.trim().to_owned();
        relay.credential = relay.credential.trim().to_owned();
        let scheme = relay.url.to_ascii_lowercase();
        if scheme.is_empty() || (!scheme.starts_with("turn:") && !scheme.starts_with("turns:")) {
            continue;
        }
        let key = scheme;
        if seen.insert(key) {
            merged.push(relay);
        }
    }
    merged
}

/// 计算一次会话最终使用的中继列表。
///
/// - `override_list = Some(...)`：测试/运维逃生口，**完全覆盖** config、
///   环境变量、UserPolicy 与全局默认，避免 relay-only 测试被策略列表
///   带回其它 TURN 服务器（跨服务器权限必然 443）；
/// - `None`：按 config → env → policy → default 的顺序合并去重。
pub fn select_relay_servers(
    configured: impl IntoIterator<Item = RelayServer>,
    override_list: Option<Vec<RelayServer>>,
    env_servers: impl IntoIterator<Item = RelayServer>,
    policy: impl IntoIterator<Item = RelayServer>,
    defaults: impl IntoIterator<Item = RelayServer>,
) -> Vec<RelayServer> {
    if let Some(list) = override_list {
        return merge_relay_servers(list);
    }
    merge_relay_servers(
        configured
            .into_iter()
            .chain(env_servers)
            .chain(policy)
            .chain(defaults),
    )
}

/// 「全局默认」中继列表——**故意为空**。
pub fn default_relay_servers() -> Vec<RelayServer> {
    Vec::new()
}

#[cfg(test)]
mod default_relay_tests {
    use super::*;

    /// 防止再次把固定/内网中继写进默认：两端易选到不同中继服务器导致跨服务器
    #[test]
    fn default_relay_servers_must_be_empty() {
        assert!(
            default_relay_servers().is_empty(),
            "default_relay_servers 不应内置任何固定中继地址（防跨服务器中继失配）"
        );
    }

    fn relay(url: &str) -> RelayServer {
        RelayServer {
            url: url.to_owned(),
            username: "u".to_owned(),
            credential: "p".to_owned(),
        }
    }

    /// 属性测试：只要给了 override，最终列表必须**只**来自 override，
    /// 不能被 config/env/policy/default 重新带回来；且 URL 去重、顺序保持。
    #[test]
    fn property_override_relay_list_is_exclusive() {
        let sources = [
            relay("turn:cfg.example:3478?transport=udp"),
            relay("turn:env.example:3478?transport=udp"),
            relay("turn:policy.example:3478?transport=udp"),
            relay("turn:default.example:3478?transport=udp"),
        ];
        for keep in 1..=4 {
            let overrides: Vec<_> = (1..=keep)
                .map(|index| relay(&format!("turn:override{index}.example:3478?transport=udp")))
                .collect();
            let selected = select_relay_servers(
                sources.to_vec(),
                Some(overrides.clone()),
                sources.to_vec(),
                sources.to_vec(),
                sources.to_vec(),
            );
            assert_eq!(selected, overrides, "override 必须完全覆盖其它来源");
            assert!(
                selected
                    .iter()
                    .all(|relay| relay.url.starts_with("turn:override")),
                "不得混入 config/env/policy/default"
            );
        }
    }

    /// 属性测试：没有 override 时按 config → env → policy → default 合并，
    /// 同一 URL 只保留最先出现的一条。
    #[test]
    fn property_merge_order_without_override() {
        let configured = relay("turn:a.example:3478?transport=udp");
        let env = relay("turn:b.example:3478?transport=udp");
        let policy = vec![
            relay("turn:a.example:3478?transport=udp"),
            relay("turn:c.example:3478?transport=udp"),
        ];
        let defaults = vec![relay("turn:d.example:3478?transport=udp")];
        let selected = select_relay_servers(
            vec![configured.clone()],
            None,
            vec![env.clone()],
            policy,
            defaults,
        );
        let urls: Vec<_> = selected.iter().map(|relay| relay.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "turn:a.example:3478?transport=udp",
                "turn:b.example:3478?transport=udp",
                "turn:c.example:3478?transport=udp",
                "turn:d.example:3478?transport=udp",
            ]
        );
        assert_eq!(selected[0], configured, "config 必须排在最前");
        assert_eq!(selected[1], env, "env 次之");
    }
}

/// 默认全局公用高性能 STUN 服务器列表 (支持 IPv4/IPv6，覆盖国内外)
pub fn default_stun_servers() -> Vec<StunServer> {
    vec![
        StunServer {
            url: "stun:stun.cloudflare.com:3478".to_string(),
        },
        StunServer {
            url: "stun:stun.l.google.com:19302".to_string(),
        },
        StunServer {
            url: "stun:stun.miwifi.com:3478".to_string(),
        },
        StunServer {
            url: "stun:stun.aliyun.com:3478".to_string(),
        },
    ]
}

/// 覆盖全局 STUN 列表的环境变量名：值为逗号分隔的 STUN URL 列表，
pub const STUN_SERVERS_ENV: &str = "TAROMESH_STUN_SERVERS";

/// 读取 `TAROMESH_STUN_SERVERS`（多个逗号分隔）覆盖默认 STUN 列表。
pub fn stun_servers_from_env() -> Vec<StunServer> {
    match std::env::var(STUN_SERVERS_ENV) {
        Ok(value) => stun_servers_from(&value),
        Err(_) => default_stun_servers(),
    }
}

/// 解析逗号分隔的 STUN URL 列表（忽略条目两侧空白与空项）。
pub fn stun_servers_from(value: &str) -> Vec<StunServer> {
    let servers: Vec<StunServer> = value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|url| StunServer {
            url: url.to_owned(),
        })
        .collect();
    if servers.is_empty() {
        default_stun_servers()
    } else {
        servers
    }
}

/// 代理控制命令（通过 DataChannel 传输或建立时携带）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProxyControl {
    /// 请求在对端建立端口映射
    BindRequest {
        session_id: String,
        protocol: ProxyProtocol,
        remote_port: u16, // 期望在对端监听的端口（若冲突对端自动+1）
    },
    /// 端口映射响应
    BindResponse {
        session_id: String,
        success: bool,
        actual_port: u16, // 实际监听的端口
        error_msg: Option<String>,
    },
    /// 数据关闭/断开指示
    CloseSession { session_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyProtocol {
    Tcp,
    Udp,
}

/// UDP 代理数据包封装 Header
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UdpPacketHeader {
    pub session_id: u64,  // 唯一会话 ID (标识一个客户端 UDP 源端口)
    pub target_port: u16, // 目标端口
    pub payload: Vec<u8>, // 实际 UDP 载荷
    /// 被动服务（ToDesk 模式）路由键：访客访问对端被动服务时携带服务 ID，
    #[serde(default)]
    pub service_id: Option<String>,
}

/// Signal Server 向 Web Server 同步的节点状态更新。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerStateEvent {
    pub peer_id: String,
    pub remote_ip: String,
    pub is_online: bool,
    pub connected_at: u64,
    /// 上报该事件的 Signal 节点 id（`TAROMESH_SIGNAL_ID`）。
    #[serde(default)]
    pub signal_id: String,
}

/// Signal → Web Server 的 **全量** Peer 上报（对账快照）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalPeerSync {
    /// 发起上报的 Signal 节点 id；同时写入每条事件的归属字段。
    pub signal_id: String,
    /// 该 Signal 内存中当前全部已注册的 Peer。
    pub peers: Vec<PeerStateEvent>,
}

/// Signal Server 向 Web Server 的接入注册（启动与心跳重注册时发送）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalRegisterRequest {
    /// 节点标识（Signal 侧 `TAROMESH_SIGNAL_ID`）。
    pub signal_id: String,
    /// 该节点对外的策略推送地址 `host:port`（Signal 侧 `TAROMESH_SIGNAL_ADDRESS`）。
    pub address: String,
    /// 该节点 UDP 通知地址 `host:port`（Signal 侧 `TAROMESH_SIGNAL_UDP_PORT`）。
    #[serde(default)]
    pub udp_address: String,
}

/// Web Server → Signal 的策略变更事件：携带落盘后的**完整**策略，
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyUpdatedEvent {
    /// 套餐名：`no_user` / `free_user` / `vip_user` / `enterprise_user`。
    pub user_type: String,
    pub policy: UserPolicy,
}

// ---------- Signal 节点间缓存广播（查询走 HTTP、通知走 UDP） ----------

/// 一个 Signal 节点的对外地址：内部 API（HTTP）与 UDP 通知端口。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalNodeAddr {
    /// 节点标识（`TAROMESH_SIGNAL_ID`）。
    pub id: String,
    /// 内部 API 基地址（如 `https://host:8081`），广播查询走它。
    pub http: String,
    /// UDP 通知地址（`host:udp_port`）；空串表示该节点未开启 UDP。
    #[serde(default)]
    pub udp: String,
}

/// Web Server 对 Signal 注册/心跳的应答：成功标志 + 当前在线节点表。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignalRegisterAck {
    pub success: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub nodes: Vec<SignalNodeAddr>,
}

/// 跨 Signal 缓存查询请求：用本节点未命中的条目向其它节点广播拉取。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheLookupRequest {
    /// 被动服务 id 列表（查 `service:lookup:<id>`）。
    #[serde(default)]
    pub services: Vec<String>,
    /// peer_id 列表（查 `nodeinfo:<peer_id>`）。
    #[serde(default)]
    pub nodes: Vec<String>,
}

/// 一条被动服务路由：托管方 Peer 与其虚拟 IP（可能尚未分配）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceRoute {
    pub peer_id: String,
    #[serde(default)]
    pub virtual_ip: Option<String>,
}

/// 跨 Signal 缓存查询应答：只回命中项（未命中由查询方回源 Web Server）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheLookupResponse {
    /// `service_id -> 路由`。
    #[serde(default)]
    pub services: std::collections::HashMap<String, ServiceRoute>,
    /// `peer_id -> 节点信息片段`（原样 JSON，由命中节点缓存里取出）。
    #[serde(default)]
    pub nodes: std::collections::HashMap<String, serde_json::Value>,
}

/// Web Server → 所有 Signal：按缓存键失效（绑定/服务/套餐/虚拟 IP 变更时）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheInvalidateRequest {
    #[serde(default)]
    pub keys: Vec<String>,
}

/// Signal↔Signal UDP 通知类型（一次性、尽力而为）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignalNotifyKind {
    /// 某个 Peer 上线（含其 home signal）。
    PeerOnline,
    /// 某个 Peer 下线，接收方应清理该 Peer 的相关缓存。
    PeerOffline,
    /// 按缓存键失效。
    CacheInvalidate,
}

/// Signal↔Signal UDP 通知载荷（外层帧再加 magic/version + HMAC 签名）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalNotify {
    /// 发送方节点标识（必须在接收方的节点表内）。
    pub signal_id: String,
    /// 单调递增序号，用于丢弃重复/乱序（按发送方分别记录）。
    pub seq: u64,
    pub kind: SignalNotifyKind,
    /// `PeerOnline`/`PeerOffline` 的 peer_id；其余为空。
    #[serde(default)]
    pub peer_id: String,
    /// `CacheInvalidate` 的缓存键；其余为空。
    #[serde(default)]
    pub keys: Vec<String>,
}

/// 规范缓存键：Signal 本地缓存与 Web Server 失效推送共用同一套派生规则。
pub mod cache_keys {
    pub fn user_me_key(peer_id: &str) -> String {
        format!("user:me:{peer_id}")
    }
    pub fn user_peers_key(peer_id: &str) -> String {
        format!("user:peers:{peer_id}")
    }
    pub fn service_lookup_key(service_id: &str) -> String {
        format!("service:lookup:{service_id}")
    }
    pub fn node_info_key(peer_id: &str) -> String {
        format!("nodeinfo:{peer_id}")
    }
    pub fn virtual_ip_key(peer_id: &str) -> String {
        format!("virtualip:{peer_id}")
    }
    /// 全局单键：可用作发布目标的 Server 节点列表。
    pub const SERVERS_LIST_KEY: &str = "servers:list";

    /// 某个 Peer 的“自有关”缓存键：退出/超时、或它已在别的节点上线时清理。
    pub fn peer_self_keys(peer_id: &str) -> [String; 3] {
        [
            user_me_key(peer_id),
            user_peers_key(peer_id),
            virtual_ip_key(peer_id),
        ]
    }
}

// ---------- 虚拟 IP 网段（分配端 / 回显端共用同一份真源） ----------

/// 虚拟 IPv4 网段的基址：`100.64.0.0`。
pub const VIRTUAL_IP_CGNAT_BASE: u32 = 0x6440_0000;

/// 虚拟 IPv4 网段的前缀长度：`/10`。
pub const VIRTUAL_IP_PREFIX_LEN: u32 = 10;

/// 虚拟 IPv4 网段的地址总数：`2^(32 - VIRTUAL_IP_PREFIX_LEN)`。
pub const VIRTUAL_IP_POOL_SIZE: u32 = 1 << (32 - VIRTUAL_IP_PREFIX_LEN);

/// 32 位无符号地址 → 点分十进制字符串（`0x64400007` → `100.64.0.7`）。
pub fn format_ipv4(address: u32) -> String {
    format!(
        "{}.{}.{}.{}",
        (address >> 24) & 0xff,
        (address >> 16) & 0xff,
        (address >> 8) & 0xff,
        address & 0xff
    )
}

// ---------- 被动服务凭据生成（Web-Server 签发 / 客户端本地回退共用） ----------

/// uuid 字节流上的熵源：按需从 uuid v4（操作系统 CSPRNG）取字节，字节
struct UuidEntropy {
    bytes: [u8; 16],
    cursor: usize,
}

impl UuidEntropy {
    fn new() -> Self {
        Self {
            bytes: *uuid::Uuid::new_v4().as_bytes(),
            cursor: 0,
        }
    }

    fn next_byte(&mut self) -> u8 {
        if self.cursor >= self.bytes.len() {
            self.bytes = *uuid::Uuid::new_v4().as_bytes();
            self.cursor = 0;
        }
        let byte = self.bytes[self.cursor];
        self.cursor += 1;
        byte
    }

    /// 取 4 个字节拼一个 u32（小端）。
    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_byte(),
            self.next_byte(),
            self.next_byte(),
            self.next_byte(),
        ])
    }

    /// `[0, bound)` 上的均匀取值：标准 32 位拒绝采样——丢弃取模偏差
    fn next_index(&mut self, bound: usize) -> usize {
        let bound = u32::try_from(bound).expect("bound 必须适配 u32");
        assert!(bound > 0, "bound 必须为正");
        // `wrapping_neg() % bound` 即 `(2^32 - bound) % bound` = `2^32 % bound`。
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next_u32();
            if value >= threshold {
                return (value % bound) as usize;
            }
        }
    }
}

/// base62 字符集：数字 + 大写字母 + 小写字母。
const BASE62_CHARSET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 生成随机访问密码：**8 位大小写字母 + 数字混合**（base62），拒绝采样
pub fn generate_service_password() -> String {
    let mut entropy = UuidEntropy::new();
    loop {
        let mut chars: Vec<u8> = (0..8)
            .map(|_| BASE62_CHARSET[entropy.next_index(BASE62_CHARSET.len())])
            .collect();
        let has_digit = chars.iter().any(|byte| byte.is_ascii_digit());
        let has_upper = chars.iter().any(|byte| byte.is_ascii_uppercase());
        let has_lower = chars.iter().any(|byte| byte.is_ascii_lowercase());
        if !(has_digit && has_upper && has_lower) {
            continue;
        }
        // Fisher–Yates 洗牌：从右往左，与 `[0, i]` 均匀交换。
        for i in (1..chars.len()).rev() {
            let j = entropy.next_index(i + 1);
            chars.swap(i, j);
        }
        return String::from_utf8(chars).expect("base62 字符集全是 ASCII");
    }
}

/// 9 位纯数字服务 ID 的基数与跨度：`100000000`–`999999999`。
pub const SERVICE_ID_BASE: u64 = 100_000_000;
pub const SERVICE_ID_SPAN: usize = 900_000_000;

/// 生成一个 9 位纯数字的服务 ID 候选（`100000000`–`999999999`）。
pub fn generate_service_id_candidate() -> String {
    let mut entropy = UuidEntropy::new();
    let id = SERVICE_ID_BASE + entropy.next_index(SERVICE_ID_SPAN) as u64;
    id.to_string()
}

/// 判断 `domain` 是否就是 `server_domain`，或落在其下（子域名）。
///
/// 用于 Server 模式发布校验：客户端不能把自定义域名绑到服务器自有域名空间
/// （例如服务器域名 `signal-gm.example.com` 下的 `xxxx.signal-gm.example.com`），避免与
/// 服务器自身的泛域名入口/管理域名混淆。大小写与首尾点不敏感。
pub fn domain_is_same_or_subdomain(domain: &str, server_domain: &str) -> bool {
    let domain = domain.trim().trim_matches('.').to_ascii_lowercase();
    let server_domain = server_domain.trim().trim_matches('.').to_ascii_lowercase();
    if domain.is_empty() || server_domain.is_empty() {
        return false;
    }
    domain == server_domain
        || domain
            .strip_suffix(&server_domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// 归一化用户在发布服务里绑定的自定义域名：转小写、去首尾点，拒绝协议/
/// 端口/路径/通配符/IP 字面量。返回 `None` 表示不是可用的域名。
///
/// 只做语法校验；能否真正访问取决于用户把该域名 CNAME 到服务器泛域名根，
/// HTTPS 证书也由域名持有者自行准备。
pub fn normalize_custom_domain(value: &str) -> Option<String> {
    let domain = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if domain.is_empty() || domain.len() > 253 {
        return None;
    }
    if domain.contains('/')
        || domain.contains(':')
        || domain.contains('\\')
        || domain.contains('*')
        || domain
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    // 必须至少是两级域名，且不是裸 IP。
    if !domain.contains('.') || domain.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    for label in domain.split('.') {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        if label.starts_with('-') || label.ends_with('-') {
            return None;
        }
        if !label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return None;
        }
    }
    Some(domain)
}

#[cfg(test)]
mod publish_proto_tests {
    use super::*;

    /// 四类泛域名协议都判为 Web 发布，其余协议一律不是。
    #[test]
    fn web_publish_proto_covers_http_https_ws_wss() {
        for proto in ["http", "https", "ws", "wss", "WS", "Wss"] {
            assert!(is_web_publish_proto(proto), "{proto} 应走泛域名入口");
        }
        for proto in ["tcp", "udp", "", "smtp", "ftp"] {
            assert!(!is_web_publish_proto(proto), "{proto} 不应走泛域名入口");
        }
    }

    /// 只有 HTTPS/WSS 落在 443 的 TLS 入口，WS 与 HTTP 落在 80。
    #[test]
    fn tls_publish_proto_is_https_and_wss_only() {
        for proto in ["https", "wss", "WSS"] {
            assert!(is_tls_publish_proto(proto), "{proto} 应走 443");
        }
        for proto in ["http", "ws", "tcp", "udp"] {
            assert!(!is_tls_publish_proto(proto), "{proto} 应走 80 或动态端口");
        }
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    use std::collections::HashSet;

    /// 密码恒为 8 位 base62，且必然混合数字/大写/小写三类字符。
    #[test]
    fn service_password_is_8_chars_mixed_alphanumeric() {
        for _ in 0..256 {
            let password = generate_service_password();
            assert_eq!(password.len(), 8, "密码必须是 8 位: {password}");
            assert!(
                password.chars().all(|c| c.is_ascii_alphanumeric()),
                "密码必须是字母数字混合: {password}"
            );
            assert!(
                password.chars().any(|c| c.is_ascii_digit()),
                "缺数字: {password}"
            );
            assert!(
                password.chars().any(|c| c.is_ascii_uppercase()),
                "缺大写字母: {password}"
            );
            assert!(
                password.chars().any(|c| c.is_ascii_lowercase()),
                "缺小写字母: {password}"
            );
        }
    }

    /// 服务 ID 恒为 9 位纯数字（`100000000`–`999999999`），分布覆盖整个
    #[test]
    fn service_id_is_9_digit_numeric() {
        let mut buckets = [0usize; 8];
        let mut unique = HashSet::new();
        for _ in 0..1024 {
            let id = generate_service_id_candidate();
            assert_eq!(id.len(), 9, "ID 必须是 9 位: {id}");
            assert!(
                id.chars().all(|c| c.is_ascii_digit()),
                "ID 必须纯数字: {id}"
            );
            let value: u64 = id.parse().expect("可解析");
            assert!(
                (SERVICE_ID_BASE..SERVICE_ID_BASE + SERVICE_ID_SPAN as u64).contains(&value),
                "ID 越界: {id}"
            );
            let bucket = ((value - SERVICE_ID_BASE) * 8 / SERVICE_ID_SPAN as u64) as usize;
            buckets[bucket.min(7)] += 1;
            unique.insert(id);
        }
        assert_eq!(unique.len(), 1024, "1024 次抽样不应有碰撞");
        // 桶覆盖只用来发现"熵源退化"（例如高位恒为某值），不要求分布严格
        let mean = 1024 / buckets.len();
        let floor = (mean as f64 * 0.7) as usize;
        for (index, count) in buckets.iter().enumerate() {
            assert!(
                *count >= floor,
                "第 {index} 桶只有 {count} 个样本（下界 {floor}），ID 分布严重不均（熵源缺陷）"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 环境变量里的逗号分隔列表：允许空白、跳过空项。
    #[test]
    fn stun_servers_from_parses_comma_separated_urls() {
        assert_eq!(
            stun_servers_from(" stun:a.example:3478 , ,stun:b.example:19302 "),
            vec![
                StunServer {
                    url: "stun:a.example:3478".into()
                },
                StunServer {
                    url: "stun:b.example:19302".into()
                },
            ]
        );
    }

    /// 出厂默认中继/STUN 列表的内容契约。
    #[test]
    fn default_relay_and_stun_servers_have_expected_entries() {
        let relays = default_relay_servers();
        assert!(relays.is_empty(), "出厂不应内置中继地址");

        let stuns = default_stun_servers();
        let urls: Vec<&str> = stuns.iter().map(|server| server.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "stun:stun.cloudflare.com:3478",
                "stun:stun.l.google.com:19302",
                "stun:stun.miwifi.com:3478",
                "stun:stun.aliyun.com:3478",
            ]
        );
    }

    /// 中继合并：配置/环境/策略/默认按顺序拼接，同一 URL 保留最先一条。
    #[test]
    fn relay_servers_merge_in_priority_order_and_dedupe() {
        let parsed = parse_relay_servers(
            "turn:a.example:3478?transport=udp|alice|secret;\n\
             turns:b.example:443?transport=tcp|bob|secret2;\n\
             http://not-turn|carol|secret3",
        );
        assert_eq!(parsed.len(), 2, "非法 scheme 应跳过");
        assert_eq!(parsed[0].username, "alice");
        assert_eq!(parsed[1].credential, "secret2");

        let merged = merge_relay_servers([
            RelayServer {
                url: "turn:a.example:3478?transport=udp".into(),
                username: "config".into(),
                credential: "p1".into(),
            },
            RelayServer {
                url: " TURN:A.EXAMPLE:3478?transport=udp ".into(),
                username: "env".into(),
                credential: "p2".into(),
            },
            RelayServer {
                url: "turns:b.example:443?transport=tcp".into(),
                username: "policy".into(),
                credential: "p3".into(),
            },
        ]);
        assert_eq!(merged.len(), 2, "大小写/空白不同的同一 URL 应去重");
        assert_eq!(merged[0].username, "config", "先出现的来源优先");
        assert_eq!(merged[1].username, "policy");
    }

    /// 虚拟 IP 网段常量：必须正好是 RFC 6598 的 CGNAT 共享地址段
    #[test]
    fn virtual_ip_pool_is_rfc6598_cgnat() {
        assert_eq!(VIRTUAL_IP_PREFIX_LEN, 10, "必须是 /10");
        assert_eq!(VIRTUAL_IP_CGNAT_BASE, 0x6440_0000, "基址必须是 100.64.0.0");
        assert_eq!(VIRTUAL_IP_POOL_SIZE, 4_194_304, "网段容量必须是 2^22");

        let first = VIRTUAL_IP_CGNAT_BASE;
        let last = first + VIRTUAL_IP_POOL_SIZE - 1;
        assert_eq!(format_ipv4(first), "100.64.0.0");
        assert_eq!(format_ipv4(last), "100.127.255.255");

        // 边界不得溢出到网段之外：首尾各偏一都必须仍在 CGNAT 段内。
        assert_eq!(
            format_ipv4(first - 1),
            "100.63.255.255",
            "段前一格不属于本段"
        );
        assert_eq!(format_ipv4(last + 1), "100.128.0.0", "段后一格不属于本段");

        // 格式化只做渲染：逐字节拆分必须与点分十进制一致，且不越界。
        assert_eq!(format_ipv4(0x6440_0007), "100.64.0.7");
        assert_eq!(format_ipv4(0x647f_fffe), "100.127.255.254");
        assert_eq!(format_ipv4(0), "0.0.0.0");
        assert_eq!(format_ipv4(u32::MAX), "255.255.255.255");
    }

    /// 角色 → 套餐映射：大小写/空白宽容，未知角色必须落到最严格档。
    #[test]
    fn role_maps_to_policy_user_type() {
        assert_eq!(policy_user_type_for_role("VIP"), "vip_user");
        assert_eq!(policy_user_type_for_role(" admin "), "vip_user");
        assert_eq!(policy_user_type_for_role("System"), "vip_user");
        assert_eq!(policy_user_type_for_role("Free"), "free_user");
        assert_eq!(policy_user_type_for_role("Enterprise"), "enterprise_user");
        assert_eq!(policy_user_type_for_role(" enterprise "), "enterprise_user");
        assert_eq!(policy_user_type_for_role("root"), "no_user");
        assert_eq!(policy_user_type_for_role(""), "no_user");
    }

    /// 空列表回退内置默认——空配置不能被误读成"关闭 Srflx 探测"。
    #[test]
    fn empty_stun_override_falls_back_to_defaults() {
        assert_eq!(stun_servers_from(""), default_stun_servers());
        assert_eq!(stun_servers_from("  , ,"), default_stun_servers());
        // 未设置环境变量时也走默认列表（有覆盖时至少非空）。
        assert!(!stun_servers_from_env().is_empty());
    }

    /// `RegisterSuccess` 是服务端→客户端的回执：老服务端不带 `stuns` 也能
    #[test]
    fn register_success_tolerates_missing_stuns_field() {
        let message: SignalMessage =
            serde_json::from_str(r#"{"RegisterSuccess":{}}"#).expect("反序列化");
        match message {
            SignalMessage::RegisterSuccess {
                stuns,
                conflict,
                error,
                retriable,
                support,
                server,
                public_ip,
            } => {
                assert!(stuns.is_empty());
                assert!(!conflict);
                assert!(error.is_none(), "缺省没有拒绝原因");
                assert!(!retriable, "缺省按不可重试处理");
                assert!(support.is_none(), "缺省没有支持联系方式");
                assert!(server.is_none(), "缺省不是 Server 节点");
                assert!(public_ip.is_empty(), "缺省没有外网 IP");
            }
            other => panic!("期望 RegisterSuccess，得到 {other:?}"),
        }

        let original = SignalMessage::RegisterSuccess {
            stuns: default_stun_servers(),
            conflict: false,
            error: None,
            retriable: false,
            support: Some(SupportContact {
                email: "support@example.com".into(),
                phone: "+86-400-000-0000".into(),
            }),
            server: None,
            public_ip: "203.0.113.7".to_owned(),
        };
        let json = serde_json::to_string(&original).expect("序列化");
        let roundtripped: SignalMessage = serde_json::from_str(&json).expect("反序列化");
        match roundtripped {
            SignalMessage::RegisterSuccess { stuns, support, .. } => {
                assert_eq!(stuns, default_stun_servers());
                let support = support.expect("支持联系方式应随回执往返");
                assert_eq!(support.email, "support@example.com");
                assert_eq!(support.phone, "+86-400-000-0000");
            }
            other => panic!("期望 RegisterSuccess，得到 {other:?}"),
        }
    }

    /// Server 节点的注册信息是跨进程契约：客户端申报 → 服务端回填（地址
    #[test]
    fn server_node_info_roundtrips_and_defaults_to_node_type() {
        // 老报文：没有 server 字段 → 普通节点。
        let legacy: SignalMessage =
            serde_json::from_str(r#"{"Register":{"peer_id":"p1","token":null}}"#)
                .expect("反序列化");
        match legacy {
            SignalMessage::Register { server, .. } => assert!(server.is_none()),
            other => panic!("期望 Register，得到 {other:?}"),
        }

        let info = ServerNodeInfo {
            addr4: "203.0.113.9".into(),
            addr6: "2001:db8::1".into(),
            domain: "srv.example.com".into(),
            port_range_begin: Some(20000),
            port_range_end: Some(20100),
        };
        let message = SignalMessage::Register {
            peer_id: "p1".into(),
            token: Some("tk".into()),
            server: Some(info.clone()),
            device: ClientDeviceInfo {
                app_version: "0.1.4".into(),
                os_name: "Windows".into(),
                os_version: "10.0.26100".into(),
                mac_address: "AA:BB:CC:DD:EE:FF".into(),
            },
        };
        let json = serde_json::to_string(&message).expect("序列化");
        match serde_json::from_str::<SignalMessage>(&json).expect("反序列化") {
            SignalMessage::Register { server, device, .. } => {
                let server = server.expect("Server 节点信息应完整往返");
                assert_eq!(server, info);
                assert_eq!(server.port_range(), Some((20000, 20100)));
                assert_eq!(device.app_version, "0.1.4");
                assert_eq!(device.mac_address, "AA:BB:CC:DD:EE:FF");
            }
            other => panic!("期望 Register，得到 {other:?}"),
        }
    }

    #[test]
    fn client_ip_headers_only_trusted_from_loopback_proxy() {
        let loopback: std::net::IpAddr = "127.0.0.1".parse().unwrap();
        let remote: std::net::IpAddr = "203.0.113.50".parse().unwrap();
        assert_eq!(
            resolve_client_ip(loopback, Some("198.51.100.7, 127.0.0.1"), None),
            "198.51.100.7"
        );
        assert_eq!(
            resolve_client_ip(loopback, Some("not-an-ip"), Some("198.51.100.8")),
            "198.51.100.8"
        );
        assert_eq!(
            resolve_client_ip(loopback, None, Some("not-an-ip")),
            "127.0.0.1"
        );
        assert_eq!(
            resolve_client_ip(remote, Some("127.0.0.1"), Some("127.0.0.1")),
            "203.0.113.50",
            "直连客户端伪造的转发头必须忽略"
        );
    }

    /// 端口范围只在"两端都给出且首尾不颠倒"时生效：残缺的声明一律按
    #[test]
    fn port_range_is_only_valid_when_both_ends_are_sane() {
        let make = |begin: Option<u16>, end: Option<u16>| ServerNodeInfo {
            port_range_begin: begin,
            port_range_end: end,
            ..ServerNodeInfo::default()
        };
        assert_eq!(
            make(Some(20000), Some(20100)).port_range(),
            Some((20000, 20100))
        );
        assert_eq!(make(Some(20000), None).port_range(), None);
        assert_eq!(make(None, Some(20100)).port_range(), None);
        assert_eq!(
            make(Some(20100), Some(20000)).port_range(),
            None,
            "首尾颠倒无效"
        );
        assert_eq!(make(Some(0), Some(20100)).port_range(), None, "下界 0 无效");
        assert_eq!(make(None, None).port_range(), None);
    }

    /// 注册请求与策略推送事件都是跨进程契约（signal ↔ web-server），
    #[test]
    fn register_request_and_policy_event_roundtrip() {
        let request = SignalRegisterRequest {
            signal_id: "sig-1".into(),
            address: "127.0.0.1:8081".into(),
            udp_address: "127.0.0.1:8081".into(),
        };
        let json = serde_json::to_string(&request).expect("序列化");
        let back: SignalRegisterRequest = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back.signal_id, "sig-1");
        assert_eq!(back.address, "127.0.0.1:8081");
        assert_eq!(back.udp_address, "127.0.0.1:8081");

        let event = PolicyUpdatedEvent {
            user_type: "vip_user".into(),
            policy: UserPolicy {
                max_connections: 42,
                max_publish_ports: 3,
                rate_limit_kbps: None,
                relays: vec![RelayServer {
                    url: "turn:198.18.243.149:3478?transport=udp".into(),
                    username: "taromesh_user".into(),
                    credential: "taromesh_password".into(),
                }],
                stuns: default_stun_servers(),
            },
        };
        let json = serde_json::to_string(&event).expect("序列化");
        let back: PolicyUpdatedEvent = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back.user_type, "vip_user");
        assert_eq!(back.policy.max_connections, 42);
        assert_eq!(back.policy.relays.len(), 1, "中继列表不应在推送中丢失");
        assert_eq!(
            back.policy.stuns,
            default_stun_servers(),
            "STUN 列表不应丢失"
        );
    }

    /// `signal_id` 是归属字段且带 `serde(default)`：老调用方不带它也能
    #[test]
    fn peer_state_event_tolerates_missing_signal_id() {
        let legacy: PeerStateEvent = serde_json::from_str(
            r#"{"peer_id":"peer_a","remote_ip":"10.0.0.1","is_online":true,"connected_at":1700000000}"#,
        )
        .expect("老报文应能反序列化");
        assert_eq!(legacy.signal_id, "", "缺省归属为空串（来源未知）");

        let event = PeerStateEvent {
            peer_id: "peer_a".into(),
            remote_ip: "10.0.0.1".into(),
            is_online: true,
            connected_at: 1_700_000_000,
            signal_id: "sig-1".into(),
        };
        let json = serde_json::to_string(&event).expect("序列化");
        let back: PeerStateEvent = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back.signal_id, "sig-1");
    }

    /// SDP 里的 `public_ip` 是展示用新增字段：老客户端/老服务端缺省时仍可
    /// 正常协商，新客户端序列化后必须原样带回。
    #[test]
    fn sdp_public_ip_is_optional_and_roundtrips() {
        for legacy in [
            r#"{"SdpOffer":{"from":"a","to":"b","offer":"v=0"}}"#,
            r#"{"SdpAnswer":{"from":"a","to":"b","answer":"v=0"}}"#,
        ] {
            match serde_json::from_str::<SignalMessage>(legacy).expect("老 SDP 报文应可解析")
            {
                SignalMessage::SdpOffer { public_ip, .. }
                | SignalMessage::SdpAnswer { public_ip, .. } => {
                    assert!(public_ip.is_empty(), "缺省应回填空串");
                }
                other => panic!("报文类型错误: {other:?}"),
            }
        }
        for message in [
            SignalMessage::SdpOffer {
                from: "a".into(),
                to: "b".into(),
                offer: "v=0".into(),
                public_ip: "203.0.113.9".into(),
            },
            SignalMessage::SdpAnswer {
                from: "a".into(),
                to: "b".into(),
                answer: "v=0".into(),
                public_ip: "203.0.113.9".into(),
            },
        ] {
            let json = serde_json::to_string(&message).expect("序列化");
            match serde_json::from_str::<SignalMessage>(&json).expect("反序列化") {
                SignalMessage::SdpOffer { public_ip, .. }
                | SignalMessage::SdpAnswer { public_ip, .. } => {
                    assert_eq!(public_ip, "203.0.113.9");
                }
                other => panic!("报文类型错误: {other:?}"),
            }
        }
    }

    /// 中转请求/应答与对账快照都是跨进程契约，字段必须完整往返。
    #[test]
    fn web_relay_and_peer_sync_roundtrip() {
        let request = SignalMessage::WebRequest {
            request_id: "req-1".into(),
            method: "POST".into(),
            path: "/api/v1/users/bind".into(),
            body: r#"{"token":"t0"}"#.into(),
            headers: std::collections::BTreeMap::new(),
        };
        let json = serde_json::to_string(&request).expect("序列化");
        assert!(!json.contains("headers"));
        match serde_json::from_str::<SignalMessage>(&json).expect("反序列化") {
            SignalMessage::WebRequest {
                request_id,
                method,
                path,
                body,
                headers,
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(method, "POST");
                assert_eq!(path, "/api/v1/users/bind");
                assert_eq!(body, r#"{"token":"t0"}"#);
                assert!(headers.is_empty());
            }
            other => panic!("期望 WebRequest，得到 {other:?}"),
        }

        // body 缺省也能反序列化（GET 请求不带 body）。
        let no_body: SignalMessage = serde_json::from_str(
            r#"{"WebRequest":{"request_id":"r","method":"GET","path":"/api/v1/policy"}}"#,
        )
        .expect("缺 body 应可反序列化");
        match no_body {
            SignalMessage::WebRequest { body, .. } => assert!(body.is_empty()),
            other => panic!("期望 WebRequest，得到 {other:?}"),
        }

        // 附加头（策略拉取的 X-User-Type）随报文完整往返。
        let mut headers = std::collections::BTreeMap::new();
        headers.insert("X-User-Type".to_owned(), "vip_user".to_owned());
        let with_headers = SignalMessage::WebRequest {
            request_id: "r2".into(),
            method: "GET".into(),
            path: "/api/v1/policy".into(),
            body: String::new(),
            headers,
        };
        match serde_json::from_str::<SignalMessage>(
            &serde_json::to_string(&with_headers).expect("序列化"),
        )
        .expect("反序列化")
        {
            SignalMessage::WebRequest { headers, .. } => {
                assert_eq!(
                    headers.get("X-User-Type").map(String::as_str),
                    Some("vip_user")
                );
            }
            other => panic!("期望 WebRequest，得到 {other:?}"),
        }

        let response = SignalMessage::WebResponse {
            request_id: "req-1".into(),
            status: 200,
            body: r#"{"success":true}"#.into(),
        };
        let json = serde_json::to_string(&response).expect("序列化");
        match serde_json::from_str::<SignalMessage>(&json).expect("反序列化") {
            SignalMessage::WebResponse {
                request_id,
                status,
                body,
            } => {
                assert_eq!(request_id, "req-1");
                assert_eq!(status, 200);
                assert_eq!(body, r#"{"success":true}"#);
            }
            other => panic!("期望 WebResponse，得到 {other:?}"),
        }

        let sync = SignalPeerSync {
            signal_id: "sig-1".into(),
            peers: vec![PeerStateEvent {
                peer_id: "peer_a".into(),
                remote_ip: "10.0.0.1".into(),
                is_online: true,
                connected_at: 1_700_000_000,
                signal_id: String::new(),
            }],
        };
        let json = serde_json::to_string(&sync).expect("序列化");
        let back: SignalPeerSync = serde_json::from_str(&json).expect("反序列化");
        assert_eq!(back.signal_id, "sig-1");
        assert_eq!(back.peers.len(), 1);
    }
}

#[cfg(test)]
mod custom_domain_tests {
    use super::normalize_custom_domain;

    #[test]
    fn normalizes_and_accepts_valid_domains() {
        assert_eq!(
            normalize_custom_domain("  WWW.Example.COM.  ").as_deref(),
            Some("www.example.com")
        );
        assert_eq!(
            normalize_custom_domain("a-b.example.co").as_deref(),
            Some("a-b.example.co")
        );
    }

    #[test]
    fn detects_domains_equal_to_or_under_server_domain() {
        use super::domain_is_same_or_subdomain;

        // 服务器域名本身与任意层级的子域名都算冲突。
        assert!(domain_is_same_or_subdomain(
            "signal-gm.example.com",
            "signal-gm.example.com"
        ));
        assert!(domain_is_same_or_subdomain(
            "xxxx.signal-gm.example.com",
            "signal-gm.example.com"
        ));
        assert!(domain_is_same_or_subdomain(
            "a.b.signal-gm.example.com.",
            "signal-gm.example.com"
        ));
        // 只是字符后缀相同但不是子域名：不能误伤。
        assert!(!domain_is_same_or_subdomain(
            "notsignal-gm.example.com",
            "signal-gm.example.com"
        ));
        assert!(!domain_is_same_or_subdomain(
            "signal-gm.example.com.evil.com",
            "signal-gm.example.com"
        ));
        assert!(!domain_is_same_or_subdomain(
            "www.customer.example",
            "signal-gm.example.com"
        ));
        // 服务器未配置域名时不做限制。
        assert!(!domain_is_same_or_subdomain("www.example.com", ""));
        assert!(!domain_is_same_or_subdomain("", "signal-gm.example.com"));
    }

    #[test]
    fn rejects_scheme_port_path_ip_and_bad_labels() {
        for value in [
            "https://example.com",
            "example.com:8080",
            "example.com/a",
            "*.example.com",
            "198.18.1.1",
            "localhost",
            "-bad.example.com",
            "bad-.example.com",
            "exa mple.com",
            "",
        ] {
            assert!(
                normalize_custom_domain(value).is_none(),
                "必须拒绝: {value}"
            );
        }
    }
}
