// HTTP 辅助函数：逐字保留 Vue 版的错误语义 ——

import { authToken } from './auth'
import { t } from './i18n'

type SessionExpiredHandler = () => void

let sessionExpiredHandler: SessionExpiredHandler | null = null

/** 注册/注销「会话失效」回调；传 null 表示解除监听。 */
export function onSessionExpired(handler: SessionExpiredHandler | null): void {
  sessionExpiredHandler = handler
}

/** 合并调用方传入的请求头与 Authorization（无会话时不加该头）。 */
function authHeaders(extra: Record<string, string> = {}): { headers: Record<string, string>; sent: boolean } {
  const token = authToken()
  if (!token) return { headers: { ...extra }, sent: false }
  return { headers: { ...extra, Authorization: `Bearer ${token}` }, sent: true }
}

/** 只有「本请求确实带了 token」才判定会话失效：匿名接口（如未登录时的
 *  401）不该把已经登出的用户再踢一次，也没必要弹提示。
 *
 *  3 秒轮询里四个接口可能同时 401，这里做一次性触发：通知前先摘掉回调，
 *  处理函数内部 `if (!authToken()) return` 快速返回，同时把回调装回原位，
 *  这样下一次独立的会话失效仍能收到通知（App 卸载时会以 onSessionExpired(null)
 *  注销，不会泄漏）。 */
function notifyUnauthorized(response: Response, sentAuth: boolean): void {
  if (response.status !== 401 || !sentAuth) return
  const handler = sessionExpiredHandler
  sessionExpiredHandler = null
  try {
    handler?.()
  } finally {
    if (sessionExpiredHandler === null) sessionExpiredHandler = handler
  }
}

async function bodyJson(response: Response): Promise<any> {
  return response.json().catch(() => ({}))
}

export async function fetchJson<T = any>(url: string, headers: Record<string, string> = {}): Promise<T> {
  const auth = authHeaders(headers)
  const response = await fetch(url, { headers: auth.headers })
  notifyUnauthorized(response, auth.sent)
  if (!response.ok) throw new Error(`${url} returned ${response.status}`)
  return response.json()
}

export async function postJson<T = any>(url: string, body: unknown): Promise<T> {
  const auth = authHeaders({ 'Content-Type': 'application/json' })
  const response = await fetch(url, {
    method: 'POST',
    headers: auth.headers,
    body: JSON.stringify(body),
  })
  const data = await bodyJson(response)
  notifyUnauthorized(response, auth.sent)
  if (!response.ok) throw new Error(data.message || `${url} returned ${response.status}`)
  return data
}

export async function putJson<T = any>(url: string, body: unknown): Promise<T> {
  const auth = authHeaders({ 'Content-Type': 'application/json' })
  const response = await fetch(url, {
    method: 'PUT',
    headers: auth.headers,
    body: JSON.stringify(body),
  })
  const data = await bodyJson(response)
  notifyUnauthorized(response, auth.sent)
  if (!response.ok) throw new Error(data.message || `${url} returned ${response.status}`)
  return data
}

export async function deleteJson<T = any>(url: string): Promise<T> {
  const auth = authHeaders()
  const response = await fetch(url, { method: 'DELETE', headers: auth.headers })
  const data = await bodyJson(response)
  notifyUnauthorized(response, auth.sent)
  if (!response.ok) throw new Error(data.message || t('Delete failed {status}', { status: response.status }))
  return data
}

/** `catch` 出来的 unknown 统一转成可展示文案（等价于 Vue 里的 `error.message`）。 */
export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

// ---------- 普通用户（非管理员）的会话级接口 ----------

/** 自己的用户资料（角色、VIP 到期/剩余天数）。 */
export const getMyProfile = (): Promise<{ success: boolean; user: import('./types').User }> =>
  fetchJson('/api/v1/account/profile')

/** 修改自己的邮箱/手机号/口令（不能改角色与用户名）。 */
export const updateMyProfile = (body: {
  email?: string
  phone?: string
  password?: string
  current_password?: string
}) => putJson('/api/v1/account/profile', body)

/** 自己可编辑的 Relay/STUN（角色配额只读展示）。 */
export const getMyPolicy = (): Promise<{
  success: boolean
  role: string
  user_type: string
  max_connections: number
  max_publish_ports: number
  rate_limit_kbps: number | null
  relays: import('./types').Relay[]
  stuns: import('./types').Stun[]
}> => fetchJson('/api/v1/account/policy')

export const saveMyPolicy = (body: {
  relays: import('./types').Relay[]
  stuns: import('./types').Stun[]
}) => putJson('/api/v1/account/policy', body)

/** 自己的品牌信息（非 VIP 为系统默认、只读）。 */
export const getMyBranding = (): Promise<{ success: boolean } & import('./types').BrandingState> =>
  fetchJson('/api/v1/account/branding')

export const saveMyBranding = (body: {
  name: string
  email: string
  phone: string
  text: string
}) => putJson('/api/v1/account/branding', body)

/** 上传品牌 logo（PNG base64，可带 data URL 前缀）。 */
export const uploadMyBrandingLogo = (data: string) =>
  postJson('/api/v1/account/branding/logo', { data })