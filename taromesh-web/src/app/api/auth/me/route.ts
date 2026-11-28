import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { MeInfo } from "@/lib/types";

export async function GET() {
  const token = await getSessionToken();
  if (!token) {
    return NextResponse.json({ message: "未登录" }, { status: 401 });
  }
  try {
    const me = await apiFetch<MeInfo>("/api/v1/auth/me", { token });
    return NextResponse.json(me);
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "会话已失效" },
      { status: err.status || 500 },
    );
  }
}
