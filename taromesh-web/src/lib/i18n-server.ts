import { cookies, headers } from "next/headers";
import { LOCALE_COOKIE, normalizeLocale, pickLocale, type Locale } from "@/lib/i18n";

/**
 * 服务端读取当前语言（Cookie 优先，其次浏览器头）。
 *
 * 单独放在这个文件里：客户端组件只应 import `@/lib/i18n`（纯数据），
 * 一旦把 `next/headers` 带进客户端 bundle，Next 会直接构建失败。
 */
export async function getLocale(): Promise<Locale> {
  const cookieStore = await cookies();
  const fromCookie = normalizeLocale(cookieStore.get(LOCALE_COOKIE)?.value);
  if (fromCookie) return fromCookie;
  const headerStore = await headers();
  return pickLocale(headerStore.get("accept-language"));
}
