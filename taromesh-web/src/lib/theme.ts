/**
 * 站点主题：默认「蓝白」浅色，可手动切换到深色。
 *
 * 选择写入 Cookie，服务端渲染时就直接带上 `dark` 类，避免首屏闪白/闪黑。
 */
export type Theme = "light" | "dark";

export const THEME_COOKIE = "taromesh_theme";
export const DEFAULT_THEME: Theme = "light";

export function normalizeTheme(value: string | null | undefined): Theme | null {
  const v = (value ?? "").trim().toLowerCase();
  if (v === "light" || v === "white") return "light";
  if (v === "dark" || v === "night") return "dark";
  return null;
}
