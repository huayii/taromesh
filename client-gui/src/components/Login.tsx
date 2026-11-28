// OpenWrt 管理界面的登录闸门。
import { useCallback, useEffect, useState, type ReactNode } from "react";

import { authApi } from "../api";
import { t } from "../i18n";

type Mode = "loading" | "setup" | "login" | "reset" | "recovery";

const USERNAME_RE = /^[A-Za-z0-9][A-Za-z0-9_.-]{2,31}$/;

export function validateUsername(value: string): string {
  if (!USERNAME_RE.test(value.trim())) {
    return t("Username must be 3–32 characters, start with a letter or digit, and contain only letters, digits, _ - .");
  }
  return "";
}

export function validatePassword(value: string): string {
  if (value.length < 8) return t("Password must be at least 8 characters");
  if (value.length > 128) return t("Password must be at most 128 characters");
  return "";
}

/** 规范化并校验恢复码（允许小写与 `-`/空格分隔）。 */
export function normalizeRecovery(value: string): string {
  return value
    .replace(/[-\s]/g, "")
    .toUpperCase();
}

export function validateRecovery(value: string): string {
  const normalized = normalizeRecovery(value);
  if (normalized.length !== 16) {
    return t("Recovery code must be 16 characters (format XXXX-XXXX-XXXX-XXXX)");
  }
  if (!/^[A-Z2-7]{16}$/.test(normalized)) {
    return t("Recovery code contains invalid characters");
  }
  return "";
}

export default function Login(props: { onAuthenticated: () => void }) {
  const [mode, setMode] = useState<Mode>("loading");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [recoveryInput, setRecoveryInput] = useState("");

  const [issuedRecovery, setIssuedRecovery] = useState("");
  const [afterRecovery, setAfterRecovery] = useState<"enter" | "login">("enter");
  const [savedChecked, setSavedChecked] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let alive = true;
    authApi
      .status()
      .then((status) => {
        if (!alive) return;
        if (!status.enabled || status.authenticated) {
          props.onAuthenticated();
          return;
        }
        setUsername(status.username);
        setMode(status.initialized ? "login" : "setup");
      })
      .catch((reason: Error) => {
        if (!alive) return;
        setError(reason.message || t("Unable to connect to the backend service"));
        setMode("login");
      });
    return () => {
      alive = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
    // 只在挂载时探测一次。
  }, []);

  const run = useCallback(async (task: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (reason) {
      setError((reason as Error).message || t("Operation failed"));
    } finally {
      setBusy(false);
    }
  }, []);

  const submitSetup = () => {
    const usernameError = validateUsername(username);
    if (usernameError) return setError(usernameError);
    const passwordError = validatePassword(password);
    if (passwordError) return setError(passwordError);
    if (password !== confirm) return setError(t("The passwords do not match"));
    void run(async () => {
      const result = await authApi.setup(username.trim(), password);
      setIssuedRecovery(result.recovery_code);
      setAfterRecovery("enter");
      setSavedChecked(false);
      setMode("recovery");
    });
  };

  const submitLogin = () => {
    if (!username.trim()) return setError(t("Please enter a username"));
    if (!password) return setError(t("Please enter a password"));
    void run(async () => {
      await authApi.login(username.trim(), password);
      props.onAuthenticated();
    });
  };

  const submitReset = () => {
    const usernameError = validateUsername(username);
    if (usernameError) return setError(usernameError);
    const recoveryError = validateRecovery(recoveryInput);
    if (recoveryError) return setError(recoveryError);
    const passwordError = validatePassword(password);
    if (passwordError) return setError(passwordError);
    if (password !== confirm) return setError(t("The passwords do not match"));
    void run(async () => {
      const result = await authApi.reset(
        username.trim(),
        normalizeRecovery(recoveryInput),
        password,
      );
      setIssuedRecovery(result.recovery_code);
      setAfterRecovery("login");
      setSavedChecked(false);
      setPassword("");
      setConfirm("");
      setMode("recovery");
    });
  };

  const copyRecovery = () => {
    void navigator.clipboard?.writeText(issuedRecovery).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    });
  };

  if (mode === "loading") {
    return (
      <div className="flex min-h-screen items-center justify-center bg-ink-50 text-sm text-ink-500">
        {t("Checking sign-in status…")}
      </div>
    );
  }

  return (
    <div className="flex min-h-screen items-center justify-center bg-ink-50 px-4 py-10">
      <div className="w-full max-w-md">
        <div className="mb-6 flex items-center gap-3">
          <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-brand-600 text-lg font-bold text-white shadow-card">
            R
          </span>
          <div>
            <h1 className="text-lg font-semibold text-ink-900">{t("TaroMesh Admin Console")}</h1>
            <p className="text-xs text-ink-500">
              {mode === "setup"
                ? t("First use: set up the admin account")
                : mode === "reset"
                  ? t("Reset the account with a recovery code")
                  : mode === "recovery"
                    ? t("Keep the recovery code safe")
                    : t("Sign in to access router features")}
            </p>
          </div>
        </div>

        <div className="card">
          {mode === "recovery" ? (
            <div>
              <h2 className="text-[15px] font-semibold text-ink-900">
                {afterRecovery === "enter" ? t("Account created") : t("Reset successful")}
              </h2>
              <p className="mt-1 text-xs leading-5 text-ink-500">
                {t("This is your recovery code, ")}
                <b>{t("shown only once")}</b>
                {t(". You need it to recover the account if you forget the password, so copy it down or store it somewhere safe.")}
              </p>
              <div className="mt-4 flex items-center gap-2 rounded-xl border border-brand-200 bg-brand-50 px-4 py-3">
                <code className="min-w-0 flex-1 break-all font-mono text-base font-semibold tracking-wider text-brand-800">
                  {issuedRecovery}
                </code>
                <button type="button" className="btn-ghost btn-sm" onClick={copyRecovery}>
                  {copied ? t("Copied") : t("Copy")}
                </button>
              </div>
              <label className="mt-4 flex items-center gap-2 text-sm text-ink-700">
                <input
                  type="checkbox"
                  checked={savedChecked}
                  onChange={(event) => setSavedChecked(event.target.checked)}
                />
                {t("I have safely saved the recovery code")}
              </label>
              <button
                type="button"
                className="btn btn-primary mt-4 w-full"
                disabled={!savedChecked}
                onClick={() => {
                  if (afterRecovery === "enter") {
                    props.onAuthenticated();
                  } else {
                    setMode("login");
                  }
                }}
              >
                {afterRecovery === "enter" ? t("Enter the admin console") : t("Go to sign in")}
              </button>
            </div>
          ) : mode === "reset" ? (
            <ResetForm
              username={username}
              password={password}
              confirm={confirm}
              recovery={recoveryInput}
              busy={busy}
              error={error}
              onUsername={setUsername}
              onPassword={setPassword}
              onConfirm={setConfirm}
              onRecovery={setRecoveryInput}
              onCancel={() => {
                setError("");
                setMode("login");
              }}
              onSubmit={submitReset}
            />
          ) : mode === "setup" ? (
            <PasswordForm
              title={t("Set up admin account")}
              submitLabel={t("Create account")}
              username={username}
              password={password}
              confirm={confirm}
              showConfirm
              busy={busy}
              error={error}
              onUsername={setUsername}
              onPassword={setPassword}
              onConfirm={setConfirm}
              onSubmit={submitSetup}
            />
          ) : (
            <PasswordForm
              title={t("Sign in")}
              submitLabel={t("Sign in")}
              username={username}
              password={password}
              confirm=""
              showConfirm={false}
              busy={busy}
              error={error}
              onUsername={setUsername}
              onPassword={setPassword}
              onConfirm={() => undefined}
              onSubmit={submitLogin}
              footer={
                <div className="mt-3 flex items-center justify-between text-xs">
                  <button
                    type="button"
                    className="text-brand-700 hover:underline"
                    onClick={() => {
                      setError("");
                      setPassword("");
                      setMode("reset");
                    }}
                  >
                    {t("Forgot password? Reset with a recovery code")}
                  </button>
                  <span className="text-ink-400">{t("Too many wrong passwords will temporarily lock the account")}</span>
                </div>
              }
            />
          )}
        </div>
      </div>
    </div>
  );
}

function PasswordForm(props: {
  title: string;
  submitLabel: string;
  username: string;
  password: string;
  confirm: string;
  showConfirm: boolean;
  busy: boolean;
  error: string;
  onUsername: (value: string) => void;
  onPassword: (value: string) => void;
  onConfirm: (value: string) => void;
  onSubmit: () => void;
  footer?: ReactNode;
}) {
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        props.onSubmit();
      }}
    >
      <h2 className="text-[15px] font-semibold text-ink-900">{props.title}</h2>
      <div className="mt-4 space-y-3">
        <label className="field">
          <span className="label">{t("Username")}</span>
          <input
            className="input"
            autoComplete="username"
            value={props.username}
            onChange={(event) => props.onUsername(event.target.value)}
            placeholder={t("3–32 chars, start with a letter or digit")}
          />
        </label>
        <label className="field">
          <span className="label">{t("Password")}</span>
          <input
            className="input"
            type="password"
            autoComplete="new-password"
            value={props.password}
            onChange={(event) => props.onPassword(event.target.value)}
            placeholder={t("At least 8 characters")}
          />
        </label>
        {props.showConfirm ? (
          <label className="field">
            <span className="label">{t("Confirm password")}</span>
            <input
              className="input"
              type="password"
              autoComplete="new-password"
              value={props.confirm}
              onChange={(event) => props.onConfirm(event.target.value)}
              placeholder={t("Enter it again")}
            />
          </label>
        ) : null}
      </div>
      {props.error ? (
        <p className="mt-3 rounded-lg border border-bad/30 bg-bad-soft px-3 py-2 text-xs text-bad">
          {props.error}
        </p>
      ) : null}
      <button type="submit" className="btn btn-primary mt-4 w-full" disabled={props.busy}>
        {props.busy ? t("Please wait…") : props.submitLabel}
      </button>
      {props.footer}
    </form>
  );
}

function ResetForm(props: {
  username: string;
  password: string;
  confirm: string;
  recovery: string;
  busy: boolean;
  error: string;
  onUsername: (value: string) => void;
  onPassword: (value: string) => void;
  onConfirm: (value: string) => void;
  onRecovery: (value: string) => void;
  onSubmit: () => void;
  onCancel: () => void;
}) {
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        props.onSubmit();
      }}
    >
      <h2 className="text-[15px] font-semibold text-ink-900">{t("Reset account with recovery code")}</h2>
      <p className="mt-1 text-xs leading-5 text-ink-500">
        {t("Enter a new username, the recovery code you saved, and a new password. After resetting, the old password stops working immediately and a new recovery code is issued.")}
      </p>
      <div className="mt-4 space-y-3">
        <label className="field">
          <span className="label">{t("New username")}</span>
          <input
            className="input"
            value={props.username}
            onChange={(event) => props.onUsername(event.target.value)}
            placeholder={t("3–32 chars, start with a letter or digit")}
          />
        </label>
        <label className="field">
          <span className="label">{t("Recovery code")}</span>
          <input
            className="input font-mono uppercase"
            value={props.recovery}
            onChange={(event) => props.onRecovery(event.target.value)}
            placeholder="XXXX-XXXX-XXXX-XXXX"
          />
        </label>
        <label className="field">
          <span className="label">{t("New password")}</span>
          <input
            className="input"
            type="password"
            autoComplete="new-password"
            value={props.password}
            onChange={(event) => props.onPassword(event.target.value)}
            placeholder={t("At least 8 characters")}
          />
        </label>
        <label className="field">
          <span className="label">{t("Confirm new password")}</span>
          <input
            className="input"
            type="password"
            autoComplete="new-password"
            value={props.confirm}
            onChange={(event) => props.onConfirm(event.target.value)}
            placeholder={t("Enter it again")}
          />
        </label>
      </div>
      {props.error ? (
        <p className="mt-3 rounded-lg border border-bad/30 bg-bad-soft px-3 py-2 text-xs text-bad">
          {props.error}
        </p>
      ) : null}
      <button type="submit" className="btn btn-primary mt-4 w-full" disabled={props.busy}>
        {props.busy ? t("Please wait…") : t("Reset account")}
      </button>
      <button
        type="button"
        className="btn-ghost mt-2 w-full"
        onClick={props.onCancel}
        disabled={props.busy}
      >
        {t("Back to sign in")}
      </button>
    </form>
  );
}
