// 服务端专用的 web-server REST 客户端。**不要在客户端组件里 import**。
import { configureUpstreamTls } from "./upstream";

configureUpstreamTls();

export const API_BASE = (process.env.TAROMESH_API_BASE_URL ?? "").replace(/\/+$/, "");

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

type ApiOptions = {
  method?: string;
  body?: unknown;
  token?: string;
  signal?: AbortSignal;
};

export async function apiFetch<T>(path: string, options: ApiOptions = {}): Promise<T> {
  if (!API_BASE) {
    throw new ApiError(500, "服务端未配置 TAROMESH_API_BASE_URL");
  }
  const headers: Record<string, string> = { accept: "application/json" };
  if (options.token) headers.authorization = `Bearer ${options.token}`;
  if (options.body !== undefined) headers["content-type"] = "application/json";

  const res = await fetch(`${API_BASE}${path}`, {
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
