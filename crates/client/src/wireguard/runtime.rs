//! WireGuard 运行时（阶段三）：把"取虚拟 IP → 起隧道 → 注册/恢复

use std::{
    collections::{BTreeMap, HashSet},
    net::SocketAddr,
    sync::{Arc, Mutex as StdMutex},
};

use ipnetwork::IpNetwork;
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use super::{
    device::{create_device, TunBackend, TunCreateError, TunDevice},
    exinfo::{is_wireguard_service, WireGuardExInfo, WIREGUARD_SERVICE_NAME},
    ice_transport::IceTransport,
    keys::KeyPair,
    system::SystemTunnel,
};
use crate::quic::ice_socket::IceUdpSocket;

/// 隧道运行状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireGuardStatus {
    /// 未启动（尚无 `_wireguard` 服务或启动失败）。
    Stopped,
    /// 已启动：后端、系统接口名、虚拟 IP、监听端口、公钥。
    Running {
        backend: &'static str,
        iface: String,
        virtual_ip: String,
        listen_port: u16,
        public_key: String,
    },
    Failed {
        reason: String,
    },
}

/// 一条已就绪的隧道。
pub struct RunningTunnel {
    pub status: WireGuardStatus,
    inner: TunnelInner,
    /// Memory 后端没有 gotatun 设备，单独记一份已应用的对端公钥，
    memory_peers: StdMutex<HashSet<String>>,
}

enum TunnelInner {
    /// 无权限环境的内存后端：只维护生命周期，不实际转发。
    Memory(Box<dyn TunDevice>),
    /// 真实数据面：gotatun + 系统 TUN。
    System(SystemTunnel),
}

impl RunningTunnel {
    /// 关闭隧道（幂等）。
    pub async fn shutdown(self) {
        match self.inner {
            TunnelInner::Memory(device) => device.shutdown(),
            TunnelInner::System(system) => system.stop().await,
        }
    }

    /// 内存后端的设备句柄（真实后端返回 `None`）。
    pub fn device(&self) -> Option<&dyn TunDevice> {
        match &self.inner {
            TunnelInner::Memory(device) => Some(device.as_ref()),
            TunnelInner::System(_) => None,
        }
    }
}

/// WireGuard 运行时。
pub struct WireGuardRuntime {
    tunnel: Mutex<Option<RunningTunnel>>,
    backend: TunBackend,
    /// 系统后端专用：gotatun 的 UDP 直接挂在会话 ICE 路径上。
    ice_transport: StdMutex<Option<Arc<IceTransport>>>,
    /// 会话已登记的 WG 端点 → ICE 发送器。
    ice_routes: StdMutex<std::collections::HashMap<SocketAddr, Arc<IceUdpSocket>>>,
}

impl Default for WireGuardRuntime {
    /// 默认要真实设备：内存后端必须显式指定（`TAROMESH_WIREGUARD_BACKEND=memory`），
    fn default() -> Self {
        Self::new(TunBackend::System)
    }
}

impl WireGuardRuntime {
    /// 按环境变量选择后端创建运行时。
    pub fn from_env() -> Self {
        Self::new(TunBackend::from_env())
    }

    pub fn new(backend: TunBackend) -> Self {
        Self {
            tunnel: Mutex::new(None),
            backend,
            ice_transport: StdMutex::new(None),
            ice_routes: StdMutex::new(std::collections::HashMap::new()),
        }
    }

    /// 登记某个 Peer 的 ICE 发送器（原始 WG 包按目标地址选 socket）。
    pub fn set_ice_route(&self, peer: SocketAddr, ice: Arc<IceUdpSocket>) {
        self.ice_routes
            .lock()
            .expect("ICE 路由表锁中毒")
            .insert(peer, Arc::clone(&ice));
        if let Some(transport) = self
            .ice_transport
            .lock()
            .expect("ICE transport 锁中毒")
            .as_ref()
        {
            transport.set_route(peer, ice);
        }
    }

    /// 移除某个 Peer 的 ICE 发送端点（路径切换/会话重建时调用）。
    pub fn remove_ice_route(&self, peer: std::net::SocketAddr) {
        self.ice_routes
            .lock()
            .expect("ICE 路由表锁中毒")
            .remove(&peer);
        if let Some(transport) = self
            .ice_transport
            .lock()
            .expect("ICE transport 锁中毒")
            .as_ref()
        {
            transport.remove_route(peer);
        }
    }

    /// 新建 `IceTransport` 后把已登记的端点一次性补进去。
    fn replay_ice_routes(&self, transport: &IceTransport) {
        let routes = self.ice_routes.lock().expect("ICE 路由表锁中毒");
        for (peer, ice) in routes.iter() {
            transport.set_route(*peer, Arc::clone(ice));
        }
        if !routes.is_empty() {
            info!(routes = routes.len(), "[WireGuard] 已补登记会话 ICE 端点");
        }
    }

    /// 事件循环解复用出的原始 WG 包 → gotatun 的入站队列。
    pub fn deliver_wg(&self, from: SocketAddr, data: &[u8]) -> bool {
        match self
            .ice_transport
            .lock()
            .expect("ICE transport 锁中毒")
            .as_ref()
        {
            Some(transport) => {
                transport.deliver(from, data);
                true
            }
            None => false,
        }
    }

    pub fn backend(&self) -> TunBackend {
        self.backend
    }

    /// 当前状态。
    pub async fn status(&self) -> WireGuardStatus {
        match self.tunnel.lock().await.as_ref() {
            Some(tunnel) => tunnel.status.clone(),
            None => WireGuardStatus::Stopped,
        }
    }

    /// 启动隧道：`exinfo` 提供身份（虚拟 IP + 密钥），`listen_port` 为
    pub async fn start(
        &self,
        exinfo: &WireGuardExInfo,
        listen_port: u16,
        interface_name: &str,
    ) -> Result<WireGuardStatus, TunCreateError> {
        // 启动前把身份校验一遍：私钥/公钥不匹配时在这里就报错，
        let keys: KeyPair = exinfo
            .key_pair()
            .map_err(|error| TunCreateError::BackendMismatch {
                detail: format!("WireGuard 身份无效: {error:#}"),
            })?;

        self.stop().await;
        let virtual_ip =
            exinfo
                .virtual_ip_addr()
                .map_err(|error| TunCreateError::BackendMismatch {
                    detail: format!("虚拟 IP 无效: {error:#}"),
                })?;

        let (backend_name, inner) = match self.backend {
            TunBackend::Memory => {
                *self.ice_transport.lock().expect("ICE transport 锁中毒") = None;
                let device = create_device(self.backend, interface_name)?;
                let name = device.backend_name();
                (name, TunnelInner::Memory(device))
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            TunBackend::System => {
                let transport = IceTransport::new();
                let system = SystemTunnel::create(
                    interface_name,
                    &keys,
                    listen_port,
                    virtual_ip,
                    transport.clone(),
                )
                .await?;
                self.replay_ice_routes(&transport);
                *self.ice_transport.lock().expect("ICE transport 锁中毒") = Some(transport);
                (TunBackend::System.as_str(), TunnelInner::System(system))
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            TunBackend::System => {
                // iOS 必须由 Network Extension 提供 TUN fd：把 backend 改成 fd
                return Err(TunCreateError::Failed {
                    detail: "移动端不能自行创建 TUN，请由宿主导入 fd（Network Extension / VpnService，TAROMESH_WIREGUARD_FD）或使用 memory 后端"
                        .to_owned(),
                });
            }
            // 移动端（iOS / Android）：TUN 由宿主 App 创建，fd 传进来。
            TunBackend::TunFd => {
                #[cfg(unix)]
                {
                    let transport = IceTransport::new();
                    let fd = std::env::var("TAROMESH_WIREGUARD_FD")
                        .ok()
                        .and_then(|value| value.trim().parse::<i32>().ok())
                        .ok_or_else(|| TunCreateError::Failed {
                            detail: "TAROMESH_WIREGUARD_FD 未设置或不是合法 fd".to_owned(),
                        })?;
                    let mtu = std::env::var("TAROMESH_WIREGUARD_MTU")
                        .ok()
                        .and_then(|value| value.trim().parse::<u16>().ok())
                        .unwrap_or(1280);
                    let system = SystemTunnel::create_from_fd(
                        interface_name,
                        &keys,
                        listen_port,
                        transport.clone(),
                        fd,
                        mtu,
                    )
                    .await?;
                    self.replay_ice_routes(&transport);
                    *self.ice_transport.lock().expect("ICE transport 锁中毒") = Some(transport);
                    (TunBackend::TunFd.as_str(), TunnelInner::System(system))
                }
                #[cfg(not(unix))]
                {
                    return Err(TunCreateError::Failed {
                        detail: "TUN fd 后端仅支持 Unix 平台（iOS / Android）".to_owned(),
                    });
                }
            }
        };

        let iface_name = match &inner {
            TunnelInner::System(system) => system.iface().to_owned(),
            TunnelInner::Memory(_) => String::new(),
        };
        let status = WireGuardStatus::Running {
            backend: backend_name,
            iface: iface_name,
            virtual_ip: format!("{virtual_ip}/{}", exinfo.virtual_ip_prefix_len()),
            listen_port,
            public_key: keys.public_key_base64(),
        };
        *self.tunnel.lock().await = Some(RunningTunnel {
            status: status.clone(),
            inner,
            memory_peers: StdMutex::new(HashSet::new()),
        });
        info!(
            backend = backend_name,
            %virtual_ip,
            listen_port,
            public_key = %keys.public_key_base64(),
            "WireGuard 隧道已启动"
        );
        Ok(status)
    }

    /// 把握手得到的对端加入隧道（内存后端只记录，真实后端落到 gotatun）。
    pub async fn apply_peer(
        &self,
        public_key: &str,
        virtual_ip: &str,
        endpoint: Option<SocketAddr>,
        extra_allowed: &[String],
    ) -> anyhow::Result<()> {
        let key = super::Key::from_base64(public_key)?;
        let peer_key = gotatun::x25519::PublicKey::from(*key.as_bytes());
        // 对端虚拟 IP 来自 exinfo，可能是 `100.76.63.230/10` 这种 CIDR 形态；
        let bare_ip = virtual_ip.split('/').next().unwrap_or(virtual_ip).trim();
        let mut allowed: Vec<IpNetwork> = Vec::new();
        allowed.push(
            format!("{bare_ip}/32")
                .parse()
                .map_err(|error| anyhow::anyhow!("对端虚拟 IP 无法转成 CIDR: {error}"))?,
        );
        for network in extra_allowed {
            if let Ok(network) = network.parse::<IpNetwork>() {
                allowed.push(network);
            } else {
                warn!(%network, "忽略无法解析的 allowips 网段");
            }
        }
        allowed.sort_by_key(|network| network.to_string());
        allowed.dedup();

        let mut peer = gotatun::device::Peer::new(peer_key).with_allowed_ips(allowed.clone());
        // 25s keepalive：双端都在 NAT/UDPSocket 后面时把映射维持住。
        peer.keepalive = Some(25);
        if let Some(endpoint) = endpoint {
            peer = peer.with_endpoint(endpoint);
        }

        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            anyhow::bail!("WireGuard 隧道未启动（检查启动日志里的 TUN/权限错误）");
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => {
                tunnel
                    .memory_peers
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .insert(public_key.to_owned());
                info!(
                    peer_ip = %bare_ip,
                    ?endpoint,
                    ?allowed,
                    "[WireGuard] memory 后端：已记录对端（不实际转发）"
                );
                Ok(())
            }
            TunnelInner::System(system) => {
                system
                    .apply_peer(peer)
                    .await
                    .map_err(|error| anyhow::anyhow!(error))?;
                for network in &allowed {
                    if let Err(error) = system.ensure_route(network) {
                        warn!(%error, %network, "WireGuard 额外网段路由失败");
                    }
                }
                info!(
                    peer_ip = %bare_ip,
                    ?endpoint,
                    ?allowed,
                    iface = system.iface(),
                    "[WireGuard] 对端已加入隧道"
                );
                Ok(())
            }
        }
    }

    /// 从隧道中移除一个组网对端（用户“断开组网”或对端退出时）。
    ///
    /// `known_networks` 是本机为该对端配置/生效过的允许网段（允许网段 + 中转
    /// 回程）。删除对端时除了移除虚拟 IP 的 /32，还必须释放这些网络在本机的
    /// 系统路由；否则 WireGuard 对端已不存在，流量仍会被路由进 TUN 黑洞。
    pub async fn remove_peer(
        &self,
        public_key: &str,
        virtual_ip: &str,
        known_networks: &[String],
    ) -> anyhow::Result<()> {
        let key = super::Key::from_base64(public_key)?;
        let peer_key = gotatun::x25519::PublicKey::from(*key.as_bytes());
        let bare_ip = virtual_ip.split('/').next().unwrap_or(virtual_ip).trim();
        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            return Ok(());
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => {
                tunnel
                    .memory_peers
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(public_key);
                info!(%bare_ip, "[WireGuard] memory 后端：已移除对端（不实际转发）");
                Ok(())
            }
            TunnelInner::System(system) => {
                let peers = system.peers_allowed_ips().await;
                let applied = peers
                    .iter()
                    .find(|(key, _)| *key == peer_key)
                    .map(|(_, allowed)| allowed.as_slice())
                    .unwrap_or(&[]);
                let still_used: Vec<IpNetwork> = peers
                    .iter()
                    .filter(|(key, _)| *key != peer_key)
                    .flat_map(|(_, allowed)| allowed.iter().copied())
                    .collect();
                let virtual_cidr = format!("{bare_ip}/32").parse::<IpNetwork>().ok();
                let release =
                    routes_to_release(applied, known_networks, virtual_cidr.as_ref(), &still_used);
                system
                    .remove_peer(peer_key)
                    .await
                    .map_err(|error| anyhow::anyhow!(error))?;
                for network in &release {
                    if let Err(error) = system.remove_route(network) {
                        debug!(%error, %network, "清理组网对端路由失败");
                    }
                }
                info!(
                    peer_ip = %bare_ip,
                    iface = system.iface(),
                    released = release.len(),
                    "[WireGuard] 对端已从隧道移除"
                );
                Ok(())
            }
        }
    }

    /// 按用户的"允许 IP 网段"设置整体替换某对端的 AllowedIPs。
    pub async fn update_peer_allowed_ips(
        &self,
        public_key: &str,
        virtual_ip: &str,
        previous: &[String],
        networks: &[String],
        protected: &[String],
    ) -> anyhow::Result<()> {
        let key = super::Key::from_base64(public_key)?;
        let peer_key = gotatun::x25519::PublicKey::from(*key.as_bytes());
        let bare_ip = virtual_ip.split('/').next().unwrap_or(virtual_ip).trim();
        let mut allowed: Vec<IpNetwork> = Vec::new();
        allowed.push(
            format!("{bare_ip}/32")
                .parse()
                .map_err(|error| anyhow::anyhow!("对端虚拟 IP 无法转成 CIDR: {error}"))?,
        );
        for network in networks {
            match network.parse::<IpNetwork>() {
                Ok(network) => allowed.push(network),
                Err(error) => warn!(%network, %error, "忽略无法解析的 allowips 网段"),
            }
        }
        allowed.sort_by_key(|network| network.to_string());
        allowed.dedup();

        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            anyhow::bail!("WireGuard 隧道未启动（检查启动日志里的 TUN/权限错误）");
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => {
                info!(
                    peer_ip = %bare_ip,
                    ?allowed,
                    "[WireGuard] memory 后端：已更新对端允许网段（不实际转发）"
                );
                Ok(())
            }
            TunnelInner::System(system) => {
                system
                    .set_peer_allowed_ips(peer_key, allowed.clone())
                    .await
                    .map_err(|error| anyhow::anyhow!(error))?;
                for network in &allowed {
                    if let Err(error) = system.ensure_route(network) {
                        warn!(%error, %network, "WireGuard 额外网段路由失败");
                    }
                }
                // 被移除的网段：连系统路由一起删，避免「界面已清空但
                let virtual_cidr = format!("{bare_ip}/32");
                let kept: std::collections::HashSet<String> =
                    allowed.iter().map(ToString::to_string).collect();
                for old in previous {
                    let Ok(network) = old.parse::<IpNetwork>() else {
                        continue;
                    };
                    let text = network.to_string();
                    if !should_remove_old_route(&text, &virtual_cidr, &kept, protected) {
                        if protected.iter().any(|cidr| cidr.trim() == text) {
                            debug!(%text, "保留其它直连对端的 /32 路由");
                        }
                        continue;
                    }
                    if let Err(error) = system.remove_route(&network) {
                        debug!(%error, %network, "清理旧允许网段路由失败");
                    }
                }
                info!(
                    peer_ip = %bare_ip,
                    ?allowed,
                    iface = system.iface(),
                    "[WireGuard] 对端允许网段已更新"
                );
                Ok(())
            }
        }
    }

    /// 显式开启组网中转所需的 IPv4 转发。
    pub async fn enable_transit_forwarding(&self) -> anyhow::Result<bool> {
        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            anyhow::bail!("WireGuard 隧道未启动，无法开启中转转发");
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => Ok(false),
            TunnelInner::System(system) => {
                system
                    .enable_ip_forwarding()
                    .map_err(|error| anyhow::anyhow!(error))?;
                Ok(true)
            }
        }
    }

    /// 各对端的累计收发字节 `(公钥 base64, 收到, 发出)`；memory 后端返回空。
    pub async fn peer_traffic(&self) -> Vec<(String, u64, u64)> {
        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            return Vec::new();
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => Vec::new(),
            TunnelInner::System(system) => system
                .peer_traffic()
                .await
                .into_iter()
                .map(|(public_key, rx, tx)| {
                    (
                        super::Key::from_bytes(*public_key.as_bytes()).to_base64(),
                        rx,
                        tx,
                    )
                })
                .collect(),
        }
    }

    /// 这个公钥对应的对端是否仍然配置在当前隧道里。
    pub async fn has_peer(&self, public_key: &str) -> bool {
        let Ok(wanted) = super::Key::from_base64(public_key) else {
            return false;
        };
        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            return false;
        };
        match &tunnel.inner {
            TunnelInner::Memory(_) => tunnel
                .memory_peers
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .contains(public_key.trim()),
            TunnelInner::System(system) => system
                .peer_traffic()
                .await
                .iter()
                .any(|(key, _, _)| key.as_bytes() == wanted.as_bytes()),
        }
    }

    /// 停止当前隧道（幂等）。
    pub async fn stop(&self) {
        let tunnel = self.tunnel.lock().await.take();
        if let Some(tunnel) = tunnel {
            tunnel.shutdown().await;
            *self.ice_transport.lock().expect("ICE transport 锁中毒") = None;
            info!("WireGuard 隧道已停止");
        }
    }

    /// 按 QUIC DATAGRAM 上限调整 TUN MTU（只在系统后端生效）。
    pub async fn set_mtu(&self, mtu: u16) {
        let tunnel = self.tunnel.lock().await;
        let Some(tunnel) = tunnel.as_ref() else {
            return;
        };
        if let TunnelInner::System(system) = &tunnel.inner {
            match system.set_mtu(mtu) {
                Ok(()) => info!(%mtu, "WireGuard 接口 MTU 已按 DATAGRAM 上限调整"),
                Err(error) => warn!(%error, %mtu, "调整 WireGuard 接口 MTU 失败"),
            }
        }
    }

    /// 隧道是否在运行。
    pub async fn is_running(&self) -> bool {
        self.tunnel.lock().await.is_some()
    }
}

/// `_wireguard` 服务的构建/更新意图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireGuardServicePlan {
    /// 首次：新增一条 `_wireguard` 被动服务。
    Create {
        /// 本地占位 ID；真正的全局 ID 要等服务端签发（阶段一要求：
        local_id: String,
        password: String,
        port: u16,
        exinfo: WireGuardExInfo,
    },
    /// 恢复：既有服务在跑，更新监听端口后重启。
    Update {
        /// 服务端签发过的全局 ID。
        service_id: String,
        port: u16,
        exinfo: WireGuardExInfo,
    },
}

/// 规划首次启动：给定本地 ID、密钥与端口，产出新增意图。
pub fn plan_create(
    local_id: &str,
    keys: &KeyPair,
    virtual_ip: &str,
    password: &str,
    port: u16,
) -> WireGuardServicePlan {
    WireGuardServicePlan::Create {
        local_id: local_id.to_owned(),
        password: password.to_owned(),
        port,
        exinfo: WireGuardExInfo::new(virtual_ip, keys),
    }
}

/// 规划恢复：给定既有服务与其 `exinfo`，产出更新意图。
pub fn plan_restore(service_id: &str, exinfo: WireGuardExInfo, port: u16) -> WireGuardServicePlan {
    WireGuardServicePlan::Update {
        service_id: service_id.to_owned(),
        port,
        exinfo,
    }
}

/// 在既有被动服务列表里找出 `_wireguard`（若有）。
pub fn find_wireguard_service<'a, I>(services: I) -> Option<&'a crate::storage::PassiveService>
where
    I: IntoIterator<Item = &'a crate::storage::PassiveService>,
{
    services
        .into_iter()
        .find(|service| is_wireguard_service(&service.name))
}

/// 组网服务是否应当被禁止用户手动改删。
pub fn is_protected_service(name: &str) -> bool {
    is_wireguard_service(name)
}

/// 端口可用性提示：WireGuard 监听端口必须与本机其它服务不冲突。
pub fn describe_port_conflict(port: u16) -> String {
    if port == 0 {
        "监听端口为 0：未实际绑定".to_owned()
    } else {
        format!("WireGuard 监听端口 {port}")
    }
}

/// 记录一次降级（真实设备不可用时）。
pub fn log_backend_fallback(backend: TunBackend, error: &TunCreateError) {
    warn!(
        backend = backend.as_str(),
        error = %error,
        "WireGuard 真实 TUN 设备不可用；请以管理员身份运行以启用真实隧道"
    );
}

/// 删除某个对端时需要从系统路由表移除的网段。
///
/// 取“设备里该对端实际生效的 AllowedIPs”、“调用方记录的已配置网段”和虚拟
/// IP /32 的并集，再剔除仍被其它对端使用的网段。这样既能释放断开后残留的
/// 允许网段路由，也不会误删仍服务于直连/中转其它对端的路由。
fn routes_to_release(
    applied: &[IpNetwork],
    known: &[String],
    virtual_cidr: Option<&IpNetwork>,
    still_used: &[IpNetwork],
) -> Vec<IpNetwork> {
    let mut candidates: BTreeMap<String, IpNetwork> = BTreeMap::new();
    if let Some(network) = virtual_cidr {
        candidates.insert(network.to_string(), *network);
    }
    for network in applied {
        candidates.insert(network.to_string(), *network);
    }
    for text in known {
        if let Ok(network) = text.parse::<IpNetwork>() {
            candidates.insert(network.to_string(), network);
        }
    }
    let kept: HashSet<String> = still_used.iter().map(ToString::to_string).collect();
    candidates
        .into_iter()
        .filter(|(text, _)| !kept.contains(text))
        .map(|(_, network)| network)
        .collect()
}

/// 便于上层判断能否继续提供服务。
fn should_remove_old_route(
    text: &str,
    virtual_cidr: &str,
    kept: &std::collections::HashSet<String>,
    protected: &[String],
) -> bool {
    if text == virtual_cidr || kept.contains(text) {
        return false;
    }
    !protected.iter().any(|cidr| cidr.trim() == text)
}

pub fn is_system_name(name: &str) -> bool {
    name.trim() == WIREGUARD_SERVICE_NAME
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{service_state, PassiveService};

    fn passive(name: &str) -> PassiveService {
        PassiveService {
            id: "svc-1".into(),
            name: name.into(),
            proto: "udp".into(),
            localaddr: "127.0.0.1".into(),
            localport: 51820,
            password: "pw".into(),
            is_published: true,
            state: service_state::LISTENING.into(),
            exinfo: String::new(),
        }
    }

    #[tokio::test]
    async fn memory_backend_starts_and_stops() {
        let runtime = WireGuardRuntime::new(TunBackend::Memory);
        assert_eq!(runtime.status().await, WireGuardStatus::Stopped);

        let keys = KeyPair::generate();
        let exinfo = WireGuardExInfo::new("100.64.0.7/10", &keys);
        let status = runtime
            .start(&exinfo, 51820, "rbtest")
            .await
            .expect("内存后端应能启动");
        match status {
            WireGuardStatus::Running {
                backend,
                iface,
                virtual_ip,
                listen_port,
                public_key,
            } => {
                assert_eq!(backend, "memory");
                assert!(iface.is_empty(), "memory 后端没有系统接口");
                assert_eq!(virtual_ip, "100.64.0.7/10");
                assert_eq!(listen_port, 51820);
                assert_eq!(public_key, keys.public_key_base64());
            }
            other => panic!("应处于运行态，实际: {other:?}"),
        }
        assert!(runtime.is_running().await);

        runtime.stop().await;
        assert_eq!(runtime.status().await, WireGuardStatus::Stopped);
        assert!(!runtime.is_running().await);
    }

    #[tokio::test]
    async fn restart_replaces_previous_tunnel() {
        let runtime = WireGuardRuntime::new(TunBackend::Memory);
        let keys = KeyPair::generate();
        let exinfo = WireGuardExInfo::new("100.64.0.7/10", &keys);
        runtime.start(&exinfo, 1111, "rbtest").await.expect("首次");
        // 端口每次随机：直接 start 必须顶掉旧隧道而不是并存。
        runtime.start(&exinfo, 2222, "rbtest").await.expect("二次");
        match runtime.status().await {
            WireGuardStatus::Running { listen_port, .. } => assert_eq!(listen_port, 2222),
            other => panic!("应使用新端口，实际: {other:?}"),
        }
    }

    #[tokio::test]
    async fn invalid_identity_is_rejected_before_device_creation() {
        let runtime = WireGuardRuntime::new(TunBackend::Memory);
        let mut exinfo = WireGuardExInfo::new("100.64.0.7/10", &KeyPair::generate());
        exinfo.private_key = String::new();
        let error = runtime
            .start(&exinfo, 51820, "rbtest")
            .await
            .expect_err("缺私钥必须失败");
        assert!(matches!(error, TunCreateError::BackendMismatch { .. }));
        assert!(!runtime.is_running().await, "失败后不应留下半启动状态");
    }

    #[tokio::test]
    async fn stop_is_idempotent() {
        let runtime = WireGuardRuntime::new(TunBackend::Memory);
        runtime.stop().await;
        runtime.stop().await;
        assert_eq!(runtime.status().await, WireGuardStatus::Stopped);
    }

    #[test]
    fn plan_create_carries_identity_and_port() {
        let keys = KeyPair::generate();
        match plan_create("_wireguard-local", &keys, "100.64.0.9/10", "secret", 31820) {
            WireGuardServicePlan::Create {
                local_id,
                password,
                port,
                exinfo,
            } => {
                assert_eq!(local_id, "_wireguard-local");
                assert_eq!(password, "secret");
                assert_eq!(port, 31820);
                assert_eq!(exinfo.public_key, keys.public_key_base64());
            }
            other => panic!("应是新增计划，实际: {other:?}"),
        }
    }

    #[test]
    fn plan_restore_keeps_identity_and_swaps_port() {
        let keys = KeyPair::generate();
        let exinfo = WireGuardExInfo::new("100.64.0.9/10", &keys);
        match plan_restore("987654321", exinfo.clone(), 40001) {
            WireGuardServicePlan::Update {
                service_id,
                port,
                exinfo: kept,
            } => {
                assert_eq!(service_id, "987654321");
                assert_eq!(port, 40001, "端口应更新为本次随机端口");
                assert_eq!(kept, exinfo, "身份必须原样恢复");
            }
            other => panic!("应是更新计划，实际: {other:?}"),
        }
    }

    #[test]
    fn finds_wireguard_service_among_others() {
        let normal = passive("my-service");
        let wg = passive(WIREGUARD_SERVICE_NAME);
        let services = vec![normal.clone(), wg];
        let found = find_wireguard_service(services.iter()).expect("应能识别内置服务");
        assert_eq!(found.name, WIREGUARD_SERVICE_NAME);
        assert!(find_wireguard_service([normal].iter()).is_none());
    }

    #[test]
    fn protected_service_flag_matches_wireguard_only() {
        assert!(is_protected_service("_wireguard"));
        assert!(!is_protected_service("my-service"));
        assert!(is_system_name("_wireguard"));
    }

    #[test]
    fn port_description_is_informative() {
        assert!(describe_port_conflict(0).contains("未实际绑定"));
        assert!(describe_port_conflict(51820).contains("51820"));
    }

    /// 中转→直连切换时，清理“本对端旧网段”不能删掉其它直连对端的 /32 路由。
    #[test]
    fn old_route_cleanup_keeps_other_direct_peer_route() {
        let kept: std::collections::HashSet<String> =
            ["100.117.65.240/32".to_owned()].into_iter().collect();
        let protected = vec!["100.91.135.176/32".to_owned()];

        // 本对端自己的虚拟 IP：永远保留。
        assert!(!should_remove_old_route(
            "100.113.168.3/32",
            "100.113.168.3/32",
            &kept,
            &protected
        ));
        // 仍在 allowed 列表里：保留。
        assert!(!should_remove_old_route(
            "100.117.65.240/32",
            "100.113.168.3/32",
            &kept,
            &protected
        ));
        // 另一个存活直连对端的 /32：保留（回归用例）。
        assert!(!should_remove_old_route(
            "100.91.135.176/32",
            "100.113.168.3/32",
            &kept,
            &protected
        ));
        // 既不保留也不受保护的中转网段：删除。
        assert!(should_remove_old_route(
            "100.79.111.35/32",
            "100.113.168.3/32",
            &kept,
            &protected
        ));
    }

    /// 回归：断开组网时，该对端所有不再被其它对端使用的 AllowedIPs 都必须
    /// 释放；仍被其它对端使用的路由（含共享虚拟 IP）必须保留。
    #[test]
    fn property_disconnect_releases_all_unshared_allowed_routes() {
        let cases: [(&[&str], &[&str], &[&str], &str); 5] = [
            (
                &["100.64.0.9/32", "198.18.10.0/24", "10.20.0.0/16"],
                &["198.18.10.0/24", "198.18.10.0/24"],
                &[],
                "100.64.0.9/32",
            ),
            (
                &["100.64.0.9/32", "198.18.10.0/24"],
                &["198.18.11.0/24"],
                &["198.18.10.0/24"],
                "100.64.0.9/32",
            ),
            (
                &[],
                &["172.16.0.0/12", "198.18.20.0/24"],
                &["100.64.0.9/32"],
                "100.64.0.9/32",
            ),
            (
                &["100.64.0.9/32", "10.0.0.0/8", "10.0.0.0/8"],
                &[],
                &["100.64.0.9/32"],
                "100.64.0.9/32",
            ),
            (
                &["198.18.30.0/24"],
                &["198.18.30.0/24", "198.18.31.0/24"],
                &["198.18.30.0/24", "198.18.31.0/24"],
                "100.64.0.9/32",
            ),
        ];
        for (applied, known, still_used, virtual_text) in cases {
            let applied: Vec<IpNetwork> =
                applied.iter().map(|text| text.parse().unwrap()).collect();
            let known: Vec<String> = known.iter().map(|text| (*text).to_owned()).collect();
            let still_used: Vec<IpNetwork> = still_used
                .iter()
                .map(|text| text.parse().unwrap())
                .collect();
            let virtual_cidr: IpNetwork = virtual_text.parse().unwrap();
            let release = routes_to_release(&applied, &known, Some(&virtual_cidr), &still_used);
            let released: HashSet<String> = release.iter().map(ToString::to_string).collect();
            assert_eq!(
                released.len(),
                release.len(),
                "同一网段只应删除一次: {release:?}"
            );

            let mut expected: HashSet<String> = applied
                .iter()
                .chain(
                    known
                        .iter()
                        .map(|text| text.parse::<IpNetwork>().unwrap())
                        .collect::<Vec<_>>()
                        .iter(),
                )
                .map(ToString::to_string)
                .collect();
            expected.insert(virtual_cidr.to_string());
            let protected: HashSet<String> = still_used.iter().map(ToString::to_string).collect();
            for network in &expected {
                assert_eq!(
                    released.contains(network),
                    !protected.contains(network),
                    "网段 {network} 的释放结果不正确"
                );
            }
            for network in &released {
                assert!(
                    expected.contains(network),
                    "不得释放未配置过的路由 {network}"
                );
            }
        }
    }
}
