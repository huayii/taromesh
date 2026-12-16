"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { Icon, type IconName } from "@/components/icons";

export type DocsNavGroup = {
  key: string;
  label: string;
  items: { href: string; label: string; icon: IconName }[];
};

function NavLinks({
  groups,
  homeHref,
  homeLabel,
}: {
  groups: DocsNavGroup[];
  homeHref: string;
  homeLabel: string;
}) {
  const pathname = usePathname();
  const linkClass = (href: string, active: boolean) =>
    `flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm transition ${
      active
        ? "bg-brand-500/15 font-medium text-white ring-1 ring-inset ring-brand-500/25"
        : "text-slate-400 hover:bg-white/5 hover:text-white"
    }`;
  return (
    <>
      <Link href={homeHref} className={linkClass(homeHref, pathname === homeHref)}>
        <Icon name="files" className="h-4 w-4 shrink-0" />
        {homeLabel}
      </Link>
      {groups.map((group) => (
        <div key={group.key} className="mt-6">
          <p className="px-3 text-[11px] font-semibold uppercase tracking-[0.16em] text-slate-500">
            {group.label}
          </p>
          <ul className="mt-2 space-y-1">
            {group.items.map((item) => (
              <li key={item.href}>
                <Link href={item.href} className={linkClass(item.href, pathname === item.href)}>
                  <Icon name={item.icon} className="h-4 w-4 shrink-0" />
                  <span>{item.label}</span>
                </Link>
              </li>
            ))}
          </ul>
        </div>
      ))}
    </>
  );
}

/** 左侧文档目录（桌面端吸顶；移动端折叠为 details 面板）。 */
export function DocsNav({
  groups,
  title,
  homeHref,
  homeLabel,
}: {
  groups: DocsNavGroup[];
  title: string;
  homeHref: string;
  homeLabel: string;
}) {
  return (
    <>
      <details className="card mb-6 lg:hidden">
        <summary className="flex cursor-pointer list-none items-center justify-between px-4 py-3 text-sm font-medium text-white">
          {title}
          <Icon name="menu" className="h-4 w-4 text-slate-400" />
        </summary>
        <nav aria-label={title} className="border-t border-white/10 px-3 pb-4 pt-3">
          <NavLinks groups={groups} homeHref={homeHref} homeLabel={homeLabel} />
        </nav>
      </details>
      <aside className="hidden lg:block">
        <nav aria-label={title} className="sticky top-24 max-h-[calc(100vh-7rem)] overflow-y-auto pb-6 pr-2">
          <p className="px-3 text-xs font-semibold uppercase tracking-[0.2em] text-slate-500">{title}</p>
          <div className="mt-3">
            <NavLinks groups={groups} homeHref={homeHref} homeLabel={homeLabel} />
          </div>
        </nav>
      </aside>
    </>
  );
}
