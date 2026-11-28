import type { Metadata } from "next";
import { DownloadGrid } from "@/components/download-grid";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).downloadPage;
  return { title: m.title, description: m.description };
}

export default async function DownloadPage() {
  const locale = await getLocale();
  const m = t(locale).downloadPage;

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />

      <div className="mt-14">
        <DownloadGrid locale={locale} />
      </div>

      <div className="mx-auto mt-14 max-w-3xl space-y-3 text-sm leading-relaxed text-slate-500">
        {m.notes.map((note) => (
          <p key={note}>· {note}</p>
        ))}
      </div>
    </div>
  );
}
