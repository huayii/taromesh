import type { MouseEvent } from 'react'
import type { CommandKind, CommandLogEntry, CommandModalState } from '../types'
import { t } from '../i18n'

interface Props {
  modal: CommandModalState
  /** 当前弹窗对应 Peer 的忙碌状态（按 Peer 分键，不影响其它 Peer）。 */
  busy: boolean
  error: string
  logs: CommandLogEntry[]
  onClose: () => void
  onChange: (patch: Partial<CommandModalState>) => void
  onRun: () => void
}

export default function CommandModal({ modal, busy, error, logs, onClose, onChange, onRun }: Props) {
  function backdropClick(event: MouseEvent<HTMLDivElement>) {
    if (event.target === event.currentTarget) onClose()
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60" onClick={backdropClick}>
      <div className="w-full max-w-xl mx-4 rounded-xl border border-zinc-700 bg-zinc-900 p-4 shadow-xl">
        <div className="flex items-center justify-between mb-3">
          <div className="text-sm">
            {t('Peer management: ')}
            <span className="font-mono">{modal.peerId}</span>
          </div>
          <button onClick={onClose} className="text-xs text-zinc-400 hover:text-zinc-200">
            {t('Close')}
          </button>
        </div>

        <div className="flex flex-wrap items-end gap-2 mb-3">
          <label className="flex flex-col gap-1 text-sm">
            {t('Command')}
            <select
              value={modal.command}
              onChange={e => onChange({ command: e.target.value as CommandKind })}
              className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
            >
              <option value="blacklist_add">{t('Add to blacklist')}</option>
              <option value="blacklist_remove">{t('Remove from blacklist')}</option>
              <option value="blacklist_list">{t('List blacklist')}</option>
            </select>
          </label>
          {modal.command !== 'blacklist_list' && (
            <label className="flex-1 min-w-48 flex flex-col gap-1 text-sm">
              {t('Target Peer ID')}
              <input
                value={modal.target}
                onChange={e => onChange({ target: e.target.value })}
                type="text"
                placeholder={t('peer_id to blacklist/unblacklist')}
                className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none"
              />
            </label>
          )}
          <button
            onClick={onRun}
            disabled={busy}
            className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-40"
          >
            {busy && <span className="inline-block animate-spin mr-1">◌</span>}
            {busy ? t('Running…') : t('Run command')}
          </button>
        </div>
        {error && <div className="mb-3 rounded-md bg-rose-950 text-rose-300 text-xs p-2">{error}</div>}

        <div className="text-xs text-zinc-400 mb-1">{t('Command log (this peer)')}</div>
        <div className="h-56 overflow-y-auto rounded-md border border-zinc-800 bg-zinc-950 p-2 font-mono text-xs space-y-1">
          {!logs.length && <div className="text-zinc-600">{t('No records yet: results appear here after you run a command.')}</div>}
          {logs.map((entry, index) => (
            <div key={index}>
              <span className={entry.ok ? 'text-emerald-300' : 'text-rose-300'}>
                {`[${entry.time}] ${entry.title} — ${entry.ok ? t('Success') : t('Failed')}`}
              </span>
              <div className="whitespace-pre-wrap text-zinc-200">{entry.detail}</div>
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}
