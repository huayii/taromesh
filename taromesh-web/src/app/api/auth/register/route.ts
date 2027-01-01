import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { verifyCaptcha } from "@/lib/captcha";
import { isSecureRequest, setSessionToken } from "@/lib/session";
import type { SessionInfo } from "@/lib/types";

type RegisterBody = {
  account?: string;
  password?: string;
  email?: string;
  phone?: string;
  captchaToken?: string;
  captchaAnswer?: string;
};

export async function POST(request: Request) {
  const body = (await request.json().catch(() => null)) as RegisterBody | null;
  if (!body) {
    return NextResponse.json({ message: "账号、口令与邮箱为必填项" }, { status: 400 });
  }
  const account = body?.account?.trim() ?? "";
  const password = body?.password ?? "";
  const email = body?.email?.trim() ?? "";
  const phone = body?.phone?.trim() ?? "";
  if (!account || !password || !email) {
    return NextResponse.json({ message: "账号、口令与邮箱为必填项" }, { status: 400 });
  }
  if (!body.captchaToken || !body.captchaAnswer?.trim()) {
    return NextResponse.json({ message: "请先完成验证码" }, { status: 400 });
  }
  if (!verifyCaptcha(body.captchaToken, body.captchaAnswer)) {
    return NextResponse.json({ message: "验证码错误或已过期，请换一张重试" }, { status: 400 });
  }
  try {
    const reg = await apiFetch<{ success: boolean; message: string }>(
      "/api/v1/users/register",
      { method: "POST", body: { account, password, email, phone } },
    );
    if (!reg.success) {
      return NextResponse.json({ message: reg.message || "注册失败" }, { status: 400 });
    }
    // 注册成功即自动登录（web-server 注册只返回绑定 token，不发会话票据）。
    const session = await apiFetch<SessionInfo>("/api/v1/auth/login", {
      method: "POST",
      body: { username: account, password },
    });
    if (/^(admin|system)$/i.test(session.role)) {
      return NextResponse.json({ message: "该账号不可用于前台登录" }, { status: 403 });
    }
    await setSessionToken(session.token, isSecureRequest(request));
    return NextResponse.json({ username: session.username, role: session.role });
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "注册失败" },
      { status: err.status || 500 },
    );
  }
}
