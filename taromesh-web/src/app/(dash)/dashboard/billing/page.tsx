"use client";

import { useEffect, useRef, useState } from "react";
import { useMessages } from "@/components/locale-provider";
import type { PayType } from "@/lib/types";

type PlanKey = "vip_year" | "deploy_once";

export default function BillingPage() {
  const m = useMessages().billing;
  const [plan, setPlan] = useState<PlanKey>("vip_year");
  const [payType, setPayType] = useState<PayType>("alipay");
  const [busy, setBusy] = useState(false);
  const [orderId, setOrderId] = useState<string | null>(null);
  const [payUrl, setPayUrl] = useState<string | null>(null);
  const [status, setStatus] = useState("");
  const [message, setMessage] = useState("");
  const timer = useRef<ReturnType<typeof setInterval> | null>(null);

  const plans: { key: PlanKey; name: string; price: string; desc: string }[] = [
    { key: "vip_year", name: m.vipPlan, price: "¥199 / $29", desc: m.vipDesc },
    { key: "deploy_once", name: m.deployPlan, price: "¥1999 / $299", desc: m.deployDesc },
  ];

  useEffect(() => {
    return () => {
      if (timer.current) clearInterval(timer.current);
    };
  }, []);

  function poll(id: string) {
    if (timer.current) clearInterval(timer.current);
    timer.current = setInterval(async () => {
      const res = await fetch(`/api/billing/query?order_id=${encodeURIComponent(id)}`);
      const body = (await res.json().catch(() => ({}))) as { status?: string };
      if (body.status) setStatus(body.status);
      if (body.status === "paid" && timer.current) {
        clearInterval(timer.current);
        timer.current = null;
      }
    }, 3000);
  }

  async function create() {
    setBusy(true);
    setMessage("");
    setStatus("");
    setOrderId(null);
    setPayUrl(null);
    try {
      const res = await fetch("/api/billing/create", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ plan, payType }),
      });
      const body = (await res.json().catch(() => ({}))) as {
        message?: string;
        order_id?: string;
        pay_url?: string | null;
        status?: string;
      };
      if (!res.ok) {
        setMessage(body.message || "Failed");
        return;
      }
      setOrderId(body.order_id ?? null);
      setPayUrl(body.pay_url ?? null);
      setStatus(body.status ?? "pending");
      setMessage(body.message || "");
      if (body.pay_url) window.open(body.pay_url, "_blank", "noopener");
      if (body.order_id) poll(body.order_id);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div>
      <h1 className="text-2xl font-semibold text-white">{m.title}</h1>
      <p className="mt-1 text-sm text-slate-400">{m.desc}</p>

      <div className="mt-8 grid gap-5 lg:grid-cols-2">
        {plans.map((item) => (
          <button
            key={item.key}
            onClick={() => setPlan(item.key)}
            className={`card p-6 text-left transition ${
              plan === item.key
                ? "border-brand-500/50 bg-brand-500/[0.08] shadow-glow"
                : "hover:border-white/20"
            }`}
          >
            <div className="flex items-center justify-between gap-3">
              <h2 className="text-base font-semibold text-white">{item.name}</h2>
              <span className="whitespace-nowrap text-xl font-bold text-white">
                {item.price}
              </span>
            </div>
            <p className="mt-2 text-sm text-slate-400">{item.desc}</p>
          </button>
        ))}
      </div>

      <div className="card mt-6 p-6">
        <h3 className="text-sm font-semibold text-white">{m.payMethod}</h3>
        <div className="mt-3 flex flex-wrap gap-3">
          {(
            [
              ["alipay", m.alipay],
              ["wxpay", m.wxpay],
              ["paypal", m.paypal],
            ] as [PayType, string][]
          ).map(([type, label]) => (
            <button
              key={type}
              onClick={() => setPayType(type)}
              className={`rounded-xl border px-4 py-2 text-sm transition ${
                payType === type
                  ? "border-brand-400 bg-brand-500/15 text-white"
                  : "border-white/10 text-slate-300 hover:bg-white/5"
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        {payType === "paypal" && (
          <p className="mt-3 text-xs text-slate-500">{m.paypalHint}</p>
        )}

        <button onClick={create} disabled={busy} className="btn-primary mt-5">
          {busy ? m.creating : m.create}
        </button>

        {orderId && (
          <div className="mt-4 space-y-1 text-sm text-slate-400">
            <p>
              {m.orderId}:{" "}
              <span className="font-mono text-slate-200">{orderId}</span>
            </p>
            <p>
              {m.status}:{" "}
              <span className={status === "paid" ? "text-emerald-300" : "text-amber-300"}>
                {status === "paid" ? m.paid : m.pending}
              </span>
            </p>
            {payUrl && (
              <a
                href={payUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-block text-brand-300 hover:text-brand-200"
              >
                {m.reopen} →
              </a>
            )}
            <p className="text-xs text-slate-500">{m.pollHint}</p>
          </div>
        )}

        {message && <p className="mt-3 text-sm text-amber-300">{message}</p>}
      </div>
    </div>
  );
}
