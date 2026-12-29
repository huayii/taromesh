import { useEffect, useState } from "react";

import { reservedAccountWord } from "../accountRules";
import { api } from "../api";
import type { MembershipInfo, UserPeer } from "../types";
import { Card, OnlineDot } from "./ui";
import { t } from "../i18n";

/** 与 Web Server 保持一致的邮箱格式校验。 */
const EMAIL_PATTERN = /^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/;
/** 账号名规则：3-32 位字母/数字/下划线/连字符，禁止特殊字符（与服务端一致）。 */
const ACCOUNT_PATTERN = /^[A-Za-z0-9_-]{3,32}$/;
/** 电话（选填）：允许国际前缀 +、数字、空格、连字符，6-20 位。 */
const PHONE_PATTERN = /^\+?[0-9][0-9\s-]{5,19}$/;
/** 注册口令至少 6 位。 */
const MIN_PASSWORD_LEN = 6;

/**
 * VIP 星级：0 级与 1 级都算 1 颗星，2 级 2 颗星，以此类推。
 *
 * 级别来自 `/api/v1/users/me` 的 `vip_level`；缺省/非法值一律按 1 颗星展示。
 */
function vipStars(level: number | undefined | null): string {
  const value = Math.floor(Number(level) || 0);
  return "★".repeat(Math.max(1, Math.min(10, value)));
}

/**
 * 用户页：账号 + 密码登录/切换用户，并列出该用户名下的节点。
 *
 * 登录成功后服务端返回绑定 token，客户端把它写回 config.ini；账号密码
 * 不再需要用户自己找 token。忘记密码通过注册邮箱验证码找回，验证码的
 * 发送与校验全部在 Web Server 完成。
 */
export default function Account(props: {
  token: string;
  account: string | null;
  onTokenChange: (token: string) => void;
  onAccountChange: (account: string | null) => void;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [account, setAccount] = useState("");
  const [password, setPassword] = useState("");
  const [nodes, setNodes] = useState<UserPeer[]>([]);
  const [busy, setBusy] = useState(false);
  // 注册（未登录时显示）
  const [regAccount, setRegAccount] = useState("");
  const [regPassword, setRegPassword] = useState("");
  const [regEmail, setRegEmail] = useState("");
  const [regPhone, setRegPhone] = useState("");
  const [regBusy, setRegBusy] = useState(false);
  // 忘记密码
  const [forgotOpen, setForgotOpen] = useState(false);
  const [email, setEmail] = useState("");
  const [code, setCode] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [forgotBusy, setForgotBusy] = useState(false);
  const [recoveryEmail, setRecoveryEmail] = useState("");
  const [emailBusy, setEmailBusy] = useState(false);
  const [membership, setMembership] = useState<MembershipInfo | null>(null);

  useEffect(() => {
    let alive = true;
    void api
      .currentUser()
      .then((info) => {
        if (alive) setMembership(info);
      })
      .catch(() => {
        /* 守护进程未连接：忽略 */
      });
    return () => {
      alive = false;
    };
  }, [props.token, props.account]);

  const membershipRole = (membership?.role ?? "").trim().toLowerCase();
  const isEnterprise = membershipRole === "enterprise";
  const isVip =
    membershipRole === "vip" ||
    membershipRole === "admin" ||
    membershipRole === "system" ||
    isEnterprise;

  const reloadNodes = async (token: string) => {
    if (!token) {
      setNodes([]);
      return;
    }
    try {
      const result = await api.userNodes(token);
      setNodes(result.peers);
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  useEffect(() => {
    void reloadNodes(props.token);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.token]);

  const login = async () => {
    setBusy(true);
    try {
      const result = await api.loginUser(account.trim(), password);
      await api.saveUserToken(result.token);
      props.onTokenChange(result.token);
      props.onAccountChange(result.account);
      setPassword("");
      // 写回配置后重启后台服务：新凭据才会真正用于注册（与首页登录一致）。
      try {
        await api.restartDaemon();
        props.onMessage("ok", t("Signed in: {account}; restarting the backend service…", { account: result.account }));
      } catch {
        props.onMessage(
          "info",
          t("Signed in: {account}; configuration saved. Restart the backend service on the Home page to apply the new identity.", { account: result.account }),
        );
      }
      await reloadNodes(result.token);
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  /**
   * 自助注册：服务端建号（账号唯一、字符集校验）→ 自动绑定本机 →
   * 写回配置 → 重启后台服务。成功后本机即为自动登录状态。
   */
  const register = async () => {
    const name = regAccount.trim();
    if (!ACCOUNT_PATTERN.test(name)) {
      props.onMessage(
        "error",
        t("Account must be 3-32 letters, digits, underscores or hyphens, with no other special characters"),
      );
      return;
    }
    const reserved = reservedAccountWord(name);
    if (reserved) {
      props.onMessage(
        "error",
        t("The account name cannot contain the reserved word \"{word}\"; please choose another name", { word: reserved }),
      );
      return;
    }
    if (regPassword.length < MIN_PASSWORD_LEN) {
      props.onMessage("error", t("Password must be at least {count} characters", { count: MIN_PASSWORD_LEN }));
      return;
    }
    if (!EMAIL_PATTERN.test(regEmail.trim())) {
      props.onMessage("error", t("Please enter a valid email address (used for password recovery)"));
      return;
    }
    const phone = regPhone.trim();
    if (phone && !PHONE_PATTERN.test(phone)) {
      props.onMessage("error", t("Invalid phone format (use +country code, digits, spaces or hyphens)"));
      return;
    }
    setRegBusy(true);
    try {
      const result = await api.registerUser(name, regPassword, regEmail.trim(), phone);
      await api.saveUserToken(result.token);
      props.onTokenChange(result.token);
      props.onAccountChange(result.account);
      setRegAccount("");
      setRegPassword("");
      setRegEmail("");
      setRegPhone("");
      try {
        const info = await api.currentUser();
        setMembership(info);
      } catch {
        /* 守护进程重启中：下面会再刷新 */
      }
      props.onMessage("ok", t("Registered: {account}; signed in on this machine and restarting the backend service…", { account: result.account }));
      try {
        await api.restartDaemon();
      } catch {
        props.onMessage("info", t("Configuration saved. Restart the backend service on the Home page to apply the new identity."));
      }
      await reloadNodes(result.token);
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setRegBusy(false);
    }
  };

  const sendCode = async () => {
    if (!EMAIL_PATTERN.test(email.trim())) {
      props.onMessage("error", t("Please enter a valid email address"));
      return;
    }
    setForgotBusy(true);
    try {
      const result = await api.forgotPassword(email.trim());
      if (result.debug_code) {
        setCode(result.debug_code);
        props.onMessage("info", t("Verification code generated (SMTP dry-run): {code}", { code: result.debug_code }));
      } else {
        props.onMessage("ok", result.message || t("If the email is registered, a verification code has been sent"));
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setForgotBusy(false);
    }
  };

  const resetPassword = async () => {
    if (!EMAIL_PATTERN.test(email.trim())) {
      props.onMessage("error", t("Please enter a valid email address"));
      return;
    }
    if (code.trim().length !== 6) {
      props.onMessage("error", t("Please enter the 6-digit verification code"));
      return;
    }
    if (newPassword.length < 6) {
      props.onMessage("error", t("New password must be at least 6 characters"));
      return;
    }
    setForgotBusy(true);
    try {
      const result = await api.resetPassword(email.trim(), code.trim(), newPassword);
      props.onMessage("ok", result.message || t("Password reset; sign in with your new password"));
      setForgotOpen(false);
      setCode("");
      setNewPassword("");
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setForgotBusy(false);
    }
  };

  const saveRecoveryEmail = async () => {
    if (!EMAIL_PATTERN.test(recoveryEmail.trim())) {
      props.onMessage("error", t("Please enter a valid email address"));
      return;
    }
    setEmailBusy(true);
    try {
      const result = await api.updateUserEmail(recoveryEmail.trim());
      props.onMessage("ok", result.message || t("Recovery email saved"));
      setRecoveryEmail("");
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setEmailBusy(false);
    }
  };

  const logout = () => {
    props.onTokenChange("");
    props.onAccountChange(null);
    setNodes([]);
    props.onMessage("info", t("Signed out"));
  };

  return (
    <div className="space-y-4">
      <Card title={t("Membership")} hint={t("VIP users enjoy unlimited connections and more; after expiry the account automatically becomes Free.")}>
        <div className="flex flex-wrap items-center gap-3">
          {isEnterprise ? (
            <span className="inline-flex items-center gap-1.5 rounded-full bg-violet-100 px-3 py-1 text-sm font-medium text-violet-800">
              {t("Enterprise user")}
            </span>
          ) : isVip ? (
            <span
              className="inline-flex items-center gap-1.5 rounded-full bg-amber-100 px-3 py-1 text-sm font-medium text-amber-800"
              title={t("VIP Level {level}", { level: Math.max(1, membership?.vip_level ?? 1) })}
            >
              <span className="tracking-tight" aria-label={t("VIP Level {level}", { level: Math.max(1, membership?.vip_level ?? 1) })}>
                {vipStars(membership?.vip_level)}
              </span>
              {t("VIP Level {level}", { level: Math.max(1, membership?.vip_level ?? 1) })}
              {membership?.vip_days_left != null ? t(" · {days} days left", { days: membership.vip_days_left }) : ""}
            </span>
          ) : props.account ? (
            <span className="inline-flex items-center gap-1 rounded-full bg-emerald-100 px-3 py-1 text-sm font-medium text-emerald-800">
              {t("Free user")}
            </span>
          ) : (
            <span className="inline-flex items-center gap-1 rounded-full bg-zinc-100 px-3 py-1 text-sm font-medium text-ink-600">
              {t("Guest")}
            </span>
          )}
          {membership?.vip_expires_at ? (
            <span className="text-xs text-ink-400">
              {t("Expires: {time}", { time: new Date(membership.vip_expires_at * 1000).toLocaleString() })}
            </span>
          ) : null}
          {!isVip ? (
            <span className="text-xs text-ink-400">
              {props.account
                ? t("Upgrade to VIP for unlimited connections, more publishing ports and custom branding.")
                : t("Sign in or register to bind this machine and use Mesh and Remote Desktop.")}
            </span>
          ) : null}
        </div>
      </Card>

      <Card title={t("User Sign-in")} hint={t("Sign in or switch identity with account + password; recover a forgotten password via the registered email")}>
        <div className="flex flex-wrap items-end gap-2">
          <label className="field w-56">
            <span>{t("Account name")}</span>
            <input
              className="input"
              value={account}
              placeholder={t("Account name")}
              onChange={(event) => setAccount(event.target.value)}
            />
          </label>
          <label className="field w-56">
            <span>{t("Password")}</span>
            <input
              className="input"
              type="password"
              value={password}
              placeholder={t("Password")}
              onChange={(event) => setPassword(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") void login();
              }}
            />
          </label>
          <button
            className="btn-primary"
            disabled={busy || account.trim().length === 0 || password.length === 0}
            onClick={() => void login()}
          >
            {busy ? t("Signing in…") : t("Sign in / Switch")}
          </button>
          <button
            className="btn-ghost"
            disabled={forgotBusy}
            onClick={() => setForgotOpen((open) => !open)}
          >
            {t("Forgot password")}
          </button>
          {props.account ? (
            <button className="btn-ghost" onClick={logout}>
              {t("Sign out")}
            </button>
          ) : null}
        </div>

        {forgotOpen ? (
          <div className="mt-4 rounded-xl border border-indigo-500/30 bg-indigo-950/20 p-3">
            <h3 className="text-sm text-ink-800">{t("Recover password via email")}</h3>
            <p className="mt-1 text-xs text-ink-400">
              {t("The verification code is generated by the Web Server and sent to the registered email; valid for 10 minutes.")}
            </p>
            <div className="mt-2 flex flex-wrap items-end gap-2">
              <label className="field w-64">
                <span>{t("Registered email")}</span>
                <input
                  className="input"
                  type="email"
                  value={email}
                  placeholder={t("Registered email address")}
                  onChange={(event) => setEmail(event.target.value)}
                />
              </label>
              <button
                className="btn-ghost"
                disabled={forgotBusy || !EMAIL_PATTERN.test(email.trim())}
                onClick={() => void sendCode()}
              >
                {forgotBusy ? t("Sending…") : t("Send code")}
              </button>
              <label className="field w-36">
                <span>{t("Verification code")}</span>
                <input
                  className="input font-mono"
                  value={code}
                  maxLength={6}
                  placeholder={t("6-digit code")}
                  onChange={(event) => setCode(event.target.value.replace(/\D/g, ""))}
                />
              </label>
              <label className="field w-52">
                <span>{t("New password")}</span>
                <input
                  className="input"
                  type="password"
                  value={newPassword}
                  placeholder={t("At least 6 characters")}
                  onChange={(event) => setNewPassword(event.target.value)}
                />
              </label>
              <button className="btn-primary" disabled={forgotBusy} onClick={() => void resetPassword()}>
                {forgotBusy ? t("Submitting…") : t("Reset password")}
              </button>
            </div>
          </div>
        ) : null}

        {props.account ? (
          <>
            <p className="mt-3 text-sm text-ok">{t("Current identity: {account}", { account: props.account ?? "" })}</p>
            <div className="mt-3 flex flex-wrap items-end gap-2 rounded-xl border border-line bg-muted p-2 hidden">
              <label className="field w-64">
                <span>{t("Recovery email (for existing accounts)")}</span>
                <input
                  className="input"
                  type="email"
                  value={recoveryEmail}
                  placeholder="name@example.com"
                  onChange={(event) => setRecoveryEmail(event.target.value)}
                />
              </label>
              <button
                className="btn-ghost"
                disabled={emailBusy || !EMAIL_PATTERN.test(recoveryEmail.trim())}
                onClick={() => void saveRecoveryEmail()}
              >
                {emailBusy ? t("Saving…") : t("Save email")}
              </button>
              <span className="text-xs text-ink-400">
                {t("Accounts that provided an email at registration will have it filled in automatically; use this to set or change it.")}
              </span>
            </div>
          </>
        ) : (
          <p className="mt-3 text-sm text-ink-400">{t("Not signed in.")}</p>
        )}
      </Card>

      {!props.account ? (
        <Card
          title={t("Register a New User")}
          hint={t("No account? Register to sign in automatically and bind this computer to the account")}
        >
          <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <label className="field">
              <span>{t("Account name")}</span>
              <input
                className="input"
                value={regAccount}
                maxLength={32}
                placeholder={t("3-32 chars: letters/digits/_/-")}
                onChange={(event) => setRegAccount(event.target.value)}
              />
            </label>
            <label className="field">
              <span>{t("Password")}</span>
              <input
                className="input"
                type="password"
                value={regPassword}
                placeholder={t("At least {count} characters", { count: MIN_PASSWORD_LEN })}
                onChange={(event) => setRegPassword(event.target.value)}
              />
            </label>
            <label className="field">
              <span>{t("Email (required)")}</span>
              <input
                className="input"
                type="email"
                value={regEmail}
                placeholder={t("Used for password recovery")}
                onChange={(event) => setRegEmail(event.target.value)}
              />
            </label>
            <label className="field">
              <span>{t("Phone (optional)")}</span>
              <input
                className="input"
                type="tel"
                value={regPhone}
                placeholder={t("Contact info, optional")}
                onChange={(event) => setRegPhone(event.target.value)}
              />
            </label>
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              className="btn-primary"
              disabled={
                regBusy ||
                !ACCOUNT_PATTERN.test(regAccount.trim()) ||
                regPassword.length < MIN_PASSWORD_LEN ||
                !EMAIL_PATTERN.test(regEmail.trim()) ||
                (regPhone.trim().length > 0 && !PHONE_PATTERN.test(regPhone.trim()))
              }
              onClick={() => void register()}
            >
              {regBusy ? t("Registering…") : t("Register and Sign In")}
            </button>
            <span className="text-xs text-ink-400">
              {t("Accounts must be unique; only letters/digits/underscores/hyphens are allowed; password at least {count} characters; phone optional.", { count: MIN_PASSWORD_LEN })}
            </span>
          </div>
        </Card>
      ) : null}

      <Card title={t("My Nodes")} hint={t("Nodes registered under this user; online ones can join the mesh with one click")}>
        {nodes.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No nodes.")}</p>
        ) : (
          <ul className="divide-y divide-line">
            {nodes.map((node) => (
              <li key={node.peer_id} className="flex items-center gap-3 py-2">
                <OnlineDot online={node.online} />
                <span className="font-mono text-sm text-ink-800">{node.peer_id}</span>
                {node.node_type === "server" ? (
                  <span className="tag bg-brand-50 text-brand-600">server</span>
                ) : null}
                <span className="text-xs text-ink-400">{node.remote_ip}</span>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}
