import { useState } from 'react'
import { deleteJson, postJson, putJson } from '../api'
import type { Numish, User } from '../types'
import { lang, t } from '../i18n'

interface Props {
  visible: boolean
  /** 是否为管理员：非管理员只读，创建/修改/删除按钮与表单禁用。 */
  canWrite: boolean
  users: User[]
  poll: () => Promise<void>
}

const ROLE_OPTIONS = ['System', 'Free', 'VIP', 'Admin']

export default function UsersSection({ visible, canWrite, users, poll }: Props) {
  // 新增/编辑用户：同一份表单复用；token 只在创建时回显一次。
  const [userFormMode, setUserFormMode] = useState<'add' | 'edit'>('add')
  const [userForm, setUserForm] = useState({
    account: '',
    email: '',
    phone: '',
    role: 'Free',
    vip_level: 0 as Numish,
    // 需求 #6：创建用户必须能设置登录口令，否则新用户无法登录。
    password: '',
    // VIP 有效期（天）；角色不是 VIP 时忽略。
    vip_days: 30 as Numish,
  })
  const [lastCreatedToken, setLastCreatedToken] = useState('')
  const [formError, setFormError] = useState('')

  function patchUserForm(patch: Partial<typeof userForm>) {
    setUserForm(prev => ({ ...prev, ...patch }))
  }

  function resetUserForm(clearToken = true) {
    setUserFormMode('add')
    setUserForm({
      account: '',
      email: '',
      phone: '',
      role: 'Free',
      vip_level: 0,
      password: '',
      vip_days: 30,
    })
    if (clearToken) setLastCreatedToken('')
  }

  async function saveUser() {
    if (!canWrite) return
    const account = (userForm.account || '').trim()
    setFormError('')
    if (!account) {
      setFormError(t('Account is required'))
      return
    }
    // 需求 #6：创建用户必须能设置登录口令，否则新用户无法登录。
    if (userFormMode !== 'edit' && (userForm.password || '').trim().length < 6) {
      setFormError(t('A login password of at least 6 characters is required when creating a user'))
      return
    }
    if (userForm.password && userForm.password.trim().length < 6) {
      setFormError(t('Password must be at least 6 characters'))
      return
    }
    const payload = {
      account,
      email: userForm.email || '',
      phone: userForm.phone || '',
      role: userForm.role,
      vip_level: Number(userForm.vip_level) || 0,
      vip_days: Number(userForm.vip_days) || 0,
      // 编辑时留空 = 不修改口令；创建时必须填写（后端会校验是否可登录）。
      ...(userForm.password ? { password: userForm.password } : {}),
    }
    try {
      if (userFormMode === 'edit') {
        await putJson('/api/v1/users', payload)
      } else {
        const created = await postJson<{ token?: string }>('/api/v1/users', payload)
        // token 只在创建时回显一次，这里暂存到界面提示用户保存。
        setLastCreatedToken(created.token || '')
      }
      resetUserForm(false)
      void poll()
    } catch (error) {
      console.error('保存用户失败', error)
    }
  }

  function editUser(user: User) {
    if (!canWrite) return
    setUserFormMode('edit')
    setUserForm({
      account: user.account,
      email: user.email || '',
      phone: user.phone || '',
      role: user.role,
      vip_level: user.vip_level,
      password: '',
      vip_days: user.vip_days_left && user.vip_days_left > 0 ? user.vip_days_left : 30,
    })
  }

  async function deleteUser(user: User) {
    if (!canWrite) return
    if (!window.confirm(t('Delete user {account}? Peer bindings will be removed too.', { account: user.account })))
      return
    try {
      await deleteJson(`/api/v1/users?account=${encodeURIComponent(user.account)}`)
      if (userFormMode === 'edit' && userForm.account === user.account) resetUserForm()
      void poll()
    } catch (error) {
      console.error('删除用户失败', error)
    }
  }

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">
        {t(
          'Polling endpoint: /api/v1/users (users, roles and linked peers; write path POST/PUT/DELETE /api/v1/users)',
        )}
      </div>

      <form
        onSubmit={e => {
          e.preventDefault()
          void saveUser()
        }}
        className="grid grid-cols-1 md:grid-cols-5 gap-3 mb-6 items-end border-b border-zinc-800 pb-4"
      >
        <label className="flex flex-col gap-1 text-sm">
          {t('Account')}
          <input
            value={userForm.account}
            onChange={e => patchUserForm({ account: e.target.value })}
            type="text"
            placeholder="alice"
            disabled={userFormMode === 'edit' || !canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Email')}
          <input
            value={userForm.email}
            onChange={e => patchUserForm({ email: e.target.value })}
            type="text"
            placeholder={t('Optional')}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Phone')}
          <input
            value={userForm.phone}
            onChange={e => patchUserForm({ phone: e.target.value })}
            type="text"
            placeholder={t('Optional')}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Role')}
          <select
            value={userForm.role}
            onChange={e => patchUserForm({ role: e.target.value })}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          >
            {ROLE_OPTIONS.map(role => (
              <option key={role} value={role}>
                {role}
              </option>
            ))}
          </select>
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('VIP level')}
          <input
            value={String(userForm.vip_level)}
            onChange={e => patchUserForm({ vip_level: toNumberish(e.target.value) })}
            type="number"
            min={0}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {userFormMode === 'edit'
            ? t('Login password (leave blank to keep)')
            : t('Login password')}
          <input
            value={userForm.password}
            onChange={e => patchUserForm({ password: e.target.value })}
            type="password"
            placeholder={t('At least 6 characters')}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('VIP validity (days)')}
          <input
            value={String(userForm.vip_days)}
            onChange={e => patchUserForm({ vip_days: toNumberish(e.target.value) })}
            type="number"
            min={1}
            disabled={!canWrite || userForm.role !== 'VIP'}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <button
          disabled={!canWrite}
          title={canWrite ? undefined : t('Admin permission required')}
          className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 md:col-span-1 disabled:opacity-40 disabled:hover:bg-emerald-700"
        >
          {userFormMode === 'edit' ? t('Save changes') : t('Create user')}
        </button>
        {userFormMode === 'edit' && (
          <button
            type="button"
            onClick={() => resetUserForm()}
            className="rounded-md border border-zinc-700 px-3 py-2 text-sm text-zinc-300 hover:bg-zinc-800"
          >
            {t('Cancel edit')}
          </button>
        )}
        {formError ? (
          <div className="md:col-span-5 text-xs text-rose-400">{formError}</div>
        ) : null}
        {lastCreatedToken && (
          <div className="md:col-span-5 text-xs text-amber-300 break-all">
            {t('Newly created binding credential (shown once; save it now): {token}', {
              token: lastCreatedToken,
            })}
          </div>
        )}
      </form>

      <div className="overflow-x-auto">
        <table className="w-full text-left border-collapse">
          <thead className="text-zinc-400 text-sm border-b border-zinc-800">
            <tr>
              <th className="py-2 pr-4">{t('Account')}</th>
              <th className="py-2 pr-4">{t('Email')}</th>
              <th className="py-2 pr-4">{t('Phone')}</th>
              <th className="py-2 pr-4">{t('Role')}</th>
              <th className="py-2 pr-4">{t('VIP level')}</th>
              <th className="py-2 pr-4">{t('VIP validity')}</th>
              <th className="py-2 pr-4">{t('Linked Peers')}</th>
              <th className="py-2 pr-4">{t('Actions')}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-zinc-800">
            {users.map(user => (
              <tr key={user.account}>
                <td className="py-3 pr-4">{user.account}</td>
                <td className="py-3 pr-4">{user.email || '—'}</td>
                <td className="py-3 pr-4">{user.phone || '—'}</td>
                <td className="py-3 pr-4">
                  <span className={`rounded-full px-2 py-1 text-xs ${roleClass(user.role)}`}>{user.role}</span>
                </td>
                <td className="py-3 pr-4">{user.vip_level}</td>
                <td className="py-3 pr-4 text-zinc-400">{formatVip(user)}</td>
                <td className="py-3 pr-4 text-zinc-400">{formatPeers(user.peers)}</td>
                <td className="py-3 pr-4">
                  <button
                    onClick={() => editUser(user)}
                    disabled={!canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="mr-2 rounded-md bg-zinc-700/80 px-2 py-1 text-xs hover:bg-zinc-600 disabled:opacity-40 disabled:hover:bg-zinc-700/80"
                  >
                    {t('Edit')}
                  </button>
                  <button
                    onClick={() => void deleteUser(user)}
                    disabled={!canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="rounded-md bg-rose-700/80 px-2 py-1 text-xs hover:bg-rose-600 disabled:opacity-40 disabled:hover:bg-rose-700/80"
                  >
                    {t('Delete')}
                  </button>
                </td>
              </tr>
            ))}
            {users.length === 0 && (
              <tr>
                <td colSpan={8} className="py-6 text-center text-zinc-500">
                  {t(
                    'No users yet (create one with the form above; peers with a token bind automatically on registration)',
                  )}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </section>
  )
}

/** 与 Vue `v-model.number` 一致：parseFloat 出数字就存数字，否则保留原文。 */
function toNumberish(value: string): number | string {
  const n = parseFloat(value)
  return isNaN(n) ? value : n
}

/** VIP 到期时间与剩余天数；非 VIP 显示 —。 */
function formatVip(user: User) {
  if (user.role !== 'VIP') return '—'
  if (user.vip_days_left != null) return t('{days} days left', { days: user.vip_days_left })
  if (user.vip_expires_at) return new Date(user.vip_expires_at * 1000).toLocaleString()
  return t('No expiry')
}

function formatPeers(peers?: { peer_id: string; status: string }[]) {
  if (!peers || peers.length === 0) return '—'
  return peers.map(p => `${p.peer_id} (${p.status})`).join(lang === 'zh' ? '、' : ', ')
}

function roleClass(role: string) {
  return (
    {
      Admin: 'bg-amber-950 text-amber-300',
      VIP: 'bg-emerald-950 text-emerald-300',
      System: 'bg-sky-950 text-sky-300',
      Free: 'bg-zinc-800 text-zinc-400',
    }[role] || 'bg-zinc-800 text-zinc-400'
  )
}
