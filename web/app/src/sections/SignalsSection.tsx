import { useState } from 'react'
import { deleteJson, postJson } from '../api'
import type { SignalNode } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
  /** 是否为管理员：非管理员只读，新增/修改/删除按钮禁用。 */
  canWrite: boolean
  signals: SignalNode[]
  poll: () => Promise<void>
}

export default function SignalsSection({ visible, canWrite, signals, poll }: Props) {
  // 新增/编辑节点：同一份表单复用，编辑时预填 id（id 不可改）。
  const [signalFormMode, setSignalFormMode] = useState<'add' | 'edit'>('add')
  const [signalForm, setSignalForm] = useState({ id: '', address: '' })

  function resetSignalForm() {
    setSignalFormMode('add')
    setSignalForm({ id: '', address: '' })
  }

  async function saveSignal() {
    if (!canWrite) return
    const id = (signalForm.id || '').trim()
    const address = (signalForm.address || '').trim()
    if (!id || !address) {
      console.error('Signal ID 与地址均不能为空')
      return
    }
    try {
      // 服务端按 id 判定新增或改地址；新增的节点初始 Offline。
      await postJson('/api/v1/signals', { id, address })
      resetSignalForm()
      void poll()
    } catch (error) {
      console.error('保存 Signal 节点失败', error)
    }
  }

  function editSignal(node: SignalNode) {
    if (!canWrite) return
    setSignalFormMode('edit')
    setSignalForm({ id: node.id, address: node.address })
  }

  async function deleteSignal(node: SignalNode) {
    if (!canWrite) return
    if (!window.confirm(t('Delete Signal node {id}?', { id: node.id }))) return
    try {
      await deleteJson(`/api/v1/signals?id=${encodeURIComponent(node.id)}`)
      if (signalFormMode === 'edit' && signalForm.id === node.id) resetSignalForm()
      void poll()
    } catch (error) {
      console.error('删除 Signal 节点失败', error)
    }
  }

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">
        {t(
          'Polling endpoint: /api/v1/signals (registered Signal node status and peer counts; write path POST/PUT/DELETE /api/v1/signals)',
        )}
      </div>

      <form
        onSubmit={e => {
          e.preventDefault()
          void saveSignal()
        }}
        className="grid grid-cols-1 md:grid-cols-4 gap-3 mb-6 items-end border-b border-zinc-800 pb-4"
      >
        <label className="flex flex-col gap-1 text-sm">
          Signal ID
          <input
            value={signalForm.id}
            onChange={e => setSignalForm(prev => ({ ...prev, id: e.target.value }))}
            type="text"
            placeholder="sig-1"
            disabled={signalFormMode === 'edit' || !canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Address (host:port)')}
          <input
            value={signalForm.address}
            onChange={e => setSignalForm(prev => ({ ...prev, address: e.target.value }))}
            type="text"
            placeholder="127.0.0.1:8081"
            disabled={!canWrite}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <button
          disabled={!canWrite}
          title={canWrite ? undefined : t('Admin permission required')}
          className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-40 disabled:hover:bg-emerald-700"
        >
          {signalFormMode === 'edit' ? t('Save changes') : t('Add node')}
        </button>
        {signalFormMode === 'edit' && (
          <button
            type="button"
            onClick={resetSignalForm}
            className="rounded-md border border-zinc-700 px-3 py-2 text-sm text-zinc-300 hover:bg-zinc-800"
          >
            {t('Cancel edit')}
          </button>
        )}
      </form>

      <div className="overflow-x-auto">
        <table className="w-full text-left border-collapse">
          <thead className="text-zinc-400 text-sm border-b border-zinc-800">
            <tr>
              <th className="py-2 pr-4">Signal ID</th>
              <th className="py-2 pr-4">{t('Address')}</th>
              <th className="py-2 pr-4">{t('Status')}</th>
              <th className="py-2 pr-4">{t('Peer count')}</th>
              <th className="py-2 pr-4">{t('Last sync')}</th>
              <th className="py-2 pr-4">{t('Actions')}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-zinc-800">
            {signals.map(node => (
              <tr key={node.id}>
                <td className="py-3 pr-4">{node.id}</td>
                <td className="py-3 pr-4">{node.address}</td>
                <td className="py-3 pr-4">
                  <span
                    className={`rounded-full px-2 py-1 text-xs ${
                      node.status === 'Online' ? 'bg-emerald-950 text-emerald-300' : 'bg-zinc-800 text-zinc-400'
                    }`}
                  >
                    {node.status}
                  </span>
                </td>
                <td className="py-3 pr-4">{node.peer_count}</td>
                <td className="py-3 pr-4 text-zinc-400">{formatSyncTime(node.last_sync_at)}</td>
                <td className="py-3 pr-4">
                  <button
                    onClick={() => editSignal(node)}
                    disabled={!canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="mr-2 rounded-md bg-zinc-700/80 px-2 py-1 text-xs hover:bg-zinc-600 disabled:opacity-40 disabled:hover:bg-zinc-700/80"
                  >
                    {t('Edit')}
                  </button>
                  <button
                    onClick={() => void deleteSignal(node)}
                    disabled={!canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="rounded-md bg-rose-700/80 px-2 py-1 text-xs hover:bg-rose-600 disabled:opacity-40 disabled:hover:bg-rose-700/80"
                  >
                    {t('Delete')}
                  </button>
                </td>
              </tr>
            ))}
            {signals.length === 0 && (
              <tr>
                <td colSpan={6} className="py-6 text-center text-zinc-500">
                  {t(
                    'No Signal nodes registered yet (add one with the form above, or seed via TAROMESH_SIGNAL_NODES).',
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

function formatSyncTime(unixSeconds?: number | null) {
  if (!unixSeconds) return t('Never')
  return new Date(unixSeconds * 1000).toLocaleString()
}
