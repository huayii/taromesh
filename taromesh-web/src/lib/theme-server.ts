import { cookies } from "next/headers";
import { DEFAULT_THEME, normalizeTheme, THEME_COOKIE, type Theme } from "@/lib/theme";

/** 服务端读取主题 Cookie；未选择时使用默认蓝白主题。 */
export async function getTheme(): Promise<Theme> {
  const cookieStore = await cookies();
  return normalizeTheme(cookieStore.get(THEME_COOKIE)?.value) ?? DEFAULT_THEME;
}
