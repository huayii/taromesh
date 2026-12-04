import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";
import type { OrderView } from "@/lib/types";

export async function GET(request: Request) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const orderId = new URL(request.url).searchParams.get("order_id") ?? "";
  if (!orderId) {
    return NextResponse.json({ message: "缺少 order_id" }, { status: 400 });
  }
  try {
    const data = await apiFetch<OrderView>(
      `/api/v1/billing/orders/${encodeURIComponent(orderId)}`,
      { token },
    );
    return NextResponse.json(data);
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "查询订单失败" },
      { status: err.status || 500 },
    );
  }
}
