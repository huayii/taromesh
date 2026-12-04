import { redirect } from "next/navigation";
import { apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { MyPolicy } from "@/lib/types";
import { NetworkForm } from "@/components/network-form";
import { UpgradeNotice } from "@/components/upgrade-notice";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export default async function NetworkPage() {
  const token = await getSessionToken();
  if (!token) redirect("/auth/login");

  const m = t(await getLocale()).dashboard;
  let data: MyPolicy | null = null;
  let error = "";
  try {
    data = await apiFetch<MyPolicy>("/api/v1/account/policy", { token });
  } catch (e) {
    error = e instanceof Error ? e.message : m.readFailed;
  }

  const editable = !!data && /^(vip|admin|system)$/i.test(data.role);

  return (
    <div>
      <h1 className="text-2xl font-semibold text-white">{m.networkTitle}</h1>
      <p className="mt-1 text-sm text-slate-400">{m.networkDesc}</p>
      <div className="mt-8">
        {!data || error ? (
          <div className="card p-6 text-sm text-rose-300">
            {m.readFailed}: {error || m.unknown}
          </div>
        ) : !editable ? (
          <UpgradeNotice feature="STUN / TURN" />
        ) : (
          <NetworkForm initial={data} />
        )}
      </div>
    </div>
  );
}
