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
