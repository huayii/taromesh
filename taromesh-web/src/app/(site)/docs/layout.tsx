import { DocsNav, type DocsNavGroup } from "@/components/docs/docs-nav";
import { getDocs, DOC_GROUPS } from "@/lib/docs";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export default async function DocsLayout({ children }: { children: React.ReactNode }) {
  const locale = await getLocale();
  const m = t(locale).docs;
  const pages = getDocs(locale);
  const groups: DocsNavGroup[] = DOC_GROUPS.map((key) => ({
    key,
    label: key === "guides" ? m.guidesTitle : m.deployTitle,
    items: pages
      .filter((page) => page.group === key)
      .map((page) => ({ href: `/docs/${page.slug}`, label: page.title, icon: page.icon })),
  }));

  return (
    <div className="container-page py-10 lg:py-14">
      <div className="lg:grid lg:grid-cols-[250px_minmax(0,1fr)] lg:gap-12">
        <DocsNav groups={groups} title={m.sidebarTitle} homeHref="/docs" homeLabel={m.backToList} />
        <div className="min-w-0">{children}</div>
      </div>
    </div>
  );
}
