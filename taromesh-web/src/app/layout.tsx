import type { Metadata, Viewport } from "next";
import "./globals.css";
import { HTML_LANG, t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import { getTheme } from "@/lib/theme-server";
import { ThemeProvider } from "@/components/theme-provider";

export async function generateMetadata(): Promise<Metadata> {
  const locale = await getLocale();
  const m = t(locale).meta;
  return {
    title: {
      default: m.title,
      template: "%s · TaroMesh",
    },
    description: m.description,
    applicationName: "TaroMesh",
    // 站点图标与桌面/移动端共用同一份品牌矢量（public/ 由
    // scripts/gen-icons.py 生成，见 docs/icons.md）。
    icons: {
      icon: [
        { url: "/favicon-16x16.png", sizes: "16x16", type: "image/png" },
        { url: "/favicon-32x32.png", sizes: "32x32", type: "image/png" },
        { url: "/favicon-48x48.png", sizes: "48x48", type: "image/png" },
        { url: "/favicon-192x192.png", sizes: "192x192", type: "image/png" },
        { url: "/taromesh-icon.svg", type: "image/svg+xml" },
      ],
      apple: [{ url: "/apple-touch-icon.png", sizes: "180x180", type: "image/png" }],
      shortcut: ["/favicon.ico"],
    },
    manifest: "/site.webmanifest",
    keywords: [
      "remote access",
      "remote desktop",
      "file transfer",
      "end-to-end encryption",
      "WireGuard",
      "P2P",
      "TURN",
      "RDP",
      "self-host",
      "offline deployment",
    ],
  };
}

export async function generateViewport(): Promise<Viewport> {
  const theme = await getTheme();
  return {
    width: "device-width",
    initialScale: 1,
    themeColor: theme === "dark" ? "#07070d" : "#f4f8ff",
  };
}

export default async function RootLayout({
  children,
}: Readonly<{ children: React.ReactNode }>) {
  const locale = await getLocale();
  const theme = await getTheme();
  return (
    <html lang={HTML_LANG[locale]} className={theme === "dark" ? "dark" : undefined}>
      <body className="min-h-screen bg-ink-950">
        <ThemeProvider theme={theme}>{children}</ThemeProvider>
      </body>
    </html>
  );
}
