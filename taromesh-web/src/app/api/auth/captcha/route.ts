import { NextResponse } from "next/server";

import { issueCaptcha } from "@/lib/captcha";

export const dynamic = "force-dynamic";

/** 签发登录/注册用的图形验证码。禁止缓存，确保每次刷新都是新的挑战。 */
export async function GET() {
  const captcha = issueCaptcha();
  return NextResponse.json(captcha, {
    headers: {
      "cache-control": "no-store, max-age=0",
      "x-content-type-options": "nosniff",
    },
  });
}
