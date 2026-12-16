import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).pricingPage;
  return { title: m.title, description: m.description };
}

export default async function PricingPage() {
  const locale = await getLocale();
  const m = t(locale).pricingPage;
  const vip = t(locale).vipPage;
  const support = t(locale).supportPage;
  const supportPlan = support.packages[0];

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mt-14 card flex flex-col gap-5 border-emerald-400/25 bg-emerald-500/[0.06] p-8 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <p className="section-eyebrow !text-emerald-300">{m.freeTitle}</p>
          <p className="mt-2 max-w-2xl text-sm leading-relaxed text-slate-300">{m.freeDesc}</p>
          <Link
            href="/docs"
            className="mt-2 inline-flex items-center gap-1.5 text-xs font-medium text-brand-300 transition hover:text-brand-200"
          >
            <Icon name="files" className="h-3.5 w-3.5" />
            {t(locale).docs.read}
          </Link>
        </div>
        <Link href="/download" className="btn-primary shrink-0">
          <Icon name="download" className="h-4 w-4" />
          {m.freeCta}
        </Link>
      </div>

      <div className="mt-8 grid gap-6 lg:grid-cols-2">
        <div className="card relative flex flex-col border-brand-500/40 bg-brand-500/[0.06] p-8 shadow-glow">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <p className="text-xs font-semibold uppercase tracking-[0.16em] text-brand-300">{m.licenseLabel}</p>
              <h2 className="mt-1.5 text-lg font-semibold text-white">{vip.title}</h2>
            </div>
            <div className="flex items-end gap-1">
              <span className="text-3xl font-bold tracking-tight text-white">{vip.price}</span>
              <span className="pb-1 text-sm text-slate-400">{vip.unit}</span>
            </div>
          </div>
          <p className="mt-2 text-sm text-slate-400">{vip.description}</p>
          <ul className="mt-6 space-y-3 text-sm text-slate-300">
            {vip.features.slice(0, 4).map((feature) => (
              <li key={feature} className="flex gap-2.5">
                <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                <span>{feature}</span>
              </li>
            ))}
          </ul>
          <Link href="/vip" className="btn-primary mt-8 w-full">
            {vip.cta}
          </Link>
        </div>

        <div className="card flex flex-col p-8">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div>
              <p className="text-xs font-semibold uppercase tracking-[0.16em] text-brand-300">{m.supportLabel}</p>
              <h2 className="mt-1.5 text-lg font-semibold text-white">{supportPlan.name}</h2>
            </div>
            <span className="text-sm font-medium text-brand-200">{supportPlan.price}</span>
          </div>
          <p className="mt-2 text-sm text-slate-400">{supportPlan.desc}</p>
          <ul className="mt-6 space-y-3 text-sm text-slate-300">
            {supportPlan.features.map((feature) => (
              <li key={feature} className="flex gap-2.5">
                <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                <span>{feature}</span>
              </li>
            ))}
          </ul>
          <Link href="/support" className="btn-ghost mt-8 w-full">
            {support.eyebrow}
          </Link>
        </div>
      </div>

      <div className="mt-20">
        <SectionHeading title={m.faqTitle} />
        <div className="mx-auto mt-10 grid max-w-4xl gap-4 sm:grid-cols-2">
          {m.faq.map((item) => (
            <div key={item.q} className="card p-6">
              <h3 className="text-sm font-semibold text-white">{item.q}</h3>
              <p className="mt-2 text-sm leading-relaxed text-slate-400">{item.a}</p>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}
