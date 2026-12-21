//! 守护进程的**生效配置**：命令行 > 配置文件 > 环境变量 > 缺省。

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use appconfig::{Config, ServiceMode};
use common::{RelayServer, ServerNodeInfo};
use ipc::IpcEndpoint;

use crate::cli::ClientConfig;

/// 把当前 Peer ID 写回配置文件（`[Gui] node_id`）。
pub fn write_back_node_id(config_path: &std::path::Path, node_id: &str) -> Result<()> {
    // 走 appconfig 的统一回写：保留 BOM/GBK/CRLF，别让中文注释变乱码。
    appconfig::update_file_value(config_path, "Gui", "node_id", node_id)
}

/// 算出来的生效配置。
#[derive(Debug, Clone)]
pub struct Effective {
    /// 日志过滤串（`TAROMESH_LOG` 同语法）。
    pub log_filter: String,
    /// 诊断日志单文件大小上限（字节）；超过后滚动为带时间戳的备份。
    pub log_max_size: u64,
    /// 历史日志备份保留个数上限。
    pub log_max_backups: usize,
    /// 二级私有化控制面基地址；为空表示三级 SaaS 模式。
    pub control_server_url: String,
    /// 实际使用的信令服务器地址。
    pub signal_url: String,
    /// 自动更新的 Web Server 基地址；当前解析总会落到官方默认地址，
    pub update_base_url: Option<String>,
    /// 信令 CA 证书路径（wss 自签时用）。
    pub signal_ca_file: Option<String>,
    /// 用户绑定凭据。
    pub user_token: Option<String>,
    /// config.ini 中显式配置的中继列表（尚未与环境变量/策略合并）。
    pub relay_servers: Vec<RelayServer>,
    /// 指定的 Peer ID（`None` = 服务端分配）。
    pub node_id: Option<String>,
    /// 是否以 Server 模式运行。
    pub server_mode: bool,
    /// Server 模式下的对外信息（地址 / 域名 / 端口范围）。
    pub server_info: ServerNodeInfo,
    /// `[Server] ipv4` 是否由用户显式配置（否 = 允许启动时自动探测并回填）。
    pub server_addr4_configured: bool,
    /// `[Server] ipv6` 是否由用户显式配置。
    pub server_addr6_configured: bool,
    /// SQLite 库文件名（相对运行目录；Peer ID 与业务表同库）。
    pub database: String,
    /// 传输速度统计间隔。
    pub bandwidth_interval: Duration,
    /// WireGuard TUN 的 MTU。
    pub mtu: u16,
    /// 组网服务是否开启。
    pub wireguard_enabled: bool,
    /// TUN 后端（system / memory / fd）。
    pub wireguard_backend: String,
    /// TUN 接口名。
    pub wireguard_iface: String,
    /// 组网传输优先使用的本地网卡 IP（空 = 自动）。
    pub wireguard_local_ip: String,
    /// 内网穿透（发布服务）模块是否开启。
    pub publish_enabled: bool,
    /// 节点流量控制是否开启：`[Traffic] enabled` 显式配置优先，否则按
    /// `[Service] mode` 默认（server=开，normal=关）。环境变量可临时覆盖。
    pub traffic_enabled: bool,
    /// 内置远程桌面（_rdp）是否开启。
    pub rdp_enabled: bool,
    /// 是否允许多个远程 Peer 同时控制本机桌面（`[Rdp] allow_multiple`）。
    pub rdp_allow_multiple: bool,
    /// _rdp 访问密码（空 = 由启动流程随机生成并持久化）。
    pub rdp_password: String,
    /// _rdp 本地监听端口（0 = 系统分配）。
    pub rdp_port: u16,
    /// _rdp 文件共享目录。
    pub rdp_shared_dir: String,
    /// _rdp 帧率。
    pub rdp_fps: u32,
    /// _rdp JPEG 质量。
    pub rdp_quality: u8,
    /// _rdp 编码前最大宽度。
    pub rdp_max_width: u32,
    /// RDP 目标码率（kbps）。
    pub rdp_bitrate_kbps: u32,
    /// _rdp 首选编码。
    pub rdp_codec: String,
    pub rdp_ffmpeg_path: String,
    pub rdp_ffmpeg_encoder: String,
    pub rdp_vaapi_device: String,
    pub rdp_audio_enabled: bool,
    pub rdp_audio_device: String,
    /// clientd 的泛域名 HTTP/HTTPS 发布入口。
    #[allow(dead_code)]
    pub http: appconfig::HttpConfig,
    /// clientd 的内嵌 TURN 中继。
    #[allow(dead_code)]
    pub turn: appconfig::TurnConfig,
    /// 本地审计记录开关（`TAROMESH_AUDIT_ENABLED` 可覆盖）。
    pub audit_enabled: bool,
    /// 商业版审计上报开关（`TAROMESH_AUDIT_UPLOAD` 可覆盖）。
    pub audit_upload_enabled: bool,
    /// 审计上报周期。
    pub audit_upload_interval: Duration,
    /// 单批上报条数。
    pub audit_batch_size: usize,
    /// 本实例标识（按配置文件目录派生）。
    pub instance: String,
    /// 本实例的 IPC 端点。
    pub endpoints: Vec<IpcEndpoint>,
    /// 实际读到的配置文件路径（`None` = 没有配置文件，全部用缺省）。
    pub config_path: Option<PathBuf>,
    /// `[Web]` 段（内嵌管理界面监听地址等）。
    pub web: appconfig::WebConfig,
}

/// 是否以 Server 身份注册（纯函数，便于单测）。
pub fn resolve_server_mode(requested: bool, has_token: bool) -> bool {
    requested && has_token
}

/// 加载配置并算出生效值。
pub fn load(cli: &ClientConfig) -> Result<Effective> {
    let home = PathBuf::from(crate::cli::resolve_home(cli.home.as_deref()));
    let config_path = appconfig::discover(cli.config.as_deref(), &home);
    let config = match config_path.as_ref() {
        Some(path) => Config::load(path)?,
        None => {
            tracing::info!("未找到配置文件，全部按缺省值运行");
            Config::default()
        }
    };
    // 语义校验在运行时做（GUI 读配置不受影响——它要能读出"还没填 Token"
    let instance = config_path
        .as_ref()
        .map(|path| appconfig::instance_id(path))
        .unwrap_or_default();

    // 统一规则（与 web-server/signal 一致）：
    let log_filter = resolve_log_filter(
        explicit_value(config_path.as_deref(), "Service", "loglevel").as_deref(),
        std::env::var("TAROMESH_LOG").ok().as_deref(),
        config.service.loglevel.trim(),
    );

    // 拓扑选择：
    let control_server_url = resolve_control_server(
        explicit_value(config_path.as_deref(), "Service", "control_server_url").as_deref(),
        std::env::var("TAROMESH_CONTROL_SERVER").ok().as_deref(),
        config.service.control_server_url.trim(),
    );
    let signal_url = resolve_signal_url(
        explicit_value(config_path.as_deref(), "Service", "signal").as_deref(),
        std::env::var("SIGNAL_SERVER").ok().as_deref(),
        &control_server_url,
        config.service.signal.trim(),
    );
    let signal_ca_file = resolve_ca_file(
        explicit_value(config_path.as_deref(), "Service", "signal_ca_file").as_deref(),
        std::env::var(crate::signal::SIGNAL_CA_ENV).ok().as_deref(),
        config.service.signal_ca_file.trim(),
    );
    // 自动更新基地址：TAROMESH_AUTO_UPDATE > [Service] auto_update_url（默认
    let update_base_url = resolve_update_base_url(
        std::env::var("TAROMESH_AUTO_UPDATE").ok().as_deref(),
        config.service.auto_update_url.trim(),
    );

    // 用户凭据：命令行 > 配置 > 环境变量。
    let user_token = cli
        .user_token
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            let value = config.service.user_token.trim().to_owned();
            if value.is_empty() {
                None
            } else {
                Some(value)
            }
        })
        .or_else(|| {
            std::env::var("TAROMESH_TOKEN")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .map(|value| value.trim().to_owned());

    // Peer ID：命令行 > 配置（绿色包里固化 node_id，省得每次带参数）。
    let node_id = cli
        .node_id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            let value = config.gui.node_id.trim().to_owned();
            if value.is_empty() {
                None
            } else {
                Some(value)
            }
        });

    // Server 模式：命令行 `--server` 或配置 `mode=server`；没有用户 Token 时
    let requested_server = cli.server.enabled || config.service.mode == ServiceMode::Server;
    let server_mode = resolve_server_mode(requested_server, user_token.is_some());
    if requested_server && !server_mode {
        tracing::warn!(
            "Server 模式缺少用户 Token：本次以普通节点身份运行。请在 GUI 里登录或注册用户后重启本服务"
        );
    }
    // Server 节点对外公布的 IPv4：显式配置优先；未配置时选本机第一块
    fn detected_server_addr4() -> String {
        client::transport::get_all_local_ips()
            .into_iter()
            .find_map(|ip| match ip {
                std::net::IpAddr::V4(v4)
                    if !v4.is_loopback() && !v4.is_link_local() && !v4.is_unspecified() =>
                {
                    Some(v4.to_string())
                }
                _ => None,
            })
            .unwrap_or_default()
    }
    let configured_addr4 = cli
        .server
        .addr4
        .clone()
        .unwrap_or_else(|| config.server.ipv4.clone());
    let addr4_configured = !configured_addr4.trim().is_empty();
    let addr6_configured = !cli
        .server
        .addr6
        .as_deref()
        .unwrap_or(config.server.ipv6.as_str())
        .trim()
        .is_empty();
    let server_info = ServerNodeInfo {
        addr4: if addr4_configured {
            configured_addr4
        } else {
            detected_server_addr4()
        },
        addr6: cli
            .server
            .addr6
            .clone()
            .unwrap_or_else(|| config.server.ipv6.clone()),
        domain: cli
            .server
            .domain
            .clone()
            .unwrap_or_else(|| config.effective_server_domain()),
        port_range_begin: cli
            .server
            .port_range
            .map(|(begin, _)| begin)
            .or(config.server.port_begin),
        port_range_end: cli
            .server
            .port_range
            .map(|(_, end)| end)
            .or(config.server.port_end),
    };

    // 中继只解析本文件里的值；环境变量/UserPolicy/全局默认由主循环按优先级
    let relay_servers = common::parse_relay_servers(&config.service.relay_servers);
    let audit_enabled = env_bool("TAROMESH_AUDIT_ENABLED").unwrap_or(config.audit.enabled);
    let audit_upload_enabled =
        env_bool("TAROMESH_AUDIT_UPLOAD").unwrap_or(config.audit.upload_enabled);
    let audit_upload_interval = Duration::from_secs(
        env_u64("TAROMESH_AUDIT_UPLOAD_INTERVAL")
            .unwrap_or(config.audit.upload_interval_secs)
            .clamp(30, 86_400),
    );
    let audit_batch_size = env_u64("TAROMESH_AUDIT_BATCH_SIZE")
        .unwrap_or(u64::from(config.audit.batch_size))
        .clamp(1, 500) as usize;

    // 三个核心功能模块：配置文件为准，环境变量可临时覆盖（运维/测试用）。
    let wireguard_enabled = env_bool("TAROMESH_WIREGUARD").unwrap_or(config.wireguard.enabled);
    let rdp_enabled = env_bool("TAROMESH_RDP").unwrap_or(config.rdp.enabled);
    let publish_enabled = env_bool("TAROMESH_PUBLISH").unwrap_or(config.publish.enabled);
    let traffic_enabled = env_bool("TAROMESH_TRAFFIC").unwrap_or(config.traffic_enabled());
    appconfig::validate_core_features(wireguard_enabled, rdp_enabled, publish_enabled)?;

    Ok(Effective {
        log_filter,
        log_max_size: config.service.log_max_size,
        log_max_backups: config.service.log_max_backups,
        control_server_url,
        signal_url,
        update_base_url,
        signal_ca_file,
        user_token,
        relay_servers,
        node_id,
        server_mode,
        server_info,
        server_addr4_configured: addr4_configured,
        server_addr6_configured: addr6_configured,
        database: config.service.database.clone(),
        bandwidth_interval: Duration::from_secs(config.service.bandwidth_interval.max(1)),
        mtu: config.wireguard.mtu,
        wireguard_enabled,
        wireguard_backend: config.wireguard.backend.clone(),
        wireguard_iface: config.wireguard.iface.clone(),
        wireguard_local_ip: config.wireguard.local_ip.clone(),
        publish_enabled,
        traffic_enabled,
        rdp_enabled,
        rdp_allow_multiple: config.rdp.allow_multiple_controllers,
        rdp_password: config.rdp.password.clone(),
        rdp_port: config.rdp.port,
        rdp_shared_dir: config.rdp.shared_dir.clone(),
        rdp_fps: config.rdp.fps,
        rdp_quality: config.rdp.quality,
        rdp_max_width: config.rdp.max_width,
        rdp_bitrate_kbps: config.rdp.bitrate_kbps,
        rdp_codec: config.rdp.codec.clone(),
        rdp_ffmpeg_path: config.rdp.ffmpeg_path.clone(),
        rdp_ffmpeg_encoder: config.rdp.ffmpeg_encoder.clone(),
        rdp_vaapi_device: config.rdp.vaapi_device.clone(),
        rdp_audio_enabled: config.rdp.audio_enabled,
        rdp_audio_device: config.rdp.audio_device.clone(),
        http: config.http.clone(),
        turn: config.turn.clone(),
        audit_enabled,
        audit_upload_enabled,
        audit_upload_interval,
        audit_batch_size,
        instance: instance.clone(),
        endpoints: ipc::transport::endpoints_for(&instance, config.service.ipc_port),
        config_path,
        web: config.web.clone(),
    })
}

fn env_bool(name: &str) -> Option<bool> {
    let value = std::env::var(name).ok()?;
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    Some(matches!(value.as_str(), "1" | "true" | "yes" | "on"))
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

/// 配置文本里某个键的显式值（出现且 trim 后非空）。
fn explicit_value(path: Option<&std::path::Path>, section: &str, key: &str) -> Option<String> {
    let path = path?;
    let text = std::fs::read_to_string(path).ok()?;
    let sections = appconfig::ini::parse(&text).ok()?;
    sections
        .get(section)?
        .get(key)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// 日志过滤：显式配置 > TAROMESH_LOG > 配置默认值 > info。
fn resolve_log_filter(explicit: Option<&str>, env_value: Option<&str>, configured: &str) -> String {
    non_empty(explicit)
        .or_else(|| non_empty(env_value))
        .or_else(|| non_empty(Some(configured)))
        .unwrap_or_else(|| "info".to_owned())
}

/// 二级控制面地址：显式配置 > 配置值 > TAROMESH_CONTROL_SERVER > 空。
fn resolve_control_server(
    explicit: Option<&str>,
    env_value: Option<&str>,
    configured: &str,
) -> String {
    non_empty(explicit)
        .or_else(|| non_empty(Some(configured)))
        .or_else(|| non_empty(env_value))
        .unwrap_or_default()
}

/// 信令地址选择：
fn resolve_signal_url(
    explicit: Option<&str>,
    env_value: Option<&str>,
    control_server_url: &str,
    configured: &str,
) -> String {
    if !control_server_url.trim().is_empty() {
        return shared_control::protocol::control_ws_url(control_server_url);
    }
    if let Some(value) = non_empty(explicit) {
        return value;
    }
    if let Some(value) = non_empty(env_value) {
        return value;
    }
    non_empty(Some(configured)).unwrap_or_default()
}

/// 官方更新入口的对外地址：所有客户端的默认更新入口（与 appconfig 同源）。
pub const DEFAULT_UPDATE_BASE_URL: &str = appconfig::DEFAULT_UPDATE_BASE_URL;

/// 官方网站默认地址（与 appconfig 同源）。
pub const DEFAULT_WEBSITE_URL: &str = appconfig::DEFAULT_WEBSITE_URL;

/// 自动更新基地址：`TAROMESH_AUTO_UPDATE` > `[Service] auto_update_url` > 官方默认。
pub(crate) fn resolve_update_base_url(env_value: Option<&str>, configured: &str) -> Option<String> {
    Some(appconfig::resolve_update_base_url(env_value, configured))
}

/// 信令 CA：显式配置 > 配置值 > TAROMESH_SIGNAL_CA_FILE。
fn resolve_ca_file(
    explicit: Option<&str>,
    env_value: Option<&str>,
    configured: &str,
) -> Option<String> {
    non_empty(explicit)
        .or_else(|| non_empty(Some(configured)))
        .or_else(|| non_empty(env_value))
}

#[cfg(test)]
mod tests {
    use super::{
        explicit_value, resolve_ca_file, resolve_control_server, resolve_log_filter,
        resolve_server_mode, resolve_signal_url, resolve_update_base_url,
    };

    /// Server 模式必须有 token 才能注册到用户；缺 token 时降级为普通节点，
    #[test]
    fn server_mode_degrades_without_token_instead_of_refusing_to_start() {
        assert!(resolve_server_mode(true, true));
        assert!(
            !resolve_server_mode(true, false),
            "缺 token 必须降级，而不是退出"
        );
        assert!(!resolve_server_mode(false, true), "普通模式不受 token 影响");
        assert!(!resolve_server_mode(false, false));
    }

    /// `--home` 指定的运行目录里就该能找到 config.ini。
    #[test]
    fn load_uses_config_ini_inside_home() {
        let dir = std::env::temp_dir().join(format!(
            "taromesh-config-home-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let config = dir.join("config.ini");
        std::fs::write(
            &config,
            "[Service]\nsignal=wss://127.0.0.1:9000/ws\nlog_max_size=5m\nlog_max_backups=4\n",
        )
        .expect("写配置");

        let mut cli = crate::cli::parse_cli(Vec::<String>::new()).expect("默认 CLI");
        cli.home = Some(dir.to_string_lossy().into_owned());
        cli.config = None;
        let effective = super::load(&cli).expect("加载配置");
        assert_eq!(effective.config_path.as_deref(), Some(config.as_path()));
        assert_eq!(effective.signal_url, "wss://127.0.0.1:9000/ws");
        // 日志滚动配置生效。
        assert_eq!(effective.log_max_size, 5 * 1024 * 1024);
        assert_eq!(effective.log_max_backups, 4);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// 回归：`mode=normal` 即使带了 user_token 也只是普通节点，不得以
    /// Server 身份注册（`register_server_node` 只属于 mode=server）。
    #[test]
    fn normal_mode_never_registers_as_server_node() {
        let dir = std::env::temp_dir().join(format!(
            "taromesh-config-normal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let config = dir.join("config.ini");
        std::fs::write(&config, "[Service]\nmode=normal\nuser_token=tk-user\n")
            .expect("写配置");
        let mut cli = crate::cli::parse_cli(Vec::<String>::new()).expect("默认 CLI");
        cli.home = Some(dir.to_string_lossy().into_owned());
        cli.config = None;
        let effective = super::load(&cli).expect("加载配置");
        assert!(!effective.server_mode, "mode=normal 不得进入服务器模式");
        assert!(!effective.server_addr4_configured);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// config.ini 不写 signal / signal_ca_file 时也要能直接连社区服务器：
    /// 默认信令与随包 CA 必须落到生效配置里。
    #[test]
    fn blank_signal_falls_back_to_community_server_and_ca() {
        let defaults = appconfig::ServiceConfig::default();
        assert_eq!(defaults.signal, "wss://ws.taromesh.com/ws");
        assert_eq!(defaults.signal_ca_file, "certs/dev-ca.crt");
        // 空 control_server_url + 空显式/环境值 → 使用默认信令。
        assert_eq!(
            resolve_signal_url(None, None, "", &defaults.signal),
            "wss://ws.taromesh.com/ws"
        );
        assert_eq!(
            resolve_ca_file(None, None, &defaults.signal_ca_file),
            Some("certs/dev-ca.crt".to_owned())
        );
    }

    /// 统一优先级：显式配置 > 环境变量 > 缺省；空值等价于没配置。
    #[test]
    fn explicit_config_wins_over_env_and_blank_is_ignored() {
        assert_eq!(
            resolve_log_filter(Some("debug"), Some("info"), "warn"),
            "debug"
        );
        assert_eq!(resolve_log_filter(None, Some("info"), "warn"), "info");
        assert_eq!(resolve_log_filter(Some("   "), None, ""), "info");

        assert_eq!(
            resolve_control_server(Some("http://cfg"), Some("http://env"), ""),
            "http://cfg"
        );
        assert_eq!(
            resolve_control_server(None, Some("http://env"), ""),
            "http://env"
        );
        assert_eq!(resolve_control_server(None, Some("  "), ""), "");

        assert_eq!(
            resolve_signal_url(Some("wss://cfg/ws"), Some("wss://env/ws"), "", ""),
            "wss://cfg/ws"
        );
        // 只要 control_server_url 非空，它就是独立部署的唯一入口：
        assert_eq!(
            resolve_signal_url(None, Some("wss://env/ws"), "http://ctl:7080", ""),
            "ws://ctl:7080/ws"
        );
        assert_eq!(
            resolve_signal_url(
                Some("wss://cfg/ws"),
                Some("wss://env/ws"),
                "https://ctl:7080",
                ""
            ),
            "wss://ctl:7080/ws"
        );
        assert_eq!(
            resolve_signal_url(None, None, "http://ctl:7080", ""),
            "ws://ctl:7080/ws"
        );
        assert_eq!(
            resolve_signal_url(None, None, "", "wss://configured/ws"),
            "wss://configured/ws"
        );

        assert_eq!(
            resolve_ca_file(None, Some("env.pem"), "cfg.pem"),
            Some("cfg.pem".to_owned())
        );
        assert_eq!(
            resolve_ca_file(None, Some("env.pem"), ""),
            Some("env.pem".to_owned())
        );
        assert_eq!(resolve_ca_file(None, None, ""), None);
    }

    /// `explicit_value` 必须区分"键没写"、"键为空"和"键有值"。
    #[test]
    fn explicit_value_distinguishes_absent_blank_and_set() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-client-config-test-{}.ini",
            std::process::id()
        ));
        std::fs::write(&path, "[Service]\nsignal=\nloglevel=debug\n").expect("写临时配置");
        assert_eq!(
            explicit_value(Some(&path), "Service", "loglevel").as_deref(),
            Some("debug")
        );
        assert_eq!(
            explicit_value(Some(&path), "Service", "signal"),
            None,
            "空值必须视为没配置"
        );
        assert_eq!(
            explicit_value(Some(&path), "Service", "signal_ca_file"),
            None,
            "缺键必须视为没配置"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// 解析优先级：env > auto_update_url 配置 > 官方 taromesh-web 默认地址。
    #[test]
    fn update_base_url_priority() {
        assert_eq!(
            resolve_update_base_url(Some("https://env.example"), "https://config.example")
                .as_deref(),
            Some("https://env.example"),
            "env 最高"
        );
        assert_eq!(
            resolve_update_base_url(None, "https://config.example").as_deref(),
            Some("https://config.example"),
            "配置次之"
        );
        assert_eq!(
            resolve_update_base_url(None, "").as_deref(),
            Some(super::DEFAULT_UPDATE_BASE_URL),
            "都为空时回退官方 taromesh-web 地址"
        );
        // 空 env/配置视为未设置，不覆盖默认值。
        assert_eq!(
            resolve_update_base_url(Some("  "), "  ").as_deref(),
            Some(super::DEFAULT_UPDATE_BASE_URL)
        );
    }
}
