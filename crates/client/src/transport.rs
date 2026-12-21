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

/// 对 `dest` 做一次 UDP connect（只查询路由、不发送报文），返回该路径的源地址。
///
/// 同时支持 IPv4 / IPv6：对端只有公网 IPv6 时，必须用 `[::]:0` 探测才能拿到
/// 本端对应的 IPv6 源地址（否则 IPv6 候选会在按对端收敛网卡时被全部丢掉）。
pub fn route_source(dest: SocketAddr) -> Option<IpAddr> {
    let bind = match dest {
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let probe = std::net::UdpSocket::bind(bind).ok()?;
    probe.connect(dest).ok()?;
    match probe.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(IpAddr::V4(ip)),
        IpAddr::V6(ip) if !ip.is_unspecified() => Some(IpAddr::V6(ip)),
        _ => None,
    }
}

/// 从 SDP 文本里解析对端 **host** 候选的 IP（供按对端子网过滤本端网卡）。
///
/// 候选行形如：`a=candidate:1 1 udp 2130706431 198.18.243.138 57056 typ host`。
/// srflx/relay 候选不参与——它们经 NAT/中继，不能用来确定"同网段直连网卡"。
pub fn remote_host_ips_from_sdp(sdp: &str) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = Vec::new();
    for line in sdp.lines() {
        let Some(rest) = line.trim().strip_prefix("a=candidate:") else {
            continue;
        };
        // [foundation, component, transport, priority, ip, port, "typ", type, ...]
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() >= 8 && tokens[6] == "typ" && tokens[7] == "host" {
            if let Ok(ip) = tokens[4].parse::<IpAddr>() {
                if !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
    }
    ips
}

/// 按对端 host 候选过滤本端网卡：只保留"路由到对端 host 候选"的本端 IP。
///
/// 用于**响应方**：收到 Offer 时已知对端候选，据此把本端 host 候选收敛到真正
/// 能直达对端的那块网卡，去掉 WLAN 的 NAT 回环和无关的虚拟/隧道网卡。无法确定
/// 时（无 host 候选或探测失败）返回原列表（回退为自动）。
pub fn refine_local_ips_for_remote(
    local_ips: &[IpAddr],
    remote_host_ips: &[IpAddr],
) -> Vec<IpAddr> {
    refine_local_ips_with(local_ips, remote_host_ips, route_source)
}

/// [`refine_local_ips_for_remote`] 的纯逻辑（`source_of` 可注入以便测试）。
///
/// **IPv4 与 IPv6 必须按地址族分别匹配**：对端同时通告 IPv4/IPv6 host 候选时，
/// 某条 IPv4 路由能匹配并不能代表 IPv6 不可达——曾因只匹配 IPv4 把本端 IPv6
/// 候选整批过滤掉，导致双方都有公网 IPv6 却被挤到 TURN 中继。
fn refine_local_ips_with(
    local_ips: &[IpAddr],
    remote_host_ips: &[IpAddr],
    source_of: impl Fn(SocketAddr) -> Option<IpAddr>,
) -> Vec<IpAddr> {
    if remote_host_ips.is_empty() {
        return local_ips.to_vec();
    }
    let mut matched: Vec<IpAddr> = Vec::new();
    for ip in remote_host_ips {
        if let Some(src_ip) = source_of(SocketAddr::new(*ip, 9)) {
            if local_ips.contains(&src_ip) && !matched.contains(&src_ip) {
                matched.push(src_ip);
            }
        }
    }
    if matched.is_empty() {
        local_ips.to_vec()
    } else {
        matched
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
///
/// **VM 宿主网络（VMware VMnet / VirtualBox Host-Only）不能排除**：它们往往是
/// 通往本机虚拟机的**唯一一条同网段直连路径**；被排除后只剩 WLAN 等其它网卡，
/// 与虚拟机不同子网，只能走 NAT 回环（hairpin），延迟升高、单侧重启后组网会
/// 永久 100% 丢包。这里只排除容器桥（docker/veth/br-/virbr）、叠加网
/// （tailscale/zerotier）、VPN（tap）与本程序自己的隧道（taromeshwg/taropits），
/// 以及可能带 NAT 噪声的 Hyper-V `vEthernet`（WSL2/默认交换机常是 172.x NAT 段）；
/// VMware/VirtualBox 宿主网卡保留为候选（由对端子网过滤/路由/配置决定用哪块）。
pub fn is_virtual_interface_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("vethernet")
        || name.contains("hyper-v")
        || name.contains("tap-windows")
        || name.contains("tailscale")
        || name.contains("zerotier")
        || name.contains("taromeshwg")
        || name.contains("taropits")
        || name.starts_with("veth")
        || name.starts_with("docker")
        || is_docker_bridge(&name)
        || name.starts_with("virbr")
}

/// Docker 自建网桥名形如 `br-<12 位十六进制>`。
///
/// **不能简单按 `br-` 前缀排除**：OpenWrt 的 LAN/WAN 网桥就叫 `br-lan` /
/// `br-wan`，路由器上唯一的公网 IPv6 与 LAN IPv4 常挂在这类网桥上；被当成
/// 虚拟网卡排除后，OpenWrt 只剩回环候选，只能走 TURN 中继。
fn is_docker_bridge(name: &str) -> bool {
    name.strip_prefix("br-")
        .is_some_and(|rest| rest.len() == 12 && rest.chars().all(|ch| ch.is_ascii_hexdigit()))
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
    local_candidate_ips_effective(relays, "")
}

/// 同 [`local_candidate_ips`]，额外接受配置项 `[Wireguard] local_ip`。
///
/// 优先级：环境变量 `TAROMESH_LOCAL_IP` > 配置 `local_ip` > 自动选路。
/// 配置是多网卡/虚拟机环境里"指定组网出口网卡"的受支持方式（无需改系统环境）。
pub fn local_candidate_ips_effective(
    relays: &[RelayServer],
    config_local_ip: &str,
) -> Result<Vec<IpAddr>> {
    let env_ip = std::env::var("TAROMESH_LOCAL_IP")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let cfg_ip = {
        let trimmed = config_local_ip.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    local_candidate_ips_from(relays, env_ip.or(cfg_ip).as_deref())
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
    // IPv6 路由探测：让可用的公网 IPv6 排在 ULA/临时地址之前。
    if let Ok(v6) = "[2606:4700:4700::1111]:80".parse::<SocketAddr>() {
        probes.push(v6);
    }

    // 名次越小越靠前；同一块网卡被多个目的地选中时只保留最好名次。
    let mut route_rank: std::collections::HashMap<IpAddr, usize> = std::collections::HashMap::new();
    for (rank, dest) in probes.into_iter().enumerate() {
        if let Some(ip) = route_source(dest) {
            route_rank.entry(ip).or_insert(rank);
        }
    }

    // IPv4 统一排在 IPv6 之前；同族内有路由的按名次排，其余保持稳定顺序。
    ips.sort_by_key(|ip| {
        let family_rank = match route_rank.get(ip) {
            Some(&rank) => (false, rank),
            None => (true, usize::MAX),
        };
        (ip.is_ipv6(), family_rank)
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
        assert_eq!(
            route_source(loopback),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
    }

    /// 只取 host 候选的 IP；srflx/relay 不参与"确定同网段直连网卡"。
    #[test]
    fn remote_host_ips_from_sdp_filters_to_host_candidates() {
        let sdp = "v=0\r\n\
a=candidate:1 1 udp 2130706431 198.18.243.138 57056 typ host\r\n\
a=candidate:2 1 udp 1694498815 115.231.1.1 34567 typ srflx raddr 0.0.0.0 rport 0\r\n\
a=candidate:3 1 udp 16777215 123.56.234.117 49152 typ relay raddr 0.0.0.0 rport 0\r\n\
a=candidate:4 1 udp 2130706431 10.0.0.5 40000 typ host\r\n\
a=candidate:5 1 udp 2130706431 2001:db8::1 40000 typ host\r\n";
        let ips = remote_host_ips_from_sdp(sdp);
        assert_eq!(
            ips,
            vec![
                "198.18.243.138".parse::<IpAddr>().unwrap(),
                "10.0.0.5".parse::<IpAddr>().unwrap(),
                "2001:db8::1".parse::<IpAddr>().unwrap(),
            ],
            "只应有 host 候选，且去重保序（含 IPv6）"
        );
        assert!(remote_host_ips_from_sdp("v=0\r\no=- 1 1 IN IP4 0.0.0.0\r\n").is_empty());
    }

    /// 响应方按对端 host 候选收敛本端网卡：只保留路由到对端的那块。
    #[test]
    fn refine_local_ips_keeps_only_the_nic_that_routes_to_peer() {
        let local: Vec<IpAddr> = ["198.18.18.5", "198.18.243.1", "198.18.199.1"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let remote: Vec<IpAddr> = vec!["198.18.243.138".parse().unwrap()];
        // 注入：路由到 198.18.243.138 的源地址是 198.18.243.1。
        let refined = refine_local_ips_with(&local, &remote, |dest| {
            Some(match dest.ip() {
                IpAddr::V4(v4) if v4.octets()[..3] == [192, 168, 243] => {
                    IpAddr::V4(Ipv4Addr::new(192, 168, 243, 1))
                }
                IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::new(192, 168, 18, 5)),
                IpAddr::V6(_) => dest.ip(),
            })
        });
        assert_eq!(refined, vec!["198.18.243.1".parse::<IpAddr>().unwrap()]);

        // 无 host 候选 → 回退原列表（自动）。
        assert_eq!(refine_local_ips_with(&local, &[], |_| None), local);
        // 探测失败 → 回退原列表。
        assert_eq!(refine_local_ips_with(&local, &remote, |_| None), local);
    }

    /// **回归（公网 IPv6 仍走 TURN）**：对端同时有 IPv4/IPv6 host 候选时，
    /// 按地址族分别匹配，IPv6 本端候选不能被 IPv4 的匹配结果挤掉。
    #[test]
    fn refine_local_ips_keeps_ipv6_when_ipv4_also_matches() {
        let local: Vec<IpAddr> = ["198.18.18.5", "2408:400d:1011:0:1:2:3:4", "fd00::1"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        let remote: Vec<IpAddr> = ["198.18.10.251", "2408:400d:1011:0:aa:bb:cc:dd"]
            .iter()
            .map(|s| s.parse().unwrap())
            .collect();
        // 模拟系统路由：IPv4 走 WLAN，IPv6 走同一块网卡的公网地址。
        let refined = refine_local_ips_with(&local, &remote, |dest| match dest.ip() {
            IpAddr::V4(_) => Some("198.18.18.5".parse().unwrap()),
            IpAddr::V6(_) => Some("2408:400d:1011:0:1:2:3:4".parse().unwrap()),
        });
        assert!(
            refined.contains(&"198.18.18.5".parse().unwrap()),
            "{refined:?}"
        );
        assert!(
            refined.contains(&"2408:400d:1011:0:1:2:3:4".parse().unwrap()),
            "IPv6 候选被过滤掉了: {refined:?}"
        );
        assert!(!refined.contains(&"fd00::1".parse().unwrap()));

        // 属性化：IPv4 与 IPv6 同时存在时，两个地址族的可路由本端地址都保留。
        for host in 1u8..=16 {
            let remote_v6: IpAddr = format!("2408:400d:1011::{host}").parse().unwrap();
            let local_v6: IpAddr = format!("2408:400d:1011:1::{host}").parse().unwrap();
            let locals = vec!["198.18.18.5".parse().unwrap(), local_v6];
            let remotes = vec!["198.18.10.251".parse().unwrap(), remote_v6];
            let out = refine_local_ips_with(&locals, &remotes, |dest| match dest.ip() {
                IpAddr::V4(_) => Some("198.18.18.5".parse().unwrap()),
                IpAddr::V6(_) => Some(local_v6),
            });
            assert_eq!(out.len(), 2, "host={host}: {out:?}");
            assert!(out.contains(&local_v6));
        }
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
            "vEthernet (Default Switch)",
            "TAP-Windows Adapter V9",
            "taromeshwg",
            "taropits0",
            "docker0",
            "br-0242ac120002",
            "veth1234",
            "virbr0",
            "Tailscale",
            "ZeroTier One",
        ] {
            assert!(is_virtual_interface_name(name), "{name} 应排除");
        }
        // **VM 宿主网卡必须保留为候选**：它们是通往本机虚拟机的同网段直连路径，
        // 排除后只能走 NAT hairpin（延迟高、单侧重启永久丢包）。
        for name in [
            "WLAN",
            "以太网",
            "eth0",
            "enp3s0",
            "Wi-Fi",
            "VMware Network Adapter VMnet8",
            "VMware Network Adapter VMnet1",
            "VirtualBox Host-Only Network",
            // OpenWrt 的 LAN/WAN 网桥：绝不能被当成 Docker 网桥排除。
            "br-lan",
            "br-wan",
            "br-guest",
        ] {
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
