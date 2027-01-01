"use client";

import { useCallback, useEffect, useState } from "react";

import type { Messages } from "@/lib/i18n";

export type CaptchaChallenge = {
  token: string;
  image: string;
};

/** 获取并刷新登录/注册验证码；提交失败后调用 refresh 换新挑战。 */
export function useCaptchaChallenge() {
  const [challenge, setChallenge] = useState<CaptchaChallenge | null>(null);
  const [answer, setAnswer] = useState("");
  const [loading, setLoading] = useState(true);

  const refresh = useCallback(async () => {
    setLoading(true);
    setAnswer("");
    try {
      const response = await fetch("/api/auth/captcha", { cache: "no-store" });
      if (!response.ok) throw new Error("captcha request failed");
      const data = (await response.json()) as Partial<CaptchaChallenge>;
      if (typeof data.token !== "string" || typeof data.image !== "string") {
        throw new Error("invalid captcha response");
      }
      setChallenge({ token: data.token, image: data.image });
    } catch {
      setChallenge(null);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return { challenge, answer, setAnswer, refresh, loading };
}

const inputClass =
  "w-full rounded-xl border border-white/10 bg-white/[0.04] px-3.5 py-2.5 text-sm text-white outline-none transition placeholder:text-slate-500 focus:border-brand-400 focus:bg-white/[0.06]";

/** 与 auth 表单主题一致的图形验证码：点击图片或下方按钮刷新。 */
export function CaptchaField(props: {
  challenge: CaptchaChallenge | null;
  answer: string;
  loading: boolean;
  onAnswerChange: (value: string) => void;
  onRefresh: () => void;
  messages: Messages["auth"];
}) {
  const { challenge, answer, loading, onAnswerChange, onRefresh, messages: m } = props;
  return (
    <div>
      <label htmlFor="captcha" className="mb-1.5 block text-sm text-slate-300">
        {m.captcha}
      </label>
      <div className="flex items-start gap-2">
        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          aria-label={m.captchaRefresh}
          title={m.captchaRefresh}
          className="h-16 w-[190px] shrink-0 overflow-hidden rounded-xl border border-white/10 bg-white disabled:cursor-wait"
        >
          {challenge ? (
            <img src={challenge.image} alt={m.captcha} className="h-full w-full object-cover" />
          ) : (
            <span className="flex h-full items-center justify-center px-3 text-xs text-slate-500">
              {loading ? m.captchaLoading : m.captchaLoadFailed}
            </span>
          )}
        </button>
        <input
          id="captcha"
          value={answer}
          onChange={(event) => onAnswerChange(event.target.value)}
          autoComplete="off"
          autoCapitalize="characters"
          spellCheck={false}
          maxLength={8}
          required
          className={inputClass}
          placeholder={m.captchaPlaceholder}
        />
      </div>
      <div className="mt-1 text-xs text-slate-500">
        {loading ? m.captchaLoading : <button type="button" onClick={onRefresh} className="text-brand-300 transition hover:text-brand-200">{m.captchaRefresh}</button>}
      </div>
    </div>
  );
}
