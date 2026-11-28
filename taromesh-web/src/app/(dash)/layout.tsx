import { redirect } from "next/navigation";
import { apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import { getLocale } from "@/lib/i18n-server";
import { isVip, type MeInfo } from "@/lib/types";
import { DashboardShell } from "@/components/dashboard-shell";
import { LocaleProvider } from "@/components/locale-provider";

export default async function DashboardLayout({ children }: { children: React.ReactNode }) {
  const token = await getSessionToken();
  if (!token) redirect("/auth/login");

  let me: MeInfo | null = null;
  try {
    me = await apiFetch<MeInfo>("/api/v1/auth/me", { token });
  } catch {
    // 会话失效时各页面会各自报错；这里只负责决定是否展示升级引导。
  }

  const locale = await getLocale();
  return (
    <LocaleProvider locale={locale}>
      <DashboardShell showVipBanner={me !== null && !isVip(me.role)}>
        {children}
      </DashboardShell>
    </LocaleProvider>
  );
}
