/**
 * 轻量 i18n：英文文案作为 msgid，中文放在 `i18n.zh.ts` 的字典里。
 *
 * - 默认按系统/浏览器语言自动选择：`zh*` → 中文，其它一律英文；
 * - 找不到对应翻译时**回退英文**（msgid 本身就是英文）；
 * - 用户可在设置里手动指定（localStorage `taromesh.lang` = auto/zh/en），
 *   切换后广播 `taromesh-lang` 事件，根组件重渲染即可（无需刷新页面）。
 *
 * 这里刻意不引入第三方依赖：桌面端/Web 端共用同一套字符串，体积最小。
 */
import { ZH } from "./i18n.zh.ts";

export type Lang = "zh" | "en";
export type LangPref = Lang | "auto";

const STORAGE_KEY = "taromesh.lang";

/** 当前生效语言（模块级缓存，`t()` 可在任意位置同步调用）。 */
let current: Lang = "en";
/** 用户偏好（auto/zh/en），用于设置页回显。 */
let preference: LangPref = "auto";

function systemLang(): Lang {
  if (typeof navigator === "undefined") return "en";
  const tag = (navigator.language || "").toLowerCase();
  return tag.startsWith("zh") ? "zh" : "en";
}

function readPreference(): LangPref {
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (stored === "zh" || stored === "en" || stored === "auto") return stored;
  } catch {
    /* 隐私模式/无 localStorage：按自动处理 */
  }
  return "auto";
}

/** 应用用户偏好并返回生效语言。 */
function applyPreference(pref: LangPref): Lang {
  preference = pref;
  current = pref === "auto" ? systemLang() : pref;
  return current;
}

applyPreference(readPreference());

// 同步 <html lang>，便于辅助技术与浏览器排版。
if (typeof document !== "undefined") {
  document.documentElement.lang = (current as Lang) === "zh" ? "zh-CN" : "en";
}

/** 当前语言。 */
export function lang(): Lang {
  return current;
}

/** 当前偏好（auto/zh/en）。 */
export function langPreference(): LangPref {
  return preference;
}

/**
 * 设置语言偏好。`auto` 跟随系统；显式 zh/en 覆盖。
 * 通过事件通知根组件重渲染（`t()` 的结果在渲染期读取）。
 */
export function setLang(pref: LangPref): void {
  applyPreference(pref);
  if (typeof document !== "undefined") {
    document.documentElement.lang = current === "zh" ? "zh-CN" : "en";
  }
  try {
    localStorage.setItem(STORAGE_KEY, pref);
  } catch {
    /* 忽略持久化失败 */
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(new Event("taromesh-lang"));
  }
}

export type Vars = Record<string, string | number | boolean | null | undefined>;

/**
 * 翻译：`t("Mesh")` / `t("Joined {name}", { name })`。
 *
 * - 英文：原样返回（缺失即英文，满足“找不到匹配显示英文”）；
 * - 中文：查 `i18n.zh.ts`，缺失时回退英文；
 * - `{key}` 占位符用 `vars` 替换，缺失的占位符保留原样便于排查。
 */
export function t(message: string, vars?: Vars): string {
  let text = current === "zh" ? (ZH[message] ?? message) : message;
  if (vars) {
    text = text.replace(/\{(\w+)\}/g, (match, key: string) => {
      const value = vars[key];
      return value === undefined || value === null ? match : String(value);
    });
  }
  return text;
}

/** 语言显示名（设置页用）。 */
export function langLabel(pref: LangPref): string {
  if (pref === "auto") return current === "zh" ? "自动" : "Auto";
  if (pref === "zh") return "中文";
  return "English";
}
