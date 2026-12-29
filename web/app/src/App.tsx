import { useCallback, useEffect, useRef, useState } from 'react'
import { errorMessage, fetchJson, getMyProfile, onSessionExpired, postJson, putJson } from './api'
import {
  isAdminRole,
  logout as clearSession,
  restore,
  type AuthSession,
} from './auth'
import type {
  CommandKind,
  CommandLogEntry,
  CommandModalState,
  CommandResult,
  MaxPeersResponse,
  Peer,
  PolicyKind,
  PolicyResponse,
  PolicyState,
  SignalNode,
  TabId,
  User,
} from './types'
import PeersSection from './sections/PeersSection'
import SignalsSection from './sections/SignalsSection'
import UsersSection from './sections/UsersSection'
import PolicySection from './sections/PolicySection'
import ProfileSection from './sections/ProfileSection'
import MyPolicySection from './sections/MyPolicySection'
import BrandingSection from './sections/BrandingSection'
import CommandModal from './components/CommandModal'
import LoginPage from './components/LoginPage'
import { t } from './i18n'

const POLICY_KINDS: PolicyKind[] = ['no_user', 'free_user', 'vip_user', 'enterprise_user']

/**
 * 门禁状态：
 * - checking：正在用 GET /api/v1/auth/me 校验本地 token，暂不渲染任何界面；
 * - anonymous：未登录（或 token 失效），只渲染登录页；
 * - authenticated：已登录，`canWrite` 由 role 决定是否为管理员。
 */
type AuthState =
  | { status: 'checking' }
  | { status: 'anonymous'; notice: string }
  | { status: 'authenticated'; session: AuthSession; warning: string }

// 出厂默认不限速（rate_limit_kbps=null）；no_user 100 连接、free_user 200、vip/enterprise 0=不限。
const DEFAULT_POLICIES: Record<PolicyKind, PolicyState> = {
  no_user: { max_connections: 100, max_publish_ports: 1, max_peers: 0, rate_limit_kbps: null, relays: [], stuns: [] },
  free_user: { max_connections: 200, max_publish_ports: 2, max_peers: 5, rate_limit_kbps: null, relays: [], stuns: [] },
  vip_user: { max_connections: 0, max_publish_ports: 0, max_peers: 10, rate_limit_kbps: null, relays: [], stuns: [] },
  enterprise_user: { max_connections: 0, max_publish_ports: 0, max_peers: 0, rate_limit_kbps: null, relays: [], stuns: [] },
}

const COMMAND_LABELS: Record<CommandKind, string> = {
  blacklist_add: 'Add to blacklist',
  blacklist_remove: 'Remove from blacklist',
  blacklist_list: 'List blacklist',
}

interface NavEntry {
  tab: TabId
  label: string
  adminOnly: boolean
}

const NAV: NavEntry[] = [
  { tab: 'peers', label: 'Peers', adminOnly: false },
  { tab: 'signals', label: 'Signals', adminOnly: true },
  { tab: 'users', label: 'Users', adminOnly: true },
  { tab: 'profile', label: 'Profile', adminOnly: false },
  { tab: 'policy', label: 'Policy Settings', adminOnly: false },
  { tab: 'branding', label: 'Branding', adminOnly: false },
]

export default function App() {
  const [activeTab, setActiveTab] = useState<TabId>('peers')
  const [pollingHealthy, setPollingHealthy] = useState(true)
  const [peers, setPeers] = useState<Peer[]>([])
  // 集群全景：已登记 Signal 节点与系统用户（各自独立轮询，缺席不拖垮主面板）。
  const [signals, setSignals] = useState<SignalNode[]>([])
  const [users, setUsers] = useState<User[]>([])
  const [myProfile, setMyProfile] = useState<User | null>(null)
  const [editingPolicyKind, setEditingPolicyKind] = useState<PolicyKind>('free_user')
  const [policies, setPolicies] = useState<Record<PolicyKind, PolicyState>>(DEFAULT_POLICIES)

  // —— 每 Peer 的管理命令面板：经 /api/v1/peers/command 下发，由目标 Peer
  const [commandModal, setCommandModal] = useState<CommandModalState>({
    open: false,
    peerId: '',
    command: 'blacklist_list',
    target: '',
  })
  const [commandBusyByPeer, setCommandBusyByPeer] = useState<Record<string, boolean>>({})
  const [commandError, setCommandError] = useState('')
  const [commandLogs, setCommandLogs] = useState<Record<string, CommandLogEntry[]>>({})
  const busyRef = useRef<Record<string, boolean>>({})

  const editingPolicyKindRef = useRef<PolicyKind>(editingPolicyKind)
  editingPolicyKindRef.current = editingPolicyKind

  // —— 会话与权限 ——
  const [auth, setAuth] = useState<AuthState>({ status: 'checking' })
  // poll 的 useCallback([]) 会捕获首次渲染的值；用 ref 让定时器拿到最新角色。
  const adminRef = useRef(false)

  const handleLoggedIn = useCallback((session: AuthSession) => {
    adminRef.current = isAdminRole(session.role)
    setAuth({ status: 'authenticated', session, warning: '' })
    setActiveTab('peers')
  }, [])

  const handleLogout = useCallback(() => {
    clearSession()
    adminRef.current = false
    setAuth({ status: 'anonymous', notice: '' })
  }, [])

  const handleSessionExpired = useCallback(() => {
    clearSession()
    adminRef.current = false
    setAuth(prev =>
      prev.status === 'authenticated'
        ? { status: 'anonymous', notice: t('Your session has expired. Please sign in again.') }
        : prev,
    )
  }, [])

  useEffect(() => {
    let cancelled = false
    void restore().then(result => {
      if (cancelled) return
      if (result.status === 'authenticated') {
        adminRef.current = isAdminRole(result.session.role)
        setAuth({ status: 'authenticated', session: result.session, warning: '' })
      } else if (result.status === 'signed-out') {
        setAuth({ status: 'anonymous', notice: '' })
      } else {
        adminRef.current = isAdminRole(result.session.role)
        setAuth({ status: 'authenticated', session: result.session, warning: result.reason })
      }
    })
    return () => {
      cancelled = true
    }
  }, [])

  useEffect(() => {
    onSessionExpired(handleSessionExpired)
    return () => onSessionExpired(null)
  }, [handleSessionExpired])

  const signedIn = auth.status === 'authenticated'
  const isAdmin = signedIn && isAdminRole(auth.session.role)
  // Peers/断开/管理：普通用户也可以操作**自己名下**的 Peer，归属校验在服务端。
  const canManagePeers = signedIn

  const poll = useCallback(async () => {
    const kind = editingPolicyKindRef.current

    try {
      // 服务端按会话角色裁剪：管理员看到全部，普通用户只看到自己名下。
      const data = await fetchJson<unknown>('/api/v1/peers')
      setPeers(prev => (Array.isArray(data) ? (data as Peer[]) : prev))
      setPollingHealthy(true)
    } catch {
      setPollingHealthy(false)
    }

    try {
      const profile = await getMyProfile()
      setMyProfile(profile.user ?? null)
    } catch {
      /* 保留上一次快照 */
    }

    if (adminRef.current) {
      try {
        const data = await fetchJson<PolicyResponse>('/api/v1/policy', {
          'X-User-Type': kind,
        })
        setPolicies(prev => ({
          ...prev,
          [kind]: {
            ...prev[kind],
            max_connections: data.max_connections,
            max_publish_ports: data.max_publish_ports,
            rate_limit_kbps: data.rate_limit_kbps,
            relays: (data.relays || []).map(r => ({
              url: r.url,
              username: r.username,
              credential: r.credential,
            })),
            stuns: (data.stuns || []).map(s => ({ url: s.url })),
          },
        }))
        setPollingHealthy(true)
      } catch {
        setPollingHealthy(false)
      }

      try {
        const data = await fetchJson<unknown>('/api/v1/signals')
        setSignals(prev => (Array.isArray(data) ? (data as SignalNode[]) : prev))
      } catch {
        /* 保留上一次快照 */
      }

      try {
        const data = await fetchJson<MaxPeersResponse>('/api/v1/policy/max-peers')
        setPolicies(prev => ({
          ...prev,
          no_user: { ...prev.no_user, max_peers: data.no_user ?? 0 },
          free_user: { ...prev.free_user, max_peers: data.free_user ?? 5 },
          vip_user: { ...prev.vip_user, max_peers: data.vip_user ?? 10 },
          enterprise_user: { ...prev.enterprise_user, max_peers: data.enterprise_user ?? 0 },
        }))
      } catch {
        /* 保留上一次快照 */
      }

      try {
        const data = await fetchJson<unknown>('/api/v1/users')
        setUsers(prev => (Array.isArray(data) ? (data as User[]) : prev))
      } catch {
        /* 保留上一次快照 */
      }
    }
  }, [])

  // 未登录时不发起任何轮询；登出即停表。
  useEffect(() => {
    if (!signedIn) return
    void poll()
    const timer = setInterval(poll, 5000)
    return () => clearInterval(timer)
  }, [poll, signedIn])

  // —— 门禁 ——
  if (auth.status === 'checking') {
    return (
      <div className="min-h-screen flex items-center justify-center">
        <div className="text-sm text-zinc-400">
          <span className="inline-block animate-spin mr-1">◌</span>
          {t('Verifying sign-in status…')}
        </div>
      </div>
    )
  }

  if (auth.status === 'anonymous') {
    return <LoginPage notice={auth.notice} onLoggedIn={handleLoggedIn} />
  }

  const session = auth.session

  function selectPolicyKind(kind: PolicyKind) {
    editingPolicyKindRef.current = kind
    setEditingPolicyKind(kind)
    void poll()
  }

  async function savePolicy() {
    if (!isAdmin) return
    const kind = editingPolicyKind
    try {
      const data = await postJson<{ policy: PolicyResponse }>('/api/v1/policy', {
        user_type: kind,
        max_connections: Number(policies[kind].max_connections) || 0,
        max_publish_ports: Number(policies[kind].max_publish_ports) || 0,
        rate_limit_kbps: policies[kind].rate_limit_kbps,
        relays: policies[kind].relays,
        stuns: policies[kind].stuns,
      })
      setPolicies(prev => ({
        ...prev,
        [kind]: {
          ...prev[kind],
          max_connections: data.policy.max_connections,
          max_publish_ports: data.policy.max_publish_ports,
          rate_limit_kbps: data.policy.rate_limit_kbps,
          relays: (data.policy.relays || []).map(r => ({
            url: r.url,
            username: r.username,
            credential: r.credential,
          })),
          stuns: (data.policy.stuns || []).map(s => ({ url: s.url })),
        },
      }))
      if (kind !== 'no_user') {
        const maxPeers = Math.max(0, Math.floor(Number(policies[kind].max_peers) || 0))
        await putJson('/api/v1/policy/max-peers', { user_type: kind, max_peers: maxPeers })
        setPolicies(prev => ({ ...prev, [kind]: { ...prev[kind], max_peers: maxPeers } }))
      }
    } catch (error) {
      console.error('保存策略失败', error)
    }
  }

  async function disconnectPeer(peer: Peer) {
    if (!canManagePeers) return
    try {
      await postJson('/api/v1/peers/disconnect', { peer_id: peer.peer_id })
      setPeers(prev =>
        prev.map(p => (p.peer_id === peer.peer_id ? { ...p, status: 'Offline' } : p)),
      )
    } catch (error) {
      console.error('断开失败', error)
    }
  }

  async function batchDeletePeers(peerIds: string[]) {
    if (!isAdmin) return
    try {
      await postJson('/api/v1/peers/batch-delete', { peer_ids: peerIds })
      await poll()
    } catch (error) {
      console.error('批量删除节点失败', error)
    }
  }

  async function batchDeleteUsers(accounts: string[]) {
    if (!isAdmin) return
    try {
      await postJson('/api/v1/users/batch-delete', { accounts })
      await poll()
    } catch (error) {
      console.error('批量删除用户失败', error)
    }
  }

  async function setUsersDisabled(accounts: string[], disabled: boolean) {
    if (!isAdmin) return
    try {
      await postJson(disabled ? '/api/v1/users/disable' : '/api/v1/users/enable', { accounts })
      await poll()
    } catch (error) {
      console.error(disabled ? '禁用用户失败' : '启用用户失败', error)
    }
  }

  function openCommandModal(peer: Peer) {
    if (!canManagePeers) return
    setCommandError('')
    setCommandModal({ open: true, peerId: peer.peer_id, command: 'blacklist_list', target: '' })
  }

  function closeCommandModal() {
    setCommandModal(prev => ({ ...prev, open: false }))
  }

  function updateCommandModal(patch: Partial<CommandModalState>) {
    setCommandModal(prev => ({ ...prev, ...patch }))
  }

  function appendCommandLog(peerId: string, ok: boolean, title: string, detail: string) {
    const entry: CommandLogEntry = { time: new Date().toLocaleTimeString(), ok, title, detail }
    setCommandLogs(prev => {
      const list = prev[peerId] || []
      return { ...prev, [peerId]: [entry, ...list].slice(0, 50) }
    })
  }

  async function runCommand() {
    const modal = commandModal
    const peerId = modal.peerId
    if (busyRef.current[peerId]) return
    const needsTarget = modal.command !== 'blacklist_list'
    if (needsTarget && !(modal.target || '').trim()) {
      setCommandError(t('Enter the target Peer ID'))
      return
    }
    busyRef.current[peerId] = true
    setCommandBusyByPeer(prev => ({ ...prev, [peerId]: true }))
    setCommandError('')
    const title = t(COMMAND_LABELS[modal.command] || modal.command)
    try {
      const data = await postJson<CommandResult>('/api/v1/peers/command', {
        peer_id: peerId,
        command: modal.command,
        args: needsTarget ? [modal.target.trim()] : [],
      })
      appendCommandLog(peerId, data.success, title, data.result || data.message || '')
    } catch (error) {
      const message = errorMessage(error)
      setCommandError(message)
      appendCommandLog(peerId, false, title, message)
    } finally {
      busyRef.current[peerId] = false
      setCommandBusyByPeer(prev => ({ ...prev, [peerId]: false }))
    }
  }

  const onlinePeers = peers.filter(p => p.status === 'Online').length
  const activeServices = peers
    .filter(p => p.status === 'Online')
    .flatMap(p => p.services || []).length
  const statCards: { title: string; value: string | number }[] = [
    { title: t('Online peers'), value: onlinePeers },
    { title: t('Active published service ports'), value: activeServices },
    { title: t('Current user'), value: myProfile?.account || session.username || '—' },
  ]

  // 管理员走「用户管理」+「Signal 集群」；普通用户走「用户信息」，且看不到
  const nav = NAV.filter(entry => {
    if (entry.adminOnly) return isAdmin
    if (entry.tab === 'users') return isAdmin
    if (entry.tab === 'profile') return !isAdmin
    return true
  })
  const currentNav = nav.find(entry => entry.tab === activeTab) ?? nav[0]

  function tabClass(tab: TabId) {
    return activeTab === tab
      ? 'px-3 py-2 rounded-lg bg-zinc-800/80 text-white'
      : 'px-3 py-2 rounded-lg text-zinc-400 hover:text-zinc-200'
  }

  return (
    <div>
      <header className="sticky top-0 z-10 bg-zinc-900/90 border-b border-zinc-800 backdrop-blur">
        <div className="max-w-7xl mx-auto px-4 py-3 flex items-center justify-between">
                    <div className="flex items-center justify-center gap-2">
            <img src="/favicon-192x192.png" alt="TaroMesh" className="h-8 w-8 rounded-lg" />
            <div className="text-lg font-semibold tracking-wide">TaroMesh Control Plane</div>
          </div>
          <div className="flex items-center gap-2 text-xs">
            <span
              className={`w-2 h-2 rounded-full ${pollingHealthy ? 'bg-emerald-400' : 'bg-amber-400'}`}
            />
            <span>{pollingHealthy ? 'Live' : t('Demo/Offline')}</span>
            <span className="ml-2 text-zinc-400">{session.username || t('Unnamed account')}</span>
            <span
              className={`rounded-full px-2 py-1 ${isAdmin ? 'bg-amber-950 text-amber-300' : 'bg-zinc-800 text-zinc-300'}`}
            >
              {myProfile?.role || session.role || t('Unknown role')}
            </span>
            {myProfile?.vip_days_left != null ? (
              <span className="rounded-full bg-emerald-950 px-2 py-1 text-emerald-300">
                {t('VIP · {days} days', { days: myProfile.vip_days_left })}
              </span>
            ) : null}
            <button
              onClick={handleLogout}
              title={t('Clear local sign-in state (taromesh.auth)')}
              className="ml-1 rounded-md border border-zinc-700 px-2 py-1 text-zinc-300 hover:bg-zinc-800"
            >
              {t('Sign out')}
            </button>
          </div>
        </div>
      </header>

      <main className="max-w-7xl mx-auto p-4">
        {auth.warning && (
          <div className="mb-4 rounded-md border border-zinc-800 bg-zinc-900 text-zinc-400 text-xs p-2">
            {t(
              'Could not verify sign-in status ({reason}); local session kept. If the server has cleared the token, refreshing returns to the sign-in page.',
              { reason: auth.warning },
            )}
          </div>
        )}

        <section className="grid grid-cols-1 md:grid-cols-3 gap-4 mb-8">
          {statCards.map(card => (
            <div key={card.title} className="bg-zinc-900 border border-zinc-800 rounded-xl p-4">
              <div className="text-zinc-400 text-sm">{card.title}</div>
              <div className="mt-2 text-2xl font-semibold">{card.value}</div>
            </div>
          ))}
        </section>

        <nav className="flex flex-wrap gap-2 border-b border-zinc-800 mb-6" aria-label="pages">
          {nav.map(entry => (
            <button key={entry.tab} onClick={() => setActiveTab(entry.tab)} className={tabClass(entry.tab)}>
              {t(entry.label)}
            </button>
          ))}
        </nav>

        <PeersSection
          visible={currentNav?.tab === 'peers'}
          canWrite={canManagePeers}
          canDelete={isAdmin}
          peers={peers}
          onDisconnect={disconnectPeer}
          onOpenCommand={openCommandModal}
          onBatchDelete={batchDeletePeers}
        />
        {isAdmin ? (
          <SignalsSection visible={activeTab === 'signals'} canWrite signals={signals} poll={poll} />
        ) : null}
        {isAdmin ? (
          <UsersSection
            visible={activeTab === 'users'}
            canWrite
            users={users}
            poll={poll}
            onBatchDelete={batchDeleteUsers}
            onSetDisabled={setUsersDisabled}
          />
        ) : null}
        {!isAdmin ? <ProfileSection visible={activeTab === 'profile'} /> : null}
        {isAdmin ? (
          <PolicySection
            visible={activeTab === 'policy'}
            canWrite
            policyKinds={POLICY_KINDS}
            editingPolicyKind={editingPolicyKind}
            policies={policies}
            onSelectKind={selectPolicyKind}
            onSetPolicies={setPolicies}
            onSave={savePolicy}
          />
        ) : (
          <MyPolicySection visible={activeTab === 'policy'} />
        )}
        <BrandingSection visible={activeTab === 'branding'} />

        {commandModal.open && (
          <CommandModal
            modal={commandModal}
            busy={!!commandBusyByPeer[commandModal.peerId]}
            error={commandError}
            logs={commandLogs[commandModal.peerId] || []}
            onClose={closeCommandModal}
            onChange={updateCommandModal}
            onRun={runCommand}
          />
        )}
      </main>
    </div>
  )
}
