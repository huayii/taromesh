import Link from "next/link";
import { Icon } from "@/components/icons";
import { PLANS } from "@/lib/site-config";

export function PricingCards({ compact = false }: { compact?: boolean }) {
  return (
    <div className="grid gap-6 lg:grid-cols-2">
      {PLANS.map((plan) => (
        <div
          key={plan.key}
          className={`card relative flex flex-col p-8 ${
            plan.highlight ? "border-brand-500/40 bg-brand-500/[0.06] shadow-glow" : ""
          }`}
        >
          {plan.badge && (
            <span className="chip absolute right-6 top-6 !border-brand-400/30 !bg-brand-500/15 !text-brand-200">
              {plan.badge}
            </span>
          )}
          <h3 className="text-lg font-semibold text-white">{plan.name}</h3>
          <p className="mt-1 text-sm text-slate-400">{plan.blurb}</p>
          <div className="mt-5 flex items-end gap-1">
            <span className="text-4xl font-bold tracking-tight text-white">{plan.price}</span>
            <span className="pb-1.5 text-sm text-slate-400">{plan.unit}</span>
          </div>
          {!compact && (
            <ul className="mt-6 space-y-3 text-sm">
              {plan.features.map((f) => (
                <li key={f} className="flex gap-2.5 text-slate-300">
                  <Icon name="check" className="mt-0.5 h-4 w-4 shrink-0 text-accent-400" />
                  <span>{f}</span>
                </li>
              ))}
            </ul>
          )}
          <Link
            href={plan.ctaHref}
            className={`mt-8 w-full ${plan.highlight ? "btn-primary" : "btn-ghost"}`}
          >
            {plan.cta}
          </Link>
        </div>
      ))}
    </div>
  );
}
