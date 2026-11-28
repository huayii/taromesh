"use client";

import { LOCALE_COOKIE, type Locale } from "@/lib/i18n";
import { useLocale } from "@/components/locale-provider";

const OPTIONS: { value: Locale; label: string }[] = [
  { value: "zh", label: "中文" },
  { value: "en", label: "EN" },
];

/** 手动切换语言：写 Cookie 后整页刷新，服务端按新语言重新渲染。 */
export function LocaleSwitcher({ className = "" }: { className?: string }) {
  const current = useLocale();

  function choose(locale: Locale) {
    if (locale === current) return;
    document.cookie = `${LOCALE_COOKIE}=${locale}; path=/; max-age=31536000; samesite=lax`;
    window.location.reload();
  }

  return (
    <div
      className={`inline-flex items-center rounded-lg border border-white/10 p-0.5 text-xs ${className}`}
      role="group"
      aria-label="Language"
    >
      {OPTIONS.map((option) => (
        <button
          key={option.value}
          type="button"
          onClick={() => choose(option.value)}
          className={`rounded-md px-2 py-1 transition ${
            current === option.value
              ? "bg-white/10 text-white"
              : "text-slate-400 hover:text-white"
          }`}
          aria-pressed={current === option.value}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
