import Link from "next/link";
import { Icon, Logo } from "@/components/icons";
import { useMessages } from "@/components/locale-provider";

const POINT_ICONS = ["network", "desktop", "shield"] as const;

/// 登录 / 注册共用的分栏外壳：桌面端左侧品牌叙事，右侧表单；
export function AuthShell({
  title,
  subtitle,
  children,
  footer,
}: {
  title: string;
  subtitle: string;
  children: React.ReactNode;
  footer: React.ReactNode;
}) {
  const m = useMessages().auth;
  return (
    <div className="relative isolate overflow-hidden">
      <div className="pointer-events-none absolute inset-0 bg-radial-brand" />
      <div className="grid-overlay-sm pointer-events-none absolute inset-0" />
      <div className="container-page relative grid min-h-[calc(100vh-4rem)] items-center gap-12 py-10 sm:py-14 lg:grid-cols-[1.05fr_0.95fr]">
        {/* 品牌面板（移动端隐藏，避免挤占表单空间） */}
        <section className="hidden lg:block">
          <Link href="/" className="inline-flex items-center gap-3">
            <Logo className="h-10 w-10" />
            <span className="text-xl font-semibold tracking-tight text-white">TaroMesh</span>
          </Link>
          <h1 className="mt-10 text-4xl font-bold leading-tight tracking-tight text-white xl:text-5xl">
            {m.brandTitle1}
            <span className="mt-2 block bg-gradient-to-r from-brand-300 via-brand-400 to-accent-400 bg-clip-text text-transparent">
              {m.brandTitle2}
            </span>
          </h1>
          <p className="mt-5 max-w-xl text-base leading-relaxed text-slate-400">
            {m.brandDesc}
          </p>
          <ul className="mt-9 space-y-4">
            {m.points.map((point, index) => (
              <li key={point.title} className="flex gap-3.5">
                <span className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-white/10 bg-white/[0.04] text-brand-300">
                  <Icon name={POINT_ICONS[index]} className="h-5 w-5" />
                </span>
                <div>
                  <p className="text-sm font-medium text-white">{point.title}</p>
                  <p className="mt-0.5 text-sm text-slate-400">{point.text}</p>
                </div>
              </li>
            ))}
          </ul>
        </section>

        {/* 表单卡片 */}
        <section className="mx-auto w-full max-w-md">
          <div className="card relative overflow-hidden p-6 shadow-2xl shadow-black/30 sm:p-8">
            <div className="pointer-events-none absolute inset-x-0 top-0 h-px bg-gradient-to-r from-transparent via-brand-400/60 to-transparent" />
            <div className="flex items-center gap-2.5 lg:hidden">
              <Logo className="h-8 w-8" />
              <span className="text-base font-semibold text-white">TaroMesh</span>
            </div>
            <h2 className="mt-5 text-2xl font-semibold tracking-tight text-white lg:mt-0">
              {title}
            </h2>
            <p className="mt-1.5 text-sm text-slate-400">{subtitle}</p>
            <div className="mt-6">{children}</div>
            <div className="mt-6 border-t border-white/10 pt-5 text-center text-sm text-slate-400">
              {footer}
            </div>
          </div>
          <p className="mt-4 text-center text-xs text-slate-500">{m.terms}</p>
          <p className="mt-2 text-center text-xs">
            <Link href="/docs/account" className="text-brand-300 transition hover:text-brand-200">
              {m.docsLink} →
            </Link>
          </p>
        </section>
      </div>
    </div>
  );
}
