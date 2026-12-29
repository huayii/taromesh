import type { Dispatch, SetStateAction } from 'react'
import type { PolicyKind, PolicyState, Relay, Stun } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
  /** 是否为管理员：非管理员只读，全部输入框与保存按钮禁用。 */
  canWrite: boolean
  policyKinds: PolicyKind[]
  editingPolicyKind: PolicyKind
  policies: Record<PolicyKind, PolicyState>
  onSelectKind: (kind: PolicyKind) => void
  onSetPolicies: Dispatch<SetStateAction<Record<PolicyKind, PolicyState>>>
  onSave: () => void | Promise<void>
}

export default function PolicySection({
  visible,
  canWrite,
  policyKinds,
  editingPolicyKind,
  policies,
  onSelectKind,
  onSetPolicies,
  onSave,
}: Props) {
  const kind = editingPolicyKind
  const policy = policies[kind]
  const noAdmin = canWrite ? undefined : t('Admin permission required')

  function patchPolicy(patch: Partial<PolicyState>) {
    onSetPolicies(prev => ({ ...prev, [kind]: { ...prev[kind], ...patch } }))
  }

  function setNumericField(field: 'max_connections' | 'max_publish_ports' | 'max_peers', raw: string) {
    patchPolicy({ [field]: toNumberish(raw) } as Partial<PolicyState>)
  }

  /** 限速：空 = 不限速（下发 null，落库 NULL），0 = 封禁，其它为正的 kbps。 */
  function setRateLimit(raw: string) {
    const trimmed = raw.trim()
    patchPolicy({ rate_limit_kbps: trimmed === '' ? null : Math.max(0, Math.floor(Number(trimmed) || 0)) })
  }

  function addRelay() {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: { ...prev[kind], relays: [...prev[kind].relays, { url: '', username: '', credential: '' }] },
    }))
  }

  function removeRelay(index: number) {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: { ...prev[kind], relays: prev[kind].relays.filter((_, i) => i !== index) },
    }))
  }

  function updateRelay(index: number, field: keyof Relay, value: string) {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: {
        ...prev[kind],
        relays: prev[kind].relays.map((relay, i) => (i === index ? { ...relay, [field]: value } : relay)),
      },
    }))
  }

  function addStun() {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: { ...prev[kind], stuns: [...prev[kind].stuns, { url: '' }] },
    }))
  }

  function removeStun(index: number) {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: { ...prev[kind], stuns: prev[kind].stuns.filter((_, i) => i !== index) },
    }))
  }

  function updateStun(index: number, value: string) {
    onSetPolicies(prev => ({
      ...prev,
      [kind]: {
        ...prev[kind],
        stuns: prev[kind].stuns.map((stun: Stun, i) => (i === index ? { ...stun, url: value } : stun)),
      },
    }))
  }

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">{t('Polling endpoint: /api/v1/policy')}</div>
      <div className="flex flex-wrap gap-2 mb-6">
        {policyKinds.map(policyKind => (
          <button
            key={policyKind}
            onClick={() => onSelectKind(policyKind)}
            className={`rounded-lg border px-3 py-1 text-sm ${
              kind === policyKind ? 'bg-zinc-700 border-zinc-700' : 'bg-transparent border-zinc-700 text-zinc-400'
            }`}
          >
            {policyLabel(policyKind)}
          </button>
        ))}
      </div>

      <form
        onSubmit={e => {
          e.preventDefault()
          void onSave()
        }}
        className="grid grid-cols-1 md:grid-cols-3 gap-4"
      >
        <label className="flex flex-col gap-1 text-sm">
          {t('Max connections (0 = unlimited)')}
          <input
            value={String(policy.max_connections)}
            onChange={e => setNumericField('max_connections', e.target.value)}
            type="number"
            min={0}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Max publish ports (official Server only; 0 = unlimited)')}
          <input
            value={String(policy.max_publish_ports)}
            onChange={e => setNumericField('max_publish_ports', e.target.value)}
            type="number"
            min={0}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Bound peers per user (0 = unlimited)')}
          <input
            value={kind === 'no_user' ? '0' : String(policy.max_peers)}
            onChange={e => setNumericField('max_peers', e.target.value)}
            type="number"
            min={0}
            max={100000}
            disabled={!canWrite || kind === 'no_user'}
            title={kind === 'no_user' ? t('no_user is fixed at 0 and cannot be modified') : noAdmin}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
          {kind === 'no_user' ? (
            <span className="text-xs text-zinc-500">{t('no_user is fixed at 0 and cannot be modified')}</span>
          ) : null}
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Rate limit (kbps; blank = unlimited, 0 = blocked)')}
          <input
            value={policy.rate_limit_kbps == null ? '' : String(policy.rate_limit_kbps)}
            onChange={e => setRateLimit(e.target.value)}
            type="number"
            min={0}
            placeholder={t('Unlimited')}
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>

        {/* Relay Servers：TURN/TURNS 中继，UDP 打洞失败时的降级通道。 */}
        <div className="md:col-span-3 border-t border-zinc-800 pt-4">
          <div className="flex items-center justify-between mb-2">
            <div className="text-sm font-medium">{t('Relay Servers (TURN / TURNS)')}</div>
            <button
              type="button"
              onClick={addRelay}
              disabled={!canWrite}
              title={noAdmin}
              className="rounded-md border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 disabled:hover:bg-transparent"
            >
              {t('+ Add relay')}
            </button>
          </div>
          {policy.relays.map((relay, index) => (
            <div
              key={`relay-${index}`}
              className="grid grid-cols-1 md:grid-cols-4 gap-2 mb-2 items-end"
            >
              <label className="flex flex-col gap-1 text-xs text-zinc-400">
                {t('URL (turn:host:3478?transport=udp)')}
                <input
                  value={relay.url ?? ''}
                  onChange={e => updateRelay(index, 'url', e.target.value)}
                  type="text"
                  placeholder="turn:host:3478?transport=udp"
                  disabled={!canWrite}
                  className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none disabled:opacity-50"
                />
              </label>
              <label className="flex flex-col gap-1 text-xs text-zinc-400">
                Username
                <input
                  value={relay.username ?? ''}
                  onChange={e => updateRelay(index, 'username', e.target.value)}
                  type="text"
                  placeholder={t('Username (optional)')}
                  disabled={!canWrite}
                  className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none disabled:opacity-50"
                />
              </label>
              <label className="flex flex-col gap-1 text-xs text-zinc-400">
                Credential
                <input
                  value={relay.credential ?? ''}
                  onChange={e => updateRelay(index, 'credential', e.target.value)}
                  type="password"
                  placeholder={t('Credential (optional)')}
                  disabled={!canWrite}
                  className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none disabled:opacity-50"
                />
              </label>
              <button
                type="button"
                onClick={() => removeRelay(index)}
                disabled={!canWrite}
                title={noAdmin}
                className="rounded-md border border-zinc-700 px-2 py-2 text-xs text-red-400 hover:bg-zinc-800 disabled:opacity-40 disabled:hover:bg-transparent"
              >
                {t('Remove this relay')}
              </button>
            </div>
          ))}
          {!policy.relays.length && (
            <div className="text-xs text-zinc-500 mb-2">
              {t('No relay servers: if hole punching fails, connections fall back to direct or fail.')}
            </div>
          )}
        </div>

        {/* STUN Servers：公网映射（Srflx）探测列表，影响 ICE 选路质量。 */}
        <div className="md:col-span-3 border-t border-zinc-800 pt-4">
          <div className="flex items-center justify-between mb-2">
            <div className="text-sm font-medium">{t('STUN Servers (public mapping detection)')}</div>
            <button
              type="button"
              onClick={addStun}
              disabled={!canWrite}
              title={noAdmin}
              className="rounded-md border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-40 disabled:hover:bg-transparent"
            >
              {t('+ Add STUN')}
            </button>
          </div>
          {policy.stuns.map((stun, index) => (
            <div key={`stun-${index}`} className="grid grid-cols-1 md:grid-cols-4 gap-2 mb-2 items-end">
              <label className="flex flex-col gap-1 text-xs text-zinc-400">
                {t('URL (stun:host:3478)')}
                <input
                  value={stun.url ?? ''}
                  onChange={e => updateStun(index, e.target.value)}
                  type="text"
                  placeholder="stun:host:3478"
                  disabled={!canWrite}
                  className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm outline-none disabled:opacity-50"
                />
              </label>
              <div></div>
              <div></div>
              <button
                type="button"
                onClick={() => removeStun(index)}
                disabled={!canWrite}
                title={noAdmin}
                className="rounded-md border border-zinc-700 px-2 py-2 text-xs text-red-400 hover:bg-zinc-800 disabled:opacity-40 disabled:hover:bg-transparent"
              >
                {t('Remove this STUN')}
              </button>
            </div>
          ))}
          {!policy.stuns.length && (
            <div className="text-xs text-zinc-500 mb-2">
              {t('No STUN servers (saving an empty list is rejected by the server, which falls back to defaults).')}
            </div>
          )}
        </div>

        <div className="md:col-span-3">
          <button
            disabled={!canWrite}
            title={noAdmin}
            className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-40 disabled:hover:bg-emerald-700"
          >
            {t('Save policy')}
          </button>
          <span className="ml-3 text-xs text-zinc-500">
            {t('Saved to SQLite (TAROMESH_DB) and survives restarts; blank means unlimited.')}
          </span>
        </div>
      </form>
    </section>
  )
}

function policyLabel(kind: PolicyKind): string {
  switch (kind) {
    case 'no_user':
      return t('Guest (no_user)')
    case 'free_user':
      return t('Free user (free_user)')
    case 'vip_user':
      return t('VIP user (vip_user)')
    case 'enterprise_user':
      return t('Enterprise user (enterprise_user)')
  }
}

/** 与 Vue `v-model.number` 一致：parseFloat 出数字就存数字，否则保留原文。 */
function toNumberish(value: string): number | string {
  const n = parseFloat(value)
  return isNaN(n) ? value : n
}
