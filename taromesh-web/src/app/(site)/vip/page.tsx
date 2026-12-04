import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).vipPage;
  return { title: m.title, description: m.description };
}

export default async function VipPage() {
  const locale = await getLocale();
  const m = t(locale).vipPage;

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mx-auto mt-14 max-w-3xl">
        <div className="card relative border-brand-500/40 bg-brand-500/[0.06] p-8 shadow-glow">
          <div className="flex flex-wrap items-end justify-between gap-4">
            <div>
              <h2 className="text-xl font-semibold text-white">{m.title}</h2>
              <p className="mt-1 text-sm text-slate-400">{m.description}</p>
            </div>
            <div className="flex items-end gap-1">
              <span className="text-4xl font-bold tracking-tight text-white">{m.price}</span>
              <span className="pb-1.5 text-sm text-slate-400">{m.unit}</span>
            </div>
          </div>

          <ul className="mt-8 grid gap-3 sm:grid-cols-2">
            {m.features.map((feature) => (
              <li key={feature} className="flex gap-2.5 text-sm text-slate-300">
                <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                <span>{feature}</span>
              </li>
            ))}
          </ul>

          <div className="mt-8 flex flex-col gap-3 sm:flex-row">
            <Link href="/dashboard/billing?plan=vip" className="btn-primary">
              {m.ctaLogin}
            </Link>
            <Link href="/auth/register" className="btn-ghost">
              {m.cta}
            </Link>
          </div>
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
