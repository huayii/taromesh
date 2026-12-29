/**
 * 英文 msgid → 中文文案（web-server 管理控制台）。
 */
export const ZH: Record<string, string> = {
  // 通用
  "Sign in": "登录",
  "Sign out": "退出登录",
  "Username": "用户名",
  "Password": "密码",
  "Save": "保存",
  "Saving…": "保存中…",
  "Cancel": "取消",
  "Delete": "删除",
  "Edit": "修改",
  "Refresh": "刷新",
  "Loading…": "加载中…",
  "Confirm": "确认",
  "Search": "搜索",
  "Enabled": "已启用",
  "Disabled": "已禁用",
  "Close": "关闭",
  "Success": "成功",
  "Failed": "失败",
  "Never": "从未",
  "Status": "状态",
  "Actions": "操作",
  "Account": "账号",
  "Email": "邮箱",
  "Phone": "手机号",
  "Role": "角色",
  "Role/User": "角色/用户",
  "Optional": "可空",
  "Save changes": "保存修改",
  "Cancel edit": "取消编辑",
  "At least 6 characters": "至少 6 位",
  "Admin permission required": "需要管理员权限",

  // 导航
  "Peers": "节点",
  "Signals": "Signal 集群",
  "Users": "用户管理",
  "Profile": "用户信息",
  "Policy Settings": "策略设置",
  "Branding": "品牌定制",

  // 应用壳
  "Your session has expired. Please sign in again.": "登录状态已失效，请重新登录。",
  "Verifying sign-in status…": "正在校验登录状态…",
  "Demo/Offline": "Demo/离线",
  "Unnamed account": "未命名账号",
  "Unknown role": "未知角色",
  "VIP · {days} days": "VIP · {days} 天",
  "Clear local sign-in state (taromesh.auth)": "清除本机登录态（taromesh.auth）",
  "Could not verify sign-in status ({reason}); local session kept. If the server has cleared the token, refreshing returns to the sign-in page.":
    "未能校验登录状态（{reason}），已保留本机登录态；若服务端已清 token，刷新后会回到登录页。",
  "Online peers": "在线 Peer 节点总数",
  "Active published service ports": "激活服务发布端口总数",
  "Current user": "当前用户",
  "Enter the target Peer ID": "请输入目标 Peer ID",
  "Add to blacklist": "加入黑名单",
  "Remove from blacklist": "移出黑名单",
  "List blacklist": "列出黑名单",

  // API / 登录
  "Delete failed {status}": "删除失败 {status}",
  "Login response did not include a token": "登录接口未返回 token",

  // 登录页
  "Enter username and password": "请输入用户名和密码",
  "Sign in with your console account to continue": "请使用后台账号登录后进入控制台",
  "Signing in…": "登录中…",
  "Sign-in state is stored in local localStorage (taromesh.auth); requests carry an Authorization: Bearer header.":
    "登录态保存在本机 localStorage（taromesh.auth），请求统一带 Authorization: Bearer 头。",

  // 命令弹窗
  "Peer management: ": "Peer 管理：",
  "Command": "命令",
  "Target Peer ID": "目标 Peer ID",
  "peer_id to blacklist/unblacklist": "要拉黑/解拉黑的 peer_id",
  "Running…": "执行中…",
  "Run command": "执行命令",
  "Command log (this peer)": "执行日志（该 Peer）",
  "No records yet: results appear here after you run a command.":
    "暂无记录：执行命令后结果显示在这里。",

  // Peer 列表
  "Polling endpoint: /api/v1/peers": "轮询接口：/api/v1/peers",
  "Public address/Tunnel": "公网地址/隧道",
  "App version": "APP 版本",
  "Operating system": "操作系统",
  "OS version": "系统版本",
  "MAC address": "MAC 地址",
  "Current policy": "当前策略",
  "User: {account}": "用户：{account}",
  "Disconnect": "断开",
  "Manage": "管理",

  // Signal 节点
  "Delete Signal node {id}?": "确认删除 Signal 节点 {id}？",
  "Polling endpoint: /api/v1/signals (registered Signal node status and peer counts; write path POST/PUT/DELETE /api/v1/signals)":
    "轮询接口：/api/v1/signals（已注册 Signal 节点的运行状态与 Peer 承载数；写路径 POST/PUT/DELETE /api/v1/signals）",
  "Address (host:port)": "地址（host:port）",
  "Add node": "添加节点",
  "Address": "地址",
  "Peer count": "Peer 承载数",
  "Last sync": "最近同步",
  "No Signal nodes registered yet (add one with the form above, or seed via TAROMESH_SIGNAL_NODES).":
    "暂无已登记的 Signal 节点（用上方表单添加，或由 TAROMESH_SIGNAL_NODES 播种后注册出现）",

  // 用户管理
  "Account is required": "账号不能为空",
  "A login password of at least 6 characters is required when creating a user":
    "创建用户必须填写至少 6 位的登录口令",
  "Password must be at least 6 characters": "口令至少 6 位",
  "Delete user {account}? Peer bindings will be removed too.":
    "确认删除用户 {account}？其 Peer 绑定会一并解除。",
  "Polling endpoint: /api/v1/users (users, roles and linked peers; write path POST/PUT/DELETE /api/v1/users)":
    "轮询接口：/api/v1/users（用户、角色与关联 Peer；写路径 POST/PUT/DELETE /api/v1/users）",
  "VIP level": "VIP 等级",
  "Login password": "登录口令",
  "Login password (leave blank to keep)": "登录口令（留空不改）",
  "VIP validity (days)": "VIP 有效期（天）",
  "Create user": "创建用户",
  "Newly created binding credential (shown once; save it now): {token}":
    "刚创建的绑定凭据（仅显示一次，请立即保存）：{token}",
  "VIP validity": "VIP 有效期",
  "Linked Peers": "关联 Peers",
  "No users yet (create one with the form above; peers with a token bind automatically on registration)":
    "暂无用户（用上方表单创建；Peer 带 token 注册即自动绑定）",
  "{days} days left": "剩余 {days} 天",
  "No expiry": "不限期",

  // 管理员策略
  "Polling endpoint: /api/v1/policy": "轮询接口：/api/v1/policy",
  "Max connections (0 = unlimited)": "最大连接数（0 = 不限）",
  "Max publish ports (official Server only; 0 = unlimited)":
    "最大发布端口（仅官方 Server 生效，0 = 不限）",
  "Rate limit (kbps; blank = unlimited, 0 = blocked)": "限速（kbps；留空 = 不限速，0 = 禁止上网）",
  Unlimited: "不限",
  "Relay Servers (TURN / TURNS)": "Relay Servers（TURN / TURNS 中继）",
  "+ Add relay": "+ 添加中继",
  "URL (turn:host:3478?transport=udp)": "URL（turn:host:3478?transport=udp）",
  "Username (optional)": "用户名（可空）",
  "Credential (optional)": "凭据（可空）",
  "Remove this relay": "删除该中继",
  "No relay servers: if hole punching fails, connections fall back to direct or fail.":
    "暂无中继服务器：打洞失败时只能直连或失败。",
  "STUN Servers (public mapping detection)": "STUN Servers（公网映射探测）",
  "+ Add STUN": "+ 添加 STUN",
  "URL (stun:host:3478)": "URL（stun:host:3478）",
  "Remove this STUN": "删除该 STUN",
  "No STUN servers (saving an empty list is rejected by the server, which falls back to defaults).":
    "暂无 STUN 服务器（保存时空列表会被服务端拒绝并回退默认）。",
  "Save policy": "保存策略",
  "Saved to SQLite (TAROMESH_DB) and survives restarts; blank means unlimited.":
    "保存后写入 SQLite（TAROMESH_DB），重启服务不丢失；留空表示不限速。",

  // 我的策略（普通用户）
  "Saved. Online peers restart automatically to load the new settings; offline peers load them on next start.":
    "已保存。在线 Peer 会自动重启以加载新设置；离线的 Peer 在下次启动时加载。",
  "Endpoint: /api/v1/account/policy (role {role}; quotas are configured by the admin per role and not shown here)":
    "接口：/api/v1/account/policy（角色 {role}；配额由管理员按角色配置，不在此处显示）",
  "No relay servers.": "暂无中继服务器。",
  "No STUN servers (saving an empty list is rejected).": "暂无 STUN 服务器（保存空列表会被拒绝）。",
  "Save settings": "保存设置",

  // 用户信息
  "Profile updated. If you changed the password, use the new one at next sign-in.":
    "资料已更新。若修改了口令，下次登录请使用新口令。",
  "Endpoint: /api/v1/account/profile": "接口：/api/v1/account/profile",
  "VIP {days} days left": "VIP 剩余 {days} 天",
  "Email (for password recovery)": "邮箱（用于找回密码）",
  "New password (leave blank to keep current)": "新口令（留空不修改）",
  "Current password (required when changing password)": "当前口令（修改口令时填写）",
  "Save profile": "保存资料",

  // 品牌定制
  "Branding saved; online peers restart automatically to load the new settings.":
    "品牌信息已保存；在线 Peer 将自动重启以加载新设置。",
  "Logo must not exceed 2 MB": "logo 不能超过 2 MB",
  "Failed to read file": "读取文件失败",
  "Logo uploaded; online peers restart automatically to load the new settings.":
    "logo 已上传；在线 Peer 将自动重启以加载新设置。",
  "Endpoint: /api/v1/account/branding": "接口：/api/v1/account/branding",
  " (VIP: customizable)": "（VIP：可自定义）",
  " (non-VIP: system default, read-only)": "（非 VIP：系统默认，只读）",
  "Your role uses the shared system default branding (config.ini). Upgrade to VIP to customize the name, contact details, text and logo, and push them to client-gui.":
    "当前角色使用统一的系统默认品牌（config.ini）。升级为 VIP 后可自定义名称、联系方式、文案与 logo，并下发到 client-gui 展示。",
  "Software name (branding_name)": "软件名称（branding_name）",
  "Support email (branding_email)": "支持邮箱（branding_email）",
  "Support phone (branding_phone)": "支持电话（branding_phone）",
  "Custom text (branding_text)": "自定义文案（branding_text）",
  "Save branding": "保存品牌信息",
  "Marked as \"settings updated\" after saving: offline peers load it on next start; online VIP peers are told to restart immediately.":
    "保存后标记为「设置已更新」：离线 Peer 下次启动时加载；VIP 的在线 Peer 会被立即通知重启。",

  // 列表分页 / 过滤 / 批量操作
  "Total: {total}": "共 {total} 条",
  "Rows per page": "每页条数",
  Previous: "上一页",
  Next: "下一页",
  "Page {page} / {pages}": "第 {page} / {pages} 页",
  All: "全部",
  "Bound user": "绑定用户",
  "Node type": "节点类型",
  "Search all fields (supports * wildcard)": "全字段搜索（支持 * 通配符）",
  "e.g. edge* or *Windows*": "例如 edge* 或 *Windows*",
  "e.g. vip* or *@example.com": "例如 vip* 或 *@example.com",
  "Clear filters": "清空筛选",
  "Delete selected": "批量删除",
  "Select all": "全选",
  "Select {id}": "选择 {id}",
  "No matching peers": "没有匹配的节点",
  "Disable": "禁用",
  "Enable": "启用",
  "Disable selected": "批量禁用",
  "Enable selected": "批量启用",
  "Polling endpoint: /api/v1/peers (supports * wildcard filtering and pagination)":
    "轮询接口：/api/v1/peers（支持 * 通配符过滤与分页）",
  "Delete {count} selected peers? Online devices will be notified to clear sign-in information.":
    "确认删除选中的 {count} 个节点？在线设备会被通知清除登录信息。",
  "Disable user {account}? Online peers will be notified to restart immediately.":
    "确认禁用用户 {account}？在线的关联节点会立即收到重启通知。",
  "Delete {count} selected users? Their peer bindings will be removed too.":
    "确认删除选中的 {count} 个用户？其 Peer 绑定会一并解除。",
  "Disable {count} selected users? Their online peers will be notified to restart immediately.":
    "确认禁用选中的 {count} 个用户？其在线节点会立即收到重启通知。",
  "Bound peers per user (0 = unlimited)": "绑定用户数（0 = 不限）",
  "no_user is fixed at 0 and cannot be modified": "no_user 固定为 0，不能修改",
  // 用户角色 / 套餐类型
  System: "系统",
  Free: "Free 用户",
  VIP: "VIP",
  Enterprise: "企业用户",
  Admin: "管理员",
  "Enterprise user": "企业用户",
  "Guest (no_user)": "游客 (no_user)",
  "Free user (free_user)": "Free 用户 (free_user)",
  "VIP user (vip_user)": "VIP 用户 (vip_user)",
  "Enterprise user (enterprise_user)": "企业用户 (enterprise_user)",
};
