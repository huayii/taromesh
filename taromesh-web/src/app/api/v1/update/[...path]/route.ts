import {
  OFFICIAL_API_BASE,
  configuredApiBaseForRequest,
} from "@/lib/api";

// 客户端自动更新入口的反向代理。

export const dynamic = "force-dynamic";

/** 原样透传的响应头（下载需要 Range/长度，检查接口需要 content-type）。 */
const FORWARD_HEADERS = [
  "content-type",
  "content-length",
  "content-range",
  "accept-ranges",
  "etag",
  "last-modified",
  "content-disposition",
  "cache-control",
];

type GithubAsset = {
  name: string;
  size: number;
  browser_download_url: string;
  digest?: string | null;
};

type GithubRelease = {
  tag_name: string;
  body?: string | null;
  assets: GithubAsset[];
};

type UpdateCandidate = {
  name: string;
  runtime: string;
  installKind: string;
  variant: string;
  upgradeMode: string;
};

let releaseCache: { expires: number; release: GithubRelease } | null = null;

async function latestRelease(repo: string): Promise<GithubRelease | null> {
  if (releaseCache && releaseCache.expires > Date.now()) return releaseCache.release;
  try {
    const response = await fetch(`https://api.github.com/repos/${repo}/releases/latest`, {
      headers: { accept: "application/vnd.github+json", "user-agent": "taromesh-web" },
      cache: "no-store",
    });
    if (!response.ok) return null;
    const release = (await response.json()) as GithubRelease;
    if (!release.tag_name || !Array.isArray(release.assets)) return null;
    // 短缓存避免上游故障期间把 GitHub 未认证配额打满。
    releaseCache = { expires: Date.now() + 60_000, release };
    return release;
  } catch {
    return null;
  }
}

function semverCompare(a: string, b: string): number {
  const parse = (value: string) =>
    value.trim().replace(/^v/i, "").split("+")[0].split("-")[0]
      .split(".").map((part) => Number.parseInt(part, 10) || 0);
  const left = parse(a);
  const right = parse(b);
  for (let index = 0; index < Math.max(left.length, right.length); index += 1) {
    const diff = (left[index] ?? 0) - (right[index] ?? 0);
    if (diff !== 0) return diff < 0 ? -1 : 1;
  }
  return 0;
}

function installerAutoUpdateEnabled(): boolean {
  return /^(1|true|yes|on)$/i.test(process.env.TAROMESH_ENABLE_INSTALLER_AUTOUPDATE ?? "");
}

function candidate(
  name: string,
  runtime: string,
  installKind: string,
  variant: string,
  upgradeMode: string,
): UpdateCandidate {
  return { name, runtime, installKind, variant, upgradeMode };
}

/** 与 web-server 的 select_update 保持同样的安全规则；回退路径不能给旧客户端下发安装器。 */
function assetCandidates(
  platform: string,
  arch: string,
  version: string,
  runtime: string,
  installKind: string,
  variant: string,
): UpdateCandidate[] {
  const normalizedArch = arch.toLowerCase();
  const arm64 = /arm64|aarch64/.test(normalizedArch);
  // 安装器自动更新默认关闭；部署方显式开启后才允许 installed 客户端拿到安装器。
  const installerAllowed = installKind === "installed" && installerAutoUpdateEnabled();
  switch (platform) {
    case "windows": {
      const suffix = arm64 ? "arm64" : "x64";
      const portable = candidate(
        `TaroMesh-${version}-${suffix}.zip`,
        "",
        "portable",
        "zip",
        "replace-dir",
      );
      if (installerAllowed) {
        return [
          candidate(
            `TaroMesh-Setup-${version}-${suffix}.exe`,
            "",
            "installed",
            "nsis",
            "run-installer",
          ),
          portable,
        ];
      }
      return [portable];
    }
    case "linux": {
      const suffix = arm64 ? "aarch64" : "x86_64";
      const portable = candidate(
        `taromesh-desktop-${version}-linux-${suffix}.zip`,
        "",
        "portable",
        "zip",
        "replace-dir",
      );
      if (installerAllowed) {
        return [
          candidate(
            `taromesh-desktop-${version}-linux-${suffix}.run`,
            "",
            "installed",
            "run",
            "run-installer",
          ),
          portable,
        ];
      }
      return [portable];
    }
    case "macos":
      return [
        candidate(
          /x86_64|x64|amd64/.test(normalizedArch)
            ? `taromesh-macos-${version}-x86_64.zip`
            : `taromesh-macos-${version}.zip`,
          "",
          "app",
          "app",
          "replace-app",
        ),
      ];
    case "android":
      return [candidate(`taromesh-android-release-universal-${version}.apk`, "", "apk", "apk", "apk")];
    case "ios":
      return [];
    case "openwrt": {
      // 新客户端必须带 runtime；旧客户端只认旧行，而新 release 不再产出旧文件名。
      const matched = /^openwrt-(\d+\.\d+)$/.exec(runtime.toLowerCase());
      if (!matched || !/^[a-z0-9_-]+$/.test(normalizedArch)) return [];
      const release = matched[1];
      const wanted = variant.toLowerCase();
      let variants: string[];
      if (wanted === "ipk-plain" || wanted === "ipk-compressed") {
        variants = [wanted.slice(4), wanted === "ipk-plain" ? "compressed" : "plain"];
      } else {
        variants = ["plain", "compressed"];
      }
      return variants.map((item) =>
        candidate(
          `taromesh-openwrt-${release}-${normalizedArch}-${item}-${version}.ipk`,
          `openwrt-${release}`,
          "opkg",
          `ipk-${item}`,
          "opkg",
        ),
      );
    }
    default:
      return [];
  }
}

/** 上游 web-server 不可达时，回退到 GitHub Release 清单（官方制品均为 external 托管）。 */
async function githubUpdateFallback(request: Request, path: string[]): Promise<Response | null> {
  if (path[0] !== "check") return null;
  const url = new URL(request.url);
  const platform = (url.searchParams.get("platform") ?? "").trim().toLowerCase();
  const arch = (url.searchParams.get("arch") ?? "").trim().toLowerCase();
  const current = (url.searchParams.get("current_version") ?? "").trim();
  const runtime = (url.searchParams.get("runtime") ?? "").trim().toLowerCase();
  const installKind = (url.searchParams.get("install_kind") ?? "").trim().toLowerCase();
  const variant = (url.searchParams.get("variant") ?? "").trim().toLowerCase();
  const repo = process.env.TAROMESH_GITHUB_REPO ?? "huayii/taromesh";
  const release = await latestRelease(repo);
  if (!release) return null;
  const version = release.tag_name.trim().replace(/^v/i, "");
  if (!version) return null;
  if (current && semverCompare(current, version) >= 0) {
    return Response.json({ update_available: false });
  }
  if (platform === "ios") {
    const storeUrl = (process.env.TAROMESH_IOS_STORE_URL ?? "").trim();
    if (!storeUrl) return null;
    return Response.json({
      update_available: true,
      latest_version: version,
      min_version: "",
      version_code: 0,
      url_type: "external",
      url: storeUrl,
      sha256: "",
      size: 0,
      notes: release.body ?? "",
      runtime: "",
      install_kind: "store",
      variant: "link",
      upgrade_mode: "store-link",
      file_name: "",
    });
  }
  const candidates = assetCandidates(platform, arch, version, runtime, installKind, variant);
  const selected = candidates.find((item) =>
    release.assets.some((asset) => asset.name.toLowerCase() === item.name.toLowerCase()),
  );
  const asset = selected
    ? release.assets.find((item) => item.name.toLowerCase() === selected.name.toLowerCase())
    : undefined;
  if (!selected || !asset) return null;
  return Response.json({
    update_available: true,
    latest_version: version,
    min_version: "",
    version_code: 0,
    url_type: "external",
    url: asset.browser_download_url,
    sha256: (asset.digest ?? "").replace(/^sha256:/i, ""),
    size: asset.size,
    notes: release.body ?? "",
    runtime: selected.runtime,
    install_kind: selected.installKind,
    variant: selected.variant,
    upgrade_mode: selected.upgradeMode,
    file_name: asset.name,
  });
}

async function proxy(
  request: Request,
  context: { params: Promise<{ path: string[] }> },
): Promise<Response> {
  const primary = configuredApiBaseForRequest(request);
  if (!primary) {
    return Response.json(
      { message: "服务端未配置 TAROMESH_API_BASE_URL" },
      { status: 500 },
    );
  }
  const { path } = await context.params;
  const incoming = new URL(request.url);
  const suffix = path.map((segment) => encodeURIComponent(segment)).join("/");

  const headers = new Headers();
  const accept = request.headers.get("accept");
  if (accept) headers.set("accept", accept);
  const range = request.headers.get("range");
  if (range) headers.set("range", range);

  // 配置的上游不可达（或返回 5xx）时，回退到官方 web-server。
  // 官方 Vercel/EdgeOne 部署的环境变量可能仍指向已下线的旧地址；
  // 未自建 web-server 的社区客户端也应能通过官方更新入口拿到清单。
  const bases = [primary, OFFICIAL_API_BASE].filter(
    (base, index, list) => base && list.indexOf(base) === index,
  );
  let upstream: Response | null = null;
  for (const base of bases) {
    try {
      const response = await fetch(`${base}/api/v1/update/${suffix}${incoming.search}`, {
        method: "GET",
        headers,
        cache: "no-store",
        redirect: "follow",
      });
      upstream = response;
      if (response.status < 500) break;
    } catch {
      upstream = null;
    }
  }
  if (!upstream || upstream.status >= 500) {
    const fallback = await githubUpdateFallback(request, path);
    if (fallback) return fallback;
  }
  if (!upstream) {
    return Response.json({ message: "更新服务不可达" }, { status: 502 });
  }

  const outHeaders = new Headers();
  for (const name of FORWARD_HEADERS) {
    const value = upstream.headers.get(name);
    if (value) outHeaders.set(name, value);
  }
  return new Response(upstream.body, {
    status: upstream.status,
    headers: outHeaders,
  });
}

export const GET = proxy;
