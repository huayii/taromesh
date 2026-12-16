import Link from "next/link";
import { Icon } from "@/components/icons";
import { RELEASE_VERSION, SERVER_PRODUCTS, SITE, githubDownloadUrl } from "@/lib/site-config";
import { t, type Locale } from "@/lib/i18n";

/** 服务端下载：仅 Linux amd64 / arm64，musl 静态（Web Server 与 Server 节点分开下载）。 */
export function ServerDownloads({ locale }: { locale: Locale }) {
  const m = t(locale).downloadPage;

  return (
    <div className="grid items-start gap-5 lg:grid-cols-2">
      {SERVER_PRODUCTS.map((product) => {
        const info = m.serverProducts[product.key];
        return (
          <div key={product.key} id={`server-${product.key}`} className="card flex h-full flex-col p-6">
            <div className="flex items-start gap-3">
              <span className="inline-flex h-11 w-11 shrink-0 items-center justify-center rounded-xl bg-brand-500/10 text-brand-300 ring-1 ring-inset ring-brand-500/20">
                <Icon name={product.icon} className="h-5 w-5" />
              </span>
              <div className="min-w-0">
                <h3 className="text-base font-semibold text-white">{info.name}</h3>
                <p className="mt-1 text-sm leading-relaxed text-slate-400">{info.desc}</p>
              </div>
            </div>
            <div className="mt-5 space-y-3">
              {product.arch.map((item) => (
                <div key={item.arch} className="rounded-xl border border-white/10 bg-white/[0.02] p-3">
                  <p className="text-xs font-medium uppercase tracking-wide text-slate-400">
                    {item.label} · Linux · musl
                  </p>
                  <div className="mt-2 grid gap-2 sm:grid-cols-2">
                    {[
                      { asset: item.runAsset, label: m.variants.run },
                      { asset: item.zipAsset, label: m.variants.zip },
                    ].map((download) => (
                      <a
                        key={download.asset}
                        href={githubDownloadUrl(SITE.repo, download.asset)}
                        target="_blank"
                        rel="noreferrer"
                        title={download.asset}
                        className="btn-ghost !justify-start !px-3 !py-2 !text-xs"
                      >
                        <Icon name="download" className="h-3.5 w-3.5 shrink-0" />
                        <span className="truncate">{download.label}</span>
                      </a>
                    ))}
                  </div>
                  <p className="mt-2 truncate font-mono text-[11px] text-slate-500">{item.runAsset}</p>
                </div>
              ))}
            </div>
            <p className="mt-4 text-xs leading-relaxed text-slate-500">{m.serverArchNote}</p>
            <Link
              href={product.docsHref}
              className="mt-auto inline-flex items-center gap-1.5 pt-3 text-xs font-medium text-brand-300 transition hover:text-brand-200"
            >
              {m.serverDocs}
              <Icon name="arrow" className="h-3.5 w-3.5" />
            </Link>
          </div>
        );
      })}
    </div>
  );
}
