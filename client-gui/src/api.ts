// 前端 API：同一套调用点适配两种运行环境。
import {
  confirmDialog,
  invokeTauri,
  isTauri,
  listenTauri,
} from "./platform";
import { t } from "./i18n";

import type {
  AccessControl,
  AccessService,
  AppConfig,
  BandwidthRate,
  TrafficPeerUsage,
  TrafficRule,
  TrafficUsage,
  BlacklistEntry,
  Branding,
  CustomServer,
  DaemonStatus,
  HttpConfig,
  IpcCommand,
  IpcEvent,
  MembershipInfo,
  MeshPeer,
  PassiveService,
  PublishService,
  RdpConnectResult,
  RdpFileConfig,
  RdpFileResponse,
  RdpRecent,
  AuditLogPage,
  RdpStatus,
  ServerAddressDetection,
  ServerEntry,
  ServerNodeConfig,
  ServerPortCheck,
  ServedPublish,
  ServiceStatus,
  TransferStartArgs,
  TransferView,
  TurnConfig,
  UserPeer,
  WhitelistEntry,
  WireGuardStatus,
} from "./types";
import type {
  AuthStatus,
  RouterDhcpHost,
  RouterForward,
  RouterLanConfig,
  RouterPackage,
  RouterRoute,
  RouterIfaceOption,
  RouterScanResult,
  RouterSettings,
  TerminalResult,
  RouterStatus,
  RouterWanConfig,
  RouterWifiIface,
} from "./types";

/** Web 版：与前端同源，守护进程在根路径提供 `/api/*`。 */
const API = "/api";

function webOnlyError(feature: string): Error {
  return new Error(t("The OpenWrt Web edition does not provide {feature}", { feature }));
}

/** 守护进程是否已连上。 */
export async function isConnected(): Promise<boolean> {
  if (isTauri()) {
    return invokeTauri<boolean>("ipc_connected");
  }
  return fetch(`${API}/connected`)
    .then((response) => response.ok)
    .catch(() => false);
}

/** Web 管理界面所在构建的能力位（前端据此隐藏不可用的导航）。 */
export interface Capabilities {
  web: boolean;
  router: boolean;
  rdp: boolean;
  server: boolean;
}

/** 读取 Web 管理界面能力位；旧版本后端没有该接口时按最小能力处理。 */
export async function capabilities(): Promise<Capabilities> {
  const response = await fetch(`${API}/capabilities`);
  if (!response.ok) {
    throw new Error(t("Failed to read capability info ({status})", { status: response.status }));
  }
  return (await response.json()) as Capabilities;
}

/**
 * 等守护进程连上（最多 `timeoutMs`）。
 *
 * IPC 客户端会把"还没连上"时的命令排队，直到超时才报错——用户看到的就是
 * "点了没反应"。这里先给一个很短的宽限，还没连上就立刻给出可操作的原因。
 */
async function waitForConnection(timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    try {
      if (await isConnected()) return true;
    } catch {
      /* 后端还没就绪：继续等 */
    }
    if (Date.now() >= deadline) return false;
    await new Promise((resolve) => window.setTimeout(resolve, 200));
  }
}

/** 调一条 IPC 命令：失败时抛出带中文原因的异常（前端直接显示）。 */
export async function call<T = unknown>(command: IpcCommand): Promise<T> {
  if (!(await waitForConnection(2000))) {
    throw new Error(t("Backend service is not connected; install and start it on the Home page first"));
  }
  if (isTauri()) {
    const raw = await invokeTauri<string>("ipc_call", {
      command: JSON.stringify(command),
    });
    return JSON.parse(raw) as T;
  }
  const response = await fetch(`${API}/call`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(command),
  });
  if (!response.ok) {
    throw new Error((await response.text()) || t("Request failed ({status})", { status: response.status }));
  }
  return (await response.json()) as T;
}

/** 订阅守护进程推来的异步事件。返回取消订阅函数（UnlistenFn 同形）。 */
export function onIpcEvent(handler: (event: IpcEvent) => void): Promise<() => void> {
  if (isTauri()) {
    return listenTauri<IpcEvent>("ipc-event", handler);
  }
  const proto = window.location.protocol === "https:" ? "wss" : "ws";
  const url = `${proto}://${window.location.host}/ws/events`;
  let closed = false;
  let socket: WebSocket | null = null;
  let retry: number | undefined;
  const connect = () => {
    socket = new WebSocket(url);
    socket.onmessage = (message) => {
      try {
        handler(JSON.parse(message.data as string) as IpcEvent);
      } catch {
        /* 忽略无法解析的事件 */
      }
    };
    socket.onclose = () => {
      if (closed) return;
      retry = window.setTimeout(connect, 2000);
    };
  };
  connect();
  return Promise.resolve(() => {
    closed = true;
    if (retry !== undefined) window.clearTimeout(retry);
    socket?.close();
  });
}

/** 测试控制面（Signal + Web Server）连通性；失败抛错。 */
export function probeServer(): Promise<{ ok: boolean; latency_ms: number }> {
  return call({ cmd: "probe_server" });
}

/** 把品牌 logo 设成窗口/任务栏图标（桌面版）；Web 版由静态资源决定。 */
export async function applyBrandingLogo(logoBase64: string): Promise<void> {
  if (isTauri()) {
    return invokeTauri<void>("apply_branding_logo", { data: logoBase64 });
  }
}

/** 后台服务状态。 */
export async function serviceStatus(): Promise<ServiceStatus> {
  if (isTauri()) {
    const raw = await invokeTauri<string>("service_status");
    return JSON.parse(raw) as ServiceStatus;
  }
  // OpenWrt 由 procd 托管，恒为运行中。
  return {
    success: true,
    state: "running",
    running: true,
    installed: true,
    platform: "procd",
    last_error: null,
  };
}

/** 安装并启动后台服务（桌面版会弹系统授权对话框）；Web 版无需安装。 */
export async function installService(
  force = false,
): Promise<{ success: boolean; message: string }> {
  if (isTauri()) {
    return invokeTauri<{ success: boolean; message: string }>("install_service", { force });
  }
  return { success: true, message: t("OpenWrt is managed by procd; the taromesh service starts with the system") };
}

/** 读取配置文件（`config.ini`）。 */
export async function appConfig(): Promise<AppConfig> {
  if (isTauri()) {
    const raw = await invokeTauri<string>("app_config");
    return JSON.parse(raw) as AppConfig;
  }
  const response = await fetch(`${API}/config`);
  if (!response.ok) {
    throw new Error((await response.text()) || t("Failed to read configuration ({status})", { status: response.status }));
  }
  return (await response.json()) as AppConfig;
}

/** Web 版：把一段扁平配置写回 config.ini。 */
async function postConfig(patch: unknown): Promise<void> {
  const response = await fetch(`${API}/config`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(patch),
  });
  if (!response.ok) {
    throw new Error((await response.text()) || t("Save failed ({status})", { status: response.status }));
  }
}

/** 把用户 Token 写进配置文件（`[Service] user_token`）。 */
export async function saveUserToken(token: string): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_user_token", { token });
  }
  await postConfig({ user_token: token });
  return token;
}

/**
 * 把二级私有化控制面地址写进配置文件（`[Service] control_server_url`）。
 *
 * 空字符串 = 官方 SaaS；非空 = 独立部署，客户端不再与官方节点互联。
 */
export async function saveControlServer(url: string): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_control_server", { url });
  }
  await postConfig({ control_server_url: url });
  return url;
}

/** 把自定义中继列表写进配置文件（`[Service] relay_servers`）。 */
export async function saveRelayServers(relayServers: string): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_relay_servers", { relayServers });
  }
  await postConfig({ relay_servers: relayServers });
  return relayServers;
}

/** 保存核心功能模块的启用开关（组网 / 远程桌面 / 内网穿透）。 */
export async function saveFeatureSwitches(input: {
  wireguardEnabled: boolean;
  rdpEnabled: boolean;
  publishEnabled: boolean;
  trafficEnabled?: boolean | null;
}): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_feature_switches", input);
  }
  // OpenWrt 不提供远程桌面：只写组网与内网穿透开关。
  await postConfig({
    wireguard: { enabled: input.wireguardEnabled },
    publish: { enabled: input.publishEnabled },
    ...(input.trafficEnabled == null
      ? {}
      : { traffic: { enabled: input.trafficEnabled } }),
  });
  return "ok";
}

/** 保存 `[Rdp]` 段。 */
export async function saveRdpConfig(rdp: RdpFileConfig): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_rdp_config", { rdp: JSON.stringify(rdp) });
  }
  return "ok"; // OpenWrt 无远程桌面
}

/** 保存 clientd 的 `[Http]` / `[Turn]` 段。 */
export async function saveHttpTurnConfig(
  http: HttpConfig,
  turn: TurnConfig,
  serverDomain?: string,
): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_http_turn_config", {
      http: JSON.stringify(http),
      turn: JSON.stringify(turn),
      serverDomain,
    });
  }
  // Web 版（OpenWrt 内嵌 / 独立 client-web）：写回 config.ini 的
  await postConfig({
    http,
    turn,
    ...(serverDomain ? { server: { domain: serverDomain } } : {}),
  });
  return "ok";
}

/** 保存客户端 `[Server]` 段（对外地址 / 域名 / 入口端口范围）。 */
export async function saveServerConfig(server: ServerNodeConfig): Promise<string> {
  if (isTauri()) {
    return invokeTauri<string>("save_server_config", { server: JSON.stringify(server) });
  }
  await postConfig({ server });
  return "ok";
}

export const api = {
  status: () => call<DaemonStatus>({ cmd: "status" }),
  /** 探测本机对外 IPv4/IPv6（服务器节点“自动检测”按钮）。 */
  detectServerAddress: () =>
    call<ServerAddressDetection>({ cmd: "detect_server_address" }),
  /** 检测对外端口（端口范围、本地占用、控制面回探）。 */
  checkServerPorts: () => call<ServerPortCheck>({ cmd: "check_server_ports" }),
  probeServer: () => call<{ ok: boolean; latency_ms: number }>({ cmd: "probe_server" }),
  branding: () => call<{ branding: Branding }>({ cmd: "branding" }),
  passiveServices: () =>
    call<{ services: PassiveService[] }>({ cmd: "list_passive_services" }),
  publishServices: () =>
    call<{ services: PublishService[] }>({ cmd: "list_publish_services" }),
  addPublishService: (input: {
    name: string;
    proto: string;
    localaddr: string;
    localport: number;
    remotepeerid: string;
    remoteport: number;
    domains?: string[];
  }) => call<{ id: string }>({ cmd: "add_publish_service", ...input }),
  updatePublishService: (input: {
    id: string;
    name: string;
    proto: string;
    localaddr: string;
    localport: number;
    remotepeerid: string;
    remoteport: number;
    domains?: string[];
  }) => call<{ id: string }>({ cmd: "update_publish_service", ...input }),
  deletePublishService: (id: string) =>
    call<{ id: string; deleted: boolean }>({ cmd: "delete_publish_service", id }),
  setPublishServiceEnabled: (id: string, enabled: boolean) =>
    call<{ id: string; enabled: boolean; state: string }>({
      cmd: "set_publish_service_enabled",
      id,
      enabled,
    }),
  accessServices: () =>
    call<{ services: AccessService[] }>({ cmd: "list_access_services" }),
  blacklist: () => call<{ entries: BlacklistEntry[] }>({ cmd: "list_blacklist" }),
  addBlacklist: (peer_id: string, reason: string) =>
    call<{ peer_id: string }>({ cmd: "add_blacklist", peer_id, reason }),
  removeBlacklist: (peer_id: string) =>
    call<{ peer_id: string; removed: boolean }>({ cmd: "remove_blacklist", peer_id }),
  disconnectPeer: (peer_id: string) =>
    call<{ peer_id: string; disconnected: boolean }>({ cmd: "disconnect_peer", peer_id }),
  accessControl: () => call<AccessControl>({ cmd: "get_access_control" }),
  setAccessControl: (blacklist_enabled: boolean, whitelist_enabled: boolean) =>
    call<AccessControl>({
      cmd: "set_access_control",
      blacklist_enabled,
      whitelist_enabled,
    }),
  whitelist: () => call<{ entries: WhitelistEntry[] }>({ cmd: "list_whitelist" }),
  addWhitelist: (peer_id: string, reason: string) =>
    call<{ peer_id: string }>({ cmd: "add_whitelist", peer_id, reason }),
  removeWhitelist: (peer_id: string) =>
    call<{ peer_id: string; removed: boolean }>({ cmd: "remove_whitelist", peer_id }),
  wireguardStatus: () =>
    call<{
      wireguard: WireGuardStatus;
      peer_id?: string;
      public_ip?: string;
      account?: string | null;
    }>({ cmd: "wire_guard_status" }),
  joinMesh: (service_id: string, password: string, name: string) =>
    call<{ joined: boolean; already: boolean; id: number }>({
      cmd: "join_mesh",
      service_id,
      password,
      name,
    }),
  leaveMesh: (service_id: string) =>
    call<{ paused: boolean; id?: number }>({ cmd: "leave_mesh", service_id }),
  forgetMesh: (service_id: string) =>
    call<{ removed: boolean; id?: number }>({ cmd: "forget_mesh", service_id }),
  renameAccessService: (id: number, name: string) =>
    call<{ renamed: boolean; id: number; name: string }>({
      cmd: "rename_access_service",
      id,
      name,
    }),
  meshPeers: () => call<{ peers: MeshPeer[] }>({ cmd: "list_mesh_peers" }),
  setMeshAllowIps: (peer_id: string, allowips: string[]) =>
    call<{ peer_id: string; role: string; allowips: string[]; applied: boolean }>({
      cmd: "set_mesh_allow_ips",
      peer_id,
      allowips,
    }),
  bandwidthRates: () => call<{ services: BandwidthRate[] }>({ cmd: "bandwidth_rates" }),
  trafficRules: () =>
    call<{ rules: TrafficRule[]; revision: number; enabled: boolean }>({
      cmd: "list_traffic_rules",
    }),
  replaceTrafficRules: (rules: TrafficRule[], expectedRevision?: number) =>
    call<{ rules: TrafficRule[]; revision: number }>({
      cmd: "replace_traffic_rules",
      rules,
      ...(expectedRevision === undefined ? {} : { expected_revision: expectedRevision }),
    }),
  trafficUsage: () =>
    call<{ usage: TrafficUsage[]; peers: TrafficPeerUsage[] }>({ cmd: "traffic_usage" }),
  trafficVipPeers: () => call<{ peers: string[] }>({ cmd: "list_traffic_vip_peers" }),
  updateWireguardPassword: (password: string) =>
    call<{ password: string }>({ cmd: "update_wire_guard_password", password }),
  setWireguardPushRoutes: (routes: string[]) =>
    call<{ routes: string[]; warnings: string[] }>({
      cmd: "set_wire_guard_push_routes",
      routes,
    }),
  auditLogs: (params: {
    from?: number;
    to?: number;
    actor_id?: string;
    event_category?: string;
    page?: number;
    page_size?: number;
  }) => call<AuditLogPage>({ cmd: "list_audit_logs", ...params }),
  rdpStatus: () => call<RdpStatus>({ cmd: "rdp_status" }),
  rdpConnect: (service_id: string, password: string, name: string) =>
    call<RdpConnectResult>({ cmd: "rdp_connect", service_id, password, name }),
  rdpDisconnect: (session_id: string) =>
    call<{ disconnected: boolean; session_id: string }>({
      cmd: "rdp_disconnect",
      session_id,
    }),
  rdpUpdatePassword: (password: string) =>
    call<{ password: string }>({ cmd: "rdp_update_password", password }),
  rdpSetProfile: (max_width: number, quality: number, fps: number) =>
    call<{ applied: boolean }>({ cmd: "rdp_set_profile", max_width, quality, fps }),
  rdpRecent: () => call<{ items: RdpRecent[] }>({ cmd: "rdp_recent" }),
  rdpForgetRecent: (service_id: string) =>
    call<{ removed: boolean }>({ cmd: "rdp_forget_recent", service_id }),
  renameRdpRecent: (service_id: string, name: string) =>
    call<{ renamed: boolean; service_id: string; name: string }>({
      cmd: "rename_rdp_recent",
      service_id,
      name,
    }),
  bindUser: (token: string) => call<{ account: string }>({ cmd: "bind_user", token }),
  loginUser: (account: string, password: string) =>
    call<{ account: string; token: string; role?: string; message?: string }>({
      cmd: "login_user",
      account,
      password,
    }),
  forgotPassword: (email: string) =>
    call<{ success: boolean; message: string; debug_code?: string }>({
      cmd: "forgot_password",
      email,
    }),
  resetPassword: (email: string, code: string, password: string) =>
    call<{ success: boolean; message: string }>({
      cmd: "reset_password",
      email,
      code,
      password,
    }),
  updateUserEmail: (email: string) =>
    call<{ success: boolean; message: string; email: string }>({
      cmd: "update_user_email",
      email,
    }),
  currentUser: () => call<MembershipInfo>({ cmd: "current_user" }),
  userNodes: (token: string) =>
    call<{ account: string; peers: UserPeer[] }>({ cmd: "list_user_nodes", token }),
  servers: () => call<{ servers: ServerEntry[] }>({ cmd: "list_servers" }),
  servedPublishes: () => call<{ services: ServedPublish[] }>({ cmd: "list_served_publishes" }),
  updateServedPublish: (input: {
    peer_id: string;
    service_id: string;
    remote_port?: number;
    cname?: string;
  }) => call<{ peer_id: string; service_id: string; remote_port: number; cname: string }>({
    cmd: "update_served_publish",
    ...input,
  }),
  customServers: () => call<{ servers: CustomServer[] }>({ cmd: "list_custom_servers" }),
  addCustomServer: (peer_id: string, label: string) =>
    call<{ peer_id: string }>({ cmd: "add_custom_server", peer_id, label }),
  removeCustomServer: (peer_id: string) =>
    call<{ peer_id: string; removed: boolean }>({ cmd: "remove_custom_server", peer_id }),
  measureLatency: (peer_id: string) =>
    call<{ peer_id: string; latency_ms: number }>({ cmd: "measure_latency", peer_id }),
  setSpeedFeedback: (enabled: boolean) =>
    call<{ enabled: boolean }>({ cmd: "set_speed_feedback", enabled }),
  registerUser: (account: string, password: string, email = "", phone = "") =>
    call<{ account: string; token: string }>({
      cmd: "register_user",
      account,
      password,
      email,
      phone,
    }),
  /** 重启后台服务。 */
  restartDaemon: async (): Promise<{ restarting: boolean; via: "tray" | "daemon" }> => {
    if (isTauri()) {
      const raw = await invokeTauri<string>("restart_daemon");
      return JSON.parse(raw) as { restarting: boolean; via: "tray" | "daemon" };
    }
    await call<unknown>({ cmd: "restart" });
    return { restarting: true, via: "daemon" };
  },
  saveUserToken: (token: string) => saveUserToken(token),
};

/**
 * 让被「退出」隐藏的托盘图标重新出现。
 *
 * 托盘进程常驻（只是图标隐藏），GUI 每次打开都发一次；托盘未运行返回
 * `false`，不作为错误处理。
 */
export async function showTray(): Promise<boolean> {
  if (!isTauri()) return false;
  try {
    return await invokeTauri<boolean>("show_tray");
  } catch {
    return false;
  }
}

/**
 * 让常驻托盘直接启动/重启后台服务（托盘已是管理员权限，不会弹 UAC）。
 *
 * 用于「托盘退出 → 服务已停」后再次打开 GUI：自动把服务拉起来，而不是
 * 再弹一次“安装服务”的系统授权对话框。托盘未运行或启动失败返回 `false`，
 * 调用方再回退到安装流程。
 */
export async function startServiceViaTray(): Promise<boolean> {
  if (!isTauri()) return false;
  try {
    return await invokeTauri<boolean>("start_service_via_tray");
  } catch {
    return false;
  }
}

// —— 桌面专属能力（远程桌面 / 文件传输 / 多窗口）——

/** 打开独立的远程桌面 / 文件传输窗口（桌面版）；Web 版不支持。 */
export async function openRdpWindow(
  kind: "rdp" | "files",
  id: string,
  title: string,
): Promise<void> {
  if (!isTauri()) throw webOnlyError(t("Remote Desktop"));
  await invokeTauri("open_rdp_window", { kind, id, title });
}

/** 关闭当前窗口（桌面版）；Web 版关闭标签页。 */
export async function closeWindow(label: string): Promise<void> {
  if (!isTauri()) {
    window.close();
    return;
  }
  await invokeTauri("close_window", { label });
}

/** 本地 rdp-shared 根目录（桌面版）。 */
export async function rdpLocalRoot(): Promise<string> {
  if (!isTauri()) throw webOnlyError(t("local file access"));
  return invokeTauri<string>("rdp_local_root_path");
}

/** 本地沙箱文件 RPC（桌面版）。 */
export async function rdpLocalFile(request: unknown): Promise<RdpFileResponse> {
  if (!isTauri()) throw webOnlyError(t("local file access"));
  const raw = await invokeTauri<string>("rdp_local_file", {
    request: JSON.stringify(request),
  });
  return JSON.parse(raw) as RdpFileResponse;
}

/** 本地剪贴板文件/文件夹列表（桌面版）。 */
export async function rdpClipboardFiles(): Promise<string[]> {
  if (!isTauri()) return [];
  return invokeTauri<string[]>("rdp_clipboard_files");
}

/** 把本地剪贴板替换为文件/文件夹列表（桌面版）。 */
export async function rdpSetClipboardFiles(paths: string[]): Promise<void> {
  if (!isTauri()) return;
  await invokeTauri("rdp_clipboard_set_files", { paths });
}

/** 开始一次文件传输（桌面版）。 */
export async function transferStart(args: TransferStartArgs): Promise<number> {
  if (!isTauri()) throw webOnlyError(t("file transfer"));
  return invokeTauri<number>("rdp_transfer_start", { args });
}

/** 取消传输任务（桌面版）。 */
export async function transferCancel(id: number): Promise<boolean> {
  if (!isTauri()) return false;
  return invokeTauri<boolean>("rdp_transfer_cancel", { id });
}

/** 当前传输任务快照（桌面版）。 */
export async function transferList(): Promise<TransferView[]> {
  if (!isTauri()) return [];
  return invokeTauri<TransferView[]>("rdp_transfer_list");
}

/** 清除已结束任务（桌面版）。 */
export async function transferClearFinished(): Promise<void> {
  if (!isTauri()) return;
  await invokeTauri("rdp_transfer_clear_finished");
}

/** 订阅传输进度（桌面版）；Web 版返回空取消函数。 */
export async function onTransfer(
  handler: (view: TransferView) => void,
): Promise<() => void> {
  if (!isTauri()) return () => {};
  return listenTauri<TransferView>("rdp-transfer", handler);
}

/** 远端剪贴板文件临时目录（桌面版）。 */
export async function rdpClipboardTempDir(stamp: string): Promise<string> {
  if (!isTauri()) throw webOnlyError(t("clipboard files"));
  return invokeTauri<string>("rdp_clipboard_temp_dir", { stamp });
}

/** 当前窗口的路由（桌面多窗口）；Web 版恒为主窗口。 */
export async function windowRoute(): Promise<{ kind: string; id: string }> {
  if (!isTauri()) return { kind: "main", id: "" };
  const raw = await invokeTauri<string>("window_route");
  return JSON.parse(raw) as { kind: string; id: string };
}

export { confirmDialog };

// —— OpenWrt 管理界面：登录验证 ——

async function getJson<T>(path: string): Promise<T> {
  const response = await fetch(path, { credentials: "same-origin" });
  if (!response.ok) {
    throw new Error((await response.text()) || t("Request failed ({status})", { status: response.status }));
  }
  return (await response.json()) as T;
}

async function postJson<T>(path: string, body: unknown): Promise<T> {
  const response = await fetch(path, {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    throw new Error((await response.text()) || t("Request failed ({status})", { status: response.status }));
  }
  return (await response.json()) as T;
}

export const authApi = {
  status: () => getJson<AuthStatus>("/api/auth/status"),
  setup: (username: string, password: string) =>
    postJson<{ username: string; recovery_code: string }>("/api/auth/setup", {
      username,
      password,
    }),
  login: (username: string, password: string) =>
    postJson<{ username: string }>("/api/auth/login", { username, password }),
  logout: () => postJson<{ ok: boolean }>("/api/auth/logout", {}),
  reset: (username: string, recovery_code: string, password: string) =>
    postJson<{ username: string; recovery_code: string }>("/api/auth/reset", {
      username,
      recovery_code,
      password,
    }),
  setEnabled: (enabled: boolean) =>
    postJson<{ enabled: boolean }>("/api/auth/enabled", { enabled }),
};

// —— OpenWrt 管理界面：路由功能 ——

export const routerApi = {
  status: () => getJson<RouterStatus>("/api/router/status"),
  wan: () => getJson<RouterWanConfig>("/api/router/wan"),
  saveWan: (body: {
    proto: string;
    ipaddr?: string;
    netmask?: string;
    gateway?: string;
    dns?: string;
    username?: string;
    password?: string;
  }) => postJson<{ ok: boolean }>("/api/router/wan", body),
  lan: () => getJson<RouterLanConfig>("/api/router/lan"),
  saveLan: (body: {
    mode: "router" | "switch";
    ipaddr?: string;
    netmask?: string;
    gateway?: string;
    dns?: string;
    dhcp_enabled?: boolean;
    dhcp_start?: string;
    dhcp_limit?: string;
  }) => postJson<{ ok: boolean }>("/api/router/lan", body),
  wifi: () => getJson<{ interfaces: RouterWifiIface[] }>("/api/router/wifi"),
  saveWifi: (body: {
    mode: "ap" | "sta";
    band: string;
    ssid: string;
    encryption: string;
    password: string;
    enabled: boolean;
  }) => postJson<{ ok: boolean }>("/api/router/wifi", body),
  scanWifi: (band?: string) =>
    getJson<{ results: RouterScanResult[]; limited?: boolean; device?: string }>(
      `/api/router/wifi/scan${band ? `?band=${encodeURIComponent(band)}` : ""}`,
    ),
  interfaces: () =>
    getJson<{ interfaces: RouterIfaceOption[] }>("/api/router/interfaces"),
  exec: (command: string, cwd?: string) =>
    postJson<TerminalResult>("/api/router/exec", { command, cwd }),
  routes: () => getJson<{ routes: RouterRoute[] }>("/api/router/routes"),
  addRoute: (body: {
    interface: string;
    target: string;
    netmask: string;
    gateway: string;
    metric?: string;
  }) => postJson<{ ok: boolean }>("/api/router/routes", body),
  deleteRoute: (section: string) =>
    postJson<{ ok: boolean }>("/api/router/routes/delete", { section }),
  forwards: () => getJson<{ forwards: RouterForward[] }>("/api/router/forwards"),
  addForward: (body: {
    name: string;
    dest_ip: string;
    dest_port: number;
    src_dport: number;
    proto: string;
  }) => postJson<{ ok: boolean }>("/api/router/forwards", body),
  deleteForward: (section: string) =>
    postJson<{ ok: boolean }>("/api/router/forwards/delete", { section }),
  dhcpHosts: () => getJson<{ hosts: RouterDhcpHost[] }>("/api/router/dhcp-hosts"),
  addDhcpHost: (body: { name: string; ip: string; mac: string }) =>
    postJson<{ ok: boolean }>("/api/router/dhcp-hosts", body),
  deleteDhcpHost: (section: string) =>
    postJson<{ ok: boolean }>("/api/router/dhcp-hosts/delete", { section }),
  diag: (body: { kind: string; target: string; count?: number }) =>
    postJson<{ output: string }>("/api/router/diag", body),
  packages: () =>
    getJson<{ packages: RouterPackage[]; count: number }>("/api/router/packages"),
  changePackage: (action: "install" | "remove", name: string) =>
    postJson<{ ok: boolean; output?: string }>("/api/router/packages", {
      action,
      name,
    }),
  settings: () => getJson<RouterSettings>("/api/router/settings"),
  saveSettings: (body: { listen?: string; auth_enabled?: boolean }) =>
    postJson<{ saved: boolean; restart_required: boolean }>(
      "/api/router/settings",
      body,
    ),
};
