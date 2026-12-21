// IPC 协议在前端的镜像（与 crates/ipc 的 serde 定义一一对应）。

export type IpcCommand =
  | { cmd: "hello"; version: number }
  | { cmd: "status" }
  | { cmd: "probe_server" }
  | { cmd: "branding" }
  | { cmd: "list_passive_services" }
  | { cmd: "list_publish_services" }
  | {
      cmd: "add_publish_service";
      name: string;
      proto: string;
      localaddr: string;
      localport: number;
      remotepeerid: string;
      remoteport: number;
      /** 自定义域名（仅 HTTP/HTTPS；留空 = 只用服务器泛域名）。 */
      domains?: string[];
    }
  | {
      cmd: "update_publish_service";
      id: string;
      name: string;
      proto: string;
      localaddr: string;
      localport: number;
      remotepeerid: string;
      remoteport: number;
      /** 自定义域名（仅 HTTP/HTTPS）。 */
      domains?: string[];
    }
  | { cmd: "delete_publish_service"; id: string }
  | { cmd: "set_publish_service_enabled"; id: string; enabled: boolean }
  | { cmd: "list_access_services" }
  | { cmd: "list_blacklist" }
  | { cmd: "add_blacklist"; peer_id: string; reason: string }
  | { cmd: "remove_blacklist"; peer_id: string }
  | { cmd: "disconnect_peer"; peer_id: string }
  | { cmd: "get_access_control" }
  | {
      cmd: "set_access_control";
      blacklist_enabled: boolean;
      whitelist_enabled: boolean;
    }
  | { cmd: "list_whitelist" }
  | { cmd: "add_whitelist"; peer_id: string; reason: string }
  | { cmd: "remove_whitelist"; peer_id: string }
  // wire_guard_status：与 Rust 枚举 `WireGuardStatus` 的 snake_case 输出一致。
  | { cmd: "wire_guard_status" }
  | { cmd: "join_mesh"; service_id: string; password: string; name: string }
  | { cmd: "leave_mesh"; service_id: string }
  | { cmd: "forget_mesh"; service_id: string }
  | { cmd: "rename_access_service"; id: number; name: string }
  | { cmd: "list_mesh_peers" }
  | { cmd: "set_mesh_allow_ips"; peer_id: string; allowips: string[] }
  | { cmd: "bandwidth_rates" }
  | { cmd: "list_traffic_rules" }
  | { cmd: "replace_traffic_rules"; rules: unknown[] }
  | { cmd: "traffic_usage" }
  | { cmd: "list_traffic_vip_peers" }
  | { cmd: "update_wire_guard_password"; password: string }
  | { cmd: "set_wire_guard_push_routes"; routes: string[] }
  | { cmd: "rdp_status" }
  | { cmd: "rdp_connect"; service_id: string; password: string; name: string }
  | { cmd: "rdp_disconnect"; session_id: string }
  | { cmd: "rdp_update_password"; password: string }
  | { cmd: "rdp_set_profile"; max_width: number; quality: number; fps: number }
  | { cmd: "rdp_recent" }
  | { cmd: "rdp_forget_recent"; service_id: string }
  | { cmd: "rename_rdp_recent"; service_id: string; name: string }
  | { cmd: "bind_user"; token: string }
  | { cmd: "login_user"; account: string; password: string }
  | { cmd: "forgot_password"; email: string }
  | { cmd: "reset_password"; email: string; code: string; password: string }
  | { cmd: "update_user_email"; email: string }
  | {
      cmd: "register_user";
      account: string;
      password: string;
      email: string;
      phone: string;
    }
  | { cmd: "restart" }
  | { cmd: "current_user" }
  | { cmd: "list_user_nodes"; token: string }
  | { cmd: "list_servers" }
  | { cmd: "list_served_publishes" }
  | {
      cmd: "update_served_publish";
      peer_id: string;
      service_id: string;
      remote_port?: number;
      cname?: string;
    }
  | {
      cmd: "list_audit_logs";
      from?: number;
      to?: number;
      actor_id?: string;
      event_category?: string;
      page?: number;
      page_size?: number;
    }
  | { cmd: "list_custom_servers" }
  | { cmd: "add_custom_server"; peer_id: string; label: string }
  | { cmd: "remove_custom_server"; peer_id: string }
  | { cmd: "measure_latency"; peer_id: string }
  | { cmd: "set_speed_feedback"; enabled: boolean }
  /** 探测本机对外 IPv4/IPv6（STUN + 本地全局地址），供服务器节点预填。 */
  | { cmd: "detect_server_address" }
  /** 检测服务器节点的对外端口：端口范围、本地占用、控制面回探。 */
  | { cmd: "check_server_ports" }
  | { cmd: "shutdown" };

// 与 crates/ipc/src/protocol.rs 的 IpcEvent 保持一一对应：
export type IpcEvent =
  | { event: "speed"; bytes_up_per_sec: number; bytes_down_per_sec: number };

export interface PassiveService {
  id: string;
  name: string;
  proto: string;
  localaddr: string;
  localport: number;
  password: string;
  is_published: boolean;
  state: string;
  is_wireguard: boolean;
  is_rdp?: boolean;
  /** `_wireguard`：推送给主动接入方的默认允许网段。 */
  push_routes?: string[];
}

/** 本端 `_rdp` 服务状态与会话列表。 */
/** 本地审计日志（最多保留 5 天）。 */
export interface AuditLog {
  id: number;
  timestamp: number;
  actor_id: string;
  actor_ip: string;
  event_category: string;
  action: string;
  target: string;
  status: string;
  details: unknown;
}

export interface AuditLogPage {
  items: AuditLog[];
  total: number;
  page: number;
  page_size: number;
}

export interface RdpStatus {
  enabled: boolean;
  service_id: string;
  password: string;
  local_port: number;
  published: boolean;
  state: string;
  gateway_port: number | null;
  /** 本端 [Rdp] shared_dir（文件传输窗口的本地根目录）。 */
  shared_dir?: string;
  sessions: RdpSessionView[];
}

export interface RdpRecent {
  service_id: string;
  /** 用户起的名称（默认 Rdp1、Rdp2…，可随时修改）。 */
  name: string;
  password: string;
  peer_id: string;
  last_seen: number;
}

export interface RdpSessionView {
  session_id: string;
  service_id: string;
  peer_id: string;
  access_id: number;
  width: number;
  height: number;
  codec: string;
  ws_url: string;
  direction: "active" | "passive";
  remote_ip: string;
  transport: string;
  up_bytes: number;
  down_bytes: number;
  connected_at: number;
  /** 本机回环入口：文件传输在它上面开独立连接。 */
  file_addr: string;
  file_password: string;
}

/** 文件传输请求（`rdp_transfer_start`）。 */
export interface TransferStartArgs {
  direction: "upload" | "download";
  /** 会话的回环入口 `127.0.0.1:port`（来自 RdpSessionView.file_addr）。 */
  addr: string;
  password: string;
  label: string;
  /** 上传：本机绝对路径；下载：远端共享目录内的相对路径。 */
  items: string[];
  /** 上传：远端目标目录（相对）；下载：本机目标目录（绝对）。 */
  dest: string;
  conflict?: "overwrite" | "rename";
}

/** 一个传输任务的快照（后端 `rdp-transfer` 事件）。 */
export interface TransferView {
  id: number;
  direction: "upload" | "download";
  label: string;
  state: "scanning" | "running" | "done" | "cancelled" | "error";
  files_total: number;
  files_done: number;
  bytes_total: number;
  bytes_done: number;
  current: string;
  speed_bps: number;
  error: string;
  started_ms: number;
  updated_ms: number;
  /** 传输完成后的顶层项目名（冲突改名后的最终名称）。 */
  names: string[];
}

/** `rdp_connect` 返回的本地 WebSocket 会话。 */
export interface RdpConnectResult {
  session_id: string;
  ws_url: string;
  /** 回环入口与服务密码：文件传输用它开独立连接。 */
  file_addr: string;
  file_password: string;
  service_id: string;
  peer_id?: string;
  access_id: number;
  width: number;
  height: number;
  codec: string;
  fps: number;
  codecs: string[];
  displays: RdpDisplay[];
  windows: RdpWindow[];
  cameras: RdpCamera[];
  whiteboard: RdpWhiteboardStroke[];
  whiteboard_visible: boolean;
  source: RdpCaptureSource;
  audio: boolean;
  audio_sample_rate: number;
  audio_channels: number;
}

export interface RdpWhiteboardPoint {
  x: number;
  y: number;
}

export interface RdpWhiteboardStroke {
  color: number;
  width: number;
  points: RdpWhiteboardPoint[];
}

export interface RdpCamera {
  index: number;
  name: string;
}

export interface RdpDisplay {
  index: number;
  name: string;
  width: number;
  height: number;
  primary: boolean;
}

export interface RdpWindow {
  id: number;
  title: string;
  width: number;
  height: number;
}

export type RdpCaptureSource =
  | { type: "display"; index: number }
  | { type: "window"; id: number }
  | { type: "camera"; index: number };

export interface RdpFileEntry {
  path: string;
  name: string;
  is_dir: boolean;
  size: number;
  modified: number;
}

export type RdpFileResponse =
  | { type: "listing"; path: string; entries: RdpFileEntry[] }
  | { type: "stat"; entry: RdpFileEntry }
  | { type: "chunk"; offset: number; data: string; eof: boolean }
  | { type: "ok"; message: string }
  | { type: "error"; message: string };

export interface PublishService {
  id: string;
  name: string;
  proto: string;
  localaddr: string;
  localport: number;
  remotepeerid: string;
  remoteport: number;
  state: string;
  /** 用户已停止（不再向对端发布）。 */
  disabled: boolean;
  /** 最近一次发布失败的原因（对端拒绝原文）；空 = 无错误。 */
  last_error: string;
  /** 最近更新时间（Unix 秒）。 */
  updated_at: number;
  /** HTTP/HTTPS 发布由 Server 分配的短 CNAME；其他协议为空。 */
  cname: string;
  /** 泛域名根（例如 abc.com）；其他协议为空。 */
  domain: string;
  /** HTTP/HTTPS 对外访问端口（0 = 默认 80/443，展示时省略）。 */
  web_port: number;
  /** 用户绑定的自定义域名（仅 HTTP/HTTPS）。 */
  custom_domains: string[];
}

export interface AccessService {
  id: number;
  /** 用户起的名称（默认 wireguard1、wireguard2…，可随时修改）。 */
  name: string;
  passive_service_id: string;
  local_port: number;
  state: string;
  peer_id: string;
  /** 本机保存的访问密码（重新加入时自动填入）。 */
  password?: string;
  /** 最近一次参与组网的时间（Unix 秒），历史列表按它倒序。 */
  updated_at: number;
}

/** 已参与组网的一条对端（主动加入 / 被加入两侧统一结构）。 */
export interface MeshPeer {
  peer_id: string;
  /** `active` = 本机主动加入；`passive` = 对端加入本机。 */
  role: string;
  /** 组网关系对应的 9 位服务 ID。 */
  service_id: string;
  virtual_ip: string;
  public_ip: string;
  /** `p2p` / `turn` / 空。 */
  transport: string;
  /** 允许通过该对端路由的网段（CIDR）。 */
  allowips: string[];
  live: boolean;
  /** 最近一轮逐对端速率（字节/秒，来自 WireGuard 计数）。 */
  up_per_sec: number;
  down_per_sec: number;
  /** 对应的访问记录 ID（被动方为 0）。 */
  access_id: number;
  password?: string;
  updated_at: number;
}

/** 某条服务最近一轮的实时速率（字节/秒）。 */
export interface BandwidthRate {
  kind: string;
  service_id: string;
  up: number;
  down: number;
}

export interface BlacklistEntry {
  peer_id: string;
  reason: string;
  created_at: string;
}

/** 准入策略：黑名单和白名单同一时间最多开启一个。 */
export interface AccessControl {
  blacklist_enabled: boolean;
  whitelist_enabled: boolean;
}

export interface WhitelistEntry {
  peer_id: string;
  reason: string;
  created_at: string;
}

/** 当前绑定身份（用于 VIP/Free/游客标识与倒计时）。 */
export interface MembershipInfo {
  account: string | null;
  /** `VIP` / `Free` / `System` / `Admin`；未知时缺省。 */
  role?: string;
  vip_level?: number;
  /** VIP 到期时间（Unix 秒）。 */
  vip_expires_at?: number | null;
  /** VIP 剩余天数（向上取整）；非 VIP 为空。 */
  vip_days_left?: number | null;
  settings_updated_at?: number;
}

export interface UserPeer {
  peer_id: string;
  online: boolean;
  node_type: string;
  remote_ip: string;
  /** 该节点注册的 `_wireguard` 组网服务 ID（空 = 未开启组网）。 */
  mesh_service_id?: string;
}

export interface ServerEntry {
  peer_id: string;
  online: boolean;
  addr4: string;
  addr6: string;
  domain: string;
  port_range_begin?: number;
  port_range_end?: number;
  account: string;
}

export interface CustomServer {
  peer_id: string;
  label: string;
  created_at: number;
}

/** 经本节点发布的远程服务（Server 节点视角）。 */
export interface ServedPublish {
  peer_id: string;
  service_id: string;
  name: string;
  proto: string;
  remote_port: number;
  first_seen: number;
  last_seen: number;
  /** HTTP/HTTPS 发布自动分配的短 CNAME；其他协议为空。 */
  cname: string;
  /** 泛域名根（例如 abc.com）。 */
  domain: string;
  /** 泛域名入口实际监听的 HTTP/HTTPS 端口。 */
  http_port: number | null;
  https_port: number | null;
  /** 该发布绑定的自定义域名。 */
  custom_domains: string[];
}

export interface WireGuardStatus {
  running: boolean;
  backend?: string;
  /** 系统实际使用的 TUN 接口名（macOS 由内核分配的 utunN）。 */
  iface?: string;
  virtual_ip?: string;
  listen_port?: number;
  public_key?: string;
  error?: string;
}

export interface DaemonStatus {
  peer_id: string;
  wireguard: WireGuardStatus;
  /** 服务端观察到的本端外网 IP；旧服务端可能为空。 */
  public_ip?: string;
  speed_feedback: boolean;
  account?: string | null;
  /** Server 模式（clientd）下的本机对外入口；普通节点为空。 */
  server?: {
    addr4: string;
    addr6: string;
    domain: string;
    port_range_begin?: number | null;
    port_range_end?: number | null;
  } | null;
}

/** 后台服务状态（守护进程被注册成系统服务后的状态）。 */
export interface ServiceStatus {
  success: boolean;
  /** `not-installed` / `stopped` / `starting` / `running` / `unknown`。 */
  state: string;
  running: boolean;
  installed: boolean;
  /** 平台机制名：Windows 服务 / systemd / launchd。 */
  platform: string;
  /** 守护进程上一次启动失败的结构化原因（如 user_token 无效）。 */
  last_error?: {
    kind?: string;
    message: string;
    at?: number;
  } | null;
}

/** 配置文件（`config.ini`）的内容——绿色包的真源。 */
export interface AppConfig {
  /** 内嵌网络扩展（App Extension）的 macOS 构建：不需要安装 launchd 服务。 */
  ne_mode: boolean;
  /** `normal`（普通节点）/ `server`（服务器节点）。 */
  mode: "normal" | "server";
  /** 本端注册用的 node_id。 */
  node_id: string;
  loglevel: string;
  /** 长列表每页条数（发布/组网等），默认 10。 */
  page_size: number;
  /** 信令服务器地址。 */
  signal: string;
  /** 自动更新入口（默认官方更新入口，由其转发到 web-server）。 */
  auto_update_url: string;
  /** 官方网站地址（左上角/关于页图标、下载客户端链接跳转用）。 */
  website_url: string;
  /** 二级私有化控制面地址；非空 = 独立部署（不显示会员/VIP 标识）。 */
  control_server_url: string;
  /** 绑定的用户 Token（服务器模式必填）。 */
  user_token: string;
  /** 自定义中继列表（`url|用户名|密码`，多条用 ; 分隔）。 */
  relay_servers: string;
  service_loglevel: string;
  database: string;
  bandwidth_interval: number;
  server: ServerNodeConfig;
  /** clientd：泛域名 HTTP/HTTPS 发布入口。 */
  http: HttpConfig;
  /** clientd：内嵌 TURN 中继。 */
  turn: TurnConfig;
  /** 组网 `[Wireguard]`。 */
  wireguard: WireguardConfig;
  /** 内网穿透（发布服务）`[Publish]`。 */
  publish: PublishConfig;
  /** 节点流量控制 `[Traffic]`：enabled 是生效值（显式配置优先，否则 server 模式默认开）。 */
  traffic: TrafficConfig;
  /** 内置远程桌面 `[Rdp]`。 */
  rdp: RdpFileConfig;
  /** 实例标识（按配置目录派生，多实例互不干扰）。 */
  instance: string;
  config_path: string;
  /** 配置文件是否存在。 */
  exists: boolean;
}

/** `[Server]` 段：服务器节点对外地址 / 域名 / 入口端口范围。 */
export interface ServerNodeConfig {
  ipv4: string;
  ipv6: string;
  domain: string;
  port_begin: number | null;
  port_end: number | null;
}

/** clientd 的 `[Http]` 段。 */
export interface HttpConfig {
  enabled: boolean;
  http_listen: string;
  https_listen: string;
  base_domain: string;
  /** `manual`（手动证书）/ `auto`（certmagic 自动申请 + 续期）。 */
  cert_mode: string;
  cert_file: string;
  key_file: string;
  turn_sni: string;
  /** cert_mode=auto：ACME 联系邮箱。 */
  acme_email: string;
  /** cert_mode=auto：额外申请的证书域名（逗号/空白分隔）。 */
  acme_extra_domains: string;
  /** cert_mode=auto：空 = Let's Encrypt 生产；staging = 测试；或完整 URL。 */
  acme_ca: string;
  /** cert_mode=auto：DNS-01 提供商（目前 dnspod）。 */
  dns_provider: string;
  dnspod_secret_id: string;
  dnspod_secret_key: string;
  /** certmagic 证书/账号存储目录。 */
  acme_cert_dir: string;
}

/** `detect_server_address` 的应答。 */
export interface ServerAddressDetection {
  ipv4: string;
  ipv6: string;
  /** 探测来源说明（例如 “STUN / 本地全局地址”）。 */
  source: string;
}

/** 单个端口的检测结果。 */
export interface ServerPortCheckEntry {
  port: number;
  proto: string;
  /** 控制面回探是否可达；无法回探时为 null。 */
  reachable: boolean | null;
  /** 本机绑定检查是否空闲（被本节点自己使用不算冲突）。 */
  local_free: boolean;
  /** 是否正被本节点（clientd / 已发布入口）使用。 */
  in_use_by_self: boolean;
  message: string;
}

/** `check_server_ports` 的应答。 */
export interface ServerPortCheck {
  /** 是否已配置 [Server] port_begin/port_end。 */
  port_range_configured: boolean;
  port_begin: number | null;
  port_end: number | null;
  entries: ServerPortCheckEntry[];
  /** 面向用户的总结提示。 */
  message: string;
}

/** 组网 `[Wireguard]` 段（GUI 只管理总开关；后端/MTU 仍由配置文件维护）。 */
export interface WireguardConfig {
  enabled: boolean;
  backend: string;
  mtu: number;
  iface: string;
}

/** 内网穿透（发布服务）`[Publish]` 段。 */
export interface PublishConfig {
  enabled: boolean;
  /** 是否在协议列表里露出 WS/WSS（默认 false，仅 TCP/UDP/HTTP/HTTPS）。 */
  show_advanced_protocols: boolean;
}

export interface TrafficConfig {
  enabled: boolean;
}

/** 内置 `_rdp` 服务的 `[Rdp]` 段。 */
export interface RdpFileConfig {
  enabled: boolean;
  password: string;
  port: number;
  shared_dir: string;
  fps: number;
  quality: number;
  max_width: number;
  codec: string;
  ffmpeg_path: string;
  ffmpeg_encoder: string;
  vaapi_device: string;
  audio_enabled: boolean;
  audio_device: string;
  /** 客户端渲染：禁用硬件加速（强制 JPEG / 软件画布）。 */
  disable_hardware_rendering: boolean;
  /** 画面偏好：clear（默认，清晰优先，低延迟走 JPEG）/ smooth（流畅优先，省带宽走 H.264）。 */
  video_mode: string;
}
export interface TurnConfig {
  enabled: boolean;
  udp_listen: string;
  tcp_listen: string;
  internal_tcp_listen: string;
  external_ip: string;
  realm: string;
  username: string;
  password: string;
  static_auth_secret: string;
  relay_port_begin: number;
  relay_port_end: number;
}

/**
 * 应用品牌信息（About 页面 / 动态程序图标）。
 *
 * 内置默认值（TaroMesh）在守护进程侧就位；绑定用户后由 Web Server 下发该
 * 部署的定制信息（名称、logo、邮箱、电话、自定义文案），用于商业化定制。
 * `logo_base64` 是 PNG 的 base64（空 = 用内置图标）。
 */
export interface Branding {
  name: string;
  email: string;
  phone: string;
  text: string;
  logo_base64: string;
}

// —— OpenWrt 管理界面登录验证 ——

export interface AuthStatus {
  enabled: boolean;
  /** 是否已完成首次设置（用户名 + 密码 + 恢复码）。 */
  initialized: boolean;
  /** 当前请求是否已登录。 */
  authenticated: boolean;
  username: string;
}

// —— OpenWrt「路由功能」——

export interface RouterMemory {
  total: number;
  free: number;
  available: number;
}

export interface RouterIface {
  up: boolean;
  proto: string;
  device: string;
  ip: string;
  /** uci 的掩码可能是前缀长度（24）也可能是点分（255.255.255.0）。 */
  netmask: string;
  gateway: string;
  dns: string[];
  uptime: number;
  mac: string;
}

export interface RouterWifiIface {
  radio: string;
  band: string;
  ifname: string;
  mode: string;
  ssid: string;
  encryption: string;
  up: boolean;
  disabled: boolean;
}

export interface RouterWanConfig {
  proto: string;
  ipaddr: string;
  netmask: string;
  gateway: string;
  dns: string;
  username: string;
  mac: string;
}

export interface RouterLanConfig {
  mode: "router" | "switch";
  ipaddr: string;
  netmask: string;
  gateway: string;
  dns: string;
  dhcp_enabled: boolean;
  dhcp_start: string;
  dhcp_limit: string;
  mac: string;
}

export interface RouterStatus {
  model: string;
  firmware: string;
  uptime_secs: number;
  memory: RouterMemory;
  load: number[];
  internet: boolean;
  wan: RouterIface;
  lan: RouterIface;
  wan_config: RouterWanConfig;
  lan_config: RouterLanConfig;
  wifi: RouterWifiIface[];
}

/** `network` 里定义过的接口（静态路由的下拉项）。 */
export interface RouterIfaceOption {
  name: string;
  proto: string;
  device: string;
  up: boolean;
  ip: string;
  netmask: string;
  gateway: string;
}

/** 终端执行结果。 */
export interface TerminalResult {
  output: string;
  cwd: string;
  code: number | null;
  truncated: boolean;
}

export interface RouterRoute {
  section: string;
  interface: string;
  target: string;
  netmask: string;
  gateway: string;
  metric: string;
}

export interface RouterForward {
  section: string;
  name: string;
  proto: string;
  src_dport: string;
  dest_ip: string;
  dest_port: string;
  src: string;
}

export interface RouterDhcpHost {
  section: string;
  name: string;
  ip: string;
  mac: string;
}

export interface RouterScanResult {
  ssid: string;
  signal: number;
  encryption: string;
}

export interface RouterPackage {
  name: string;
  version: string;
}

export interface RouterSettings {
  listen: string;
  auth_enabled: boolean;
  auth_initialized: boolean;
}

/** 节点流量规则，字段与 Rust `traffic_policy::Rule` 的 JSON 一致。 */
export interface TrafficRule {
  id: string;
  enabled?: boolean;
  selector?: {
    peers?: string[];
    services?: string[];
    domains?: Array<{ exact: string } | { subdomain_of: string }>;
    destination_ips?: string[];
    vip?: boolean | null;
  };
  direction?: "upload" | "download" | "both";
  base_rate_kbps?: number | null;
  daily_quota?: {
    bytes: number;
    exceeded: { throttle: { kbps: number } } | "block_new_flows";
  } | null;
}

export interface TrafficUsage {
  rule_id: string;
  peer_id: string;
  day: number;
  used_bytes: number;
  limit_bytes: number;
}

export interface TrafficPeerUsage {
  peer_id: string;
  day: number;
  total_bytes: number;
  average_bytes_per_sec: number;
}
