/**
 * 软件更新/官网地址解析与版本比较（纯函数，供 UI 与单测共用）。
 *
 * 与 Rust `appconfig` / `crates/client/src/update.rs` 保持同一套规则：
 * - 更新地址：`TAROMESH_AUTO_UPDATE` 环境变量在服务端已解析进配置；
 *   前端只负责配置 > 默认值；
 * - 官网地址：配置 `website_url` > 官方默认地址；
 * - 强制更新：当前版本 < 清单 `min_version`（或清单显式 `mandatory`）。
 */
import { t } from "./i18n.ts";

/** 官方更新入口默认地址（与 Rust `DEFAULT_UPDATE_BASE_URL` 一致）。 */
export const DEFAULT_UPDATE_BASE_URL = "https://update.taromesh.com";

/** 官方网站默认地址（与 Rust `DEFAULT_WEBSITE_URL` 一致）。 */
export const DEFAULT_WEBSITE_URL = "https://www.taromesh.com";

/** `taromesh-updater check --output json` / web-server check 的返回结构。 */
export type UpdateCheck = {
  update_available: boolean;
  latest_version?: string;
  min_version?: string;
  notes?: string;
  url?: string;
  url_type?: string;
  mandatory?: boolean;
  message?: string;
};

/** 在线/OpenWrt 环境的平台候选（OpenWrt 嵌入式 Web 版优先，再回退 Linux）。 */
export const BROWSER_UPDATE_PLATFORMS = ["openwrt", "linux"] as const;

function trimBase(value: string | null | undefined): string {
  return (value ?? "").trim().replace(/\/+$/, "");
}

/** 更新入口：配置值 > 官方默认地址。 */
export function resolveUpdateBaseUrl(value: string | null | undefined): string {
  return trimBase(value) || DEFAULT_UPDATE_BASE_URL;
}

/** 官网地址：配置值 > 官方默认地址。 */
export function resolveWebsiteUrl(value: string | null | undefined): string {
  return trimBase(value) || DEFAULT_WEBSITE_URL;
}

/** 官网「下载客户端」二级页面地址。 */
export function downloadClientUrl(websiteUrl: string | null | undefined): string {
  return `${resolveWebsiteUrl(websiteUrl)}/download`;
}

/** 语义版本比较（与 Rust `common::version_compare` 一致），返回 -1/0/1。 */
export function versionCompare(a: string, b: string): -1 | 0 | 1 {
  const split = (value: string): { core: string; pre: string | null } => {
    const trimmed = value.trim();
    const withoutBuild = trimmed.split("+")[0] ?? trimmed;
    const dash = withoutBuild.indexOf("-");
    if (dash < 0) return { core: withoutBuild, pre: null };
    return { core: withoutBuild.slice(0, dash), pre: withoutBuild.slice(dash + 1) };
  };
  const segments = (core: string): number[] =>
    core.split(".").map((segment) => {
      const digits = (segment.match(/^\d+/) ?? ["0"])[0];
      const parsed = Number.parseInt(digits, 10);
      return Number.isFinite(parsed) ? parsed : 0;
    });
  const left = split(a);
  const right = split(b);
  const leftSegments = segments(left.core);
  const rightSegments = segments(right.core);
  const length = Math.max(leftSegments.length, rightSegments.length);
  for (let index = 0; index < length; index += 1) {
    const x = leftSegments[index] ?? 0;
    const y = rightSegments[index] ?? 0;
    if (x !== y) return x < y ? -1 : 1;
  }
  if (left.pre === null && right.pre === null) return 0;
  if (left.pre === null) return 1;
  if (right.pre === null) return -1;
  return left.pre < right.pre ? -1 : left.pre > right.pre ? 1 : 0;
}

/** 当前版本是否低于清单要求的最低版本（必须强制更新）。 */
export function isMandatoryUpdate(currentVersion: string, minVersion?: string | null): boolean {
  const min = (minVersion ?? "").trim();
  if (!min) return false;
  return versionCompare(currentVersion, min) < 0;
}

/** 统一补全 `mandatory`：桌面端 updater 会直接给，web-server 只给 `min_version`。 */
export function normalizeUpdateCheck(raw: unknown, currentVersion: string): UpdateCheck {
  const value = (raw ?? {}) as Record<string, unknown>;
  const parsed: UpdateCheck = {
    update_available: Boolean(value.update_available),
    latest_version: typeof value.latest_version === "string" ? value.latest_version : undefined,
    min_version: typeof value.min_version === "string" ? value.min_version : undefined,
    notes: typeof value.notes === "string" ? value.notes : undefined,
    url: typeof value.url === "string" ? value.url : undefined,
    url_type: typeof value.url_type === "string" ? value.url_type : undefined,
    mandatory: typeof value.mandatory === "boolean" ? value.mandatory : undefined,
    message: typeof value.message === "string" ? value.message : undefined,
  };
  if (parsed.mandatory === undefined) {
    parsed.mandatory = isMandatoryUpdate(currentVersion, parsed.min_version);
  }
  return parsed;
}

/** 组装更新检查 URL。 */
export function updateCheckUrl(base: string, platform: string, currentVersion: string): string {
  return (
    `${resolveUpdateBaseUrl(base)}/api/v1/update/check` +
    `?platform=${encodeURIComponent(platform)}&arch=&channel=stable` +
    `&current_version=${encodeURIComponent(currentVersion)}`
  );
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * 浏览器/OpenWrt 更新检查：按平台依次探测；某个平台返回 200 即视为有效应答
 * （有新版返回清单，没有则返回 null = 已是最新）。
 *
 * **所有平台都请求失败时必须抛出与桌面端一致的错误**，不能静默显示
 * “已是最新版本”（历史 bug：官网不可达时 OpenWrt 误报已是最新）。
 */
export async function checkBrowserUpdate(
  base: string,
  currentVersion: string,
  options?: {
    platforms?: readonly string[];
    fetchImpl?: typeof fetch;
  },
): Promise<UpdateCheck | null> {
  const platforms = options?.platforms ?? BROWSER_UPDATE_PLATFORMS;
  const fetchImpl = options?.fetchImpl ?? fetch;
  let lastError = "";
  let anySuccess = false;
  for (const platform of platforms) {
    const url = updateCheckUrl(base, platform, currentVersion);
    let response: Response;
    try {
      response = await fetchImpl(url);
    } catch (error) {
      lastError = t("Update check request failed: {error}", { error: errorMessage(error) });
      continue;
    }
    if (!response.ok) {
      lastError = t("Update check returned HTTP {code}", { code: response.status });
      continue;
    }
    let parsed: unknown;
    try {
      parsed = await response.json();
    } catch (error) {
      lastError = t("Failed to parse the update manifest: {error}", { error: errorMessage(error) });
      continue;
    }
    const check = normalizeUpdateCheck(parsed, currentVersion);
    if (check.update_available) return check;
    // 单平台没有制品时继续探测下一个候选（历史行为：openwrt 无制品回退 linux）。
    anySuccess = true;
  }
  if (anySuccess) return null;
  throw new Error(
    t("Failed: {error}", {
      error: t("Failed to check for updates: {error}", {
        error: lastError || t("No update source available"),
      }),
    }),
  );
}

function updateCheckFailure(error: string): Error {
  return new Error(
    t("Failed: {error}", {
      error: t("Failed to check for updates: {error}", { error }),
    }),
  );
}

/**
 * 设备端同源更新检查（OpenWrt）：由守护进程按本机安装的版本和 CPU 架构查询，
 * 浏览器不再跨域直连更新站点（会被 CORS 拦截，且浏览器无法可靠提供 `arch`）。
 */
export async function checkDeviceUpdate(
  currentVersion: string,
  options?: { fetchImpl?: typeof fetch },
): Promise<UpdateCheck> {
  const fetchImpl = options?.fetchImpl ?? fetch;
  let response: Response;
  try {
    response = await fetchImpl("/api/update/check");
  } catch (error) {
    throw updateCheckFailure(
      t("Update check request failed: {error}", { error: errorMessage(error) }),
    );
  }
  if (!response.ok) {
    const detail = (await response.text().catch(() => "")).trim();
    throw updateCheckFailure(
      detail || t("Update check returned HTTP {code}", { code: response.status }),
    );
  }
  let parsed: unknown;
  try {
    parsed = await response.json();
  } catch (error) {
    throw updateCheckFailure(
      t("Failed to parse the update manifest: {error}", { error: errorMessage(error) }),
    );
  }
  const check = normalizeUpdateCheck(parsed, currentVersion);
  // 返回完整清单：update_available=false 时携带服务端的 message（例如
  // “没有适配当前 runtime/安装形态的制品”），界面不应误报“已是最新版本”。
  return check;
}
