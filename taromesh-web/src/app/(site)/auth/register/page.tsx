"use client";

import { useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { AuthShell } from "@/components/auth-shell";
import { CaptchaField, useCaptchaChallenge } from "@/components/auth-captcha";
import { useMessages } from "@/components/locale-provider";
import { LocaleSwitcher } from "@/components/locale-switcher";

const inputClass =
  "w-full rounded-xl border border-white/10 bg-white/[0.04] px-3.5 py-2.5 text-sm text-white outline-none transition placeholder:text-slate-500 focus:border-brand-400 focus:bg-white/[0.06]";

export default function RegisterPage() {
  const router = useRouter();
  const m = useMessages().auth;
  const [form, setForm] = useState({ account: "", password: "", email: "", phone: "" });
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const { challenge, answer, setAnswer, refresh, loading } = useCaptchaChallenge();

  function update(key: keyof typeof form, value: string) {
    setForm((prev) => ({ ...prev, [key]: value }));
  }

  async function onSubmit(event: React.FormEvent) {
    event.preventDefault();
    if (!challenge) {
      setError(m.captchaLoadFailed);
      return;
    }
    if (!answer.trim()) {
      setError(m.captchaRequired);
      return;
    }
    setBusy(true);
    setError("");
    try {
      const res = await fetch("/api/auth/register", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          ...form,
          captchaToken: challenge.token,
          captchaAnswer: answer,
        }),
      });
      const data = (await res.json().catch(() => ({}))) as { message?: string };
      if (!res.ok) {
        setError(data.message || m.registerFailed);
        await refresh();
        return;
      }
      router.push("/dashboard");
      router.refresh();
    } catch {
      setError(m.networkError);
      await refresh();
    } finally {
      setBusy(false);
    }
  }

  return (
    <AuthShell
      title={m.registerTitle}
      subtitle={m.registerSubtitle}
      footer={
        <>
          {m.hasAccount}
          <Link
            href="/auth/login"
            className="ml-1 font-medium text-brand-300 hover:text-brand-200"
          >
            {m.goLogin}
          </Link>
          <span className="mx-2 text-slate-600">·</span>
          <LocaleSwitcher />
        </>
      }
    >
      <form onSubmit={onSubmit} className="space-y-4">
        <div>
          <label htmlFor="account" className="mb-1.5 block text-sm text-slate-300">
            {m.account}
          </label>
          <input
            id="account"
            value={form.account}
            onChange={(e) => update("account", e.target.value)}
            autoComplete="username"
            className={inputClass}
            placeholder="3-32 a-z / 0-9 / _ / -"
            required
          />
        </div>
        <div>
          <label htmlFor="password" className="mb-1.5 block text-sm text-slate-300">
            {m.password}
          </label>
          <input
            id="password"
            type="password"
            value={form.password}
            onChange={(e) => update("password", e.target.value)}
            autoComplete="new-password"
            className={inputClass}
            placeholder={m.passwordPlaceholder}
            required
          />
        </div>
        <div>
          <label htmlFor="email" className="mb-1.5 block text-sm text-slate-300">
            {m.email}
          </label>
          <input
            id="email"
            type="email"
            value={form.email}
            onChange={(e) => update("email", e.target.value)}
            autoComplete="email"
            className={inputClass}
            placeholder={m.emailPlaceholder}
            required
          />
        </div>
        <div>
          <label htmlFor="phone" className="mb-1.5 block text-sm text-slate-300">
            {m.phone}
          </label>
          <input
            id="phone"
            value={form.phone}
            onChange={(e) => update("phone", e.target.value)}
            autoComplete="tel"
            className={inputClass}
            placeholder="+86 …"
          />
        </div>
        <CaptchaField
          challenge={challenge}
          answer={answer}
          loading={loading}
          onAnswerChange={setAnswer}
          onRefresh={refresh}
          messages={m}
        />
        {error && (
          <p
            role="alert"
            className="rounded-lg border border-rose-500/20 bg-rose-500/10 px-3 py-2 text-sm text-rose-300"
          >
            {error}
          </p>
        )}
        <button type="submit" disabled={busy || !challenge} className="btn-primary w-full">
          {busy ? m.registering : m.register}
        </button>
      </form>
    </AuthShell>
  );
}
