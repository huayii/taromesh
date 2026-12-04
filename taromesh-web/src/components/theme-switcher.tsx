"use client";

import { Icon } from "@/components/icons";
import { useTheme } from "@/components/theme-provider";
import { useMessages } from "@/components/locale-provider";
import { THEME_COOKIE, type Theme } from "@/lib/theme";

/** 蓝白 / 深色主题切换：写 Cookie + 立即切换 html.dark，无需刷新。 */
export function ThemeSwitcher({ className = "" }: { className?: string }) {
  const { theme, setTheme } = useTheme();
  const m = useMessages();
  const next: Theme = theme === "dark" ? "light" : "dark";

  function toggle() {
    document.cookie = `${THEME_COOKIE}=${next}; path=/; max-age=31536000; samesite=lax`;
    document.documentElement.classList.toggle("dark", next === "dark");
    setTheme(next);
  }

  return (
    <button
      type="button"
      onClick={toggle}
      title={next === "dark" ? m.nav.themeDark : m.nav.themeLight}
      aria-label={next === "dark" ? m.nav.themeDark : m.nav.themeLight}
      className={`inline-flex h-9 w-9 items-center justify-center rounded-lg border border-white/10 text-slate-400 transition hover:bg-white/5 hover:text-white ${className}`}
    >
      <Icon name={theme === "dark" ? "sun" : "moon"} className="h-4 w-4" />
    </button>
  );
}
