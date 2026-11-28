import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export default async function AuditPage() {
  const m = t(await getLocale()).dashboard;

  return (
    <div>
      <h1 className="text-2xl font-semibold text-white">{m.auditTitle}</h1>
      <p className="mt-1 text-sm text-slate-400">{m.auditDesc}</p>
      <div className="card mt-8 p-8">
        <h2 className="text-base font-semibold text-white">{m.auditVipTitle}</h2>
        <p className="mt-2 max-w-xl text-sm leading-relaxed text-slate-400">{m.auditVipDesc}</p>
        <p className="mt-3 text-xs text-slate-500">{m.auditNote}</p>
      </div>
    </div>
  );
}
