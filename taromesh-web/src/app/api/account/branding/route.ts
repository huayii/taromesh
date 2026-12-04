import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { MyBranding } from "@/lib/types";

function fail(error: unknown, fallback: string) {
  const err = error as ApiError;
  return NextResponse.json({ message: err.message || fallback }, { status: err.status || 500 });
}

export async function GET() {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  try {
    const data = await apiFetch<MyBranding>("/api/v1/account/branding", { token });
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "读取品牌信息失败");
  }
}

export async function PUT(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const body = (await request.json().catch(() => ({}))) as {
    name?: string;
    email?: string;
    phone?: string;
    text?: string;
  };
  try {
    const data = await apiFetch("/api/v1/account/branding", {
      method: "PUT",
      token,
      body: {
        name: body.name ?? "",
        email: body.email ?? "",
        phone: body.phone ?? "",
        text: body.text ?? "",
      },
    });
    return NextResponse.json(data);
  } catch (error) {
    return fail(error, "保存品牌信息失败");
  }
}
