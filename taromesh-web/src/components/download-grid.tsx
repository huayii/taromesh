import Link from "next/link";
import { Icon } from "@/components/icons";
import { PLATFORMS, SITE, githubReleaseUrl } from "@/lib/site-config";
import { t, type Locale } from "@/lib/i18n";

export function DownloadGrid({ locale }: { locale: Locale }) {
  const releaseUrl = githubReleaseUrl(SITE.repo);
  const m = t(locale).downloadPage;

  return (
    <div className="grid gap-5 sm:grid-cols-2 lg:grid-cols-3">
      {PLATFORMS.map((p) => {
        const href = p.kind === "release" ? releaseUrl : "#";
        return (
          <div
            key={p.key}
            className="card flex flex-col p-6 transition hover:border-white/20 hover:bg-white/[0.05]"
          >
            <div className="flex items-center gap-3">
              <div className="inline-flex h-11 w-11 items-center justify-center rounded-xl bg-white/5 text-white ring-1 ring-inset ring-white/10">
                <Icon name={p.icon} className="h-5 w-5" />
              </div>
              <div>
                <h3 className="text-base font-semibold text-white">{p.name}</h3>
                <p className="text-xs text-slate-500">{p.arch}</p>
              </div>
            </div>
            <p className="mt-4 text-sm text-slate-400">
              {m.format}: {p.format}
            </p>
            <a
              href={href}
              className="btn-ghost mt-5 w-full"
              {...(p.kind === "release" ? { target: "_blank", rel: "noreferrer" } : {})}
            >
              <Icon name="download" className="h-4 w-4" />
              {p.kind === "release" ? m.go : m.store}
            </a>
          </div>
        );
      })}
      <div className="flex flex-col justify-center p-6 text-center sm:col-span-2 lg:col-span-3">
        <Link
          href="/self-host"
          className="text-sm text-brand-300 transition hover:text-brand-200"
        >
          {m.selfHost}
        </Link>
      </div>
    </div>
  );
}
