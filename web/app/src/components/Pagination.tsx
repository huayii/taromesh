import { t } from '../i18n'

interface Props {
  page: number
  pageSize: number
  total: number
  onPage: (page: number) => void
  onPageSize: (size: number) => void
}

export default function Pagination({ page, pageSize, total, onPage, onPageSize }: Props) {
  const pages = Math.max(1, Math.ceil(total / pageSize))
  const current = Math.min(Math.max(1, page), pages)
  return (
    <div className="mt-4 flex flex-wrap items-center gap-3 text-xs text-zinc-400">
      <span>{t('Total: {total}', { total })}</span>
      <label className="flex items-center gap-1">
        {t('Rows per page')}
        <select
          value={pageSize}
          onChange={e => onPageSize(Number(e.target.value))}
          className="rounded-md bg-zinc-800 border border-zinc-700 px-2 py-1 text-zinc-200"
        >
          {[10, 20, 50, 100].map(size => (
            <option key={size} value={size}>
              {size}
            </option>
          ))}
        </select>
      </label>
      <button
        type="button"
        disabled={current <= 1}
        onClick={() => onPage(1)}
        className="rounded-md border border-zinc-700 px-2 py-1 disabled:opacity-40"
      >
        «
      </button>
      <button
        type="button"
        disabled={current <= 1}
        onClick={() => onPage(current - 1)}
        className="rounded-md border border-zinc-700 px-2 py-1 disabled:opacity-40"
      >
        {t('Previous')}
      </button>
      <span>
        {t('Page {page} / {pages}', { page: current, pages })}
      </span>
      <button
        type="button"
        disabled={current >= pages}
        onClick={() => onPage(current + 1)}
        className="rounded-md border border-zinc-700 px-2 py-1 disabled:opacity-40"
      >
        {t('Next')}
      </button>
      <button
        type="button"
        disabled={current >= pages}
        onClick={() => onPage(pages)}
        className="rounded-md border border-zinc-700 px-2 py-1 disabled:opacity-40"
      >
        »
      </button>
    </div>
  )
}
