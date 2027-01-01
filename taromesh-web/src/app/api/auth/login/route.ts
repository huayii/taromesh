import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { verifyCaptcha } from "@/lib/captcha";
import { isSecureRequest, setSessionToken } from "@/lib/session";
import type { SessionInfo } from "@/lib/types";

export async function POST(request: Request) {
  const body = (await request.json().catch(() => null)) as
    | {
        username?: string;
        password?: string;
        captchaToken?: string;
        captchaAnswer?: string;
      }
    | null;
  if (!body?.username || !body?.password) {
    return NextResponse.json({ message: "请填写账号和口令" }, { status: 400 });
  }
  if (!body.captchaToken || !body.captchaAnswer?.trim()) {
    return NextResponse.json({ message: "请先完成验证码" }, { status: 400 });
  }
  if (!verifyCaptcha(body.captchaToken, body.captchaAnswer)) {
    return NextResponse.json({ message: "验证码错误或已过期，请换一张重试" }, { status: 400 });
  }
  try {
    const session = await apiFetch<SessionInfo>("/api/v1/auth/login", {
      method: "POST",
      body: { username: body.username.trim(), password: body.password },
    });
    // 管理员 / 系统账号不允许登录前台站点。
    if (/^(admin|system)$/i.test(session.role)) {
      return NextResponse.json({ message: "管理员账号请使用管理后台登录" }, { status: 403 });
    }
    await setSessionToken(session.token, isSecureRequest(request));
    return NextResponse.json({ username: session.username, role: session.role });
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "登录失败" },
      { status: err.status || 500 },
    );
  }
}
