//! 真实 WireGuard 数据面（Linux/Windows）：gotatun + 系统 TUN。

use std::net::SocketAddr;
// iOS 的 TUN fd 由 Network Extension 提供（fd 后端），没有“系统 TUN”
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::net::Ipv4Addr;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::process::Command;

use std::sync::Arc;

use gotatun::device::{Device, DeviceBuilder};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use gotatun::tun::tun_async_device::TunDevice;

/// Windows Wintun ring capacity.
#[cfg(windows)]
const DEFAULT_TUN_RING_CAPACITY: u32 = 8 * 1024 * 1024;

/// 接口名冲突时最多尝试多少个候选名（原名 + `-2` …）。
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_WG_IFACE_ATTEMPTS: u32 = 16;

/// 对端 endpoint 变化是否需要重建会话（强制重新握手）。
///
/// 新 endpoint 有值、且与已记录的 endpoint 不同（包括原来没有 endpoint）时
/// 返回 true：此时必须 remove+add 让 gotatun 丢弃旧会话轮次，否则对端重启后
/// 旧会话无法解密、也不触发新握手，组网长期 100% 丢包。
fn endpoint_change_requires_rehandshake(new: Option<SocketAddr>, old: Option<SocketAddr>) -> bool {
    match (new, old) {
        (Some(new), Some(old)) => new != old,
        (Some(_), None) => true,
        _ => false,
    }
}

/// WireGuard 接口名候选：第一次用原名，之后 `-2`、`-3`…。
///
/// 后缀很短，保证在 Linux 的 `IFNAMSIZ=15` 限制下也不超长
/// （`taromeshwg-2` = 12 字节）。
#[cfg_attr(not(windows), allow(dead_code))]
fn iface_candidate(base: &str, attempt: u32) -> String {
    if attempt <= 1 {
        base.to_owned()
    } else {
        format!("{base}-{attempt}")
    }
}

/// 判断 TUN 创建失败是否为“接口名被占用”（可换名重试）。
///
/// Wintun 在适配器名已存在且仍有活动会话时返回
/// `Failed to register rings ... (Code 0x000004DF)`；其它平台/驱动可能返回
/// `EEXIST` / `already exists`。只对这类错误换名重试，权限错误等直接上抛。
#[cfg_attr(not(windows), allow(dead_code))]
fn iface_name_conflict(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("register rings")
        || lower.contains("0x000004df")
        || lower.contains("0x4df")
        || detail.contains("初始化已完成")
        || detail.contains("已存在")
        || lower.contains("already exists")
        || lower.contains("file exists")
        || lower.contains("os error 17")
        || lower.contains("eexist")
}

/// 创建 TUN，并返回**内核实际使用的接口名**。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn create_tun_device(iface: &str) -> Result<(TunDevice, String), TunCreateError> {
    #[cfg(windows)]
    {
        let ring = std::env::var("TAROMESH_WIREGUARD_RING_CAPACITY")
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| (128 * 1024..=64 * 1024 * 1024).contains(value))
            .unwrap_or(DEFAULT_TUN_RING_CAPACITY);
        // Wintun requires a power of two; round down defensively.
        let ring = ring.next_power_of_two().min(64 * 1024 * 1024);
        // **接口名冲突自动降级**：Wintun 适配器名必须唯一。同一台机器上如果
        // 还跑着另一个 `backend=system` 实例（或上一个实例/压测进程没退干净），
        // 它们默认都用 `taromeshwg`，后启动者会在 `create_as_async` 里报
        // “Failed to register rings (0x4DF)”而**起不来 WG 隧道**——表现为
        // 组网“连上”却 ping 不通、对端列表也不显示。这里改名为 `-2`、`-3`…
        // 拿一个空闲名字，单实例部署仍然是原样的 `taromeshwg`。
        let mut last_error: Option<String> = None;
        for attempt in 1..=MAX_WG_IFACE_ATTEMPTS {
            let name = iface_candidate(iface, attempt);
            let mut config = gotatun::tun::tun::Configuration::default();
            config.tun_name(&name);
            config.ring_capacity(ring);
            match gotatun::tun::tun::create_as_async(&config) {
                Ok(device) => {
                    let device = TunDevice::from_tun_device(device).map_err(|error| {
                        TunCreateError::Failed {
                            detail: format!("初始化 gotatun TUN 失败: {error}"),
                        }
                    })?;
                    if attempt > 1 {
                        tracing::warn!(
                            requested = %iface,
                            actual = %name,
                            attempt,
                            "WireGuard 接口名被占用，已改用备用名创建 TUN"
                        );
                    }
                    return Ok((device, name));
                }
                Err(error) => {
                    let detail = format!("{error}");
                    // 只有“名字被占用”才换名重试；权限/驱动等其它错误直接上抛。
                    if !iface_name_conflict(&detail) || attempt >= MAX_WG_IFACE_ATTEMPTS {
                        return Err(TunCreateError::Failed {
                            detail: format!("创建 Wintun TUN 失败: {detail}"),
                        });
                    }
                    tracing::warn!(
                        requested = %iface,
                        candidate = %name,
                        %detail,
                        "WireGuard 接口名被占用，尝试下一个备用名"
                    );
                    last_error = Some(detail);
                }
            }
        }
        Err(TunCreateError::Failed {
            detail: format!(
                "创建 Wintun TUN 失败（接口名持续被占用）: {}",
                last_error.unwrap_or_default()
            ),
        })
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        {
            let trimmed = iface.trim();
            let pinned = trimmed.starts_with("utun")
                && trimmed.len() > 4
                && trimmed[4..].chars().all(|c| c.is_ascii_digit());
            if pinned {
                // 显式编号：先按指定值创建；失败（被占用/残留）再回退自动分配。
                match TunDevice::from_name(trimmed) {
                    Ok(device) => {
                        let name = device.name().map_err(|error| TunCreateError::Failed {
                            detail: format!("读取 TUN 接口名失败: {error}"),
                        })?;
                        return Ok((device, name));
                    }
                    Err(error) => {
                        tracing::warn!(
                            %iface,
                            %error,
                            "指定的 utun 编号不可用，改为内核自动分配"
                        );
                    }
                }
            }
            let device = TunDevice::from_name("utun").map_err(|error| TunCreateError::Failed {
                detail: format!("创建 TUN 失败: {error}"),
            })?;
            let name = device.name().map_err(|error| TunCreateError::Failed {
                detail: format!("读取 TUN 接口名失败: {error}"),
            })?;
            Ok((device, name))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let device = TunDevice::from_name(iface).map_err(|error| TunCreateError::Failed {
                detail: format!("创建 TUN 失败: {error}"),
            })?;
            Ok((device, iface.to_owned()))
        }
    }
}
use gotatun::x25519::StaticSecret;
use ipnetwork::IpNetwork;
use tracing::info;
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
use tracing::{debug, warn};

use super::{
    device::TunCreateError,
    ice_transport::{IceFactory, IceTransport},
    keys::KeyPair,
};

/// gotatun 设备使用的传输组合：ICE 传输 + 系统 TUN。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
type WgTransports = (IceFactory, TunDevice, TunDevice);

/// gotatun 设备（桌面端 TUN / 移动端 fd 两种来源）。
enum WgDevice {
    /// 桌面端：自己创建的 TUN 设备。
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    Tun(Device<WgTransports>),
    /// 移动端：宿主传入的 TUN fd。
    #[cfg(unix)]
    Fd(Device<(IceFactory, super::fd_tun::FdTun, super::fd_tun::FdTun)>),
}

impl WgDevice {
    /// 读取当前所有 Peer（合并配置时用）。
    async fn peers(&self) -> Vec<gotatun::device::configure::PeerStats> {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device.read(async |d| d.peers().await).await,
            #[cfg(unix)]
            WgDevice::Fd(device) => device.read(async |d| d.peers().await).await,
        }
    }

    /// 加入/更新一个 Peer。
    async fn add_or_update_peer(&self, peer: gotatun::device::Peer) -> Result<(), String> {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device
                .add_or_update_peer(peer)
                .await
                .map_err(|error| format!("gotatun 更新对端失败: {error}")),
            #[cfg(unix)]
            WgDevice::Fd(device) => device
                .add_or_update_peer(peer)
                .await
                .map_err(|error| format!("gotatun 更新对端失败: {error}")),
        }
    }

    /// 只改某对端的 AllowedIPs，保留已学到的 endpoint（路径不中断）。
    async fn set_peer_allowed_ips(
        &self,
        public_key: gotatun::x25519::PublicKey,
        allowed: Vec<IpNetwork>,
    ) -> Result<bool, String> {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device
                .write(async move |device| {
                    device
                        .modify_peer(&public_key, |peer| {
                            peer.clear_allowed_ips();
                            peer.add_allowed_ips(allowed);
                        })
                        .await
                })
                .await
                .map_err(|error| format!("gotatun 更新对端 AllowedIPs 失败: {error}")),
            #[cfg(unix)]
            WgDevice::Fd(device) => device
                .write(async move |device| {
                    device
                        .modify_peer(&public_key, |peer| {
                            peer.clear_allowed_ips();
                            peer.add_allowed_ips(allowed);
                        })
                        .await
                })
                .await
                .map_err(|error| format!("gotatun 更新对端 AllowedIPs 失败: {error}")),
        }
    }

    /// 移除单个对端；返回 `false` 表示设备里本来就没有它。
    async fn remove_peer(&self, public_key: gotatun::x25519::PublicKey) -> Result<bool, String> {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device
                .remove_peer(&public_key)
                .await
                .map_err(|error| format!("gotatun 移除对端失败: {error}")),
            #[cfg(unix)]
            WgDevice::Fd(device) => device
                .remove_peer(&public_key)
                .await
                .map_err(|error| format!("gotatun 移除对端失败: {error}")),
        }
    }

    /// 用给定的 Peer 集合**重建**连接（清空后批量加入）。
    async fn replace_peers(&self, peers: Vec<gotatun::device::Peer>) -> Result<(), String> {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device
                .write(async move |device| {
                    device.clear_peers();
                    for peer in peers {
                        device.add_peer(peer);
                    }
                })
                .await
                .map_err(|error| format!("gotatun 建立连接失败: {error}")),
            #[cfg(unix)]
            WgDevice::Fd(device) => device
                .write(async move |device| {
                    device.clear_peers();
                    for peer in peers {
                        device.add_peer(peer);
                    }
                })
                .await
                .map_err(|error| format!("gotatun 建立连接失败: {error}")),
        }
    }

    /// 停止设备（关闭 TUN）。
    async fn stop(self) {
        match self {
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            WgDevice::Tun(device) => device.stop().await,
            #[cfg(unix)]
            WgDevice::Fd(device) => device.stop().await,
        }
    }
}

/// 一条运行中的系统 WireGuard 隧道。
pub struct SystemTunnel {
    device: WgDevice,
    iface: String,
    _firewall: super::firewall::Guard,
}

impl SystemTunnel {
    /// 创建 TUN + gotatun 设备（不含任何 Peer；Peer 在握手后加入）。
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    pub async fn create(
        iface: &str,
        keys: &KeyPair,
        listen_port: u16,
        virtual_ip: Ipv4Addr,
        transport: Arc<IceTransport>,
    ) -> Result<Self, TunCreateError> {
        // 上次进程异常退出可能留下同名接口；先清掉，否则 create 直接 EEXIST。
        remove_stale_interface(iface);

        // 直连模式：WireGuard 的 UDP 由 IceTransport 接管，原始 WG 包直接
        let (tun, actual_iface) = create_tun_device(iface)?;
        let builder = DeviceBuilder::new()
            .with_udp(IceFactory(transport))
            .with_ip(tun);

        // MTU 必须显式配置：Wintun 默认 65535，TCP 会按 64KB MSS 发包，
        let mtu = std::env::var("TAROMESH_WIREGUARD_MTU")
            .ok()
            .and_then(|value| value.trim().parse::<u16>().ok())
            .filter(|value| *value >= 576)
            .unwrap_or(1400);
        configure_interface(&actual_iface, virtual_ip, mtu)?;

        let secret = StaticSecret::from(*keys.private_key().as_bytes());
        let device = builder
            .with_private_key(secret)
            .with_listen_port(listen_port)
            .build()
            .await
            .map_err(|error| TunCreateError::Failed {
                detail: format!("gotatun 构建设备失败: {error}"),
            })?;

        info!(
            iface = %actual_iface,
            requested_iface = %iface,
            %virtual_ip,
            listen_port,
            "系统 TUN 与 gotatun 设备已创建"
        );
        let firewall = super::firewall::Guard::install(&actual_iface);
        let tunnel = Self {
            device: WgDevice::Tun(device),
            iface: actual_iface,
            _firewall: firewall,
        };
        Ok(tunnel)
    }

    /// 用宿主传入的 TUN fd 创建设备（iOS / Android）。
    #[cfg(unix)]
    pub async fn create_from_fd(
        iface: &str,
        keys: &KeyPair,
        listen_port: u16,
        transport: Arc<IceTransport>,
        fd: i32,
        mtu: u16,
    ) -> Result<Self, TunCreateError> {
        use super::fd_tun::FdTun;

        let tun = FdTun::from_raw_fd(fd, mtu).map_err(|error| TunCreateError::Failed {
            detail: format!("接管宿主 TUN fd 失败: {error}"),
        })?;
        let secret = StaticSecret::from(*keys.private_key().as_bytes());
        let device = DeviceBuilder::new()
            .with_udp(IceFactory(transport))
            .with_ip_pair(tun.clone(), tun)
            .with_private_key(secret)
            .with_listen_port(listen_port)
            .build()
            .await
            .map_err(|error| TunCreateError::Failed {
                detail: format!("gotatun 构建设备失败: {error}"),
            })?;
        info!(fd, iface, mtu, listen_port, "已接管宿主传入的 TUN fd");
        Ok(Self {
            device: WgDevice::Fd(device),
            // 宿主创建的 utun 我们拿不到真实名字（IOS 走 NE），保留调用方
            iface: iface.to_owned(),
            _firewall: super::firewall::Guard::none(),
        })
    }

    /// 加入/更新一个对端（AllowedIPs、端点、keepalive 由调用方决定）。
    pub async fn apply_peer(&self, mut peer: gotatun::device::Peer) -> Result<(), String> {
        let existing = self.device.peers().await;
        let already_present = existing
            .iter()
            .any(|stats| stats.peer.public_key == peer.public_key);

        if already_present {
            // 对端 endpoint 变化（对端进程重启 / 路径切换）：gotatun 的
            // `add_or_update_peer` 会保留旧会话轮次。对端重启后双方会话状态
            // 不再一致——旧会话解密失败、也**不会触发新握手**，表现为
            // “重连成功、对端也显示在线，但 ping 100% 不通且永久不恢复”。
            // 必须 remove+add 强制重新握手。
            let current_endpoint = existing
                .iter()
                .find(|stats| stats.peer.public_key == peer.public_key)
                .and_then(|stats| stats.peer.endpoint);
            let endpoint_changed =
                endpoint_change_requires_rehandshake(peer.endpoint, current_endpoint);
            if endpoint_changed {
                let mut all: Vec<gotatun::device::Peer> = existing
                    .into_iter()
                    .filter(|stats| stats.peer.public_key != peer.public_key)
                    .map(|stats| stats.peer)
                    .collect();
                all.push(peer);
                info!(
                    peers = all.len(),
                    "WireGuard 对端 endpoint 变化，重建会话以强制重新握手"
                );
                self.device.replace_peers(all).await?;
                return Ok(());
            }
            // 已存在且 endpoint 未变：补齐 endpoint / AllowedIPs，更新活状态。
            if let Some(current) = existing
                .iter()
                .find(|stats| stats.peer.public_key == peer.public_key)
            {
                if peer.endpoint.is_none() {
                    peer.endpoint = current.peer.endpoint;
                }
                for network in &current.peer.allowed_ips {
                    if !peer.allowed_ips.contains(network) {
                        peer.allowed_ips.push(*network);
                    }
                }
            }
            self.device.add_or_update_peer(peer).await?;
            return Ok(());
        }

        // **首个（或新增）对端**：gotatun 的 `add_peer` 不会触发
        let mut all: Vec<gotatun::device::Peer> =
            existing.into_iter().map(|stats| stats.peer).collect();
        all.push(peer);
        self.device.replace_peers(all).await?;
        Ok(())
    }

    /// 各对端的累计收发字节 `(公钥, 收到, 发出)`（速率采样用）。
    pub async fn peer_traffic(&self) -> Vec<(gotatun::x25519::PublicKey, u64, u64)> {
        self.device
            .peers()
            .await
            .into_iter()
            .map(|stats| {
                (
                    stats.peer.public_key,
                    stats.stats.rx_bytes as u64,
                    stats.stats.tx_bytes as u64,
                )
            })
            .collect()
    }

    /// 当前设备里每个对端的有效 AllowedIPs 快照（删除对端时判断哪些系统路由
    /// 仍被其它对端使用，避免误删共享的 /32 或网段路由）。
    pub async fn peers_allowed_ips(&self) -> Vec<(gotatun::x25519::PublicKey, Vec<IpNetwork>)> {
        self.device
            .peers()
            .await
            .into_iter()
            .map(|stats| (stats.peer.public_key, stats.peer.allowed_ips))
            .collect()
    }

    /// 从设备里移除一个对端（用户断开组网 / 对端退出）。
    pub async fn remove_peer(
        &self,
        public_key: gotatun::x25519::PublicKey,
    ) -> Result<bool, String> {
        self.device.remove_peer(public_key).await
    }

    /// 按用户设置整体替换某对端的 AllowedIPs（保留已学到的 endpoint）。
    pub async fn set_peer_allowed_ips(
        &self,
        public_key: gotatun::x25519::PublicKey,
        allowed: Vec<IpNetwork>,
    ) -> Result<bool, String> {
        self.device.set_peer_allowed_ips(public_key, allowed).await
    }

    /// 把一条 CIDR 路由到本接口（虚拟 IP 的 /10 已在创建时加过）。
    pub fn ensure_route(&self, network: &IpNetwork) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            run_ip(&["route", "replace", &network.to_string(), "dev", &self.iface])
                .map_err(|error| format!("{error:?}"))?;
            Ok(())
        }
        #[cfg(windows)]
        {
            // Windows 的 Wintun 接口只有本端 /32 地址，不会自动为对端
            let prefix = network.to_string();
            let result = std::process::Command::new("netsh")
                .args([
                    "interface",
                    "ipv4",
                    "add",
                    "route",
                    &prefix,
                    &self.iface,
                    "store=active",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match result {
                Ok(status) if status.success() => {
                    debug!(iface = %self.iface, %prefix, "已添加组网路由");
                }
                Ok(_) => {
                    // 多为"对象已存在"：同一 Peer 重发配置时很常见。
                    debug!(iface = %self.iface, %prefix, "netsh 添加路由未成功（可能已存在）");
                }
                Err(error) => {
                    warn!(iface = %self.iface, %prefix, %error, "无法执行 netsh 添加组网路由");
                }
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = network;
            Ok(())
        }
    }

    /// 删除一条由 [`Self::ensure_route`] 加上的明细路由。
    pub fn remove_route(&self, network: &IpNetwork) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            match run_ip(&["route", "del", &network.to_string(), "dev", &self.iface]) {
                Ok(()) => Ok(()),
                Err(error) => {
                    debug!(%error, %network, "删除组网路由失败（可能已不存在）");
                    Ok(())
                }
            }
        }
        #[cfg(windows)]
        {
            let prefix = network.to_string();
            let result = std::process::Command::new("netsh")
                .args([
                    "interface",
                    "ipv4",
                    "delete",
                    "route",
                    &prefix,
                    &self.iface,
                    "store=active",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            match result {
                Ok(status) if status.success() => {
                    debug!(iface = %self.iface, %prefix, "已删除组网路由");
                }
                Ok(_) => {
                    debug!(iface = %self.iface, %prefix, "netsh 删除路由未成功（可能已不存在）");
                }
                Err(error) => {
                    warn!(iface = %self.iface, %prefix, %error, "无法执行 netsh 删除组网路由");
                }
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = network;
            Ok(())
        }
    }

    /// 开启本接口所在的 IPv4 转发，用于显式的组网中转。
    pub fn enable_ip_forwarding(&self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let mut failures = Vec::new();
            let keys = [
                "net.ipv4.ip_forward".to_owned(),
                format!("net.ipv4.conf.{}.forwarding", self.iface),
            ];
            for key in keys {
                let output = Command::new("sysctl")
                    .args(["-w", &format!("{key}=1")])
                    .output();
                match output {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => failures.push(format!(
                        "{key}: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    )),
                    Err(error) => failures.push(format!("{key}: {error}")),
                }
            }
            if failures.is_empty() {
                info!(iface = %self.iface, "已开启组网中转 IPv4 转发");
                Ok(())
            } else {
                Err(format!("开启 IPv4 转发失败: {}", failures.join("; ")))
            }
        }
        #[cfg(windows)]
        {
            let output = Command::new("netsh")
                .args([
                    "interface",
                    "ipv4",
                    "set",
                    "interface",
                    &self.iface,
                    "forwarding=enabled",
                ])
                .output()
                .map_err(|error| format!("执行 netsh 开启转发失败: {error}"))?;
            if !output.status.success() {
                return Err(format!(
                    "netsh 开启 IPv4 转发失败: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            // 转发流量还需要防火墙放行；规则已存在时 netsh 返回非 0，
            for (direction, suffix) in [("in", "in"), ("out", "out")] {
                let rule_name = format!("TaroMeshWG-Forward-{}-{suffix}", self.iface);
                let output = Command::new("netsh")
                    .args([
                        "advfirewall",
                        "firewall",
                        "add",
                        "rule",
                        &format!("name={rule_name}"),
                        &format!("dir={direction}"),
                        "action=allow",
                        "protocol=any",
                        "profile=any",
                        &format!("interface={}", self.iface),
                    ])
                    .output();
                match output {
                    Ok(output) if output.status.success() => {
                        debug!(rule = %rule_name, "已添加组网中转防火墙规则");
                    }
                    Ok(output) => debug!(
                        rule = %rule_name,
                        stderr = %String::from_utf8_lossy(&output.stderr).trim(),
                        "组网中转防火墙规则添加失败（可能已存在）"
                    ),
                    Err(error) => warn!(rule = %rule_name, %error, "无法添加组网中转防火墙规则"),
                }
            }
            // 逐接口 Forwarding 负责“收包后允许转发”；IPEnableRouter 负责
            let registry = Command::new("reg")
                .args([
                    "add",
                    r"HKLM\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters",
                    "/v",
                    "IPEnableRouter",
                    "/t",
                    "REG_DWORD",
                    "/d",
                    "1",
                    "/f",
                ])
                .output();
            if let Err(error) = registry {
                warn!(%error, "设置 IPEnableRouter 失败");
            }
            info!(iface = %self.iface, "已开启组网中转 IPv4 转发");
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            Err("当前平台不支持组网中转转发".to_owned())
        }
    }

    pub fn iface(&self) -> &str {
        &self.iface
    }

    /// 调整接口 MTU。
    pub fn set_mtu(&self, mtu: u16) -> Result<(), String> {
        if mtu < 576 {
            return Err(format!("MTU 过小: {mtu}"));
        }
        #[cfg(target_os = "linux")]
        {
            run_ip(&["link", "set", "dev", &self.iface, "mtu", &mtu.to_string()])
                .map_err(|error| format!("{error:?}"))
        }
        #[cfg(windows)]
        {
            apply_interface_mtu(&self.iface, mtu)
        }
        #[cfg(target_os = "macos")]
        {
            run_cmd("ifconfig", &[&self.iface, "mtu", &mtu.to_string()])
                .map_err(|error| format!("{error:?}"))
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            let _ = mtu;
            Ok(())
        }
    }

    /// 停止设备（关闭 TUN fd，接口随之消失）。
    pub async fn stop(self) {
        self.device.stop().await;
    }
}

#[cfg(target_os = "linux")]
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn remove_stale_interface(iface: &str) {
    let output = Command::new("ip")
        .args(["link", "show", "dev", iface])
        .output();
    if output.map(|o| o.status.success()).unwrap_or(false) {
        warn!(%iface, "发现残留的 WireGuard 接口，先删除后重建");
        let _ = Command::new("ip").args(["link", "del", iface]).output();
    }
}

#[cfg(all(
    not(target_os = "linux"),
    not(any(target_os = "ios", target_os = "android"))
))]
fn remove_stale_interface(_iface: &str) {}

/// 配置接口地址与路由。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn configure_interface(iface: &str, virtual_ip: Ipv4Addr, mtu: u16) -> Result<(), TunCreateError> {
    let pool = format!(
        "{}/{}",
        Ipv4Addr::from(common::VIRTUAL_IP_CGNAT_BASE),
        common::VIRTUAL_IP_PREFIX_LEN
    );

    #[cfg(target_os = "linux")]
    {
        // /32 + 显式 /10 路由：不把虚拟网段的「连接路由」压在接口地址上，
        run_ip(&["addr", "replace", &format!("{virtual_ip}/32"), "dev", iface])?;
        // MTU 1280：WireGuard 包要再套一层 UDP 代理（QUIC DATAGRAM），
        let mtu_text = mtu.to_string();
        run_ip(&["link", "set", "dev", iface, "up", "mtu", &mtu_text])?;
        run_ip(&["route", "replace", &pool, "dev", iface])?;
        info!(%iface, %virtual_ip, pool = %pool, "WireGuard 接口地址与路由已配置");
        Ok(())
    }

    #[cfg(windows)]
    {
        // wintun 接口由 tun crate 创建；地址用 netsh 配置（需要管理员）。
        run_cmd(
            "netsh",
            &[
                "interface",
                "ipv4",
                "set",
                "address",
                &format!("name={iface}"),
                "static",
                &virtual_ip.to_string(),
                "255.255.255.255",
            ],
        )?;
        // 与 Linux 同步：1150 才能保证 WG 包走 QUIC DATAGRAM。
        if let Err(error) = apply_interface_mtu(iface, mtu) {
            warn!(%error, %iface, %mtu, "设置 WireGuard TUN MTU 失败，TCP 大包可能卡住");
        }
        run_cmd(
            "netsh",
            &[
                "interface",
                "ipv4",
                "add",
                "route",
                &pool,
                &format!("name={iface}"),
            ],
        )?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        // macOS 的 TUN 设备名必须是 `utunN`（内核只认这个名字族）。
        if !iface.starts_with("utun") {
            return Err(TunCreateError::Failed {
                detail: format!(
                    "macOS 的 TUN 设备名必须是 utunN（当前 {iface}）：请用 TAROMESH_WIREGUARD_IFACE=utun0"
                ),
            });
        }
        // 地址 + 路由（`ifconfig`/`route`，需要 root）。
        run_cmd(
            "ifconfig",
            &[
                iface,
                "inet",
                &virtual_ip.to_string(),
                &virtual_ip.to_string(),
                "up",
            ],
        )?;
        let mtu_text = mtu.to_string();
        run_cmd("ifconfig", &[iface, "mtu", &mtu_text])?;
        let _ = run_cmd(
            "route",
            &["-q", "-n", "add", "-net", &pool, "-interface", iface],
        );
        info!(%iface, %virtual_ip, pool = %pool, "WireGuard 接口地址与路由已配置");
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        let _ = (iface, virtual_ip, pool);
        Err(TunCreateError::Failed {
            detail:
                "系统 WireGuard 后端仅支持 Linux/macOS/Windows；移动端请用 TAROMESH_WIREGUARD_FD"
                    .to_owned(),
        })
    }
}

#[cfg(target_os = "linux")]
fn run_ip(args: &[&str]) -> Result<(), TunCreateError> {
    let output =
        Command::new("ip")
            .args(args)
            .output()
            .map_err(|error| TunCreateError::Failed {
                detail: format!("执行 ip {:?} 失败: {error}", args),
            })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(TunCreateError::Failed {
            detail: format!(
                "ip {:?} 失败: {}",
                args,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        })
    }
}

#[cfg(windows)]
fn apply_interface_mtu(iface: &str, mtu: u16) -> Result<(), String> {
    let mtu_arg = format!("mtu={mtu}");
    let via_netsh = run_cmd(
        "netsh",
        &[
            "interface",
            "ipv4",
            "set",
            "subinterface",
            &format!("interface={iface}"),
            &mtu_arg,
            "store=persistent",
        ],
    );
    if via_netsh.is_ok() {
        return Ok(());
    }
    // 部分 Wintun/旧 netsh 版本不接受 subinterface 写法，退回 PowerShell。
    let escaped = iface.replace('\'', "''");
    let script = format!(
        "Set-NetIPInterface -InterfaceAlias '{escaped}' -AddressFamily IPv4 -NlMtu {mtu} -ErrorAction Stop"
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .map_err(|error| format!("执行 PowerShell 设置 MTU 失败: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "netsh/PowerShell 设置 MTU={mtu} 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn run_cmd(program: &str, args: &[&str]) -> Result<(), TunCreateError> {
    let output =
        Command::new(program)
            .args(args)
            .output()
            .map_err(|error| TunCreateError::Failed {
                detail: format!("执行 {program} 失败: {error}"),
            })?;
    if output.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if text.contains("denied") || text.contains("拒绝") {
            Err(TunCreateError::PermissionDenied { detail: text })
        } else {
            Err(TunCreateError::Failed {
                detail: format!("{program} 失败: {text}"),
            })
        }
    }
}

/// 供上层做「对端端点」日志/诊断：127.0.0.1 上的本机访问端口。
pub fn loopback_endpoint(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[cfg(test)]
mod tests {
    use super::{iface_candidate, iface_name_conflict, MAX_WG_IFACE_ATTEMPTS};

    /// 首个候选必须是原名：单实例部署保持原样的 `taromeshwg`。
    #[test]
    fn first_candidate_is_the_plain_name() {
        assert_eq!(iface_candidate("taromeshwg", 1), "taromeshwg");
    }

    /// 冲突候选带短后缀，且不超 Linux `IFNAMSIZ=15`。
    #[test]
    fn collision_candidates_stay_within_linux_name_limit() {
        for attempt in 2..=MAX_WG_IFACE_ATTEMPTS {
            let name = iface_candidate("taromeshwg", attempt);
            assert_eq!(name, format!("taromeshwg-{attempt}"));
            assert!(
                name.len() <= 15,
                "接口名 {name} 超过 IFNAMSIZ=15，Linux 上会创建失败"
            );
        }
    }

    /// 候选名互不相同，避免循环里反复撞同一个名字。
    #[test]
    fn candidates_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for attempt in 1..=MAX_WG_IFACE_ATTEMPTS {
            assert!(
                seen.insert(iface_candidate("taromeshwg", attempt)),
                "候选名重复: attempt={attempt}"
            );
        }
    }

    /// endpoint 变化必须触发重建会话（强制重新握手）；未变则保留旧会话。
    #[test]
    fn endpoint_change_requires_rehandshake_only_when_endpoint_moves() {
        use super::endpoint_change_requires_rehandshake;
        use std::net::SocketAddr;
        let a: SocketAddr = "198.18.243.138:54829".parse().unwrap();
        let b: SocketAddr = "198.18.243.138:58578".parse().unwrap();
        // 对端重启/路径切换：端口或地址变了 → 必须重新握手。
        assert!(endpoint_change_requires_rehandshake(Some(a), Some(b)));
        // 原来没有 endpoint、现在有了 → 也要建会话。
        assert!(endpoint_change_requires_rehandshake(Some(a), None));
        // endpoint 未变 → 保留会话，避免无谓的握手抖动。
        assert!(!endpoint_change_requires_rehandshake(Some(a), Some(a)));
        // 新值缺失（只更新 AllowedIPs）→ 不动会话。
        assert!(!endpoint_change_requires_rehandshake(None, Some(a)));
        assert!(!endpoint_change_requires_rehandshake(None, None));
    }

    /// 只有“名字被占用”类错误才应换名重试。
    #[test]
    fn name_conflict_detects_wintun_and_eexist_but_not_permission() {
        // 真实 Wintun 报错（实测 Windows 测试机上抓到的原文）。
        assert!(iface_name_conflict(
            "WintunStartSession failed \"Failed to register rings: 试图进行初始操作，但是初始化已完成 (Code 0x000004DF)\""
        ));
        assert!(iface_name_conflict("Failed to register rings"));
        assert!(iface_name_conflict("create tun: File exists (os error 17)"));
        assert!(iface_name_conflict("adapter already exists"));
        assert!(iface_name_conflict("初始化已完成"));
        // 权限/驱动类错误不能触发换名：换名也起不来，只是掩盖问题。
        assert!(!iface_name_conflict(
            "创建 Wintun TUN 失败: Access is denied (os error 5)"
        ));
        assert!(!iface_name_conflict("no such device"));
    }
}
