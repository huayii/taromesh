import type { Peer } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
  /** 是否为管理员：非管理员只读，断开/管理命令按钮禁用。 */
  canWrite: boolean
  peers: Peer[]
  onDisconnect: (peer: Peer) => void
  onOpenCommand: (peer: Peer) => void
}

export default function PeersSection({ visible, canWrite, peers, onDisconnect, onOpenCommand }: Props) {
  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">{t('Polling endpoint: /api/v1/peers')}</div>
      <div className="overflow-x-auto">
        <table className="w-full text-left border-collapse">
          <thead className="text-zinc-400 text-sm border-b border-zinc-800">
            <tr>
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
            {peers.map(peer => (
              <tr key={peer.peer_id}>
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
          </tbody>
        </table>
      </div>
    </section>
  )
}
