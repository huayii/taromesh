import type { Branding } from "../types";
import { Card } from "./ui";
import type { AppConfig } from "../types";
import UpdatePanel from "./UpdatePanel";
import { lang, t } from "../i18n";
import { openExternalUrl } from "../platform.ts";
import { downloadClientUrl, resolveWebsiteUrl } from "../update.ts";

/** 与侧边栏/安装包保持一致的版本号。 */
export const APP_VERSION = "0.1.5";

/**
 * 关于页：软件名称、logo、邮箱、电话与一段自定义文案。
 *
 * 内容来自守护进程的品牌接口（`branding` 命令）：内置默认值是 TaroMesh，
 * 绑定用户后由 Web Server 下发该部署的定制信息——同一个安装包可以换品牌
 * 交付，而 logo 不只在 About 里生效，绑定用户校验完成后就已换成窗口图标
 * （见 App 的 `applyBrandingLogo`）。点击 logo 会用系统默认浏览器打开官网。
 */
export default function About(props: {
  branding: Branding | null;
  config: AppConfig | null;
  canApplyBrowserUpdate?: boolean;
}) {
  const branding = props.branding;
  const name = branding?.name?.trim() || "TaroMesh";
  const text = branding?.text?.trim() || t("Secure Mesh · Remote Desktop");
  const email = branding?.email?.trim() ?? "";
  const phone = branding?.phone?.trim() ?? "";
  const config = props.config;
  const standalone = (config?.control_server_url ?? "").trim().length > 0;
  const websiteUrl = resolveWebsiteUrl(config?.website_url);
  const downloadUrl = downloadClientUrl(config?.website_url);

  const openWebsite = () => {
    void openExternalUrl(websiteUrl).catch(() => {
      /* 打不开浏览器不影响页面其它内容 */
    });
  };

  return (
    <div className="space-y-4">
      <Card title={t("About")} hint={`${name} v${APP_VERSION}`} icon="info">
        <div className="flex flex-wrap items-start gap-5">
          <button
            type="button"
            onClick={openWebsite}
            title={`${t("Open website")}: ${websiteUrl}`}
            aria-label={t("Open website")}
            className="shrink-0 rounded-2xl transition hover:opacity-90 focus:outline-none focus:ring-2 focus:ring-brand-300"
          >
            {branding?.logo_base64 ? (
              <img
                src={`data:image/png;base64,${branding.logo_base64}`}
                alt={`${name} logo`}
                className="h-20 w-20 rounded-2xl border border-line bg-white object-contain p-1.5 shadow-card"
              />
            ) : (
              <span className="flex h-20 w-20 items-center justify-center rounded-2xl bg-brand-600 text-3xl font-bold text-white shadow-card">
                {name.slice(0, 1).toUpperCase()}
              </span>
            )}
          </button>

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
              {lang() === "zh" ? (
                <div className="flex items-baseline gap-2 sm:col-span-2">
                  <dt className="w-14 shrink-0 text-xs text-ink-400">{t("ICP filing")}</dt>
                  <dd className="min-w-0 break-all">
                    <a
                      className="text-brand-600 underline-offset-2 hover:underline"
                      href="https://beian.miit.gov.cn/"
                      onClick={(event) => {
                        event.preventDefault();
                        void openExternalUrl("https://beian.miit.gov.cn/").catch(() => {});
                      }}
                    >
                      津ICP备2026020180号-2A
                    </a>
                  </dd>
                </div>
              ) : null}
              <div className="flex items-baseline gap-2 sm:col-span-2">
                <dt className="w-14 shrink-0 text-xs text-ink-400">{t("Website")}</dt>
                <dd className="min-w-0 break-all">
                  <a
                    className="text-brand-600 underline-offset-2 hover:underline"
                    href={websiteUrl}
                    onClick={(event) => {
                      event.preventDefault();
                      openWebsite();
                    }}
                  >
                    {websiteUrl}
                  </a>
                  <span className="mx-2 text-ink-300">·</span>
                  <a
                    className="text-brand-600 underline-offset-2 hover:underline"
                    href={downloadUrl}
                    onClick={(event) => {
                      event.preventDefault();
                      void openExternalUrl(downloadUrl).catch(() => {});
                    }}
                  >
                    {t("Download client")}
                  </a>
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
      <UpdatePanel
        config={config}
        version={APP_VERSION}
        canApplyBrowserUpdate={props.canApplyBrowserUpdate}
      />
    </div>
  );
}
