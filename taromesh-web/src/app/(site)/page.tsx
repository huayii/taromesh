import Link from "next/link";
import { Icon } from "@/components/icons";
import type { IconName } from "@/components/icons";
import { FeatureGrid } from "@/components/feature-grid";
import { DownloadGrid } from "@/components/download-grid";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

const HIGHLIGHT_ICONS = ["shield", "bolt", "download", "opensource"] as const satisfies readonly IconName[];
const DOC_ICONS: readonly IconName[] = ["shield", "network", "desktop", "tunnel"];

export default async function HomePage() {
  const locale = await getLocale();
  const m = t(locale).home;
  const steps = t(locale).steps;
  const docs = t(locale).docs;

  return (
    <>
      {/* Hero */}
      <section className="relative overflow-hidden">
        <div className="pointer-events-none absolute inset-0 bg-radial-brand" />
        <div className="grid-overlay pointer-events-none absolute inset-0" />
        <div className="container-page relative py-24 sm:py-32">
          <div className="mx-auto max-w-3xl text-center">
            <span className="chip animate-fade-up">
              <span className="h-1.5 w-1.5 rounded-full bg-accent-400" />
              {m.badge}
            </span>
            <h1 className="mt-6 animate-fade-up text-4xl font-bold leading-tight tracking-tight text-white sm:text-6xl">
              {m.title1}
              <span className="mt-1 block bg-gradient-to-r from-brand-300 via-brand-400 to-accent-400 bg-clip-text text-transparent">
                {m.title2}
              </span>
            </h1>
            <p className="mx-auto mt-6 max-w-2xl animate-fade-up text-base leading-relaxed text-slate-400 sm:text-lg">
              {m.desc}
            </p>
            <div className="mt-9 flex animate-fade-up flex-col items-center justify-center gap-3 sm:flex-row">
              <Link href="/download" className="btn-primary w-full sm:w-auto">
                <Icon name="download" className="h-4 w-4" />
                {m.ctaDownload}
              </Link>
              <Link href="/docs" className="btn-ghost w-full sm:w-auto">
                <Icon name="files" className="h-4 w-4" />
                {m.ctaDocs}
              </Link>
              <Link href="/self-host" className="btn-ghost w-full sm:w-auto">
                {m.ctaSelfHost}
                <Icon name="arrow" className="h-4 w-4" />
              </Link>
            </div>

            <dl className="mx-auto mt-14 grid max-w-2xl grid-cols-2 gap-4 sm:grid-cols-4">
              {m.stats.map((s) => (
                <div key={s.label} className="card px-3 py-4">
                  <dt className="text-xs text-slate-500">{s.label}</dt>
                  <dd className="mt-1 text-xl font-semibold text-white">{s.value}</dd>
                </div>
              ))}
            </dl>
          </div>
        </div>
      </section>

      {/* Technical highlights */}
      <section className="container-page py-20">
        <SectionHeading
          eyebrow={m.highlightsEyebrow}
          title={m.highlightsTitle}
          desc={m.highlightsDesc}
        />
        <div className="mt-12 grid gap-5 sm:grid-cols-2 lg:grid-cols-4">
          {m.highlights.map((item, index) => (
            <div key={item.title} className="card p-6">
              <div className="mb-4 inline-flex h-10 w-10 items-center justify-center rounded-xl bg-emerald-500/10 text-emerald-300 ring-1 ring-inset ring-emerald-400/20">
                <Icon name={HIGHLIGHT_ICONS[index]} className="h-5 w-5" />
              </div>
              <h3 className="text-base font-semibold text-white">{item.title}</h3>
              <p className="mt-2 text-sm leading-relaxed text-slate-400">{item.desc}</p>
            </div>
          ))}
        </div>
      </section>

      {/* Features */}
      <section className="container-page py-20">
        <SectionHeading
          eyebrow={m.featuresEyebrow}
          title={m.featuresTitle}
          desc={m.featuresDesc}
        />
        <div className="mt-12">
          <FeatureGrid locale={locale} />
        </div>
      </section>

      {/* How it works */}
      <section className="container-page py-20">
        <SectionHeading
          eyebrow={m.stepsEyebrow}
          title={m.stepsTitle}
          desc={m.stepsDesc}
        />
        <div className="mt-12 grid gap-5 md:grid-cols-3">
          {steps.map((step, i) => (
            <div key={step.title} className="card relative p-6">
              <span className="absolute right-6 top-5 text-5xl font-bold text-white/5">
                {i + 1}
              </span>
              <div className="mb-3 inline-flex h-9 w-9 items-center justify-center rounded-lg bg-brand-500/15 text-sm font-semibold text-brand-200 ring-1 ring-inset ring-brand-500/25">
                {i + 1}
              </div>
              <h3 className="text-base font-semibold text-white">{step.title}</h3>
              <p className="mt-2 text-sm leading-relaxed text-slate-400">{step.desc}</p>
            </div>
          ))}
        </div>
      </section>

      {/* Docs teaser */}
      <section className="container-page py-20">
        <SectionHeading eyebrow={m.docsEyebrow} title={m.docsTitle} desc={m.docsDesc} />
        <div className="mt-12 grid gap-5 sm:grid-cols-2 lg:grid-cols-4">
          {m.docsItems.map((item, index) => (
            <Link
              key={item.href}
              href={item.href}
              className="card group flex flex-col p-6 transition hover:border-white/20 hover:bg-white/[0.05]"
            >
              <div className="mb-4 inline-flex h-10 w-10 items-center justify-center rounded-xl bg-accent-500/10 text-accent-400 ring-1 ring-inset ring-accent-500/20">
                <Icon name={DOC_ICONS[index]} className="h-5 w-5" />
              </div>
              <h3 className="text-base font-semibold text-white">{item.title}</h3>
              <p className="mt-2 flex-1 text-sm leading-relaxed text-slate-400">{item.desc}</p>
              <span className="mt-4 inline-flex items-center gap-1.5 text-xs font-medium text-brand-300">
                {docs.read}
                <Icon name="arrow" className="h-3.5 w-3.5 transition group-hover:translate-x-0.5" />
              </span>
            </Link>
          ))}
        </div>
        <div className="mt-10 text-center">
          <Link href="/docs" className="btn-ghost">
            {m.docsAll}
            <Icon name="arrow" className="h-4 w-4" />
          </Link>
        </div>
      </section>

      {/* Download teaser */}
      <section className="container-page py-20">
        <SectionHeading
          eyebrow={m.downloadEyebrow}
          title={m.downloadTitle}
          desc={m.downloadDesc}
        />
        <div className="mt-12">
          <DownloadGrid locale={locale} />
        </div>
      </section>

      {/* Final CTA */}
      <section className="container-page pb-8">
        <div className="relative overflow-hidden rounded-3xl border border-white/10 bg-gradient-to-br from-brand-600/20 via-ink-800 to-accent-500/10 px-8 py-16 text-center">
          <div className="pointer-events-none absolute inset-0 bg-radial-brand opacity-60" />
          <div className="relative">
            <h2 className="text-3xl font-semibold tracking-tight text-white sm:text-4xl">
              {m.finalTitle}
            </h2>
            <p className="mx-auto mt-3 max-w-xl text-slate-300">{m.finalDesc}</p>
            <div className="mt-8 flex flex-col items-center justify-center gap-3 sm:flex-row">
              <Link href="/auth/register" className="btn-primary w-full sm:w-auto">
                {m.finalRegister}
              </Link>
              <Link href="/download" className="btn-ghost w-full sm:w-auto">
                {m.finalDownload}
              </Link>
            </div>
          </div>
        </div>
      </section>
    </>
  );
}
