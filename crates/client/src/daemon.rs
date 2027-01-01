//! 守护进程主体：两个 bin 与 iOS FFI（staticlib）共用的启动入口。

use std::{
    collections::{HashMap, HashSet, VecDeque},
    env,
    sync::Arc,
    time::Duration,
};

use crate::cli::parse_cli;
use crate::coordination::{
    allocate_peer_id, clamp_publish_services_for, compute_offer_targets, fetch_access_routes,
    fetch_official_servers, query_peer_status,
};
use crate::runtime::{offer_to_all_online_targets, run_event_loop, AppState, SessionHost};
use crate::signal::{
    connect_with_backoff, register_peer, web_request, PendingWeb, WebRelay, RECONNECT_BASE_DELAY,
};
use anyhow::{Context, Result};
use client::bandwidth::BandwidthSupervisor;
use client::{
    policy::{parse_policy_response, PolicyManager},
    proxy::{ProxyBridge, RoutedFrame, TcpProxyTarget},
    service_manager::{LifecycleEvent, ServiceEvent, ServiceManager},
    session::{
        EndpointHelloState, SessionEnv, SessionManager, SessionUdpRegistry, TaggedUdpInbound,
    },
    storage::Database,
    transport::local_candidate_ips_effective,
    turn::TurnPacket,
    udp_proxy::{RoutedUdp, UdpProxyListener, UdpProxyTarget},
    wireguard::runtime::WireGuardRuntime,
};
use shared_control::protocol::SignalMessage;
use str0m::channel::ChannelId;
use tokio::sync::mpsc;
use tracing::{info, warn};

/// 本地兜底生成 Peer ID：`a` + 5 位数字（`a20001` ~ `a99999`）。
fn local_peer_id() -> String {
    let suffix = 20001u32 + (uuid::Uuid::new_v4().as_u128() as u32 % 80_000);
    format!("a{suffix}")
}

/// 双写 writer：tracing 同时落到 stderr 与诊断文件（按大小滚动备份）。
struct TeeWriter {
    path: std::sync::Arc<std::path::PathBuf>,
}

impl std::io::Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // 文件写失败不影响 stderr；stderr 在服务上下文里写失败也不影响文件。
        let _ = common::log_rotate::append(&self.path, buf);
        std::io::stderr().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stderr().flush()
    }
}

/// GUI 是否请求了重启。
static RESTART_REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 事件循环/启动流程共用的"重启请求"唤醒器。
static RESTART_NOTIFY: std::sync::Mutex<Option<std::sync::Arc<tokio::sync::Notify>>> =
    std::sync::Mutex::new(None);

/// 注册事件循环使用的重启通知器（`run_daemon` 启动时调用；同进程重启
pub fn register_restart_notify(notify: std::sync::Arc<tokio::sync::Notify>) {
    if let Ok(mut guard) = RESTART_NOTIFY.lock() {
        *guard = Some(notify);
    }
}

/// 取重启通知器；未注册时返回一个永不触发的独立实例。
pub fn restart_notify() -> std::sync::Arc<tokio::sync::Notify> {
    if let Ok(guard) = RESTART_NOTIFY.lock() {
        if let Some(notify) = guard.as_ref() {
            return std::sync::Arc::clone(notify);
        }
    }
    std::sync::Arc::new(tokio::sync::Notify::new())
}

/// 等待一次重启请求（启动/重连阶段使用）。
pub async fn wait_for_restart() {
    restart_notify().notified().await;
}

/// 标记"本次退出是重启请求"。
pub fn mark_restart_requested() {
    RESTART_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
    let notify = restart_notify();
    // 唤醒正在等待的主循环/信令重连；如果此刻还没有等待者，保留一个许可，
    // 避免核心仍在启动阶段时丢失“停止”通知（否则旧核心会继续持有旧 TUN fd）。
    notify.notify_waiters();
    notify.notify_one();
}

/// 本次退出是否由重启请求触发。
pub fn restart_requested() -> bool {
    RESTART_REQUESTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// 进程入口。
fn spawn_audit_uploader(
    db: Database,
    peer_id: String,
    token: Option<String>,
    ws_out_tx: mpsc::UnboundedSender<SignalMessage>,
    pending: PendingWeb,
    interval: Duration,
    batch_size: usize,
) {
    let Some(token) = token.filter(|value| !value.trim().is_empty()) else {
        warn!("审计上报已启用但缺少 user_token，跳过上报任务（本地审计继续记录）");
        return;
    };
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval.max(Duration::from_secs(1)));
        loop {
            ticker.tick().await;
            let rows = match db.pending_local_audit(batch_size as i64).await {
                Ok(rows) => rows,
                Err(error) => {
                    warn!(%error, "读取待上报审计日志失败");
                    continue;
                }
            };
            if rows.is_empty() {
                continue;
            }
            let ids: Vec<i64> = rows.iter().map(|(id, _)| *id).collect();
            let events: Vec<serde_json::Value> = rows
                .iter()
                .map(|(_, log)| {
                    serde_json::json!({
                        "timestamp": log.timestamp,
                        "actor_ip": log.actor_ip,
                        "event_category": log.event_category,
                        "action": log.action,
                        "target": log.target,
                        "status": log.status,
                        "details": log.details,
                    })
                })
                .collect();
            let body = serde_json::json!({
                "token": token,
                "peer_id": peer_id,
                "events": events
            })
            .to_string();
            match web_request(&ws_out_tx, &pending, "POST", "/api/v1/audit/ingest", &body).await {
                Ok((status, _)) if (200..300).contains(&status) => {
                    if let Err(error) = db.mark_local_audit_uploaded(&ids).await {
                        warn!(%error, "标记审计日志已上报失败");
                    }
                }
                Ok((status, body)) => warn!(status, body = %body, "审计日志上报被拒绝"),
                Err(error) => warn!(%error, "审计日志上报失败"),
            }
        }
    });
}

/// 守护进程的真正主体（两种跑法共用）。
pub fn is_clientd_binary() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .is_some_and(|stem| stem == "clientd")
}

/// 下一步是"丢掉无效凭据重试"还是"保持进程存活慢速重试"。
fn degrade_after_rejection(
    service_event_tx: &mpsc::Sender<ServiceEvent>,
    verify_token: &mut Option<String>,
    server_info: &mut Option<common::ServerNodeInfo>,
    reason: &str,
) -> bool {
    let message = crate::friendly_error::registration_rejected(reason, false);
    let _ = service_event_tx.try_send(ServiceEvent::RegistrationRejected {
        message: message.clone(),
    });
    // 落盘给 `service-installer status`：GUI 据此显示红色提示并引导重新绑定。
    crate::startup_error::record("registration", &message);
    if verify_token.is_some() {
        warn!(
            %reason,
            "注册凭据被服务端否定：丢弃凭据，降级为未绑定普通节点继续启动（可在界面重新绑定用户）"
        );
        *verify_token = None;
        if server_info.is_some() {
            warn!("Server 身份同样需要有效凭据：本次以普通节点运行");
            *server_info = None;
        }
        return true;
    }
    false
}

/// 换号（首次分配 / 冲突）后的再次注册：与启动路径一致的自愈策略。
async fn register_again(
    ws: &mut crate::signal::SignalSocket,
    peer_id: &str,
    verify_token: &mut Option<String>,
    server_info: &mut Option<common::ServerNodeInfo>,
    prelude: &mut VecDeque<String>,
    service_event_tx: &mpsc::Sender<ServiceEvent>,
    degraded_token: &mut bool,
) -> Result<crate::signal::RegisterOutcome> {
    loop {
        let outcome = register_peer(
            &mut *ws,
            peer_id,
            verify_token,
            &mut *prelude,
            server_info.clone(),
        )
        .await?;
        let Some(reason) = outcome.rejected.clone() else {
            return Ok(outcome);
        };
        if outcome.retriable {
            let message = crate::friendly_error::registration_rejected(&reason, true);
            let delay = crate::runtime::REGISTRATION_RETRY_DELAY;
            warn!(%reason, delay_secs = delay.as_secs(), "注册暂时失败，退避后重试");
            let _ = service_event_tx.try_send(ServiceEvent::RegistrationRejected { message });
            tokio::time::sleep(delay).await;
            continue;
        }
        if degrade_after_rejection(service_event_tx, verify_token, server_info, &reason) {
            *degraded_token = true;
            tokio::time::sleep(RECONNECT_BASE_DELAY).await;
            continue;
        }
        let delay = crate::signal::RECONNECT_MAX_DELAY;
        warn!(
            %reason,
            delay_secs = delay.as_secs(),
            "注册被永久拒绝且没有可丢弃的凭据：保持进程存活并慢速重试"
        );
        tokio::time::sleep(delay).await;
    }
}

/// 解析配置项里的相对路径：**先按 config.ini 所在目录找，找不到再按运行目录
fn resolve_runtime_path(
    raw: &str,
    config_base_dir: Option<&std::path::Path>,
    home: &std::path::Path,
) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(raw);
    if path.is_absolute() {
        return path;
    }
    if let Some(dir) = config_base_dir {
        let candidate = dir.join(&path);
        if candidate.exists() {
            return candidate;
        }
    }
    home.join(path)
}

pub async fn run_daemon(force_server: bool, cli_args: &[String]) -> Result<()> {
    // 同进程重启（移动端 VIP 重建）时清掉上一次的退出标记，否则新的
    RESTART_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);
    // 日志级别可用 `TAROMESH_LOG` 覆盖，语法同 `RUST_LOG`。
    let mut cli = parse_cli(cli_args.iter().cloned())?;
    // 独立服务端二进制 `clientd` 默认就是 Server 模式；普通 `client` 仍需
    if force_server {
        cli.server.enabled = true;
    }
    // —— 生效配置：命令行 > 配置文件 > 环境变量 ——
    let effective = crate::config::load(&cli)?;
    if force_server && !effective.server_mode {
        // 首次部署允许没有 user_token：先以普通节点上线，GUI 通过 IPC
        warn!(
            "clientd 暂未启用 server 模式（缺少 user_token 或 mode!=server）；\
             先以普通节点上线以便完成用户注册/绑定"
        );
    }
    let spec = effective.log_filter.clone();
    let filter = tracing_subscriber::EnvFilter::new(spec);
    // 日志滚动策略来自 config.ini（默认 20m / 10 份备份），首次打开前生效。
    common::log_rotate::configure(common::log_rotate::RotationPolicy {
        max_size_bytes: effective.log_max_size,
        max_backups: effective.log_max_backups,
    });
    // 服务模式（SCM 拉起）stderr 无人接收，把 tracing 双写进诊断文件。
    match std::env::var("TAROMESH_LOG_FILE")
        .ok()
        .map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
    {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            match common::log_rotate::ensure_ready(&path) {
                Ok(()) => {
                    let path = std::sync::Arc::new(path);
                    // try_init：同一进程里重复 run_daemon（移动端宿主重启核心）
                    if tracing_subscriber::fmt()
                        .with_env_filter(filter)
                        .with_writer(move || TeeWriter {
                            path: std::sync::Arc::clone(&path),
                        })
                        .try_init()
                        .is_err()
                    {
                        eprintln!("tracing subscriber 已安装，沿用现有配置");
                    }
                }
                Err(error) => {
                    // 打不开诊断文件也不能让守护进程起不来：退回只写 stderr。
                    eprintln!("打开 TAROMESH_LOG_FILE 失败（退回 stderr）: {error}");
                    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
                }
            }
        }
        None => {
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        }
    }
    if let Some(path) = effective.config_path.as_ref() {
        info!(config = %path.display(), instance = %effective.instance, "已加载配置文件");
    }
    // 配置文件所在目录：`[Service] signal_ca_file` / `[Rdp] shared_dir` 这类
    let config_base_dir = effective
        .config_path
        .as_ref()
        .and_then(|path| path.parent())
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf);
    // 配置 → 环境变量：这几项的取值点散落在底层（WireGuard 设备、信号 CA、
    if let Some(ca) = effective.signal_ca_file.as_ref() {
        // 相对路径先按配置目录找、找不到回退运行目录（见 resolve_runtime_path）：
        let home_dir = std::path::PathBuf::from(crate::cli::resolve_home(cli.home.as_deref()));
        let path = resolve_runtime_path(ca, config_base_dir.as_deref(), &home_dir);
        std::env::set_var(crate::signal::SIGNAL_CA_ENV, path);
    }
    // 组网服务：默认开启（`[Wireguard] enabled=1`），后端/MTU/接口名同样
    std::env::set_var(
        "TAROMESH_WIREGUARD",
        if effective.wireguard_enabled {
            "1"
        } else {
            "0"
        },
    );
    std::env::set_var("TAROMESH_WIREGUARD_BACKEND", &effective.wireguard_backend);
    std::env::set_var("TAROMESH_WIREGUARD_MTU", effective.mtu.to_string());
    std::env::set_var("TAROMESH_WIREGUARD_IFACE", &effective.wireguard_iface);
    std::env::set_var(
        "TAROMESH_BANDWIDTH_INTERVAL",
        effective.bandwidth_interval.as_secs().to_string(),
    );
    // —— Server 节点配置 ——
    let mut server_info = if effective.server_mode {
        info!(
            addr4 = %effective.server_info.addr4,
            addr6 = %effective.server_info.addr6,
            domain = %effective.server_info.domain,
            port_range = ?effective.server_info.port_range(),
            "以 Server 模式启动"
        );
        Some(effective.server_info.clone())
    } else {
        None
    };
    // 外网地址：用户没填时第一次自动探测（STUN / 本地全局地址），并写回
    if effective.server_mode
        && (!effective.server_addr4_configured || !effective.server_addr6_configured)
    {
        let (detected4, detected6, source) = crate::ipc_service::detect_external_addresses().await;
        let mut writes: Vec<(&str, &str, &str)> = Vec::new();
        if !effective.server_addr4_configured && !detected4.trim().is_empty() {
            if let Some(info) = server_info.as_mut() {
                info.addr4 = detected4.clone();
            }
            writes.push(("Server", "ipv4", detected4.as_str()));
        }
        if !effective.server_addr6_configured && !detected6.trim().is_empty() {
            if let Some(info) = server_info.as_mut() {
                info.addr6 = detected6.clone();
            }
            writes.push(("Server", "ipv6", detected6.as_str()));
        }
        if !writes.is_empty() {
            if let Some(path) = effective.config_path.as_ref() {
                match appconfig::update_file_values(path, &writes) {
                    Ok(()) => info!(source = %source, "已自动检测外网地址并写回 config.ini"),
                    Err(error) => warn!(%error, "写回自动检测的外网地址失败（不影响本次运行）"),
                }
            }
        }
    }
    // Web-Server 地址（旧 POLICY_SERVER）已从客户端移除：策略拉取、对端
    let user_type = env::var("TAROMESH_USER_TYPE").ok();

    // 服务状态事件 → 结构化日志：上层宿主订阅回调通道，把被动/发布服务的
    let (service_event_tx, service_event_rx) = mpsc::channel::<ServiceEvent>(64);

    // —— IPC 服务（GUI 控制面）——
    let ipc_shutdown = Arc::new(tokio::sync::Notify::new());
    // 重启通知：GUI 改完配置（换用户等）后让它退出，由服务管理器拉起。
    let ipc_restart = Arc::new(tokio::sync::Notify::new());
    // 同一个 Notify 也暴露给移动端 FFI 的 stop()，否则 mark_restart_requested
    register_restart_notify(Arc::clone(&ipc_restart));
    // 发布服务变更（新增/修改/恢复）→ 立即刷新目标在线状态并发布，不必等
    let refresh_wake = Arc::new(tokio::sync::Notify::new());
    // 一次性断开集合：GUI 的“断开”只拆当前会话，不写永久黑名单。
    let force_disconnect: Arc<std::sync::Mutex<HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(HashSet::new()));
    // 被动端远程桌面“断开”：只关闭该 Peer 的 `_rdp` 会话。
    let rdp_force_disconnect: Arc<std::sync::Mutex<HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(HashSet::new()));
    // 动态发布入口句柄：断开远程发布时关闭监听、释放端口。
    let served_listeners: Arc<std::sync::Mutex<HashMap<String, Vec<Arc<tokio::sync::Notify>>>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    // 断开远程发布后，服务 ID 需要从 dataplane 的 dynamic_entries 里移除，
    let dynamic_drop: Arc<std::sync::Mutex<HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(HashSet::new()));
    let latency_probes: crate::ipc_service::LatencyProbes =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let deferred_ipc = Arc::new(crate::ipc_service::DeferredHandler::new());
    let ipc_server = crate::runtime::start_ipc_server(
        Arc::clone(&deferred_ipc) as Arc<dyn ipc::IpcHandler>,
        effective.endpoints.clone(),
    )
    .await;
    // 事件通道：速度反馈等异步事件从这里流向 GUI / 内嵌 Web 界面。
    let (ipc_event_tx, mut ipc_event_rx) = mpsc::unbounded_channel::<ipc::IpcEvent>();
    // OpenWrt 内嵌 Web 界面的事件广播（仅 openwrt-web 构建）。
    #[cfg(feature = "openwrt-web")]
    let (web_event_tx, _web_event_rx) = tokio::sync::broadcast::channel::<ipc::IpcEvent>(64);
    {
        let ipc_server_for_events = ipc_server.as_ref().map(Arc::clone);
        #[cfg(feature = "openwrt-web")]
        let web_tx = web_event_tx.clone();
        tokio::spawn(async move {
            while let Some(event) = ipc_event_rx.recv().await {
                if let Some(server) = ipc_server_for_events.as_ref() {
                    server.broadcast(event.clone()).await;
                }
                #[cfg(feature = "openwrt-web")]
                {
                    let _ = web_tx.send(event);
                }
            }
        });
    }

    // —— 内嵌 HTTP 管理界面（OpenWrt）——
    #[cfg(feature = "openwrt-web")]
    {
        // 监听地址：环境变量 > config.ini 的 `[Web] listen` > 缺省 0.0.0.0:7081。
        let listen = env::var("TAROMESH_WEB_LISTEN")
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .or_else(|| effective.web.listen.trim().parse().ok())
            .unwrap_or_else(|| std::net::SocketAddr::from(([0, 0, 0, 0], 7081)));
        let handler = Arc::clone(&deferred_ipc) as Arc<dyn ipc::IpcHandler>;
        let events = web_event_tx.clone();
        let config_path = effective.config_path.clone();
        tokio::spawn(async move {
            // 内嵌模式：handler 就在本进程，连通性恒为在线。
            crate::web::start(listen, handler, events, config_path, None).await;
        });
    }

    // —— SQLite 库：业务表与本端 Peer 身份同库，先于信令连接打开（身份要在
    // 注册前读出、注册后写回）——
    let home = crate::cli::resolve_data_home(cli.home.as_deref(), effective.config_path.as_deref());
    if let Err(error) = std::fs::create_dir_all(&home) {
        warn!(%error, home = %home, "运行目录创建失败，继续使用");
    }
    info!(home = %home, "运行目录");
    crate::startup_error::set_home(&home);
    let db_path = env::var("TAROMESH_DB").unwrap_or_else(|_| {
        let name = std::path::Path::new(&effective.database);
        if name.is_absolute() {
            effective.database.clone()
        } else {
            format!("{home}/{}", effective.database)
        }
    });
    let database = Database::init(&db_path).await?;
    // —— 升级迁移：旧版本把 Peer 身份单独存 `taromesh-identity.db`，合并后
    // 首次启动把它搬进本库，避免老用户无谓换号；搬完删掉旧文件 ——
    let legacy_identity = format!("{home}/taromesh-identity.db");
    if database.migrate_legacy_identity(&legacy_identity).await? {
        info!(legacy = %legacy_identity, "已从旧身份库迁移 Peer ID");
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{legacy_identity}{suffix}"));
        }
    }
    // —— 身份重置标记：移动端退出登录时会先停掉守护进程再写标记，本次
    // 启动据此清除本端 Peer ID（下次注册向服务端申请新号），然后删掉标记 ——
    let reset_marker = std::path::Path::new(&home).join("taromesh-reset-identity");
    if reset_marker.exists() {
        database.clear_peer_identity().await?;
        let _ = std::fs::remove_file(&reset_marker);
        info!("检测到身份重置标记，已清除本端 Peer ID");
    }
    let now_secs = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or_default()
    };
    // 指定的 Peer ID（命令行 > 配置文件的 [Gui] node_id）覆盖本地保存的 ID
    let cli_node_id = effective.node_id.clone();
    if let Some(node_id) = cli_node_id.as_ref() {
        database.set_peer_identity(node_id, now_secs()).await?;
    }
    // 无参启动：沿用本地保存的 ID；都没有才是首次启动（向服务端申请）。
    let requested_node_id = cli_node_id.clone().or(database.peer_identity().await?);
    // 首次启动还没有正式 ID：先用一次性占位 ID 完成注册，再向服务端申请。
    let provisional_node_id = requested_node_id
        .clone()
        .unwrap_or_else(|| format!("tmp-{}", uuid::Uuid::new_v4().simple()));

    // —— 先建立信令连接：客户端与外界的全部通信都经 Signal（Web 请求
    let signal_url = effective.signal_url.clone();
    if !effective.control_server_url.is_empty() {
        info!(
            control_server = %effective.control_server_url,
            signal_url = %signal_url,
            "连接拓扑：二级私有化控制面（Web Server 直连）"
        );
    } else {
        info!(signal_url = %signal_url, "连接拓扑：三级官方 SaaS（独立 Signal）");
    }
    // 用户绑定凭据：命令行 > 配置文件 > `TAROMESH_TOKEN` 环境变量。注册时带上，
    let mut verify_token = effective.user_token.clone();
    // 凭据被服务端永久否定后是否已降级为"未绑定普通节点"：降级属于失败
    let mut degraded_token = false;
    if cli.user_token.is_some() && verify_token.is_none() {
        warn!("--user_token 为空白，已忽略；未配置绑定凭据，将不执行用户绑定");
    }
    // 断线重连的退避间隔：每次失败翻倍至封顶，连接成功后重置回初值。
    let mut reconnect_delay = RECONNECT_BASE_DELAY;
    // 启动引导阶段的帧缓冲：此时事件循环尚未接管，同步中转请求的读写会
    let mut prelude: VecDeque<String> = VecDeque::new();
    // 首次连接与断线重连共用同一条"连接 + 注册 + 退避重试"路径。
    let mut ws;
    let mut outcome;
    loop {
        let Ok(next_ws) = connect_with_backoff(
            &signal_url,
            &provisional_node_id,
            &verify_token,
            server_info.clone(),
            &mut reconnect_delay,
        )
        .await
        else {
            // 宿主请求停止/重启（移动端 stop()）：还没进事件循环，直接收工。
            info!("收到退出/重启请求，启动流程中止");
            return Ok(());
        };
        ws = next_ws;
        info!(%provisional_node_id, has_token = verify_token.is_some(), "已向信令服务器发送注册消息");
        outcome = register_peer(
            &mut ws,
            &provisional_node_id,
            &verify_token,
            &mut prelude,
            server_info.clone(),
        )
        .await
        .unwrap_or_default();
        match outcome.rejected.clone() {
            Some(reason) if outcome.retriable => {
                let message = crate::friendly_error::registration_rejected(&reason, true);
                warn!(%reason, delay_secs = reconnect_delay.as_secs(), "注册暂时失败，退避后重试");
                let _ = service_event_tx.try_send(ServiceEvent::RegistrationRejected { message });
                tokio::time::sleep(reconnect_delay).await;
                reconnect_delay = (reconnect_delay * 2).min(crate::signal::RECONNECT_MAX_DELAY);
                continue;
            }
            Some(reason) => {
                // 永久拒绝（token 无效、节点归属不匹配等）：
                if degrade_after_rejection(
                    &service_event_tx,
                    &mut verify_token,
                    &mut server_info,
                    &reason,
                ) {
                    degraded_token = true;
                    tokio::time::sleep(RECONNECT_BASE_DELAY).await;
                    continue;
                }
                let delay = crate::signal::RECONNECT_MAX_DELAY;
                warn!(
                    %reason,
                    delay_secs = delay.as_secs(),
                    "注册被永久拒绝且没有可丢弃的凭据：保持进程存活并慢速重试"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            None => break,
        }
    }

    // —— Peer ID 解析 ——
    let mut peer_id = provisional_node_id.clone();
    let need_allocate = requested_node_id.is_none();
    // Server 节点注册后由服务端回填的最终信息（地址已补全、端口范围已
    let mut resolved_server: Option<common::ServerNodeInfo>;
    resolved_server = outcome.server.clone();
    // 冲突处理：**坚持使用配置/本地已保存的 ID，绝不自动换号。**
    let mut conflict = outcome.conflict;
    let mut conflict_attempts: u32 = 0;
    while conflict && !need_allocate {
        conflict_attempts = conflict_attempts.saturating_add(1);
        let delay = RECONNECT_BASE_DELAY
            .saturating_mul(1u32 << conflict_attempts.min(4))
            .min(crate::signal::RECONNECT_MAX_DELAY);
        if conflict_attempts == 1 {
            let _ = service_event_tx.try_send(ServiceEvent::PeerIdConflict {
                peer_id: peer_id.clone(),
                message: format!(
                    "Peer ID {peer_id} 已被另一条连接占用；保持该 ID 并重试，不会自动换号"
                ),
            });
        }
        warn!(
            %peer_id,
            attempt = conflict_attempts,
            delay_secs = delay.as_secs(),
            "Peer ID 仍被占用，退避后用同一 ID 重试（不换号）"
        );
        tokio::time::sleep(delay).await;
        outcome = register_again(
            &mut ws,
            &peer_id,
            &mut verify_token,
            &mut server_info,
            &mut prelude,
            &service_event_tx,
            &mut degraded_token,
        )
        .await?;
        resolved_server = outcome.server.clone();
        conflict = outcome.conflict;
    }
    if need_allocate {
        let allocated = {
            let mut relay = WebRelay::Startup {
                ws: &mut ws,
                prelude: &mut prelude,
            };
            allocate_peer_id(&mut relay).await
        };
        match allocated {
            Some(new_id) => {
                if conflict {
                    let _ = service_event_tx.try_send(ServiceEvent::PeerIdConflict {
                        peer_id: peer_id.clone(),
                        message: format!("该 ID 已被其它连接占用，已改用 {new_id}"),
                    });
                }
                database.set_peer_identity(&new_id, now_secs()).await?;
                peer_id = new_id;
                // 换了 ID 就要用新 ID 重新登记（Server 节点的身份也挂在
                let outcome = register_again(
                    &mut ws,
                    &peer_id,
                    &mut verify_token,
                    &mut server_info,
                    &mut prelude,
                    &service_event_tx,
                    &mut degraded_token,
                )
                .await?;
                resolved_server = outcome.server.clone();
                info!(%peer_id, "已从服务端领取 Peer ID 并重新注册");
            }
            None => {
                if need_allocate {
                    // 服务端不可达：本地按同样规则兜底生成一个合规 ID
                    let fallback = local_peer_id();
                    database.set_peer_identity(&fallback, now_secs()).await?;
                    peer_id = fallback;
                    let outcome = register_again(
                        &mut ws,
                        &peer_id,
                        &mut verify_token,
                        &mut server_info,
                        &mut prelude,
                        &service_event_tx,
                        &mut degraded_token,
                    )
                    .await?;
                    resolved_server = outcome.server.clone();
                    warn!(
                        %peer_id,
                        "申请 Peer ID 失败，已本地生成一个（唯一性待服务端恢复后校验）"
                    );
                } else {
                    warn!(%peer_id, "申请 Peer ID 失败，继续使用当前 ID");
                }
            }
        }
    } else {
        // 用的是命令行/本地已有的 ID：确保它被持久化（下次无参启动沿用）。
        database.set_peer_identity(&peer_id, now_secs()).await?;
    }
    // 注册与 Peer ID 已就绪：清除上一次启动失败留下的错误标记，GUI 不再
    if !degraded_token {
        crate::startup_error::clear();
    }
    info!(%peer_id, "启动客户端（服务配置由 SQLite 数据库驱动，CLI 不带端口参数）");
    // 把当前 Peer ID 写回配置文件（`[Gui] node_id`）：界面能看到它，下次
    if let Some(path) = effective.config_path.as_ref() {
        if let Err(error) = crate::config::write_back_node_id(path, &peer_id) {
            warn!(%error, "写回配置里的 node_id 失败（不影响本次运行）");
        }
    }

    // SQLite 库已在信令连接前打开（业务表与 Peer 身份同库）。
    let audit_sink = client::audit::AuditSink::start(database.clone(), effective.audit_enabled);
    client::audit::spawn_maintenance(database.clone());
    info!(%db_path, "SQLite 数据库已就绪");
    // Server 节点信息落库：地址（服务端已按注册连接来源回填）与端口范围。
    if let Some(resolved) = resolved_server.clone().or_else(|| server_info.clone()) {
        let record = client::storage::ServerNodeRecord {
            addr4: resolved.addr4.clone(),
            addr6: resolved.addr6.clone(),
            domain: resolved.domain.clone(),
            port_begin: resolved.port_range_begin.unwrap_or(0),
            port_end: resolved.port_range_end.unwrap_or(0),
        };
        database.set_server_node(&record, now_secs()).await?;
        info!(
            addr4 = %record.addr4,
            addr6 = %record.addr6,
            domain = %record.domain,
            port_range = ?record.port_range(),
            "Server 节点信息已落库"
        );
    }
    // 服务管理器持有数据库的共享句柄；主循环的黑名单检查继续用 `database`。
    let service_manager = ServiceManager::new(database.clone())
        .await
        .context("无法初始化服务管理器")?;
    // 本端身份与 Server 能力：发布目标等于自己的 Peer ID 时走本地端口转发
    // （不建 P2P 通道），只有 `clientd`（Server 模式）能承接。
    service_manager.set_own_peer_id(peer_id.clone());
    service_manager.set_server_node_enabled(force_server);
    if force_server {
        // 服务器自有域名：客户端发布的自定义域名不得落在其下。
        service_manager.set_server_domain(effective.server_info.domain.clone());
    }
    // 核心功能模块开关：内网穿透（发布服务）关闭时不加载/不发布/不接受，
    service_manager.set_publish_module_enabled(effective.publish_enabled);
    service_manager.set_wireguard_module_enabled(effective.wireguard_enabled);
    service_manager.set_rdp_allow_multiple(effective.rdp_allow_multiple);
    service_manager
        .register_callback(service_event_tx.clone())
        .await;
    info!(
        publish_enabled = effective.publish_enabled,
        "内网穿透（发布服务）模块{}",
        if effective.publish_enabled {
            "已启用"
        } else {
            "已禁用"
        }
    );
    // 发布到本机的回环入口随进程退出而消失：清掉上一进程留下的自发布记录，
    // 避免泛域名路由指向一个已不存在的本地端口；稍后由事件循环重新登记。
    for served in service_manager.served_publishes().await {
        if served.peer_id == peer_id {
            service_manager
                .remove_served_publish(&served.peer_id, &served.service_id)
                .await;
        }
    }

    // clientd 专属：内嵌 TURN、HTTP/HTTPS 泛域名发布与 443 端口复用。
    #[cfg(feature = "server")]
    if force_server {
        // 用**自动探测后**的 server_info：TURN 的 external_ip 留空时必须
        let server_info_for_turn = server_info.as_ref().unwrap_or(&effective.server_info);
        client::server::start(
            &effective.http,
            &effective.turn,
            server_info_for_turn,
            service_manager.clone(),
        )
        .await?;
    }

    // 带宽统计监管器（阶段一）：默认关闭，开关与间隔可在运行时经
    let bandwidth_tx = service_event_tx.clone();
    let bandwidth_ipc_tx = ipc_event_tx.clone();
    let bandwidth = std::sync::Arc::new(BandwidthSupervisor::from_env(
        move |samples: Vec<client::bandwidth::BandwidthSample>| {
            for sample in &samples {
                let _ = bandwidth_tx.try_send(ServiceEvent::Bandwidth(sample.clone()));
                let _ = bandwidth_ipc_tx.send(ipc::IpcEvent::Speed {
                    bytes_up_per_sec: sample.bytes_up_per_sec.round() as u64,
                    bytes_down_per_sec: sample.bytes_down_per_sec.round() as u64,
                });
            }
        },
    ));
    bandwidth.spawn_monitor();
    info!(
        enabled = bandwidth.tracker().is_enabled(),
        interval_secs = bandwidth.tracker().interval().as_secs(),
        "[Bandwidth] 带宽统计已初始化（默认关闭，需经 bandwidth_set 开启）"
    );

    // 网络损伤注入（仅测试用）：**在这里**急切初始化，而不是等到事件循环
    {
        let spec = client::netem::describe_global();
        if spec != "disabled" {
            info!("[Netem] 网络损伤已启用 {spec}");
        }
    }
    // 发布状态回置 Disconnected。状态是陈旧记录——对端的动态入口可能已随
    service_manager.reset_publish_disconnected().await;
    let audit_sink_for_events = audit_sink.clone();
    let audit_peer_id = peer_id.clone();
    let audit_ip = crate::signal::public_ip();
    tokio::spawn(async move {
        let mut service_event_rx = service_event_rx;
        while let Some(event) = service_event_rx.recv().await {
            match event {
                ServiceEvent::Passive(event) => {
                    audit_sink_for_events.record(
                        &audit_peer_id,
                        &audit_ip,
                        "service",
                        "passive.state",
                        &event.service_id,
                        "success",
                        serde_json::json!({
                            "name": event.name,
                            "state": event.state,
                            "remote_peer": event.remote_peer_id,
                        }),
                    );
                    info!(
                    service_id = %event.service_id,
                    name = %event.name,
                    remote_peer = %event.remote_peer_id.as_deref().unwrap_or("-"),
                    state = %event.state,
                    "[PassiveService Event] Service: {}, ID: {}, State: {} (Remote: {})",
                    event.name,
                    event.service_id,
                    event.state,
                    event.remote_peer_id.as_deref().unwrap_or("-")
                    );
                    if client::rdp::is_rdp_service(&event.name) {
                        if event.state == "Connected" {
                            if let Some(peer_id) = event.remote_peer_id.as_deref() {
                                client::rdp::active::set(&event.service_id, peer_id);
                            }
                        } else if matches!(
                            event.state.as_str(),
                            "Listening" | "Disconnected" | "Stopped" | "Blacklisted"
                        ) {
                            client::rdp::active::clear();
                        }
                    }
                }
                ServiceEvent::Publish(event) => {
                    audit_sink_for_events.record(
                        &audit_peer_id,
                        &audit_ip,
                        "service",
                        "publish.state",
                        &event.service_id,
                        "success",
                        serde_json::json!({
                            "name": event.name,
                            "target_peer": event.target_peer_id,
                            "state": event.state,
                        }),
                    );
                    info!(
                    service_id = %event.service_id,
                    name = %event.name,
                    target_peer = %event.target_peer_id,
                    state = %event.state,
                    "[PublishService Event] Service: {}, Target: {}, State: {}",
                    event.name,
                    event.target_peer_id,
                    event.state
                    );
                }
                ServiceEvent::Access(event) => {
                    audit_sink_for_events.record(
                        &audit_peer_id,
                        &audit_ip,
                        "service",
                        "access.state",
                        &event.passive_service_id,
                        "success",
                        serde_json::json!({
                            "service_id": event.service_id,
                            "local_port": event.local_port,
                            "target_peer": event.target_peer_id,
                            "state": event.state,
                        }),
                    );
                    info!(
                    service_id = event.service_id,
                    passive_service_id = %event.passive_service_id,
                    target_peer = %event.target_peer_id.as_deref().unwrap_or("-"),
                    local_port = event.local_port,
                    state = %event.state,
                    "[AccessService Event] Service ID: {}, Local Port: {}, State: {}",
                    event.passive_service_id,
                    event.local_port,
                    event.state
                    );
                }
                // 生命周期动作（阶段一）：新增/修改/删除的停启全过程。
                ServiceEvent::Lifecycle(event) => match event {
                    LifecycleEvent::Passive {
                        service_id,
                        name,
                        phase,
                        reason,
                        detail,
                    } => info!(
                        service_id = %service_id,
                        name = %name,
                        phase = phase.as_str(),
                        reason = %reason,
                        detail = %detail,
                        "[PassiveService Lifecycle] Service: {}, ID: {}, Phase: {} ({}) {}",
                        name,
                        service_id,
                        phase.as_str(),
                        reason,
                        detail
                    ),
                    LifecycleEvent::Publish {
                        service_id,
                        name,
                        phase,
                        reason,
                        detail,
                    } => info!(
                        service_id = %service_id,
                        name = %name,
                        phase = phase.as_str(),
                        reason = %reason,
                        detail = %detail,
                        "[PublishService Lifecycle] Service: {}, ID: {}, Phase: {} ({}) {}",
                        name,
                        service_id,
                        phase.as_str(),
                        reason,
                        detail
                    ),
                    LifecycleEvent::Access {
                        service_id,
                        passive_service_id,
                        phase,
                        reason,
                        detail,
                    } => info!(
                        service_id,
                        passive_service_id = %passive_service_id,
                        phase = phase.as_str(),
                        reason = %reason,
                        detail = %detail,
                        "[AccessService Lifecycle] Service ID: {}, Target: {}, Phase: {} ({}) {}",
                        service_id,
                        passive_service_id,
                        phase.as_str(),
                        reason,
                        detail
                    ),
                },
                ServiceEvent::Audit(event) => {
                    audit_sink_for_events.record(
                        &audit_peer_id,
                        &audit_ip,
                        "tunnel",
                        &event.kind,
                        &event.peer_id,
                        "success",
                        serde_json::json!({ "detail": event.detail, "occurred_at": event.occurred_at }),
                    );
                    info!(peer = %event.peer_id, kind = %event.kind, detail = %event.detail, "[Audit Hook] P2P 事件");
                }
                // 带宽统计反馈（阶段一）：周期产出，默认关闭状态下不会触发。
                ServiceEvent::Bandwidth(sample) => info!(
                    service = %client::bandwidth::describe(sample.kind, &sample.service_id),
                    up_kbps = sample.bytes_up_per_sec / 1024.0,
                    down_kbps = sample.bytes_down_per_sec / 1024.0,
                    total_up = sample.total_up,
                    total_down = sample.total_down,
                    "[Bandwidth] 上行 {:.1} KB/s 下行 {:.1} KB/s 累计 {}/{}",
                    sample.bytes_up_per_sec / 1024.0,
                    sample.bytes_down_per_sec / 1024.0,
                    sample.total_up,
                    sample.total_down,
                ),
                // Peer ID 冲突：已自动申请新 ID 并持久化，这里做结构化提示。
                ServiceEvent::PeerIdConflict { peer_id, message } => warn!(
                    %peer_id,
                    %message,
                    "[PeerID Conflict] Peer ID 冲突已自动处理"
                ),
                // 注册被服务端拒绝：把友好文案打进日志（GUI 侧通过 IPC
                ServiceEvent::RegistrationRejected { message } => {
                    warn!(%message, "[RegistrationRejected] 注册被服务端拒绝")
                }
            }
        }
    });

    // 经信令中转请求 Web Server 的 pending 表：request_id → 应答通道。
    let pending_web: PendingWeb = Arc::new(std::sync::Mutex::new(HashMap::new()));
    // 后台任务经 ws 发消息的出站通道：主循环 select 里统一写 socket。
    let (ws_out_tx, ws_out_rx) = mpsc::unbounded_channel::<SignalMessage>();
    if effective.audit_enabled && effective.audit_upload_enabled {
        spawn_audit_uploader(
            database.clone(),
            peer_id.clone(),
            // 用**降级后**实际生效的凭据：被服务端否定的 token 不该继续
            verify_token.clone(),
            ws_out_tx.clone(),
            pending_web.clone(),
            effective.audit_upload_interval,
            effective.audit_batch_size,
        );
    }
    // 发布目标类型校验器：经信令中转查服务端的节点类型表（server / node）。
    service_manager
        .set_node_type_resolver(Arc::new(crate::coordination::RelayNodeTypeResolver::new(
            ws_out_tx.clone(),
            pending_web.clone(),
        )))
        .await;
    // 启动引导阶段的帧缓冲：此时事件循环尚未接管，同步中转请求的读写会

    // —— 启动引导：策略 / 访问路由 / 在线状态全部经 Signal 中转 ——
    let policy = {
        let mut headers = std::collections::BTreeMap::new();
        headers.insert(
            "X-User-Type".to_owned(),
            user_type.unwrap_or_else(|| "no_user".to_owned()),
        );
        let mut relay = WebRelay::Startup {
            ws: &mut ws,
            prelude: &mut prelude,
        };
        match relay.request("GET", "/api/v1/policy", &headers, "").await {
            Ok((status, body)) => parse_policy_response(status, &body),
            Err(error) => {
                warn!(%error, "经信令中转拉取用户策略失败，降级为 no_user");
                parse_policy_response(502, &error)
            }
        }
    };
    let policy_manager = Arc::new(PolicyManager::new(policy.clone()));
    info!(
        max_connections = policy.max_connections,
        max_publish_ports = policy.max_publish_ports,
        rate_limit_kbps = ?policy.rate_limit_kbps,
        relays = policy.relays.len(),
        stuns = policy.stuns.len(),
        "用户策略已加载"
    );
    // 首页"外网 IP"：信令在远端时用注册回执的来源地址就够；信令跑在本机
    {
        let stuns = policy.stuns.clone();
        tokio::spawn(async move {
            if let Some(addr) = client::stun::discover_public_ip(&stuns).await {
                crate::signal::record_public_ip(&addr.ip().to_string());
                tracing::info!(public_ip = %addr.ip(), "STUN 公网 IP 探测成功");
            }
        });
    }

    // —— 服务编排：被动/发布/访问服务全部来自 SQLite ——
    let bound_account: Arc<std::sync::Mutex<Option<String>>> =
        Arc::new(std::sync::Mutex::new(None));
    // 被动服务（ToDesk 模式）启动即置 Listening，等待访客凭 id+password
    service_manager.mark_passive_listening().await;
    // 访问服务（ToDesk 访客侧）：Connecting/Connected 等瞬态回落
    service_manager.mark_access_disconnected().await;
    let mut passive_services = service_manager.passive_services().await;
    let publish_services = service_manager.publish_services().await;
    let access_services = service_manager.access_services().await;
    info!(
        passive = passive_services.len(),
        publish = publish_services.len(),
        access = access_services.len(),
        "已从数据库加载服务定义"
    );
    // 访问路由：`passive_service_id` → 托管 Peer。启动时经 Signal 中转
    let mut access_routes: HashMap<i64, String> = HashMap::new();
    {
        let ids: Vec<(i64, String)> = access_services
            .iter()
            .map(|service| (service.id, service.passive_service_id.clone()))
            .collect();
        let resolved = {
            let mut relay = WebRelay::Startup {
                ws: &mut ws,
                prelude: &mut prelude,
            };
            fetch_access_routes(&mut relay, &ids).await
        };
        for (id, peer_id, _virtual_ip) in &resolved {
            access_routes.insert(*id, peer_id.clone());
        }
        service_manager
            .apply_access_routes(
                resolved
                    .iter()
                    .map(
                        |(id, peer_id, virtual_ip)| client::service_manager::AccessRoute {
                            id: *id,
                            peer_id: peer_id.clone(),
                            virtual_ip: virtual_ip.clone(),
                        },
                    )
                    .collect(),
            )
            .await;
        info!(routes = access_routes.len(), "访问路由已解析");
    }

    // —— 发布目标类型校验 ——
    {
        let targets: HashSet<String> = publish_services
            .iter()
            .map(|service| service.remotepeerid.trim().to_owned())
            .filter(|peer_id| !peer_id.is_empty())
            .collect();
        if !targets.is_empty() {
            let types = {
                let mut relay = WebRelay::Startup {
                    ws: &mut ws,
                    prelude: &mut prelude,
                };
                crate::coordination::fetch_node_types(&mut relay, &targets).await
            };
            match types {
                Ok(types) => {
                    let invalid: Vec<&str> = publish_services
                        .iter()
                        .filter(|service| {
                            matches!(
                                types.get(&service.remotepeerid),
                                Some(client::service_manager::NodeType::Node)
                            )
                        })
                        .map(|service| service.remotepeerid.as_str())
                        .collect();
                    if !invalid.is_empty() {
                        warn!(
                            targets = ?invalid,
                            "部分发布服务的目标不是 server 类型节点，将不予发布"
                        );
                    }
                    service_manager.apply_node_types(&types).await;
                    info!(count = types.len(), "发布目标类型已校验");
                }
                Err(error) => {
                    warn!(%error, "发布目标类型查询失败，保持现状（不阻断已有发布服务）");
                }
            }
        }
        // 官方 Server 集合：只有发布到这些目标才受 max_publish_ports 限制。
        let official = {
            let mut relay = WebRelay::Startup {
                ws: &mut ws,
                prelude: &mut prelude,
            };
            fetch_official_servers(&mut relay).await
        };
        match official {
            Ok(ids) => {
                info!(count = ids.len(), "官方 Server 列表已加载");
                service_manager.set_official_servers(ids);
            }
            Err(error) => {
                warn!(%error, "官方 Server 列表查询失败：本次不对发布数量做截断");
            }
        }
    }

    // —— 阶段二/三：虚拟 IP + 内置组网服务 ——
    let wireguard = Arc::new(WireGuardRuntime::from_env());
    let wireguard_outcome = if client::wireguard::bootstrap::enabled_from_env() {
        // 先看本地有没有已持久化的虚拟 IP：有就直接复用，避免每次启动都
        let stored = database.virtual_ip().await.unwrap_or(None);
        let claimed = {
            let mut relay = WebRelay::Startup {
                ws: &mut ws,
                prelude: &mut prelude,
            };
            crate::coordination::claim_virtual_ip(&mut relay).await
        };
        let virtual_ip = match (stored, claimed) {
            (Some(stored), Some(claimed)) => {
                if crate::coordination::is_in_virtual_pool(&claimed) {
                    claimed
                } else {
                    stored
                }
            }
            (Some(stored), None) => stored,
            (None, Some(claimed)) => claimed,
            (None, None) => {
                warn!("虚拟 IP 领取失败且本地无记录，组网功能本次不可用");
                String::new()
            }
        };
        if virtual_ip.is_empty() {
            None
        } else {
            // 虚拟 IP 与服务表解耦单独存：它是**本机**属性，多条服务共用。
            if let Err(error) = database
                .set_virtual_ip(
                    &virtual_ip,
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0),
                )
                .await
            {
                warn!(%error, "虚拟 IP 本地持久化失败，下次启动将重新领取");
            }
            match client::wireguard::bootstrap::bootstrap(&database, &wireguard, &virtual_ip).await
            {
                Ok(outcome) => {
                    info!(
                        service_id = %outcome.service_id,
                        port = outcome.local_port,
                        restored = outcome.restored,
                        tunnel = outcome.tunnel_running,
                        "虚拟组网服务已就绪"
                    );
                    if let Some(reason) = &outcome.tunnel_error {
                        warn!(%reason, "组网隧道未建立（服务已注册，协议层可用）");
                    }
                    // 新增的 `_wireguard` 行需要重新加载进内存镜像，
                    service_manager.reload_passive_services().await;
                    Some(outcome)
                }
                Err(error) => {
                    warn!(%error, "虚拟组网服务初始化失败");
                    None
                }
            }
        }
    } else {
        // 被动服务被注册/展示（模块只是“不启动”，没有真正停用）。
        if let Err(error) = client::wireguard::bootstrap::disable(&database, &service_manager).await
        {
            warn!(%error, "关闭组网时清理 _wireguard 服务失败");
        }
        None
    };
    // 汇总一行，便于启动日志/E2E 一眼确认组网处于什么状态。
    match &wireguard_outcome {
        Some(outcome) => info!(
            virtual_ip = %outcome.virtual_ip,
            service_id = %outcome.service_id,
            port = outcome.local_port,
            restored = outcome.restored,
            tunnel = outcome.tunnel_running,
            "[WireGuard] 虚拟组网已初始化"
        ),
        None => info!("[WireGuard] 虚拟组网未启用"),
    }

    // —— 内置远程桌面（_rdp）——
    #[cfg(all(feature = "rdp", not(any(target_os = "ios", target_os = "android"))))]
    let rdp_enabled = env::var("TAROMESH_RDP")
        .ok()
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(effective.rdp_enabled);
    #[cfg(all(feature = "rdp", not(any(target_os = "ios", target_os = "android"))))]
    let rdp_password = env::var("TAROMESH_RDP_PASSWORD")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| effective.rdp_password.clone());
    #[cfg(all(feature = "rdp", not(any(target_os = "ios", target_os = "android"))))]
    let rdp_shared_dir = resolve_runtime_path(
        effective.rdp_shared_dir.trim(),
        config_base_dir.as_deref(),
        std::path::Path::new(&home),
    );
    #[cfg(all(feature = "rdp", not(any(target_os = "ios", target_os = "android"))))]
    let rdp_capture = rdp::capture::CaptureConfig {
        fps: effective.rdp_fps,
        quality: effective.rdp_quality,
        max_width: effective.rdp_max_width,
        bitrate_kbps: effective.rdp_bitrate_kbps,
        codec: rdp::CodecId::parse(&effective.rdp_codec).unwrap_or(rdp::CodecId::Jpeg),
        source: Default::default(),
        geometry: Default::default(),
        ffmpeg_path: effective.rdp_ffmpeg_path.clone(),
        ffmpeg_encoder: effective.rdp_ffmpeg_encoder.clone(),
        vaapi_device: effective.rdp_vaapi_device.clone(),
        audio_enabled: effective.rdp_audio_enabled,
        audio_device: effective.rdp_audio_device.clone(),
        whiteboard: Default::default(),
        ..Default::default()
    };
    #[cfg(all(feature = "rdp", not(any(target_os = "ios", target_os = "android"))))]
    match client::rdp::bootstrap(
        &database,
        &service_manager,
        rdp_enabled,
        rdp_password,
        effective.rdp_port,
        rdp_shared_dir,
        rdp_capture,
    )
    .await
    {
        Ok(outcome) if outcome.enabled => info!(
            service_id = %outcome.service_id,
            port = outcome.local_port,
            restored = outcome.restored,
            codec = outcome.codec.as_str(),
            worker = outcome.worker,
            "[RDP] 远程桌面服务已初始化"
        ),
        Ok(_) => info!("[RDP] 远程桌面未启用"),
        Err(error) => warn!(%error, "远程桌面 _rdp 初始化失败"),
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    info!("[RDP] 移动端不提供本机 host（仅 controller/viewer，连接对端桌面走网关）");
    #[cfg(all(
        not(feature = "rdp"),
        not(any(target_os = "ios", target_os = "android"))
    ))]
    info!("[RDP] 当前构建未启用远程桌面（无 RDP 构建：OpenWrt / 无桌面 Linux 服务器版）");

    // `_wireguard` / `_rdp` 的启停会增删被动服务行（关闭时删除、开启时
    passive_services = service_manager.passive_services().await;

    // 发布目标的在线/黑名单评估：在线集合来自 Signal 的**精准**状态查询
    let online_peers = {
        let query: HashSet<String> = publish_services
            .iter()
            .map(|service| service.remotepeerid.clone())
            .chain(access_routes.values().cloned())
            .collect();
        let mut relay = WebRelay::Startup {
            ws: &mut ws,
            prelude: &mut prelude,
        };
        match query_peer_status(&mut relay, &query).await {
            Ok(online) => online,
            Err(error) => {
                warn!(%error, "查询对端在线状态失败，全部发布服务先按离线处理");
                HashSet::new()
            }
        }
    };
    let mut all_blacklisted: HashSet<String> = database
        .active_blacklist()
        .await
        .unwrap_or_default()
        .into_iter()
        .collect();
    // 白名单模式：本端也只与白名单内 Peer 建链，未列入的在线目标视同阻断。
    if database
        .access_control()
        .await
        .map(|control| control.whitelist_enabled)
        .unwrap_or(false)
    {
        let whitelist: HashSet<String> = database
            .list_whitelist()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|entry| entry.peer_id)
            .collect();
        all_blacklisted.extend(
            online_peers
                .iter()
                .filter(|peer| !whitelist.contains(*peer))
                .cloned(),
        );
    }
    // 发布数量受套餐 max_publish_ports 限制，但只针对官方 Server；自有
    let publish_candidates = clamp_publish_services_for(
        service_manager
            .evaluate_publish_targets(&online_peers, &all_blacklisted)
            .await,
        policy_manager.policy().max_publish_ports,
        &service_manager.official_servers(),
    );
    // 访问服务评估：托管方离线 → PeerOffline、拉黑 → Blacklisted（均推事件），
    let access_candidates = service_manager
        .evaluate_access_targets(&online_peers, &all_blacklisted)
        .await;
    if !access_candidates.is_empty() {
        info!(
            candidates = access_candidates.len(),
            "访问服务建链候选已就绪"
        );
    }
    // —— 多会话：每个目标 Peer 一条独立会话（独立 socket + 独立引擎）——
    let offer_targets = compute_offer_targets(
        &publish_candidates,
        &access_candidates,
        &access_routes,
        &online_peers,
        &all_blacklisted,
        &peer_id,
    );

    // 会话共享环境：要绑定 socket 的本机地址 + 策略下发的 STUN/TURN 列表。
    let configured_relays = effective.relay_servers.clone();
    // 测试/运维逃生口：TAROMESH_TURN_LIST 设置后**完全覆盖**其它来源，
    // 不能与策略列表合并——否则 relay-only 测试会被带回其它 TURN 服务器，
    // 跨服务器 CreatePermission 必然 443。
    let relay_override = crate::turn::relay_override_from_env();
    let env_relays = common::relay_servers_from_env();
    let relays = match relay_override.clone() {
        Some(overrides) => {
            info!(
                overrides = overrides.len(),
                "TAROMESH_TURN_LIST 覆盖生效：忽略 config/环境变量/UserPolicy/默认中继列表"
            );
            common::merge_relay_servers(overrides)
        }
        None => common::select_relay_servers(
            configured_relays.iter().cloned(),
            None,
            env_relays.iter().cloned(),
            policy.relays.iter().cloned(),
            common::default_relay_servers(),
        ),
    };
    if relay_override.is_none() {
        info!(
            configured = configured_relays.len(),
            env = env_relays.len(),
            policy = policy.relays.len(),
            effective = relays.len(),
            urls = %relays
                .iter()
                .map(|relay| relay.url.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            "中继列表已按优先级合并去重"
        );
    } else {
        info!(
            effective = relays.len(),
            urls = %relays
                .iter()
                .map(|relay| relay.url.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            "中继列表使用 TAROMESH_TURN_LIST 覆盖"
        );
    }
    let session_env = SessionEnv {
        local_ips: local_candidate_ips_effective(&relays, &effective.wireguard_local_ip)?,
        relays,
        stuns: policy.stuns.clone(),
    };
    let mut sessions = SessionManager::new();
    let mut udp_registry = SessionUdpRegistry::new();
    // 共享入站通道：每条会话的 socket 接收任务打上归属 Peer 标签（socket
    let (udp_in_tx, mut udp_in_rx) = mpsc::channel::<TaggedUdpInbound>(256);
    // DataChannel 数据同样打标：每条会话的通道数据先进自己的队列，再由
    let (channel_data_tx, channel_data_rx) = mpsc::channel::<(String, ChannelId, Vec<u8>)>(64);
    let (udp_channel_data_tx, udp_channel_data_rx) =
        mpsc::channel::<(String, ChannelId, Vec<u8>)>(64);
    // TURN 入站：每条会话的 TURN 控制连接各起一个转发任务，把报文打上
    let (turn_in_tx, turn_in_rx) = mpsc::channel::<(String, TurnPacket)>(128);
    // 会话预备所需的共享管线与环境（打包传递，避免每次建会话传一堆参数）。
    let host = SessionHost {
        env: session_env,
        udp_in_tx,
        turn_in_tx,
        channel_data_tx,
        udp_channel_data_tx,
        audit_tx: service_event_tx.clone(),
    };
    // "已发 Offer"标记：会话已建链或已发过 Offer 的目标不重复发；会话
    let mut offers_sent: HashSet<String> = HashSet::new();
    // TCP 代理会话归属表：session_id → 所属 Peer。出站 OpenSession（监听器
    let tcp_session_owner: HashMap<String, String> = HashMap::new();
    // TCP 会话对应的服务 ID：被动端“断开远程桌面”只关闭 `_rdp` 会话，
    let tcp_session_service: HashMap<String, String> = HashMap::new();
    // UDP 代理会话归属表：session_id → 所属 Peer。入站请求路由给目标组件
    let udp_session_owner: HashMap<u64, String> = HashMap::new();

    // 共享桥接的出站通道：桥接组件不持有会话，产出的每帧都带路由目标，
    let (proxy_out_tx, proxy_out_rx) = mpsc::channel::<RoutedFrame>(64);
    let (udp_out_tx, udp_out_rx) = mpsc::channel::<RoutedUdp>(128);
    // 控制帧出站器：IPC 服务（测速探针）与主循环共用同一个投递器，
    let control_out = client::proxy::LoopOutbox::new(proxy_out_tx.clone());
    // 守护进程就绪：把真正的 IPC 处理器装上去。
    let server_check = Arc::new(crate::ipc_service::ServerCheckConfig {
        port_range: effective.server_info.port_range(),
        http_listen: effective.http.http_listen.clone(),
        https_listen: effective.http.https_listen.clone(),
        turn_udp_listen: effective.turn.udp_listen.clone(),
        turn_tcp_listen: effective.turn.tcp_listen.clone(),
        turn_relay_range: Some((
            effective.turn.relay_port_begin,
            effective.turn.relay_port_end,
        ))
        .filter(|(begin, end)| *begin > 0 && begin <= end),
        addr4: server_info
            .as_ref()
            .map(|info| info.addr4.clone())
            .unwrap_or_else(|| effective.server_info.addr4.clone()),
        addr6: server_info
            .as_ref()
            .map(|info| info.addr6.clone())
            .unwrap_or_else(|| effective.server_info.addr6.clone()),
        domain: effective.server_info.domain.clone(),
        config_path: effective.config_path.clone(),
    });
    let traffic = Arc::new(
        client::traffic::TrafficManager::with_store_enabled(
            std::path::Path::new(&db_path).with_file_name("traffic-rules.json"),
            effective.traffic_enabled,
        )
        .map_err(anyhow::Error::msg)?,
    );
    if effective.traffic_enabled {
        tokio::spawn(traffic.clone().run_maintenance());
    } else {
        info!("[Traffic] 流量控制未启用（mode=normal 默认关闭；可在 config.ini [Traffic] enabled=1 开启）");
    }
    // VIP 只由控制面认定。只查询已经建立过发布连接的 peer，失败保留上次结果。
    if effective.traffic_enabled {
        let traffic = traffic.clone();
        let ws_out_tx = ws_out_tx.clone();
        let pending_web = pending_web.clone();
        tokio::spawn(async move {
            loop {
                let peers = traffic.known_peers();
                if !peers.is_empty() {
                    let mut relay = WebRelay::Background {
                        tx: &ws_out_tx,
                        pending: &pending_web,
                    };
                    match crate::coordination::fetch_vip_roles(&mut relay, &peers).await {
                        Ok(roles) => {
                            traffic.sync_vip_roles(&peers, &roles);
                        }
                        Err(error) => {
                            tracing::debug!(%error, "VIP 角色查询失败，保留上次判定");
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        });
    }
    let daemon_ipc = crate::ipc_service::DaemonIpc::new(
        peer_id.clone(),
        service_manager.clone(),
        database.clone(),
        std::path::PathBuf::from(&effective.rdp_shared_dir),
        bandwidth.clone(),
        traffic.clone(),
        wireguard.clone(),
        bound_account.clone(),
        policy_manager.clone(),
        ws_out_tx.clone(),
        pending_web.clone(),
        Arc::new(control_out.clone()),
        latency_probes.clone(),
        ipc_shutdown.clone(),
        ipc_restart.clone(),
        refresh_wake.clone(),
        force_disconnect.clone(),
        rdp_force_disconnect.clone(),
        served_listeners.clone(),
        dynamic_drop.clone(),
        server_check,
    );
    deferred_ipc.install(Arc::new(daemon_ipc));
    let local_bridge = ProxyBridge::new(proxy_out_tx.clone());
    let target_bridge = ProxyBridge::new(proxy_out_tx.clone());
    // 双端都可能收 OpenSession（发布方按映射表转本地服务、被访端转发会话），
    let proxy_target = Arc::new(
        TcpProxyTarget::new(0, target_bridge.clone())
            .with_policy(policy_manager.clone())
            .with_traffic(traffic.clone()),
    );
    let udp_proxy_target = Arc::new(UdpProxyTarget::new(0, udp_out_tx.clone()));
    {
        let cleanup = udp_proxy_target.clone();
        tokio::spawn(async move { cleanup.run_cleanup_loop().await });
    }
    // 已分配入口端口的发布服务预填映射表：对端被动监听可能在发布握手
    for service in service_manager.connected_targets().await {
        let (port, (proto, addr)) = service;
        if proto == "udp" {
            udp_proxy_target.add_target(port, addr).await;
        } else if common::is_web_publish_proto(&proto) {
            proxy_target.add_web_target(port, addr).await;
        } else {
            proxy_target.add_target(port, addr).await;
        }
    }

    // —— 被动服务（ToDesk 模式）：本端**不起**本地监听 ——
    let mut passive_endpoints: Vec<String> = Vec::new();
    let udp_proxy_listeners: Vec<Arc<UdpProxyListener>> = Vec::new();
    for service in &passive_services {
        passive_endpoints.push(format!(
            "{}:{}",
            service.localaddr,
            u16::try_from(service.localport).unwrap_or(0)
        ));
    }

    // QUIC 数据面。`TAROMESH_TRANSPORT=sctp` 时不建 hub，但**通道仍然建**：
    let transport = client::quic::TransportMode::from_env();
    let (quic_in_tx, quic_in_rx) = mpsc::channel::<client::quic::hub::InboundFrame>(1024);
    let (quic_ready_tx, quic_ready_rx) = mpsc::channel::<client::quic::hub::ReadySession>(64);
    // QUIC DATAGRAM 入站（UDP 代理 / 未来 WireGuard/gotatun）。
    let (quic_datagram_tx, quic_datagram_rx) =
        mpsc::channel::<(std::sync::Arc<str>, bytes::Bytes)>(1024);
    // 命名成 `_quic_keepalive` 而不是直接丢掉：它持有的正是上面两个通道的发送端，
    let (_quic_keepalive, quic_hub) = match transport {
        client::quic::TransportMode::Sctp => (
            Some((
                quic_in_tx.clone(),
                quic_ready_tx.clone(),
                quic_datagram_tx.clone(),
            )),
            None,
        ),
        _ => {
            let cfg = std::sync::Arc::new(client::quic::config::QuicConfig::default());
            // **不再绑定独立 QUIC 端口**：每个会话的 QUIC 都跑在它自己
            match client::quic::hub::QuicHub::new(
                cfg,
                quic_in_tx.clone(),
                quic_ready_tx.clone(),
                quic_datagram_tx.clone(),
            ) {
                Ok(hub) => {
                    info!(
                        fingerprint = %hub.fingerprint(),
                        mode = transport.as_str(),
                        "QUIC 证书已生成（数据面复用 ICE 路径，不占独立端口）"
                    );
                    (None, Some(std::sync::Arc::new(hub)))
                }
                Err(error) => {
                    // 严格模式（TAROMESH_TRANSPORT=quic）下必须失败退出：
                    if let Some(message) =
                        client::quic::strict_startup_error(transport, &error.to_string())
                    {
                        return Err(anyhow::anyhow!("{message}").into());
                    }
                    warn!(%error, "QUIC 初始化失败，本端退回 SCTP");
                    (
                        Some((
                            quic_in_tx.clone(),
                            quic_ready_tx.clone(),
                            quic_datagram_tx.clone(),
                        )),
                        None,
                    )
                }
            }
        }
    };

    // —— 为每个目标建立独立会话并发送 Offer ——
    if offer_targets.is_empty() {
        info!("无待发布服务且未配置访问目标，等待对端接入");
    } else {
        // 首轮 Offer 也要通告 QUIC 参数：握手最早发生在这一轮，漏了它的话
        let quic_for_offer = quic_hub.clone();
        offer_to_all_online_targets(
            &host,
            &mut sessions,
            &mut udp_registry,
            &mut udp_in_rx,
            &mut offers_sent,
            &mut ws,
            &peer_id,
            &offer_targets,
            quic_for_offer.as_ref(),
        )
        .await?;
    }

    // —— [TCP Proxy Bound] 端到端映射日志的交换状态 ——
    let mut own_hello = EndpointHelloState {
        node: peer_id.clone(),
        role: if passive_services.is_empty() && publish_services.is_empty() {
            "passive".to_owned()
        } else {
            "public".to_owned()
        },
        addrs: passive_endpoints,
    };
    // "目标映射"端点：发布服务与被托管的被动服务都是本端本地服务地址。
    for service in &publish_services {
        let local_port = u16::try_from(service.localport).unwrap_or(0);
        own_hello
            .addrs
            .push(format!("{}:{}", service.localaddr, local_port));
    }
    // 动态入口去重：对端重发同一服务的发布请求时复用已建入口直接应答。
    let dynamic_entries: HashMap<String, (String, u16)> = HashMap::new();
    // 已为访问服务建立本地入口的行 ID → (实际监听端口, 建立时的会话代次)。
    let access_listeners: HashMap<i64, client::proxy::AccessListenerHandle> = HashMap::new();
    // 最近一次成功刷新拿到的在线/黑名单快照：信令断线或 ICE 失败重建
    let last_online: HashSet<String> = online_peers.clone();
    let last_blacklisted: HashSet<String> = all_blacklisted.clone();
    // 信令读到瞬时错误（WSAECONNRESET）的连续次数：单次跳过，
    let ws_transient_failures: u32 = 0;
    // 访问服务查询参数（行 ID + passive_service_id）：周期刷新时经信令
    let publish_target_peers: HashSet<String> = publish_services
        .iter()
        .map(|service| service.remotepeerid.clone())
        .collect();
    // 周期刷新不再由常驻任务直连 Web-Server 驱动：事件循环按
    let (refresh_tx, refresh_rx) = mpsc::channel::<crate::runtime::RefreshPayload>(8);

    // —— 初始化完成：把主循环所需的全部共享状态打包移交给事件循环 ——
    let app = AppState {
        wireguard: wireguard.clone(),
        bandwidth: bandwidth.clone(),
        peer_id,
        ipc_shutdown,
        ipc_restart,
        refresh_wake,
        force_disconnect,
        rdp_force_disconnect,
        served_listeners,
        dynamic_drop,
        latency_probes,
        control_out,
        service_event_tx: service_event_tx.clone(),
        config_path: effective.config_path.clone(),
        signal_url,
        verify_token,
        server_info,
        database,
        service_manager,
        policy_manager,
        bound_account,
        pending_web,
        prelude,
        host,
        sessions,
        udp_registry,
        offers_sent,
        tcp_session_owner,
        tcp_session_service,
        udp_session_owner,
        dynamic_entries,
        access_listeners,
        udp_proxy_listeners,
        own_hello,
        access_candidates,
        access_routes,
        last_online,
        last_blacklisted,
        local_bridge,
        target_bridge,
        proxy_target,
        udp_proxy_target,
        ws,
        ws_out_tx,
        udp_out_tx,
        reconnect_delay,
        ws_transient_failures,
        udp_in_rx,
        turn_in_rx,
        channel_data_rx,
        udp_channel_data_rx,
        proxy_out_rx,
        udp_out_rx,
        ws_out_rx,
        quic_in_rx,
        quic_ready_rx,
        quic_datagram_rx,
        quic_hub,
        refresh_rx,
        refresh_tx,
        publish_target_peers,
    };
    run_event_loop(app).await
}

#[cfg(test)]
mod tests {
    use super::{degrade_after_rejection, local_peer_id, resolve_runtime_path};
    use client::service_manager::ServiceEvent;
    use tokio::sync::mpsc;

    /// 相对路径：配置目录里有就用配置目录的，没有就回退运行目录（home）。
    #[test]
    fn resolve_runtime_path_prefers_config_dir_then_home() {
        let base = std::env::temp_dir().join(format!(
            "taromesh-resolve-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let config_dir = base.join("root");
        let home = base.join("service");
        std::fs::create_dir_all(&config_dir).expect("建配置目录");
        std::fs::create_dir_all(&home).expect("建运行目录");

        // 绝对路径原样返回。
        let abs = config_dir.join("certs/dev-ca.crt");
        assert_eq!(
            resolve_runtime_path(abs.to_str().unwrap(), Some(&config_dir), &home),
            abs
        );

        // 配置目录下有该文件：优先配置目录（即使 home 也有）。
        std::fs::create_dir_all(config_dir.join("certs")).unwrap();
        std::fs::create_dir_all(home.join("certs")).unwrap();
        std::fs::write(config_dir.join("certs/dev-ca.crt"), b"x").unwrap();
        std::fs::write(home.join("certs/dev-ca.crt"), b"y").unwrap();
        assert_eq!(
            resolve_runtime_path("certs/dev-ca.crt", Some(&config_dir), &home),
            config_dir.join("certs/dev-ca.crt")
        );

        // 配置目录下没有：回退 home（Windows 服务场景）。
        std::fs::remove_file(config_dir.join("certs/dev-ca.crt")).unwrap();
        assert_eq!(
            resolve_runtime_path("certs/dev-ca.crt", Some(&config_dir), &home),
            home.join("certs/dev-ca.crt")
        );

        // 两边都没有：默认回退 home（由调用方后续创建/报错）。
        assert_eq!(
            resolve_runtime_path("rdp-shared", Some(&config_dir), &home),
            home.join("rdp-shared")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 兜底生成的 ID 必须与服务端分配的**同一种形态**：`a` + 至少 5 位数字。
    #[test]
    fn local_peer_id_follows_the_naming_rule() {
        for _ in 0..32 {
            let id = local_peer_id();
            assert!(id.starts_with('a'), "前缀必须是 a: {id}");
            let digits = &id[1..];
            assert!(digits.len() >= 5, "至少 5 位数字: {id}");
            assert!(
                digits.chars().all(|c| c.is_ascii_digit()),
                "只能是数字: {id}"
            );
            let value: u32 = digits.parse().expect("数字");
            assert!(
                (20001..=99999).contains(&value),
                "号段必须落在 20001~99999: {id}"
            );
        }
    }

    /// 凭据被永久否定：丢掉 token、放弃 Server 身份并上报错误；没有凭据
    #[test]
    fn permanent_rejection_degrades_instead_of_exiting() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut token = Some("bad-token".to_owned());
        let mut server = Some(common::ServerNodeInfo::default());
        assert!(degrade_after_rejection(
            &tx,
            &mut token,
            &mut server,
            "注册 token 无效或已失效"
        ));
        assert!(token.is_none(), "被否定的凭据必须丢弃");
        assert!(server.is_none(), "Server 身份同样需要有效凭据");
        assert!(matches!(
            rx.try_recv(),
            Ok(ServiceEvent::RegistrationRejected { .. })
        ));
        // 已经无凭据可丢：不再返回 true（避免调用方紧密重试）。
        assert!(!degrade_after_rejection(
            &tx,
            &mut token,
            &mut server,
            "Peer 已绑定其它账号"
        ));
    }
}
