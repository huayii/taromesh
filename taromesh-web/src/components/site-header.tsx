"use client";

import { useState } from "react";
import Link from "next/link";
import { Icon, Logo } from "@/components/icons";
import { LocaleSwitcher } from "@/components/locale-switcher";
import { ThemeSwitcher } from "@/components/theme-switcher";
import { useMessages } from "@/components/locale-provider";

export function SiteHeader() {
  const [open, setOpen] = useState(false);
  const m = useMessages();
  const nav = [
    { href: "/features", label: m.nav.features },
    { href: "/download", label: m.nav.download },
    { href: "/self-host", label: m.nav.selfHost },
    { href: "/pricing", label: m.nav.pricing },
    { href: "/support", label: m.nav.support },
  ];

  return (
    <header className="sticky top-0 z-50 border-b border-white/5 bg-ink-950/80 backdrop-blur-md">
      <div className="container-page flex h-16 items-center justify-between">
        <Link href="/" className="flex items-center gap-2.5" onClick={() => setOpen(false)}>
          <Logo />
          <span className="text-lg font-semibold tracking-tight text-white">TaroMesh</span>
        </Link>

        <nav className="hidden items-center gap-7 text-sm text-slate-300 md:flex">
          {nav.map((item) => (
            <Link key={item.href} href={item.href} className="transition hover:text-white">
              {item.label}
            </Link>
          ))}
        </nav>

        <div className="flex items-center gap-2 sm:gap-3">
          <ThemeSwitcher />
          <LocaleSwitcher className="hidden sm:inline-flex" />
          <Link
            href="/auth/login"
            className="hidden rounded-lg px-3 py-2 text-sm text-slate-300 transition hover:text-white sm:inline-flex"
          >
            {m.nav.login}
          </Link>
          <Link href="/auth/register" className="btn-primary !px-4 !py-2">
            {m.nav.start}
          </Link>
          <button
            type="button"
            onClick={() => setOpen((value) => !value)}
            className="inline-flex h-9 w-9 items-center justify-center rounded-lg border border-white/10 text-slate-300 transition hover:bg-white/5 hover:text-white md:hidden"
            aria-label={m.nav.menu}
            aria-expanded={open}
          >
            <Icon name="menu" className="h-5 w-5" />
          </button>
        </div>
      </div>

      {open && (
        <div className="border-t border-white/5 bg-ink-950/95 md:hidden">
          <nav className="container-page flex flex-col gap-1 py-3 text-sm">
            {nav.map((item) => (
              <Link
                key={item.href}
                href={item.href}
                onClick={() => setOpen(false)}
                className="rounded-lg px-3 py-2.5 text-slate-300 transition hover:bg-white/5 hover:text-white"
              >
                {item.label}
              </Link>
            ))}
            <div className="my-2 h-px bg-white/10" />
            <Link
              href="/auth/login"
              onClick={() => setOpen(false)}
              className="rounded-lg px-3 py-2.5 text-slate-300 transition hover:bg-white/5 hover:text-white"
            >
              {m.nav.login}
            </Link>
            <Link
              href="/auth/register"
              onClick={() => setOpen(false)}
              className="rounded-lg px-3 py-2.5 text-brand-300 transition hover:bg-white/5"
            >
              {m.nav.start}
            </Link>
            <div className="mt-2 flex items-center justify-between gap-3 px-3 pb-2">
              <LocaleSwitcher />
              <ThemeSwitcher />
            </div>
          </nav>
        </div>
      )}
    </header>
  );
}
