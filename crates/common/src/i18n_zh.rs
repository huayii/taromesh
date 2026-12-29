//! 英文 msgid → 中文文案。

/// 查中文翻译；没有对应条目返回 `None`（调用方回退英文）。
pub(crate) fn lookup(message: &str) -> Option<&'static str> {
    let translated = match message {
        // 客户端 CLI
        "Usage:\n  client --node-id <ID> [--user_token <TOKEN>]\n  client --server --user-token <TOKEN> [--server-addr4 <IPv4>]\n            [--server-addr6 <IPv6>] [--server-domain <DOMAIN>]\n            [--server-port-range <port_begin> <port_end>]\n  Service configuration (listen/publish ports, protocol) comes from the\n  SQLite database (default taromesh-<ID>.db, override with TAROMESH_DB);\n  the CLI takes no port arguments.\n  Bind a user: --user_token <TOKEN> (or TAROMESH_TOKEN environment variable)\n  Server mode: --server requires --user-token; when the address is left\n  empty it is filled in by the server from the registration connection." => {
            "用法:\n  client --node-id <ID> [--user_token <TOKEN>]\n  client --server --user-token <TOKEN> [--server-addr4 <IPv4>]\n            [--server-addr6 <IPv6>] [--server-domain <DOMAIN>]\n            [--server-port-range <port_begin> <port_end>]\n  服务配置（监听/发布端口、协议）全部来自 SQLite 数据库\n  （默认 taromesh-<ID>.db，可用 TAROMESH_DB 覆盖），CLI 不带端口参数。\n  绑定用户: --user_token <TOKEN>（或 TAROMESH_TOKEN 环境变量）\n  Server 模式: --server 必须同时给 --user-token；地址留空时由服务端\n              按注册连接的来源地址回填。"
        }
        "Unknown argument: {arg} (put port configuration in the database: passive_services / publish_services tables)" => {
            "未知参数: {arg}（端口配置请写入数据库的 passive_services / publish_services 表）"
        }
        "{name} can only be used together with --server (not in Server mode)" => {
            "{name} 只能与 --server 一起使用（当前不是 Server 模式）"
        }
        "Missing value for --node-id" => "缺少 --node-id 的值",
        "Missing value for --user_token" => "缺少 --user_token 的值",
        "Missing value for --server-addr4" => "缺少 --server-addr4 的值",
        "Missing value for --server-addr6" => "缺少 --server-addr6 的值",
        "Missing value for --server-domain" => "缺少 --server-domain 的值",
        "Missing value for --home" => "缺少 --home 的值",
        "Missing value for --config" => "缺少 --config 的值",
        "--home cannot be empty" => "--home 不能为空",
        "--config cannot be empty" => "--config 不能为空",
        "--server-port-range needs two values: <port_begin> <port_end>" => {
            "--server-port-range 需要两个值：<port_begin> <port_end>"
        }
        "Missing start port for --server-port-range" => "缺少 --server-port-range 的起始端口",
        "Missing end port for --server-port-range" => "缺少 --server-port-range 的结束端口",
        "Invalid IPv4 address for --server-addr4: {addr}" => {
            "--server-addr4 不是合法的 IPv4 地址: {addr}"
        }
        "Invalid IPv6 address for --server-addr6: {addr}" => {
            "--server-addr6 不是合法的 IPv6 地址: {addr}"
        }
        "Invalid start port for --server-port-range: {port}" => {
            "--server-port-range 的起始端口不合法: {port}"
        }
        "Invalid end port for --server-port-range: {port}" => {
            "--server-port-range 的结束端口不合法: {port}"
        }
        "--server-port-range ports must be between 1 and 65535" => {
            "--server-port-range 的端口必须在 1..=65535 之间"
        }
        "The start port of --server-port-range must not exceed the end port: {begin} > {end}" => {
            "--server-port-range 的起始端口不能大于结束端口: {begin} > {end}"
        }

        // 启动失败/友好错误
        "The node registration was rejected: {reason}. Check the node ID and binding credential, or sign in again. {contact}" => {
            "节点注册被拒绝：{reason}。请检查节点 ID 与绑定凭据是否正确，或重新登录。{contact}"
        }
        "The network is temporarily unavailable; retrying automatically ({reason}). Please wait; if it does not recover, check your network connection. {contact}" => {
            "网络暂时不可用，正在自动重试（{reason}）。请稍候；若长时间未恢复，请检查网络连接。{contact}"
        }
        "The connection is not registered yet, so the control plane is temporarily unreachable. Restart the client to register again; if this persists, check the node ID and binding credential. {contact}" => {
            "连接尚未完成注册，暂时无法访问控制面。请重启客户端重新注册；若持续出现，请检查节点 ID 与绑定凭据。{contact}"
        }
        "This request path is not supported. Please upgrade to the latest version. {contact}" => {
            "请求路径不受支持，请升级到最新版本。{contact}"
        }
        "Too many requests. Please try again later." => "请求过于频繁，请稍后再试。",
        "Operation failed (HTTP {status}). Please try again later; if this persists, contact the service provider. {contact}" => {
            "操作失败（HTTP {status}）：请稍后重试；若持续出现，请联系服务提供商。{contact}"
        }
        "For help, contact the service provider: {contact}." => {
            "如需帮助，请联系服务提供商：{contact}。"
        }
        "email {email}" => "邮箱 {email}",
        "phone {phone}" => "电话 {phone}",
        "Restart requested by the GUI (non-zero exit code triggers service recovery)" => {
            "按 GUI 请求重启（非零退出码用于触发服务恢复）"
        }
        "Failed to create the Tokio runtime" => "创建 Tokio 运行时失败",
        "Failed to create the remote desktop worker runtime" => "创建远程桌面 Worker 运行时失败",
        "Restart requested: hard exit (skip destructors to avoid device/runtime shutdown hangs)" => {
            "按请求重启：硬退出（跳过析构，避免设备/运行时收尾卡死）"
        }
        "Normal-mode exit error: {error}" => "普通模式退出异常: {error}",

        // 配置/启动
        "The specified configuration file does not exist: {path}" => "指定的配置文件不存在: {path}",
        "Failed to read the configuration file: {path}" => "读取配置文件失败: {path}",
        "Failed to parse the configuration file: {path}" => "解析配置文件失败: {path}",

        // Signal / Web Server HTTP
        "Internal APIs require a valid X-Internal-Token" => "内部接口需要有效的 X-Internal-Token",
        "Invalid username or password" => "用户名或密码错误",
        "Account is disabled" => "账号已被禁用",
        "Enterprise user" => "企业用户",
        "User {account} has reached the bound peer limit ({max}); unbind an idle peer or upgrade the plan" => {
            "用户 {account} 已达到绑定节点上限（{max}），请解绑闲置节点或升级套餐"
        }
        "This account has been disabled by the administrator. Please contact the service provider." => {
            "该账号已被管理员禁用，请联系服务提供商。"
        }
        "Not signed in or the session has expired" => "未登录或会话已过期",
        "Administrator privileges required" => "需要管理员权限",
        "peer_id cannot be empty" => "peer_id 不能为空",
        "Missing user_token" => "缺少 user_token",
        "Username cannot be empty" => "账号不能为空",
        "Invalid email format" => "邮箱格式不正确",
        "No ports pending detection" => "没有待探测端口",
        "Embedded web/dist/index.html is missing" => "嵌入的 web/dist/index.html 不存在",
        "Too many login attempts. Try again in {seconds} seconds." => {
            "登录尝试过于频繁，请在 {seconds} 秒后重试。"
        }
        "Too many failed sign-in attempts. Try again in {minutes} minutes." => {
            "登录失败次数过多，请在 {minutes} 分钟后再试。"
        }
        "Missing X-Peer-Id header" => "缺少 X-Peer-Id 头",
        "Missing X-Peer-Signature header" => "缺少 X-Peer-Signature 头",
        "Invalid peer identity signature" => "Peer 身份签名无效",
        "Account {account} already exists" => "账号 {account} 已存在",
        "Account {account} does not exist" => "账号 {account} 不存在",
        "The current peer is not bound to any user" => "当前 Peer 未绑定用户",
        "Failed to read the database" => "读取数据库失败",
        "Failed to write the database" => "写入数据库失败",
        "This email is already used by another account" => "该邮箱已被其他账号使用",
        "Please enter a valid email address" => "请填写正确的邮箱地址",
        "The new password must be at least 6 characters" => "新口令至少 6 位",
        "The current password is incorrect" => "当前口令不正确",
        "VIP level cannot be negative" => "VIP 等级不能为负数",
        "VIP validity cannot be negative" => "VIP 有效期不能为负数",
        "Password must be at least 6 characters" => "口令至少 6 位",
        "token cannot be empty" => "token 不能为空",
        "token is not bound to any user" => "token 未绑定任何用户",
        "This service ID does not belong to the current node" => "该服务 ID 不属于当前节点",
        "Unbind failed: {error}" => "解绑失败: {error}",
        "Unsupported platform" => "不支持的 platform",
        "Internal error" => "内部错误",
        "version cannot be empty" => "version 不能为空",
        "url_type must be local or external" => "url_type 只能是 local 或 external",
        "sha256 cannot be empty" => "sha256 不能为空",
        "External mode requires a url" => "external 模式必须提供 url",
        "url must be an absolute http(s) address" => "url 必须是 http(s) 绝对地址",
        "Local mode requires a file_name" => "local 模式必须提供 file_name",
        "Invalid file name" => "文件名非法",
        "Artifact exceeds the size limit" => "制品超过大小上限",
        "Missing file field" => "缺少 file 字段",
        "Missing platform field" => "缺少 platform 字段",
        "Missing version field" => "缺少 version 字段",
        "Failed to parse the upload form: {error}" => "解析上传表单失败: {error}",
        "Failed to read a form field: {error}" => "读取字段失败: {error}",
        "Failed to read the uploaded content: {error}" => "读取上传内容失败: {error}",

        // 客户端 IPC 服务（ipc_service.rs）
        "The daemon is starting, please wait" => "守护进程正在启动，请稍候",
        "Failed to connect to the server: {error}" => "连接服务器失败: {error}",
        "Service name cannot be empty" => "服务名称不能为空",
        "Unsupported protocol: {proto} (only tcp / udp / http / https / ws / wss are supported)" => {
            "不支持的协议: {proto}（只支持 tcp / udp / http / https / ws / wss）"
        }
        "Local port cannot be 0 (enter the local service port to publish)" => {
            "本地端口不能为 0（请输入要发布的本机服务端口）"
        }
        "Local address is not a valid IP: {localaddr}" => "本地地址不是合法的 IP: {localaddr}",
        "Please select a publish target (Server node)" => "请选择发布目标（Server 节点）",
        "The number of services published to official Servers has reached the current policy limit ({max_publish_ports}). Self-hosted Servers are not subject to this limit; upgrading your plan raises the limit." => {
            "发布到官方 Server 的服务数量已达到当前策略上限（{max_publish_ports} 个）。自有 Server 不受此限制；升级套餐后上限会提高。"
        }
        "The number of services published to official Servers has reached the current policy limit ({max_publish_ports}). Self-hosted Servers are not subject to this limit." => {
            "发布到官方 Server 的服务数量已达到当前策略上限（{max_publish_ports} 个）。自有 Server 不受此限制。"
        }
        "Failed to create the publish service: {error}" => "创建发布服务失败: {error}",
        "Failed to modify the publish service: {error}" => "修改发布服务失败: {error}",
        "Failed to update the publish service: {error}" => "更新发布服务失败: {error}",
        "Failed to delete the publish service: {error}" => "删除发布服务失败: {error}",
        "Publish service does not exist: {id}" => "发布服务不存在: {id}",
        "Remote peer ID cannot be empty" => "对端 Peer ID 不能为空",
        "Invalid allowed network: {error}" => "允许网段不合法：{error}",
        "{cidr} is already a directly connected peer of this machine; you can access it directly and do not need (and cannot) route it through {peer_id}" => {
            "{cidr} 已是本机直连对端，直接互访即可，无需（也不能）再通过 {peer_id} 中转"
        }
        "another peer" => "其他对端",
        "Allowed network {network} conflicts with {other} of {owner}: a network can only be assigned to one peer" => {
            "允许网段 {network} 与 {owner} 的 {other} 冲突：同一网段只能交给一个对端"
        }
        "Failed to save allowed networks: {error}" => "保存允许网段失败: {error}",
        "Allowed networks were saved, but applying them to the tunnel failed: {error}" => {
            "允许网段已保存，但应用到隧道失败: {error}"
        }
        "This node has no mesh service (_wireguard); cannot set allowed networks" => {
            "本端没有组网服务（_wireguard），无法设置允许网段"
        }
        "Invalid structure of the mesh service exinfo" => "组网服务 exinfo 结构不合法",
        "The peer has not completed the WireGuard handshake yet; cannot apply allowed networks" => {
            "该对端尚未完成 WireGuard 握手，无法下发允许网段"
        }
        "The peer's WireGuard identity is not ready yet; please wait for the connection to be established and try again" => {
            "该对端的 WireGuard 身份尚未就绪，请等连接建立后再试"
        }
        "Failed to read the blacklist: {error}" => "读取黑名单失败: {error}",
        "Peer ID cannot be empty" => "Peer ID 不能为空",
        "Failed to write the blacklist: {error}" => "写入黑名单失败: {error}",
        "Failed to remove from the blacklist: {error}" => "移出黑名单失败: {error}",
        "Disconnect set lock poisoned" => "断开集合锁异常",
        "Failed to read the access policy: {error}" => "读取准入策略失败: {error}",
        "Failed to save the access policy: {error}" => "保存准入策略失败: {error}",
        "Failed to read the whitelist: {error}" => "读取白名单失败: {error}",
        "Failed to write the whitelist: {error}" => "写入白名单失败: {error}",
        "Failed to remove from the whitelist: {error}" => "移出白名单失败: {error}",
        "Mesh (WireGuard) is disabled in settings; enable it in settings and restart the background service" => {
            "组网（WireGuard）已在设置中禁用；请在设置中启用并重启后台服务"
        }
        "Please enter the peer's mesh ID" => "请输入对方的组网 ID",
        "Please enter the access password" => "请输入访问密码",
        "Failed to update the access service: {error}" => "更新访问服务失败: {error}",
        "Failed to write the access service: {error}" => "写入访问服务失败: {error}",
        "Failed to delete the access service: {error}" => "删除访问服务失败: {error}",
        "Name cannot be empty" => "名称不能为空",
        "Failed to rename the access record: {error}" => "重命名访问记录失败: {error}",
        "Password cannot be empty" => "密码不能为空",
        "This node does not have the mesh service (_wireguard) enabled" => {
            "本端没有开启组网服务（_wireguard）"
        }
        "Failed to update the mesh password: {error}" => "更新组网密码失败: {error}",
        "Invalid pushed network: {error}" => "推送网段不合法：{error}",
        "Invalid mesh service information: {error}" => "组网服务信息不合法: {error}",
        "{route} overlaps with {other} already set for peer {peer}: that peer keeps its explicit setting, and the default only applies to new peers" => {
            "{route} 与对端 {peer} 已设置的 {other} 重叠：该对端会沿用显式设置，默认值仅对新对端生效"
        }
        "{cidr} is the virtual IP of a directly connected peer: direct connections take priority, so the default will not apply to that target" => {
            "{cidr} 是本机直连对端的虚拟 IP：直连优先，默认值对该目标不会生效"
        }
        "Failed to save pushed networks: {error}" => "保存推送网段失败: {error}",
        "Please enter the peer's remote desktop ID" => "请输入对方的远程桌面 ID",
        "Please enter the remote desktop password" => "请输入远程桌面密码",
        "Failed to start the remote desktop gateway: {error}" => "启动远程桌面网关失败: {error}",
        "A remote desktop session to this ID already exists" => "已经存在到该 ID 的远程桌面会话",
        "Failed to create the remote desktop access service: {error}" => {
            "创建远程桌面访问服务失败: {error}"
        }
        "The remote desktop access service was removed" => "远程桌面访问服务已被移除",
        "Invalid remote desktop entry port" => "远程桌面入口端口非法",
        "This peer is on your blacklist, so a remote desktop connection cannot be started; remove it from Access Control first" => {
            "该 Peer 已被你加入黑名单，无法发起远程桌面连接；请先在「访问控制」中移除"
        }
        "Remote desktop connection failed: {state}" => "远程桌面连接失败: {state}",
        "Remote desktop connection timed out: make sure the peer ID is online and the password is correct" => {
            "远程桌面连接超时：请确认对方 ID 在线且密码正确"
        }
        "Remote desktop handshake failed: {error}" => "远程桌面握手失败: {error}",
        "Failed to serialize the session information: {error}" => "序列化会话信息失败: {error}",
        "OpenWrt does not provide remote desktop functionality" => "OpenWrt 不提供远程桌面功能",
        "Failed to read recent connections: {error}" => "读取最近连接失败: {error}",
        "Failed to delete the recent connection: {error}" => "删除最近连接失败: {error}",
        "Missing remote desktop ID" => "缺少远程桌面 ID",
        "Failed to rename the recent connection: {error}" => "重命名最近连接失败: {error}",
        "Remote desktop disconnect set lock poisoned" => "远程桌面断开集合锁异常",
        "Remote desktop gateway is unavailable: {error}" => "远程桌面网关不可用: {error}",
        "Mobile platforms do not provide a local RDP host (controller/viewer only)" => {
            "移动端不提供本机 RDP host（仅 controller/viewer）"
        }
        "Failed to update the remote desktop password: {error}" => "更新远程桌面密码失败: {error}",
        "Mobile platforms do not provide a local RDP host" => "移动端不提供本机 RDP host",
        "Failed to apply remote desktop quality settings: {error}" => {
            "应用远程桌面画质参数失败: {error}"
        }
        "Token cannot be empty" => "Token 不能为空",
        "Binding request failed: {error}" => "绑定请求失败: {error}",
        "Identity verification failed: {error}" => "身份验证失败: {error}",
        "Unable to parse the identity verification response" => "身份验证应答无法解析",
        "Account and password cannot be empty" => "账号和密码不能为空",
        "Login request failed: {error}" => "登录请求失败: {error}",
        "Login failed" => "登录失败",
        "The login response is missing the account or token" => "登录应答缺少账号或 token",
        "Email cannot be empty" => "邮箱不能为空",
        "Failed to send the verification code: {error}" => "发送验证码失败: {error}",
        "Failed to send the verification code" => "发送验证码失败",
        "Email, verification code, and new password cannot be empty" => {
            "邮箱、验证码和新密码都不能为空"
        }
        "Failed to reset the password: {error}" => "重置密码失败: {error}",
        "Failed to reset the password" => "重置密码失败",
        "Failed to save the email: {error}" => "保存邮箱失败: {error}",
        "Failed to save the email" => "保存邮箱失败",
        "Account cannot be empty" => "账号不能为空",
        "The account name cannot contain the reserved word \"{word}\"; please choose another name" => {
            "账号名不能包含保留词「{word}」；请换一个账号名"
        }
        "Registration request failed: {error}" => "注册请求失败: {error}",
        "Registration failed (HTTP {status}): {text}" => "注册失败 (HTTP {status}): {text}",
        "Unable to parse the registration response: {error}" => "注册应答无法解析: {error}",
        "Registration failed" => "注册失败",
        "Registration succeeded but no token was returned" => "注册成功但没有返回 token",
        "Failed to query user nodes: {error}" => "查询用户节点失败: {error}",
        "Unable to parse the response: {error}" => "应答无法解析: {error}",
        "Failed to query Server nodes: {error}" => "查询 Server 节点失败: {error}",
        "Failed to read the audit log: {error}" => "读取审计日志失败: {error}",
        "Failed to read custom servers: {error}" => "读取自定义服务器失败: {error}",
        "Failed to write the custom server: {error}" => "写入自定义服务器失败: {error}",
        "Failed to delete the custom server: {error}" => "删除自定义服务器失败: {error}",
        "The data-plane outbound channel is closed; cannot measure latency" => {
            "数据面出站通道已关闭，无法测速"
        }
        "{peer_id} did not respond to the latency probe" => "{peer_id} 没有回应测速请求",
        "Latency probe to {peer_id} timed out (the connection may not be established)" => {
            "{peer_id} 测速超时（可能未建立连接）"
        }
        "control plane observation" => "控制面观察",
        "local global IPv6" => "本地全局 IPv6",
        "Not detected" => "未探测到",
        "The entry port range (port_begin / port_end) has not been set. Set and save it in the \"Server Node\" card, then check the external ports." => {
            "尚未设置入口端口范围（port_begin / port_end）。请在“服务器节点”卡片设置后保存，再检测对外端口。"
        }
        "In use by this node (excluded, not treated as a conflict)" => {
            "本节点正在使用（已排除，不视为冲突）"
        }
        "UDP port is free locally (no handshake, cannot be probed from outside)" => {
            "UDP 端口本地空闲（无握手，无法从外部回探）"
        }
        "Free locally" => "本地空闲",
        "In use locally by another program" => "本地被其它程序占用",
        "The control plane rejected the port probe request" => "控制面拒绝了端口回探请求",
        "in use by this node" => "本节点使用",
        "free locally" => "本地空闲",
        "Reachable from the internet ({owner})" => "外网可达（{owner}）",
        "Unreachable from the internet ({owner}; check port mapping/firewall)" => {
            "外网不可达（{owner}；检查端口映射/防火墙）"
        }
        "Unreachable from the internet ({owner}): {error}" => "外网不可达（{owner}）：{error}",
        "Cannot probe ({owner})" => "无法回探（{owner}）",
        "Unable to parse the control plane response; no external probe result was obtained" => {
            "控制面返回内容无法解析，未取得外网回探结果"
        }
        "Control plane probe failed (HTTP {status}); make sure the service is registered with the control plane" => {
            "控制面回探失败（HTTP {status}），请确认服务已注册到控制面"
        }
        "The control plane is not connected; the external probe was skipped: {error}" => {
            "控制面未连接，未做外网回探：{error}"
        }
        "No TCP ports available to probe (the port range is empty or all ports are in use by this node)" => {
            "没有可回探的 TCP 端口（端口范围为空或全部被本节点占用）"
        }
        "Port range {begin}-{end}: checked {total} ports, {reachable} reachable from the internet, {unreachable} unreachable." => {
            "端口范围 {begin}-{end}：检测 {total} 个端口，外网可达 {reachable}，不可达 {unreachable}。"
        }

        // 托盘 / 客户端网络错误 / web-server / OpenWrt
        "Open" => "打开",
        "Restart" => "重启",
        "Start" => "启动",
        "Quit" => "退出",
        "Stop" => "停止",
        "TaroMesh Mesh & Remote Desktop" => "TaroMesh 组网与远程桌面",
        "The signaling outbound channel is closed" => "信令出站通道已关闭",
        "The relay response channel was closed early" => "中转应答通道被提前关闭",
        "Timed out waiting for the relay response" => "等待中转应答超时",
        "Failed to send the signaling registration message" => "发送信令注册消息失败",
        "Timed out waiting for the signaling registration acknowledgement" => {
            "等待信令注册回执超时"
        }
        "The signaling connection is closed" => "信令连接已关闭",
        "Failed to read the signaling registration acknowledgement" => "读取信令注册回执失败",
        "The signaling connection was closed by the remote end" => "信令连接被远端关闭",
        "Failed to connect to the signaling WebSocket" => "连接信令 WebSocket 失败",
        "A custom CA is required for wss; set {env}" => "wss 连接需要自定义 CA，请设置 {env}",
        "Failed to load the Signal CA certificate: {path}" => "加载 Signal CA 证书失败: {path}",
        "Failed to build the signaling WebSocket request" => "构造信令 WebSocket 请求失败",
        "Failed to connect to the signaling WSS" => "连接信令 WSS 失败",
        "Exit/restart requested; stopping signaling reconnection" => {
            "收到退出/重启请求，停止信令重连"
        }
        "Virtual IP assigned" => "分配成功",
        "Signed in" => "登录成功",
        "Failed to generate the verification code" => "生成验证码失败",
        "Password reset; sign in with the new password" => "密码已重置，请用新密码登录",
        "Recovery email saved" => "找回邮箱已保存",
        "Not bound to a user" => "未绑定用户",
        "Signal ID and address are both required" => "Signal ID 与地址均不能为空",
        "Missing id parameter" => "缺少 id 参数",
        "id parameter cannot be empty" => "id 参数不能为空",
        "You cannot disconnect a peer that does not belong to you" => "无权断开不属于你的 Peer",
        "You cannot manage a peer that does not belong to you" => "无权管理不属于你的 Peer",
        "Profile updated" => "资料已更新",
        "The result channel is closed" => "结果回传通道已关闭",
        "Missing account parameter" => "缺少 account 参数",
        "account parameter cannot be empty" => "account 参数不能为空",
        "Missing peer_id" => "缺少 peer_id",
        "Identity verified" => "身份验证通过",
        "Service name updated" => "服务名已更新",
        "Service ID migrated to the current node" => "服务 ID 已迁移到当前节点",
        "Service ID restored" => "服务 ID 已恢复",
        "Service registered" => "服务注册成功",
        "Service is not registered" => "服务未登记",
        "The node does not exist or does not belong to the current account" => {
            "节点不存在或不属于当前账号"
        }
        "Unknown plan" => "未知的套餐",
        "Order created" => "订单已创建",
        "Order does not exist" => "订单不存在",
        "The billing callback secret is not configured on the server" => "服务端未配置账单回调密钥",
        "Invalid callback secret" => "回调密钥不正确",
        "Payment amount does not match the order" => "支付金额与订单不一致",
        "Order activated" => "订单已激活",
        "Activated" => "激活成功",
        "Unknown plan type" => "未知的套餐类型",
        "Node limit is too large" => "节点上限过大",
        "Username must be 3–32 characters" => "用户名长度需为 3–32 个字符",
        "Username must start with a letter or digit" => "用户名必须以字母或数字开头",
        "Username may contain only letters, digits, underscores, hyphens and dots" => {
            "用户名只能包含字母、数字、下划线、短横线和点"
        }
        "Password must be at least 8 characters" => "密码至少 8 个字符",
        "Password must be at most 128 characters" => "密码最长 128 个字符",
        "Recovery code must be 16 characters (format XXXX-XXXX-XXXX-XXXX)" => {
            "恢复码应为 16 位（格式 XXXX-XXXX-XXXX-XXXX）"
        }
        "Recovery code contains invalid characters" => "恢复码包含非法字符",
        "Too many failed sign-in attempts. Try again in {seconds} seconds." => {
            "登录失败次数过多，请 {seconds} 秒后再试"
        }
        "No sign-in account has been set up yet; complete the initial setup first" => {
            "尚未设置登录账号，请先完成首次设置"
        }
        "Sign-in verification is disabled" => "登录验证未启用",
        "Failed to read the configuration: {error}" => "读取配置失败: {error}",
        "Failed to write the configuration: {error}" => "写入配置失败: {error}",
        "The authentication state lock is poisoned" => "鉴权状态锁失效",
        "The recovery code is incorrect" => "恢复码不正确",
        "{cmd} timed out" => "{cmd} 执行超时",
        "{cmd} failed: {error}" => "{cmd} 执行失败: {error}",
        "{cmd} exited with code {code}" => "{cmd} 退出码 {code}",
        "Failed to parse {object}.{method}: {error}" => "解析 {object}.{method} 失败: {error}",
        "Hostname/IP is required and must be at most 253 characters" => {
            "主机名/IP 不能为空且不超过 253 字符"
        }
        "Hostname/IP must not start with a hyphen" => "主机名/IP 不能以 - 开头",
        "Hostname/IP may contain only letters, digits, dots, hyphens, underscores and colons" => {
            "主机名/IP 只能包含字母、数字、点、短横线、下划线和冒号"
        }
        "Invalid IPv4 address: {value}" => "不是合法的 IPv4 地址: {value}",
        "Invalid subnet mask: {value}" => "不是合法的子网掩码: {value}",
        "Subnet mask must be an IPv4 address" => "子网掩码必须是 IPv4",
        "Port must be between 1 and 65535" => "端口必须为 1–65535",
        "MAC address must look like AA:BB:CC:DD:EE:FF" => "MAC 地址格式应为 AA:BB:CC:DD:EE:FF",
        "Package name is required and must be at most 64 characters" => {
            "软件包名不能为空且不超过 64 字符"
        }
        "Package name may contain only letters, digits and . _ + -" => {
            "软件包名只能包含字母、数字和 . _ + -"
        }
        "Serialization failed: {error}" => "序列化失败: {error}",
        "Connection type must be static / dhcp / pppoe" => "连接方式只支持 static / dhcp / pppoe",
        "PPPoE requires a username" => "宽带拨号需要填写用户名",
        "LAN mode must be router / switch" => "LAN 模式只支持 router / switch",
        "No wireless device found for the {band} band" => "找不到 {band} 频段的无线设备",
        "WiFi mode must be ap (access point) / sta (repeater)" => {
            "WiFi 模式只支持 ap（无线路由）/ sta（无线中继）"
        }
        "SSID is required and must be at most 32 characters" => "SSID 不能为空且不超过 32 个字符",
        "Unsupported encryption type" => "加密方式不受支持",
        "WiFi password must be at most 63 characters" => "WiFi 密码最长 63 个字符",
        "WiFi password must be at least 8 characters" => "WiFi 密码至少 8 个字符",
        "No wireless interface (this device may not have WiFi)" => {
            "没有无线接口（设备可能没有 WiFi）"
        }
        "No enabled wireless interface on this band; cannot scan" => {
            "该频段没有启用的无线接口，无法扫描"
        }
        "No wireless interface available" => "没有可用的无线接口",
        "Invalid interface name" => "接口名非法",
        "Invalid configuration section name" => "配置节名非法",
        "Protocol must be tcp / udp / tcpudp" => "协议只支持 tcp / udp / tcpudp",
        "Name must be at most 32 characters" => "名称最长 32 个字符",
        "Unsupported diagnostic type: {other}" => "不支持的诊断类型: {other}",
        "Unsupported operation: {other}" => "不支持的操作: {other}",
        "Failed to start the shell: {error}" => "启动 shell 失败: {error}",
        "Unable to read command output" => "无法读取命令输出",
        "Configuration file does not exist" => "配置文件不存在",
        "Invalid configuration format: {error}" => "配置格式非法: {error}",
        "Nothing to save" => "无可写入项",
        "Invalid command format: {error}" => "命令格式非法: {error}",
        "No sign-in account has been set up yet; cannot disable sign-in verification" => {
            "尚未设置登录账号，无法关闭登录验证"
        }
        "The terminal requires sign-in verification to be enabled and a signed-in session (Settings → Sign-in verification)" => {
            "终端需要先开启登录验证并登录（设置 → 登录验证）"
        }
        "The listen address must be IP:port, e.g. 0.0.0.0:7081" => {
            "监听地址格式应为 IP:端口，例如 0.0.0.0:7081"
        }
        "Admin UI is not built: client-gui/ui-dist is missing" => {
            "管理界面未构建：client-gui/ui-dist 不存在"
        }
        "Usage:\n  taromesh-updater check    [--config <path>] [--channel <c>] [--output json]\n  taromesh-updater download  --config <path> --stage <dir> [--channel <c>]\n  taromesh-updater apply     --root <dir> --stage <dir> [--config <path>] [--relaunch-gui]\n  taromesh-updater rollback  --root <dir>\n  taromesh-updater version" => {
            "用法:\n  taromesh-updater check    [--config <path>] [--channel <c>] [--output json]\n  taromesh-updater download  --config <path> --stage <dir> [--channel <c>]\n  taromesh-updater apply     --root <dir> --stage <dir> [--config <path>] [--relaunch-gui]\n  taromesh-updater rollback  --root <dir>\n  taromesh-updater version"
        }
        "Invalid arguments: {error}" => "参数错误: {error}",
        "Unknown command: {other}\n{usage}" => "未知命令: {other}\n{usage}",
        "Failed: {error}" => "失败: {error}",
        "Unknown argument {other}" => "未知参数 {other}",
        "{flag} is missing a value" => "{flag} 缺少值",
        "Failed to resolve the update URL (TAROMESH_AUTO_UPDATE / auto_update_url)" => {
            "自动更新地址解析失败（TAROMESH_AUTO_UPDATE / auto_update_url）"
        }
        "Failed to create the runtime: {e}" => "创建运行时失败: {e}",
        "Failed to check for updates: {e}" => "检查更新失败: {e}",
        "An update is already in progress" => "已有更新正在进行",
        "The update script is not installed on this device" => "本设备未安装自动更新脚本",
        "Failed to start the updater: {error}" => "启动更新器失败: {error}",
        "New version {new} (current {current}){forced}" => {
            "有新版本 {new}（当前 {current}）{forced}"
        }
        " (forced update)" => "（强制更新）",
        "Release notes:\n{notes}" => "更新说明:\n{notes}",
        "Already up to date ({current})" => "已是最新版本（{current}）",
        "Auto-update is not enabled in this build (build with --features update)" => {
            "此构建未启用自动更新（需以 --features update 构建）"
        }
        "download requires --stage <directory>" => "download 需要 --stage <目录>",
        "Auto-update is not configured" => "自动更新未配置",
        "Already up to date; nothing to download" => "已是最新版本，无需下载",
        "Download/verification failed: {e}" => "下载/校验失败: {e}",
        "Downloaded and extracted to {path} ({bytes} bytes, sha256 verified)" => {
            "已下载并解压到 {path}（{bytes} 字节，sha256 校验通过）"
        }
        "apply requires --root <install directory>" => "apply 需要 --root <绿色目录>",
        "apply requires --stage <staging directory>" => "apply 需要 --stage <暂存目录>",
        "Root directory does not exist: {path}" => "root 目录不存在: {path}",
        "Stage directory does not exist: {path}" => "stage 目录不存在: {path}",
        "root has no parent directory" => "root 无父目录",
        "root has no directory name" => "root 无目录名",
        "Failed to back up the old directory (is a program still using it?): {error}" => {
            "备份旧目录失败（是否有程序仍占用？）: {error}"
        }
        "Failed to switch to the new version: {error}" => "切换到新版本失败: {error}",
        "The new version failed to start; rolled back to the old version: {error}" => {
            "新版本启动失败，已回滚到旧版本: {error}"
        }
        "Update complete: {path}" => "更新完成：{path}",
        "rollback requires --root <install directory>" => "rollback 需要 --root <绿色目录>",
        "No rollback point found (.taromesh-update-backup)" => {
            "找不到回滚点（.taromesh-update-backup）"
        }
        "Rollback directory does not exist: {path}" => "回滚目录不存在: {path}",
        "Failed to move the current version: {e}" => "移动当前版本失败: {e}",
        "Failed to restore the old version: {error}" => "恢复旧版本失败: {error}",
        "Rolled back to the old version: {path}" => "已回滚到旧版本：{path}",
        "Failed to copy {name}: {e}" => "复制 {name} 失败: {e}",
        "Warning: failed to keep {path}: {error}" => "警告: 保留 {path} 失败: {error}",
        "Only VIP users can customize branding; showing the system default" => {
            "只有 VIP 用户可以自定义品牌信息；当前显示系统默认品牌"
        }
        "Branding saved; online peers will restart automatically to load the new settings" => {
            "品牌信息已保存；在线 Peer 将自动重启以加载新设置"
        }
        "Only VIP users can customize the branding logo" => "只有 VIP 用户可以自定义品牌 logo",
        "The logo is not valid base64" => "logo 不是有效的 base64",
        "Logo saved; online peers will restart automatically to load the new settings" => {
            "logo 已保存；在线 Peer 将自动重启以加载新设置"
        }
        "Saved; online peers will restart automatically to load the new settings" => {
            "已保存；在线 Peer 将自动重启以加载新设置"
        }
        "request_id does not exist or has timed out" => "request_id 不存在或已超时",
        "An artifact with the same platform/arch/channel/version already exists" => {
            "同一 platform/arch/channel/version 的制品已存在"
        }
        "Added {target} to the local blacklist" => "已将 {target} 加入本地黑名单",
        "Failed to write the local blacklist: {error}" => "写入本地黑名单失败: {error}",
        "Removed {target} from the local blacklist" => "已将 {target} 移出本地黑名单",
        "{target} is not in the local blacklist" => "{target} 不在本地黑名单中",
        "Failed to delete from the local blacklist: {error}" => "删除本地黑名单失败: {error}",
        "The local blacklist is empty" => "本地黑名单为空",
        "{peer} (reason: {reason})" => "{peer}（原因: {reason}）",
        "Failed to read the local blacklist: {error}" => "读取本地黑名单失败: {error}",
        "Added {target} to the local whitelist" => "已将 {target} 加入本地白名单",
        "Failed to write the local whitelist: {error}" => "写入本地白名单失败: {error}",
        "Removed {target} from the local whitelist" => "已将 {target} 移出本地白名单",
        "{target} is not in the local whitelist" => "{target} 不在本地白名单中",
        "Failed to delete from the local whitelist: {error}" => "删除本地白名单失败: {error}",
        "The local whitelist is empty" => "本地白名单为空",
        "Failed to read the local whitelist: {error}" => "读取本地白名单失败: {error}",
        "Missing argument: <blacklist|whitelist|off>" => "缺少参数：<blacklist|whitelist|off>",
        "Unknown mode {other}; only blacklist / whitelist / off are supported" => {
            "未知模式 {other}，只支持 blacklist / whitelist / off"
        }
        "Access policy switched to {mode}" => "准入策略已切换为 {mode}",
        "Failed to switch the access policy: {error}" => "切换准入策略失败: {error}",
        "Current access policy: whitelist (only listed peers may mesh/publish)" => {
            "当前准入策略：白名单（仅名单内 Peer 可组网/发布）"
        }
        "Current access policy: blacklist (listed peers are rejected)" => {
            "当前准入策略：黑名单（名单内 Peer 被拒绝）"
        }
        "Current access policy: off (all peers are allowed)" => {
            "当前准入策略：关闭（所有 Peer 放行）"
        }
        "Unknown command: {other}" => "未知命令: {other}",
        "No bandwidth supervisor is attached on this node" => "本机未挂载带宽统计监管器",
        "Missing argument: <on|off|seconds> (e.g. bandwidth_set on / bandwidth_set off / bandwidth_set 10)" => {
            "缺少参数：<on|off|间隔秒>（如 bandwidth_set on / bandwidth_set off / bandwidth_set 10）"
        }
        "The interval must be a positive whole number of seconds" => "间隔必须为正整数秒",
        "The interval must be at least {ms} ms" => "间隔不得低于 {ms} 毫秒",
        "Bandwidth feedback interval set to {seconds} s (currently {state})" => {
            "带宽反馈间隔已设为 {seconds} 秒（当前{state}）"
        }
        "Bandwidth statistics enabled (interval {seconds} s)" => {
            "带宽统计已开启（间隔 {seconds} 秒）"
        }
        "Bandwidth statistics disabled (totals are kept and resume when re-enabled)" => {
            "带宽统计已关闭（累计值保留，再开启时继续）"
        }
        "Unrecognized argument {other}: expected on / off / seconds" => {
            "无法识别的参数 {other}：应为 on / off / 间隔秒数"
        }
        "Bandwidth statistics: {state}, interval {seconds} s" => {
            "带宽统计：{state}，反馈间隔 {seconds} 秒"
        }
        "(statistics are off; any entries below are cumulative totals)" => {
            "（统计处于关闭状态，下面若有条目说明是累计值）"
        }
        "{service}: up {up} KB/s (cycle {up_bytes} B, {secs}s)  down {down} KB/s (cycle {down_bytes} B, {secs}s)  total {total_up}/{total_down}" => {
            "{service}: 上行 {up} KB/s（周期 {up_bytes} B，{secs}s） 下行 {down} KB/s（周期 {down_bytes} B，{secs}s） 累计 {total_up}/{total_down}"
        }
        "enabled" => "已开启",
        "disabled" => "已关闭",
        _ => return None,
    };
    Some(translated)
}
