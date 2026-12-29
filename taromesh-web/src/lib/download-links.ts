import { API_BASE, OFFICIAL_API_BASE } from "./api";
import {
  PLATFORMS,
  RELEASE_VERSION,
  SITE,
  githubDownloadUrl,
  githubReleaseUrl,
  type PlatformDownload,
} from "./site-config";

/** 单个下载条目的最终链接与来源。 */
export type ResolvedDownload = {
  href: string;
  local: boolean;
};

export function downloadKey(platformKey: string, index: number): string {
  return `${platformKey}:${index}`;
}

/** 是否当前部署应优先走 web-server 本地下载（EdgeOne 国内节点）。 */
export function preferLocalDownloads(): boolean {
  const mode = (process.env.TAROMESH_DOWNLOAD_SOURCE ?? "").trim().toLowerCase();
  if (mode === "local") return true;
  if (mode === "github") return false;
  // Vercel 自动注入 VERCEL=1；EdgeOne Pages 没有该变量。
  return !process.env.VERCEL;
}

const LOCAL_DOWNLOAD_BASE = (process.env.TAROMESH_LOCAL_DOWNLOAD_BASE ?? "https://dl.taromesh.com").replace(/\/+$/, "");

type UpdateCheck = {
  update_available?: boolean;
  latest_version?: string;
  url_type?: string;
  url?: string;
};

async function fetchLocalUpdateUrl(
  bases: string[],
  target: NonNullable<PlatformDownload["update"]>,
): Promise<string | null> {
  const query = new URLSearchParams({
    platform: target.platform,
    arch: target.arch,
    channel: "stable",
    current_version: "0.0.0",
  }).toString();
  for (const base of bases) {
    try {
      const response = await fetch(`${base}/api/v1/update/check?${query}`, {
        headers: { accept: "application/json" },
        next: { revalidate: 300 },
        signal: AbortSignal.timeout(4000),
      });
      if (!response.ok) continue;
      const data = (await response.json()) as UpdateCheck;
      if (
        !data.update_available ||
        data.latest_version !== RELEASE_VERSION ||
        data.url_type !== "local" ||
        !data.url
      ) {
        continue;
      }
      const url = data.url.startsWith("/") ? `${LOCAL_DOWNLOAD_BASE}${data.url}` : data.url;
      // 只接受 web-server 的本地制品下载端点，避免把外部地址误当成本地下载。
      if (!url.includes("/api/v1/update/download/")) continue;
      return url;
    } catch {
      // 上游不可达时继续尝试下一个基址，最终回退 GitHub。
    }
  }
  return null;
}

/**
 * 解析所有官网下载条目的链接。
 *
 * - Vercel（海外）：全部走 GitHub Release；
 * - EdgeOne（国内）：自动更新制品若已在 web-server 登记为当前版本的 local 记录，
 *   则走本地下载；未登记的安装包 / 校验文件仍回退 GitHub Release。
 */
export async function resolveDownloads(): Promise<Record<string, ResolvedDownload>> {
  const result: Record<string, ResolvedDownload> = {};
  const localUrls = new Map<string, string>();

  if (preferLocalDownloads()) {
    const targets = new Map<string, NonNullable<PlatformDownload["update"]>>();
    for (const platform of PLATFORMS) {
      for (const download of platform.downloads) {
        if (download.update) {
          targets.set(`${download.update.platform}/${download.update.arch}`, download.update);
        }
      }
    }
    const bases = [API_BASE, OFFICIAL_API_BASE].filter(
      (base, index, list) => base && list.indexOf(base) === index,
    );
    await Promise.all(
      Array.from(targets.entries()).map(async ([key, target]) => {
        const url = await fetchLocalUpdateUrl(bases, target);
        if (url) localUrls.set(key, url);
      }),
    );
  }

  for (const platform of PLATFORMS) {
    platform.downloads.forEach((download, index) => {
      let href =
        download.href ??
        (download.asset ? githubDownloadUrl(SITE.repo, download.asset) : githubReleaseUrl(SITE.repo));
      let local = false;
      if (download.asset && download.update) {
        const localUrl = localUrls.get(`${download.update.platform}/${download.update.arch}`);
        if (localUrl) {
          href = localUrl;
          local = true;
        }
      }
      result[downloadKey(platform.key, index)] = { href, local };
    });
  }
  return result;
}

/** 当前版本已登记为本地下载的制品文件名 -> 本地 URL（供文档中心等下载入口复用）。 */
export async function resolveLocalAssetUrls(): Promise<Record<string, string>> {
  const links = await resolveDownloads();
  const local: Record<string, string> = {};
  for (const platform of PLATFORMS) {
    platform.downloads.forEach((download, index) => {
      const link = links[downloadKey(platform.key, index)];
      if (download.asset && link?.local) local[download.asset] = link.href;
    });
  }
  return local;
}
