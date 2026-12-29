import { useEffect, useState } from 'react'
import { errorMessage, getMyProfile, updateMyProfile } from '../api'
import type { User } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
}

/**
 * 普通用户的「用户信息」页（需求 #4）。
 *
 * 只能修改邮箱、手机号与口令；**角色与用户名不可改**——服务端请求体里
 * 根本没有这两个字段，前端也不渲染它们。
 */
export default function ProfileSection({ visible }: Props) {
  const [user, setUser] = useState<User | null>(null)
  const [email, setEmail] = useState('')
  const [phone, setPhone] = useState('')
  const [password, setPassword] = useState('')
  const [currentPassword, setCurrentPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null)

  const load = async () => {
    try {
      const data = await getMyProfile()
      setUser(data.user)
      setEmail(data.user.email || '')
      setPhone(data.user.phone || '')
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    }
  }

  useEffect(() => {
    if (visible) void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visible])

  const save = async () => {
    setBusy(true)
    setNotice(null)
    try {
      const data = await updateMyProfile({
        email,
        phone,
        password: password || undefined,
        current_password: password ? currentPassword || undefined : undefined,
      })
      setUser(data.user)
      setPassword('')
      setCurrentPassword('')
      setNotice({ ok: true, text: t('Profile updated. If you changed the password, use the new one at next sign-in.') })
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    } finally {
      setBusy(false)
    }
  }

  const vipDays = user?.vip_days_left
  const role = (user?.role || '').toLowerCase()
  const isVip = role === 'vip' || role === 'admin' || role === 'system' || role === 'enterprise'

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">{t('Endpoint: /api/v1/account/profile')}</div>

      <div className="mb-4 flex flex-wrap items-center gap-2 text-sm">
        <span className="text-zinc-400">{t('Account')}</span>
        <span className="font-mono">{user?.account || '—'}</span>
        <span className="text-zinc-400">{t('Role')}</span>
        <span className={`rounded-full px-2 py-0.5 text-xs ${isVip ? 'bg-emerald-950 text-emerald-300' : 'bg-zinc-800 text-zinc-300'}`}>
          {user?.role ? t(user.role) : '—'}
        </span>
        {isVip && vipDays != null ? (
          <span className="rounded-full bg-amber-950 px-2 py-0.5 text-xs text-amber-300">
            {t('VIP {days} days left', { days: vipDays })}
          </span>
        ) : null}
      </div>

      <form
        onSubmit={e => {
          e.preventDefault()
          void save()
        }}
        className="grid grid-cols-1 md:grid-cols-2 gap-4"
      >
        <label className="flex flex-col gap-1 text-sm">
          {t('Email (for password recovery)')}
          <input
            value={email}
            onChange={e => setEmail(e.target.value)}
            type="email"
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Phone')}
          <input
            value={phone}
            onChange={e => setPhone(e.target.value)}
            type="text"
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('New password (leave blank to keep current)')}
          <input
            value={password}
            onChange={e => setPassword(e.target.value)}
            type="password"
            placeholder={t('At least 6 characters')}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Current password (required when changing password)')}
          <input
            value={currentPassword}
            onChange={e => setCurrentPassword(e.target.value)}
            type="password"
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
          />
        </label>
        <div className="md:col-span-2 flex items-center gap-3">
          <button
            disabled={busy}
            className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-50"
          >
            {busy ? t('Saving…') : t('Save profile')}
          </button>
          {notice ? (
            <span className={`text-xs ${notice.ok ? 'text-emerald-400' : 'text-rose-400'}`}>
              {notice.text}
            </span>
          ) : null}
        </div>
      </form>
    </section>
  )
}
