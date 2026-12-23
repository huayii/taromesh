"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import type { AccountPeersResponse } from "@/lib/types";

function formatLastSeen(ts: number): string {
  if (!ts) return "从未上线";
  return new Date(ts * 1000).toLocaleString("zh-CN", { hour12: false });
}

export function PeersPanel({ initial }: { initial: AccountPeersResponse }) {
  const router = useRouter();
  const [data, setData] = useState<AccountPeersResponse>(initial);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");

  async function load(page: number) {
    const res = await fetch(`/api/account/peers?page=${page}&page_size=${data.page_size}`);
    if (res.ok) {
      setData((await res.json()) as AccountPeersResponse);
    }
  }

  async function addPeer() {
    setBusy(true);
    setMessage("");
    try {
      const res = await fetch("/api/account/peers", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: "{}",
      });
      const body = (await res.json().catch(() => ({}))) as { message?: string };
      setMessage(body.message ?? "");
      if (res.ok) {
        await load(1);
        router.refresh();
      }
    } finally {
      setBusy(false);
    }
  }

  async function removePeer(peerId: string) {
    if (!window.confirm(`确定删除节点 ${peerId}？在线设备会收到重置通知。`)) return;
    setBusy(true);
    setMessage("");
    try {
      const res = await fetch(`/api/account/peers/${encodeURIComponent(peerId)}`, {
        method: "DELETE",
      });
      const body = (await res.json().catch(() => ({}))) as { message?: string };
      setMessage(body.message ?? "");
      if (res.ok) {
        await load(data.page);
        router.refresh();
      }
    } finally {
      setBusy(false);
    }
  }

  const totalPages = Math.max(1, Math.ceil(data.total / data.page_size));
  const quota = data.max_peers === 0 ? "不限" : data.max_peers;

  return (
    <div className="card overflow-hidden">
      <div className="flex flex-col gap-3 border-b border-white/10 p-5 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <h2 className="text-base font-semibold text-white">节点列表</h2>
          <p className="mt-0.5 text-sm text-slate-400">
            已用 {data.total} / {quota} 个节点
          </p>
        </div>
        <button onClick={addPeer} disabled={busy} className="btn-primary !px-4 !py-2">
          添加节点
        </button>
      </div>

      {message && (
        <div className="border-b border-white/10 bg-brand-500/10 px-5 py-2.5 text-sm text-brand-200">
          {message}
        </div>
      )}

      {data.peers.length === 0 ? (
        <div className="p-10 text-center text-sm text-slate-400">
          还没有节点。点击「添加节点」创建，或在设备上用账号 Token 登录以自动绑定。
        </div>
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="text-xs uppercase tracking-wide text-slate-500">
              <tr className="border-b border-white/10">
                <th className="px-5 py-3 font-medium">节点 ID</th>
                <th className="px-5 py-3 font-medium">状态</th>
                <th className="px-5 py-3 font-medium">最近在线</th>
                <th className="px-5 py-3 font-medium">地址</th>
                <th className="px-5 py-3 font-medium">APP 版本</th>
                <th className="px-5 py-3 font-medium">操作系统</th>
                <th className="px-5 py-3 font-medium">系统版本</th>
                <th className="px-5 py-3 font-medium">MAC 地址</th>
                <th className="px-5 py-3 font-medium">类型</th>
                <th className="px-5 py-3 font-medium text-right">操作</th>
              </tr>
            </thead>
            <tbody>
              {data.peers.map((peer) => (
                <tr key={peer.peer_id} className="border-b border-white/5 last:border-0">
                  <td className="px-5 py-3 font-mono text-slate-200">{peer.peer_id}</td>
                  <td className="px-5 py-3">
                    <span
                      className={`inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 text-xs ${
                        peer.online
                          ? "bg-emerald-500/15 text-emerald-300"
                          : "bg-white/5 text-slate-400"
                      }`}
                    >
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${
                          peer.online ? "bg-emerald-400" : "bg-slate-500"
                        }`}
                      />
                      {peer.online ? "在线" : "离线"}
                    </span>
                  </td>
                  <td className="px-5 py-3 text-slate-400">{formatLastSeen(peer.last_seen)}</td>
                  <td className="px-5 py-3 text-slate-400">{peer.remote_ip || "—"}</td>
                  <td className="px-5 py-3 text-slate-400">{peer.app_version || "—"}</td>
                  <td className="px-5 py-3 text-slate-400">{peer.os_name || "—"}</td>
                  <td className="px-5 py-3 text-slate-400">{peer.os_version || "—"}</td>
                  <td className="px-5 py-3 font-mono text-xs text-slate-400">
                    {peer.mac_address || "—"}
                  </td>
                  <td className="px-5 py-3 text-slate-400">
                    {peer.node_type === "server" ? "服务节点" : "普通节点"}
                  </td>
                  <td className="px-5 py-3 text-right">
                    <button
                      onClick={() => removePeer(peer.peer_id)}
                      disabled={busy}
                      className="rounded-lg px-2 py-1 text-xs text-rose-300 transition hover:bg-rose-500/10"
                    >
                      删除
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {totalPages > 1 && (
        <div className="flex items-center justify-between border-t border-white/10 px-5 py-3 text-sm">
          <span className="text-slate-500">
            第 {data.page} / {totalPages} 页
          </span>
          <div className="flex gap-2">
            <button
              onClick={() => load(data.page - 1)}
              disabled={data.page <= 1 || busy}
              className="btn-ghost !px-3 !py-1.5 text-xs"
            >
              上一页
            </button>
            <button
              onClick={() => load(data.page + 1)}
              disabled={data.page >= totalPages || busy}
              className="btn-ghost !px-3 !py-1.5 text-xs"
            >
              下一页
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
