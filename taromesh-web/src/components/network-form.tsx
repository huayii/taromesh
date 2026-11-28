"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import type { MyPolicy, RelayServer, StunServer } from "@/lib/types";

const inputClass =
  "w-full rounded-lg border border-white/10 bg-white/5 px-3 py-2 text-sm text-white outline-none placeholder:text-slate-500 focus:border-brand-400";

export function NetworkForm({ initial }: { initial: MyPolicy }) {
  const router = useRouter();
  const [relays, setRelays] = useState<RelayServer[]>(initial.relays);
  const [stuns, setStuns] = useState<StunServer[]>(initial.stuns);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");

  function updateRelay(index: number, patch: Partial<RelayServer>) {
    setRelays((prev) => prev.map((item, i) => (i === index ? { ...item, ...patch } : item)));
  }
  function updateStun(index: number, url: string) {
    setStuns((prev) => prev.map((item, i) => (i === index ? { url } : item)));
  }

  async function save() {
    setBusy(true);
    setError("");
    setMessage("");
    try {
      const res = await fetch("/api/account/policy", {
        method: "PUT",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          relays: relays.filter((r) => r.url.trim()),
          stuns: stuns.filter((s) => s.url.trim()),
        }),
      });
      const body = (await res.json().catch(() => ({}))) as { message?: string };
      if (!res.ok) setError(body.message || "保存失败");
      else {
        setMessage(body.message || "已保存");
        router.refresh();
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-6">
      <section className="card p-6">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-base font-semibold text-white">STUN 服务器</h2>
            <p className="mt-0.5 text-sm text-slate-400">用于公网地址（Srflx）探测，至少保留一项。</p>
          </div>
          <button
            onClick={() => setStuns((prev) => [...prev, { url: "" }])}
            className="btn-ghost !px-3 !py-1.5 text-xs"
          >
            添加
          </button>
        </div>
        <div className="mt-4 space-y-2">
          {stuns.map((stun, index) => (
            <div key={index} className="flex gap-2">
              <input
                value={stun.url}
                onChange={(e) => updateStun(index, e.target.value)}
                className={inputClass}
                placeholder="stun:stun.cloudflare.com:3478"
              />
              <button
                onClick={() => setStuns((prev) => prev.filter((_, i) => i !== index))}
                className="rounded-lg px-3 text-xs text-rose-300 hover:bg-rose-500/10"
              >
                删除
              </button>
            </div>
          ))}
        </div>
      </section>

      <section className="card p-6">
        <div className="flex items-center justify-between">
          <div>
            <h2 className="text-base font-semibold text-white">TURN 中继</h2>
            <p className="mt-0.5 text-sm text-slate-400">P2P 直连失败时使用；URL 需以 turn:/turns: 开头。</p>
          </div>
          <button
            onClick={() =>
              setRelays((prev) => [...prev, { url: "", username: "", credential: "" }])
            }
            className="btn-ghost !px-3 !py-1.5 text-xs"
          >
            添加
          </button>
        </div>
        <div className="mt-4 space-y-3">
          {relays.map((relay, index) => (
            <div key={index} className="grid gap-2 sm:grid-cols-[1fr_140px_140px_auto]">
              <input
                value={relay.url}
                onChange={(e) => updateRelay(index, { url: e.target.value })}
                className={inputClass}
                placeholder="turn:relay.example.com:3478"
              />
              <input
                value={relay.username}
                onChange={(e) => updateRelay(index, { username: e.target.value })}
                className={inputClass}
                placeholder="用户名"
              />
              <input
                value={relay.credential}
                onChange={(e) => updateRelay(index, { credential: e.target.value })}
                className={inputClass}
                placeholder="凭据"
              />
              <button
                onClick={() => setRelays((prev) => prev.filter((_, i) => i !== index))}
                className="rounded-lg px-3 py-2 text-xs text-rose-300 hover:bg-rose-500/10"
              >
                删除
              </button>
            </div>
          ))}
        </div>
      </section>

      {error && <p className="text-sm text-rose-400">{error}</p>}
      {message && <p className="text-sm text-emerald-300">{message}</p>}
      <button onClick={save} disabled={busy} className="btn-primary">
        {busy ? "保存中…" : "保存网络设置"}
      </button>
      <p className="text-xs text-slate-500">保存后，你名下在线的设备会自动重启以加载新配置。</p>
    </div>
  );
}
