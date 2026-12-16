import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { DOC_GROUPS, getDocsByGroup } from "@/lib/docs";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import { SITE, githubBase } from "@/lib/site-config";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).docs;
  return { title: m.title, description: m.description };
}

export default async function DocsIndexPage() {
  const locale = await getLocale();
  const m = t(locale).docs;
  const groups = DOC_GROUPS.map((key) => ({
    key,
    title: key === "guides" ? m.guidesTitle : m.deployTitle,
    desc: key === "guides" ? m.guidesDesc : m.deployDesc,
    pages: getDocsByGroup(locale, key),
  }));

  return (
    <div>
      <header>
        <p className="section-eyebrow">{m.eyebrow}</p>
        <h1 className="mt-2 text-3xl font-semibold tracking-tight text-white sm:text-4xl">{m.title}</h1>
        <p className="mt-4 max-w-3xl text-base leading-relaxed text-slate-400">{m.description}</p>
        <div className="mt-5 flex flex-wrap gap-2">
          <span className="chip">TaroMesh {m.updated}</span>
          <a href={githubBase(SITE.repo)} target="_blank" rel="noreferrer" className="chip transition hover:text-white">
            GitHub · {SITE.repo}
          </a>
        </div>
      </header>

      <section className="card mt-10 p-6 sm:p-8">
        <h2 className="text-lg font-semibold text-white">{m.quickTitle}</h2>
        <p className="mt-1.5 text-sm leading-relaxed text-slate-400">{m.quickDesc}</p>
        <ol className="mt-6 grid gap-4 sm:grid-cols-2">
          {m.quickSteps.map((step, index) => (
            <li key={step.href}>
              <Link
                href={step.href}
                className="group block h-full rounded-xl border border-white/10 bg-white/[0.02] p-4 transition hover:border-white/20 hover:bg-white/[0.05]"
              >
                <span className="inline-flex h-7 w-7 items-center justify-center rounded-lg bg-brand-500/15 text-xs font-semibold text-brand-200 ring-1 ring-inset ring-brand-500/25">
                  {index + 1}
                </span>
                <span className="mt-3 flex items-center gap-1.5 text-sm font-semibold text-white">
                  {step.title}
                  <Icon name="arrow" className="h-3.5 w-3.5 text-brand-300 transition group-hover:translate-x-0.5" />
                </span>
                <span className="mt-1 block text-xs leading-relaxed text-slate-400">{step.desc}</span>
              </Link>
            </li>
          ))}
        </ol>
      </section>

      {groups.map((group) => (
        <section key={group.key} className="mt-12">
          <h2 className="text-xl font-semibold tracking-tight text-white sm:text-2xl">{group.title}</h2>
          <p className="mt-1.5 text-sm leading-relaxed text-slate-400">{group.desc}</p>
          <div className="mt-5 grid gap-4 sm:grid-cols-2">
            {group.pages.map((page) => (
              <Link
                key={page.slug}
                href={`/docs/${page.slug}`}
                className="card group flex flex-col p-5 transition hover:border-white/20 hover:bg-white/[0.05]"
              >
                <div className="flex items-center gap-3">
                  <span className="inline-flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-brand-500/10 text-brand-300 ring-1 ring-inset ring-brand-500/20">
                    <Icon name={page.icon} className="h-5 w-5" />
                  </span>
                  <h3 className="text-base font-semibold leading-snug text-white">{page.title}</h3>
                </div>
                <p className="mt-3 flex-1 text-sm leading-relaxed text-slate-400">{page.summary}</p>
                <span className="mt-4 inline-flex items-center gap-1.5 text-xs font-medium text-brand-300">
                  {m.read}
                  <Icon name="arrow" className="h-3.5 w-3.5 transition group-hover:translate-x-0.5" />
                </span>
              </Link>
            ))}
          </div>
        </section>
      ))}

      <section className="mt-14">
        <h2 className="text-xl font-semibold tracking-tight text-white sm:text-2xl">{m.screenshotsTitle}</h2>
        <p className="mt-1.5 text-sm leading-relaxed text-slate-400">{m.screenshotsDesc}</p>
        <div className="mt-5 grid gap-5 sm:grid-cols-2">
          {m.gallery.map((item) => (
            <figure key={item.src} className="overflow-hidden rounded-xl border border-white/10 bg-ink-900/60">
              <img
                src={item.src}
                alt={item.alt}
                loading="lazy"
                className="block aspect-[16/10] w-full object-cover object-top"
              />
              <figcaption className="border-t border-white/5 px-4 py-2.5 text-center text-xs text-slate-500">
                {item.caption}
              </figcaption>
            </figure>
          ))}
        </div>
      </section>

      <section className="card mt-14 flex flex-col gap-5 p-6 sm:flex-row sm:items-center sm:justify-between sm:p-8">
        <div>
          <h2 className="text-lg font-semibold text-white">{m.helpTitle}</h2>
          <p className="mt-1.5 max-w-xl text-sm leading-relaxed text-slate-400">{m.helpDesc}</p>
        </div>
        <div className="flex shrink-0 flex-col gap-2 sm:flex-row">
          <Link href="/support" className="btn-primary">
            {m.helpSupport}
          </Link>
          <a
            href={`${githubBase(SITE.repo)}/issues`}
            target="_blank"
            rel="noreferrer"
            className="btn-ghost"
          >
            {m.helpGithub}
          </a>
        </div>
      </section>
    </div>
  );
}
