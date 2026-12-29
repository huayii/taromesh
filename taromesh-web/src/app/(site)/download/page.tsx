import type { Metadata } from "next";
import Link from "next/link";
import { DownloadGrid } from "@/components/download-grid";
import { ServerDownloads } from "@/components/server-downloads";
import { SectionHeading } from "@/components/section-heading";
import { Icon } from "@/components/icons";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import { RELEASE_VERSION } from "@/lib/site-config";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).downloadPage;
  return { title: m.title, description: m.description };
}

export default async function DownloadPage({
  searchParams,
}: {
  searchParams?: Promise<{ platform?: string; arch?: string }>;
}) {
  const locale = await getLocale();
  const m = t(locale).downloadPage;
  const docs = t(locale).docs;
  const params = (await searchParams) ?? {};

  return (
    <div className="container-page py-20">
      <SectionHeading eyebrow={m.eyebrow} title={m.heading} desc={m.desc} />
      <p className="mt-5 text-center text-xs font-medium uppercase tracking-[0.18em] text-slate-500">
        {m.versionLabel} {RELEASE_VERSION}
      </p>

      <div className="mt-12">
        <DownloadGrid
          locale={locale}
          recommendedPlatform={typeof params.platform === "string" ? params.platform : undefined}
          recommendedArch={typeof params.arch === "string" ? params.arch : undefined}
        />
      </div>

      <div className="mx-auto mt-12 max-w-3xl space-y-3 text-sm leading-relaxed text-slate-500">
        {m.notes.map((note) => (
          <p key={note}>· {note}</p>
        ))}
      </div>

      <div className="mt-20 border-t border-white/10 pt-16">
        <SectionHeading eyebrow={docs.deployTitle} title={m.serverTitle} desc={m.serverDesc} />
        <div className="mt-12">
          <ServerDownloads locale={locale} />
        </div>
      </div>

      <div className="mt-12 flex flex-col items-center justify-center gap-3 sm:flex-row">
        <Link href="/docs/web-server" className="btn-primary">
          {docs.deployTitle}
          <Icon name="arrow" className="h-4 w-4" />
        </Link>
        <Link href="/self-host" className="btn-ghost">
          {m.selfHost}
        </Link>
      </div>
    </div>
  );
}
