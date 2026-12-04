"use client";

import Link from "next/link";
import { useMessages } from "@/components/locale-provider";

export function UpgradeNotice({ feature }: { feature: string }) {
  const m = useMessages().dashboard;
  return (
    <div className="card p-10 text-center">
      <h2 className="text-lg font-semibold text-white">
        {m.upgradeTitle.replace("{feature}", feature)}
      </h2>
      <p className="mx-auto mt-2 max-w-md text-sm text-slate-400">{m.upgradeDesc}</p>
      <Link href="/dashboard/billing?plan=vip" className="btn-primary mt-6">
        {m.upgradeCta}
      </Link>
    </div>
  );
}
