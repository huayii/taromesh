import { NextResponse } from "next/server";
import { configuredApiBaseForRequest } from "@/lib/api";
import { verifyNotify } from "@/lib/payment";

// ZPay / 易支付 异步通知：验签后调 web-server 的 /billing/activate 完成开通。
export async function POST(request: Request) {
  const form = await request.formData().catch(() => null);
  if (!form) return new NextResponse("fail", { status: 400 });

  const params: Record<string, string> = {};
  form.forEach((value, key) => {
    params[key] = String(value);
  });

  if (!verifyNotify(params)) {
    return new NextResponse("fail", { status: 400 });
  }

  const tradeStatus = params.trade_status ?? params.status ?? "";
  if (tradeStatus && !/success/i.test(tradeStatus)) {
    // 非成功状态：确认收到但不激活。
    return new NextResponse("success");
  }

  const orderId = params.out_trade_no ?? "";
  const tradeNo = params.trade_no ?? "";
  // 实际支付金额（元 → 分）。web-server 会与订单金额核对，防止低额激活。
  const amount = Math.round(Number(params.money ?? "0") * 100);
  const secret = process.env.BILLING_INTERNAL_SECRET ?? "";
  const base = configuredApiBaseForRequest(request);
  if (!orderId || !base || !secret) {
    return new NextResponse("fail", { status: 400 });
  }

  const res = await fetch(`${base}/api/v1/billing/activate`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-billing-secret": secret,
    },
    body: JSON.stringify({ order_id: orderId, trade_no: tradeNo, amount }),
    cache: "no-store",
  });
  if (!res.ok) {
    return new NextResponse("fail", { status: 502 });
  }
  return new NextResponse("success");
}
