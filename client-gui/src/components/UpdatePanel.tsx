import { useState } from "react";
import { Card } from "./ui";
import { invokeTauri, isTauri } from "../platform";
import { t } from "../i18n";
import type { AppConfig } from "../types";

/** `taromesh-updater check --output json` / web-server check 的返回结构。 */
type UpdateCheck = {
  update_available: boolean;
  latest_version?: string;
  min_version?: string;
  notes?: string;
  url?: string;
  url_type?: string;
  mandatory?: boolean;
  message?: string;
};

/** 官方 taromesh-web 默认更新入口（与 Rust `DEFAULT_UPDATE_BASE_URL` 一致）。 */
const DEFAULT_UPDATE_BASE_URL = "https://www.taromesh.com";

/**
 * 浏览器版更新入口：`auto_update_url` > 官方 taromesh-web 默认地址。
 *
 * 桌面 Tauri 直接走 Rust `taromesh-updater`；这里只服务于 OpenWrt/无头 Web。
 * 不再由 `signal` / `control_server_url` 推导（信令节点与自建 web-server
 * 都不是稳定的更新源）。
 */
function updateBaseUrl(value: string): string {
  const trimmed = (value ?? "").trim().replace(/\/+$/, "");
  return trimmed || DEFAULT_UPDATE_BASE_URL;
}

/** 浏览器环境下的平台候选（OpenWrt 的嵌入式 Web 版优先，再回退 Linux）。 */
const BROWSER_PLATFORMS = ["openwrt", "linux"];

/**
 * 软件更新面板：显示当前版本、检查是否有新版本，并按平台处理「更新」。
 *
 * - 桌面（Tauri）：调用 `taromesh-updater`（check/download）自动更新；
 * - 浏览器（OpenWrt 无头 Web 版）：由 `signal` 推导更新地址，直接查询
 *   web-server 的 `/api/v1/update/check`；有新版时提供「前往下载」链接
 *   （实际安装由设备上的 `taromesh-update apply` 完成）。
 *
 * 更新是旁路操作，不触碰数据面（见 AGENTS.md 传输效率红线）。
 */
export default function UpdatePanel(props: { config: AppConfig | null; version: string }) {
  const [info, setInfo] = useState<UpdateCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [downloadUrl, setDownloadUrl] = useState<string | null>(null);

  const checkDesktop = async () => {
    const raw = await invokeTauri<string>("update_check");
    const parsed = JSON.parse(raw) as UpdateCheck;
    setInfo(parsed);
    setMessage(parsed.update_available ? "" : parsed.message ?? t("You are on the latest version"));
  };

  const checkBrowser = async () => {
    const base = updateBaseUrl(props.config?.auto_update_url ?? "");
    for (const platform of BROWSER_PLATFORMS) {
      const url = `${base}/api/v1/update/check?platform=${platform}&arch=&channel=stable&current_version=${encodeURIComponent(props.version)}`;
      try {
        const response = await fetch(url);
        if (!response.ok) continue;
        const parsed = (await response.json()) as UpdateCheck;
        if (parsed.update_available) {
          setInfo(parsed);
          const raw = parsed.url ?? "";
          const resolved = raw.startsWith("http") ? raw : `${base}${raw.startsWith("/") ? "" : "/"}${raw}`;
          setDownloadUrl(resolved);
          return;
        }
      } catch {
        // 忽略单个平台探测失败，继续尝试下一个。
      }
    }
    setInfo(null);
    setMessage(t("You are on the latest version"));
  };

  const check = async () => {
    setBusy(true);
    setMessage("");
    setDownloadUrl(null);
    try {
      if (isTauri()) {
        await checkDesktop();
      } else {
        await checkBrowser();
      }
    } catch (error) {
      setMessage(String(error));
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
      setMessage(String(error));
      setBusy(false);
    }
  };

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
            {t("Note: for headless/OpenWrt environments, download and run ")}
            <code>taromesh-update apply</code>
            {t(" on the device.")}
          </p>
        ) : null}
      </div>
    </Card>
  );
}
