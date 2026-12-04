/**
 * 轻量 i18n（web-server 管理控制台）：英文文案作为 msgid，中文映射在
 * `i18n.zh.ts`。语言跟随浏览器（`navigator.language`，`zh*` → 中文），
 * 找不到翻译回退英文。
 */
import { ZH } from "./i18n.zh";

export type Lang = "zh" | "en";

function syncHtmlLang(): void {
  if (typeof document !== "undefined") {
    document.documentElement.lang = navigator.language.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
  }
}

export const lang: Lang =
  typeof navigator !== "undefined" && (navigator.language || "").toLowerCase().startsWith("zh")
    ? "zh"
    : "en";

syncHtmlLang();

export type Vars = Record<string, string | number | boolean | null | undefined>;

/** 翻译：`t("Sign in")` / `t("Deleted {name}", { name })`。 */
export function t(message: string, vars?: Vars): string {
  let text = lang === "zh" ? (ZH[message] ?? message) : message;
  if (vars) {
    text = text.replace(/\{(\w+)\}/g, (match, key: string) => {
      const value = vars[key];
      return value === undefined || value === null ? match : String(value);
    });
  }
  return text;
}
