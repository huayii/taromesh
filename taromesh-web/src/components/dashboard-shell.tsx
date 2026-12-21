"use client";

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { Logo } from "@/components/icons";
import { useLocale, useMessages } from "@/components/locale-provider";
import { FilingInfo } from "@/components/filing-info";
import { LocaleSwitcher } from "@/components/locale-switcher";
import { ThemeSwitcher } from "@/components/theme-switcher";

export function DashboardShell({
  children,
  showVipBanner = false,
}: {
  children: React.ReactNode;
  showVipBanner?: boolean;
}) {
  const pathname = usePathname();
  const router = useRouter();
  const locale = useLocale();
  const m = useMessages().dashboard;
  const NAV = m.nav;

  async function logout() {
    await fetch("/api/auth/logout", { method: "POST" });
    router.push("/");
    router.refresh();
  }

  return (
    <div className="min-h-screen bg-ink-950 lg:grid lg:grid-cols-[260px_1fr]">
      <aside className="border-b border-white/10 bg-ink-900/40 lg:sticky lg:top-0 lg:h-screen lg:border-b-0 lg:border-r">
        <div className="flex h-16 items-center justify-between px-5">
          <Link href="/" className="flex items-center gap-2.5">
            <Logo className="h-8 w-8" />
            <span className="text-base font-semibold tracking-tight text-white">TaroMesh</span>
          </Link>
          <div className="flex items-center gap-2">
            <ThemeSwitcher />
            <LocaleSwitcher />
            <button
              onClick={logout}
              className="rounded-lg px-2.5 py-1.5 text-xs text-rose-300 transition hover:bg-rose-500/10 lg:hidden"
            >
              {m.logout}
            </button>
          </div>
        </div>

        <nav className="flex gap-1 overflow-x-auto px-3 pb-3 lg:flex-col lg:gap-1.5 lg:overflow-visible lg:px-3 lg:pb-6">
          {NAV.map((item) => {
            const active =
              item.href === "/dashboard"
                ? pathname === "/dashboard"
                : pathname.startsWith(item.href);
            return (
              <Link
                key={item.href}
                href={item.href}
                aria-current={active ? "page" : undefined}
                className={`group flex shrink-0 flex-col rounded-xl px-3 py-2 transition lg:shrink ${
                  active
                    ? "bg-gradient-to-r from-brand-500/15 to-accent-500/10 text-white ring-1 ring-inset ring-brand-400/20"
                    : "text-slate-400 hover:bg-white/5 hover:text-white"
                }`}
              >
                <span className="whitespace-nowrap text-sm font-medium">{item.label}</span>
                <span className="mt-0.5 hidden whitespace-nowrap text-[11px] text-slate-500 lg:block">
                  {item.hint}
                </span>
              </Link>
            );
          })}
        </nav>

        <div className="hidden px-4 lg:absolute lg:bottom-6 lg:block lg:w-full">
          <button
            onClick={logout}
            className="w-full rounded-xl border border-white/10 px-3 py-2 text-sm text-slate-300 transition hover:border-rose-500/30 hover:bg-rose-500/10 hover:text-rose-200"
          >
            {m.logoutFull}
          </button>
          <Link
            href="/"
            className="mt-2 block rounded-xl px-3 py-2 text-center text-xs text-slate-500 transition hover:text-slate-300"
          >
            {m.backSite}
          </Link>
        </div>
      </aside>

      <main className="px-4 py-7 sm:px-8 sm:py-10">
        <div className="mx-auto w-full max-w-5xl">
          {showVipBanner && (
            <div className="mb-6 flex flex-col gap-3 rounded-2xl border border-brand-500/30 bg-brand-500/[0.08] p-5 sm:flex-row sm:items-center sm:justify-between">
              <div>
                <p className="text-sm font-semibold text-white">{m.vipBannerTitle}</p>
                <p className="mt-1 text-xs text-slate-400">{m.vipBannerDesc}</p>
              </div>
              <Link href="/dashboard/billing?plan=vip" className="btn-primary shrink-0 !px-4 !py-2 text-sm">
                {m.vipBannerCta}
              </Link>
            </div>
          )}
          {children}
          {locale === "zh" ? (
            <div className="mt-10 text-center text-xs text-slate-500">
              <FilingInfo locale={locale} />
            </div>
          ) : null}
        </div>
      </main>
    </div>
  );
}
