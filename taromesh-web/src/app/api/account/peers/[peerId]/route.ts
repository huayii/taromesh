import { NextResponse } from "next/server";
import { ApiError, apiFetch } from "@/lib/api";
import { getSessionToken } from "@/lib/session";

export async function DELETE(
  _request: Request,
  { params }: { params: Promise<{ peerId: string }> },
) {
  const token = await getSessionToken();
  if (!token) return NextResponse.json({ message: "未登录" }, { status: 401 });
  const { peerId } = await params;
  try {
    const data = await apiFetch(
      `/api/v1/account/peers/${encodeURIComponent(peerId)}`,
      { method: "DELETE", token },
    );
    return NextResponse.json(data);
  } catch (error) {
    const err = error as ApiError;
    return NextResponse.json(
      { message: err.message || "删除节点失败" },
      { status: err.status || 500 },
    );
  }
}
