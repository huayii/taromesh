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

export default function LoginPage() {
  const router = useRouter();
  const m = useMessages().auth;
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const { challenge, answer, setAnswer, refresh, loading } = useCaptchaChallenge();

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
      const res = await fetch("/api/auth/login", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          username,
          password,
          captchaToken: challenge.token,
          captchaAnswer: answer,
        }),
      });
      const data = (await res.json().catch(() => ({}))) as { message?: string };
      if (!res.ok) {
        setError(data.message || m.loginFailed);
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
      title={m.loginTitle}
      subtitle={m.loginSubtitle}
      footer={
        <>
          {m.noAccount}
          <Link
            href="/auth/register"
            className="ml-1 font-medium text-brand-300 hover:text-brand-200"
          >
            {m.goRegister}
          </Link>
          <span className="mx-2 text-slate-600">·</span>
          <LocaleSwitcher />
        </>
      }
    >
      <form onSubmit={onSubmit} className="space-y-4">
        <div>
          <label htmlFor="username" className="mb-1.5 block text-sm text-slate-300">
            {m.account}
          </label>
          <input
            id="username"
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            autoComplete="username"
            className={inputClass}
            placeholder={m.accountPlaceholder}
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
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoComplete="current-password"
            className={inputClass}
            placeholder={m.passwordPlaceholder}
            required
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
          {busy ? m.loggingIn : m.login}
        </button>
      </form>
    </AuthShell>
  );
}
