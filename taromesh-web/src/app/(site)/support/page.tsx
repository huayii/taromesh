import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import { getDoc } from "@/lib/docs";

const SUPPORT_EMAIL = "support@taromesh.com";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).supportPage;
  return { title: m.title, description: m.description };
}

export default async function SupportPage() {
  const locale = await getLocale();
  const m = t(locale).supportPage;
  const docs = t(locale).docs;
  const docLinks = ["web-server", "server", "clients"].map((slug) => ({
    slug,
    title: getDoc(locale, slug)?.title ?? slug,
  }));

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mt-14 grid gap-6 lg:grid-cols-2">
        {m.packages.map((pkg, index) => (
          <div
            key={pkg.name}
            className={`card flex flex-col p-8 ${
              index === 0 ? "border-brand-500/40 bg-brand-500/[0.06] shadow-glow" : ""
            }`}
          >
            <div className="flex flex-wrap items-end justify-between gap-3">
              <h2 className="text-lg font-semibold text-white">{pkg.name}</h2>
              <span className="text-sm font-medium text-brand-200">{pkg.price}</span>
            </div>
            <p className="mt-2 text-sm text-slate-400">{pkg.desc}</p>
            <ul className="mt-6 space-y-3 text-sm text-slate-300">
              {pkg.features.map((feature) => (
                <li key={feature} className="flex gap-2.5">
                  <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                  <span>{feature}</span>
                </li>
              ))}
            </ul>
            <Link
              href={index === 0 ? "/dashboard/billing?plan=deploy" : "/vip"}
              className={`mt-8 w-full ${index === 0 ? "btn-primary" : "btn-ghost"}`}
            >
              {index === 0 ? m.ctaBuy : m.ctaContact}
            </Link>
          </div>
        ))}
      </div>

      <div className="mx-auto mt-14 max-w-3xl rounded-2xl border border-white/10 bg-white/[0.02] px-5 py-4 text-center">
        <p className="text-xs font-semibold uppercase tracking-[0.16em] text-slate-500">{docs.sidebarTitle}</p>
        <div className="mt-2 flex flex-wrap items-center justify-center gap-x-4 gap-y-2 text-sm">
          {docLinks.map((doc) => (
            <Link key={doc.slug} href={`/docs/${doc.slug}`} className="text-brand-300 transition hover:text-brand-200">
              {doc.title}
            </Link>
          ))}
        </div>
        <p className="mt-2 text-xs leading-relaxed text-slate-500">{docs.helpDesc}</p>
      </div>

      <div className="mx-auto mt-16 max-w-2xl text-center">
        <h2 className="text-lg font-semibold text-white">{m.contactTitle}</h2>
        <p className="mt-2 text-sm text-slate-400">{m.contactDesc}</p>
        <a
          href={`mailto:${SUPPORT_EMAIL}?subject=TaroMesh%20support`}
          className="mt-4 inline-block text-brand-300 hover:text-brand-200"
        >
          {SUPPORT_EMAIL}
        </a>
        <p className="mt-6">
          <Link href="/pricing" className="text-sm text-brand-300 hover:text-brand-200">
            {m.viewLicense}
          </Link>
        </p>
      </div>
    </div>
  );
}
