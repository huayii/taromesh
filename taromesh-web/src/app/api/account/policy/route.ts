import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { MyPolicy, RelayServer, StunServer } from "@/lib/types";

function fail(error: unknown, fallback: string) {
  const err = error as ApiError;
  return NextResponse.json({ message: err.message || fallback }, { status: err.status || 500 });
}

export async function GET() {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  try {
    const data = await apiFetch<MyPolicy>("/api/v1/account/policy", { token });
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "读取网络设置失败");
  }
}

export async function PUT(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const body = (await request.json().catch(() => ({}))) as {
    relays?: RelayServer[];
    stuns?: StunServer[];
  };
  try {
    const data = await apiFetch("/api/v1/account/policy", {
      method: "PUT",
      token,
      body: { relays: body.relays, stuns: body.stuns },
    });
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "保存网络设置失败");
  }
}
