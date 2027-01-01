/** 官方 web-server 地址（旧部署曾配置为已下线的 signal-hk.example.com:7080）。 */
export const OFFICIAL_API_BASE = "https://bj.taromesh.com:7080";

/**
 * 官方域名的备用 API 入口：gmserver 上的 nginx 中继。
 * Vercel 函数出口到官方源站的 IPv4 路径会间歇性连接超时，中继只转发官网
 * 实际使用的账号/账户接口，不暴露其它 /api/v1 路径。
 */
export const OFFICIAL_API_RELAY = "https://gm.taromesh.com:19443";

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

/**
 * 官方网站的 API 上游候选，按优先级排列。
 *
 * - Vercel：先走境外中继，避免出口到官方源站超时；中继不可用时仍回退直连。
 * - EdgeOne 及其它环境：先直连官方源站，连接失败时回退中继。
 * - 自定义域名：只返回操作者自己的上游，绝不使用官方中继。
 */
export function apiBasesForHost(
  rawHost: string | null | undefined,
  configured: string,
  vercelRuntime = false,
): string[] {
  if (isOfficialSiteHost(rawHost)) {
    return vercelRuntime
      ? [OFFICIAL_API_RELAY, OFFICIAL_API_BASE]
      : [OFFICIAL_API_BASE, OFFICIAL_API_RELAY];
  }
  return configured ? [configured] : [];
}

/** 这些错误都发生在 TCP/TLS 连接建立之前，请求尚未发出，回退不会重复提交。 */
const RETRYABLE_CONNECT_CODES = new Set([
  "UND_ERR_CONNECT_TIMEOUT",
  "ECONNREFUSED",
  "ENOTFOUND",
  "EAI_AGAIN",
  "EHOSTUNREACH",
  "ENETUNREACH",
]);

/** 只有连接建立前的网络失败才允许切换上游；HTTP 错误和请求中途失败不重试。 */
export function isRetryableConnectError(error: unknown): boolean {
  let current = error as { code?: unknown; cause?: unknown } | null | undefined;
  for (let depth = 0; depth < 4 && current; depth += 1) {
    if (typeof current.code === "string" && RETRYABLE_CONNECT_CODES.has(current.code)) {
      return true;
    }
    current = current.cause as typeof current;
  }
  return false;
}
