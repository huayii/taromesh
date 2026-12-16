import type { Metadata } from "next";
import Link from "next/link";
import { Icon } from "@/components/icons";
import { FeatureGrid } from "@/components/feature-grid";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).featuresPage;
  return { title: m.title, description: m.description };
}

const ICONS = ["bolt", "shield", "globe"] as const;

export default async function FeaturesPage() {
  const locale = await getLocale();
  const m = t(locale).featuresPage;

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mt-14">
        <FeatureGrid locale={locale} />
      </div>

      <div className="mt-20 grid gap-5 md:grid-cols-3">
        {m.highlights.map((h, index) => (
          <div key={h.title} className="card p-6">
            <div className="mb-4 inline-flex h-10 w-10 items-center justify-center rounded-xl bg-accent-500/10 text-accent-400 ring-1 ring-inset ring-accent-500/20">
              <Icon name={ICONS[index]} className="h-5 w-5" />
            </div>
            <h3 className="text-base font-semibold text-white">{h.title}</h3>
            <p className="mt-2 text-sm leading-relaxed text-slate-400">{h.desc}</p>
          </div>
        ))}
      </div>

      <div className="mt-16 flex flex-col items-center justify-center gap-3 sm:flex-row">
        <Link href="/download" className="btn-primary">
          {m.cta}
          <Icon name="arrow" className="h-4 w-4" />
        </Link>
        <Link href="/docs" className="btn-ghost">
          <Icon name="files" className="h-4 w-4" />
          {m.docsCta}
        </Link>
      </div>
      <p className="mt-4 text-center text-sm text-slate-500">{m.docsDesc}</p>
    </div>
  );
}
