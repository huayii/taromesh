import { useEffect, useState } from 'react'
import { errorMessage, getMyPolicy, saveMyPolicy } from '../api'
import type { Relay, Stun } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
}

/**
 * 普通用户的 Policy 页（需求 #4）：只能维护自己的 Relay / STUN。
 *
 * 角色配额（最大连接数 / 最大发布端口 / 限速）**不显示**，由管理员按
 * 角色统一配置；服务端会在下一次 Peer 启动时下发。
 */
export default function MyPolicySection({ visible }: Props) {
  const [relays, setRelays] = useState<Relay[]>([])
  const [stuns, setStuns] = useState<Stun[]>([])
  const [role, setRole] = useState('')
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null)

  const load = async () => {
    try {
      const data = await getMyPolicy()
      setRelays(data.relays || [])
      setStuns(data.stuns || [])
      setRole(data.role)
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
      await saveMyPolicy({ relays, stuns })
      setNotice({
        ok: true,
        text: t('Saved. Online peers restart automatically to load the new settings; offline peers load them on next start.'),
      })
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    } finally {
      setBusy(false)
    }
  }

  const patchRelay = (index: number, patch: Partial<Relay>) =>
    setRelays(prev => prev.map((relay, i) => (i === index ? { ...relay, ...patch } : relay)))

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">
        {t(
          'Endpoint: /api/v1/account/policy (role {role}; quotas are configured by the admin per role and not shown here)',
          { role: role || '—' },
        )}
      </div>

      <div className="border-t border-zinc-800 pt-4">
        <div className="flex items-center justify-between mb-2">
          <div className="text-sm font-medium">{t('Relay Servers (TURN / TURNS)')}</div>
          <button
            type="button"
            onClick={() => setRelays(prev => [...prev, { url: '', username: '', credential: '' }])}
            className="rounded-md border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
          >
            {t('+ Add relay')}
          </button>
        </div>
        {relays.map((relay, index) => (
          <div key={`relay-${index}`} className="grid grid-cols-1 md:grid-cols-4 gap-2 mb-2 items-end">
            <label className="flex flex-col gap-1 text-xs text-zinc-400">
              URL
              <input
                value={relay.url ?? ''}
                onChange={e => patchRelay(index, { url: e.target.value })}
                placeholder="turn:host:3478?transport=udp"
                className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none"
              />
            </label>
            <label className="flex flex-col gap-1 text-xs text-zinc-400">
              Username
              <input
                value={relay.username ?? ''}
                onChange={e => patchRelay(index, { username: e.target.value })}
                className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none"
              />
            </label>
            <label className="flex flex-col gap-1 text-xs text-zinc-400">
              Credential
              <input
                value={relay.credential ?? ''}
                onChange={e => patchRelay(index, { credential: e.target.value })}
                type="password"
                className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none"
              />
            </label>
            <button
              type="button"
              onClick={() => setRelays(prev => prev.filter((_, i) => i !== index))}
              className="rounded-md border border-zinc-700 px-2 py-2 text-xs text-red-400 hover:bg-zinc-800"
            >
              {t('Remove this relay')}
            </button>
          </div>
        ))}
        {!relays.length && <div className="text-xs text-zinc-500 mb-2">{t('No relay servers.')}</div>}
      </div>

      <div className="mt-4 border-t border-zinc-800 pt-4">
        <div className="flex items-center justify-between mb-2">
          <div className="text-sm font-medium">{t('STUN Servers (public mapping detection)')}</div>
          <button
            type="button"
            onClick={() => setStuns(prev => [...prev, { url: '' }])}
            className="rounded-md border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
          >
            {t('+ Add STUN')}
          </button>
        </div>
        {stuns.map((stun, index) => (
          <div key={`stun-${index}`} className="grid grid-cols-1 md:grid-cols-4 gap-2 mb-2 items-end">
            <label className="flex flex-col gap-1 text-xs text-zinc-400">
              URL
              <input
                value={stun.url ?? ''}
                onChange={e =>
                  setStuns(prev =>
                    prev.map((item, i) => (i === index ? { ...item, url: e.target.value } : item)),
                  )
                }
                placeholder="stun:host:3478"
                className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none"
              />
            </label>
            <div></div>
            <div></div>
            <button
              type="button"
              onClick={() => setStuns(prev => prev.filter((_, i) => i !== index))}
              className="rounded-md border border-zinc-700 px-2 py-2 text-xs text-red-400 hover:bg-zinc-800"
            >
              {t('Remove this STUN')}
            </button>
          </div>
        ))}
        {!stuns.length && (
          <div className="text-xs text-zinc-500 mb-2">
            {t('No STUN servers (saving an empty list is rejected).')}
          </div>
        )}
      </div>

      <div className="mt-4 flex items-center gap-3">
        <button
          type="button"
          onClick={() => void save()}
          disabled={busy}
          className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-50"
        >
          {busy ? t('Saving…') : t('Save settings')}
        </button>
        {notice ? (
          <span className={`text-xs ${notice.ok ? 'text-emerald-400' : 'text-rose-400'}`}>
            {notice.text}
          </span>
        ) : null}
      </div>
    </section>
  )
}
