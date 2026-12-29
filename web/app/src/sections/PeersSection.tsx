import { useEffect, useMemo, useState } from 'react'
import type { Peer } from '../types'
import { t } from '../i18n'
import { wildcardMatch } from '../filter'
import Pagination from '../components/Pagination'

interface Props {
  visible: boolean
  /** 是否为管理员：非管理员只读，断开/管理命令按钮禁用。 */
  canWrite: boolean
  /** 仅管理员可批量删除节点。 */
  canDelete?: boolean
  peers: Peer[]
  onDisconnect: (peer: Peer) => void
  onOpenCommand: (peer: Peer) => void
  onBatchDelete?: (peerIds: string[]) => Promise<void>
}

interface PeerFilters {
  peer_id: string
  account: string
  role: string
  status: string
  node_type: string
  os_name: string
  app_version: string
  mac_address: string
  keyword: string
}

const EMPTY_FILTERS: PeerFilters = {
  peer_id: '',
  account: '',
  role: '',
  status: '',
  node_type: '',
  os_name: '',
  app_version: '',
  mac_address: '',
  keyword: '',
}

export default function PeersSection({
  visible,
  canWrite,
  canDelete = false,
  peers,
  onDisconnect,
  onOpenCommand,
  onBatchDelete,
}: Props) {
  const [filters, setFilters] = useState<PeerFilters>(EMPTY_FILTERS)
  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)
  const [selected, setSelected] = useState<Set<string>>(new Set())
  const [busy, setBusy] = useState(false)

  function patchFilter(patch: Partial<PeerFilters>) {
    setFilters(prev => ({ ...prev, ...patch }))
    setPage(1)
    setSelected(new Set())
  }

  const filtered = useMemo(() => {
    const keyword = filters.keyword
    return peers.filter(peer => {
      if (!wildcardMatch(peer.peer_id, filters.peer_id)) return false
      if (!wildcardMatch(peer.account, filters.account)) return false
      if (
        filters.role.trim() &&
        !wildcardMatch(peer.role, filters.role) &&
        !wildcardMatch(peer.user_type, filters.role)
      )
        return false
      if (filters.status && peer.status !== filters.status) return false
      if (filters.node_type && peer.node_type !== filters.node_type) return false
      if (!wildcardMatch(peer.os_name, filters.os_name)) return false
      if (!wildcardMatch(peer.app_version, filters.app_version)) return false
      if (!wildcardMatch(peer.mac_address, filters.mac_address)) return false
      if (keyword.trim()) {
        const haystack = [
          peer.peer_id,
          peer.role,
          peer.user_type,
          peer.policy,
          peer.public_address,
          peer.status,
          peer.node_type,
          peer.account,
          peer.app_version,
          peer.os_name,
          peer.os_version,
          peer.mac_address,
        ]
          .join(' ')
        if (!wildcardMatch(haystack, keyword)) return false
      }
      return true
    })
  }, [peers, filters])

  const pages = Math.max(1, Math.ceil(filtered.length / pageSize))
  const currentPage = Math.min(page, pages)
  const pagePeers = filtered.slice((currentPage - 1) * pageSize, currentPage * pageSize)

  useEffect(() => {
    if (page > pages) setPage(pages)
  }, [page, pages])

  const pageIds = pagePeers.map(peer => peer.peer_id)
  const selectedOnPage = pageIds.filter(id => selected.has(id))
  const allChecked = pageIds.length > 0 && selectedOnPage.length === pageIds.length

  function toggle(id: string) {
    setSelected(prev => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  function toggleAll() {
    setSelected(prev => {
      const next = new Set(prev)
      if (allChecked) pageIds.forEach(id => next.delete(id))
      else pageIds.forEach(id => next.add(id))
      return next
    })
  }

  async function deleteSelected() {
    if (!onBatchDelete || selectedOnPage.length === 0 || busy) return
    const ok = window.confirm(
      t('Delete {count} selected peers? Online devices will be notified to clear sign-in information.', {
        count: selectedOnPage.length,
      }),
    )
    if (!ok) return
    setBusy(true)
    try {
      await onBatchDelete(selectedOnPage)
      setSelected(new Set())
    } finally {
      setBusy(false)
    }
  }

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">
        {t('Polling endpoint: /api/v1/peers (supports * wildcard filtering and pagination)')}
      </div>

      <div className="mb-4 grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-2">
        <FilterInput label="Peer ID" value={filters.peer_id} onChange={v => patchFilter({ peer_id: v })} />
        <FilterInput label={t('Bound user')} value={filters.account} onChange={v => patchFilter({ account: v })} />
        <FilterInput label={t('Role/User')} value={filters.role} onChange={v => patchFilter({ role: v })} />
        <label className="flex flex-col gap-1 text-xs text-zinc-400">
          {t('Status')}
          <select
            value={filters.status}
            onChange={e => patchFilter({ status: e.target.value })}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm text-zinc-200"
          >
            <option value="">{t('All')}</option>
            <option value="Online">Online</option>
            <option value="Offline">Offline</option>
          </select>
        </label>
        <label className="flex flex-col gap-1 text-xs text-zinc-400">
          {t('Node type')}
          <select
            value={filters.node_type}
            onChange={e => patchFilter({ node_type: e.target.value })}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm text-zinc-200"
          >
            <option value="">{t('All')}</option>
            <option value="node">node</option>
            <option value="server">server</option>
          </select>
        </label>
        <FilterInput label={t('Operating system')} value={filters.os_name} onChange={v => patchFilter({ os_name: v })} />
        <FilterInput label={t('App version')} value={filters.app_version} onChange={v => patchFilter({ app_version: v })} />
        <FilterInput label={t('MAC address')} value={filters.mac_address} onChange={v => patchFilter({ mac_address: v })} />
        <div className="sm:col-span-2 lg:col-span-4">
          <FilterInput
            label={t('Search all fields (supports * wildcard)')}
            value={filters.keyword}
            onChange={v => patchFilter({ keyword: v })}
            placeholder={t('e.g. edge* or *Windows*')}
          />
        </div>
        <div className="sm:col-span-2 lg:col-span-4 flex items-center gap-2">
          <button
            type="button"
            onClick={() => {
              setFilters(EMPTY_FILTERS)
              setPage(1)
              setSelected(new Set())
            }}
            className="rounded-md border border-zinc-700 px-3 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
          >
            {t('Clear filters')}
          </button>
          {canDelete ? (
            <button
              type="button"
              onClick={() => void deleteSelected()}
              disabled={selectedOnPage.length === 0 || busy}
              className="rounded-md bg-rose-700/80 px-3 py-1 text-xs hover:bg-rose-600 disabled:opacity-40"
            >
              {t('Delete selected')} ({selectedOnPage.length})
            </button>
          ) : null}
        </div>
      </div>

      <div className="overflow-x-auto">
        <table className="w-full text-left border-collapse">
          <thead className="text-zinc-400 text-sm border-b border-zinc-800">
            <tr>
              {canDelete ? (
                <th className="py-2 pr-2 w-8">
                  <input type="checkbox" checked={allChecked} onChange={toggleAll} aria-label={t('Select all')} />
                </th>
              ) : null}
              <th className="py-2 pr-4">Peer ID</th>
              <th className="py-2 pr-4">{t('Role/User')}</th>
              <th className="py-2 pr-4">{t('Public address/Tunnel')}</th>
              <th className="py-2 pr-4">{t('App version')}</th>
              <th className="py-2 pr-4">{t('Operating system')}</th>
              <th className="py-2 pr-4">{t('OS version')}</th>
              <th className="py-2 pr-4">{t('MAC address')}</th>
              <th className="py-2 pr-4">{t('Current policy')}</th>
              <th className="py-2 pr-4">{t('Status')}</th>
              <th className="py-2 pr-4">{t('Actions')}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-zinc-800">
            {pagePeers.map(peer => (
              <tr key={peer.peer_id}>
                {canDelete ? (
                  <td className="py-3 pr-2">
                    <input
                      type="checkbox"
                      checked={selected.has(peer.peer_id)}
                      onChange={() => toggle(peer.peer_id)}
                      aria-label={t('Select {id}', { id: peer.peer_id })}
                    />
                  </td>
                ) : null}
                <td className="py-3 pr-4">{peer.peer_id}</td>
                <td className="py-3 pr-4">
                  <div>
                    {peer.role}/{peer.user_type}
                  </div>
                  {peer.account ? (
                    <div className="text-xs text-zinc-500">{t('User: {account}', { account: peer.account })}</div>
                  ) : null}
                </td>
                <td className="py-3 pr-4">{peer.public_address}</td>
                <td className="py-3 pr-4">{peer.app_version || '—'}</td>
                <td className="py-3 pr-4">{peer.os_name || '—'}</td>
                <td className="py-3 pr-4">{peer.os_version || '—'}</td>
                <td className="py-3 pr-4 font-mono text-xs">{peer.mac_address || '—'}</td>
                <td className="py-3 pr-4">{peer.policy}</td>
                <td className="py-3 pr-4">
                  <span
                    className={`rounded-full px-2 py-1 text-xs ${
                      peer.status === 'Online' ? 'bg-emerald-950 text-emerald-300' : 'bg-zinc-800 text-zinc-400'
                    }`}
                  >
                    {peer.status}
                  </span>
                </td>
                <td className="py-3 pr-4">
                  <button
                    onClick={() => onDisconnect(peer)}
                    disabled={peer.status === 'Offline' || !canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="mr-2 rounded-md bg-amber-600/80 px-2 py-1 text-xs hover:bg-amber-500 disabled:opacity-40 disabled:hover:bg-amber-600/80"
                  >
                    {t('Disconnect')}
                  </button>
                  <button
                    onClick={() => onOpenCommand(peer)}
                    disabled={!canWrite}
                    title={canWrite ? undefined : t('Admin permission required')}
                    className="rounded-md bg-sky-700/80 px-2 py-1 text-xs hover:bg-sky-600 disabled:opacity-40 disabled:hover:bg-sky-700/80"
                  >
                    {t('Manage')}
                  </button>
                </td>
              </tr>
            ))}
            {pagePeers.length === 0 && (
              <tr>
                <td colSpan={canDelete ? 11 : 10} className="py-6 text-center text-zinc-500">
                  {t('No matching peers')}
                </td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <Pagination
        page={currentPage}
        pageSize={pageSize}
        total={filtered.length}
        onPage={p => {
          setPage(p)
          setSelected(new Set())
        }}
        onPageSize={size => {
          setPageSize(size)
          setPage(1)
          setSelected(new Set())
        }}
      />
    </section>
  )
}

function FilterInput({
  label,
  value,
  onChange,
  placeholder,
}: {
  label: string
  value: string
  onChange: (value: string) => void
  placeholder?: string
}) {
  return (
    <label className="flex flex-col gap-1 text-xs text-zinc-400">
      {label}
      <input
        value={value}
        onChange={e => onChange(e.target.value)}
        type="text"
        placeholder={placeholder}
        className="rounded-md bg-zinc-800 border border-zinc-700 p-2 text-sm text-zinc-200 outline-none"
      />
    </label>
  )
}
