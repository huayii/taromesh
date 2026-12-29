// Web 管理端与后端 API 共用的数据形状。

export type TabId = 'peers' | 'signals' | 'users' | 'profile' | 'policy' | 'branding'

export type PolicyKind = 'no_user' | 'free_user' | 'vip_user' | 'enterprise_user'

export interface Peer {
  peer_id: string
  role: string
  user_type: string
  public_address: string
  policy: string
  status: string
  services?: unknown[]
  /** 绑定用户（未绑定为空串）。 */
  account?: string
  node_type?: string
  app_version?: string
  os_name?: string
  os_version?: string
  mac_address?: string
}

export interface SignalNode {
  id: string
  address: string
  status: string
  peer_count: number
  last_sync_at?: number | null
}

export interface UserPeer {
  peer_id: string
  status: string
}

export interface User {
  account: string
  email?: string
  phone?: string
  role: string
  vip_level: number
  /** VIP 到期时间（Unix 秒）；0 = 无。 */
  vip_expires_at?: number
  /** VIP 剩余天数；非 VIP 为 null。 */
  vip_days_left?: number | null
  settings_updated_at?: number
  /** 管理员是否已禁用该账号。 */
  disabled?: boolean
  peers?: UserPeer[]
}

/** 品牌信息（与 common::Branding 同构）。 */
export interface Branding {
  name: string
  email: string
  phone: string
  text: string
  logo_base64: string
}

export interface BrandingState {
  editable: boolean
  custom: boolean
  branding: Branding
  defaults: Branding
  name: string
  email: string
  phone: string
  text: string
  logo_file: string
}

export interface Relay {
  url: string
  username?: string
  credential?: string
}

export interface Stun {
  url: string
}

/**
 * 表单可编辑数字字段：与 Vue `v-model.number` 语义一致 —— 能 parseFloat 出
 * 数字就存数字，否则保留原始字符串（例如清空输入框时得到 ''）。
 */
export type Numish = number | string

export interface PolicyState {
  max_connections: Numish
  max_publish_ports: Numish
  /** 每角色允许绑定的节点数；0 = 不限，no_user 固定为 0。 */
  max_peers: Numish
  rate_limit_kbps: number | null
  relays: Relay[]
  stuns: Stun[]
}

/** GET/POST /api/v1/policy 的策略正文（POST 响应包在 `policy` 字段里）。 */
export interface PolicyResponse {
  max_connections: number
  max_publish_ports: number
  rate_limit_kbps: number | null
  relays?: Relay[]
  stuns?: Stun[]
}

/** GET /api/v1/policy/max-peers */
export interface MaxPeersResponse {
  no_user: number
  free_user: number
  vip_user: number
  enterprise_user: number
}

export type CommandKind = 'blacklist_add' | 'blacklist_remove' | 'blacklist_list'

export interface CommandModalState {
  open: boolean
  peerId: string
  command: CommandKind
  target: string
}

/** 每 Peer 分键的执行日志条目：`{time, ok, title, detail}`。 */
export interface CommandLogEntry {
  time: string
  ok: boolean
  title: string
  detail: string
}

export interface CommandResult {
  success: boolean
  result?: string
  message?: string
}
