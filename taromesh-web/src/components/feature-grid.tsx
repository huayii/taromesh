import { Icon, type IconName } from "@/components/icons";
import { t, type Locale } from "@/lib/i18n";

export function FeatureGrid({ locale }: { locale: Locale }) {
  const features = t(locale).featureItems;

  return (
    <div className="grid gap-5 sm:grid-cols-2 lg:grid-cols-3">
      {features.map((f) => (
        <div
          key={f.title}
          className="card p-6 transition hover:border-white/20 hover:bg-white/[0.05]"
        >
          <div className="mb-4 inline-flex h-11 w-11 items-center justify-center rounded-xl bg-brand-500/10 text-brand-300 ring-1 ring-inset ring-brand-500/20">
            <Icon name={f.icon as IconName} className="h-5 w-5" />
          </div>
          <h3 className="text-base font-semibold text-white">{f.title}</h3>
          <p className="mt-2 text-sm leading-relaxed text-slate-400">{f.desc}</p>
          <div className="mt-4 flex flex-wrap gap-1.5">
            {f.tags.map((tag) => (
              <span key={tag} className="chip !px-2 !py-0.5 !text-[11px]">
                {tag}
              </span>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}
