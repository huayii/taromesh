import type { Locale } from "@/lib/i18n";
import { BEIAN_ICON_DATA_URI } from "@/lib/beian-icon";
import { FILING, psbFilingUrl } from "@/lib/site-config";

/**
 * 中文页面底部展示的 ICP / 公安联网备案信息；英文页面不显示。
 *
 * 工信部备案号链接到 beian.miit.gov.cn；公安联网备案号（配置后）
 * 链接到 beian.mps.gov.cn 并展示官方备案图标。
 */
export function FilingInfo({ locale, className = "" }: { locale: Locale; className?: string }) {
  if (locale !== "zh") return null;
  return (
    <span className={`inline-flex flex-wrap items-center gap-x-3 gap-y-1 ${className}`.trim()}>
      <a
        href={FILING.miitUrl}
        target="_blank"
        rel="noreferrer"
        className="inline-flex items-center gap-1 transition hover:text-slate-300"
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" className="h-3.5 w-3.5 shrink-0" aria-hidden="true">
          <path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6l7-3z" />
        </svg>
        {FILING.websiteIcp}
      </a>
      {FILING.psbRecord ? (
        <a
          href={psbFilingUrl()}
          target="_blank"
          rel="noreferrer"
          className="inline-flex items-center gap-1 transition hover:text-slate-300"
          aria-label={`公安备案 ${FILING.psbRecord}`}
        >
          {/* eslint-disable-next-line @next/next/no-img-element */}
          <img src={BEIAN_ICON_DATA_URI} alt="" width={16} height={16} className="h-4 w-4 shrink-0" />
          {FILING.psbRecord}
        </a>
      ) : null}
    </span>
  );
}
