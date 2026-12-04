//! 极简 STUN Binding 客户端（RFC 5389），只做公网映射（Srflx）发现。

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

/// RFC 5389 魔术字 cookie；同时是 XOR-MAPPED-ADDRESS 里地址异或的前 4 字节。
pub const MAGIC_COOKIE: u32 = 0x2112_A442;
/// Binding Request 消息类型。
const BINDING_REQUEST: u16 = 0x0001;
/// Binding Success Response 消息类型。
const BINDING_SUCCESS_RESPONSE: u16 = 0x0101;
/// MAPPED-ADDRESS 属性类型（原样地址，XOR 版缺失时的退路）。
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
/// XOR-MAPPED-ADDRESS 属性类型（RFC 5389 首选）。
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
/// STUN 头固定 20 字节：类型(2) + 长度(2) + cookie(4) + 事务 ID(12)。
const HEADER_LEN: usize = 20;
/// STUN URI 里没写端口时的默认端口。
const DEFAULT_STUN_PORT: u16 = 3478;
/// 在途请求的存活时间：超过即丢弃，没人回的事务 ID 不会无限堆积。
const PENDING_TTL: Duration = Duration::from_secs(10);

/// 一次 Binding Request：12 字节事务 ID 用于把响应配对回发起它的 socket。
pub struct BindingRequest {
    pub transaction_id: [u8; 12],
}

impl BindingRequest {
    /// 用随机事务 ID 新建一个请求（UUID v4 的前 12 字节，96 位随机足够
    pub fn new() -> Self {
        let mut transaction_id = [0_u8; 12];
        transaction_id.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..12]);
        Self { transaction_id }
    }

    /// 编码成 20 字节的无属性 Binding Request（RFC 5389 §6）。
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut buf = [0_u8; HEADER_LEN];
        buf[0..2].copy_from_slice(&BINDING_REQUEST.to_be_bytes());
        buf[2..4].copy_from_slice(&0_u16.to_be_bytes()); // 消息长度：无属性
        buf[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
        buf[8..20].copy_from_slice(&self.transaction_id);
        buf
    }
}

impl Default for BindingRequest {
    fn default() -> Self {
        Self::new()
    }
}

/// 解析 STUN URL 为 `(host, port)`。
pub fn parse_stun_url(url: &str) -> Option<(String, u16)> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // 无 scheme 的裸 `host:port` 也接受；`stuns:`（TLS）单独识别后拒绝。
    let rest = if lower.starts_with("stuns:") {
        return None;
    } else if let Some(rest) = lower.strip_prefix("stun:") {
        rest
    } else {
        lower.as_str()
    };

    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (rest, DEFAULT_STUN_PORT),
    };
    // URI 里的 IPv6 字面量带方括号，lookup_host 只认裸地址。
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() || port == 0 {
        return None;
    }
    Some((host.to_owned(), port))
}

/// 解析 Binding Success Response，取 XOR-MAPPED-ADDRESS（缺失时退回
pub fn parse_binding_response(buf: &[u8], expected_txid: &[u8; 12]) -> Option<SocketAddr> {
    if buf.len() < HEADER_LEN {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    if msg_type != BINDING_SUCCESS_RESPONSE {
        return None;
    }
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    if u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) != MAGIC_COOKIE {
        return None;
    }
    if buf.len() < HEADER_LEN + msg_len || &buf[8..20] != expected_txid {
        return None;
    }

    let attrs = &buf[HEADER_LEN..HEADER_LEN + msg_len];
    let mut mapped: Option<SocketAddr> = None;
    let mut offset = 0;
    while offset + 4 <= attrs.len() {
        let attr_type = u16::from_be_bytes([attrs[offset], attrs[offset + 1]]);
        let attr_len = u16::from_be_bytes([attrs[offset + 2], attrs[offset + 3]]) as usize;
        let value_start = offset + 4;
        let value_end = value_start.checked_add(attr_len)?;
        if value_end > attrs.len() {
            return None;
        }
        let value = &attrs[value_start..value_end];
        match attr_type {
            ATTR_XOR_MAPPED_ADDRESS => {
                if let Some(addr) = parse_xor_address(value, expected_txid) {
                    return Some(addr);
                }
            }
            ATTR_MAPPED_ADDRESS if mapped.is_none() => mapped = parse_mapped_address(value),
            _ => {}
        }
        // 属性值按 4 字节边界填充（RFC 5389 §15）。
        offset = value_start + attr_len.div_ceil(4) * 4;
    }
    mapped
}

/// MAPPED-ADDRESS：`[保留(1) | 族(1) | 端口(2) | 地址(4 或 16)]`。
fn parse_mapped_address(value: &[u8]) -> Option<SocketAddr> {
    if value.len() < 8 {
        return None;
    }
    let port = u16::from_be_bytes([value[2], value[3]]);
    match value[1] {
        0x01 => Some(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(value[4], value[5], value[6], value[7])),
            port,
        )),
        0x02 if value.len() >= 20 => {
            let mut octets = [0_u8; 16];
            octets.copy_from_slice(&value[4..20]);
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// XOR-MAPPED-ADDRESS：端口异或 cookie 高 16 位；IPv4 地址异或整个
fn parse_xor_address(value: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if value.len() < 8 {
        return None;
    }
    let port = u16::from_be_bytes([value[2], value[3]]) ^ ((MAGIC_COOKIE >> 16) as u16);
    match value[1] {
        0x01 => {
            let xored = u32::from_be_bytes([value[4], value[5], value[6], value[7]]);
            Some(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::from(xored ^ MAGIC_COOKIE)),
                port,
            ))
        }
        0x02 if value.len() >= 20 => {
            let mut octets = [0_u8; 16];
            octets.copy_from_slice(&value[4..20]);
            let cookie = MAGIC_COOKIE.to_be_bytes();
            for (index, byte) in octets[..4].iter_mut().enumerate() {
                *byte ^= cookie[index];
            }
            for (index, byte) in octets[4..].iter_mut().enumerate() {
                *byte ^= txid[index];
            }
            Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port))
        }
        _ => None,
    }
}

/// 一个在途的 Binding Request。
struct PendingProbe {
    /// 发起这次探测的本地 socket 地址 = Srflx 候选者的 base。
    base: SocketAddr,
    /// 请求发往的服务器地址：响应用于校验来源，避免拿错包注册映射。
    server: SocketAddr,
    sent_at: Instant,
}

/// 在途探测登记表：事务 ID → 发起它的本地 socket 与目标服务器。
#[derive(Default)]
pub struct StunProbe {
    pending: HashMap<[u8; 12], PendingProbe>,
}

impl StunProbe {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个已发出的请求；`server` 是它实际发往的地址。
    pub fn record(
        &mut self,
        transaction_id: [u8; 12],
        server: SocketAddr,
        base: SocketAddr,
        now: Instant,
    ) {
        self.pending.insert(
            transaction_id,
            PendingProbe {
                base,
                server,
                sent_at: now,
            },
        );
    }

    /// 是否已无在途请求（首轮等待可以提前收工）。
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// 把一个入站 UDP 报文喂给登记表。
    pub fn accept(
        &mut self,
        now: Instant,
        from: SocketAddr,
        data: &[u8],
    ) -> Option<(SocketAddr, SocketAddr)> {
        if data.len() < HEADER_LEN {
            return None;
        }
        let transaction_id: [u8; 12] = data[8..20].try_into().ok()?;
        let pending = self.pending.get(&transaction_id)?;
        if pending.server != from || now.duration_since(pending.sent_at) > PENDING_TTL {
            return None;
        }
        let public = parse_binding_response(data, &transaction_id)?;
        let pending = self.pending.remove(&transaction_id)?;
        Some((pending.base, public))
    }

    /// 清掉超时的在途请求，防止无人应答的事务 ID 无限堆积。
    pub fn gc(&mut self, now: Instant) {
        self.pending
            .retain(|_, pending| now.duration_since(pending.sent_at) <= PENDING_TTL);
    }
}

/// 一次性公网 IP 探测：用独立 UDP socket 向 STUN 服务器发 Binding Request。
pub async fn discover_public_ip(servers: &[common::StunServer]) -> Option<SocketAddr> {
    let mut ipv6_fallback: Option<SocketAddr> = None;
    for server in servers {
        let Some((host, port)) = parse_stun_url(&server.url) else {
            continue;
        };
        let Ok(targets) = tokio::net::lookup_host((host.as_str(), port)).await else {
            continue;
        };
        for target in targets {
            let bind = if target.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            };
            let Ok(socket) = tokio::net::UdpSocket::bind(bind).await else {
                continue;
            };
            if socket.connect(target).await.is_err() {
                continue;
            }
            let request = BindingRequest::new();
            if socket.send(&request.encode()).await.is_err() {
                continue;
            }
            let mut buffer = [0_u8; 512];
            let received =
                tokio::time::timeout(Duration::from_secs(2), socket.recv(&mut buffer)).await;
            let Ok(Ok(len)) = received else {
                continue;
            };
            let Some(mapped) = parse_binding_response(&buffer[..len], &request.transaction_id)
            else {
                continue;
            };
            if mapped.ip().is_loopback() {
                continue;
            }
            // 首页优先展示 IPv4（更易读）；只有 IPv6 出口时再回退到 v6。
            if mapped.is_ipv4() {
                return Some(mapped);
            }
            if ipv6_fallback.is_none() {
                ipv6_fallback = Some(mapped);
            }
        }
    }
    ipv6_fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    const TXID: [u8; 12] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];

    /// 组一个带给定属性的 Binding Success Response。
    fn success_response(txid: [u8; 12], attributes: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body: Vec<u8> = Vec::new();
        for (attr_type, value) in attributes {
            body.extend_from_slice(&attr_type.to_be_bytes());
            body.extend_from_slice(&(value.len() as u16).to_be_bytes());
            body.extend_from_slice(value);
            // 按 4 字节对齐填充。
            let padding = (4 - value.len() % 4) % 4;
            body.extend(std::iter::repeat(0_u8).take(padding));
        }
        let mut buf = Vec::new();
        buf.extend_from_slice(&BINDING_SUCCESS_RESPONSE.to_be_bytes());
        buf.extend_from_slice(&(body.len() as u16).to_be_bytes());
        buf.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        buf.extend_from_slice(&txid);
        buf.extend_from_slice(&body);
        buf
    }

    /// 构造 XOR-MAPPED-ADDRESS 属性值（含 8 字节头）。
    fn xor_mapped_value(addr: SocketAddr) -> Vec<u8> {
        let mut value = vec![0_u8, 0_u8];
        match addr {
            SocketAddr::V4(v4) => {
                value[1] = 0x01;
                let port = v4.port() ^ ((MAGIC_COOKIE >> 16) as u16);
                value.extend_from_slice(&port.to_be_bytes());
                let ip = u32::from_be_bytes(v4.ip().octets()) ^ MAGIC_COOKIE;
                value.extend_from_slice(&ip.to_be_bytes());
            }
            SocketAddr::V6(v6) => {
                value[1] = 0x02;
                let port = v6.port() ^ ((MAGIC_COOKIE >> 16) as u16);
                value.extend_from_slice(&port.to_be_bytes());
                let mut octets = v6.ip().octets();
                let cookie = MAGIC_COOKIE.to_be_bytes();
                for (index, byte) in octets[..4].iter_mut().enumerate() {
                    *byte ^= cookie[index];
                }
                for (index, byte) in octets[4..].iter_mut().enumerate() {
                    *byte ^= TXID[index];
                }
                value.extend_from_slice(&octets);
            }
        }
        value
    }

    /// RFC 5389 §6：20 字节头、类型 0x0001、长度 0、cookie、事务 ID。
    #[test]
    fn binding_request_encodes_rfc5389_header() {
        let request = BindingRequest {
            transaction_id: TXID,
        };
        let encoded = request.encode();
        assert_eq!(encoded.len(), 20);
        assert_eq!(
            &encoded[0..2],
            &[0x00, 0x01],
            "消息类型应为 Binding Request"
        );
        assert_eq!(&encoded[2..4], &[0x00, 0x00], "无属性时长度为 0");
        assert_eq!(
            u32::from_be_bytes([encoded[4], encoded[5], encoded[6], encoded[7]]),
            MAGIC_COOKIE
        );
        assert_eq!(&encoded[8..20], &TXID);
        // 每次新建的事务 ID 都不同，否则同源端口上的并发探测无法配对。
        assert_ne!(
            BindingRequest::new().transaction_id,
            BindingRequest::new().transaction_id
        );
    }

    #[test]
    fn parses_xor_mapped_address_ipv4() {
        let expected: SocketAddr = "203.0.113.7:54321".parse().unwrap();
        let response = success_response(
            TXID,
            &[(ATTR_XOR_MAPPED_ADDRESS, xor_mapped_value(expected))],
        );
        assert_eq!(parse_binding_response(&response, &TXID), Some(expected));
        // 报文里出现的应是异或后的端口/地址，而非明文的 203.0.113.7。
        assert!(!response.windows(4).any(|window| window == [203, 0, 113, 7]));
    }

    #[test]
    fn parses_xor_mapped_address_ipv6() {
        let expected: SocketAddr = "[2001:db8::abcd]:3478".parse().unwrap();
        let response = success_response(
            TXID,
            &[(ATTR_XOR_MAPPED_ADDRESS, xor_mapped_value(expected))],
        );
        assert_eq!(parse_binding_response(&response, &TXID), Some(expected));
    }

    /// XOR 版缺失时退回 MAPPED-ADDRESS（部分服务器只回这个）。
    #[test]
    fn falls_back_to_plain_mapped_address() {
        let value = vec![
            0_u8, 0x01, 0xd9, 0x01, 198, 51, 100, 9, // 198.51.100.9:55553
        ];
        let response = success_response(TXID, &[(ATTR_MAPPED_ADDRESS, value)]);
        assert_eq!(
            parse_binding_response(&response, &TXID),
            Some("198.51.100.9:55553".parse().unwrap())
        );
    }

    /// 事务 ID 对不上 / 不是成功响应 / 报文过短，都必须拒绝。
    #[test]
    fn rejects_mismatched_or_malformed_responses() {
        let public: SocketAddr = "203.0.113.7:54321".parse().unwrap();
        let response =
            success_response(TXID, &[(ATTR_XOR_MAPPED_ADDRESS, xor_mapped_value(public))]);

        assert_eq!(parse_binding_response(&response, &[99; 12]), None);
        assert_eq!(parse_binding_response(&response[..10], &TXID), None);
        // Binding Request（请求而非响应）不能被当成映射结果。
        assert_eq!(
            parse_binding_response(
                &BindingRequest {
                    transaction_id: TXID,
                }
                .encode(),
                &TXID
            ),
            None
        );
        // 声明长度超过实际报文长度的畸形包。
        let mut truncated = response.clone();
        truncated[2..4].copy_from_slice(&900u16.to_be_bytes());
        assert_eq!(parse_binding_response(&truncated, &TXID), None);
    }

    #[test]
    fn parses_stun_urls() {
        assert_eq!(
            parse_stun_url("stun:stun.cloudflare.com:3478"),
            Some(("stun.cloudflare.com".into(), 3478))
        );
        // 裸 host:port 与裸 host（默认 3478）也接受。
        assert_eq!(
            parse_stun_url("example.com:19302"),
            Some(("example.com".into(), 19302))
        );
        assert_eq!(
            parse_stun_url("Example.COM"),
            Some(("example.com".into(), 3478))
        );
        // IPv6 字面量的方括号要剥掉才能解析。
        assert_eq!(
            parse_stun_url("stun:[2001:db8::1]:3478"),
            Some(("2001:db8::1".into(), 3478))
        );
        // TLS 传输、空串、坏端口一律不支持，跳过而不是panic。
        assert_eq!(parse_stun_url("stuns:example.com:443"), None);
        assert_eq!(parse_stun_url(""), None);
        assert_eq!(parse_stun_url("stun:example.com:notaport"), None);
        assert_eq!(parse_stun_url("stun::3478"), None);
    }

    /// 发出的请求要能凭 (事务 ID, 来源服务器) 配对回发起它的本地 socket。
    #[test]
    fn probe_pairs_response_to_its_base_socket() {
        let mut probe = StunProbe::new();
        assert!(probe.is_empty());

        let now = Instant::now();
        let server: SocketAddr = "198.51.100.1:3478".parse().unwrap();
        let other_server: SocketAddr = "198.51.100.2:3478".parse().unwrap();
        let base: SocketAddr = "192.0.2.10:50010".parse().unwrap();
        let public: SocketAddr = "203.0.113.7:54321".parse().unwrap();
        probe.record(TXID, server, base, now);
        assert!(!probe.is_empty());

        let response =
            success_response(TXID, &[(ATTR_XOR_MAPPED_ADDRESS, xor_mapped_value(public))]);
        // 来源不是请求发往的服务器：不认。
        assert_eq!(probe.accept(now, other_server, &response), None);
        // 事务 ID 没登记过：不认。
        assert_eq!(
            probe.accept(now, server, b"not stun at all not stun at all"),
            None
        );
        // 正常命中：返回 (base, public)，并从表里摘除。
        assert_eq!(probe.accept(now, server, &response), Some((base, public)));
        assert!(probe.is_empty());
        assert_eq!(probe.accept(now, server, &response), None);
    }

    /// 超过 TTL 的在途请求被 gc 清掉，不再接受迟到响应。
    #[test]
    fn expired_probes_are_garbage_collected() {
        let mut probe = StunProbe::new();
        let sent_at = Instant::now();
        probe.record(
            TXID,
            "198.51.100.1:3478".parse().unwrap(),
            "192.0.2.10:50010".parse().unwrap(),
            sent_at,
        );
        let later = sent_at + PENDING_TTL + Duration::from_secs(1);

        let public: SocketAddr = "203.0.113.7:54321".parse().unwrap();
        let response =
            success_response(TXID, &[(ATTR_XOR_MAPPED_ADDRESS, xor_mapped_value(public))]);
        assert_eq!(
            probe.accept(later, "198.51.100.1:3478".parse().unwrap(), &response),
            None,
            "过期请求的迟到响应不能注册"
        );

        probe.gc(later);
        assert!(probe.is_empty(), "gc 应清掉过期条目");
    }
}
