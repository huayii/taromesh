import { redirect } from "next/navigation";
import { apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { MyBranding } from "@/lib/types";
import { BrandingForm } from "@/components/branding-form";
import { UpgradeNotice } from "@/components/upgrade-notice";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export default async function BrandingPage() {
  const token = await getSessionToken();
  if (!token) redirect("/auth/login");

  const m = t(await getLocale()).dashboard;
  let data: MyBranding | null = null;
  let error = "";
  try {
    data = await apiFetch<MyBranding>("/api/v1/account/branding", { token });
  } catch (e) {
    error = e instanceof Error ? e.message : m.readFailed;
  }

  return (
    <div>
      <h1 className="text-2xl font-semibold text-white">{m.brandingTitle}</h1>
      <p className="mt-1 text-sm text-slate-400">{m.brandingDesc}</p>
      <div className="mt-8">
        {!data || error ? (
          <div className="card p-6 text-sm text-rose-300">
            {m.readFailed}: {error || m.unknown}
          </div>
        ) : !data.editable ? (
          <UpgradeNotice feature={m.brandingTitle} />
        ) : (
          <BrandingForm initial={data} />
        )}
      </div>
    </div>
  );
}
