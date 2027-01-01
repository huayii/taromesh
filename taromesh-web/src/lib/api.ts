// 服务端专用的 web-server REST 客户端。**不要在客户端组件里 import**。
import { headers } from "next/headers";

import {
  OFFICIAL_API_BASE,
  OFFICIAL_API_RELAY,
  apiBaseForHost,
  apiBasesForHost,
  isRetryableConnectError,
  resolveApiBase,
} from "./api-base";
import { configureUpstreamTls } from "./upstream";

configureUpstreamTls();

export { OFFICIAL_API_BASE, OFFICIAL_API_RELAY, resolveApiBase };

export const API_BASE = resolveApiBase(process.env.TAROMESH_API_BASE_URL);

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

export function apiConfigured(): boolean {
  return API_BASE.length > 0;
}

/**
 * 当前 Next 请求可用的上游列表：官网域名使用官方 web-server（Vercel 上优先
 * 中继），其它域名只认操作者配置的 TAROMESH_API_BASE_URL。Server Component
 * 和 Route Handler 都能从 next/headers 读取主机；无请求上下文时退回配置值。
 */
async function requestApiBases(): Promise<string[]> {
  let host = "";
  try {
    const requestHeaders = await headers();
    host = [
      requestHeaders.get("host") ?? "",
      requestHeaders.get("x-forwarded-host") ?? "",
    ].join(",");
  } catch {
    // 无 Next.js 请求上下文：沿用配置的 API_BASE。
  }
  const vercelRuntime = process.env.VERCEL === "1" || Boolean(process.env.VERCEL_ENV);
  return apiBasesForHost(host, API_BASE, vercelRuntime);
}

/** 供 Route Handler 中直接 fetch 上游的代码复用同一套主机判定。 */
export function configuredApiBaseForRequest(request: Request): string {
  const host = [
    request.headers.get("host") ?? "",
    request.headers.get("x-forwarded-host") ?? "",
  ].join(",");
  return apiBaseForHost(host, API_BASE);
}

type ApiOptions = {
  method?: string;
  body?: unknown;
  token?: string;
  signal?: AbortSignal;
  /** 覆盖上游基址；通常由 apiFetch 根据当前请求自动解析。 */
  base?: string;
};

async function fetchFromBase<T>(base: string, path: string, options: ApiOptions): Promise<T> {
  const headers: Record<string, string> = { accept: "application/json" };
  if (options.token) headers.authorization = `Bearer ${options.token}`;
  if (options.body !== undefined) headers["content-type"] = "application/json";

  const res = await fetch(`${base}${path}`, {
    method: options.method ?? "GET",
    headers,
    body: options.body !== undefined ? JSON.stringify(options.body) : undefined,
    cache: "no-store",
    signal: options.signal,
  });

  const text = await res.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  if (!res.ok) {
    const message =
      data && typeof data === "object" && "message" in data && typeof (data as { message?: unknown }).message === "string"
        ? (data as { message: string }).message
        : `请求失败 (${res.status})`;
    throw new ApiError(res.status, message);
  }
  return data as T;
}

export async function apiFetch<T>(path: string, options: ApiOptions = {}): Promise<T> {
  const bases = options.base ? [options.base] : await requestApiBases();
  if (bases.length === 0) {
    throw new ApiError(500, "服务端未配置 TAROMESH_API_BASE_URL");
  }
  for (let index = 0; index < bases.length; index += 1) {
    try {
      return await fetchFromBase<T>(bases[index], path, options);
    } catch (error) {
      // 仅当连接尚未建立时切换上游；已收到 HTTP 响应或请求可能已发出时不重试。
      if (index < bases.length - 1 && isRetryableConnectError(error)) continue;
      throw error;
    }
  }
  throw new ApiError(502, "上游服务暂时不可用");
}
