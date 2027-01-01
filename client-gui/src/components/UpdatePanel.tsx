import { useState } from "react";
import { Card } from "./ui";
import { invokeTauri, isTauri } from "../platform";
import { t } from "../i18n";
import type { AppConfig } from "../types";
import {
  checkBrowserUpdate,
  checkDeviceUpdate,
  normalizeUpdateCheck,
  resolveUpdateBaseUrl,
  type UpdateCheck,
} from "../update";

/**
 * 软件更新面板：显示当前版本、检查是否有新版本，并按平台处理「更新」。
 *
 * - 桌面（Tauri）：调用 `taromesh-updater`（check/download/apply）；
 * - 浏览器（OpenWrt 无头 Web 版）：请求设备同源接口 `/api/update/check`，
 *   有新版时调用守护进程 `/api/update/apply` 在后台执行 `taromesh-update apply`。
 *
 * 更新是旁路操作，不触碰数据面（见 AGENTS.md 传输效率红线）。
 */
export default function UpdatePanel(props: {
  config: AppConfig | null;
  version: string;
  /** 浏览器版是否可以后台调用设备上的自动更新器（OpenWrt）。 */
  canApplyBrowserUpdate?: boolean;
}) {
  const [info, setInfo] = useState<UpdateCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [downloadUrl, setDownloadUrl] = useState<string | null>(null);

  const checkDesktop = async () => {
    const raw = await invokeTauri<string>("update_check");
    const parsed = normalizeUpdateCheck(JSON.parse(raw), props.version);
    setInfo(parsed);
    setMessage(parsed.update_available ? "" : parsed.message ?? t("You are on the latest version"));
  };

  const checkBrowser = async () => {
    const base = resolveUpdateBaseUrl(props.config?.auto_update_url);
    const parsed = props.canApplyBrowserUpdate
      ? await checkDeviceUpdate(props.version)
      : await checkBrowserUpdate(base, props.version);
    if (!parsed) {
      setInfo(null);
      setDownloadUrl(null);
      setMessage(t("You are on the latest version"));
      return;
    }
    setInfo(parsed);
    if (!parsed.update_available) {
      setMessage(parsed.message ?? t("You are on the latest version"));
    }
    const raw = parsed.url ?? "";
    if (!raw) {
      setDownloadUrl(null);
    } else if (raw.startsWith("http://") || raw.startsWith("https://")) {
      setDownloadUrl(raw);
    } else {
      setDownloadUrl(`${base}${raw.startsWith("/") ? "" : "/"}${raw}`);
    }
  };

  const check = async () => {
    setBusy(true);
    setMessage("");
    setDownloadUrl(null);
    setInfo(null);
    try {
      if (isTauri()) {
        await checkDesktop();
      } else {
        await checkBrowser();
      }
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  };

  const apply = async () => {
    setBusy(true);
    setMessage(t("Downloading the update, please wait…"));
    try {
      const result = await invokeTauri<string>("update_apply");
      setMessage(result || t("Restarting to finish the update, please wait…"));
    } catch (error) {
      setMessage(error instanceof Error ? error.message : String(error));
      setBusy(false);
    }
  };

  /** OpenWrt：让守护进程在后台拉起 `taromesh-update apply`。 */
  const applyBrowser = async () => {
    setBusy(true);
    setMessage(t("Starting the background update, please wait…"));
    try {
      const response = await fetch("/api/update/apply", { method: "POST" });
      if (!response.ok) {
        const text = await response.text().catch(() => "");
        throw new Error(text || t("Update check returned HTTP {code}", { code: response.status }));
      }
      const parsed = (await response.json()) as { accepted?: boolean; message?: string };
      if (parsed.accepted === false) {
        setMessage(parsed.message ?? t("An update is already in progress"));
        return;
      }
      setMessage(t("Background update started; the device will restart the service automatically."));
    } catch (error) {
      setMessage(
        t("Failed to start the background update: {error}", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
      setBusy(false);
    }
  };

  const canApplyBrowser = props.canApplyBrowserUpdate ?? false;

  return (
    <Card title={t("Software Update")} hint={t("Current version v{version}", { version: props.version })} icon="info">
      <div className="space-y-3 text-sm text-ink-600">
        <div className="flex flex-wrap items-center gap-3">
          <button
            type="button"
            onClick={check}
            disabled={busy}
            className="rounded-lg border border-line bg-white px-4 py-2 text-sm font-medium text-ink-700 shadow-sm transition hover:bg-ink-50 disabled:opacity-50"
          >
            {t("Check for updates")}
          </button>
          {info?.update_available ? (
            isTauri() ? (
              <button
                type="button"
                onClick={apply}
                disabled={busy}
                className="rounded-lg bg-brand-600 px-4 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-brand-700 disabled:opacity-50"
              >
                {t("Update now to v{version}", { version: info.latest_version ?? "" })}
              </button>
            ) : canApplyBrowser ? (
              <button
                type="button"
                onClick={applyBrowser}
                disabled={busy}
                className="rounded-lg bg-brand-600 px-4 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-brand-700 disabled:opacity-50"
              >
                {t("Update now to v{version}", { version: info.latest_version ?? "" })}
              </button>
            ) : downloadUrl ? (
              <a
                href={downloadUrl}
                target="_blank"
                rel="noreferrer"
                className="rounded-lg bg-brand-600 px-4 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-brand-700"
              >
                {t("Go to download v{version}", { version: info.latest_version ?? "" })}
              </a>
            ) : null
          ) : null}
          {info?.mandatory ? (
            <span className="text-xs font-medium text-red-600">{t("(Mandatory update)")}</span>
          ) : null}
        </div>
        {info?.notes ? (
          <p className="whitespace-pre-line rounded-lg bg-ink-50 px-3 py-2 text-xs leading-5 text-ink-500">
            {info.notes}
          </p>
        ) : null}
        {message ? <p className="text-xs text-ink-500">{message}</p> : null}
        {!isTauri() && info?.update_available ? (
          <p className="text-xs text-ink-500">
            {canApplyBrowser
              ? t("Supported on this device: the backend downloads, verifies and installs the update, then restarts the service.")
              : t("Note: for headless/OpenWrt environments, download and run ")}
            {!canApplyBrowser ? (
              <>
                <code>taromesh-update apply</code>
                {t(" on the device.")}
              </>
            ) : null}
          </p>
        ) : null}
      </div>
    </Card>
  );
}
