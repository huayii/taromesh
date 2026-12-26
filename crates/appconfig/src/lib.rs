//! 配置文件（`config.ini`）模型与加载。

pub mod ini;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use encoding_rs::{GB18030, UTF_16BE, UTF_16LE};

/// 配置文件名（放在 GUI 可执行文件同级）。
pub const CONFIG_FILE_NAME: &str = "config.ini";

/// 官方自动更新入口默认地址。
///
/// 官网 `www.taromesh.com` 可能因备案/网络环境不可达；更新服务单独走
/// `update.taromesh.com`（对外页面/接口路径与官网一致，由 DNS/CDN 指向同一站点）。
pub const DEFAULT_UPDATE_BASE_URL: &str = "https://update.taromesh.com";

/// 官方网站默认地址（界面图标/下载客户端跳转用）。
pub const DEFAULT_WEBSITE_URL: &str = "https://www.taromesh.com";

/// 旧版本写进 `config.ini` 的默认更新地址（官网主域）。
///
/// 升级后的存量设备（尤其 OpenWrt 的 conffiles 不覆盖用户配置）仍保留该值；
/// 把它视同“未配置”迁移到 `DEFAULT_UPDATE_BASE_URL`，避免继续打到不可达地址。
const LEGACY_DEFAULT_UPDATE_BASE_URL: &str = "https://www.taromesh.com";

/// 守护进程诊断日志默认单文件大小上限（20 MiB）。
pub const DEFAULT_LOG_MAX_SIZE_BYTES: u64 = 20 * 1024 * 1024;

/// 守护进程诊断日志默认保留的历史备份个数。
pub const DEFAULT_LOG_MAX_BACKUPS: usize = 10;

/// 解析日志大小配置：支持 `k` / `m` / `g` 后缀（可带 `b`，大小写不敏感），
/// 纯数字按字节解释。空值/非法值/0 返回 `None`（调用方回落到默认 20m）。
pub fn parse_log_size(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (digits, multiplier) =
        if let Some(rest) = lower.strip_suffix("kb").or_else(|| lower.strip_suffix('k')) {
            (rest, 1024u64)
        } else if let Some(rest) = lower.strip_suffix("mb").or_else(|| lower.strip_suffix('m')) {
            (rest, 1024u64 * 1024)
        } else if let Some(rest) = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')) {
            (rest, 1024u64 * 1024 * 1024)
        } else if let Some(rest) = lower.strip_suffix('b') {
            (rest, 1u64)
        } else {
            (lower.as_str(), 1u64)
        };
    let digits = digits.trim();
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = digits.parse::<u64>().ok()?;
    let bytes = number.checked_mul(multiplier)?;
    (bytes > 0).then_some(bytes)
}

fn is_legacy_default_update_url(value: &str) -> bool {
    value
        .trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(LEGACY_DEFAULT_UPDATE_BASE_URL)
}

/// 解析自动更新基地址：环境变量 `TAROMESH_AUTO_UPDATE` > 配置
/// `[Service] auto_update_url` > 官方默认地址。空值视为未配置。
///
/// 配置里若仍是旧默认 `https://www.taromesh.com`，自动迁移到新默认
/// `https://update.taromesh.com`。
pub fn resolve_update_base_url(env_value: Option<&str>, configured: &str) -> String {
    let explicit = env_value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if let Some(value) = explicit {
        return value;
    }
    let configured = configured.trim();
    if !configured.is_empty() && !is_legacy_default_update_url(configured) {
        return configured.to_owned();
    }
    DEFAULT_UPDATE_BASE_URL.to_owned()
}

/// 解析官网地址：环境变量 `TAROMESH_WEBSITE_URL` > 配置
/// `[Service] website_url` > 官方默认地址。空值视为未配置。
pub fn resolve_website_url(env_value: Option<&str>, configured: &str) -> String {
    let pick = |value: &str| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    env_value
        .and_then(pick)
        .or_else(|| pick(configured))
        .unwrap_or_else(|| DEFAULT_WEBSITE_URL.to_owned())
}

/// 后台服务的运行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceMode {
    /// 普通节点。
    Normal,
    /// 服务器节点（对外提供发布入口，`--server`）。
    Server,
}

impl ServiceMode {
    /// 解析配置值；未知值按 `Normal` 处理（并由调用方告警）。
    pub fn parse(value: &str) -> ServiceMode {
        match value.trim().to_ascii_lowercase().as_str() {
            "server" => ServiceMode::Server,
            _ => ServiceMode::Normal,
        }
    }

    /// 模式名。
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceMode::Normal => "normal",
            ServiceMode::Server => "server",
        }
    }
}

/// `[Gui]` 段：桌面端自己的配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiConfig {
    /// 日志级别（info/debug/trace…）。
    pub loglevel: String,
    /// 本端注册用的 Peer ID；空 = 由服务端分配。
    pub node_id: String,
    /// 列表每页条数（发布/组网等长列表分页）。
    pub page_size: u16,
}

impl Default for GuiConfig {
    fn default() -> Self {
        Self {
            loglevel: "info".to_owned(),
            node_id: String::new(),
            page_size: 10,
        }
    }
}

/// `[Service]` 段：后台守护进程的配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    /// 传统三级 SaaS 信令服务器地址（`signal=ws(s)://.../ws`）。
    pub signal: String,
    /// 二级私有化/社区控制面基地址（如 `https://control.example:7080`）。
    pub control_server_url: String,
    /// 自动更新的 Web Server 基地址，默认指向官方更新入口
    pub auto_update_url: String,
    /// 官方网站基地址（界面图标/下载客户端跳转用）
    pub website_url: String,
    /// 自动更新完成后是否保留更新器产生的目录（下载暂存/回滚备份）。
    pub keep_update_files: bool,
    /// 信令 CA 证书路径（wss 自签时用）。
    pub signal_ca_file: String,
    /// 传输速度统计间隔（秒）。
    pub bandwidth_interval: u64,
    /// 运行模式：普通 / 服务器。
    pub mode: ServiceMode,
    /// 绑定的用户 Token（`mode=server` 时必填）。
    pub user_token: String,
    /// 自定义中继服务器列表（`url|username|credential`，多个用 `;` 分隔）。
    pub relay_servers: String,
    /// 日志级别。
    pub loglevel: String,
    /// 诊断日志单文件大小上限（字节）；超过后自动滚动成带时间戳的备份。
    pub log_max_size: u64,
    /// 历史日志备份保留个数上限（超出删除最旧；0 = 不保留备份）。
    pub log_max_backups: usize,
    /// SQLite 库文件名（落在运行目录里）。本端 Peer ID 与业务表同库。
    pub database: String,
    /// IPC 回环兜底端口。
    pub ipc_port: u16,
    /// 服务在系统里的注册名（空 = 按实例目录派生）。
    pub service_name: String,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            // 社区版默认信令入口：config.ini 不写 `signal` 时也能直接连上。
            // 独立部署只需填写 `control_server_url`（优先级高于本项）。
            signal: "wss://ws.taromesh.com/ws".to_owned(),
            control_server_url: String::new(),
            auto_update_url: DEFAULT_UPDATE_BASE_URL.to_owned(),
            website_url: DEFAULT_WEBSITE_URL.to_owned(),
            keep_update_files: false,
            // 社区服务器的 WSS 证书由开发 CA 签发；绿色包会随附该公开 CA。
            signal_ca_file: "certs/dev-ca.crt".to_owned(),
            bandwidth_interval: 5,
            mode: ServiceMode::Normal,
            user_token: String::new(),
            relay_servers: String::new(),
            loglevel: "info".to_owned(),
            log_max_size: DEFAULT_LOG_MAX_SIZE_BYTES,
            log_max_backups: DEFAULT_LOG_MAX_BACKUPS,
            database: "taromesh.db".to_owned(),
            ipc_port: 7420,
            service_name: String::new(),
        }
    }
}

/// `[Server]` 段：服务器节点对外信息（`mode=server` 时有效）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerConfig {
    /// 对外 IPv4（空 = 由服务端按注册连接来源回填）。
    pub ipv4: String,
    /// 对外 IPv6。
    pub ipv6: String,
    /// 绑定的域名（可空）。
    pub domain: String,
    /// 入口端口范围下界（含）。
    pub port_begin: Option<u16>,
    /// 入口端口范围上界（含）。
    pub port_end: Option<u16>,
}

impl ServerConfig {
    /// 生效的端口范围：两端都给且首尾不颠倒。
    pub fn port_range(&self) -> Option<(u16, u16)> {
        match (self.port_begin, self.port_end) {
            (Some(begin), Some(end)) if begin > 0 && begin <= end => Some((begin, end)),
            _ => None,
        }
    }

    /// 对外展示用的地址：有域名显示域名，其次 IPv4，最后 `[IPv6]`。
    pub fn display_host(&self) -> String {
        if !self.domain.trim().is_empty() {
            return self.domain.trim().to_owned();
        }
        if !self.ipv4.trim().is_empty() {
            return self.ipv4.trim().to_owned();
        }
        if !self.ipv6.trim().is_empty() {
            return format!("[{}]", self.ipv6.trim());
        }
        String::new()
    }
}

/// `[Wireguard]` 段：组网（WireGuard）服务的开关与参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireguardConfig {
    /// 是否开启组网服务（`enabled=1` 默认开启，等价于 `TAROMESH_WIREGUARD=1`）。
    pub enabled: bool,
    /// TUN 后端：`system`（系统设备，Windows 需 wintun.dll）/ `memory`
    pub backend: String,
    /// TUN 的 MTU。
    pub mtu: u16,
    /// TUN 接口名。
    pub iface: String,
    /// 组网传输优先使用的本地网卡 IP（可留空 = 自动）。
    ///
    /// 多网卡/多虚拟机环境中，自动选路可能把组网流量发到错误的网卡（例如
    /// 走 WLAN 的 NAT 回环而非与对端同网段的直连网卡）。填本机某网卡 IP 可
    /// 强制用它；等价于环境变量 `TAROMESH_LOCAL_IP`（环境变量优先）。
    pub local_ip: String,
}

impl Default for WireguardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: default_wireguard_backend().to_owned(),
            mtu: 1400,
            iface: "taromeshwg".to_owned(),
            local_ip: String::new(),
        }
    }
}

/// 当前平台默认的 TUN 后端。
pub fn default_wireguard_backend() -> &'static str {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        "fd"
    } else {
        "system"
    }
}

/// `[Rdp]` 段：内置远程桌面（`_rdp` 被动服务）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdpConfig {
    /// 是否启动 `_rdp` 屏幕捕获服务。
    pub enabled: bool,
    /// 访问密码；留空 = 随机生成并持久化到 `_rdp` 被动服务。
    pub password: String,
    /// 本地监听端口；0 = 系统分配随机端口（推荐）。
    pub port: u16,
    /// 文件传输共享目录（相对运行目录或绝对路径）。
    pub shared_dir: String,
    /// 视频帧率上限。
    pub fps: u32,
    /// JPEG 质量 1..=100。
    pub quality: u8,
    /// 编码前把画面缩放到这个宽度（0 = 不缩放）。
    pub max_width: u32,
    /// FFmpeg 目标码率（kbps，CBR）。默认 2500；自适应只会在 300..=该值
    pub bitrate_kbps: u32,
    /// 首选编码：auto（默认，自动择优）/ jpeg / vp8 / vp9 / av1 / h264 / h265。
    pub codec: String,
    /// FFmpeg 可执行文件；空 = PATH。
    pub ffmpeg_path: String,
    /// 强制 FFmpeg 编码器（空 = 硬件优先自动选择）。
    pub ffmpeg_encoder: String,
    /// Linux VAAPI 渲染设备。
    pub vaapi_device: String,
    /// 是否启用主机麦克风音频通道。
    pub audio_enabled: bool,
    /// 音频输入设备名称（空 = 系统默认）。
    pub audio_device: String,
    /// 控制端禁用硬件渲染/解码（强制软件 JPEG）。
    pub disable_hardware_rendering: bool,
    /// 控制端画面偏好：`clear`（默认，清晰优先，低延迟链路走 RGB JPEG）/
    pub video_mode: String,
    /// 是否允许**多个**远程 Peer 同时控制本机桌面。
    pub allow_multiple_controllers: bool,
}

impl Default for RdpConfig {
    fn default() -> Self {
        Self {
            // Backward compatible: configs written before [Rdp] existed must
            enabled: false,
            password: String::new(),
            port: 0,
            shared_dir: "rdp-shared".to_owned(),
            fps: 30,
            quality: 70,
            max_width: 1920,
            bitrate_kbps: 2500,
            codec: "auto".to_owned(),
            ffmpeg_path: String::new(),
            ffmpeg_encoder: String::new(),
            vaapi_device: "/dev/dri/renderD128".to_owned(),
            audio_enabled: false,
            audio_device: String::new(),
            disable_hardware_rendering: false,
            video_mode: "clear".to_owned(),
            allow_multiple_controllers: false,
        }
    }
}

/// `[Publish]` 段：内网穿透（发布服务）模块开关。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishConfig {
    /// 是否启用内网穿透（发布服务）模块（等价于 `TAROMESH_PUBLISH=1`）。
    pub enabled: bool,
    /// 是否在界面的协议列表里放出 WS/WSS（WebSocket）。
    ///
    /// 默认关闭：这两类协议走与 HTTP/HTTPS 相同的泛域名入口，只是握手带
    /// HTTP Upgrade 头，多数用户不需要自己选，露出来反而增加认知负担。
    /// 供需要按协议区分调试的专业用户打开。
    pub show_advanced_protocols: bool,
}

impl Default for PublishConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_advanced_protocols: false,
        }
    }
}

/// `[Traffic]` 段：节点流量控制开关。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrafficConfig {
    /// `None` = 按 `[Service] mode` 取默认（server 开、normal 关）；
    /// `Some(true/false)` = 显式覆盖。
    pub enabled: Option<bool>,
}

/// `[Http]` 段：clientd 的泛域名 HTTP/HTTPS 发布入口。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpConfig {
    /// 是否启用 80/443 反向代理与 CNAME 路由。
    pub enabled: bool,
    /// 明文 HTTP 监听地址；空 = 不监听。
    pub http_listen: String,
    /// TLS HTTPS 监听地址；空 = 不监听（TURN/TLS 也无法复用 443）。
    pub https_listen: String,
    /// 泛域名根，例如 `abc.com`；发布域名形如 `abc12.abc.com`。
    pub base_domain: String,
    /// 证书来源：`manual`（默认，读取 cert_file/key_file）/
    pub cert_mode: String,
    /// 通配符/泛域名证书与私钥；与 TURN 共用同一套。`cert_mode=manual`
    pub cert_file: String,
    pub key_file: String,
    /// TURN/TLS 使用的 SNI 主机名前缀（默认 `turn` → `turn.abc.com`）。
    pub turn_sni: String,
    /// ACME 账号联系邮箱（可选）。
    pub acme_email: String,
    /// 额外随 ACME 一起申请的域名（逗号/空白分隔），例如自定义发布域名
    /// `ws.example.com`；每个名称独立申请证书并按 SNI 下发。
    pub acme_extra_domains: String,
    /// ACME 目录：空 = Let's Encrypt 生产环境；`staging` = 测试环境；
    pub acme_ca: String,
    /// DNS-01 提供商；目前支持 `dnspod`。
    pub dns_provider: String,
    /// DNSPod（腾讯云 API）SecretId。
    pub dnspod_secret_id: String,
    /// DNSPod（腾讯云 API）SecretKey。
    pub dnspod_secret_key: String,
    /// certmagic 的证书/账号存储目录（相对运行目录或绝对路径）。
    pub acme_cert_dir: String,
}

impl HttpConfig {
    /// 是否启用 certmagic 自动申请/续期证书。
    pub fn auto_cert(&self) -> bool {
        matches!(
            self.cert_mode.trim().to_ascii_lowercase().as_str(),
            "auto" | "acme" | "certmagic" | "letsencrypt"
        )
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            // 服务器版默认开启；没有 base_domain 时运行时会跳过监听，
            enabled: true,
            http_listen: "0.0.0.0:80".to_owned(),
            https_listen: "0.0.0.0:443".to_owned(),
            base_domain: String::new(),
            cert_mode: "manual".to_owned(),
            cert_file: String::new(),
            key_file: String::new(),
            turn_sni: "turn".to_owned(),
            acme_email: String::new(),
            acme_extra_domains: String::new(),
            acme_ca: String::new(),
            dns_provider: "dnspod".to_owned(),
            dnspod_secret_id: String::new(),
            dnspod_secret_key: String::new(),
            acme_cert_dir: "certs/acme".to_owned(),
        }
    }
}

/// `[Turn]` 段：clientd 内嵌的 turn-rs 中继。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnConfig {
    pub enabled: bool,
    /// 公共 UDP 监听（TURN/UDP）。
    pub udp_listen: String,
    /// 公共明文 TCP 监听（TURN/TCP）。
    pub tcp_listen: String,
    /// 443 TLS 多路复用器转发到的内部明文 TURN/TCP 监听。
    pub internal_tcp_listen: String,
    /// 对外公布的 IP（TURN 候选地址）；空 = 使用服务器地址配置。
    pub external_ip: String,
    pub realm: String,
    pub username: String,
    pub password: String,
    /// TURN REST API 共享密钥；为空则使用静态用户名/密码。
    pub static_auth_secret: String,
    /// 中继端口范围（含首尾）。
    pub relay_port_begin: u16,
    pub relay_port_end: u16,
}

impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            // 服务器版默认开启内嵌中继；显式 enabled=0 仍可关闭。
            enabled: true,
            udp_listen: "0.0.0.0:3478".to_owned(),
            tcp_listen: "0.0.0.0:3478".to_owned(),
            internal_tcp_listen: "127.0.0.1:53490".to_owned(),
            external_ip: String::new(),
            realm: "taromesh".to_owned(),
            username: String::new(),
            password: String::new(),
            static_auth_secret: String::new(),
            relay_port_begin: 49152,
            relay_port_end: 65535,
        }
    }
}

/// `[Audit]` 段：本地审计与企业版上报。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditConfig {
    /// 是否记录本地审计事件（环境变量 TAROMESH_AUDIT_ENABLED 可覆盖）。
    pub enabled: bool,
    /// 是否把本地审计批量上报到控制面（商业版）。
    pub upload_enabled: bool,
    /// 上报周期（秒）。
    pub upload_interval_secs: u64,
    /// 单批最多上报多少条。
    pub batch_size: u32,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            upload_enabled: false,
            upload_interval_secs: 300,
            batch_size: 100,
        }
    }
}

/// `[Web]` 段：内嵌 HTTP 管理界面（OpenWrt）的监听地址与旧的 Basic 凭据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebConfig {
    /// 监听地址（`IP:端口`），默认 `0.0.0.0:7081`。
    pub listen: String,
    /// 登录用户名（默认 `admin`）。
    pub username: String,
    pub password: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:7081".to_owned(),
            username: "admin".to_owned(),
            password: String::new(),
        }
    }
}

/// `[Auth]` 段：管理界面登录验证（仅 OpenWrt Web 版使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// 是否启用登录验证。
    pub enabled: bool,
    /// 登录用户名；空 = 尚未初始化（首次登录时设置）。
    pub username: String,
    /// 密码盐（随机十六进制串）。
    pub password_salt: String,
    /// `md5(salt + password)` 的十六进制串。
    pub password_md5: String,
    /// 恢复码盐。
    pub recovery_salt: String,
    /// `md5(recovery_salt + 规范化恢复码)` 的十六进制串。
    pub recovery_md5: String,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            // OpenWrt 版本默认开启；用户可在「设置」里关闭。
            enabled: true,
            username: String::new(),
            password_salt: String::new(),
            password_md5: String::new(),
            recovery_salt: String::new(),
            recovery_md5: String::new(),
        }
    }
}

/// 完整配置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    /// `[Gui]` 段。
    pub gui: GuiConfig,
    /// `[Service]` 段。
    pub service: ServiceConfig,
    /// `[Server]` 段。
    pub server: ServerConfig,
    /// `[Wireguard]` 段。
    pub wireguard: WireguardConfig,
    /// `[Rdp]` 段。
    pub rdp: RdpConfig,
    /// `[Publish]` 段。
    pub publish: PublishConfig,
    /// `[Traffic]` 段。
    pub traffic: TrafficConfig,
    /// `[Http]` 段。
    pub http: HttpConfig,
    /// `[Turn]` 段。
    pub turn: TurnConfig,
    /// `[Audit]` 段。
    pub audit: AuditConfig,
    /// `[Web]` 段（OpenWrt 内嵌 Web 管理界面）。
    pub web: WebConfig,
    /// `[Auth]` 段（管理界面登录验证）。
    pub auth: AuthConfig,
}

impl Config {
    /// 流量控制生效默认：显式 `[Traffic] enabled` 优先，否则仅 server 模式默认开启。
    pub fn traffic_enabled(&self) -> bool {
        self.traffic
            .enabled
            .unwrap_or(self.service.mode == ServiceMode::Server)
    }

    /// 从文本解析（找不到的项用默认值）。
    pub fn from_text(text: &str) -> Result<Self> {
        let sections = ini::parse(text)?;
        let mut config = Config::default();
        if let Some(section) = sections.get("Gui") {
            config.gui.loglevel = string_or(section, "loglevel", &config.gui.loglevel);
            config.gui.node_id = string_or(section, "node_id", &config.gui.node_id);
            config.gui.page_size = number_or(section, "page_size", u64::from(config.gui.page_size))
                .clamp(1, 200) as u16;
        }
        if let Some(section) = sections.get("Service") {
            let mut service = config.service.clone();
            service.signal = string_or(section, "signal", &service.signal);
            service.control_server_url =
                string_or(section, "control_server_url", &service.control_server_url);
            service.auto_update_url =
                string_or(section, "auto_update_url", &service.auto_update_url);
            service.website_url = string_or(section, "website_url", &service.website_url);
            service.keep_update_files =
                bool_or(section, "keep_update_files", service.keep_update_files);
            service.signal_ca_file = string_or(section, "signal_ca_file", &service.signal_ca_file);
            service.bandwidth_interval =
                number_or(section, "bandwidth_interval", service.bandwidth_interval);
            service.mode = ServiceMode::parse(&string_or(section, "mode", service.mode.as_str()));
            service.user_token = string_or(section, "user_token", &service.user_token);
            service.relay_servers = string_or(section, "relay_servers", &service.relay_servers);
            service.loglevel = string_or(section, "loglevel", &service.loglevel);
            if let Some(raw) = section.get("log_max_size") {
                if !raw.trim().is_empty() {
                    match parse_log_size(raw) {
                        Some(bytes) => service.log_max_size = bytes,
                        None => tracing::warn!(
                            value = %raw.trim(),
                            "配置项 log_max_size 不是合法大小（如 20m/20MB），按缺省 20m 处理"
                        ),
                    }
                }
            }
            if let Some(raw) = section.get("log_max_backups") {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    match trimmed.parse::<usize>() {
                        Ok(count) => service.log_max_backups = count,
                        Err(_) => tracing::warn!(
                            value = trimmed,
                            "配置项 log_max_backups 不是合法整数，按缺省 10 处理"
                        ),
                    }
                }
            }
            service.database = string_or(section, "database", &service.database);
            service.ipc_port = number_or(section, "ipc_port", service.ipc_port);
            service.service_name = string_or(section, "name", &service.service_name);
            config.service = service;
        }
        if let Some(section) = sections.get("Server") {
            let mut server = config.server.clone();
            server.ipv4 = string_or(section, "ipv4", &server.ipv4);
            server.ipv6 = string_or(section, "ipv6", &server.ipv6);
            server.domain = string_or(section, "domain", &server.domain);
            server.port_begin = optional_port(section, "port_begin");
            server.port_end = optional_port(section, "port_end");
            config.server = server;
        }
        if let Some(section) = sections.get("Wireguard") {
            let mut wireguard = config.wireguard.clone();
            // enabled 是布尔：写 1/0/true/false 都认；空 = 用缺省（开启）。
            if let Some(value) = section.get("enabled") {
                let value = value.trim();
                if !value.is_empty() {
                    wireguard.enabled = matches!(
                        value.to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    );
                }
            }
            let backend = string_or(section, "backend", &wireguard.backend);
            if !matches!(backend.as_str(), "system" | "memory" | "fd") {
                tracing::warn!(
                    value = %backend,
                    "配置项 backend 不是 system/memory/fd，按缺省处理"
                );
            } else {
                wireguard.backend = backend;
            }
            wireguard.mtu = number_or(section, "mtu", wireguard.mtu);
            wireguard.iface = string_or(section, "iface", &wireguard.iface);
            wireguard.local_ip = string_or(section, "local_ip", &wireguard.local_ip);
            config.wireguard = wireguard;
        }
        if let Some(section) = sections.get("Rdp") {
            let mut rdp = config.rdp.clone();
            rdp.enabled = bool_or(section, "enabled", rdp.enabled);
            rdp.password = string_or(section, "password", &rdp.password);
            rdp.port = number_or(section, "port", rdp.port);
            rdp.shared_dir = string_or(section, "shared_dir", &rdp.shared_dir);
            rdp.fps = number_or(section, "fps", rdp.fps).clamp(1, 60);
            rdp.quality = number_or(section, "quality", rdp.quality).clamp(1, 100);
            rdp.max_width = number_or(section, "max_width", rdp.max_width);
            rdp.bitrate_kbps = number_or(section, "bitrate", rdp.bitrate_kbps).clamp(300, 50_000);
            rdp.codec = string_or(section, "codec", &rdp.codec);
            rdp.ffmpeg_path = string_or(section, "ffmpeg_path", &rdp.ffmpeg_path);
            rdp.ffmpeg_encoder = string_or(section, "ffmpeg_encoder", &rdp.ffmpeg_encoder);
            rdp.vaapi_device = string_or(section, "vaapi_device", &rdp.vaapi_device);
            rdp.audio_enabled = bool_or(section, "audio_enabled", rdp.audio_enabled);
            rdp.audio_device = string_or(section, "audio_device", &rdp.audio_device);
            rdp.disable_hardware_rendering = bool_or(
                section,
                "disable_hardware_rendering",
                rdp.disable_hardware_rendering,
            );
            rdp.video_mode = string_or(section, "video_mode", &rdp.video_mode);
            rdp.allow_multiple_controllers =
                bool_or(section, "allow_multiple", rdp.allow_multiple_controllers);
            config.rdp = rdp;
        }
        if let Some(section) = sections.get("Publish") {
            let mut publish = config.publish.clone();
            publish.enabled = bool_or(section, "enabled", publish.enabled);
            publish.show_advanced_protocols = bool_or(
                section,
                "show_advanced_protocols",
                publish.show_advanced_protocols,
            );
            config.publish = publish;
        }
        if let Some(section) = sections.get("Traffic") {
            if let Some(value) = section.get("enabled") {
                let value = value.trim().to_ascii_lowercase();
                if !value.is_empty() {
                    config.traffic.enabled =
                        Some(matches!(value.as_str(), "1" | "true" | "yes" | "on"));
                }
            }
        }
        if let Some(section) = sections.get("Web") {
            let mut web = config.web.clone();
            web.listen = string_or(section, "listen", &web.listen);
            web.username = string_or(section, "username", &web.username);
            web.password = string_or(section, "password", &web.password);
            config.web = web;
        }
        if let Some(section) = sections.get("Auth") {
            let mut auth = config.auth.clone();
            auth.enabled = bool_or(section, "enabled", auth.enabled);
            auth.username = string_or(section, "username", &auth.username);
            auth.password_salt = string_or(section, "password_salt", &auth.password_salt);
            auth.password_md5 = string_or(section, "password_md5", &auth.password_md5);
            auth.recovery_salt = string_or(section, "recovery_salt", &auth.recovery_salt);
            auth.recovery_md5 = string_or(section, "recovery_md5", &auth.recovery_md5);
            config.auth = auth;
        }
        if let Some(section) = sections.get("Http") {
            let mut http = config.http.clone();
            http.enabled = bool_or(section, "enabled", http.enabled);
            http.http_listen = string_or(section, "http_listen", &http.http_listen);
            http.https_listen = string_or(section, "https_listen", &http.https_listen);
            http.base_domain = string_or(section, "base_domain", &http.base_domain);
            http.cert_mode = string_or(section, "cert_mode", &http.cert_mode);
            http.cert_file = string_or(section, "cert_file", &http.cert_file);
            http.key_file = string_or(section, "key_file", &http.key_file);
            http.turn_sni = string_or(section, "turn_sni", &http.turn_sni);
            http.acme_email = string_or(section, "acme_email", &http.acme_email);
            http.acme_extra_domains =
                string_or(section, "acme_extra_domains", &http.acme_extra_domains);
            http.acme_ca = string_or(section, "acme_ca", &http.acme_ca);
            http.dns_provider = string_or(section, "dns_provider", &http.dns_provider);
            http.dnspod_secret_id = string_or(section, "dnspod_secret_id", &http.dnspod_secret_id);
            http.dnspod_secret_key =
                string_or(section, "dnspod_secret_key", &http.dnspod_secret_key);
            http.acme_cert_dir = string_or(section, "acme_cert_dir", &http.acme_cert_dir);
            config.http = http;
        }
        if let Some(section) = sections.get("Turn") {
            let mut turn = config.turn.clone();
            turn.enabled = bool_or(section, "enabled", turn.enabled);
            turn.udp_listen = string_or(section, "udp_listen", &turn.udp_listen);
            turn.tcp_listen = string_or(section, "tcp_listen", &turn.tcp_listen);
            turn.internal_tcp_listen =
                string_or(section, "internal_tcp_listen", &turn.internal_tcp_listen);
            turn.external_ip = string_or(section, "external_ip", &turn.external_ip);
            turn.realm = string_or(section, "realm", &turn.realm);
            turn.username = string_or(section, "username", &turn.username);
            turn.password = string_or(section, "password", &turn.password);
            turn.static_auth_secret =
                string_or(section, "static_auth_secret", &turn.static_auth_secret);
            turn.relay_port_begin =
                number_or(section, "relay_port_begin", turn.relay_port_begin).max(1);
            turn.relay_port_end = number_or(section, "relay_port_end", turn.relay_port_end).max(1);
            config.turn = turn;
        }
        if let Some(section) = sections.get("Audit") {
            let mut audit = config.audit.clone();
            audit.enabled = bool_or(section, "enabled", audit.enabled);
            audit.upload_enabled = bool_or(section, "upload_enabled", audit.upload_enabled);
            audit.upload_interval_secs =
                number_or(section, "upload_interval_secs", audit.upload_interval_secs)
                    .clamp(30, 86_400);
            audit.batch_size = number_or(section, "batch_size", audit.batch_size).clamp(1, 500);
            config.audit = audit;
        }
        // **不做语义校验**：解析只管语法。`mode=server` 却没填 user_token
        Ok(config)
    }

    /// 从文件加载。
    pub fn load(path: &Path) -> Result<Self> {
        let text = read_text(path)?;
        Self::from_text(&text).with_context(|| format!("解析配置文件失败: {}", path.display()))
    }

    /// 服务器节点对外使用的域名。
    pub fn effective_server_domain(&self) -> String {
        let domain = self.server.domain.trim();
        if !domain.is_empty() {
            return domain.to_owned();
        }
        if self.http.enabled {
            return self
                .http
                .base_domain
                .trim()
                .trim_matches('.')
                .to_ascii_lowercase();
        }
        String::new()
    }

    /// 配置自检：服务器模式必须有用户 Token（`--server` 的硬性要求）。
    pub fn validate(&self) -> Result<()> {
        if self.service.mode == ServiceMode::Server && self.service.user_token.trim().is_empty() {
            anyhow::bail!(
                "配置错误：[Service] mode=server 时必须填写 user_token（Server 节点要注册到某个用户名下）"
            );
        }
        validate_core_features(
            self.wireguard.enabled,
            self.rdp.enabled,
            self.publish.enabled,
        )
    }

    /// 本实例的标识（按配置文件路径派生）。
    pub fn instance_id(&self, config_path: &Path) -> String {
        instance_id(config_path)
    }

    /// 三个核心功能至少保留一个。
    pub fn validate_core_features(&self) -> Result<()> {
        validate_core_features(
            self.wireguard.enabled,
            self.rdp.enabled,
            self.publish.enabled,
        )
    }
}

/// 三个核心功能至少要保留一个：组网、远程桌面、内网穿透。
pub fn validate_core_features(wireguard: bool, rdp: bool, publish: bool) -> Result<()> {
    if !wireguard && !rdp && !publish {
        anyhow::bail!(
            "配置错误：组网（[Wireguard]）、远程桌面（[Rdp]）、内网穿透（[Publish]）\
             至少必须启用一项"
        );
    }
    Ok(())
}

/// 按配置文件路径派生实例标识（8 位十六进制）。
pub fn instance_id(config_path: &Path) -> String {
    let key = config_path
        .canonicalize()
        .unwrap_or_else(|_| config_path.to_path_buf())
        .to_string_lossy()
        .to_lowercase();
    // FNV-1a：短、稳定、跨平台一致。
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // 取低 32 位：保证恒为 8 位十六进制（服务名/管道名里好看也好认）。
    format!("{:08x}", hash & 0xffff_ffff)
}

/// 找配置文件：显式路径 > `<目录>/config.ini` > 系统安装目录。
///
/// 系统安装目录只在**程序目录及其上一级都没有配置**时兜底，因此绿色包
/// （配置跟程序放一起）永远优先，不会被机器上另一份安装“抢走”配置。
pub fn discover(explicit: Option<&str>, dir: &Path) -> Option<PathBuf> {
    let system = system_config_path();
    let installed = installed_program_dir();
    discover_with(explicit, dir, system.as_deref(), installed.as_deref())
}

fn discover_with(
    explicit: Option<&str>,
    dir: &Path,
    system_config: Option<&Path>,
    installed_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = explicit.map(str::trim).filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let system = system_config.filter(|path| path.exists());
    // 安装版根目录里若被旧更新器留下模板 config.ini，绝不能让它遮蔽
    // ProgramData / /etc 下的真实配置（否则服务实例名也会随之改变）。
    if installed_dir.is_some_and(|installed| same_path(installed, dir)) {
        if let Some(system) = system {
            return Some(system.to_path_buf());
        }
    }
    let direct = dir.join(CONFIG_FILE_NAME);
    if direct.exists() {
        return Some(direct);
    }
    if let Some(parent) = dir.parent() {
        let up = parent.join(CONFIG_FILE_NAME);
        if up.exists() {
            return Some(up);
        }
    }
    system.map(Path::to_path_buf)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |path: &Path| {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

/// 安装程序布局下配置文件的固定位置（不是安装目录里的可写副本）：
///
/// - Windows：`%ProgramData%\TaroMesh\config.ini`
/// - Linux：`/etc/taromesh/config.ini`
///
/// 其它平台（macOS / iOS / Android）没有系统级安装布局，返回 `None`。
pub fn system_config_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let program_data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        return Some(program_data.join("TaroMesh").join(CONFIG_FILE_NAME));
    }
    #[cfg(target_os = "linux")]
    {
        return Some(PathBuf::from("/etc/taromesh").join(CONFIG_FILE_NAME));
    }
    #[allow(unreachable_code)]
    None
}

/// 安装程序布局下的运行数据目录（SQLite / rdp-shared / 日志）。
///
/// 优先读安装清单 `/var/lib/taromesh/install.ini`（Linux）或
/// `%ProgramData%\TaroMesh\install.ini`（Windows）里的 `[Install] data_dir`；
/// 清单不存在时退回默认目录（目录存在才算数）。绿色包不会走到这里：
/// GUI 会先发现程序目录里的 config.ini，并使用同目录的 service/。
pub fn system_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let program_data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let root = program_data.join("TaroMesh");
        return manifest_value(&root.join("install.ini"), "data_dir").or_else(|| {
            if root.is_dir() {
                Some(root)
            } else {
                None
            }
        });
    }
    #[cfg(target_os = "linux")]
    {
        let root = PathBuf::from("/var/lib/taromesh");
        return manifest_value(&root.join("install.ini"), "data_dir").or_else(|| {
            if root.is_dir() {
                Some(root)
            } else {
                None
            }
        });
    }
    #[allow(unreachable_code)]
    None
}

fn system_manifest_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let program_data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        return Some(program_data.join("TaroMesh").join("install.ini"));
    }
    #[cfg(target_os = "linux")]
    {
        return Some(PathBuf::from("/var/lib/taromesh/install.ini"));
    }
    #[allow(unreachable_code)]
    None
}

/// 安装清单里记录的安装目录（只有安装程序布局才有）。
pub fn installed_program_dir() -> Option<PathBuf> {
    manifest_value(&system_manifest_path()?, "install_dir")
}

fn manifest_value(path: &Path, key: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let sections = ini::parse(&text).ok()?;
    sections
        .get("Install")
        .and_then(|section| section.get(key))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 从安装清单文件里取 `[Install] data_dir`（保留给既有测试/调用）。
#[cfg(test)]
fn manifest_data_dir(path: &Path) -> Option<PathBuf> {
    manifest_value(path, "data_dir")
}

/// 读一个字符串项（空值视为未设置 → 用缺省）。
fn string_or(section: &BTreeMap<String, String>, key: &str, fallback: &str) -> String {
    match section.get(key) {
        Some(value) if !value.trim().is_empty() => value.trim().to_owned(),
        _ => fallback.to_owned(),
    }
}

/// 读一个数值项（非法值 → 缺省，并告警）。
fn bool_or(section: &BTreeMap<String, String>, key: &str, fallback: bool) -> bool {
    match section
        .get(key)
        .map(|value| value.trim().to_ascii_lowercase())
    {
        Some(value) if !value.is_empty() => match value.as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => {
                tracing::warn!(key, value = %value, "配置项不是合法布尔值，按缺省处理");
                fallback
            }
        },
        _ => fallback,
    }
}

fn number_or<T: std::str::FromStr + Copy>(
    section: &BTreeMap<String, String>,
    key: &str,
    fallback: T,
) -> T {
    match section.get(key) {
        Some(value) if !value.trim().is_empty() => match value.trim().parse::<T>() {
            Ok(parsed) => parsed,
            Err(_) => {
                tracing::warn!(key, value = %value, "配置项不是合法数值，按缺省处理");
                fallback
            }
        },
        _ => fallback,
    }
}

/// 读一个可选端口（空 = 未声明）。
fn optional_port(section: &BTreeMap<String, String>, key: &str) -> Option<u16> {
    match section.get(key) {
        Some(value) if !value.trim().is_empty() => match value.trim().parse::<u16>() {
            Ok(port) if port > 0 => Some(port),
            _ => {
                tracing::warn!(key, value = %value, "配置项不是合法端口，按未声明处理");
                None
            }
        },
        _ => None,
    }
}

/// 配置文件原文使用的字符编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// 中文 Windows 的 ANSI 代码页。GB18030 是 GBK/GB2312 的超集。
    Gb18030,
}

impl TextEncoding {
    fn decode(self, bytes: &[u8]) -> (String, bool) {
        match self {
            Self::Utf8 => match std::str::from_utf8(bytes) {
                Ok(text) => (text.to_owned(), false),
                Err(_) => {
                    let (text, errors) = GB18030.decode_without_bom_handling(bytes);
                    (text.into_owned(), errors)
                }
            },
            Self::Utf8Bom => (String::from_utf8_lossy(&bytes[3..]).into_owned(), false),
            Self::Utf16Le => {
                let (text, errors) = UTF_16LE.decode_without_bom_handling(&bytes[2..]);
                (text.into_owned(), errors)
            }
            Self::Utf16Be => {
                let (text, errors) = UTF_16BE.decode_without_bom_handling(&bytes[2..]);
                (text.into_owned(), errors)
            }
            Self::Gb18030 => {
                let (text, errors) = GB18030.decode_without_bom_handling(bytes);
                (text.into_owned(), errors)
            }
        }
    }

    fn encode(self, text: &str) -> Vec<u8> {
        let encoded = match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Utf8Bom => {
                let mut bytes = vec![0xEF, 0xBB, 0xBF];
                bytes.extend_from_slice(text.as_bytes());
                bytes
            }
            Self::Utf16Le => {
                let mut bytes = vec![0xFF, 0xFE];
                bytes.extend_from_slice(&UTF_16LE.encode(text).0);
                bytes
            }
            Self::Utf16Be => {
                let mut bytes = vec![0xFE, 0xFF];
                bytes.extend_from_slice(&UTF_16BE.encode(text).0);
                bytes
            }
            Self::Gb18030 => GB18030.encode(text).0.into_owned(),
        };
        encoded
    }
}

/// 识别配置文件编码。优先 UTF-8/BOM；非法 UTF-8 再按中文 ANSI（GB18030）
fn detect_encoding(bytes: &[u8]) -> TextEncoding {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        TextEncoding::Utf8Bom
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        TextEncoding::Utf16Le
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        TextEncoding::Utf16Be
    } else if std::str::from_utf8(bytes).is_ok() {
        TextEncoding::Utf8
    } else {
        TextEncoding::Gb18030
    }
}

/// 读取配置文件文本（保留原编码的识别结果由 [`update_file_value`] 处理）。
pub fn read_text(path: &Path) -> Result<String> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取配置文件失败: {}", path.display()))?;
    let encoding = detect_encoding(&bytes);
    let (text, had_errors) = encoding.decode(&bytes);
    if had_errors {
        tracing::warn!(
            path = %path.display(),
            ?encoding,
            "配置文件不是合法 UTF-8/ANSI 文本，已按替换字符读取"
        );
    }
    Ok(text)
}

/// 原地修改配置文件中的一个键，并**沿用原文件的编码与 BOM**。
pub fn update_file_value(path: &Path, section: &str, key: &str, value: &str) -> Result<()> {
    update_file_values(path, &[(section, key, value)])
}

/// 一次事务式地修改多个键值（只读/写文件一次）。
pub fn update_file_values(path: &Path, values: &[(&str, &str, &str)]) -> Result<()> {
    let bytes =
        std::fs::read(path).with_context(|| format!("读取配置文件失败: {}", path.display()))?;
    let encoding = detect_encoding(&bytes);
    let (text, had_errors) = encoding.decode(&bytes);
    if had_errors {
        tracing::warn!(
            path = %path.display(),
            ?encoding,
            "配置文件不是合法 UTF-8/ANSI 文本，回写时可能替换非法字节"
        );
    }
    let mut updated = text.to_string();
    for (section, key, value) in values {
        updated = set_value(&updated, section, key, value)?;
    }
    std::fs::write(path, encoding.encode(&updated))
        .with_context(|| format!("写回配置文件失败: {}", path.display()))?;
    Ok(())
}

/// 在 INI 文本里改一个键值（分节内）；键不存在就追加到该分节末尾。
pub fn set_value(text: &str, section: &str, key: &str, value: &str) -> Result<String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut in_section = false;
    let mut replaced = false;
    for line in lines.iter_mut() {
        // 第一行可能带 UTF-8 BOM；比较分节头时必须先剥掉。
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.starts_with('[') {
            in_section = trimmed == format!("[{section}]");
            continue;
        }
        if in_section && !trimmed.starts_with('#') && !trimmed.starts_with(';') {
            if let Some((name, _)) = trimmed.split_once('=') {
                if name.trim() == key {
                    *line = format!("{key}={value}");
                    replaced = true;
                    break;
                }
            }
        }
    }
    if !replaced {
        // 找到分节就插在它后面；没有这个分节就追加一个。
        let mut inserted = false;
        for (index, line) in lines.iter().enumerate() {
            if line.trim().trim_start_matches('\u{feff}') == format!("[{section}]") {
                lines.insert(index + 1, format!("{key}={value}"));
                inserted = true;
                break;
            }
        }
        if !inserted {
            lines.push(format!("[{section}]"));
            lines.push(format!("{key}={value}"));
        }
    }
    Ok(format!("{}{newline}", lines.join(newline)))
}

/// 默认配置文件文本（打包时写进绿色包）。
pub fn default_config_text() -> String {
    r#"# TaroMesh 绿色包配置
# 整个目录 = 一个运行实例：复制一份目录就能再跑一个互不干扰的实例。

[Gui]
## client-gui 的日志级别（info/debug/trace…）
loglevel=info
## 本端注册用的 node_id；留空 = 由服务端分配。改了要同步改这里。
node_id=

[Service]
## 信令地址（wss://…/ws）。留空 = 使用默认 wss://ws.taromesh.com/ws；
## 独立部署请留空并填写 control_server_url（优先级更高）；测试可改成任意地址。
signal=
## 二级私有化控制面：非空时 API + WebSocket 统一直连该 Web Server。
## 独立部署只需填这一项，客户端直连该 Web Server；Signal 仅社区版分布式部署使用。
control_server_url=
## 自动更新地址：默认走官方更新入口（由它转发到各 web-server），
## 独立部署也用它，避免用户自建 web-server 版本滞后导致更新失效。
## 测试环境改成可达的更新入口即可（如 http://198.18.18.5:3000）。
auto_update_url=https://update.taromesh.com
## 官方网站地址（点击左上角/关于页图标、下载客户端链接跳转用）。
website_url=https://www.taromesh.com
## 更新完成后是否保留更新器目录（下载暂存/回滚备份）：1=保留（调试用），0=删除。
keep_update_files=0
## wss 自签证书的 CA 文件（相对本目录，或写绝对路径）。
## 留空 = 使用随包分发的 certs/dev-ca.crt。
#signal_ca_file=certs/dev-ca.crt
## 传输速度统计间隔（秒），界面开启速度反馈时有效
bandwidth_interval=5
## 运行模式：normal（普通节点）/ server（服务器节点）
mode=normal
## mode=server 时必填：Server 节点注册到哪个用户名下
user_token=
## 自定义中继服务器（TURN），多个用 ; 分隔，格式 url|用户名|密码。
## 生效顺序：本项 → 环境变量 TAROMESH_RELAY_SERVERS → UserPolicy → 全局默认；
## 重复 URL 只保留最先出现的一条，连接时按顺序使用最先成功的中继。
#relay_servers=turn:127.0.0.1:3478?transport=udp|user|pass
## 守护进程的日志级别
loglevel=info
## 单个日志文件大小上限（如 20m / 20MB，默认 20m）；超过后自动滚动为
## 带 UTC 时间戳后缀的备份（<日志名>.YYYYMMDD-HHMMSS）。
log_max_size=20m
## 历史日志备份保留个数上限（默认 10；超出自动删除最旧备份，0=不保留）。
log_max_backups=10
## SQLite 库文件名（落在 service/ 目录里；本端 Peer ID 与业务表同库）
database=taromesh.db
## IPC 回环兜底端口（命名管道/UDS 不可用时用）
ipc_port=7420
## 系统服务注册名（留空 = 按本目录自动派生，保证多实例不打架）
#name=

[Server]
## mode=server 时有效
## 对外 IPv4（留空 = 由服务端按注册连接来源自动回填）
ipv4=
## 对外 IPv6
ipv6=
## 绑定的域名（有域名显示 域名:端口，其次 ipv4:端口，最后 [ipv6]:端口）
domain=
## 分配的入口端口范围（含首尾）；留空 = 不限制
port_begin=
port_end=

[Wireguard]
## 是否开启组网服务（1 = 开启，等价于 TAROMESH_WIREGUARD=1；0 = 关闭）
enabled=1
## TUN 后端：system（系统设备，Windows 需 wintun.dll）/ memory（内存设备，
## 供无权限环境自测）/ fd（宿主 App 传入的 fd，移动端用）
backend=system
## TUN 的 MTU
mtu=1400
## TUN 接口名
iface=taromeshwg

[Rdp]
## 内置远程桌面（_rdp）。开启后本机屏幕可被 9 位 ID + 密码访问。
enabled=1
## 访问密码；留空 = 首次启动随机生成并持久化到 _rdp 被动服务。
password=
## 本地监听端口；0 = 系统分配（推荐）。
port=0
## 文件传输共享目录；相对路径以运行目录为基准。
shared_dir=rdp-shared
fps=30
quality=70
max_width=1920
## FFmpeg 目标码率（kbps，CBR）；自适应只在 300..=该值 之间调整。
bitrate=2500
codec=auto
## FFmpeg 路径（空 = PATH）；硬件编码由 ffmpeg -encoders 自动探测。
ffmpeg_path=
## 强制编码器（空 = 自动：NVENC/QSV/AMF/VAAPI 优先，最后软件回退）。
ffmpeg_encoder=
## Linux VAAPI 设备。
vaapi_device=/dev/dri/renderD128
## 是否传输主机麦克风音频（1 = 开启）。
audio_enabled=0
## 音频输入设备名（留空 = 系统默认；可填部分名称匹配）。
audio_device=
## 控制端画面偏好：clear（默认，清晰优先，低延迟链路走 RGB JPEG，文字清晰）/
## smooth（流畅优先，省带宽走 H.264，文字略糊）。
video_mode=clear

[Publish]
## 内网穿透（发布服务，Ngrok 模式）。关闭后不再发布本机服务，也拒绝
## 其它 Peer 发布到本节点；已保存的发布服务保留，重新启用后恢复。
## 等价于 TAROMESH_PUBLISH=0/1。组网、远程桌面、内网穿透至少启用一项。
enabled=1
## 协议列表是否放出 WS/WSS（WebSocket）。默认 0 = 只显示 TCP/UDP/HTTP/HTTPS。
## WS/WSS 走与 HTTP/HTTPS 相同的泛域名入口（80/443 反向代理），只是握手
## 带 HTTP Upgrade 头；专业用户按协议区分调试时再置 1。
show_advanced_protocols=0

[Traffic]
## 节点流量控制（发布服务限速/每日额度）。留空 = 按 [Service] mode 默认：
## mode=server 默认开启，mode=normal 默认关闭且管理界面不显示该入口。
## 显式写 1 = 任何模式都开启，写 0 = 任何模式都关闭；修改后需重启后台服务。
## 等价于环境变量 TAROMESH_TRAFFIC=0/1。
enabled=

[Web]
## 内嵌 HTTP 管理界面（OpenWrt）的登录凭据。
## password 留空 = 守护进程首次启动时随机生成并写回本文件。
username=admin
password=

[Http]
## clientd 服务端：泛域名 HTTP/HTTPS 发布入口（普通 client 忽略）。
## 服务器模式默认开启；未填 base_domain 时运行时会跳过监听。
enabled=1
## 明文 HTTP 与 TLS HTTPS 监听地址。
http_listen=0.0.0.0:80
https_listen=0.0.0.0:443
## 泛域名根：发布服务会得到 <随机 5 位>.<base_domain>。
base_domain=
## 证书来源：manual（默认，读取下面 cert_file/key_file）/
## auto（certmagic 自动申请并续期泛域名证书，需配置 DNS 提供商）。
cert_mode=manual
## 泛域名证书/私钥；与 TURN/TLS 共用同一套。
cert_file=
key_file=
## TURN/TLS 的 SNI 前缀；默认 turn.<base_domain> 走 TURN。
turn_sni=turn
## —— cert_mode=auto 时使用 ——
## ACME 联系邮箱（可选）
acme_email=
## 额外 ACME 证书域名（逗号/空白分隔，如自定义发布域名 ws.example.com）
acme_extra_domains=
## ACME 目录：留空 = Let's Encrypt 生产环境；staging = 测试环境；也可填完整 URL。
acme_ca=
## DNS-01 提供商（目前支持 dnspod）
dns_provider=dnspod
## DNSPod（腾讯云 API 密钥）SecretId / SecretKey；仅保存在本机 config.ini。
dnspod_secret_id=
dnspod_secret_key=
## certmagic 的证书/账号存储目录（相对运行目录）
acme_cert_dir=certs/acme

[Turn]
## clientd 内嵌 turn-rs 中继；服务器模式默认开启。
enabled=1
udp_listen=0.0.0.0:3478
tcp_listen=0.0.0.0:3478
## 443 TLS 复用器转发到的内部明文 TURN/TCP 监听。
internal_tcp_listen=127.0.0.1:53490
## 对外公布 IP；留空 = 使用 [Server] 地址。
external_ip=
realm=taromesh
username=
password=
## TURN REST API 共享密钥；填写后优先于 username/password。
static_auth_secret=
relay_port_begin=49152
relay_port_end=65535

[Audit]
## 是否记录本地审计（环境变量 TAROMESH_AUDIT_ENABLED=0 可关闭）。
enabled=1
## 商业版：是否周期上报本地审计到控制面。
upload_enabled=0
## 上报周期（秒，30-86400）。
upload_interval_secs=300
## 单批条数（1-500）。
batch_size=100
"#
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[Gui]
loglevel=info  # 级别
node_id=

[Service]
signal=ws://198.18.18.5:8081/ws
#signal_ca_file=certs/dev-ca.crt
bandwidth_interval=5
mode=normal
user_token=
loglevel=info
database=taromesh.db

[Server]
ipv4=
ipv6=
domain=
port_begin=
port_end=

[Wireguard]
enabled=1
mtu=1400

[Rdp]
enabled=1
password=
port=0
shared_dir=rdp-shared
fps=30
quality=70
max_width=1920
codec=auto
ffmpeg_path=
ffmpeg_encoder=
vaapi_device=/dev/dri/renderD128
audio_enabled=1
audio_device=Microphone

[Publish]
enabled=1
show_advanced_protocols=1

[Http]
enabled=1
http_listen=127.0.0.1:18080
https_listen=127.0.0.1:18443
base_domain=example.com
cert_file=certs/dev-server.crt
key_file=certs/dev-server.key
turn_sni=turn

[Turn]
enabled=1
udp_listen=127.0.0.1:13478
tcp_listen=127.0.0.1:13479
internal_tcp_listen=127.0.0.1:13490
external_ip=127.0.0.1
realm=example.com
username=taromesh
password=secret
relay_port_begin=50000
relay_port_end=50100

[Audit]
enabled=1
upload_enabled=1
upload_interval_secs=60
batch_size=50
"#;

    /// 样例配置解析成模型。
    #[test]
    fn server_entrypoints_default_enabled_but_can_be_disabled() {
        let config = Config::from_text("[Service]\nmode=server\n").expect("解析");
        assert!(config.http.enabled, "服务器模式默认开启 HTTP/HTTPS");
        assert!(config.turn.enabled, "服务器模式默认开启内嵌 TURN");
        let config =
            Config::from_text("[Service]\nmode=server\n[Http]\nenabled=0\n[Turn]\nenabled=0\n")
                .expect("解析");
        assert!(!config.http.enabled, "显式 enabled=0 必须能关闭");
        assert!(!config.turn.enabled, "显式 enabled=0 必须能关闭");
    }

    #[test]
    fn sample_config_parses() {
        let config = Config::from_text(SAMPLE).expect("解析");
        assert_eq!(config.gui.loglevel, "info");
        assert_eq!(config.gui.node_id, "");
        assert_eq!(config.service.signal, "ws://198.18.18.5:8081/ws");
        assert_eq!(config.service.bandwidth_interval, 5);
        assert_eq!(config.service.mode, ServiceMode::Normal);
        assert_eq!(config.service.relay_servers, "");
        assert_eq!(config.service.database, "taromesh.db");
        assert_eq!(config.wireguard.mtu, 1400);
        assert_eq!(config.server.port_range(), None);
        assert!(config.rdp.enabled);
        assert_eq!(config.rdp.shared_dir, "rdp-shared");
        assert_eq!(config.rdp.fps, 30);
        assert_eq!(config.rdp.quality, 70);
        assert_eq!(config.rdp.max_width, 1920);
        assert_eq!(config.rdp.bitrate_kbps, 2500);
        assert_eq!(config.rdp.codec, "auto");
        assert_eq!(config.rdp.ffmpeg_path, "");
        assert_eq!(config.rdp.vaapi_device, "/dev/dri/renderD128");
        assert!(config.rdp.audio_enabled);
        assert_eq!(config.rdp.audio_device, "Microphone");
        assert!(config.publish.enabled);
        assert!(config.http.enabled);
        assert_eq!(config.http.base_domain, "example.com");
        assert_eq!(config.http.https_listen, "127.0.0.1:18443");
        assert!(config.turn.enabled);
        assert_eq!(config.turn.username, "taromesh");
        assert_eq!(config.turn.internal_tcp_listen, "127.0.0.1:13490");
        assert!(config.audit.enabled);
        assert!(config.audit.upload_enabled);
        assert_eq!(config.audit.upload_interval_secs, 60);
        assert_eq!(config.audit.batch_size, 50);
    }

    #[test]
    fn http_cert_mode_and_dnspod_credentials_are_parsed() {
        let config = Config::from_text(SAMPLE).expect("解析");
        assert_eq!(config.http.cert_mode, "manual");
        assert!(!config.http.auto_cert(), "默认必须保持手动证书");
        assert_eq!(config.http.dns_provider, "dnspod");

        let text = SAMPLE.replace(
            "turn_sni=turn",
            "turn_sni=turn\ncert_mode=auto\nacme_email=ops@example.com\n\
             acme_ca=staging\ndns_provider=dnspod\n\
             dnspod_secret_id=AKID-test\ndnspod_secret_key=secret\n\
             acme_cert_dir=certs/acme",
        );
        let config = Config::from_text(&text).expect("解析");
        assert!(config.http.auto_cert());
        assert_eq!(config.http.acme_email, "ops@example.com");
        assert_eq!(config.http.acme_ca, "staging");
        assert_eq!(config.http.dnspod_secret_id, "AKID-test");
        assert_eq!(config.http.dnspod_secret_key, "secret");
        assert_eq!(config.http.acme_cert_dir, "certs/acme");
    }

    #[test]
    fn rdp_boolean_and_clamps_are_parsed() {
        let text = SAMPLE
            .replace("enabled=1\npassword=", "enabled=off\npassword=")
            .replace("fps=30", "fps=999")
            .replace("quality=70", "quality=0");
        let config = Config::from_text(&text).expect("解析");
        assert!(!config.rdp.enabled);
        assert_eq!(config.rdp.fps, 60);
        assert_eq!(config.rdp.quality, 1);
    }

    /// 三个核心功能默认全开；`[Publish] enabled=0` 能单独关闭。
    #[test]
    fn publish_module_defaults_on_and_can_be_disabled() {
        let config = Config::from_text("[Service]\nmode=normal\n").expect("解析");
        assert!(config.wireguard.enabled);
        assert!(!config.rdp.enabled, "旧配置没有 [Rdp] 时保持默认关闭");
        assert!(config.publish.enabled);

        let config = Config::from_text("[Publish]\nenabled=0\n").expect("解析");
        assert!(!config.publish.enabled);
        config
            .validate_core_features()
            .expect("组网默认开启时仍满足至少一项");
    }

    #[test]
    fn traffic_control_defaults_follow_mode_and_can_be_overridden() {
        let server = Config::from_text("[Service]\nmode=server\nuser_token=tk\n").expect("解析");
        assert!(server.traffic_enabled(), "mode=server 默认开启流量控制");
        let normal = Config::from_text("[Service]\nmode=normal\n").expect("解析");
        assert!(!normal.traffic_enabled(), "mode=normal 默认关闭流量控制");
        let forced_on =
            Config::from_text("[Service]\nmode=normal\n[Traffic]\nenabled=1\n").expect("解析");
        assert!(
            forced_on.traffic_enabled(),
            "显式 enabled=1 覆盖 normal 默认"
        );
        let forced_off =
            Config::from_text("[Service]\nmode=server\n[Traffic]\nenabled=0\n").expect("解析");
        assert!(
            !forced_off.traffic_enabled(),
            "显式 enabled=0 覆盖 server 默认"
        );
        let blank =
            Config::from_text("[Service]\nmode=server\n[Traffic]\nenabled=\n").expect("解析");
        assert!(blank.traffic_enabled(), "留空仍按 mode 默认");
        let template = Config::from_text(&default_config_text()).expect("模板可解析");
        assert_eq!(template.traffic.enabled, None);
    }

    /// WS/WSS 默认不在协议列表里露出；只有 `[Publish] show_advanced_protocols=1` 才显示。
    #[test]
    fn advanced_publish_protocols_default_hidden_and_can_be_shown() {
        let config = Config::from_text("[Service]\nmode=normal\n").expect("解析");
        assert!(!config.publish.show_advanced_protocols, "默认不显示 WS/WSS");
        assert!(config.publish.enabled, "默认仍启用发布服务");

        let config = Config::from_text("[Publish]\nshow_advanced_protocols=1\n").expect("解析");
        assert!(config.publish.show_advanced_protocols, "配置后显示 WS/WSS");

        // 兼容常见写法。
        for raw in ["on", "true", "yes", "0", "off"] {
            let text = format!("[Publish]\nshow_advanced_protocols={raw}\n");
            let config = Config::from_text(&text).expect("解析");
            let expected = matches!(raw, "on" | "true" | "yes");
            assert_eq!(config.publish.show_advanced_protocols, expected, "{raw}");
        }
    }

    /// 内置模板本身必须合法，且模板里写的是关闭（默认隐藏）。
    #[test]
    fn default_config_text_hides_advanced_protocols() {
        let config = Config::from_text(&default_config_text()).expect("内置模板可解析");
        assert!(!config.publish.show_advanced_protocols);
    }

    /// 组网、远程桌面、内网穿透三者不能同时关闭。
    #[test]
    fn at_least_one_core_feature_must_stay_enabled() {
        let text = SAMPLE
            .replace("[Wireguard]\nenabled=1", "[Wireguard]\nenabled=0")
            .replace("enabled=1\npassword=", "enabled=0\npassword=")
            .replace("[Publish]\nenabled=1", "[Publish]\nenabled=0");
        let config = Config::from_text(&text).expect("解析");
        let error = config.validate().expect_err("三个核心功能全关必须报错");
        assert!(error.to_string().contains("至少必须启用一项"), "{error}");

        // 只留一个也算合法。
        for keep in ["wireguard", "rdp", "publish"] {
            let mut config = config.clone();
            match keep {
                "wireguard" => config.wireguard.enabled = true,
                "rdp" => config.rdp.enabled = true,
                _ => config.publish.enabled = true,
            }
            config.validate().expect("至少一项开启时校验通过");
        }
    }

    /// 中继配置项是普通字符串，具体语法由客户端解析（避免 appconfig 依赖
    #[test]
    fn relay_servers_value_is_preserved_for_client_parser() {
        let text = SAMPLE.replace(
            "user_token=",
            "user_token=\nrelay_servers=turn:a:3478?transport=udp|u|p;turns:b:443?transport=tcp|u|p",
        );
        let config = Config::from_text(&text).expect("解析");
        assert_eq!(
            config.service.relay_servers,
            "turn:a:3478?transport=udp|u|p;turns:b:443?transport=tcp|u|p"
        );
    }

    /// 服务器模式：必须有 user_token（`--server` 的硬性要求）。
    #[test]
    fn server_mode_requires_user_token() {
        let text = SAMPLE.replace("mode=normal", "mode=server");
        let config = Config::from_text(&text).expect("应能解析");
        assert_eq!(config.service.mode, ServiceMode::Server);
        let error = config.validate().expect_err("语义校验应报错");
        assert!(error.to_string().contains("user_token"), "{error}");

        let text = text.replace("user_token=", "user_token=tk-1");
        let config = Config::from_text(&text).expect("应通过");
        assert_eq!(config.service.user_token, "tk-1");
        config.validate().expect("填了 token 就该通过");
    }

    /// 端口范围：两端都给才生效。
    #[test]
    fn port_range_needs_both_ends() {
        let text = SAMPLE.replace("port_begin=", "port_begin=20000");
        let config = Config::from_text(&text).expect("解析");
        assert_eq!(config.server.port_range(), None, "只有下界不算声明");

        let text = SAMPLE
            .replace("port_begin=", "port_begin=20000")
            .replace("port_end=", "port_end=20100");
        let config = Config::from_text(&text).expect("解析");
        assert_eq!(config.server.port_range(), Some((20000, 20100)));
    }

    /// 对外地址的展示顺序：域名 > IPv4 > [IPv6]。
    #[test]
    fn display_host_prefers_domain_then_ipv4_then_ipv6() {
        let mut server = ServerConfig::default();
        assert_eq!(server.display_host(), "");
        server.ipv6 = "2001:db8::1".into();
        assert_eq!(server.display_host(), "[2001:db8::1]");
        server.ipv4 = "203.0.113.9".into();
        assert_eq!(server.display_host(), "203.0.113.9");
        server.domain = "srv.example.com".into();
        assert_eq!(server.display_host(), "srv.example.com");
    }

    /// `[Server] domain` 与 `[Http] base_domain` 的默认/兜底关系：
    #[test]
    fn effective_server_domain_falls_back_to_base_domain() {
        let mut config = Config::default();
        config.server.domain = String::new();
        config.http.enabled = true;
        config.http.base_domain = "Test.Domain.".into();
        assert_eq!(config.effective_server_domain(), "test.domain");

        config.server.domain = "srv.example.com".into();
        assert_eq!(
            config.effective_server_domain(),
            "srv.example.com",
            "显式 Server.domain 应优先"
        );

        config.server.domain = String::new();
        config.http.enabled = false;
        assert_eq!(config.effective_server_domain(), "");
    }

    /// 实例标识：同一路径恒定，不同路径不同（多实例互不干扰）。
    #[test]
    fn instance_id_is_stable_and_path_dependent() {
        let a = instance_id(Path::new("/opt/taromesh/config.ini"));
        let b = instance_id(Path::new("/opt/taromesh/config.ini"));
        let c = instance_id(Path::new("/opt/taromesh-2/config.ini"));
        assert_eq!(a, b, "同一路径应恒定");
        assert_ne!(a, c, "不同目录应是不同实例");
        assert_eq!(a.len(), 8);
    }

    /// 非法数值退回缺省并告警（不崩）。
    #[test]
    fn invalid_numbers_fall_back_to_defaults() {
        let text = SAMPLE.replace("mtu=1400", "mtu=abc");
        let config = Config::from_text(&text).expect("应回退");
        assert_eq!(config.wireguard.mtu, 1400);
    }

    /// `[Wireguard] local_ip`：指定组网出口网卡（多网卡/虚拟机环境的受支持方式）。
    #[test]
    fn wireguard_local_ip_is_parsed() {
        let text = SAMPLE.replace(
            "[Wireguard]\nenabled=1\nmtu=1400",
            "[Wireguard]\nenabled=1\nlocal_ip=198.18.243.1",
        );
        let config = Config::from_text(&text).expect("解析");
        assert_eq!(config.wireguard.local_ip, "198.18.243.1");
        // 缺省为空（自动选路）。
        assert!(Config::from_text(SAMPLE)
            .expect("解析")
            .wireguard
            .local_ip
            .is_empty());
    }

    /// `[Wireguard]` 段：开关 / 后端 / MTU / 接口名。
    #[test]
    fn wireguard_section_drives_the_tun_setup() {
        let text = SAMPLE.replace(
            "[Wireguard]\nenabled=1\nmtu=1400",
            "[Wireguard]\nenabled=0\nbackend=memory\nmtu=1300\niface=custom0",
        );
        let config = Config::from_text(&text).expect("解析");
        assert!(!config.wireguard.enabled, "enabled=0 应关闭组网");
        assert_eq!(config.wireguard.backend, "memory");
        assert_eq!(config.wireguard.mtu, 1300);
        assert_eq!(config.wireguard.iface, "custom0");

        // 缺省：开启 + 平台默认后端 + 1400 + taromeshwg。
        let config = Config::from_text(SAMPLE).expect("解析");
        assert!(config.wireguard.enabled, "默认应开启组网服务");
        assert_eq!(config.wireguard.backend, default_wireguard_backend());
        assert_eq!(config.wireguard.mtu, 1400);
        assert_eq!(config.wireguard.iface, "taromeshwg");
    }

    /// BOM 文件的第一行不能因为看不见的 BOM 而识别不到分节；CRLF 也要保留。
    #[test]
    fn set_value_handles_bom_and_preserves_crlf() {
        let text = "\u{feff}[Gui]\r\nnode_id=\r\n\r\n[Service]\r\nsignal=ws://x\r\n";
        let updated = set_value(text, "Gui", "node_id", "a20001").expect("改值");
        assert!(updated.starts_with('\u{feff}'), "BOM 必须保留");
        assert!(updated.contains("node_id=a20001"));
        assert!(updated.contains("\r\n"), "CRLF 不能被改成 LF");
        assert!(
            updated.find("[Gui]").unwrap() < updated.find("[Service]").unwrap(),
            "不能因为 BOM 把 [Gui] 当成不存在的分节"
        );
    }

    /// 测试用临时配置文件路径。
    fn temp_ini_path(tag: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "taromesh-appconfig-{}-{}-{}.ini",
            std::process::id(),
            tag,
            serial
        ))
    }

    /// 回写沿用 GBK（中文 Windows ANSI）：只改值，中文注释不能变成乱码。
    #[test]
    fn update_file_value_preserves_gbk_comments() {
        let path = temp_ini_path("gbk");
        let original = "[Gui]\n# 中文注释：本端节点\nnode_id=\n";
        std::fs::write(&path, GB18030.encode(original).0).expect("写测试配置");
        update_file_value(&path, "Gui", "node_id", "a20001").expect("回写");
        let bytes = std::fs::read(&path).expect("读回");
        let (decoded, _) = GB18030.decode_without_bom_handling(&bytes);
        assert!(decoded.contains("中文注释：本端节点"), "{decoded}");
        assert!(decoded.contains("node_id=a20001"), "{decoded}");
        let _ = std::fs::remove_file(path);
    }

    /// 改值：替换已有键、保留注释与其它分节；键不存在就追加到分节末尾。
    #[test]
    fn update_file_values_writes_multiple_sections_once() {
        let path = temp_ini_path("multi");
        std::fs::write(
            &path,
            "[Http]\r\nenabled=0\r\nbase_domain=\r\n\r\n[Turn]\r\nenabled=0\r\nrealm=taromesh\r\n",
        )
        .expect("写临时配置");
        update_file_values(
            &path,
            &[
                ("Http", "enabled", "1"),
                ("Http", "base_domain", "abc.com"),
                ("Turn", "enabled", "1"),
                ("Turn", "username", "u"),
            ],
        )
        .expect("批量写配置");
        let text = std::fs::read_to_string(&path).expect("读临时配置");
        std::fs::remove_file(&path).ok();
        assert!(text.contains("enabled=1\r\n"), "{text}");
        assert!(text.contains("base_domain=abc.com"), "{text}");
        assert!(text.contains("username=u"), "{text}");
        assert!(text.contains("[Turn]"), "{text}");
        assert!(text.contains("realm=taromesh"), "其它键应保留: {text}");
    }

    #[test]
    fn set_value_keeps_the_rest_of_the_file() {
        let updated = set_value(SAMPLE, "Gui", "node_id", "a20001").expect("改值");
        assert!(updated.contains("node_id=a20001"), "{updated}");
        assert!(updated.contains("# 顶部注释") || updated.contains("loglevel=info"));
        assert!(updated.contains("[Server]"), "其它分节应保留");
        assert!(updated.contains("mtu=1400"), "其它分节的内容应保留");

        // 键不存在 → 追加到该分节末尾。
        let updated = set_value(SAMPLE, "Gui", "extra", "1").expect("追加");
        let gui = updated.split("[Service]").next().unwrap_or_default();
        assert!(gui.contains("extra=1"), "{updated}");
    }

    /// 安装程序把配置放在系统目录；`discover` 必须优先显式路径/绿色包本地
    /// 配置，只有两者都不存在时才回退到系统安装目录。
    #[test]
    fn installed_dir_prefers_system_config_over_template_shadow() {
        let base = std::env::temp_dir().join(format!(
            "taromesh-discover-installed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let root = base.join("ProgramFiles").join("TaroMesh");
        let system = base.join("ProgramData").join("config.ini");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(system.parent().unwrap()).unwrap();
        std::fs::write(root.join(CONFIG_FILE_NAME), "template").unwrap();
        std::fs::write(&system, "user").unwrap();
        assert_eq!(
            discover_with(None, &root, Some(&system), Some(&root)),
            Some(system.clone())
        );
        // 绿色包即便本机另有安装，也继续使用自己目录里的配置。
        let green = base.join("green");
        std::fs::create_dir_all(&green).unwrap();
        std::fs::write(green.join(CONFIG_FILE_NAME), "green").unwrap();
        assert_eq!(
            discover_with(None, &green, Some(&system), Some(&root)),
            Some(green.join(CONFIG_FILE_NAME))
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn discover_prefers_explicit_and_local_config_over_system_path() {
        let dir = std::env::temp_dir().join(format!(
            "taromesh-discover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let local = dir.join(CONFIG_FILE_NAME);
        std::fs::write(&local, "[Service]\n").expect("写本地配置");
        assert_eq!(discover(None, &dir), Some(local.clone()));

        let explicit = dir.join("custom.ini");
        assert_eq!(
            discover(Some(explicit.to_str().expect("UTF-8 临时路径")), &dir),
            Some(explicit)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 系统安装目录与安装程序/打包脚本必须一致，避免 GUI 找不到配置。
    #[test]
    fn system_config_path_matches_installer_layout() {
        let path = system_config_path();
        #[cfg(windows)]
        {
            let path = path.expect("Windows 应有系统安装配置路径");
            assert_eq!(
                path.file_name(),
                Some(std::ffi::OsStr::new(CONFIG_FILE_NAME))
            );
            assert!(
                path.parent()
                    .and_then(|parent| parent.file_name())
                    .is_some_and(|name| name == std::ffi::OsStr::new("TaroMesh")),
                "{}",
                path.display()
            );
        }
        #[cfg(target_os = "linux")]
        assert_eq!(path, Some(PathBuf::from("/etc/taromesh/config.ini")));
        #[cfg(not(any(windows, target_os = "linux")))]
        assert!(path.is_none());
    }

    /// 安装清单里的 data_dir 决定 GUI 的运行数据目录（rdp-shared/SQLite）。
    #[test]
    fn install_manifest_data_dir_is_read() {
        let path = std::env::temp_dir().join(format!(
            "taromesh-install-manifest-{}-{}.ini",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(
            &path,
            "[Install]\nversion=0.1.2\ninstall_dir=/opt/taromesh\n\
             config=/etc/taromesh/config.ini\ndata_dir=/var/lib/taromesh\n",
        )
        .expect("写安装清单");
        assert_eq!(
            manifest_data_dir(&path),
            Some(PathBuf::from("/var/lib/taromesh"))
        );
        std::fs::write(&path, "[Install]\nversion=0.1.2\n").expect("写无 data_dir 清单");
        assert_eq!(manifest_data_dir(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    /// 日志滚动配置：默认 20m / 10 份备份，支持 k/m/g 后缀与显式覆盖。
    #[test]
    fn log_rotation_config_defaults_and_parsing() {
        let defaults = ServiceConfig::default();
        assert_eq!(defaults.log_max_size, 20 * 1024 * 1024);
        assert_eq!(defaults.log_max_backups, 10);

        // 大小后缀解析：kb/k、mb/m、gb/g、纯数字（字节）、大小写不敏感。
        for (raw, expected) in [
            ("20m", 20 * 1024 * 1024),
            ("20M", 20 * 1024 * 1024),
            ("20MB", 20 * 1024 * 1024),
            (" 20 mb ", 20 * 1024 * 1024),
            ("512k", 512 * 1024),
            ("2g", 2 * 1024 * 1024 * 1024),
            ("1048576", 1_048_576),
        ] {
            assert_eq!(parse_log_size(raw), Some(expected), "{raw}");
        }
        for invalid in ["", "0", "0m", "abc", "-1m", "1.5m", "m"] {
            assert_eq!(parse_log_size(invalid), None, "{invalid}");
        }

        let config =
            Config::from_text("[Service]\nlog_max_size=5m\nlog_max_backups=3\n").expect("解析");
        assert_eq!(config.service.log_max_size, 5 * 1024 * 1024);
        assert_eq!(config.service.log_max_backups, 3);

        // 非法值回落到缺省，不影响启动。
        let invalid =
            Config::from_text("[Service]\nlog_max_size=bad\nlog_max_backups=oops\n").expect("解析");
        assert_eq!(invalid.service.log_max_size, DEFAULT_LOG_MAX_SIZE_BYTES);
        assert_eq!(invalid.service.log_max_backups, DEFAULT_LOG_MAX_BACKUPS);

        // 默认配置模板必须包含两个新项。
        let text = default_config_text();
        assert!(text.contains("log_max_size=20m"), "{text}");
        assert!(text.contains("log_max_backups=10"), "{text}");
    }

    /// 默认更新入口与官网地址：更新走独立子域，官网默认 www。
    #[test]
    fn service_url_defaults_and_overrides() {
        let defaults = ServiceConfig::default();
        assert_eq!(defaults.auto_update_url, "https://update.taromesh.com");
        assert_eq!(defaults.website_url, "https://www.taromesh.com");

        let config = Config::from_text(
            "[Service]\nauto_update_url=https://update.example\nwebsite_url=https://www.example\n",
        )
        .expect("解析");
        assert_eq!(config.service.auto_update_url, "https://update.example");
        assert_eq!(config.service.website_url, "https://www.example");

        // 环境变量优先于配置；空白值视为未设置并回落到默认值。
        assert_eq!(
            resolve_update_base_url(
                Some("https://env-update.example"),
                config.service.auto_update_url.as_str()
            ),
            "https://env-update.example"
        );
        assert_eq!(
            resolve_update_base_url(Some("  "), "  "),
            DEFAULT_UPDATE_BASE_URL
        );
        assert_eq!(
            resolve_website_url(
                Some("https://env-site.example"),
                config.service.website_url.as_str()
            ),
            "https://env-site.example"
        );
        assert_eq!(resolve_website_url(None, ""), DEFAULT_WEBSITE_URL);
    }

    /// 存量配置里的旧默认更新地址必须自动迁移到新的 update 子域。
    #[test]
    fn legacy_default_update_url_migrates_to_update_subdomain() {
        for legacy in [
            "https://www.taromesh.com",
            "https://www.taromesh.com/",
            " https://WWW.taromesh.com ",
        ] {
            assert_eq!(
                resolve_update_base_url(None, legacy),
                DEFAULT_UPDATE_BASE_URL,
                "{legacy} 应迁移"
            );
        }
        // 自定义地址不受影响，环境变量仍最高优先。
        assert_eq!(
            resolve_update_base_url(None, "https://custom.example"),
            "https://custom.example"
        );
        assert_eq!(
            resolve_update_base_url(Some("https://env.example"), "https://www.taromesh.com"),
            "https://env.example"
        );
        // 显式环境变量即使写成旧地址也必须原样生效（只迁移配置文件里的旧默认值）。
        assert_eq!(
            resolve_update_base_url(Some("https://www.taromesh.com"), ""),
            "https://www.taromesh.com"
        );
    }
}
