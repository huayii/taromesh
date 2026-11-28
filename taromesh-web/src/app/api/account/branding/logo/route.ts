import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";

export async function POST(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const body = (await request.json().catch(() => ({}))) as { data?: string };
  if (!body.data) {
    return NextResponse.json({ message: "缺少 logo 数据" }, { status: 400 });
  }
  try {
    const data = await apiFetch("/api/v1/account/branding/logo", {
      method: "POST",
      token,
      body: { data: body.data },
    });
    return NextResponse.json(data);
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "上传 logo 失败" },
      { status: err.status || 500 },
    );
  }
}
