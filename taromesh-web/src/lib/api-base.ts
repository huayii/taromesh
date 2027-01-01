/** 官方 web-server 地址（旧部署曾配置为已下线的 signal-hk.example.com:7080）。 */
export const OFFICIAL_API_BASE = "https://bj.taromesh.com:7080";

/** 只有这些站点域名使用官方 web-server；允许带端口、逗号分隔的代理头。 */
const OFFICIAL_SITE_HOSTS = new Set(["www.taromesh.com", "taromesh.com"]);

/** 把 Host / X-Forwarded-Host 头标准化成不带端口的纯主机名。 */
export function normalizeHost(raw: string | null | undefined): string {
  const first = (raw ?? "").split(",")[0]?.trim().toLowerCase() ?? "";
  return first.replace(/:\d+$/, "").replace(/\.$/, "");
}

export function isOfficialSiteHost(raw: string | null | undefined): boolean {
  return (raw ?? "")
    .split(",")
    .map((value) => normalizeHost(value))
    .some((host) => OFFICIAL_SITE_HOSTS.has(host));
}

/** 把已下线的旧上游配置迁移到官方 web-server；其它自定义地址原样保留。 */
export function resolveApiBase(raw: string | undefined): string {
  const trimmed = (raw ?? "").trim().replace(/\/+$/, "");
  if (!trimmed) return "";
  try {
    const host = new URL(trimmed).hostname.toLowerCase();
    if (host === "signal-hk.example.com" || host.endsWith(".signal-hk.example.com")) {
      return OFFICIAL_API_BASE;
    }
  } catch {
    // 非法 URL 交给下游 fetch 报错，保持原行为。
  }
  return trimmed;
}

/**
 * 官网域名始终使用官方 web-server。
 *
 * Vercel / EdgeOne 的项目环境变量可能在基础设施迁移后继续指向已下线的旧地址；
 * 账号接口不能像更新代理那样自动回退到官方，否则 public 官网登录/注册会直接
 * `fetch failed`。自定义域名（自建部署）不匹配这里，只使用操作者自己的地址，
 * 绝不把自建部署的口令或 token 发往官方服务器。
 */
export function apiBaseForHost(rawHost: string | null | undefined, configured: string): string {
  return isOfficialSiteHost(rawHost) ? OFFICIAL_API_BASE : configured;
}
