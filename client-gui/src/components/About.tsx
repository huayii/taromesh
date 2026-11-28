import type { Branding } from "../types";
import { Card } from "./ui";
import type { AppConfig } from "../types";
import UpdatePanel from "./UpdatePanel";
import { t } from "../i18n";

/** 与侧边栏/安装包保持一致的版本号。 */
export const APP_VERSION = "0.1.1";

/**
 * 关于页：软件名称、logo、邮箱、电话与一段自定义文案。
 *
 * 内容来自守护进程的品牌接口（`branding` 命令）：内置默认值是 TaroMesh，
 * 绑定用户后由 Web Server 下发该部署的定制信息——同一个安装包可以换品牌
 * 交付，而 logo 不只在 About 里生效，绑定用户校验完成后就已换成窗口图标
 * （见 App 的 `applyBrandingLogo`）。
 */
export default function About(props: { branding: Branding | null, config: AppConfig | null }) {
  const branding = props.branding;
  const name = branding?.name?.trim() || "TaroMesh";
  const text = branding?.text?.trim() || t("Secure Mesh · Remote Desktop");
  const email = branding?.email?.trim() ?? "";
  const phone = branding?.phone?.trim() ?? "";
  const config = props.config;
  const standalone = (config?.control_server_url ?? "").trim().length > 0;

  return (
    <div className="space-y-4">
      <Card title={t("About")} hint={`${name} v${APP_VERSION}`} icon="info">
        <div className="flex flex-wrap items-start gap-5">
          {branding?.logo_base64 ? (
            <img
              src={`data:image/png;base64,${branding.logo_base64}`}
              alt={`${name} logo`}
              className="h-20 w-20 shrink-0 rounded-2xl border border-line bg-white object-contain p-1.5 shadow-card"
            />
          ) : (
            <span className="flex h-20 w-20 shrink-0 items-center justify-center rounded-2xl bg-brand-600 text-3xl font-bold text-white shadow-card">
              {name.slice(0, 1).toUpperCase()}
            </span>
          )}

          <div className="min-w-0 flex-1">
            <h3 className="text-xl font-semibold tracking-tight text-ink-900">{name}</h3>
            <p className="mt-1 font-mono text-xs text-ink-400">v{APP_VERSION}</p>
            <p className="mt-3 text-sm leading-6 text-ink-600">{text}</p>

            <dl className="mt-4 grid gap-2 text-sm sm:grid-cols-2">
              <div className="flex items-baseline gap-2">
                <dt className="w-14 shrink-0 text-xs text-ink-400">{t("Email")}</dt>
                <dd className="min-w-0 break-all">
                  {email ? (
                    <a
                      className="text-brand-600 underline-offset-2 hover:underline"
                      href={`mailto:${email}`}
                    >
                      {email}
                    </a>
                  ) : (
                    <span className="text-ink-400">{t("Not configured")}</span>
                  )}
                </dd>
              </div>
              <div className="flex items-baseline gap-2">
                <dt className="w-14 shrink-0 text-xs text-ink-400">{t("Phone")}</dt>
                <dd className="min-w-0 break-all">
                  {phone ? (
                    <a
                      className="text-brand-600 underline-offset-2 hover:underline"
                      href={`tel:${phone}`}
                    >
                      {phone}
                    </a>
                  ) : (
                    <span className="text-ink-400">{t("Not configured")}</span>
                  )}
                </dd>
              </div>
            </dl>
          </div>
        </div>
      </Card>      
      {!standalone ? (
        <Card title={t("Branding")} hint={t("Takes effect after binding a user; usable for commercial customization")}>
          <p className="text-sm leading-6 text-ink-500">
            {t("The default name is TaroMesh. After binding a user you can set a custom name, logo, email, phone and description; the logo also replaces the window/taskbar icon.")}
          </p>
        </Card>
      ) : null}
      <UpdatePanel config={config} version={APP_VERSION} />
    </div>
  );
}
