import Link from "next/link";
import { Logo } from "@/components/icons";
import { FilingInfo } from "@/components/filing-info";
import { SITE } from "@/lib/site-config";
import { t, type Locale } from "@/lib/i18n";

type FooterLink = [label: string, href: string];

function FooterCol({ title, links }: { title: string; links: FooterLink[] }) {
  return (
    <div>
      <h4 className="text-sm font-semibold text-white">{title}</h4>
      <ul className="mt-3 space-y-2 text-sm text-slate-400">
        {links.map(([label, href]) => (
          <li key={label}>
            {href.startsWith("http") || href.startsWith("mailto:") || href.startsWith("#") ? (
              <a href={href} className="transition hover:text-white">
                {label}
              </a>
            ) : (
              <Link href={href} className="transition hover:text-white">
                {label}
              </Link>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

export function SiteFooter({ locale }: { locale: Locale }) {
  const m = t(locale);
  const f = m.footer;

  return (
    <footer className="mt-24 border-t border-white/5 bg-ink-900/40">
      <div className="container-page grid gap-10 py-14 sm:grid-cols-2 lg:grid-cols-4">
        <div>
          <div className="flex items-center gap-2.5">
            <Logo className="h-8 w-8" />
            <span className="text-base font-semibold text-white">{SITE.name}</span>
          </div>
          <p className="mt-3 max-w-xs text-sm leading-relaxed text-slate-400">{f.desc}</p>
        </div>
        <FooterCol
          title={f.product}
          links={[
            [m.nav.docs, "/docs"],
            [m.nav.features, "/features"],
            [m.nav.download, "/download"],
            [m.nav.selfHost, "/self-host"],
            [m.nav.pricing, "/pricing"],
          ]}
        />
        <FooterCol
          title={f.account}
          links={[
            [m.nav.login, "/auth/login"],
            [f.register, "/auth/register"],
            [f.console, "/dashboard"],
            [m.nav.support, "/support"],
          ]}
        />
        <FooterCol
          title={f.resources}
          links={[
            [f.docs, "/docs"],
            [m.nav.download, "/download"],
            [m.docs.deployTitle, "/docs/server"],
            ["Web Server", "/docs/web-server"],
            ["GitHub", `https://github.com/${SITE.repo}`],
            [f.donate, "/donate"],
          ]}
        />
      </div>
      <div className="border-t border-white/5">
        <div className="container-page flex flex-col items-center justify-between gap-2 py-5 text-xs text-slate-500 sm:flex-row">
          <span>
            © {SITE.year} TaroMesh. {f.rights}
          </span>
          <span className="flex flex-col items-center gap-1 sm:items-end">
            <span>{f.open}</span>
            <FilingInfo locale={locale} />
          </span>
        </div>
      </div>
    </footer>
  );
}
