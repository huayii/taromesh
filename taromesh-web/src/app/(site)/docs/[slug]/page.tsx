import type { Metadata } from "next";
import Link from "next/link";
import { notFound } from "next/navigation";
import { Icon } from "@/components/icons";
import { DocBlocks } from "@/components/docs/doc-blocks";
import { DOC_ORDER, getDoc, getDocNeighbors, isDocSlug } from "@/lib/docs";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import { resolveLocalAssetUrls } from "@/lib/download-links";

export const dynamicParams = false;

export function generateStaticParams() {
  return DOC_ORDER.map((slug) => ({ slug }));
}

type Props = { params: Promise<{ slug: string }> };

export async function generateMetadata({ params }: Props): Promise<Metadata> {
  const { slug } = await params;
  const locale = await getLocale();
  const page = getDoc(locale, slug);
  if (!page) return {};
  return { title: `${page.title} · ${t(locale).nav.docs}`, description: page.summary };
}

export default async function DocDetailPage({ params }: Props) {
  const { slug } = await params;
  const locale = await getLocale();
  const m = t(locale).docs;
  const page = isDocSlug(slug) ? getDoc(locale, slug) : undefined;
  if (!page) notFound();

  const groupTitle = page.group === "guides" ? m.guidesTitle : m.deployTitle;
  const { prev, next } = getDocNeighbors(locale, page.slug);
  const localAssets = await resolveLocalAssetUrls();
  const localHref = (href: string | undefined) => {
    if (!href) return href;
    for (const [asset, url] of Object.entries(localAssets)) {
      if (href.endsWith(`/${asset}`)) return url;
    }
    return href;
  };
  const sections = page.sections.map((section) => ({
    ...section,
    blocks: section.blocks.map((block) =>
      block.type === "cards"
        ? {
            ...block,
            items: block.items.map((card) => ({ ...card, href: localHref(card.href) ?? card.href })),
          }
        : block,
    ),
  }));

  return (
    <article>
      <nav aria-label="Breadcrumb" className="flex flex-wrap items-center gap-1.5 text-xs text-slate-500">
        <Link href="/" className="transition hover:text-white">
          {m.home}
        </Link>
        <span aria-hidden="true">/</span>
        <Link href="/docs" className="transition hover:text-white">
          {m.docs}
        </Link>
        <span aria-hidden="true">/</span>
        <span className="text-slate-400">{groupTitle}</span>
        <span aria-hidden="true">/</span>
        <span className="text-slate-300">{page.title}</span>
      </nav>

      <header className="mt-5 border-b border-white/10 pb-7">
        <div className="flex items-start gap-4">
          <span className="hidden h-12 w-12 shrink-0 items-center justify-center rounded-2xl bg-brand-500/10 text-brand-300 ring-1 ring-inset ring-brand-500/20 sm:inline-flex">
            <Icon name={page.icon} className="h-6 w-6" />
          </span>
          <div className="min-w-0">
            <h1 className="break-words text-2xl font-semibold tracking-tight text-white sm:text-3xl">{page.title}</h1>
            <p className="mt-3 text-base leading-relaxed text-slate-400">{page.summary}</p>
          </div>
        </div>
        <div className="mt-5 flex flex-wrap gap-2">
          <span className="chip">{m.updated}</span>
          <span className="chip">{groupTitle}</span>
        </div>
      </header>

      <div className="mt-8 xl:grid xl:grid-cols-[minmax(0,1fr)_190px] xl:gap-10">
        <div className="min-w-0">
          {sections.map((section, index) => (
            <section
              key={section.id}
              id={section.id}
              className={`scroll-mt-24 border-b border-white/5 pb-9 ${index === 0 ? "pt-0" : "pt-8"}`}
            >
              <h2 className="text-xl font-semibold tracking-tight text-white sm:text-2xl">{section.title}</h2>
              <div className="mt-5">
                <DocBlocks blocks={section.blocks} />
              </div>
            </section>
          ))}

          {(prev || next) && (
            <nav className="mt-8 grid gap-4 sm:grid-cols-2">
              {prev ? (
                <Link
                  href={`/docs/${prev.slug}`}
                  className="card group block p-4 transition hover:border-white/20 hover:bg-white/[0.05]"
                >
                  <span className="text-xs text-slate-500">{m.prev}</span>
                  <span className="mt-1.5 flex items-center gap-2 text-sm font-medium text-white">
                    <Icon name="arrow" className="h-4 w-4 rotate-180 text-brand-300" />
                    {prev.title}
                  </span>
                </Link>
              ) : (
                <span className="hidden sm:block" />
              )}
              {next && (
                <Link
                  href={`/docs/${next.slug}`}
                  className="card group block p-4 text-right transition hover:border-white/20 hover:bg-white/[0.05] sm:col-start-2"
                >
                  <span className="text-xs text-slate-500">{m.next}</span>
                  <span className="mt-1.5 flex items-center justify-end gap-2 text-sm font-medium text-white">
                    {next.title}
                    <Icon name="arrow" className="h-4 w-4 text-brand-300" />
                  </span>
                </Link>
              )}
            </nav>
          )}
        </div>

        <aside className="hidden xl:block">
          <div className="sticky top-24">
            <p className="text-xs font-semibold uppercase tracking-[0.18em] text-slate-500">{m.tocTitle}</p>
            <ul className="mt-3 space-y-2 border-l border-white/10 text-sm">
              {page.sections.map((section) => (
                <li key={section.id}>
                  <a
                    href={`#${section.id}`}
                    className="-ml-px block border-l border-transparent pl-3 leading-5 text-slate-400 transition hover:border-brand-400 hover:text-white"
                  >
                    {section.title}
                  </a>
                </li>
              ))}
            </ul>
          </div>
        </aside>
      </div>
    </article>
  );
}
