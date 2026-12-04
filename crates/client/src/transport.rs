//! 每个本地网卡地址对应的 UDP socket 绑定与收发驱动。

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use anyhow::{Context, Result};
use common::RelayServer;
use tokio::{net::UdpSocket, sync::mpsc};
use tracing::warn;

use crate::turn::resolve_relay_host;

/// 一个本地网卡地址对应的 UDP socket。
pub struct LocalSocket {
    /// 接收任务持有克隆，发送侧持有本体；tokio 的 UDP 收发都是 `&self`。
    pub socket: Arc<UdpSocket>,
    /// 实际绑定地址：IP 来自枚举结果，端口由系统分配。
    pub local: SocketAddr,
}

/// 单个网卡 socket 收到的报文，附带它落地的本机地址。
pub struct UdpInbound {
    /// 报文实际到达的本机地址（= 接收它的 socket 的 `local_addr`），原样
    pub destination: SocketAddr,
    pub from: SocketAddr,
    pub data: Vec<u8>,
}

/// 为每个本地地址各绑定一个 socket，并让它们全部复用同一个端口。
pub async fn bind_local_sockets(ips: &[IpAddr]) -> Result<Vec<LocalSocket>> {
    let mut bound: Vec<LocalSocket> = Vec::new();
    let mut shared_port: Option<u16> = None;

    for ip in ips {
        let addr = SocketAddr::new(*ip, shared_port.unwrap_or(0));
        match UdpSocket::bind(addr).await {
            Ok(socket) => {
                tune_send_buffer(&socket);
                let local = socket.local_addr()?;
                if shared_port.is_none() {
                    shared_port = Some(local.port());
                }
                bound.push(LocalSocket {
                    socket: Arc::new(socket),
                    local,
                });
            }
            Err(error) => warn!(%ip, %error, "无法绑定该网卡地址，跳过"),
        }
    }

    if bound.is_empty() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let socket = UdpSocket::bind(addr)
            .await
            .context("连回环地址都无法绑定")?;
        tune_send_buffer(&socket);
        let local = socket.local_addr()?;
        warn!(%local, "所有枚举到的网卡地址均绑定失败，改用回环地址");
        bound.push(LocalSocket {
            socket: Arc::new(socket),
            local,
        });
    }
    Ok(bound)
}

/// 诊断开关：按 `TAROMESH_UDP_SNDBUF`（字节）显式设置 UDP 发送缓冲。
fn tune_send_buffer(socket: &UdpSocket) {
    let Ok(raw) = std::env::var("TAROMESH_UDP_SNDBUF") else {
        return;
    };
    let Ok(size) = raw.trim().parse::<usize>() else {
        warn!(value = %raw, "TAROMESH_UDP_SNDBUF 不是合法字节数，忽略");
        return;
    };
    let sock = socket2::SockRef::from(socket);
    match sock.set_send_buffer_size(size) {
        Ok(()) => tracing::info!(size, "已设置 UDP 发送缓冲大小（TAROMESH_UDP_SNDBUF）"),
        Err(error) => warn!(size, %error, "设置 UDP 发送缓冲大小失败，沿用系统默认"),
    }
}

/// 持续读取单个 socket，把报文连同 `destination` 送进主循环。
pub async fn recv_udp(
    socket: Arc<UdpSocket>,
    destination: SocketAddr,
    tx: mpsc::Sender<UdpInbound>,
) {
    let mut buf = vec![0_u8; 2048];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((len, from)) => {
                let packet = UdpInbound {
                    destination,
                    from,
                    data: buf[..len].to_vec(),
                };
                if tx.send(packet).await.is_err() {
                    // 主循环已退出，收工。
                    return;
                }
            }
            // 与发送同理：ICMP 错误会以 WSAECONNRESET 的形式从 recv_from
            Err(error) => {
                warn!(%error, %destination, "UDP 接收失败，稍后重试");
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    }
}

/// 为出站报文挑选应当发出的本地 socket。
pub fn pick_local_socket<'a>(
    sockets: &'a [LocalSocket],
    source: SocketAddr,
) -> Option<&'a LocalSocket> {
    sockets
        .iter()
        .find(|entry| entry.local == source)
        .or_else(|| sockets.iter().find(|entry| entry.local.ip() == source.ip()))
}

/// 对 `dest` 做一次 UDP connect（只查询路由、不发送报文），
pub fn route_source(dest: SocketAddr) -> Option<Ipv4Addr> {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect(dest).ok()?;
    match probe.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// 是否是可以注册为 ICE Host 候选者的本机地址。
pub fn is_usable_candidate_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified() && !v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            // IPv6 链路本地是 fe80::/10。
            let link_local = v6.segments()[0] & 0xffc0 == 0xfe80;
            !v6.is_loopback() && !link_local && !v6.is_unspecified() && !v6.is_multicast()
        }
    }
}

/// 判断网卡是否是虚拟/隧道网卡，**不应作为 ICE Host 候选者**。
pub fn is_virtual_interface_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("vmware")
        || name.contains("virtualbox")
        || name.contains("vethernet")
        || name.contains("hyper-v")
        || name.contains("tap-windows")
        || name.contains("tailscale")
        || name.contains("zerotier")
        || name.contains("taromeshwg")
        || name.starts_with("veth")
        || name.starts_with("docker")
        || name.starts_with("br-")
        || name.starts_with("virbr")
}

/// 枚举系统中所有可用于通告的本机地址（IPv4 与 IPv6 都保留）。
pub fn get_all_local_ips() -> Vec<IpAddr> {
    match if_addrs::get_if_addrs() {
        Ok(interfaces) => {
            let mut ips: Vec<IpAddr> = interfaces
                .into_iter()
                .filter(|interface| !is_virtual_interface_name(&interface.name))
                .map(|interface| interface.addr.ip())
                .filter(|ip| is_usable_candidate_ip(ip))
                .collect();
            // 同一块网卡可能重复出现，且枚举顺序本身不稳定；排序去重后才
            ips.sort();
            ips.dedup();
            ips
        }
        Err(error) => {
            warn!(%error, "枚举网卡地址失败");
            Vec::new()
        }
    }
}

/// 计算最终要注册为 ICE Host 候选者的本机地址列表。
pub fn local_candidate_ips(relays: &[RelayServer]) -> Result<Vec<IpAddr>> {
    let override_ip = std::env::var("TAROMESH_LOCAL_IP").ok();
    local_candidate_ips_from(relays, override_ip.as_deref())
}

/// [`local_candidate_ips`] 的纯函数部分，让测试注入 override 而不必改动
pub fn local_candidate_ips_from(
    relays: &[RelayServer],
    override_ip: Option<&str>,
) -> Result<Vec<IpAddr>> {
    if let Some(ip) = override_ip {
        let ip: IpAddr = ip
            .parse()
            .context("TAROMESH_LOCAL_IP 必须是有效的 IP 地址")?;
        return Ok(vec![ip]);
    }

    let mut ips = get_all_local_ips();
    if ips.is_empty() {
        warn!("未枚举到可用网卡地址，使用 127.0.0.1（仅适用于单机测试）");
        return Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    }

    let mut probes: Vec<SocketAddr> = relays.iter().filter_map(resolve_relay_host).collect();
    probes.push("1.1.1.1:80".parse().context("内置的公网探测地址无效")?);

    // 名次越小越靠前；同一块网卡被多个目的地选中时只保留最好名次。
    let mut route_rank: std::collections::HashMap<Ipv4Addr, usize> =
        std::collections::HashMap::new();
    for (rank, dest) in probes.into_iter().enumerate() {
        if let Some(ip) = route_source(dest) {
            route_rank.entry(ip).or_insert(rank);
        }
    }

    ips.sort_by_key(|ip| match ip {
        IpAddr::V4(v4) => match route_rank.get(v4) {
            Some(&rank) => (false, rank, false),
            None => (true, usize::MAX, false),
        },
        // 中继选路探测只覆盖 IPv4，IPv6 统一排在所有 IPv4 之后。
        IpAddr::V6(_) => (true, usize::MAX, true),
    });
    Ok(ips)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    /// `TAROMESH_LOCAL_IP` 显式指定时**只**使用该地址——跨网卡、离线环境的
    #[test]
    fn local_candidate_ips_honours_explicit_override() -> Result<()> {
        assert_eq!(
            local_candidate_ips_from(&[], Some("10.20.30.40"))?,
            vec![IpAddr::V4(Ipv4Addr::new(10, 20, 30, 40))]
        );
        assert_eq!(
            local_candidate_ips_from(&[], Some("2001:db8::1"))?,
            vec!["2001:db8::1".parse::<IpAddr>()?]
        );
        // 拼写错误必须报错，而不是静默回落到某个网卡。
        assert!(local_candidate_ips_from(&[], Some("not-an-ip")).is_err());
        Ok(())
    }

    /// UDP connect 对回环一定成功且给出回环源地址——用于验证选路探测本身。
    #[test]
    fn route_source_reports_the_path_source_address() {
        let loopback: SocketAddr = "127.0.0.1:9".parse().unwrap();
        assert_eq!(route_source(loopback), Some(Ipv4Addr::LOCALHOST));
    }

    /// 不解析的中继 URL 应被跳过，而不是让整条链路失败。
    #[test]
    fn local_candidate_ips_skips_unparsable_relay_urls() -> Result<()> {
        let broken = RelayServer {
            url: "http://not-a-turn-url".into(),
            username: "u".into(),
            credential: "p".into(),
        };
        let ips = local_candidate_ips_from(&[broken], None)?;
        assert!(!ips.is_empty(), "中继 URL 全坏也要给出候选者");
        assert!(
            ips.iter().all(|ip| !ip.is_unspecified()),
            "不能返回 0.0.0.0"
        );
        Ok(())
    }

    /// 没有 override、也没有中继时，也要给出至少一个可用地址。
    #[test]
    fn local_candidate_ips_always_yields_a_usable_address() -> Result<()> {
        let ips = local_candidate_ips_from(&[], None)?;
        assert!(!ips.is_empty(), "必须至少有一个候选者地址");
        assert!(
            ips.iter().all(|ip| !ip.is_unspecified()),
            "不能返回 0.0.0.0"
        );
        Ok(())
    }

    /// 回环、链路本地、未指定、组播地址都不能通告：对端根本连不上，
    #[test]
    fn virtual_interfaces_are_excluded_from_ice_candidates() {
        for name in [
            "VMware Network Adapter VMnet1",
            "vEthernet (Default Switch)",
            "VirtualBox Host-Only Network",
            "TAP-Windows Adapter V9",
            "taromeshwg",
            "docker0",
            "veth1234",
            "virbr0",
            "Tailscale",
            "ZeroTier One",
        ] {
            assert!(is_virtual_interface_name(name), "{name} 应排除");
        }
        for name in ["WLAN", "以太网", "eth0", "enp3s0", "Wi-Fi"] {
            assert!(!is_virtual_interface_name(name), "{name} 不应排除");
        }
    }

    #[test]
    fn is_usable_candidate_ip_filters_unusable_addresses() {
        for raw in [
            "127.0.0.1",
            "::1",
            "169.254.10.10",
            "fe80::1",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!is_usable_candidate_ip(&ip), "{ip} 不应被通告");
        }
        for raw in ["198.18.1.5", "10.0.0.1", "2001:db8::1", "fd00::1"] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_usable_candidate_ip(&ip), "{ip} 应当可以通告");
        }
    }

    /// 枚举结果必须全部可通告、且无重复——重复会让两个 socket 抢同一个
    #[test]
    fn get_all_local_ips_returns_only_usable_unique_addresses() {
        let ips = get_all_local_ips();
        for ip in &ips {
            assert!(is_usable_candidate_ip(ip), "枚举结果含不可通告地址 {ip}");
        }
        let mut sorted = ips.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ips.len(), "枚举结果含重复地址");
    }

    /// IPv6 排在所有 IPv4 之后（中继选路探测只覆盖 IPv4）。
    #[test]
    fn local_candidate_ips_orders_ipv4_before_ipv6() -> Result<()> {
        let ips = local_candidate_ips_from(&[], None)?;
        let first_v6 = ips.iter().position(|ip| ip.is_ipv6());
        let last_v4 = ips.iter().rposition(|ip| ip.is_ipv4());
        if let (Some(first_v6), Some(last_v4)) = (first_v6, last_v4) {
            assert!(first_v6 > last_v4, "IPv6 不应排在 IPv4 之前: {ips:?}");
        }
        Ok(())
    }
}
