//! 动态服务调度器：统一管理发布服务（Ngrok 模式）与被动服务

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio::sync::{mpsc, Mutex};

use crate::storage::{
    service_state, AccessDeniedReason, AccessService, Database, PassiveService, PublishService,
};
use tracing::{info, warn};

/// 当前 Unix 秒。列表的 `updated_at` 用它（内存镜像与数据库保持同一口径）。
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or_default()
}

/// 访问入口本地端口的 +1 重试上限：从请求端口起逐个递增，直到绑定成功。
pub const MAX_PORT_BIND_ATTEMPTS: u32 = 32;

/// 节点类型：Server 节点（可承接发布服务）与普通节点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeType {
    /// `server` 类型节点：对外提供发布入口。
    Server,
    /// 普通节点（`node`）：不是发布入口的承载体。
    Node,
}

impl NodeType {
    /// 类型名（与服务端返回的字符串一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            NodeType::Server => common::NODE_TYPE_SERVER,
            NodeType::Node => common::NODE_TYPE_NODE,
        }
    }

    /// 按服务端返回的类型名解析；未知取值按普通节点处理（fail-closed：
    pub fn parse(value: &str) -> NodeType {
        if value.trim().eq_ignore_ascii_case(common::NODE_TYPE_SERVER) {
            NodeType::Server
        } else {
            NodeType::Node
        }
    }
}

/// 节点类型查询器：把 `peer_id` 批量解析成节点类型。
pub trait NodeTypeResolver: Send + Sync {
    /// 批量解析；查询失败的 peer 不出现在结果里（调用方按"类型未知"处理）。
    fn resolve_many(
        &self,
        peer_ids: Vec<String>,
    ) -> BoxFuture<'static, anyhow::Result<HashMap<String, NodeType>>>;
}

/// 生命周期阶段：把"操作动作"与"状态"分开反馈。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecyclePhase {
    /// 正在启动（新增后首启 / 修改后重启 / 恢复）。
    Starting,
    /// 已启动完成。
    Started,
    /// 正在停止（删除前 / 修改前的安全停机）。
    Stopping,
    /// 已停止完成。
    Stopped,
    /// 操作失败（启动或停止失败）。
    Failed,
}

impl LifecyclePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            LifecyclePhase::Starting => "Starting",
            LifecyclePhase::Started => "Started",
            LifecyclePhase::Stopping => "Stopping",
            LifecyclePhase::Stopped => "Stopped",
            LifecyclePhase::Failed => "Failed",
        }
    }
}

/// 生命周期事件：在 `ServiceEvent` 之外独立一路，描述"动作"而非"状态"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEvent {
    Passive {
        service_id: String,
        name: String,
        phase: LifecyclePhase,
        reason: String,
        detail: String,
    },
    Publish {
        service_id: String,
        name: String,
        phase: LifecyclePhase,
        reason: String,
        detail: String,
    },
    Access {
        service_id: i64,
        passive_service_id: String,
        phase: LifecyclePhase,
        reason: String,
        detail: String,
    },
}

/// 被动服务状态变更事件（访客接入/断开/密码错误/黑名单拒绝）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassiveEvent {
    pub service_id: String,
    pub name: String,
    /// 触发事件的远端 Peer（访客）；无远端上下文时为空。
    pub remote_peer_id: Option<String>,
    pub state: String,
}

/// 发布服务状态变更事件（发布成功/断开/对端离线/黑名单/认证失败）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishEvent {
    pub service_id: String,
    pub name: String,
    pub target_peer_id: String,
    pub state: String,
}

/// 访问服务状态变更事件（ToDesk 访客侧）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessEvent {
    pub service_id: i64,
    pub passive_service_id: String,
    pub local_port: i64,
    pub state: String,
    /// 目标被动服务的托管 Peer（路由查询结果）；未解析到时为空。
    pub target_peer_id: Option<String>,
}

/// 统一的服务事件信封。
#[derive(Debug, Clone, PartialEq)]
pub enum ServiceEvent {
    Passive(PassiveEvent),
    Publish(PublishEvent),
    Access(AccessEvent),
    /// 生命周期动作事件（新增/修改/删除的启动与停止过程）。
    Lifecycle(LifecycleEvent),
    /// 带宽统计反馈（阶段一，按可配置间隔周期产出）。
    Bandwidth(crate::bandwidth::BandwidthSample),
    /// 核心事件循环产生的审计事件（P2P 隧道建立/断开等）。
    Audit(shared_control::commercial::AuditEvent),
    /// **Peer ID 冲突**：本端想用的 ID 已被另一条连接占用。
    PeerIdConflict {
        /// 冲突的 ID。
        peer_id: String,
        message: String,
    },
    /// **注册被服务端拒绝**（重连或运行期）：连接未完成注册，后续中转
    RegistrationRejected {
        /// 面向用户的友好文案（含恢复建议，必要时附支持联系方式）。
        message: String,
    },
}

/// 访问服务的路由解析结果：`passive_service_id` → 托管 Peer。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessRoute {
    /// `access_services.id`（自增主键）。
    pub id: i64,
    /// 托管该被动服务的 Peer。
    pub peer_id: String,
    /// Web-Server 记录的托管方虚拟 IP（分配真源；空 = 未知/旧服务端）。
    pub virtual_ip: String,
}

/// 对端发布请求的裁决结果（Ngrok 模式）；实际的监听创建与应答由主循环执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishAction {
    Reject {
        service_id: String,
        reason: String,
    },
    /// 接受：`port` 为**对端请求的入口端口**（0 = 由本端绑定随机端口）。
    Accept {
        service_id: String,
        name: String,
        proto: String,
        port: u16,
    },
}

/// 访客连接请求的裁决结果（ToDesk 模式）；应答帧由主循环发送。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectAction {
    /// 接受：访客已登记为该被动服务的合法接入方，随后可按 `service_id`
    Accept {
        service_id: String,
        name: String,
        proto: String,
        localaddr: String,
        localport: u16,
    },
    /// 拒绝：服务不存在 / 密码错误 / 访客在黑名单中。
    Reject { service_id: String, reason: String },
}

#[derive(Debug)]
struct ManagerState {
    passive: HashMap<String, PassiveService>,
    publish: HashMap<String, PublishService>,
    /// 访问服务（自增主键为键）：本端作为访客访问对端托管的被动服务。
    access: HashMap<i64, AccessService>,
    /// 访问路由缓存：`access_services.id` → 托管 Peer（Web-Server 查询）。
    access_routes: HashMap<i64, String>,
    /// 访问路由对应的托管方虚拟 IP：`peer_id` → Web-Server 分配真源。
    peer_virtual_ips: HashMap<String, String>,
    /// 已通过密码校验、当前接入各被动服务的访客 Peer（多 Peer 并发接入）。
    visitors: HashMap<String, HashSet<String>>,
    /// 已知节点类型：`peer_id` → `server` / `node`（服务端查询结果）。
    node_types: HashMap<String, NodeType>,
    callbacks: Vec<mpsc::Sender<ServiceEvent>>,
}

/// 服务管理器；内部状态可克隆共享（`Clone` 为浅引用）。
fn compose_served_domains(cname: &str, custom_domains: &str, bases: &[String]) -> Vec<String> {
    let mut domains = Vec::new();
    let cname = cname.trim().trim_matches('.').to_ascii_lowercase();
    if !cname.is_empty() {
        for base in bases {
            let base = base.trim().trim_matches('.').to_ascii_lowercase();
            if !base.is_empty() {
                domains.push(format!("{cname}.{base}"));
            }
        }
    }
    domains.extend(
        custom_domains
            .split(',')
            .map(|domain| domain.trim().trim_matches('.').to_ascii_lowercase())
            .filter(|domain| !domain.is_empty()),
    );
    domains.sort();
    domains.dedup();
    domains
}

#[derive(Clone)]
pub struct ServiceManager {
    database: Arc<Database>,
    state: Arc<Mutex<ManagerState>>,
    /// 节点类型查询器（发布目标必须是 server 类型节点）。
    resolver: Arc<Mutex<Option<Arc<dyn NodeTypeResolver>>>>,
    /// HTTP/HTTPS 发布：短 CNAME → 本机回环后端端口。
    http_routes: Arc<std::sync::RwLock<HashMap<String, u16>>>,
    /// HTTP/HTTPS 发布：用户自定义完整域名 → 本机回环后端端口。
    /// 数据面按 Host 查表，命中后不再走泛域名解析。
    custom_routes: Arc<std::sync::RwLock<HashMap<String, u16>>>,
    /// 泛域名根（例如 abc.com），用于展示和 PublishAck。
    http_domain: Arc<std::sync::RwLock<String>>,
    /// 服务器节点自己的域名（[Server] domain）。客户端发布服务绑定的
    /// 自定义域名不能落在它（或其子域名）下；服务器自己发布到本机除外。
    server_domain: Arc<std::sync::RwLock<String>>,
    /// 泛域名入口实际监听的对外端口（PublishAck 用来补全访问地址）。
    public_http_port: Arc<std::sync::RwLock<Option<u16>>>,
    public_https_port: Arc<std::sync::RwLock<Option<u16>>>,
    /// 本节点是否具备 HTTP/HTTPS 泛域名入口；没有 clientd server 模块时
    http_publish_enabled: Arc<std::sync::RwLock<bool>>,
    /// HTTPS 入口是否真的启动（证书缺失时只保留明文 HTTP）。
    https_publish_enabled: Arc<std::sync::RwLock<bool>>,
    /// 内网穿透（发布服务）模块总开关。关闭时发布相关的所有入口都返回
    publish_module_enabled: Arc<AtomicBool>,
    /// 组网（WireGuard）模块总开关。关闭时不再参与组网：拒绝新的组网
    wireguard_module_enabled: Arc<AtomicBool>,
    /// 远程桌面是否允许多个控制器同时接入（`[Rdp] allow_multiple=1`）。
    rdp_allow_multiple: Arc<AtomicBool>,
    /// 官方 Server 的 peer_id（归属内置 `system_server` 账号）。
    official_servers: Arc<std::sync::RwLock<HashSet<String>>>,
    /// 本端 Peer ID。发布目标等于它 = 发布到本机（本地端口转发）。
    own_peer_id: Arc<std::sync::RwLock<String>>,
    /// 本进程是否具备 Server 节点能力（clientd）。只有它能接受“发布到本机”。
    server_node_enabled: Arc<AtomicBool>,
}

impl ServiceManager {
    /// 从 SQLite 加载全部服务记录并建立管理器。
    pub async fn new(database: Database) -> anyhow::Result<Self> {
        let passive = database
            .list_passive_services()
            .await?
            .into_iter()
            .map(|service| (service.id.clone(), service))
            .collect();
        let publish = database
            .list_publish_services()
            .await?
            .into_iter()
            .map(|service| (service.id.clone(), service))
            .collect();
        let access = database
            .list_access_services()
            .await?
            .into_iter()
            .map(|service| (service.id, service))
            .collect();
        Ok(Self {
            database: Arc::new(database),
            state: Arc::new(Mutex::new(ManagerState {
                passive,
                publish,
                access,
                access_routes: HashMap::new(),
                peer_virtual_ips: HashMap::new(),
                visitors: HashMap::new(),
                node_types: HashMap::new(),
                callbacks: Vec::new(),
            })),
            resolver: Arc::new(Mutex::new(None)),
            http_routes: Arc::new(std::sync::RwLock::new(HashMap::new())),
            custom_routes: Arc::new(std::sync::RwLock::new(HashMap::new())),
            http_domain: Arc::new(std::sync::RwLock::new(String::new())),
            server_domain: Arc::new(std::sync::RwLock::new(String::new())),
            public_http_port: Arc::new(std::sync::RwLock::new(None)),
            public_https_port: Arc::new(std::sync::RwLock::new(None)),
            http_publish_enabled: Arc::new(std::sync::RwLock::new(false)),
            https_publish_enabled: Arc::new(std::sync::RwLock::new(false)),
            publish_module_enabled: Arc::new(AtomicBool::new(true)),
            wireguard_module_enabled: Arc::new(AtomicBool::new(true)),
            rdp_allow_multiple: Arc::new(AtomicBool::new(false)),
            official_servers: Arc::new(std::sync::RwLock::new(HashSet::new())),
            own_peer_id: Arc::new(std::sync::RwLock::new(String::new())),
            server_node_enabled: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 记录本端 Peer ID：发布目标等于它时走本地端口转发（不建 P2P 通道）。
    pub fn set_own_peer_id(&self, peer_id: impl Into<String>) {
        if let Ok(mut slot) = self.own_peer_id.write() {
            *slot = peer_id.into();
        }
    }

    /// 本端 Peer ID（未设置时为空串）。
    pub fn own_peer_id(&self) -> String {
        self.own_peer_id
            .read()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    /// 设置本进程是否具备 Server 节点能力（只有 `clientd` 会置 true）。
    pub fn set_server_node_enabled(&self, enabled: bool) {
        self.server_node_enabled.store(enabled, Ordering::Relaxed);
    }

    /// 本进程是否可作为 Server 节点承接发布（含“发布到本机”）。
    pub fn server_node_enabled(&self) -> bool {
        self.server_node_enabled.load(Ordering::Relaxed)
    }

    /// 发布目标是否就是本机（本地端口转发，无需 P2P 通道）。
    pub fn is_self_target(&self, peer_id: &str) -> bool {
        let own = self.own_peer_id();
        !own.is_empty() && own == peer_id.trim()
    }

    /// 设置组网（WireGuard）模块开关。只在启动阶段调用一次。
    pub fn set_wireguard_module_enabled(&self, enabled: bool) {
        self.wireguard_module_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// 组网（WireGuard）模块是否启用。
    pub fn wireguard_module_enabled(&self) -> bool {
        self.wireguard_module_enabled.load(Ordering::Relaxed)
    }

    /// 设置远程桌面是否允许多个控制器（只在启动阶段调用一次）。
    pub fn set_rdp_allow_multiple(&self, enabled: bool) {
        self.rdp_allow_multiple.store(enabled, Ordering::Relaxed);
    }

    /// 远程桌面是否允许多个控制器。
    pub fn rdp_allow_multiple(&self) -> bool {
        self.rdp_allow_multiple.load(Ordering::Relaxed)
    }

    /// 该访问记录是否属于远程桌面（ToDesk/RDP 控制器），而不是组网加入。
    fn is_rdp_access(service: &AccessService) -> bool {
        service.exinfo.contains("\"kind\":\"rdp\"")
    }

    /// 设置内网穿透（发布服务）模块开关。
    pub fn set_publish_module_enabled(&self, enabled: bool) {
        self.publish_module_enabled
            .store(enabled, Ordering::Relaxed);
    }

    /// 内网穿透（发布服务）模块是否启用。
    pub fn publish_module_enabled(&self) -> bool {
        self.publish_module_enabled.load(Ordering::Relaxed)
    }

    /// 更新「官方 Server」集合（归属 `system_server` 的 Peer）。
    pub fn set_official_servers(&self, ids: impl IntoIterator<Item = String>) {
        if let Ok(mut set) = self.official_servers.write() {
            set.clear();
            set.extend(ids);
        }
    }

    /// 当前已知的官方 Server 集合（克隆出去，避免持锁）。
    pub fn official_servers(&self) -> HashSet<String> {
        self.official_servers
            .read()
            .map(|set| set.clone())
            .unwrap_or_default()
    }

    /// 注入节点类型查询器（发布目标类型校验用）。
    pub async fn set_node_type_resolver(&self, resolver: Arc<dyn NodeTypeResolver>) {
        *self.resolver.lock().await = Some(resolver);
    }

    fn ensure_publish_module_enabled(&self) -> anyhow::Result<()> {
        if !self.publish_module_enabled() {
            anyhow::bail!("内网穿透（发布服务）已在设置中禁用；请在设置中启用并重启后台服务");
        }
        Ok(())
    }

    /// 校验发布目标必须是 `server` 类型节点。
    pub async fn ensure_publish_target_is_server(
        &self,
        remote_peer_id: &str,
    ) -> anyhow::Result<()> {
        let peer_id = remote_peer_id.trim();
        if peer_id.is_empty() {
            anyhow::bail!("PublishService 目标节点必须是 server 类型：目标节点为空");
        }
        // 发布到本机 = 本地端口转发：只要本进程具备 Server 节点能力即可，
        // 不需要经服务端查询节点类型，也不需要建立 P2P 通道。
        if self.is_self_target(peer_id) {
            if self.server_node_enabled() {
                return Ok(());
            }
            anyhow::bail!(
                "PublishService 目标节点必须是 server 类型：本机未以 Server 模式运行，不能作为发布目标（发布到本机等价于本地端口转发，需要 clientd）"
            );
        }
        let resolver = { self.resolver.lock().await.clone() };
        let Some(resolver) = resolver else {
            anyhow::bail!(
                "PublishService 目标节点必须是 server 类型：节点类型查询器不可用，无法校验 {peer_id}"
            );
        };
        let types = resolver
            .resolve_many(vec![peer_id.to_owned()])
            .await
            .map_err(|error| {
                anyhow::anyhow!(
                    "PublishService 目标节点必须是 server 类型：查询 {peer_id} 的节点类型失败（{error:#}）"
                )
            })?;
        match types.get(peer_id) {
            Some(NodeType::Server) => Ok(()),
            Some(NodeType::Node) => anyhow::bail!(
                "PublishService 目标节点必须是 server 类型：{peer_id} 不是 server 节点"
            ),
            None => anyhow::bail!(
                "PublishService 目标节点必须是 server 类型：无法确认 {peer_id} 的节点类型"
            ),
        }
    }

    /// 新增一条发布服务：先校验目标节点类型，再落库并更新内存镜像。
    pub async fn add_publish_service(&self, service: PublishService) -> anyhow::Result<String> {
        self.ensure_publish_module_enabled()?;
        self.ensure_publish_target_is_server(&service.remotepeerid)
            .await?;
        let mut service = service;
        service.updated_at = unix_now();
        let id = self.database.add_publish_service(&service).await?;
        self.state.lock().await.publish.insert(id.clone(), service);
        Ok(id)
    }

    /// 修改一条发布服务：先校验目标节点类型，再落库并更新内存镜像。
    pub async fn update_publish_service(
        &self,
        service: PublishService,
    ) -> anyhow::Result<Option<String>> {
        self.ensure_publish_module_enabled()?;
        self.ensure_publish_target_is_server(&service.remotepeerid)
            .await?;
        let mut service = service;
        service.updated_at = unix_now();
        let updated = self.database.update_publish_service(&service).await?;
        if let Some(id) = updated.as_ref() {
            self.state.lock().await.publish.insert(id.clone(), service);
        }
        Ok(updated)
    }

    /// 删除发布服务（数据库 + 内存镜像）。无记录时返回 false。
    pub async fn remove_publish_service(&self, service_id: &str) -> anyhow::Result<bool> {
        let removed = self.database.delete_publish_service(service_id).await?;
        self.state.lock().await.publish.remove(service_id);
        Ok(removed)
    }

    /// 停止/恢复发布服务。返回更新后的记录（不存在时 `None`）。
    pub async fn set_publish_enabled(
        &self,
        service_id: &str,
        enabled: bool,
    ) -> anyhow::Result<Option<PublishService>> {
        self.ensure_publish_module_enabled()?;
        let snapshot = {
            let mut guard = self.state.lock().await;
            let Some(service) = guard.publish.get_mut(service_id) else {
                return Ok(None);
            };
            service.disabled = if enabled { 0 } else { 1 };
            service.state = service_state::DISCONNECTED.to_owned();
            service.last_error.clear();
            service.updated_at = unix_now();
            service.clone()
        };
        self.database
            .update_publish_service_disabled(service_id, snapshot.disabled)
            .await
            .map_err(|error| anyhow::anyhow!("更新发布服务状态失败: {error}"))?;
        self.database
            .update_publish_service_state(service_id, &snapshot.state)
            .await
            .map_err(|error| anyhow::anyhow!("更新发布服务状态失败: {error}"))?;
        self.database
            .update_publish_service_error(service_id, "")
            .await
            .map_err(|error| anyhow::anyhow!("清除发布服务错误失败: {error}"))?;
        self.emit(ServiceEvent::Publish(PublishEvent {
            service_id: service_id.to_owned(),
            name: snapshot.name.clone(),
            target_peer_id: snapshot.remotepeerid.clone(),
            state: snapshot.state.clone(),
        }))
        .await;
        Ok(Some(snapshot))
    }

    pub async fn set_publish_error(&self, service_id: &str, error: &str) {
        {
            let mut guard = self.state.lock().await;
            if let Some(service) = guard.publish.get_mut(service_id) {
                service.last_error = error.to_owned();
                service.updated_at = unix_now();
            } else {
                return;
            }
        }
        if let Err(error) = self
            .database
            .update_publish_service_error(service_id, error)
            .await
        {
            warn!(%error, service_id, "发布错误原因落库失败");
        }
    }

    /// 应用一批节点类型查询结果（周期刷新用）。
    pub async fn apply_node_types(&self, types: &HashMap<String, NodeType>) {
        let mut guard = self.state.lock().await;
        for (peer_id, node_type) in types {
            guard.node_types.insert(peer_id.clone(), *node_type);
        }
    }

    /// 注册一个事件回调通道；事件用 `try_send` 投递，满/关闭即丢弃。
    pub async fn register_callback(&self, tx: mpsc::Sender<ServiceEvent>) {
        self.state.lock().await.callbacks.push(tx);
    }

    async fn emit(&self, event: ServiceEvent) {
        let mut guard = self.state.lock().await;
        guard
            .callbacks
            .retain(|tx| tx.try_send(event.clone()).is_ok());
    }

    /// 发出一条生命周期事件（阶段一：全过程反馈）。
    pub async fn emit_lifecycle(&self, event: LifecycleEvent) {
        self.emit(ServiceEvent::Lifecycle(event)).await;
    }

    // ---------- 增删改（阶段一：返回 ID + 生命周期反馈） ----------

    /// 新增一条被动服务，返回其 ID，并按"新增后必须启动"的约定跑一次启动。
    pub async fn create_passive_service<F, Fut>(
        &self,
        service: PassiveService,
        start: F,
    ) -> anyhow::Result<String>
    where
        F: FnOnce(PassiveService) -> Fut,
        Fut: Future<Output = anyhow::Result<()>>,
    {
        let id = service.id.clone();
        let name = service.name.clone();
        self.database.add_passive_service(&service).await?;
        self.state
            .lock()
            .await
            .passive
            .insert(id.clone(), service.clone());

        self.emit_lifecycle(LifecycleEvent::Passive {
            service_id: id.clone(),
            name: name.clone(),
            phase: LifecyclePhase::Starting,
            reason: "created".into(),
            detail: "服务已落库，开始启动".into(),
        })
        .await;
        match start(service).await {
            Ok(()) => {
                self.emit_lifecycle(LifecycleEvent::Passive {
                    service_id: id.clone(),
                    name,
                    phase: LifecyclePhase::Started,
                    reason: "created".into(),
                    detail: "服务已启动".into(),
                })
                .await;
                Ok(id)
            }
            Err(error) => {
                self.emit_lifecycle(LifecycleEvent::Passive {
                    service_id: id.clone(),
                    name,
                    phase: LifecyclePhase::Failed,
                    reason: "created".into(),
                    detail: format!("启动失败: {error:#}"),
                })
                .await;
                Err(error)
            }
        }
    }

    /// 修改一条被动服务：**先安全停止，再改库，最后重启**。
    pub async fn update_passive_service_with_restart<F, Fut, S, SFut>(
        &self,
        service: PassiveService,
        stop: S,
        start: F,
    ) -> anyhow::Result<Option<String>>
    where
        S: FnOnce(PassiveService) -> SFut,
        SFut: Future<Output = anyhow::Result<()>>,
        F: FnOnce(PassiveService) -> Fut,
        Fut: Future<Output = anyhow::Result<()>>,
    {
        let id = service.id.clone();
        let name = service.name.clone();
        let existing = self.passive_service(&id).await;
        let was_running = existing.as_ref().is_some_and(|old| {
            old.state == service_state::CONNECTED || old.state == service_state::LISTENING
        });

        if let Some(old) = existing.clone() {
            if was_running {
                self.emit_lifecycle(LifecycleEvent::Passive {
                    service_id: id.clone(),
                    name: name.clone(),
                    phase: LifecyclePhase::Stopping,
                    reason: "updated".into(),
                    detail: "修改前安全停止".into(),
                })
                .await;
                if let Err(error) = stop(old).await {
                    self.emit_lifecycle(LifecycleEvent::Passive {
                        service_id: id.clone(),
                        name: name.clone(),
                        phase: LifecyclePhase::Failed,
                        reason: "updated".into(),
                        detail: format!("停止失败，已放弃修改: {error:#}"),
                    })
                    .await;
                    return Err(error);
                }
                self.emit_lifecycle(LifecycleEvent::Passive {
                    service_id: id.clone(),
                    name: name.clone(),
                    phase: LifecyclePhase::Stopped,
                    reason: "updated".into(),
                    detail: "已停止，应用修改".into(),
                })
                .await;
            }
        }

        let updated = self.database.update_passive_service(&service).await?;
        let Some(updated_id) = updated else {
            // 目标不存在：不算失败（幂等语义），直接回 None。
            return Ok(None);
        };
        self.state
            .lock()
            .await
            .passive
            .insert(updated_id.clone(), service.clone());

        if was_running {
            self.emit_lifecycle(LifecycleEvent::Passive {
                service_id: updated_id.clone(),
                name: name.clone(),
                phase: LifecyclePhase::Starting,
                reason: "updated".into(),
                detail: "修改已应用，重新启动".into(),
            })
            .await;
            match start(service).await {
                Ok(()) => {
                    self.emit_lifecycle(LifecycleEvent::Passive {
                        service_id: updated_id.clone(),
                        name,
                        phase: LifecyclePhase::Started,
                        reason: "updated".into(),
                        detail: "已按修改重启".into(),
                    })
                    .await;
                }
                Err(error) => {
                    self.emit_lifecycle(LifecycleEvent::Passive {
                        service_id: updated_id.clone(),
                        name,
                        phase: LifecyclePhase::Failed,
                        reason: "updated".into(),
                        detail: format!("重启失败: {error:#}"),
                    })
                    .await;
                    return Err(error);
                }
            }
        }
        Ok(Some(updated_id))
    }

    /// 删除一条被动服务：**先停止，再删库**，全过程发事件。
    pub async fn delete_passive_service_with_stop<S, SFut>(
        &self,
        id: &str,
        stop: S,
    ) -> anyhow::Result<bool>
    where
        S: FnOnce(PassiveService) -> SFut,
        SFut: Future<Output = anyhow::Result<()>>,
    {
        let Some(existing) = self.passive_service(id).await else {
            return Ok(false);
        };
        let name = existing.name.clone();
        self.emit_lifecycle(LifecycleEvent::Passive {
            service_id: id.to_owned(),
            name: name.clone(),
            phase: LifecyclePhase::Stopping,
            reason: "deleted".into(),
            detail: "删除前停止服务".into(),
        })
        .await;
        stop(existing).await?;
        self.emit_lifecycle(LifecycleEvent::Passive {
            service_id: id.to_owned(),
            name,
            phase: LifecyclePhase::Stopped,
            reason: "deleted".into(),
            detail: "已停止，正在删除记录".into(),
        })
        .await;
        let removed = self.database.delete_passive_service(id).await?;
        self.state.lock().await.passive.remove(id);
        Ok(removed)
    }

    /// 就地更新被动服务的 `exinfo`（不重启服务）。
    pub async fn set_passive_exinfo(&self, id: &str, exinfo: &str) -> anyhow::Result<bool> {
        self.database
            .update_passive_service_exinfo(id, exinfo)
            .await?;
        if let Some(service) = self.state.lock().await.passive.get_mut(id) {
            service.exinfo = exinfo.to_owned();
        }
        Ok(true)
    }

    /// 就地更新访问服务的 `exinfo`（不重启入口）。
    pub async fn set_access_exinfo(&self, id: i64, exinfo: &str) -> anyhow::Result<bool> {
        let updated = self
            .database
            .update_access_service_exinfo(id, exinfo)
            .await?;
        if updated {
            if let Some(service) = self.state.lock().await.access.get_mut(&id) {
                service.exinfo = exinfo.to_owned();
            }
        }
        Ok(updated)
    }

    // ---------- 读取 ----------

    /// 底层数据库句柄。
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// 判定一条会话（以 `service_id` 为线索）属于哪类可统计服务。
    pub async fn classify_session_service(
        &self,
        service_id: &str,
    ) -> Option<(crate::bandwidth::ServiceKind, String)> {
        let guard = self.state.lock().await;
        if self.publish_module_enabled() && guard.publish.contains_key(service_id) {
            return Some((
                crate::bandwidth::ServiceKind::Publish,
                service_id.to_owned(),
            ));
        }
        if guard
            .access
            .values()
            .any(|service| service.passive_service_id == service_id)
        {
            return Some((crate::bandwidth::ServiceKind::Access, service_id.to_owned()));
        }
        None
    }

    /// 按**远端分配的端口**反查发布服务 ID。
    pub async fn publish_service_by_remote_port(&self, port: u16) -> Option<String> {
        if !self.publish_module_enabled() {
            return None;
        }
        let guard = self.state.lock().await;
        guard
            .publish
            .iter()
            .find(|(_, service)| {
                service.disabled == 0 && u16::try_from(service.remoteport) == Ok(port)
            })
            .map(|(id, _)| id.clone())
    }

    pub async fn passive_services(&self) -> Vec<PassiveService> {
        self.state.lock().await.passive.values().cloned().collect()
    }

    /// 从库里重新加载被动服务定义到内存镜像。
    pub async fn reload_passive_services(&self) {
        let Ok(loaded) = self.database.list_passive_services().await else {
            warn!("重载被动服务失败：读取数据库出错，沿用现有内存镜像");
            return;
        };
        let mut guard = self.state.lock().await;
        guard.passive.clear();
        for service in loaded {
            guard.passive.insert(service.id.clone(), service);
        }
    }

    /// 按 ID 取单个被动服务（连接请求裁决用）。
    pub async fn passive_service(&self, service_id: &str) -> Option<PassiveService> {
        self.state.lock().await.passive.get(service_id).cloned()
    }

    /// 新增一条访问服务（= 参与一次组网）：落库 + 更新内存镜像。
    pub async fn add_access_service(&self, service: AccessService) -> anyhow::Result<i64> {
        if !self.wireguard_module_enabled() && !Self::is_rdp_access(&service) {
            anyhow::bail!("组网（WireGuard）已在设置中禁用；请在设置中启用并重启后台服务");
        }
        let id = self.database.add_access_service(&service).await?;
        let mut record = service;
        record.id = id;
        record.updated_at = unix_now();
        self.state.lock().await.access.insert(id, record);
        Ok(id)
    }

    /// 内存镜像同步更新，否则列表要等下次重启才看到新名称。
    pub async fn rename_access_service(&self, id: i64, name: &str) -> anyhow::Result<bool> {
        let updated = self.database.rename_access_service(id, name).await?;
        if updated {
            if let Some(service) = self.state.lock().await.access.get_mut(&id) {
                service.name = name.to_owned();
            }
        }
        Ok(updated)
    }

    /// 修改一条访问服务（密码/状态/本地端口），落库并覆盖内存镜像。
    pub async fn update_access_service(&self, service: AccessService) -> anyhow::Result<bool> {
        let mut service = service;
        service.updated_at = unix_now();
        let updated = self.database.update_access_service(&service).await?;
        if updated.is_some() {
            self.state.lock().await.access.insert(service.id, service);
        }
        Ok(updated.is_some())
    }

    /// 删除一条访问服务（= 退出一次组网）：落库 + 更新内存镜像。
    pub async fn delete_access_service(&self, id: i64) -> anyhow::Result<bool> {
        let removed = self.database.delete_access_service(id).await?;
        if removed {
            self.state.lock().await.access.remove(&id);
        }
        Ok(removed)
    }

    /// 就地更新被动服务的访问密码（不重启服务）。
    pub async fn set_passive_password(&self, service_id: &str, password: &str) {
        if let Some(service) = self.state.lock().await.passive.get_mut(service_id) {
            service.password = password.to_owned();
        }
    }

    /// 记录一条"远程 Peer 把服务发布到本节点"的记录（Server 节点视角）。
    pub async fn record_served_publish(
        &self,
        peer_id: &str,
        service_id: &str,
        name: &str,
        proto: &str,
        remote_port: u16,
        requested_cname: &str,
        custom_domains: &[String],
    ) -> Option<String> {
        if !self.publish_module_enabled() {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default();
        // 发布方改了自定义域名：先移除旧映射，避免旧域名继续命中。
        if let Ok(previous) = self
            .database
            .served_custom_domains_for(peer_id, service_id)
            .await
        {
            if !previous.is_empty() {
                let mut routes = self
                    .custom_routes
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner());
                for domain in &previous {
                    routes.remove(domain);
                }
            }
        }
        match self
            .database
            .record_served_publish(
                peer_id,
                service_id,
                name,
                proto,
                i64::from(remote_port),
                requested_cname,
                custom_domains,
                now,
            )
            .await
        {
            Ok(cname) => {
                if let Some(cname) = &cname {
                    self.http_routes
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .insert(cname.clone(), remote_port);
                }
                if !custom_domains.is_empty() {
                    // 自定义域名映射：数据面按 Host 精确匹配。
                    let mut routes = self
                        .custom_routes
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner());
                    for domain in custom_domains {
                        routes.insert(domain.clone(), remote_port);
                    }
                }
                cname
            }
            Err(error) => {
                warn!(%error, %peer_id, %service_id, "记录经本节点发布的远程服务失败");
                None
            }
        }
    }

    /// 删除“经我发布”记录（发布方删除/断开时），同时移除 HTTP 路由。
    pub async fn remove_served_publish(&self, peer_id: &str, service_id: &str) {
        let domains = self
            .database
            .served_custom_domains_for(peer_id, service_id)
            .await
            .unwrap_or_default();
        if !domains.is_empty() {
            let mut routes = self
                .custom_routes
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            for domain in &domains {
                routes.remove(domain);
            }
        }
        match self
            .database
            .remove_served_publish(peer_id, service_id)
            .await
        {
            Ok(Some(cname)) => {
                self.http_routes
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(&cname);
            }
            Ok(None) => {}
            Err(error) => warn!(%error, %peer_id, %service_id, "删除经我发布记录失败"),
        }
    }

    /// 设置泛域名根；由 clientd 启动时调用。
    pub fn set_http_domain(&self, domain: impl Into<String>) {
        *self
            .http_domain
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = domain.into();
    }

    pub fn http_domain(&self) -> String {
        self.http_domain
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// 设置服务器节点自己的域名（[Server] domain）；由 clientd 启动时调用。
    /// 归一化：去首尾空白与点、转小写。
    pub fn set_server_domain(&self, domain: impl Into<String>) {
        let normalized = domain.into().trim().trim_matches('.').to_ascii_lowercase();
        *self
            .server_domain
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = normalized;
    }

    /// 服务器节点自己的域名（未配置时为空串）。
    pub fn server_domain(&self) -> String {
        self.server_domain
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// 服务器保留域名空间冲突：返回落在服务器自有域名（[Server] domain）
    /// 或泛域名根（[Http] base_domain）之下的自定义域名。
    ///
    /// 服务器自己发布服务并选择自己作为服务器时不受此限制：作为服务器
    /// 拥有者可以自行对服务器域名的 DNS 做单独解析。
    pub fn server_domain_conflicts(&self, peer_id: &str, domains: &[String]) -> Vec<String> {
        if domains.is_empty() || self.is_self_target(peer_id) {
            return Vec::new();
        }
        let mut reserved: Vec<String> = Vec::new();
        for candidate in [self.server_domain(), self.http_domain()] {
            let candidate = candidate.trim().trim_matches('.').to_ascii_lowercase();
            if !candidate.is_empty() && !reserved.contains(&candidate) {
                reserved.push(candidate);
            }
        }
        if reserved.is_empty() {
            return Vec::new();
        }
        domains
            .iter()
            .filter(|domain| {
                reserved
                    .iter()
                    .any(|base| common::domain_is_same_or_subdomain(domain, base))
            })
            .cloned()
            .collect()
    }

    /// 由 clientd 启动流程设置：本节点是否监听 HTTP/HTTPS 泛域名入口。
    pub fn set_http_publish_enabled(&self, enabled: bool) {
        *self
            .http_publish_enabled
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = enabled;
    }

    pub fn http_publish_enabled(&self) -> bool {
        *self
            .http_publish_enabled
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 443 TLS 入口是否可用；证书缺失时仍允许 http 发布，但 https
    pub fn set_https_publish_enabled(&self, enabled: bool) {
        *self
            .https_publish_enabled
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = enabled;
    }

    pub fn https_publish_enabled(&self) -> bool {
        *self
            .https_publish_enabled
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 记录泛域名入口实际监听的端口（由 clientd 启动时调用）。
    pub fn set_public_ports(&self, http_port: Option<u16>, https_port: Option<u16>) {
        *self
            .public_http_port
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = http_port;
        *self
            .public_https_port
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = https_port;
    }

    pub fn public_http_port(&self) -> Option<u16> {
        *self
            .public_http_port
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub fn public_https_port(&self) -> Option<u16> {
        *self
            .public_https_port
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 泛域名入口发布（HTTP/HTTPS/WS/WSS）对外展示的端口：取实际监听端口；80/443 由前端省略。
    pub fn public_port_for(&self, proto: &str) -> u16 {
        if common::is_tls_publish_proto(proto) {
            self.public_https_port().unwrap_or(0)
        } else {
            self.public_http_port().unwrap_or(0)
        }
    }

    /// 按完整 Host（自定义域名）取后端回环端口；未命中返回 None。
    pub async fn custom_backend(&self, host: &str) -> Option<u16> {
        if !self.publish_module_enabled() {
            return None;
        }
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return None;
        }
        if let Some(port) = self
            .custom_routes
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(&host)
            .copied()
        {
            return Some(port);
        }
        let port = self
            .database
            .served_publish_by_custom_domain(&host)
            .await
            .ok()??;
        let port = u16::try_from(port).ok()?;
        if port == 0 {
            return None;
        }
        self.custom_routes
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(host, port);
        Some(port)
    }

    /// 检查自定义域名是否已被其它发布占用；返回冲突域名列表。
    pub async fn custom_domain_conflicts(
        &self,
        peer_id: &str,
        service_id: &str,
        domains: &[String],
    ) -> Vec<String> {
        if domains.is_empty() {
            return Vec::new();
        }
        let base = self.http_domain();
        let served = self
            .database
            .list_served_publishes()
            .await
            .unwrap_or_default();
        // 0) 不能绑定服务器自有域名（或其子域名）；服务器自己发布除外。
        let mut conflicts = self.server_domain_conflicts(peer_id, domains);
        for domain in domains {
            if conflicts.contains(domain) {
                continue;
            }
            // 1) 与其它发布的自定义域名冲突。
            match self.database.custom_domain_owner(domain).await {
                Ok(Some((owner_peer, owner_service)))
                    if owner_peer != peer_id || owner_service != service_id =>
                {
                    conflicts.push(domain.clone());
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    warn!(%error, %domain, "检查自定义域名占用失败");
                    conflicts.push(domain.clone());
                    continue;
                }
            }
            // 2) 与其它发布的 `<cname>.<base_domain>` 冲突（同一 Host）。
            if !base.is_empty() {
                let suffix = format!(".{base}");
                if let Some(prefix) = domain.strip_suffix(&suffix) {
                    if !prefix.is_empty()
                        && !prefix.contains('.')
                        && served.iter().any(|other| {
                            (other.peer_id != peer_id || other.service_id != service_id)
                                && other.cname == prefix
                        })
                    {
                        conflicts.push(domain.clone());
                    }
                }
            }
        }
        conflicts
    }

    /// 按 CNAME 取后端回环端口；冷路径会查一次 SQLite。
    pub async fn http_backend(&self, cname: &str) -> Option<u16> {
        if !self.publish_module_enabled() {
            return None;
        }
        if let Some(port) = self
            .http_routes
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(cname)
            .copied()
        {
            return Some(port);
        }
        let row = self.database.served_publish_by_cname(cname).await.ok()??;
        let port = u16::try_from(row.remote_port).ok()?;
        if port == 0 {
            return None;
        }
        self.http_routes
            .write()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(cname.to_owned(), port);
        Some(port)
    }

    pub async fn served_publishes(&self) -> Vec<crate::storage::ServedPublish> {
        if !self.publish_module_enabled() {
            return Vec::new();
        }
        self.database
            .list_served_publishes()
            .await
            .unwrap_or_default()
    }

    /// 按 (peer, service) 取一条“经我发布”记录。
    pub async fn served_publish(
        &self,
        peer_id: &str,
        service_id: &str,
    ) -> Option<crate::storage::ServedPublish> {
        if !self.publish_module_enabled() {
            return None;
        }
        self.database
            .served_publish(peer_id, service_id)
            .await
            .ok()
            .flatten()
    }

    /// 这条发布绑定的全部访问域名：内置 `<cname>.<服务器域名>`，以及
    /// `ServedPublish.custom_domains` 里的自定义域名。找不到记录时为空，
    /// 域名规则不会命中。
    pub async fn served_publish_domains(
        &self,
        peer_id: &str,
        service_id: Option<&str>,
        remote_port: u16,
    ) -> Vec<String> {
        let record = match service_id {
            Some(service_id) => self.served_publish(peer_id, service_id).await,
            None => self
                .served_publishes()
                .await
                .into_iter()
                .find(|row| {
                    row.peer_id == peer_id
                        && row.remote_port == i64::from(remote_port)
                        && row.proto != "udp"
                }),
        };
        let Some(record) = record else {
            return Vec::new();
        };
        compose_served_domains(
            &record.cname,
            &record.custom_domains,
            &[self.server_domain(), self.http_domain()],
        )
    }

    /// 发布方本端记录里的访问域名：Server 在 PublishAck 下发的
    /// `<cname>.<domain>` 加上本端配置的自定义域名。用于发布方节点作为
    /// target 侧匹配域名规则（那里没有 ServedPublish 表）。
    pub async fn publish_domains(&self, service_id: &str) -> Vec<String> {
        let Some(service) = self.publish_service(service_id).await else {
            return Vec::new();
        };
        compose_served_domains(
            &service.cname,
            &service.custom_domains,
            std::slice::from_ref(&service.domain),
        )
    }

    /// Server 端修改 TCP/UDP 发布的入口端口（不改动发布方的本地服务）。
    pub async fn set_served_publish_port(
        &self,
        peer_id: &str,
        service_id: &str,
        port: u16,
    ) -> Result<crate::storage::ServedPublish, String> {
        if port == 0 {
            return Err("入口端口不能为 0".to_owned());
        }
        let service = self
            .served_publish(peer_id, service_id)
            .await
            .ok_or_else(|| "发布服务不存在或已下线".to_owned())?;
        if common::is_web_publish_proto(&service.proto) {
            return Err("HTTP/HTTPS/WS/WSS 发布不使用入口端口，请修改短码".to_owned());
        }
        if let Some((begin, end)) = self.server_port_range().await {
            if port < begin || port > end {
                return Err(format!("端口必须在服务器端口范围内（{begin}-{end}）"));
            }
        }
        let taken = self
            .database
            .list_served_publishes()
            .await
            .map_err(|error| format!("查询发布记录失败: {error}"))?
            .into_iter()
            .any(|other| {
                (other.peer_id != peer_id || other.service_id != service_id)
                    && other.proto == service.proto
                    && other.remote_port == i64::from(port)
            });
        if taken {
            return Err(format!("端口 {port} 已被其它发布服务占用"));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default();
        self.database
            .update_served_publish_port(peer_id, service_id, i64::from(port), now)
            .await
            .map_err(|error| format!("保存入口端口失败: {error}"))?;
        self.served_publish(peer_id, service_id)
            .await
            .ok_or_else(|| "发布服务不存在或已下线".to_owned())
    }

    /// Server 端修改泛域名入口发布（HTTP/HTTPS/WS/WSS）的 5 位短码（形成新的泛域名）。
    pub async fn set_served_publish_cname(
        &self,
        peer_id: &str,
        service_id: &str,
        cname: &str,
    ) -> Result<(crate::storage::ServedPublish, String), String> {
        let requested = cname.trim().to_ascii_lowercase();
        if !crate::storage::Database::valid_served_cname(&requested) {
            return Err("短码必须是 5 位小写字母或数字".to_owned());
        }
        let service = self
            .served_publish(peer_id, service_id)
            .await
            .ok_or_else(|| "发布服务不存在或已下线".to_owned())?;
        if !common::is_web_publish_proto(&service.proto) {
            return Err("只有 HTTP/HTTPS/WS/WSS 发布才有短码".to_owned());
        }
        let taken = self
            .database
            .list_served_publishes()
            .await
            .map_err(|error| format!("查询发布记录失败: {error}"))?
            .into_iter()
            .any(|other| {
                (other.peer_id != peer_id || other.service_id != service_id)
                    && other.cname == requested
            });
        if taken {
            return Err(format!("短码 {requested} 已被其它发布服务占用"));
        }
        // 新短码生成的 Host 不能与另一条发布的自定义域名撞车。
        let base = self.http_domain();
        if !base.is_empty() {
            let host = format!("{requested}.{base}");
            if let Ok(Some((owner_peer, owner_service))) =
                self.database.custom_domain_owner(&host).await
            {
                if owner_peer != peer_id || owner_service != service_id {
                    return Err(format!("域名 {host} 已被其它发布服务绑定"));
                }
            }
        }
        let old = service.cname.clone();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default();
        self.database
            .update_served_publish_cname(peer_id, service_id, &requested, now)
            .await
            .map_err(|error| format!("保存短码失败: {error}"))?;
        {
            let mut routes = self
                .http_routes
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            if !old.is_empty() {
                routes.remove(&old);
            }
            let port = u16::try_from(service.remote_port).unwrap_or(0);
            if port != 0 {
                routes.insert(requested.clone(), port);
            }
        }
        let updated = self
            .served_publish(peer_id, service_id)
            .await
            .ok_or_else(|| "发布服务不存在或已下线".to_owned())?;
        Ok((updated, requested))
    }

    pub async fn publish_services(&self) -> Vec<PublishService> {
        if !self.publish_module_enabled() {
            return Vec::new();
        }
        self.state.lock().await.publish.values().cloned().collect()
    }

    /// 记录 Server 在 PublishAck 中返回的泛域名信息。
    pub async fn set_publish_web_route(
        &self,
        service_id: &str,
        cname: &str,
        domain: &str,
        web_port: u16,
    ) {
        if !self.publish_module_enabled() || cname.trim().is_empty() {
            return;
        }
        let mut service = {
            let guard = self.state.lock().await;
            let Some(service) = guard.publish.get(service_id).cloned() else {
                return;
            };
            service
        };
        service.cname = cname.to_owned();
        service.domain = domain.to_owned();
        service.web_port = i64::from(web_port);
        if let Err(error) = self.database.update_publish_service(&service).await {
            warn!(%error, %service_id, "保存发布服务泛域名失败");
            return;
        }
        self.state
            .lock()
            .await
            .publish
            .insert(service_id.to_owned(), service);
    }

    /// 按 ID 取单个发布服务记录（PublishAck 校验与映射登记用）。
    pub async fn publish_service(&self, service_id: &str) -> Option<PublishService> {
        if !self.publish_module_enabled() {
            return None;
        }
        self.state.lock().await.publish.get(service_id).cloned()
    }

    /// 需要（重新）向对端发布的服务：在线且未被拉黑，且尚未 Connected。
    pub async fn pending_publishes(&self) -> Vec<PublishService> {
        if !self.publish_module_enabled() {
            return Vec::new();
        }
        self.state
            .lock()
            .await
            .publish
            .values()
            .filter(|service| {
                service.disabled == 0
                    && service.state != service_state::CONNECTED
                    && service.state != service_state::BLACKLISTED
                    && service.state != service_state::INVALID_TARGET
            })
            .cloned()
            .collect()
    }

    /// 目标为 `peer_id` 的、DataChannel 打开后应当**重发**的发布服务：
    pub async fn publishes_for_channel_open(&self, peer_id: &str) -> Vec<PublishService> {
        if !self.publish_module_enabled() {
            return Vec::new();
        }
        self.state
            .lock()
            .await
            .publish
            .values()
            .filter(|service| {
                service.disabled == 0
                    && service.remotepeerid == peer_id
                    && service.state != service_state::BLACKLISTED
                    && service.state != service_state::INVALID_TARGET
            })
            .cloned()
            .collect()
    }

    /// 当前已 Connected 的发布服务 → 对端入口端口映射。
    pub async fn connected_targets(&self) -> HashMap<u16, (String, std::net::SocketAddr)> {
        if !self.publish_module_enabled() {
            return HashMap::new();
        }
        self.state
            .lock()
            .await
            .publish
            .values()
            .filter(|service| service.state == service_state::CONNECTED)
            .filter_map(|service| {
                let port = u16::try_from(service.remoteport).ok()?;
                if port == 0 {
                    return None;
                }
                let ip: std::net::IpAddr = service.localaddr.parse().ok()?;
                let local_port = u16::try_from(service.localport).ok()?;
                Some((
                    port,
                    (
                        service.proto.clone(),
                        std::net::SocketAddr::new(ip, local_port),
                    ),
                ))
            })
            .collect()
    }

    /// 该访客是否已通过密码校验、被授权访问 `service_id`。
    pub async fn is_visitor_authorized(&self, service_id: &str, remote_peer: &str) -> bool {
        self.state
            .lock()
            .await
            .visitors
            .get(service_id)
            .is_some_and(|peers| peers.contains(remote_peer))
    }

    // ---------- 访问服务（ToDesk 访客侧） ----------

    /// 全部访问服务（按自增主键排序，便于确定性遍历）。
    pub async fn access_services(&self) -> Vec<AccessService> {
        let mut services: Vec<AccessService> = {
            let guard = self.state.lock().await;
            guard.access.values().cloned().collect()
        };
        services.sort_by_key(|service| service.id);
        services
    }

    /// 按自增主键取单条访问服务。
    pub async fn access_service(&self, id: i64) -> Option<AccessService> {
        self.state.lock().await.access.get(&id).cloned()
    }

    /// 目标被动服务的托管 Peer（路由查询结果缓存）。
    pub async fn access_route(&self, id: i64) -> Option<String> {
        self.state.lock().await.access_routes.get(&id).cloned()
    }

    /// 托管方在 Web-Server 侧的虚拟 IP（分配真源）。
    pub async fn peer_virtual_ip(&self, peer_id: &str) -> Option<String> {
        self.state
            .lock()
            .await
            .peer_virtual_ips
            .get(peer_id)
            .cloned()
    }

    /// 应用 Web-Server 路由查询结果：`passive_service_id` → 托管 Peer。
    pub async fn apply_access_routes(&self, routes: Vec<AccessRoute>) {
        let mut guard = self.state.lock().await;
        guard.access_routes.clear();
        guard.peer_virtual_ips.clear();
        for route in routes {
            if guard.access.contains_key(&route.id) {
                guard.access_routes.insert(route.id, route.peer_id.clone());
                if !route.virtual_ip.trim().is_empty() {
                    guard
                        .peer_virtual_ips
                        .insert(route.peer_id, route.virtual_ip);
                }
            }
        }
    }

    // ---------- 被动服务（ToDesk 模式） ----------

    /// 启动（或重启）时把所有被动服务置回 `Listening`：上一进程留下的
    pub async fn mark_passive_listening(&self) {
        let ids: Vec<String> = {
            let guard = self.state.lock().await;
            guard
                .passive
                .values()
                .filter(|service| service.state != service_state::LISTENING)
                .map(|service| service.id.clone())
                .collect()
        };
        for id in ids {
            self.set_passive_state(&id, service_state::LISTENING, None)
                .await;
        }
    }

    /// 应用 Signal → Web Server 注册分配的身份：改写服务 ID 并回填访问
    pub async fn apply_passive_registration(
        &self,
        old_id: &str,
        new_id: &str,
        password: &str,
    ) -> anyhow::Result<()> {
        self.database
            .update_passive_service_identity(old_id, new_id, password)
            .await?;
        let mut guard = self.state.lock().await;
        if let Some(mut service) = guard.passive.remove(old_id) {
            service.id = new_id.to_owned();
            service.password = password.to_owned();
            // 同步置位发布标记：`update_passive_service_identity` 已在库里写
            service.is_published = true;
            guard.passive.insert(new_id.to_owned(), service);
        }
        Ok(())
    }

    /// 裁决访客发来的连接请求（ToDesk 模式）：
    pub async fn handle_connect_request(
        &self,
        remote_peer: &str,
        service_id: &str,
        password: &str,
    ) -> ConnectAction {
        let reject = |reason: String| ConnectAction::Reject {
            service_id: service_id.to_owned(),
            reason,
        };

        let denied = self
            .database
            .peer_access_denied(remote_peer)
            .await
            .ok()
            .flatten();
        if let Some(reason) = denied {
            let state = if reason == AccessDeniedReason::Blacklist {
                service_state::BLACKLIST_REJECTED
            } else {
                service_state::ACCESS_DENIED
            };
            if self.passive_service(service_id).await.is_some() {
                self.set_passive_state(service_id, state, Some(remote_peer.to_owned()))
                    .await;
            } else {
                self.emit(ServiceEvent::Passive(PassiveEvent {
                    service_id: service_id.to_owned(),
                    name: service_id.to_owned(),
                    remote_peer_id: Some(remote_peer.to_owned()),
                    state: state.to_owned(),
                }))
                .await;
            }
            return reject(format!("Peer {remote_peer} {}", reason.message()));
        }

        let Some(service) = self.passive_service(service_id).await else {
            return reject(format!("被动服务 {service_id} 不存在"));
        };
        if service.password.is_empty() {
            // 未完成注册分配：对外表现为密码不符，不泄露"服务存在但未注册"。
            self.set_passive_state(
                service_id,
                service_state::AUTH_FAILED,
                Some(remote_peer.to_owned()),
            )
            .await;
            return reject("服务凭据未就绪，认证失败".to_owned());
        }
        if service.password != password {
            self.set_passive_state(
                service_id,
                service_state::AUTH_FAILED,
                Some(remote_peer.to_owned()),
            )
            .await;
            return reject("密码错误".to_owned());
        }

        // RDP 默认独占：一个 Peer 只能被一个远程 Peer 控制。联调/演示可
        if service.name == crate::rdp::RDP_SERVICE_NAME && !self.rdp_allow_multiple() {
            let busy = {
                let guard = self.state.lock().await;
                guard
                    .visitors
                    .get(service_id)
                    .and_then(|peers| peers.iter().next().cloned())
            };
            if let Some(existing) = busy.filter(|peer| peer != remote_peer) {
                self.set_passive_state(
                    service_id,
                    service_state::ACCESS_DENIED,
                    Some(remote_peer.to_owned()),
                )
                .await;
                return reject(format!(
                    "远程桌面正被 Peer {existing} 控制，一个 Peer 只能被一个远程 Peer 控制"
                ));
            }
        }

        {
            let mut guard = self.state.lock().await;
            guard
                .visitors
                .entry(service_id.to_owned())
                .or_default()
                .insert(remote_peer.to_owned());
        }
        self.set_passive_state(
            service_id,
            service_state::CONNECTED,
            Some(remote_peer.to_owned()),
        )
        .await;
        let localport = u16::try_from(service.localport).unwrap_or(0);
        ConnectAction::Accept {
            service_id: service.id,
            name: service.name,
            proto: service.proto,
            localaddr: service.localaddr,
            localport,
        }
    }

    /// 访客断开（信令/通道收束）：从其接入的被动服务里摘除；某个服务
    pub async fn handle_visitor_gone(&self, remote_peer: &str) {
        let emptied: Vec<String> = {
            let mut guard = self.state.lock().await;
            let mut emptied = Vec::new();
            for (service_id, peers) in guard.visitors.iter_mut() {
                if peers.remove(remote_peer) && peers.is_empty() {
                    emptied.push(service_id.clone());
                }
            }
            emptied
        };
        for service_id in emptied {
            self.set_passive_state(&service_id, service_state::LISTENING, None)
                .await;
        }
    }

    /// 结束某个访客与**单个**被动服务的会话：只从该服务的访客集合摘除。
    pub async fn release_visitor(&self, service_id: &str, remote_peer: &str) {
        let emptied = {
            let mut guard = self.state.lock().await;
            let still_has_visitors = match guard.visitors.get_mut(service_id) {
                Some(peers) => {
                    peers.remove(remote_peer);
                    !peers.is_empty()
                }
                None => false,
            };
            if !still_has_visitors {
                guard.visitors.remove(service_id);
            }
            !still_has_visitors
        };
        if emptied {
            self.set_passive_state(service_id, service_state::LISTENING, None)
                .await;
        }
    }

    // ---------- 状态变更 ----------

    /// 更新被动服务状态：改内存 + 落库 + 推送 [`ServiceEvent::Passive`]。
    pub async fn set_passive_state(
        &self,
        service_id: &str,
        state: &str,
        remote_peer_id: Option<String>,
    ) {
        {
            let mut guard = self.state.lock().await;
            if let Some(service) = guard.passive.get_mut(service_id) {
                service.state = state.to_owned();
            }
        }
        if let Err(error) = self
            .database
            .update_passive_service_state(service_id, state)
            .await
        {
            warn!(%error, service_id, state, "被动服务状态落库失败");
        }
        let name = {
            let guard = self.state.lock().await;
            guard
                .passive
                .get(service_id)
                .map(|service| service.name.clone())
                .unwrap_or_else(|| service_id.to_owned())
        };
        self.emit(ServiceEvent::Passive(PassiveEvent {
            service_id: service_id.to_owned(),
            name,
            remote_peer_id,
            state: state.to_owned(),
        }))
        .await;
    }

    /// 更新发布服务状态：改内存 + 落库 + 推送 [`ServiceEvent::Publish`]。
    pub async fn set_publish_state(&self, service_id: &str, state: &str) {
        let target_peer_id = {
            let mut guard = self.state.lock().await;
            match guard.publish.get_mut(service_id) {
                Some(service) => {
                    service.state = state.to_owned();
                    service.updated_at = unix_now();
                    service.remotepeerid.clone()
                }
                None => return,
            }
        };
        if let Err(error) = self
            .database
            .update_publish_service_state(service_id, state)
            .await
        {
            warn!(%error, service_id, state, "发布服务状态落库失败");
        }
        let name = {
            let guard = self.state.lock().await;
            guard
                .publish
                .get(service_id)
                .map(|service| service.name.clone())
                .unwrap_or_else(|| service_id.to_owned())
        };
        self.emit(ServiceEvent::Publish(PublishEvent {
            service_id: service_id.to_owned(),
            name,
            target_peer_id,
            state: state.to_owned(),
        }))
        .await;
    }

    /// 发布成功：持久化对端分配端口并置 Connected。
    pub async fn mark_publish_connected(&self, service_id: &str, assigned_port: u16) {
        {
            let mut guard = self.state.lock().await;
            if let Some(service) = guard.publish.get_mut(service_id) {
                if service.remoteport != i64::from(assigned_port) {
                    service.remoteport = i64::from(assigned_port);
                }
                service.updated_at = unix_now();
                service.last_error.clear();
            }
        }
        if i64::from(assigned_port) != 0 {
            if let Err(error) = self
                .database
                .update_publish_service_remote_port(service_id, assigned_port)
                .await
            {
                warn!(%error, service_id, assigned_port, "发布端口落库失败");
            }
        }
        if let Err(error) = self
            .database
            .update_publish_service_error(service_id, "")
            .await
        {
            warn!(%error, service_id, "清除发布错误原因失败");
        }
        self.set_publish_state(service_id, service_state::CONNECTED)
            .await;
    }

    /// 发布被拒/失败：置状态（如 `AuthFailed`/`Blacklisted`）。
    pub async fn mark_publish_rejected(&self, service_id: &str, state: &str) {
        self.set_publish_state(service_id, state).await;
    }

    /// 会话断开：所有 Connected 的发布服务回落 Disconnected，
    pub async fn reset_publish_disconnected(&self) {
        let ids: Vec<String> = {
            let guard = self.state.lock().await;
            guard
                .publish
                .values()
                .filter(|service| service.state == service_state::CONNECTED)
                .map(|service| service.id.clone())
                .collect()
        };
        for id in ids {
            self.set_publish_state(&id, service_state::DISCONNECTED)
                .await;
        }
    }

    /// 状态机核心：按在线集合与本地黑名单评估全部发布服务。
    pub async fn evaluate_publish_targets(
        &self,
        online: &HashSet<String>,
        blacklisted: &HashSet<String>,
    ) -> Vec<PublishService> {
        if !self.publish_module_enabled() {
            return Vec::new();
        }
        let mut candidates = Vec::new();
        let mut transitions: Vec<(PublishService, String)> = Vec::new();
        // 发布到本机不依赖信令在线状态：本进程就是入口，始终按“在线”评估。
        let own_peer_id = self.own_peer_id();
        let server_node_enabled = self.server_node_enabled();
        {
            let mut guard = self.state.lock().await;
            // 拆开借用：发布表要可变遍历，节点类型表只读——分开借才不会
            let ManagerState {
                publish,
                node_types,
                ..
            } = &mut *guard;
            for service in publish.values_mut() {
                // 目标类型已知且不是 server → 直接拦下，不进候选。
                if service.disabled != 0 {
                    continue;
                }
                // 目标是本机：只要本进程是 Server 节点就永远可发布，
                // 不查节点类型、也不要求出现在服务端的在线集合里。
                let self_target = !own_peer_id.is_empty() && service.remotepeerid == own_peer_id;
                let wrong_type = if self_target {
                    !server_node_enabled
                } else {
                    matches!(node_types.get(&service.remotepeerid), Some(NodeType::Node))
                };
                let desired = if wrong_type {
                    Some(service_state::INVALID_TARGET)
                } else if blacklisted.contains(&service.remotepeerid) {
                    Some(service_state::BLACKLISTED)
                } else if !self_target && !online.contains(&service.remotepeerid) {
                    Some(service_state::PEER_OFFLINE)
                } else {
                    None
                };
                match desired {
                    Some(state) if service.state != state => {
                        service.state = state.to_owned();
                        service.updated_at = unix_now();
                        transitions.push((service.clone(), state.to_owned()));
                    }
                    Some(_) => {}
                    None if service.state == service_state::BLACKLISTED
                        || service.state == service_state::INVALID_TARGET =>
                    {
                        // 解除黑名单 / 目标变成 server 节点：状态机却还卡在
                        service.state = service_state::DISCONNECTED.to_owned();
                        service.updated_at = unix_now();
                        transitions.push((service.clone(), service_state::DISCONNECTED.to_owned()));
                        candidates.push(service.clone());
                    }
                    None => candidates.push(service.clone()),
                }
            }
        }
        // 落库与事件在锁外做，避免慢 I/O 拖住整个管理器。
        for (record, state) in transitions {
            if let Err(error) = self
                .database
                .update_publish_service_state(&record.id, &state)
                .await
            {
                warn!(%error, service_id = %record.id, state, "发布服务状态落库失败");
            }
            self.emit(ServiceEvent::Publish(PublishEvent {
                service_id: record.id,
                name: record.name,
                target_peer_id: record.remotepeerid,
                state,
            }))
            .await;
        }
        candidates
    }

    // ---------- 访问服务状态机（ToDesk 访客侧） ----------

    /// 启动（或重启）时把所有访问服务的瞬态置回 `Disconnected`：上一进程
    pub async fn mark_access_disconnected(&self) {
        let ids: Vec<i64> = {
            let guard = self.state.lock().await;
            guard
                .access
                .values()
                .filter(|service| {
                    service.state == service_state::CONNECTING
                        || service.state == service_state::CONNECTED
                })
                .map(|service| service.id)
                .collect()
        };
        for id in ids {
            let peer = self.access_route(id).await;
            self.set_access_state(id, service_state::DISCONNECTED, peer)
                .await;
        }
    }

    /// 通道断开时把所有"依赖该通道"的瞬态/已建链服务置回 `Disconnected`，
    pub async fn mark_services_channel_down(&self) {
        let own_peer_id = self.own_peer_id();
        let (publish_ids, access_ids): (Vec<String>, Vec<i64>) = {
            let guard = self.state.lock().await;
            let publish = guard
                .publish
                .values()
                // 发布到本机走本地端口转发，与信令/数据通道无关，不能跟着断。
                .filter(|service| {
                    service.state == service_state::CONNECTED
                        && (own_peer_id.is_empty() || service.remotepeerid != own_peer_id)
                })
                .map(|service| service.id.clone())
                .collect();
            let access = guard
                .access
                .values()
                .filter(|service| {
                    service.state == service_state::CONNECTING
                        || service.state == service_state::CONNECTED
                })
                .map(|service| service.id)
                .collect();
            (publish, access)
        };
        for id in publish_ids {
            self.set_publish_state(&id, service_state::DISCONNECTED)
                .await;
        }
        for id in access_ids {
            let peer = self.access_route(id).await;
            self.set_access_state(id, service_state::DISCONNECTED, peer)
                .await;
        }
    }

    /// **单个 Peer** 的会话重建时，只把依赖该 Peer 通道的服务置回
    pub async fn mark_services_channel_down_for(&self, peer_id: &str) {
        let (publish_ids, access_ids): (Vec<String>, Vec<i64>) = {
            let guard = self.state.lock().await;
            let publish = guard
                .publish
                .values()
                .filter(|service| {
                    service.state == service_state::CONNECTED && service.remotepeerid == peer_id
                })
                .map(|service| service.id.clone())
                .collect();
            let access = guard
                .access
                .values()
                .filter(|service| {
                    (service.state == service_state::CONNECTING
                        || service.state == service_state::CONNECTED)
                        && guard.access_routes.get(&service.id).map(String::as_str) == Some(peer_id)
                })
                .map(|service| service.id)
                .collect();
            (publish, access)
        };
        if publish_ids.is_empty() && access_ids.is_empty() {
            return;
        }
        info!(peer = %peer_id, publish = publish_ids.len(), access = access_ids.len(),
            "该 Peer 的会话已重建，依赖其通道的服务置回 Disconnected");
        for id in publish_ids {
            self.set_publish_state(&id, service_state::DISCONNECTED)
                .await;
        }
        for id in access_ids {
            let peer = self.access_route(id).await;
            self.set_access_state(id, service_state::DISCONNECTED, peer)
                .await;
        }
    }

    /// 状态机核心：按路由解析结果、在线集合与本地黑名单评估全部访问服务。
    pub async fn evaluate_access_targets(
        &self,
        online: &HashSet<String>,
        blacklisted: &HashSet<String>,
    ) -> Vec<AccessService> {
        let mut candidates = Vec::new();
        let mut transitions: Vec<(i64, AccessService, String, Option<String>)> = Vec::new();
        {
            let mut guard = self.state.lock().await;
            let mut ids: Vec<i64> = guard.access.keys().copied().collect();
            ids.sort_unstable();
            for id in ids {
                let Some(service) = guard.access.get(&id).cloned() else {
                    continue;
                };
                // 组网模块关闭：组网加入记录不评估（远程桌面的访问记录照常）。
                if !self.wireguard_module_enabled() && !Self::is_rdp_access(&service) {
                    continue;
                }
                if service.state == service_state::STOPPED {
                    continue;
                }
                let Some(peer_id) = guard.access_routes.get(&id).cloned() else {
                    // 托管方未登记/路由查询失败：保持现状，等路由可用后再评估。
                    continue;
                };
                let desired = if blacklisted.contains(&peer_id) {
                    Some(service_state::BLACKLISTED)
                } else if !online.contains(&peer_id) {
                    Some(service_state::PEER_OFFLINE)
                } else {
                    None
                };
                match desired {
                    Some(state) if service.state != state => {
                        if let Some(entry) = guard.access.get_mut(&id) {
                            entry.state = state.to_owned();
                            entry.updated_at = unix_now();
                        }
                        transitions.push((id, service, state.to_owned(), Some(peer_id)));
                    }
                    Some(_) => {}
                    // 在线且未拉黑：除**已连接**外都作为建链候选返回。
                    None if service.state != service_state::CONNECTED => {
                        candidates.push(service);
                    }
                    None => {}
                }
            }
        }
        // 落库与事件在锁外做，避免慢 I/O 拖住整个管理器。
        for (id, record, state, peer) in transitions {
            if let Err(error) = self.database.update_access_service_state(id, &state).await {
                warn!(%error, id, state, "访问服务状态落库失败");
            }
            self.emit(ServiceEvent::Access(AccessEvent {
                service_id: id,
                passive_service_id: record.passive_service_id,
                local_port: record.local_port,
                state,
                target_peer_id: peer,
            }))
            .await;
        }
        candidates
    }

    /// 更新访问服务状态：改内存 + 落库 + 推送 [`ServiceEvent::Access`]。
    pub async fn set_access_state(&self, id: i64, state: &str, target_peer_id: Option<String>) {
        let (passive_service_id, local_port) = {
            let mut guard = self.state.lock().await;
            match guard.access.get_mut(&id) {
                Some(service) => {
                    service.state = state.to_owned();
                    service.updated_at = unix_now();
                    (service.passive_service_id.clone(), service.local_port)
                }
                None => return,
            }
        };
        if let Err(error) = self.database.update_access_service_state(id, state).await {
            warn!(%error, id, state, "访问服务状态落库失败");
        }
        self.emit(ServiceEvent::Access(AccessEvent {
            service_id: id,
            passive_service_id,
            local_port,
            state: state.to_owned(),
            target_peer_id,
        }))
        .await;
    }

    /// 持久化本地入口实际监听端口（端口冲突 +1 迁移后的值）。
    pub async fn set_access_local_port(&self, id: i64, port: u16) {
        let port_i64 = i64::from(port);
        {
            let mut guard = self.state.lock().await;
            if let Some(service) = guard.access.get_mut(&id) {
                service.local_port = port_i64;
            }
        }
        if let Err(error) = self
            .database
            .update_access_service_local_port(id, port)
            .await
        {
            warn!(%error, id, port, "访问服务本地端口落库失败");
        }
    }

    /// 发出 `ConnectRequest` 后置 `Connecting`。
    pub async fn mark_access_connecting(&self, id: i64, peer_id: Option<String>) {
        self.set_access_state(id, service_state::CONNECTING, peer_id)
            .await;
    }

    /// 收到 `ConnectAccept` 后置 `Connected`。
    pub async fn mark_access_connected(&self, id: i64, peer_id: Option<String>) {
        self.set_access_state(id, service_state::CONNECTED, peer_id)
            .await;
    }

    /// 收到 `ConnectReject`（密码错误/服务不存在等）后置 `AuthFailed`。
    pub async fn mark_access_rejected(&self, id: i64, peer_id: Option<String>) {
        self.set_access_state(id, service_state::AUTH_FAILED, peer_id)
            .await;
    }

    /// 访问被拒并写入具体状态（访问策略拒绝用 `AccessDenied`，其余仍是
    pub async fn mark_access_rejected_state(&self, id: i64, state: &str, peer_id: Option<String>) {
        self.set_access_state(id, state, peer_id).await;
    }

    /// 本地入口端口防冲突绑定：从 `requested` 起逐个 +1 重试，直到 `probe`
    pub async fn bind_access_local_port<T, F, Fut>(
        &self,
        id: i64,
        requested: u16,
        mut probe: F,
    ) -> anyhow::Result<(u16, T)>
    where
        F: FnMut(u16) -> Fut,
        Fut: Future<Output = anyhow::Result<(u16, T)>>,
    {
        let mut port = requested;
        let mut attempts = 0u32;
        loop {
            attempts += 1;
            match probe(port).await {
                Ok((bound, value)) => {
                    self.set_access_local_port(id, bound).await;
                    return Ok((bound, value));
                }
                Err(error) => {
                    // 随机端口（0）或达到上限：放弃并上抛。
                    let Some(next) = port.checked_add(1) else {
                        return Err(
                            error.context(format!("端口 {requested} 已到 65535，无法继续 +1 重试"))
                        );
                    };
                    if port == 0 || attempts >= MAX_PORT_BIND_ATTEMPTS {
                        return Err(
                            error.context(format!("端口 {requested} 起 {attempts} 次尝试均失败"))
                        );
                    }
                    warn!(%error, id, failed_port = port, next, "访问入口端口被占用，自动 +1 重试");
                    port = next;
                }
            }
        }
    }

    // ---------- 入站发布请求裁决（Ngrok 模式） ----------

    /// 本端作为 Server 节点时声明的入口端口范围。
    pub async fn server_port_range(&self) -> Option<(u16, u16)> {
        self.database
            .server_node()
            .await
            .ok()
            .flatten()
            .and_then(|record| record.port_range())
    }

    /// 为一次入站发布请求算出候选入口端口（按优先级）。
    pub async fn publish_port_candidates(&self, requested: u16) -> Vec<u16> {
        let Some((begin, end)) = self.server_port_range().await else {
            return vec![requested];
        };
        let mut candidates = Vec::new();
        if requested >= begin && requested <= end {
            candidates.push(requested);
        }
        let span = end - begin + 1;
        for offset in 0..span.min(MAX_PORT_BIND_ATTEMPTS as u16) {
            let candidate = begin + offset;
            if candidate != requested {
                candidates.push(candidate);
            }
        }
        candidates
    }

    /// 裁决对端发来的发布请求：黑名单/非法协议拒绝，其余接受并返回请求的
    pub async fn handle_publish_request(
        &self,
        remote_peer: &str,
        service_id: &str,
        name: &str,
        proto: &str,
        remoteport: u16,
    ) -> PublishAction {
        let denied = self
            .database
            .peer_access_denied(remote_peer)
            .await
            .ok()
            .flatten();
        let reject = |reason: &str| PublishAction::Reject {
            service_id: service_id.to_owned(),
            reason: reason.to_owned(),
        };
        if !self.publish_module_enabled() {
            return reject("目标节点已禁用内网穿透（发布服务），拒绝发布");
        }
        if let Some(reason) = denied {
            return reject(&format!("Peer {remote_peer} {}", reason.message()));
        }
        let web = common::is_web_publish_proto(proto);
        if !matches!(proto, "tcp" | "udp") && !web {
            return reject(&format!("不支持的协议类型: {proto}"));
        }
        if web && !common::is_tls_publish_proto(proto) && !self.http_publish_enabled() {
            return reject(
                "目标服务器未启用 HTTP 泛域名发布（http_listen 为空或 [Http] enabled=0）",
            );
        }
        if web && common::is_tls_publish_proto(proto) && !self.https_publish_enabled() {
            return reject("目标服务器未启用 HTTPS/WSS 入口（缺少证书或 https_listen 为空）");
        }
        // 发布不再要求发布方绑定用户；数量限制由发布方按自己的
        let candidates = self.publish_port_candidates(remoteport).await;
        let port = candidates.first().copied().unwrap_or(remoteport);
        PublishAction::Accept {
            service_id: service_id.to_owned(),
            name: name.to_owned(),
            proto: proto.to_owned(),
            port,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Database;

    #[test]
    fn served_domains_combine_cname_and_custom_domains() {
        let domains = compose_served_domains(
            "Abc12",
            " App.Example.com,www.example.com., ",
            &["GM.Example.com.".to_owned(), String::new()],
        );
        assert_eq!(
            domains,
            [
                "abc12.gm.example.com",
                "app.example.com",
                "www.example.com"
            ]
        );
        assert!(compose_served_domains("", "", &["example.com".to_owned()]).is_empty());
    }

    async fn manager() -> ServiceManager {
        ServiceManager::new(Database::init(":memory:").await.expect("内存库"))
            .await
            .expect("管理器")
    }

    /// 假节点类型解析器：按预设表回答，测试里不需要真的连服务端。
    struct FakeResolver {
        types: HashMap<String, NodeType>,
    }

    impl FakeResolver {
        fn new(entries: &[(&str, NodeType)]) -> Self {
            Self {
                types: entries
                    .iter()
                    .map(|(peer_id, node_type)| ((*peer_id).to_owned(), *node_type))
                    .collect(),
            }
        }
    }

    impl NodeTypeResolver for FakeResolver {
        fn resolve_many(
            &self,
            peer_ids: Vec<String>,
        ) -> BoxFuture<'static, anyhow::Result<HashMap<String, NodeType>>> {
            let types = self.types.clone();
            Box::pin(async move {
                Ok(peer_ids
                    .into_iter()
                    .filter_map(|peer_id| {
                        types.get(&peer_id).map(|node_type| (peer_id, *node_type))
                    })
                    .collect())
            })
        }
    }

    /// 发布服务的目标**必须**是 server 类型节点：目标是普通节点时必须被
    #[tokio::test]
    async fn publish_target_must_be_a_server_node() {
        let manager = manager().await;
        manager
            .set_node_type_resolver(Arc::new(FakeResolver::new(&[
                ("peer_server", NodeType::Server),
                ("peer_node", NodeType::Node),
            ])))
            .await;

        // 目标是 server 节点 → 放行。
        let service = publish("pub-ok", "peer_server");
        let id = manager
            .add_publish_service(service)
            .await
            .expect("server 目标应放行");
        assert_eq!(id, "pub-ok");
        assert!(manager.publish_service("pub-ok").await.is_some());

        // 目标是普通节点 → 拦截，错误信息要点名规则。
        let error = manager
            .add_publish_service(publish("pub-bad", "peer_node"))
            .await
            .expect_err("非 server 目标必须被拦截");
        assert!(
            error
                .to_string()
                .contains("PublishService 目标节点必须是 server 类型"),
            "错误信息应说明目标必须是 server 类型: {error}"
        );
        assert!(
            manager.publish_service("pub-bad").await.is_none(),
            "被拦截的服务不应落库"
        );

        // 修改已有服务时同样要校验：把目标改成普通节点应被拒。
        let error = manager
            .update_publish_service(publish("pub-ok", "peer_node"))
            .await
            .expect_err("改目标为非 server 节点必须被拦截");
        assert!(
            error
                .to_string()
                .contains("PublishService 目标节点必须是 server 类型"),
            "错误信息应说明目标必须是 server 类型: {error}"
        );
    }

    /// 类型未知（查不到）与查询器缺失都必须 fail-closed：宁可拒绝，也不
    #[tokio::test]
    async fn publish_target_validation_fails_closed() {
        // 没有注入解析器 → 直接拒绝。
        let manager = manager().await;
        let error = manager
            .add_publish_service(publish("pub-x", "peer_a"))
            .await
            .expect_err("没有解析器时必须拒绝");
        assert!(
            error
                .to_string()
                .contains("PublishService 目标节点必须是 server 类型"),
            "错误信息应说明目标必须是 server 类型: {error}"
        );

        // 注入了解析器但查不到该 peer → 同样拒绝。
        manager
            .set_node_type_resolver(Arc::new(FakeResolver::new(&[])))
            .await;
        let error = manager
            .add_publish_service(publish("pub-y", "peer_unknown"))
            .await
            .expect_err("类型未知时必须拒绝");
        assert!(
            error
                .to_string()
                .contains("PublishService 目标节点必须是 server 类型"),
            "错误信息应说明目标必须是 server 类型: {error}"
        );
    }

    /// Server 模式下客户端不能把自定义域名绑到服务器自有域名（或其子域名）下；
    /// 服务器自己发布并选择自己作为服务器时不受此限制。
    #[tokio::test]
    async fn server_domain_blocks_custom_domains_except_self_publish() {
        let manager = manager().await;
        manager.set_own_peer_id("server-peer");
        manager.set_http_domain("signal-gm.example.com");
        manager.set_server_domain("signal-gm.example.com");

        let blocked = vec![
            "xxxx.signal-gm.example.com".to_owned(),
            "GM.Nindeli.com.".to_owned(),
            "a.b.signal-gm.example.com".to_owned(),
        ];
        for domain in &blocked {
            let conflicts = manager
                .custom_domain_conflicts("client-peer", "svc", std::slice::from_ref(domain))
                .await;
            assert_eq!(
                conflicts,
                vec![domain.clone()],
                "必须拒绝服务器域名下的 {domain}"
            );
            assert_eq!(
                manager.server_domain_conflicts("client-peer", std::slice::from_ref(domain)),
                vec![domain.clone()]
            );
        }

        // 只是字符后缀相同、或其它域名：不受影响。
        let allowed = vec![
            "www.customer.example".to_owned(),
            "notsignal-gm.example.com".to_owned(),
            "signal-gm.example.com.evil.com".to_owned(),
        ];
        assert!(manager
            .custom_domain_conflicts("client-peer", "svc", &allowed)
            .await
            .is_empty());

        // 服务器自己发布到本机：即使绑定的就是服务器域名下的名字也放行。
        assert!(manager
            .custom_domain_conflicts("server-peer", "svc", &blocked)
            .await
            .is_empty());
        assert!(manager
            .server_domain_conflicts("server-peer", &blocked)
            .is_empty());

        // [Server] domain 与 [Http] base_domain 不同时，两者下面的名字都不能绑。
        manager.set_server_domain("signal-gm.example.com");
        manager.set_http_domain("pub.nindeli.com");
        let cross = vec![
            "x.signal-gm.example.com".to_owned(),
            "x.pub.nindeli.com".to_owned(),
        ];
        assert_eq!(
            manager
                .custom_domain_conflicts("client-peer", "svc", &cross)
                .await,
            cross
        );
    }

    /// 内网穿透模块关闭后：列表/候选为空，新增与对端发布请求一律拒绝。
    #[tokio::test]
    async fn disabled_publish_module_is_fully_inert() {
        let manager = manager().await;
        manager
            .state
            .lock()
            .await
            .publish
            .insert("pub-1".to_owned(), publish("pub-1", "peer_server"));
        manager.set_publish_module_enabled(false);

        assert!(manager.publish_services().await.is_empty());
        assert!(manager.pending_publishes().await.is_empty());
        assert!(manager
            .publishes_for_channel_open("peer_server")
            .await
            .is_empty());
        assert!(manager.connected_targets().await.is_empty());
        assert!(manager.served_publishes().await.is_empty());

        let online = HashSet::from(["peer_server".to_owned()]);
        assert!(manager
            .evaluate_publish_targets(&online, &HashSet::new())
            .await
            .is_empty());
        assert!(matches!(
            manager
                .handle_publish_request("peer_a", "svc", "name", "tcp", 0)
                .await,
            PublishAction::Reject { .. }
        ));
        assert!(
            manager
                .add_publish_service(publish("pub-2", "peer_server"))
                .await
                .is_err(),
            "模块关闭时新增发布服务必须失败"
        );

        // 重新启用（重启后才会有这种运行期切换）后恢复原行为。
        manager.set_publish_module_enabled(true);
        assert_eq!(manager.publish_services().await.len(), 1);
    }

    /// 组网模块关闭后拒绝新的组网接入记录，但远程桌面自己的访问记录
    #[tokio::test]
    async fn disabled_wireguard_module_blocks_mesh_joins_but_allows_rdp_access() {
        let manager = manager().await;
        manager.set_wireguard_module_enabled(false);

        assert!(
            manager
                .add_access_service(access("svc-mesh", 0))
                .await
                .is_err(),
            "组网关闭时新的组网接入必须失败"
        );

        let mut rdp = access("svc-rdp", 0);
        rdp.exinfo = "{\"kind\":\"rdp\"}".into();
        assert!(
            manager.add_access_service(rdp).await.is_ok(),
            "远程桌面的访问记录不应被组网开关拦截"
        );
    }

    /// 已知目标不是 server 类型节点时，发布服务被状态机拦下（置
    #[tokio::test]
    async fn publish_to_a_non_server_target_is_blocked_by_the_state_machine() {
        let manager = manager().await;
        let mut service = publish("pub-1", "peer_node");
        service.state = service_state::DISCONNECTED.to_owned();
        manager
            .database
            .add_publish_service(&service)
            .await
            .expect("写库");
        manager
            .state
            .lock()
            .await
            .publish
            .insert("pub-1".to_owned(), publish("pub-1", "peer_node"));
        // 服务端已告知该目标是普通节点。
        manager
            .apply_node_types(&HashMap::from([("peer_node".to_owned(), NodeType::Node)]))
            .await;

        let online = HashSet::from(["peer_node".to_owned()]);
        let candidates = manager
            .evaluate_publish_targets(&online, &HashSet::new())
            .await;
        assert!(
            candidates.is_empty(),
            "目标不是 server 类型时不应进入发布候选"
        );
        let state = manager.publish_service("pub-1").await.expect("记录仍在");
        assert_eq!(
            state.state,
            service_state::INVALID_TARGET,
            "状态应被置为 InvalidTarget"
        );
        assert!(
            manager.pending_publishes().await.is_empty(),
            "InvalidTarget 的服务不参与发布"
        );

        // 目标变成 server 节点后自动恢复发布。
        manager
            .apply_node_types(&HashMap::from([("peer_node".to_owned(), NodeType::Server)]))
            .await;
        let candidates = manager
            .evaluate_publish_targets(&online, &HashSet::new())
            .await;
        assert_eq!(candidates.len(), 1, "目标恢复为 server 节点后应重新发布");
    }

    /// Server 节点声明的端口范围：分配的入口端口必须落在范围内；未声明
    #[tokio::test]
    async fn server_port_range_constrains_publish_entry_ports() {
        let manager = manager().await;
        // 未声明范围 → 原样返回请求端口。
        assert_eq!(manager.publish_port_candidates(0).await, vec![0]);
        assert_eq!(manager.publish_port_candidates(9090).await, vec![9090]);

        manager
            .database
            .set_server_node(
                &crate::storage::ServerNodeRecord {
                    addr4: "203.0.113.9".into(),
                    addr6: String::new(),
                    domain: String::new(),
                    port_begin: 20000,
                    port_end: 20010,
                },
                0,
            )
            .await
            .expect("写 Server 节点信息");
        assert_eq!(manager.server_port_range().await, Some((20000, 20010)));

        // 请求端口在范围内 → 优先保留它，其余按范围内顺序兜底。
        let candidates = manager.publish_port_candidates(20005).await;
        assert_eq!(candidates.first().copied(), Some(20005));
        assert!(
            candidates.iter().all(|port| (20000..=20010).contains(port)),
            "候选端口必须全部落在声明的范围内: {candidates:?}"
        );

        // 请求端口不在范围内（0 = 随机）→ 从范围下界开始。
        let candidates = manager.publish_port_candidates(0).await;
        assert_eq!(candidates.first().copied(), Some(20000));
        assert!(
            candidates.iter().all(|port| (20000..=20010).contains(port)),
            "候选端口必须全部落在声明的范围内: {candidates:?}"
        );
        assert!(
            candidates.len() <= MAX_PORT_BIND_ATTEMPTS as usize,
            "候选个数必须有上限: {}",
            candidates.len()
        );
    }

    /// 服务端改“经我发布”的入口：端口要落在范围且不冲突，短码要唯一。
    #[tokio::test]
    async fn served_publish_updates_validate_port_and_cname() {
        let manager = manager().await;
        manager
            .database
            .set_server_node(
                &crate::storage::ServerNodeRecord {
                    addr4: "203.0.113.9".into(),
                    addr6: String::new(),
                    domain: String::new(),
                    port_begin: 20000,
                    port_end: 20010,
                },
                0,
            )
            .await
            .expect("写 Server 节点信息");
        manager.set_http_domain("example.com");
        let _ = manager
            .record_served_publish("peer-a", "tcp-1", "tcp", "tcp", 20001, "", &[])
            .await;
        let _ = manager
            .record_served_publish("peer-b", "tcp-2", "tcp", "tcp", 20002, "", &[])
            .await;
        manager
            .record_served_publish("peer-c", "web-1", "web", "http", 10001, "", &[])
            .await
            .expect("记录 web");

        // 合法改端口。
        let updated = manager
            .set_served_publish_port("peer-a", "tcp-1", 20003)
            .await
            .expect("合法端口");
        assert_eq!(updated.remote_port, 20003);
        // 超出范围 / 与其它发布冲突。
        assert!(manager
            .set_served_publish_port("peer-a", "tcp-1", 19999)
            .await
            .is_err());
        assert!(manager
            .set_served_publish_port("peer-a", "tcp-1", 20002)
            .await
            .is_err());

        // 短码唯一性。
        let (row, cname) = manager
            .set_served_publish_cname("peer-c", "web-1", "abc12")
            .await
            .expect("合法短码");
        assert_eq!(cname, "abc12");
        assert_eq!(row.cname, "abc12");
        manager
            .record_served_publish("peer-d", "web-2", "web", "http", 10002, "", &[])
            .await
            .expect("记录第二条 web");
        assert!(
            manager
                .set_served_publish_cname("peer-d", "web-2", "abc12")
                .await
                .is_err(),
            "短码冲突必须拒绝"
        );
        assert!(
            manager
                .set_served_publish_cname("peer-d", "web-2", "AB")
                .await
                .is_err(),
            "非法短码必须拒绝"
        );
    }

    /// WS/WSS 与 HTTP/HTTPS 共用泛域名入口：不改入口端口、可以分配短码，
    /// 对外展示端口也分别落在 80（ws）/443（wss）。
    #[tokio::test]
    async fn websocket_publish_shares_the_wildcard_entry() {
        let manager = manager().await;
        manager.set_http_domain("example.com");
        manager.set_public_ports(Some(8080), Some(8443));

        for (proto, expected, want_short) in [("ws", 8080, "chatw"), ("wss", 8443, "chats")] {
            manager
                .record_served_publish(
                    "peer-ws",
                    format!("svc-{proto}").as_str(),
                    "chat",
                    proto,
                    9090,
                    "",
                    &[],
                )
                .await
                .expect("记录 websocket 发布");
            assert_eq!(
                manager.public_port_for(proto),
                expected,
                "{proto} 的对外端口"
            );
            // 泛域名入口没有入口端口可改。
            let error = manager
                .set_served_publish_port("peer-ws", format!("svc-{proto}").as_str(), 20001)
                .await
                .expect_err("ws/wss 不应允许改入口端口");
            assert!(error.contains("入口端口"), "{error}");
            // 短码照常分配，且路由回环后端。
            let (row, short) = manager
                .set_served_publish_cname("peer-ws", format!("svc-{proto}").as_str(), want_short)
                .await
                .expect("ws/wss 允许分配短码");
            assert_eq!(row.cname, want_short);
            assert_eq!(row.proto, proto);
            assert_eq!(
                manager.http_backend(&short).await,
                Some(9090),
                "{proto} 的短码必须路由到发布方回环端口",
            );
        }
    }

    fn passive(id: &str, port: i64) -> PassiveService {
        PassiveService {
            id: id.into(),
            name: format!("{id}-name"),
            proto: "tcp".into(),
            localaddr: "127.0.0.1".into(),
            localport: port,
            password: "pw-ok".into(),
            is_published: true,
            state: service_state::LISTENING.into(),
            exinfo: String::new(),
        }
    }

    fn publish(id: &str, target: &str) -> PublishService {
        PublishService {
            id: id.into(),
            name: format!("{id}-name"),
            proto: "tcp".into(),
            localaddr: "127.0.0.1".into(),
            localport: 9090,
            remotepeerid: target.into(),
            remoteport: 0,
            state: service_state::DISCONNECTED.into(),
            disabled: 0,
            last_error: String::new(),
            updated_at: 0,
            cname: String::new(),
            domain: String::new(),
            web_port: 0,
            custom_domains: String::new(),
        }
    }

    /// 注册换发新 ID 后，内存镜像必须同步置位 `is_published`：否则信令断线
    #[tokio::test]
    async fn apply_registration_marks_in_memory_published() {
        let manager = manager().await;
        let mut svc = passive("svc-old", 9090);
        svc.is_published = false;
        svc.password = String::new();
        manager
            .database
            .add_passive_service(&svc)
            .await
            .expect("写库");
        manager
            .state
            .lock()
            .await
            .passive
            .insert("svc-old".into(), svc);

        manager
            .apply_passive_registration("svc-old", "svc-new", "pw-issued")
            .await
            .expect("应用注册");

        let in_memory = manager.passive_service("svc-new").await.expect("内存镜像");
        assert!(in_memory.is_published, "内存 is_published 必须置位");
        assert_eq!(in_memory.password, "pw-issued");
        assert!(
            manager.passive_service("svc-old").await.is_none(),
            "旧 ID 的内存条目应已被换名移除"
        );

        let persisted = manager
            .database
            .get_passive_service_by_id("svc-new")
            .await
            .expect("查库")
            .expect("落库记录");
        assert!(persisted.is_published, "库里 is_published 必须为 1");
        assert_eq!(persisted.password, "pw-issued");
    }

    /// 发布状态机（Ngrok）：对端离线 → 回调 `PeerOffline`；上线后成为
    #[tokio::test]
    async fn publish_flow_offline_then_online_connects() {
        let manager = manager().await;
        manager
            .database
            .add_publish_service(&publish("pub-a", "peer_a"))
            .await
            .expect("种子");
        manager
            .database
            .add_publish_service(&publish("pub-b", "peer_b"))
            .await
            .expect("种子");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");

        let (tx, mut rx) = mpsc::channel(16);
        manager.register_callback(tx).await;

        // 对端全部离线：pub-a → PeerOffline、pub-b → Blacklisted（在线集合为空，
        let online = HashSet::new();
        let blacklisted = ["peer_b".to_owned()].into_iter().collect();
        let candidates = manager
            .evaluate_publish_targets(&online, &blacklisted)
            .await;
        assert!(candidates.is_empty(), "离线/黑名单目标都不是候选");
        let services = manager.publish_services().await;
        let state_of = |id: &str| {
            services
                .iter()
                .find(|service| service.id == id)
                .map(|service| service.state.clone())
                .expect("服务存在")
        };
        assert_eq!(state_of("pub-a"), service_state::PEER_OFFLINE);
        assert_eq!(state_of("pub-b"), service_state::BLACKLISTED);

        // 对端上线：pub-a 成为建链候选（pub-b 仍被黑名单挡下）。
        let online = ["peer_a".to_owned()].into_iter().collect();
        let blacklisted = ["peer_b".to_owned()].into_iter().collect();
        let candidates = manager
            .evaluate_publish_targets(&online, &blacklisted)
            .await;
        assert_eq!(candidates.len(), 1, "只有在线且未拉黑的目标是候选");
        assert_eq!(candidates[0].id, "pub-a");

        // 宿主建链成功 → PublishAck 回填端口并置 Connected。
        manager.mark_publish_connected("pub-a", 8082).await;
        let record = manager
            .database
            .get_publish_service_by_id("pub-a")
            .await
            .expect("查询")
            .expect("存在");
        assert_eq!(record.state, service_state::CONNECTED);
        assert_eq!(record.remoteport, 8082);
        assert!(manager.pending_publishes().await.is_empty());

        // 会话断开 → 回落 Disconnected，等待下一轮连通后重新发布。
        manager.reset_publish_disconnected().await;
        assert_eq!(
            manager
                .database
                .get_publish_service_by_id("pub-a")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::DISCONNECTED
        );
        assert_eq!(manager.pending_publishes().await.len(), 1);

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        let states: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ServiceEvent::Publish(event) if event.service_id == "pub-a" => {
                    Some(event.state.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            [
                service_state::PEER_OFFLINE,
                service_state::CONNECTED,
                service_state::DISCONNECTED
            ],
            "pub-a 的状态事件序列应为离线→Connected→Disconnected"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ServiceEvent::Publish(e)
                    if e.service_id == "pub-b" && e.state == service_state::BLACKLISTED)),
            "黑名单目标应推送 Blacklisted 事件"
        );
    }

    /// 阶段四（PublishService 重启后不通）的两处门控修复：
    #[tokio::test]
    async fn channel_open_full_resend_and_unblacklist_restores() {
        let manager = manager().await;
        manager
            .database
            .add_publish_service(&publish("pub-a", "peer_a"))
            .await
            .expect("种子");
        manager
            .database
            .add_publish_service(&publish("pub-b", "peer_b"))
            .await
            .expect("种子");
        manager
            .database
            .add_publish_service(&publish("pub-c", "peer_a"))
            .await
            .expect("种子");
        manager
            .database
            .add_publish_service(&publish("pub-d", "peer_d"))
            .await
            .expect("种子");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");

        // pub-a 已 Connected（上一条通道的陈旧记忆）；pub-c 被目标端拒绝拉黑；
        manager.mark_publish_connected("pub-a", 9090).await;
        manager
            .mark_publish_rejected("pub-c", service_state::BLACKLISTED)
            .await;
        manager
            .mark_publish_rejected("pub-d", service_state::BLACKLISTED)
            .await;

        // 1) peer_a 的通道打开：Connected 的 pub-a 必须重发、拉黑的 pub-c 不发；
        let sends_a = manager.publishes_for_channel_open("peer_a").await;
        let for_a: Vec<&str> = sends_a.iter().map(|service| service.id.as_str()).collect();
        assert_eq!(for_a, ["pub-a"], "含 Connected 的 pub-a、排除拉黑的 pub-c");
        let sends_b = manager.publishes_for_channel_open("peer_b").await;
        let for_b: Vec<&str> = sends_b.iter().map(|service| service.id.as_str()).collect();
        assert_eq!(for_b, ["pub-b"], "只返回目标为该对端的服务");

        // 周期补发门控保持原样：Connected 与 Blacklisted 都不进 pending，
        let pending = manager.pending_publishes().await;
        let pending: Vec<&str> = pending.iter().map(|service| service.id.as_str()).collect();
        assert_eq!(pending, ["pub-b"], "pending 门控不因修复而放宽");

        // 2) 解除黑名单：pub-d 目标恢复"在线且未拉黑" → 回置 Disconnected
        let online = ["peer_d".to_owned()].into_iter().collect();
        let blacklisted = HashSet::new();
        let candidates = manager
            .evaluate_publish_targets(&online, &blacklisted)
            .await;
        let candidate_ids: Vec<&str> = candidates
            .iter()
            .map(|service| service.id.as_str())
            .collect();
        assert_eq!(candidate_ids, ["pub-d"], "解黑名单后重新成为建链候选");
        assert_eq!(
            manager
                .database
                .get_publish_service_by_id("pub-d")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::DISCONNECTED
        );
        assert!(
            manager
                .pending_publishes()
                .await
                .iter()
                .any(|service| service.id == "pub-d"),
            "解黑名单后必须回到 pending 补发集合"
        );
    }

    /// 被动服务（ToDesk）：密码正确接入、错误密码 AuthFailed、
    #[tokio::test]
    async fn connect_request_gates_by_password_and_blacklist() {
        let manager = manager().await;
        manager
            .database
            .add_passive_service(&passive("svc-1", 9090))
            .await
            .expect("种子");
        manager
            .database
            .add_to_blacklist("bad-peer", "abuse")
            .await
            .expect("黑名单");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        let (tx, mut rx) = mpsc::channel(16);
        manager.register_callback(tx).await;

        // 密码错误 → AuthFailed + 拒绝，且访客未被授权。
        let action = manager
            .handle_connect_request("peer_a", "svc-1", "wrong")
            .await;
        assert!(matches!(action, ConnectAction::Reject { .. }));
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-1")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::AUTH_FAILED
        );
        assert!(!manager.is_visitor_authorized("svc-1", "peer_a").await);

        // 黑名单访客 → BlacklistRejected + 拒绝。
        let action = manager
            .handle_connect_request("bad-peer", "svc-1", "pw-ok")
            .await;
        assert!(matches!(action, ConnectAction::Reject { .. }));
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-1")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::BLACKLIST_REJECTED
        );
        assert!(!manager.is_visitor_authorized("svc-1", "bad-peer").await);

        // 未知服务 → 拒绝。
        let action = manager
            .handle_connect_request("peer_a", "missing", "pw-ok")
            .await;
        assert!(matches!(action, ConnectAction::Reject { .. }));

        // 密码正确 → Accept（带回本地服务地址）+ Connected + 授权。
        let action = manager
            .handle_connect_request("peer_a", "svc-1", "pw-ok")
            .await;
        assert_eq!(
            action,
            ConnectAction::Accept {
                service_id: "svc-1".into(),
                name: "svc-1-name".into(),
                proto: "tcp".into(),
                localaddr: "127.0.0.1".into(),
                localport: 9090,
            }
        );
        assert!(manager.is_visitor_authorized("svc-1", "peer_a").await);
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-1")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::CONNECTED
        );

        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        let passive_states: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ServiceEvent::Passive(event) if event.service_id == "svc-1" => {
                    Some(event.state.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            passive_states,
            [
                service_state::AUTH_FAILED,
                service_state::BLACKLIST_REJECTED,
                service_state::CONNECTED
            ],
            "三次裁决各推送一条状态事件"
        );

        // 白名单模式：不在白名单的访客被拒绝且状态为 AccessDenied；
        manager
            .database
            .set_access_control(false, true)
            .await
            .expect("切白名单");
        manager
            .database
            .add_to_whitelist("peer_a", "trusted")
            .await
            .expect("白名单");
        let action = manager
            .handle_connect_request("bad-peer", "svc-1", "pw-ok")
            .await;
        assert!(matches!(action, ConnectAction::Reject { .. }));
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-1")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::ACCESS_DENIED
        );
        assert!(!manager.is_visitor_authorized("svc-1", "bad-peer").await);

        let action = manager
            .handle_connect_request("peer_a", "svc-1", "pw-ok")
            .await;
        assert!(matches!(action, ConnectAction::Accept { .. }));
    }

    /// 多 Peer 并发接入同一被动服务：全部断开后才回落 Listening，
    #[tokio::test]
    async fn multiple_visitors_share_service_and_release_to_listening() {
        let manager = manager().await;
        manager
            .database
            .add_passive_service(&passive("svc-multi", 9090))
            .await
            .expect("种子");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        manager.mark_passive_listening().await;
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-multi")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::LISTENING
        );

        let first = manager
            .handle_connect_request("peer_a", "svc-multi", "pw-ok")
            .await;
        assert!(matches!(first, ConnectAction::Accept { .. }));
        let second = manager
            .handle_connect_request("peer_b", "svc-multi", "pw-ok")
            .await;
        assert!(matches!(second, ConnectAction::Accept { .. }));
        assert!(manager.is_visitor_authorized("svc-multi", "peer_a").await);
        assert!(manager.is_visitor_authorized("svc-multi", "peer_b").await);

        // 第一个访客离开：仍有访客在，保持 Connected。
        manager.handle_visitor_gone("peer_a").await;
        assert!(!manager.is_visitor_authorized("svc-multi", "peer_a").await);
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-multi")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::CONNECTED,
            "还有访客时不应回落"
        );

        // 最后一个访客离开：回落 Listening 等待下一位。
        manager.handle_visitor_gone("peer_b").await;
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-multi")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::LISTENING
        );
    }

    /// `release_visitor` 只回收**指定服务**的访客授权：同一 Peer 在其它
    #[tokio::test]
    async fn release_visitor_is_scoped_to_one_service() {
        let manager = manager().await;
        manager
            .database
            .add_passive_service(&passive("svc-rdp", 9100))
            .await
            .expect("种子");
        manager
            .database
            .add_passive_service(&passive("svc-udp", 9101))
            .await
            .expect("种子");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        manager.mark_passive_listening().await;

        for service_id in ["svc-rdp", "svc-udp"] {
            let action = manager
                .handle_connect_request("peer_a", service_id, "pw-ok")
                .await;
            assert!(matches!(action, ConnectAction::Accept { .. }));
        }

        manager.release_visitor("svc-rdp", "peer_a").await;
        assert!(!manager.is_visitor_authorized("svc-rdp", "peer_a").await);
        assert!(
            manager.is_visitor_authorized("svc-udp", "peer_a").await,
            "释放 RDP 访客不得误删同一 Peer 在其它被动服务上的授权"
        );
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-rdp")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::LISTENING
        );
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-udp")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::CONNECTED
        );

        // 锁已释放：换一位 Peer 可以立即接入。
        let next = manager
            .handle_connect_request("peer_b", "svc-rdp", "pw-ok")
            .await;
        assert!(matches!(next, ConnectAction::Accept { .. }));

        // 最后一位访客离开：回落 Listening；集合已消失后重复调用保持幂等。
        manager.release_visitor("svc-rdp", "peer_b").await;
        manager.release_visitor("svc-rdp", "peer_b").await;
        assert_eq!(
            manager
                .database
                .get_passive_service_by_id("svc-rdp")
                .await
                .expect("查询")
                .expect("存在")
                .state,
            service_state::LISTENING
        );
    }

    /// 发布请求裁决：黑名单拒绝、认证拒绝、非法协议、正常接受（入口
    #[tokio::test]
    async fn publish_request_decisions() {
        let manager = manager().await;
        manager
            .database
            .add_to_blacklist("bad-peer", "abuse")
            .await
            .expect("黑名单");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        let (tx, mut rx) = mpsc::channel(16);
        manager.register_callback(tx).await;

        // 黑名单拒绝。
        let action = manager
            .handle_publish_request("bad-peer", "svc", "web", "tcp", 8082)
            .await;
        assert!(matches!(action, PublishAction::Reject { .. }));

        // 未绑定用户不再被拒绝：发布方为空账号也按 no_user 策略放行
        let action = manager
            .handle_publish_request("peer_a", "svc", "web", "tcp", 8082)
            .await;
        assert!(matches!(action, PublishAction::Accept { .. }));

        // 非法协议。
        let action = manager
            .handle_publish_request("peer_a", "svc", "web", "sctp", 8082)
            .await;
        assert!(matches!(action, PublishAction::Reject { .. }));

        // 接受：请求端口原样作为入口提示（0 = 宿主分配随机端口）。
        let action = manager
            .handle_publish_request("peer_a", "svc", "web", "tcp", 8082)
            .await;
        assert_eq!(
            action,
            PublishAction::Accept {
                service_id: "svc".into(),
                name: "web".into(),
                proto: "tcp".into(),
                port: 8082,
            }
        );
        let action = manager
            .handle_publish_request("peer_a", "svc2", "dns", "udp", 0)
            .await;
        assert_eq!(
            action,
            PublishAction::Accept {
                service_id: "svc2".into(),
                name: "dns".into(),
                proto: "udp".into(),
                port: 0,
            }
        );

        // 白名单模式：未列入白名单的发布方被拒绝，白名单内放行。
        let action = manager
            .handle_publish_request("peer_a", "svc-web", "web", "http", 0)
            .await;
        assert!(
            matches!(action, PublishAction::Reject { ref reason, .. } if reason.contains("HTTP")),
            "http publish should be rejected when disabled: {action:?}"
        );
        manager.set_http_publish_enabled(true);
        let action = manager
            .handle_publish_request("peer_a", "svc-web", "web", "http", 0)
            .await;
        assert!(matches!(action, PublishAction::Accept { .. }));

        // https additionally needs the 443 TLS listener.
        let action = manager
            .handle_publish_request("peer_a", "svc-web", "web2", "https", 0)
            .await;
        assert!(
            matches!(action, PublishAction::Reject { ref reason, .. } if reason.contains("HTTPS")),
            "https should be rejected without a TLS listener: {action:?}"
        );
        manager.set_https_publish_enabled(true);
        let action = manager
            .handle_publish_request("peer_a", "svc-web", "web2", "https", 0)
            .await;
        assert!(matches!(action, PublishAction::Accept { .. }));

        // WS/WSS 与 HTTP/HTTPS 共用同一条泛域名入口，入口可用性规则完全一致：
        // ws 要 80 入口，wss 要 443 TLS 入口。
        manager.set_http_publish_enabled(false);
        manager.set_https_publish_enabled(false);
        for (proto, need) in [("ws", "HTTP"), ("wss", "HTTPS")] {
            let action = manager
                .handle_publish_request("peer_a", "svc-ws", "chat", proto, 0)
                .await;
            assert!(
                matches!(action, PublishAction::Reject { ref reason, .. } if reason.contains(need)),
                "{proto} 应被拒绝: {action:?}"
            );
        }
        manager.set_http_publish_enabled(true);
        manager.set_https_publish_enabled(true);
        for proto in ["ws", "wss"] {
            let action = manager
                .handle_publish_request("peer_a", "svc-ws", "chat", proto, 0)
                .await;
            assert_eq!(
                action,
                PublishAction::Accept {
                    service_id: "svc-ws".into(),
                    name: "chat".into(),
                    proto: proto.into(),
                    port: 0,
                },
                "{proto} 入口可用时应放行并保留协议名"
            );
        }

        manager
            .database
            .set_access_control(false, true)
            .await
            .expect("切白名单");
        manager
            .database
            .add_to_whitelist("peer_a", "trusted")
            .await
            .expect("白名单");
        let action = manager
            .handle_publish_request("bad-peer", "svc3", "web", "tcp", 8083)
            .await;
        assert!(
            matches!(action, PublishAction::Reject { reason, .. } if reason.contains("白名单"))
        );
        let action = manager
            .handle_publish_request("peer_a", "svc3", "web", "tcp", 8083)
            .await;
        assert!(matches!(action, PublishAction::Accept { .. }));

        let _ = rx.try_recv();
    }

    fn access(passive_id: &str, port: i64) -> AccessService {
        AccessService {
            id: 0, // 自增，插入时忽略
            name: format!("wireguard-{passive_id}"),
            passive_service_id: passive_id.into(),
            password: "pw-visit".into(),
            local_port: port,
            state: service_state::DISCONNECTED.into(),
            exinfo: String::new(),
            updated_at: 0,
        }
    }

    /// 访问服务状态机（ToDesk 访客侧）：托管方离线 → 回调 `PeerOffline`；
    #[tokio::test]
    async fn access_flow_offline_then_online_connects() {
        let manager = manager().await;
        let id_a = manager
            .database
            .add_access_service(&access("svc-a", 9090))
            .await
            .expect("种子 a");
        let id_b = manager
            .database
            .add_access_service(&access("svc-b", 9091))
            .await
            .expect("种子 b");
        let id_c = manager
            .database
            .add_access_service(&access("svc-c", 9092))
            .await
            .expect("种子 c");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        let (tx, mut rx) = mpsc::channel(16);
        manager.register_callback(tx).await;

        // svc-a：托管方 peer_a；svc-b：托管方 peer_b（黑名单）；
        manager
            .apply_access_routes(vec![
                AccessRoute {
                    id: id_a,
                    peer_id: "peer_a".into(),
                    virtual_ip: "100.64.0.11".into(),
                },
                AccessRoute {
                    id: id_b,
                    peer_id: "peer_b".into(),
                    virtual_ip: String::new(),
                },
            ])
            .await;
        assert_eq!(manager.access_route(id_a).await.as_deref(), Some("peer_a"));
        assert!(manager.access_route(id_c).await.is_none());
        assert_eq!(
            manager.peer_virtual_ip("peer_a").await.as_deref(),
            Some("100.64.0.11"),
            "Web-Server 的虚拟 IP 真源必须缓存给组网握手使用"
        );

        // 全部离线：svc-a → PeerOffline、svc-b → Blacklisted；
        let online = HashSet::new();
        let blacklisted = ["peer_b".to_owned()].into_iter().collect();
        let candidates = manager.evaluate_access_targets(&online, &blacklisted).await;
        assert!(candidates.is_empty(), "离线/黑名单目标都不是候选");
        async fn state_of(manager: &ServiceManager, id: i64) -> String {
            manager.access_service(id).await.expect("存在").state
        }
        assert_eq!(state_of(&manager, id_a).await, service_state::PEER_OFFLINE);
        assert_eq!(state_of(&manager, id_b).await, service_state::BLACKLISTED);
        assert_eq!(state_of(&manager, id_c).await, service_state::DISCONNECTED);

        // peer_a 上线：svc-a 成为建链候选。
        let online = ["peer_a".to_owned()].into_iter().collect();
        let blacklisted = ["peer_b".to_owned()].into_iter().collect();
        let candidates = manager.evaluate_access_targets(&online, &blacklisted).await;
        assert_eq!(candidates.len(), 1, "只有在线且未拉黑的托管方是候选");
        assert_eq!(candidates[0].id, id_a);
        assert_eq!(candidates[0].passive_service_id, "svc-a");

        // 建链流程：Connecting → ConnectAccept → Connected。
        manager
            .mark_access_connecting(id_a, Some("peer_a".into()))
            .await;
        assert_eq!(state_of(&manager, id_a).await, service_state::CONNECTING);
        // Connecting **仍然**是候选：它只表示"正在建链"，会话可能根本没
        let candidates = manager.evaluate_access_targets(&online, &blacklisted).await;
        assert_eq!(candidates.len(), 1, "Connecting 必须可重试");
        assert_eq!(candidates[0].id, id_a);
        manager
            .mark_access_connected(id_a, Some("peer_a".into()))
            .await;
        assert_eq!(state_of(&manager, id_a).await, service_state::CONNECTED);
        // 只有已连接的才跳过（避免重复建链）。
        let candidates = manager.evaluate_access_targets(&online, &blacklisted).await;
        assert!(candidates.is_empty(), "已连接的会话不再重复建链");

        // ConnectReject → AuthFailed。
        manager
            .mark_access_rejected(id_a, Some("peer_a".into()))
            .await;
        assert_eq!(state_of(&manager, id_a).await, service_state::AUTH_FAILED);

        // 重启：Connecting/Connected 等瞬态回落 Disconnected。
        manager
            .mark_access_connecting(id_a, Some("peer_a".into()))
            .await;
        manager.mark_access_disconnected().await;
        assert_eq!(state_of(&manager, id_a).await, service_state::DISCONNECTED);

        // 事件序列：PeerOffline → Connecting → Connected → AuthFailed → Disconnected。
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            events.push(event);
        }
        let states: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                ServiceEvent::Access(event) if event.service_id == id_a => {
                    Some(event.state.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            [
                service_state::PEER_OFFLINE,
                service_state::CONNECTING,
                service_state::CONNECTED,
                service_state::AUTH_FAILED,
                service_state::CONNECTING,
                service_state::DISCONNECTED
            ],
            "svc-a 的访问状态事件序列应为离线→Connecting→Connected→AuthFailed→(重启前)Connecting→Disconnected"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ServiceEvent::Access(e)
                if e.service_id == id_b && e.state == service_state::BLACKLISTED)),
            "黑名单托管方应推送 Blacklisted 事件"
        );
        // 事件里应带托管 Peer 与服务 ID。
        let first = events
            .iter()
            .find_map(|event| match event {
                ServiceEvent::Access(e) if e.service_id == id_a => Some(e.clone()),
                _ => None,
            })
            .expect("应有 svc-a 事件");
        assert_eq!(first.passive_service_id, "svc-a");
        assert_eq!(first.target_peer_id.as_deref(), Some("peer_a"));
    }

    /// 端口防冲突：请求端口被占用时自动 +1 递归重试直到成功，并把实际
    #[tokio::test]
    async fn access_local_port_conflict_increments_and_persists() {
        let manager = manager().await;
        let id = manager
            .database
            .add_access_service(&access("svc-p", 18080))
            .await
            .expect("种子");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");

        // 18080 与 18081 均被占用 → 落到 18082 并持久化。
        let (bound, value) = manager
            .bind_access_local_port(id, 18080, |port| async move {
                if port < 18082 {
                    Err::<(u16, String), anyhow::Error>(
                        std::io::Error::new(std::io::ErrorKind::AddrInUse, "占用").into(),
                    )
                } else {
                    Ok((port, format!("listener-{port}")))
                }
            })
            .await
            .expect("应找到可用端口");
        assert_eq!(bound, 18082);
        assert_eq!(value, "listener-18082");
        let record = manager
            .database
            .get_access_service_by_id(id)
            .await
            .expect("查询")
            .expect("存在");
        assert_eq!(record.local_port, 18082, "实际端口应落库");
        assert_eq!(
            manager.access_service(id).await.expect("存在").local_port,
            18082
        );

        // 达到重试上限：全部占用则上抛错误。
        let error = manager
            .bind_access_local_port(id, 20000, |port| async move {
                let _ = port;
                Err::<(u16, ()), anyhow::Error>(
                    std::io::Error::new(std::io::ErrorKind::AddrInUse, "占用").into(),
                )
            })
            .await
            .expect_err("应因超出重试上限而失败");
        assert!(
            error.to_string().contains("次尝试均失败"),
            "错误应说明重试耗尽: {error}"
        );
        // 失败不改已持久化的端口。
        assert_eq!(
            manager
                .database
                .get_access_service_by_id(id)
                .await
                .expect("查询")
                .expect("存在")
                .local_port,
            18082
        );

        // 随机端口（0）：只探测一次，成功后把系统分配值落库。
        let (bound, _) = manager
            .bind_access_local_port(id, 0, |port| async move {
                assert_eq!(port, 0, "随机端口只应请求一次");
                Ok((54321, "random"))
            })
            .await
            .expect("随机端口应成功");
        assert_eq!(bound, 54321);
        assert_eq!(
            manager
                .database
                .get_access_service_by_id(id)
                .await
                .expect("查询")
                .expect("存在")
                .local_port,
            54321
        );
    }

    /// 多条访问记录可指向同一被动服务（不同密码/端口），互不影响。
    #[tokio::test]
    async fn multiple_access_rows_share_passive_service() {
        let manager = manager().await;
        let first = manager
            .database
            .add_access_service(&access("svc-shared", 9090))
            .await
            .expect("种子 1");
        let second = manager
            .database
            .add_access_service(&access("svc-shared", 9091))
            .await
            .expect("种子 2");
        let manager = ServiceManager::new((*manager.database).clone())
            .await
            .expect("重建");
        manager
            .apply_access_routes(vec![
                AccessRoute {
                    id: first,
                    peer_id: "peer_a".into(),
                    virtual_ip: "100.64.0.11".into(),
                },
                AccessRoute {
                    id: second,
                    peer_id: "peer_a".into(),
                    virtual_ip: "100.64.0.11".into(),
                },
            ])
            .await;

        let online = ["peer_a".to_owned()].into_iter().collect();
        let blacklisted = HashSet::new();
        let candidates = manager.evaluate_access_targets(&online, &blacklisted).await;
        assert_eq!(candidates.len(), 2, "两条记录都应成为候选");
        assert_eq!(
            candidates
                .iter()
                .map(|service| service.id)
                .collect::<Vec<_>>(),
            vec![first, second],
            "候选按自增主键排序"
        );

        // 只推进第一条的状态，第二条不受影响。
        manager
            .mark_access_connecting(first, Some("peer_a".into()))
            .await;
        assert_eq!(
            manager.access_service(first).await.expect("存在").state,
            service_state::CONNECTING
        );
        assert_eq!(
            manager.access_service(second).await.expect("存在").state,
            service_state::DISCONNECTED
        );
    }

    /// 停止/恢复发布服务：停止后不再进入待发布队列/状态机候选，恢复后
    #[tokio::test]
    async fn publish_services_can_be_stopped_resumed_and_deleted() {
        let manager = manager().await;
        let service = publish("pub-1", "peer_a");
        manager
            .database
            .add_publish_service(&service)
            .await
            .expect("种子");
        manager
            .state
            .lock()
            .await
            .publish
            .insert(service.id.clone(), service.clone());

        let online = HashSet::from(["peer_a".to_owned()]);
        assert_eq!(manager.pending_publishes().await.len(), 1);
        assert_eq!(
            manager
                .evaluate_publish_targets(&online, &HashSet::new())
                .await
                .len(),
            1
        );

        // 停止：状态回落、不再发布、状态机不再给候选。
        let stopped = manager
            .set_publish_enabled("pub-1", false)
            .await
            .expect("更新")
            .expect("存在");
        assert_eq!(stopped.disabled, 1);
        assert_eq!(stopped.state, service_state::DISCONNECTED);
        assert!(
            manager.pending_publishes().await.is_empty(),
            "停止后不应再发布"
        );
        assert!(
            manager
                .evaluate_publish_targets(&online, &HashSet::new())
                .await
                .is_empty(),
            "停止的服务不参与状态机评估"
        );
        let stored = manager.publish_service("pub-1").await.expect("记录仍在");
        assert_eq!(stored.disabled, 1, "停止状态应落库/落内存");

        // 恢复：重新进入待发布队列。
        let resumed = manager
            .set_publish_enabled("pub-1", true)
            .await
            .expect("更新")
            .expect("存在");
        assert_eq!(resumed.disabled, 0);
        assert_eq!(
            manager.pending_publishes().await.len(),
            1,
            "恢复后应重新发布"
        );

        // 删除：内存与数据库都不再有。
        assert!(manager.remove_publish_service("pub-1").await.expect("删除"));
        assert!(manager.publish_service("pub-1").await.is_none());
        assert!(manager
            .database
            .get_publish_service_by_id("pub-1")
            .await
            .expect("查询")
            .is_none());
    }

    /// 发布到本机（目标 == 本端 Peer ID）等价本地端口转发：只有具备
    /// Server 节点能力（clientd）的进程可以承接，且不需要节点类型解析器。
    #[tokio::test]
    async fn publish_to_self_requires_server_node_capability() {
        let manager = manager().await;
        manager.set_own_peer_id("self-peer");

        // 普通进程（非 Server 模式）：拒绝，错误信息要点明“本机未以 Server 模式运行”。
        let error = manager
            .add_publish_service(publish("pub-self", "self-peer"))
            .await
            .expect_err("非 Server 进程不能作为发布目标");
        assert!(
            error.to_string().contains("本机未以 Server 模式运行"),
            "错误信息应说明本机不是 Server 节点: {error}"
        );

        // Server 进程：不需要注入节点类型解析器即可放行。
        manager.set_server_node_enabled(true);
        let id = manager
            .add_publish_service(publish("pub-self", "self-peer"))
            .await
            .expect("Server 进程发布到本机应放行");
        assert_eq!(id, "pub-self");
        assert!(manager.publish_service("pub-self").await.is_some());

        // 改配置时同样放行。
        manager
            .update_publish_service(publish("pub-self", "self-peer"))
            .await
            .expect("修改本机发布目标应放行")
            .expect("记录存在");
    }

    /// 目标为本机时不看信令在线集合、也不看节点类型：本进程就是入口。
    #[tokio::test]
    async fn self_publish_is_always_online_and_never_invalid_target() {
        let manager = manager().await;
        manager.set_own_peer_id("self-peer");
        manager.set_server_node_enabled(true);
        manager
            .add_publish_service(publish("pub-self", "self-peer"))
            .await
            .expect("Server 进程发布到本机应放行");
        // 即使服务端把本机误报成普通节点，也不能拦下本机发布。
        manager
            .apply_node_types(&HashMap::from([("self-peer".to_owned(), NodeType::Node)]))
            .await;

        // 在线集合里没有自己（信令未连通/未返回）也必须进入候选。
        let candidates = manager
            .evaluate_publish_targets(&HashSet::new(), &HashSet::new())
            .await;
        assert_eq!(candidates.len(), 1, "本机发布始终可发布: {candidates:?}");
        assert_eq!(candidates[0].id, "pub-self");
        let state = manager.publish_service("pub-self").await.expect("记录仍在");
        assert_eq!(state.state, service_state::DISCONNECTED);
        assert!(
            !manager.pending_publishes().await.is_empty(),
            "本机发布应在待发布集合里"
        );

        // 普通远端目标仍按原规则判定离线，证明上面的放行只针对本机。
        let remote = publish("pub-remote", "peer_other");
        manager
            .database
            .add_publish_service(&remote)
            .await
            .expect("写库");
        manager
            .state
            .lock()
            .await
            .publish
            .insert(remote.id.clone(), remote);
        let _ = manager
            .evaluate_publish_targets(&HashSet::new(), &HashSet::new())
            .await;
        assert_eq!(
            manager
                .publish_service("pub-remote")
                .await
                .expect("记录仍在")
                .state,
            service_state::PEER_OFFLINE
        );
    }

    /// 信令断开只应把依赖 P2P 通道的发布置回 Disconnected，不能波及本机发布。
    #[tokio::test]
    async fn channel_down_does_not_reset_self_publish() {
        let manager = manager().await;
        manager.set_own_peer_id("self-peer");
        manager.set_server_node_enabled(true);
        manager
            .add_publish_service(publish("pub-self", "self-peer"))
            .await
            .expect("放行");
        manager
            .set_node_type_resolver(Arc::new(FakeResolver::new(&[(
                "peer_server",
                NodeType::Server,
            )])))
            .await;
        manager
            .add_publish_service(publish("pub-remote", "peer_server"))
            .await
            .expect("放行");
        manager.mark_publish_connected("pub-self", 9001).await;
        manager.mark_publish_connected("pub-remote", 9002).await;

        manager.mark_services_channel_down().await;

        assert_eq!(
            manager
                .publish_service("pub-self")
                .await
                .expect("记录仍在")
                .state,
            service_state::CONNECTED,
            "本机发布走本地转发，不应随信令断开"
        );
        assert_eq!(
            manager
                .publish_service("pub-remote")
                .await
                .expect("记录仍在")
                .state,
            service_state::DISCONNECTED,
            "远端发布仍应随通道断开回落"
        );
    }
}
