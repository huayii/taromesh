import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import { createPayUrl, createPaypalUrl, type PayType } from "@/lib/payment";
import type { OrderView } from "@/lib/types";

const PLAN_AMOUNT: Record<string, number> = {
  vip_year: Number(process.env.PRICE_VIP_YEAR ?? 19900),
  deploy_once: Number(process.env.PRICE_DEPLOY_ONCE ?? 199900),
};

const PLAN_NAME: Record<string, string> = {
  vip_year: "TaroMesh VIP 会员（1 年）",
  deploy_once: "TaroMesh 独立部署支持",
};

export async function POST(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });

  const body = (await request.json().catch(() => ({}))) as {
    plan?: string;
    payType?: PayType;
  };
  const plan = body.plan ?? "";
  const payType: PayType =
    body.payType === "paypal" ? "paypal" : body.payType === "wxpay" ? "wxpay" : "alipay";
  if (!(plan in PLAN_AMOUNT)) {
    return NextResponse.json({ message: "未知的套餐" }, { status: 400 });
  }
  const amount = PLAN_AMOUNT[plan];

  try {
    const order = await apiFetch<OrderView>("/api/v1/billing/orders", {
      method: "POST",
      token,
      body: { plan, amount },
    });
    if (!order.success || !order.order_id) {
      return NextResponse.json({ message: order.message || "创建订单失败" }, { status: 502 });
    }
    const origin = new URL(request.url).origin;
    const returnUrl = `${origin}/dashboard/billing?order=${encodeURIComponent(order.order_id)}`;
    const payUrl =
      payType === "paypal"
        ? createPaypalUrl({ orderId: order.order_id, plan, returnUrl })
        : createPayUrl({
            orderId: order.order_id,
            amountFen: amount,
            name: PLAN_NAME[plan] ?? plan,
            payType,
            returnUrl,
          });
    return NextResponse.json({
      success: true,
      order_id: order.order_id,
      status: "pending",
      pay_type: payType,
      pay_url: payUrl,
      message: payUrl
        ? payType === "paypal"
          ? "PayPal 支付后请把订单号发到支持邮箱人工开通"
          : ""
        : "支付渠道未配置，请联系客服人工开通",
    });
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "创建订单失败" },
      { status: err.status || 500 },
    );
  }
}
