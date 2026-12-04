// 登录会话与角色判定。

import { t } from './i18n'

const STORAGE_KEY = 'taromesh.auth'
const LOGIN_ENDPOINT = '/api/v1/auth/login'
const ME_ENDPOINT = '/api/v1/auth/me'

export interface AuthSession {
  token: string
  username: string
  role: string
}

export type RestoreResult =
  /** /auth/me 校验通过（role 已按服务端返回值刷新）。 */
  | { status: 'authenticated'; session: AuthSession }
  /** 本地无会话，或 token 已被判失效（本地存储已清除）。 */
  | { status: 'signed-out'; reason: string }
  /** 服务不可达等非 401 故障：保留本地会话，避免一次网络抖动就把人登出。 */
  | { status: 'unverified'; session: AuthSession; reason: string }

/** 内存镜像：每个请求都要读 token，挂在 localStorage 的同步 IO 上不值当。 */
let session: AuthSession | null = readStoredSession()

function readStoredSession(): AuthSession | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<AuthSession> | null
    if (!parsed || typeof parsed.token !== 'string' || !parsed.token) return null
    return {
      token: parsed.token,
      username: typeof parsed.username === 'string' ? parsed.username : '',
      role: typeof parsed.role === 'string' ? parsed.role : '',
    }
  } catch {
    // 存储不可用（隐私模式 / 被禁用）或 JSON 损坏：当作未登录。
    return null
  }
}

function store(next: AuthSession) {
  session = next
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    // 写不进去也保留内存会话，当次仍可用，刷新后需重新登录。
  }
}

/** api.ts 用它注入 Authorization 头；无会话时返回空串。 */
export function authToken(): string {
  return session ? session.token : ''
}

export function currentSession(): AuthSession | null {
  return session
}

/** 角色大小写不敏感地等于 admin（后端目前下发 `Admin`）。 */
export function isAdminRole(role: string | null | undefined): boolean {
  return (role || '').trim().toLowerCase() === 'admin'
}

export function isAdmin(): boolean {
  return isAdminRole(session ? session.role : '')
}

export function logout(): void {
  session = null
  try {
    window.localStorage.removeItem(STORAGE_KEY)
  } catch {
    /* 存储不可用：内存会话已清空，忽略 */
  }
}

/** 账号密码换 token 并落盘；失败时抛出可直接展示的文案（优先服务端 message）。 */
export async function login(username: string, password: string): Promise<AuthSession> {
  const response = await fetch(LOGIN_ENDPOINT, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username, password }),
  })
  const data = await bodyJson(response)
  if (!response.ok) {
    const message = typeof data.message === 'string' ? data.message : ''
    throw new Error(message || `${LOGIN_ENDPOINT} returned ${response.status}`)
  }
  const token = typeof data.token === 'string' ? data.token : ''
  if (!token) throw new Error(t('Login response did not include a token'))
  const next: AuthSession = {
    token,
    username: typeof data.username === 'string' && data.username ? data.username : username,
    role: typeof data.role === 'string' ? data.role : '',
  }
  store(next)
  return next
}

/** 用 /auth/me 校验本地 token 并刷新 role；401 视为已失效并清本地会话。 */
export async function restore(): Promise<RestoreResult> {
  const existing = session
  if (!existing) return { status: 'signed-out', reason: 'no-token' }
  try {
    const response = await fetch(ME_ENDPOINT, {
      headers: { Authorization: `Bearer ${existing.token}` },
    })
    if (response.status === 401) {
      logout()
      return { status: 'signed-out', reason: 'unauthorized' }
    }
    if (!response.ok) {
      return { status: 'unverified', session: existing, reason: `${ME_ENDPOINT} returned ${response.status}` }
    }
    const data = await bodyJson(response)
    const next: AuthSession = {
      token: existing.token,
      username:
        typeof data.username === 'string' && data.username ? data.username : existing.username,
      role: typeof data.role === 'string' && data.role ? data.role : existing.role,
    }
    store(next)
    return { status: 'authenticated', session: next }
  } catch (error) {
    // 后端没起来/网络中断：不猜 token 好坏，保留会话让界面进入「离线只读」提示。
    return { status: 'unverified', session: existing, reason: describe(error) }
  }
}

async function bodyJson(response: Response): Promise<any> {
  return response.json().catch(() => ({}))
}

/** 与 api.ts 的 `errorMessage` 同语义；此处独立一份以避免 import 环。 */
function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}