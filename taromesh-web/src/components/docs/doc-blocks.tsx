import Link from "next/link";
import { Icon } from "@/components/icons";
import type { DocBlock, DocCard, DocTone } from "@/lib/docs/types";
import { Inline } from "./inline";

const NOTE_STYLE: Record<DocTone, { box: string; icon: string; name: "shield" | "bolt" | "download" }> = {
  info: { box: "border-brand-500/25 bg-brand-500/[0.07]", icon: "text-brand-300", name: "shield" },
  tip: { box: "border-emerald-400/25 bg-emerald-500/[0.07]", icon: "text-emerald-300", name: "bolt" },
  warn: { box: "border-amber-300/25 bg-amber-300/[0.07]", icon: "text-amber-300", name: "shield" },
};

function DocCardLink({ card }: { card: DocCard }) {
  const body = (
    <>
      <div className="flex items-start justify-between gap-3">
        <span className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-brand-500/10 text-brand-300 ring-1 ring-inset ring-brand-500/20">
          <Icon name={card.icon ?? "files"} className="h-[18px] w-[18px]" />
        </span>
        {card.badge ? (
          <span className="chip !px-2 !py-0.5 !text-[11px]">{card.badge}</span>
        ) : (
          <Icon
            name="arrow"
            className="mt-1 h-4 w-4 shrink-0 text-slate-500 transition group-hover:translate-x-0.5 group-hover:text-brand-300"
          />
        )}
      </div>
      <span className="mt-3 block text-sm font-semibold text-white">{card.title}</span>
      {card.desc && (
        <span className="mt-1 block break-words text-xs leading-relaxed text-slate-400">
          <Inline text={card.desc} />
        </span>
      )}
    </>
  );
  const cls =
    "card group block p-4 transition hover:border-white/20 hover:bg-white/[0.05] focus-visible:outline focus-visible:outline-2 focus-visible:outline-brand-400";
  return card.external ? (
    <a href={card.href} target="_blank" rel="noreferrer" className={cls}>
      {body}
    </a>
  ) : (
    <Link href={card.href} className={cls}>
      {body}
    </Link>
  );
}

function Block({ block }: { block: DocBlock }) {
  switch (block.type) {
    case "p":
      return (
        <p className="text-[15px] leading-7 text-slate-300">
          <Inline text={block.text} />
        </p>
      );
    case "ul":
      return (
        <ul className="space-y-2.5">
          {block.items.map((item, index) => (
            <li key={index} className="flex gap-3 text-[15px] leading-7 text-slate-300">
              <span aria-hidden="true" className="mt-[11px] h-1.5 w-1.5 shrink-0 rounded-full bg-brand-400" />
              <span><Inline text={item} /></span>
            </li>
          ))}
        </ul>
      );
    case "ol":
      return (
        <ol className="list-decimal space-y-2.5 pl-5 text-[15px] leading-7 text-slate-300 marker:text-brand-300">
          {block.items.map((item, index) => (
            <li key={index} className="pl-1"><Inline text={item} /></li>
          ))}
        </ol>
      );
    case "steps":
      return (
        <ol className="space-y-4">
          {block.items.map((step, index) => (
            <li key={index} className="flex gap-3.5">
              <span className="mt-0.5 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-brand-500/15 text-xs font-semibold text-brand-200 ring-1 ring-inset ring-brand-500/25">
                {index + 1}
              </span>
              <div className="min-w-0">
                <p className="text-sm font-semibold leading-6 text-white">{step.title}</p>
                {step.text && (
                  <p className="mt-1 text-sm leading-6 text-slate-400">
                    <Inline text={step.text} />
                  </p>
                )}
              </div>
            </li>
          ))}
        </ol>
      );
    case "code":
      return (
        <div className="overflow-hidden rounded-xl border border-white/10 bg-ink-900">
          {(block.title || block.lang) && (
            <div className="flex items-center justify-between gap-3 border-b border-white/10 px-4 py-2">
              <span className="truncate text-xs font-medium text-slate-400">{block.title}</span>
              {block.lang && (
                <span className="shrink-0 font-mono text-[11px] uppercase tracking-wider text-slate-500">
                  {block.lang}
                </span>
              )}
            </div>
          )}
          <pre className="overflow-x-auto p-4 text-[13px] leading-6">
            <code className="font-mono text-slate-200">{block.code}</code>
          </pre>
        </div>
      );
    case "table":
      return (
        <div className="overflow-x-auto rounded-xl border border-white/10">
          <table className="w-full min-w-[460px] border-collapse text-left text-sm">
            <thead className="bg-white/[0.04]">
              <tr>
                {block.head.map((cell, index) => (
                  <th key={index} scope="col" className="px-4 py-3 text-xs font-semibold uppercase tracking-wide text-slate-400">
                    {cell}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, rowIndex) => (
                <tr key={rowIndex} className="border-t border-white/5">
                  {row.map((cell, cellIndex) => (
                    <td key={cellIndex} className="px-4 py-3 align-top leading-6 text-slate-300">
                      <Inline text={cell} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case "note": {
      const style = NOTE_STYLE[block.tone];
      return (
        <div className={`flex gap-3 rounded-xl border p-4 ${style.box}`}>
          <Icon name={style.name} className={`mt-0.5 h-4 w-4 shrink-0 ${style.icon}`} />
          <div className="min-w-0 text-sm leading-6 text-slate-300">
            {block.title && <p className="font-semibold text-white">{block.title}</p>}
            <p>
              <Inline text={block.text} />
            </p>
          </div>
        </div>
      );
    }
    case "image":
      return (
        <figure className="overflow-hidden rounded-xl border border-white/10 bg-ink-900/60">
          {/* 截图来自本地 public/docs，不经过 Next 图片优化，离线部署也能显示 */}
          <img src={block.src} alt={block.alt} loading="lazy" className="block w-full" />
          {block.caption && (
            <figcaption className="border-t border-white/5 px-4 py-2.5 text-center text-xs leading-5 text-slate-500">
              <Inline text={block.caption} />
            </figcaption>
          )}
        </figure>
      );
    case "cards":
      return (
        <div className="grid gap-4 sm:grid-cols-2">
          {block.items.map((card, index) => (
            <DocCardLink key={index} card={card} />
          ))}
        </div>
      );
    default:
      return null;
  }
}

/** 每个积木垂直间距一致；标题由页面渲染。 */
export function DocBlocks({ blocks }: { blocks: DocBlock[] }) {
  return (
    <div className="space-y-5">
      {blocks.map((block, index) => (
        <Block key={index} block={block} />
      ))}
    </div>
  );
}
