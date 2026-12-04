import { useState } from 'react'
import { errorMessage } from '../api'
import { login, type AuthSession } from '../auth'
import { t } from '../i18n'

interface Props {
  /** 会话失效 / 冷启动时需要展示的提示（如「登录状态已失效，请重新登录」）。 */
  notice?: string
  /** 登录成功回调：由 App.tsx 切换到后台壳。 */
  onLoggedIn: (session: AuthSession) => void
}

export default function LoginPage({ notice, onLoggedIn }: Props) {
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function submit() {
    const account = (username || '').trim()
    if (!account || !password) {
      setError(t('Enter username and password'))
      return
    }
    // 双击 / 回车连按时只发一次登录请求。
    if (busy) return
    setBusy(true)
    setError('')
    try {
      // 失败时服务端 401 的 message（"用户名或密码错误" 等）直接展示。
      const session = await login(account, password)
      setPassword('')
      onLoggedIn(session)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="min-h-screen flex items-center justify-center px-4">
      <div className="w-full max-w-sm">
        <div className="mb-6 text-center">
                    <div className="flex items-center justify-center gap-2">
            <img src="/favicon-192x192.png" alt="TaroMesh" className="h-8 w-8 rounded-lg" />
            <div className="text-lg font-semibold tracking-wide">TaroMesh Control Plane</div>
          </div>
          <div className="mt-1 text-xs text-zinc-500">{t('Sign in with your console account to continue')}</div>
        </div>

        <form
          onSubmit={e => {
            e.preventDefault()
            void submit()
          }}
          className="bg-zinc-900 border border-zinc-800 rounded-xl p-4 flex flex-col gap-3"
        >
          {notice && (
            <div className="rounded-md bg-amber-950 text-amber-300 text-xs p-2">{notice}</div>
          )}
          {error && <div className="rounded-md bg-rose-950 text-rose-300 text-xs p-2">{error}</div>}

          <label className="flex flex-col gap-1 text-sm">
            {t('Username')}
            <input
              value={username}
              onChange={e => setUsername(e.target.value)}
              type="text"
              autoComplete="username"
              autoFocus
              placeholder="admin"
              disabled={busy}
              className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none focus:border-zinc-500 disabled:opacity-50"
            />
          </label>
          <label className="flex flex-col gap-1 text-sm">
            {t('Password')}
            <input
              value={password}
              onChange={e => setPassword(e.target.value)}
              type="password"
              autoComplete="current-password"
              placeholder="••••••••"
              disabled={busy}
              className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none focus:border-zinc-500 disabled:opacity-50"
            />
          </label>

          <button
            type="submit"
            disabled={busy}
            title={busy ? t('Signing in…') : undefined}
            className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-40"
          >
            {busy && <span className="inline-block animate-spin mr-1">◌</span>}
            {busy ? t('Signing in…') : t('Sign in')}
          </button>

          <div className="text-xs text-zinc-600">
            {t(
              'Sign-in state is stored in local localStorage (taromesh.auth); requests carry an Authorization: Bearer header.',
            )}
          </div>
        </form>
      </div>
    </div>
  )
}