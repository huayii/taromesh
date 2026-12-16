import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).selfHost;
  return { title: m.title, description: m.description };
}

export default async function SelfHostPage() {
  const locale = await getLocale();
  const m = t(locale).selfHost;
  const docs = t(locale).docs;

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mt-14 grid gap-5 md:grid-cols-2 lg:grid-cols-3">
        {m.steps.map((step, index) => (
          <div key={step.title} className="card relative p-6">
            <span className="absolute right-6 top-5 text-5xl font-bold text-white/5">
              {index + 1}
            </span>
            <div className="mb-3 inline-flex h-9 w-9 items-center justify-center rounded-lg bg-brand-500/15 text-sm font-semibold text-brand-200 ring-1 ring-inset ring-brand-500/25">
              {index + 1}
            </div>
            <h3 className="text-base font-semibold text-white">{step.title}</h3>
            <p className="mt-2 text-sm leading-relaxed text-slate-400">{step.desc}</p>
          </div>
        ))}
      </div>

      <div className="mx-auto mt-16 max-w-3xl">
        <h2 className="text-lg font-semibold text-white">{m.notesTitle}</h2>
        <ul className="mt-4 space-y-3 text-sm leading-relaxed text-slate-400">
          {m.notes.map((note) => (
            <li key={note} className="flex gap-2.5">
              <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
              <span>{note}</span>
            </li>
          ))}
        </ul>
      </div>

      <div className="mx-auto mt-16 max-w-4xl">
        <h2 className="text-center text-lg font-semibold text-white">{m.docsTitle}</h2>
        <div className="mt-5 grid gap-4 sm:grid-cols-3">
          {m.docs.map((doc) => (
            <Link
              key={doc.href}
              href={doc.href}
              className="card group block p-5 transition hover:border-white/20 hover:bg-white/[0.05]"
            >
              <span className="text-sm font-semibold text-white">{doc.label}</span>
              <span className="mt-1.5 block text-xs leading-relaxed text-slate-400">{doc.desc}</span>
              <span className="mt-3 inline-flex items-center gap-1.5 text-xs font-medium text-brand-300">
                {docs.read}
                <Icon name="arrow" className="h-3.5 w-3.5 transition group-hover:translate-x-0.5" />
              </span>
            </Link>
          ))}
        </div>
      </div>

      <div className="mx-auto mt-16 max-w-3xl">
        <div className="card flex flex-col gap-6 p-8 sm:flex-row sm:items-center sm:justify-between">
          <div>
            <p className="section-eyebrow">{m.supportTitle}</p>
            <p className="mt-2 max-w-xl text-sm leading-relaxed text-slate-400">{m.supportDesc}</p>
            <ul className="mt-4 grid gap-2 text-sm text-slate-300 sm:grid-cols-2">
              {m.supportItems.map((item) => (
                <li key={item} className="flex gap-2">
                  <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                  <span>{item}</span>
                </li>
              ))}
            </ul>
          </div>
          <div className="shrink-0 text-center sm:text-right">
            <div className="text-2xl font-bold tracking-tight text-white">{m.supportPrice}</div>
            <Link href="/support" className="btn-primary mt-4 w-full sm:w-auto">
              {m.supportCta}
              <Icon name="arrow" className="h-4 w-4" />
            </Link>
          </div>
        </div>
      </div>

      <div className="mt-14 flex flex-col items-center justify-center gap-3 sm:flex-row">
        <Link href="/download" className="btn-primary">
          <Icon name="download" className="h-4 w-4" />
          {m.ctaDownload}
        </Link>
        <Link href="/docs/web-server" className="btn-ghost">
          <Icon name="files" className="h-4 w-4" />
          {docs.read}
        </Link>
        <Link href="/support" className="btn-ghost">
          {m.ctaSupport}
          <Icon name="arrow" className="h-4 w-4" />
        </Link>
      </div>
    </div>
  );
}
