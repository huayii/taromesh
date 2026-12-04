import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { AccountPeersResponse } from "@/lib/types";

function fail(error: unknown, fallback: string) {
  const err = error as ApiError;
  return NextResponse.json({ message: err.message || fallback }, { status: err.status || 500 });
}

export async function GET(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const url = new URL(request.url);
  const page = url.searchParams.get("page") ?? "1";
  const pageSize = url.searchParams.get("page_size") ?? "20";
  try {
    const data = await apiFetch<AccountPeersResponse>(
      `/api/v1/account/peers?page=${encodeURIComponent(page)}&page_size=${encodeURIComponent(pageSize)}`,
      { token },
    );
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "读取节点失败");
  }
}

export async function POST(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const body = (await request.json().catch(() => ({}))) as { label?: string };
  try {
    const data = await apiFetch("/api/v1/account/peers", {
      method: "POST",
      token,
      body: { label: body.label ?? "" },
    });
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "添加节点失败");
  }
}
