import { useEffect, useRef, useState } from 'react'
import { errorMessage, getMyBranding, saveMyBranding, uploadMyBrandingLogo } from '../api'
import type { BrandingState } from '../types'
import { t } from '../i18n'

interface Props {
  visible: boolean
}

/**
 * 品牌定制页（需求 #5）。
 *
 * - 非 VIP 用户：显示统一的系统默认品牌（只读），提示升级 VIP；
 * - VIP 用户：可修改名称/邮箱/电话/文案并上传 logo（保存到
 *   `img/<user_name>-logo.png`）。
 *
 * 保存后不会立刻对所有 Peer 生效：服务端标记「设置已更新」，下次 Peer
 * 启动时加载；VIP 的在线 Peer 会被服务端主动要求重启（需求 #7）。
 */
export default function BrandingSection({ visible }: Props) {
  const [state, setState] = useState<BrandingState | null>(null)
  const [form, setForm] = useState({ name: '', email: '', phone: '', text: '' })
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null)
  const fileRef = useRef<HTMLInputElement | null>(null)

  const load = async () => {
    try {
      const data = await getMyBranding()
      setState(data)
      setForm({
        name: data.name || '',
        email: data.email || '',
        phone: data.phone || '',
        text: data.text || '',
      })
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    }
  }

  useEffect(() => {
    if (visible) void load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visible])

  const save = async () => {
    if (!state?.editable) return
    setBusy(true)
    setNotice(null)
    try {
      await saveMyBranding(form)
      setNotice({ ok: true, text: t('Branding saved; online peers restart automatically to load the new settings.') })
      await load()
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    } finally {
      setBusy(false)
    }
  }

  const uploadLogo = async (file: File) => {
    if (!state?.editable) return
    if (file.size > 2 * 1024 * 1024) {
      setNotice({ ok: false, text: t('Logo must not exceed 2 MB') })
      return
    }
    const data = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader()
      reader.onload = () => resolve(String(reader.result || ''))
      reader.onerror = () => reject(new Error(t('Failed to read file')))
      reader.readAsDataURL(file)
    })
    setBusy(true)
    setNotice(null)
    try {
      await uploadMyBrandingLogo(data)
      setNotice({ ok: true, text: t('Logo uploaded; online peers restart automatically to load the new settings.') })
      await load()
    } catch (error) {
      setNotice({ ok: false, text: errorMessage(error) })
    } finally {
      setBusy(false)
      if (fileRef.current) fileRef.current.value = ''
    }
  }

  const editable = !!state?.editable
  const preview = state?.branding
  const logo = preview?.logo_base64 ? `data:image/png;base64,${preview.logo_base64}` : ''

  return (
    <section
      className="bg-zinc-900 border border-zinc-800 rounded-xl p-4"
      style={visible ? undefined : { display: 'none' }}
    >
      <div className="mb-4 text-sm text-zinc-400">
        {t('Endpoint: /api/v1/account/branding')}
        {state ? (editable ? t(' (VIP: customizable)') : t(' (non-VIP: system default, read-only)')) : ''}
      </div>
      {!editable ? (
        <div className="mb-4 rounded-md border border-amber-900 bg-amber-950/40 text-amber-300 text-xs p-2">
          {t(
            'Your role uses the shared system default branding (config.ini). Upgrade to VIP to customize the name, contact details, text and logo, and push them to client-gui.',
          )}
        </div>
      ) : null}

      <div className="mb-6 flex flex-wrap items-center gap-4">
        {logo ? (
          <img src={logo} alt="logo" className="h-16 w-16 rounded-xl border border-zinc-700 object-contain bg-white" />
        ) : (
          <span className="flex h-16 w-16 items-center justify-center rounded-xl bg-zinc-800 text-xl font-bold text-zinc-300">
            {(preview?.name || 'R').slice(0, 1).toUpperCase()}
          </span>
        )}
        <div className="text-sm">
          <div className="font-medium">{preview?.name || '—'}</div>
          <div className="text-xs text-zinc-400">{preview?.text || ''}</div>
        </div>
        <input
          ref={fileRef}
          type="file"
          accept="image/png,image/jpeg"
          disabled={!editable || busy}
          onChange={e => {
            const file = e.target.files?.[0]
            if (file) void uploadLogo(file)
          }}
          className="text-xs text-zinc-400 file:mr-2 file:rounded-md file:border-0 file:bg-zinc-700 file:px-2 file:py-1 file:text-zinc-200 disabled:opacity-40"
        />
      </div>

      <form
        onSubmit={e => {
          e.preventDefault()
          void save()
        }}
        className="grid grid-cols-1 md:grid-cols-2 gap-4"
      >
        <label className="flex flex-col gap-1 text-sm">
          {t('Software name (branding_name)')}
          <input
            value={form.name}
            onChange={e => setForm(prev => ({ ...prev, name: e.target.value }))}
            placeholder={state?.defaults.name}
            disabled={!editable}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Support email (branding_email)')}
          <input
            value={form.email}
            onChange={e => setForm(prev => ({ ...prev, email: e.target.value }))}
            placeholder={state?.defaults.email}
            disabled={!editable}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm">
          {t('Support phone (branding_phone)')}
          <input
            value={form.phone}
            onChange={e => setForm(prev => ({ ...prev, phone: e.target.value }))}
            placeholder={state?.defaults.phone}
            disabled={!editable}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <label className="flex flex-col gap-1 text-sm md:col-span-2">
          {t('Custom text (branding_text)')}
          <textarea
            value={form.text}
            onChange={e => setForm(prev => ({ ...prev, text: e.target.value }))}
            placeholder={state?.defaults.text}
            rows={3}
            disabled={!editable}
            className="rounded-md bg-zinc-800 border border-zinc-700 p-2 outline-none disabled:opacity-50"
          />
        </label>
        <div className="md:col-span-2 flex items-center gap-3">
          <button
            disabled={!editable || busy}
            className="rounded-md bg-emerald-700 px-3 py-2 text-sm hover:bg-emerald-600 disabled:opacity-40"
          >
            {busy ? t('Saving…') : t('Save branding')}
          </button>
          <span className="text-xs text-zinc-500">
            {t(
              'Marked as "settings updated" after saving: offline peers load it on next start; online VIP peers are told to restart immediately.',
            )}
          </span>
        </div>
        {notice ? (
          <div
            className={`md:col-span-2 text-xs ${notice.ok ? 'text-emerald-400' : 'text-rose-400'}`}
          >
            {notice.text}
          </div>
        ) : null}
      </form>
    </section>
  )
}
