import type { Metadata } from "next";
import { SectionHeading } from "@/components/section-heading";
import { t } from "@/lib/i18n";
import { getLocale } from "@/lib/i18n-server";

export async function generateMetadata(): Promise<Metadata> {
  const m = t(await getLocale()).donate;
  return { title: m.title, description: m.description };
}

export default async function DonatePage() {
  const locale = await getLocale();
  const m = t(locale).donate;

  return (
    <div className="container-page py-20">
      <SectionHeading title={m.title} desc={m.description} />

      <div className="mx-auto mt-14 grid max-w-4xl gap-6 sm:grid-cols-2">
        <div className="card p-8">
          <h2 className="text-base font-semibold text-white">{m.alipayTitle}</h2>
          <p className="mt-3 break-all font-mono text-sm text-brand-200">
            {m.alipayAccount}
          </p>
          <a
            href={`mailto:${m.alipayAccount}?subject=TaroMesh%20donation`}
            className="btn-ghost mt-6 w-full"
          >
            {m.alipayAccount}
          </a>
        </div>

        <div className="card p-8">
          <h2 className="text-base font-semibold text-white">{m.paypalTitle}</h2>
          <p className="mt-3 break-all font-mono text-sm text-brand-200">
            {m.paypalAccount}
          </p>
          <a
            href={`https://www.paypal.com/donate/?business=${encodeURIComponent(
              m.paypalAccount,
            )}&currency_code=USD`}
            target="_blank"
            rel="noopener noreferrer"
            className="btn-primary mt-6 w-full"
          >
            {m.paypalLink}
          </a>
        </div>
      </div>

      <p className="mx-auto mt-10 max-w-2xl text-center text-xs text-slate-500">{m.note}</p>
    </div>
  );
}
