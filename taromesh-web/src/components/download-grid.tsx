import Link from "next/link";
import { Icon } from "@/components/icons";
import { PLATFORMS, RELEASE_VERSION, SITE, githubDownloadUrl, githubReleaseUrl } from "@/lib/site-config";
import { t, type Locale } from "@/lib/i18n";

export function DownloadGrid({ locale }: { locale: Locale }) {
  const m = t(locale).downloadPage;
  const releaseUrl = githubReleaseUrl(SITE.repo);
  const descs = m.platformDesc as Record<string, string>;
  const notes = m.platformNote as Record<string, string>;

  return (
    <div className="grid items-stretch gap-5 sm:grid-cols-2 lg:grid-cols-3">
      {PLATFORMS.map((p) => (
        <div
          key={p.key}
          id={`platform-${p.key}`}
          className="card flex h-full flex-col p-6 transition hover:border-white/20 hover:bg-white/[0.05]"
        >
          <div className="flex items-center gap-3">
            <div className="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-xl bg-white/5 text-white ring-1 ring-inset ring-white/10">
              <Icon name={p.icon} className="h-5 w-5" />
            </div>
            <div className="min-w-0">
              <h3 className="text-base font-semibold text-white">{p.name}</h3>
              <p className="text-xs text-slate-500">
                {p.arch} · {p.format}
              </p>
            </div>
          </div>
          <p className="mt-3 text-sm leading-relaxed text-slate-400">{descs[p.key]}</p>
          <div className="mt-4 flex flex-col gap-2">
            {p.downloads.map((d, index) => {
              const href = d.href ?? (d.asset ? githubDownloadUrl(SITE.repo, d.asset) : releaseUrl);
              const label = [m.variants[d.variant], d.arch].filter(Boolean).join(" · ");
              return (
                <a
                  key={index}
                  href={href}
                  target="_blank"
                  rel="noreferrer"
                  className="btn-ghost w-full !justify-between !px-3.5 !py-2 text-left !text-[13px]"
                  title={d.asset}
                >
                  <span className="flex min-w-0 items-center gap-2">
                    <Icon
                      name={d.variant === "releases" ? "arrow" : "download"}
                      className="h-4 w-4 shrink-0"
                    />
                    <span className="truncate">{label}</span>
                  </span>
                  <span
                    className={`ml-2 shrink-0 font-mono text-[11px] ${
                      d.soon ? "text-amber-300" : "text-slate-500"
                    }`}
                  >
                    {d.soon ? m.variants.soon : d.format}
                  </span>
                </a>
              );
            })}
          </div>
          {notes[p.key] && (
            <p className="mt-3 text-xs leading-relaxed text-slate-500">{notes[p.key]}</p>
          )}
          <Link
            href={p.docsHref}
            className="mt-auto inline-flex items-center gap-1.5 pt-4 text-xs font-medium text-brand-300 transition hover:text-brand-200"
          >
            {m.installDocs}
            <Icon name="arrow" className="h-3.5 w-3.5" />
          </Link>
        </div>
      ))}
      <div className="flex flex-col items-center justify-center p-4 text-center sm:col-span-2 lg:col-span-3">
        <p className="text-xs text-slate-500">
          {m.versionLabel}: {RELEASE_VERSION}
        </p>
        <a
          href={releaseUrl}
          target="_blank"
          rel="noreferrer"
          className="mt-1.5 text-sm text-brand-300 transition hover:text-brand-200"
        >
          {m.releasePage} →
        </a>
      </div>
    </div>
  );
}
