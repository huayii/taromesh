import { redirect } from "next/navigation";
import { apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";
import type { AccountPeersResponse } from "@/lib/types";
import { PeersPanel } from "@/components/peers-panel";

export default async function DashboardPage() {
  const token = await getSessionToken();
  if (!token) redirect("/auth/login");

  const locale = await getLocale();
  const m = t(locale).dashboard;

  let data: AccountPeersResponse | null = null;
  let error = "";
  try {
    data = await apiFetch<AccountPeersResponse>("/api/v1/account/peers?page=1&page_size=10", {
      token,
    });
  } catch (e) {
    error = e instanceof Error ? e.message : m.readFailed;
  }

  if (!data || error) {
    return (
      <div className="card p-6 text-sm text-rose-300">
        {m.readFailed}: {error || m.unknown}
      </div>
    );
  }

  return (
    <div>
      <h1 className="text-2xl font-semibold text-white">{m.nodesTitle}</h1>
      <p className="mt-1 text-sm text-slate-400">{m.nodesDesc}</p>
      <div className="mt-8">
        <PeersPanel initial={data} />
      </div>
    </div>
  );
}
