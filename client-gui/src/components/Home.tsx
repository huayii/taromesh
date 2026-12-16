import { useEffect, useRef, useState } from "react";

import { reservedAccountWord } from "../accountRules";
import { api, installService, isConnected, routerApi, serviceStatus } from "../api";
import type { PassiveService, WireGuardStatus } from "../types";
import { Card } from "./ui";
import { t } from "../i18n";
import { formatNineDigitId } from "../ids";
import { hasSubnet, ifaceSubnet, toggleSubnet } from "../subnet";

/** 与 Web Server 保持一致的邮箱格式校验（找回密码依赖邮箱可达）。 */
const EMAIL_PATTERN = /^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/;
/** 与服务端一致：账号只允许 3-32 位字母/数字/下划线/连字符。 */
const ACCOUNT_PATTERN = /^[A-Za-z0-9_-]{3,32}$/;
/** 电话（选填）：允许国际前缀 +、数字、空格、连字符，6-20 位。 */
const PHONE_PATTERN = /^\+?[0-9][0-9\s-]{5,19}$/;

/**
 * 首页（ToDesk 风格）：本端组网服务的 9 位数字 ID + 访问密码。
 *
 * 这里的 ID 与密码就是"别人怎么连到我"的凭据：把它报给对方，对方在
 * "组网"页输入就能一键接入。
 *
 * 三种状态要分清楚（混在一起会让人白忙）：
 * - **守护进程没连上** → 后台服务没装/没跑 → 提示装服务（带一键安装）；
 * - 连上了但**组网还没就绪** → 明确显示"正在获取 9 位 ID"并自动刷新，
 *   不能让人以为卡住了、要靠切页签/刷新窗口才出结果；
 * - 一切正常 → 显示 9 位 ID 与访问密码。
 *
 * 服务器版（配置里 `mode=server`）且**还没有用户身份**时，先弹登录/注册：
 * 注册成功会自动绑定该用户的 token、写回配置文件，然后让守护进程重启
 * （以 Server 身份重新上线）。
 */
export default function Home(props: {
  /** 配置里的模式与用户 token（`null` = 还没读到配置）。 */
  serverMode: boolean;
  userToken: string;
  /** App 层的连接轮询结果：翻转成 true 时立刻重查，不等下一个定时器。 */
  connected: boolean;
  onTokenBound: (token: string) => void;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
  /** 跳转到「用户」页重新登录/绑定。 */
  onGoAccount?: () => void;
  /**
   * OpenWrt 版本（/api/capabilities 的 router 位）：默认允许网段旁边
   * 多出「LAN 口 / WAN 口」两个快捷勾选项。桌面端/手机端没有该能力，保持原样。
   */
  router?: boolean;
}) {
  const [service, setService] = useState<PassiveService | null>(null);
  const [password, setPassword] = useState("");
  /** 服务端当前保存的密码（用于"撤销"与脏检查）。 */
  const [serverPassword, setServerPassword] = useState("");
  const [passwordDirty, setPasswordDirty] = useState(false);
  /** 用户正在编辑密码时，轮询**不能**把输入框覆盖回旧值。 */
  const passwordDirtyRef = useRef(false);
  const [saving, setSaving] = useState(false);
  /** `pushRoutes`：推送给主动接入方的默认允许网段。 */
  const [pushRoutesText, setPushRoutesText] = useState("");
  const [pushRoutesDirty, setPushRoutesDirty] = useState(false);
  const pushRoutesDirtyRef = useRef(false);
  const [pushRoutesBusy, setPushRoutesBusy] = useState(false);
  /** OpenWrt：本机 LAN/WAN 网段（快捷勾选项用；null = 未就绪或读不到）。 */
  const [lanSubnet, setLanSubnet] = useState<string | null>(null);
  const [wanSubnet, setWanSubnet] = useState<string | null>(null);
  /** 守护进程是否连上（`null` = 还没探明）。 */
  const [connected, setConnected] = useState<boolean | null>(null);
  /** 守护进程上一次启动失败的原因（如 user_token 无效）。 */
  const [startupError, setStartupError] = useState<{ message: string } | null>(null);
  /** 启动失败时用户粘贴的新 Token（写入 config.ini 后重启服务）。 */
  const [recoveryToken, setRecoveryToken] = useState("");
  const [recoveryBusy, setRecoveryBusy] = useState(false);
  /** 组网状态（连上时才有）。 */
  const [wireguard, setWireguard] = useState<WireGuardStatus | null>(null);
  /** 首页信息行的三要素：本端 peer_id、服务端观察到的外网 IP、绑定账号。 */
  const [peerId, setPeerId] = useState("");
  const [publicIp, setPublicIp] = useState("");
  const [boundAccount, setBoundAccount] = useState("");
  /** 后台服务是否已安装（用于按钮文案）。 */
  const [serviceInstalled, setServiceInstalled] = useState(false);
  const [installing, setInstalling] = useState(false);
  /** 刚点过"安装服务"：前 90 秒每秒刷新一次，ID 一出来立刻显示。 */
  const [fastRefresh, setFastRefresh] = useState(false);
  // 登录/注册表单
  const [loginAccount, setLoginAccount] = useState("");
  const [loginPassword, setLoginPassword] = useState("");
  const [account, setAccount] = useState("");
  const [accountPassword, setAccountPassword] = useState("");
  const [email, setEmail] = useState("");
  const [phone, setPhone] = useState("");
  const [busy, setBusy] = useState(false);
  // 忘记密码：验证码的发送与校验全部在 Web Server，这里只收集输入。
  const [forgotOpen, setForgotOpen] = useState(false);
  const [forgotEmail, setForgotEmail] = useState("");
  const [forgotCode, setForgotCode] = useState("");
  const [forgotPassword, setForgotPassword] = useState("");
  const [forgotBusy, setForgotBusy] = useState(false);
  /** 最近一次刷新是否成功拿到了组网服务的 9 位 ID（避免重复 setState）。 */
  const publishedRef = useRef(false);

  const reload = async () => {
    // 连接状态以 IPC 连接标志为准（与顶栏一致）：组网查询失败 ≠ 没连上——
    const alive = await isConnected().catch(() => false);
    setConnected(alive);
    if (alive) {
      try {
        const info = await api.wireguardStatus();
        setWireguard(info.wireguard);
        setPeerId(info.peer_id ?? "");
        setPublicIp(info.public_ip ?? "");
        setBoundAccount(info.account ?? "");
        const { services } = await api.passiveServices();
        const wireguardService = services.find((item) => item.is_wireguard) ?? null;
        setService(wireguardService);
        const stored = wireguardService?.password ?? "";
        setServerPassword(stored);
        // **只有用户没在编辑时**才同步输入框：3 秒轮询会把刚敲进去的新密码
        if (!passwordDirtyRef.current) {
          setPassword(stored);
        }
        // 推送的默认允许网段同理：用户编辑中不被轮询覆盖。
        if (!pushRoutesDirtyRef.current) {
          setPushRoutesText((wireguardService?.push_routes ?? []).join(", "));
        }
        if (wireguardService?.is_published && !publishedRef.current) {
          publishedRef.current = true;
          // 9 位 ID 已经出来了：不用再高频刷新。
          setFastRefresh(false);
        }
      } catch {
        setService(null);
      }
    } else {
      setWireguard(null);
      setService(null);
      setPeerId("");
      setPublicIp("");
      setBoundAccount("");
      publishedRef.current = false;
    }
  };

  // 组网状态刷新：IPC 命令很便宜，3 秒一次；后台服务状态（要 spawn 安装器
  useEffect(() => {
    void reload();
    const timer = window.setInterval(() => void reload(), 3000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // App 的连接状态翻转（守护进程刚被装上/重启回来）→ 立刻重查。
  useEffect(() => {
    if (props.connected) void reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.connected]);

  // 安装服务后进入"高频刷新"窗口：服务刚启动的十几秒里，9 位 ID 可能在
  useEffect(() => {
    if (!fastRefresh) return;
    const timer = window.setInterval(() => void reload(), 1000);
    const stop = window.setTimeout(() => setFastRefresh(false), 90_000);
    return () => {
      window.clearInterval(timer);
      window.clearTimeout(stop);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fastRefresh]);

  const pollServiceStatus = async () => {
    try {
      const status = await serviceStatus();
      setServiceInstalled(status.installed);
      setStartupError(
        status.last_error && status.last_error.message
          ? { message: status.last_error.message }
          : null,
      );
    } catch {
      setServiceInstalled(false);
    }
  };

  useEffect(() => {
    void pollServiceStatus();
    const timer = window.setInterval(() => void pollServiceStatus(), 30_000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // OpenWrt：读取本机 LAN/WAN 网段，供「默认允许网段」的两个快捷勾选项使用。
  // 读不到就隐藏勾选项，输入框仍然可以手填；网段变化不会覆盖正在编辑的文本。
  useEffect(() => {
    if (!props.router) return;
    let alive = true;
    const load = async () => {
      try {
        const status = await routerApi.status();
        if (!alive) return;
        // 优先用运行态（ubus）；接口没起来时退回 uci 里的静态配置。
        setLanSubnet(
          ifaceSubnet(status.lan.ip, status.lan.netmask) ??
            ifaceSubnet(status.lan_config.ipaddr, status.lan_config.netmask),
        );
        setWanSubnet(
          ifaceSubnet(status.wan.ip, status.wan.netmask) ??
            ifaceSubnet(status.wan_config.ipaddr, status.wan_config.netmask),
        );
      } catch {
        /* 管理接口读不到（未登录/旧后端）：保持无可勾选项 */
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 15_000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [props.router]);

  /** 勾选/取消勾选一个快捷网段：只改输入框内容，仍需点「保存」提交。 */
  const togglePushRoute = (cidr: string | null, checked: boolean) => {
    if (!cidr) return;
    setPushRoutesText(toggleSubnet(pushRoutesText, cidr, checked));
    pushRoutesDirtyRef.current = true;
    setPushRoutesDirty(true);
  };

  const save = async () => {
    setSaving(true);
    try {
      const result = await api.updateWireguardPassword(password);
      // 用服务端规范化后的值回填，并清除"未保存"标记。
      setServerPassword(result.password);
      setPassword(result.password);
      passwordDirtyRef.current = false;
      setPasswordDirty(false);
      props.onMessage("ok", t("Access password updated"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setSaving(false);
    }
  };

  /** 保存推送给主动接入方的默认允许网段（`pushRoutes`）。 */
  const savePushRoutes = async () => {
    const routes = pushRoutesText
      .split(/[,\s]+/)
      .map((item) => item.trim())
      .filter((item) => item.length > 0);
    setPushRoutesBusy(true);
    try {
      const result = await api.setWireguardPushRoutes(routes);
      setPushRoutesText((result.routes ?? []).join(", "));
      pushRoutesDirtyRef.current = false;
      setPushRoutesDirty(false);
      if (result.warnings.length > 0) {
        props.onMessage("info", t("Default allowed ranges saved; {warnings}", { warnings: result.warnings.join("；") }));
      } else {
        props.onMessage("ok", t("Default allowed ranges saved"));
      }
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setPushRoutesBusy(false);
    }
  };

  /** 一键安装/重启后台服务（会弹系统的授权对话框）。
   *
   * `force=true` 用于"服务显示运行中、但 IPC 连不上"的僵尸态：普通安装
   * 会因为已在运行直接返回，必须让安装器强制停掉（必要时强杀）再启动。
   */
  const install = async (force = false) => {
    setInstalling(true);
    try {
      await installService(force);
      props.onMessage(
        "ok",
        force
          ? t("Force restarting the backend service; reconnecting in a few seconds…")
          : t("Installing the backend service; reconnecting in a few seconds…"),
      );
      // 立刻开始高频刷新：服务启动 → IPC 连上 → 组网拿到 9 位 ID。
      setFastRefresh(true);
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setInstalling(false);
    }
  };

  /** 启动失败（凭据无效）时：把用户粘贴的 Token 写回配置并重启后台服务。
   *
   * 这条路径**不依赖**守护进程的 IPC 中转——凭据被服务端拒绝的连接没有
   * 注册，中转请求会被 403，登录/绑定都走不通；直接改配置文件再重启是
   * 唯一可用的自救通道。 */
  const applyRecoveryToken = async () => {
    const value = recoveryToken.trim();
    if (!value) return;
    setRecoveryBusy(true);
    try {
      await api.saveUserToken(value);
      props.onTokenBound(value);
      props.onMessage("ok", t("New user token written; restarting the backend service…"));
      setRecoveryToken("");
      setFastRefresh(true);
      // 已安装 → 强制重启；未安装 → 走正常安装（一步到位）。
      await installService(serviceInstalled);
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setRecoveryBusy(false);
    }
  };

  /** 账号 + 口令登录：拿到绑定 token 后写回配置 → 重启守护进程。 */
  const loginWithPassword = async () => {
    if (connected !== true) {
      props.onMessage("error", t("Backend service is not connected; install and start it first"));
      return;
    }
    setBusy(true);
    try {
      const result = await api.loginUser(loginAccount.trim(), loginPassword);
      // 写回配置文件：后台服务与界面共用同一份用户身份。
      await api.saveUserToken(result.token);
      props.onTokenBound(result.token);
      props.onMessage("ok", t("Signed in as {account}; restarting the backend service…", { account: result.account }));
      setFastRefresh(true);
      await api.restartDaemon();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  /** 注册新用户：服务端建号 → 自动绑定 → 写回配置 → 重启。 */
  const register = async () => {
    if (connected !== true) {
      props.onMessage("error", t("Backend service is not connected; install and start it first"));
      return;
    }
    if (!ACCOUNT_PATTERN.test(account.trim())) {
      props.onMessage(
        "error",
        t("Account must be 3-32 letters, digits, underscores or hyphens, with no other special characters"),
      );
      return;
    }
    const reserved = reservedAccountWord(account);
    if (reserved) {
      props.onMessage(
        "error",
        t("The account name cannot contain the reserved word \"{word}\"; please choose another name", { word: reserved }),
      );
      return;
    }
    if (!EMAIL_PATTERN.test(email.trim())) {
      props.onMessage("error", t("Please enter a valid email address (used for password recovery)"));
      return;
    }
    const phoneValue = phone.trim();
    if (phoneValue && !PHONE_PATTERN.test(phoneValue)) {
      props.onMessage("error", t("Invalid phone format (use +country code, digits, spaces or hyphens)"));
      return;
    }
    setBusy(true);
    try {
      const result = await api.registerUser(
        account.trim(),
        accountPassword,
        email.trim(),
        phoneValue,
      );
      await api.saveUserToken(result.token);
      props.onTokenBound(result.token);
      props.onMessage("ok", t("Account {account} registered; restarting the backend service…", { account: result.account }));
      setFastRefresh(true);
      await api.restartDaemon();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  /** 请求 Web Server 发送邮箱验证码（验证码生成/发信/校验都在服务端）。 */
  const sendForgotCode = async () => {
    if (!EMAIL_PATTERN.test(forgotEmail.trim())) {
      props.onMessage("error", t("Please enter a valid email address"));
      return;
    }
    setForgotBusy(true);
    try {
      const result = await api.forgotPassword(forgotEmail.trim());
      if (result.debug_code) {
        // 仅 TAROMESH_SMTP_DRY_RUN 时返回，方便本地/自动化验证。
        setForgotCode(result.debug_code);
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

  /** 提交邮箱验证码 + 新密码。 */
  const resetForgottenPassword = async () => {
    if (!EMAIL_PATTERN.test(forgotEmail.trim())) {
      props.onMessage("error", t("Please enter a valid email address"));
      return;
    }
    if (forgotCode.trim().length !== 6) {
      props.onMessage("error", t("Please enter the 6-digit verification code"));
      return;
    }
    if (forgotPassword.length < 6) {
      props.onMessage("error", t("New password must be at least 6 characters"));
      return;
    }
    setForgotBusy(true);
    try {
      const result = await api.resetPassword(forgotEmail.trim(), forgotCode.trim(), forgotPassword);
      props.onMessage("ok", result.message || t("Password reset; sign in with your new password"));
      setForgotOpen(false);
      setForgotPassword("");
      setForgotCode("");
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setForgotBusy(false);
    }
  };

  // 一键安装面板：服务器版的"绑定用户"卡片也要用它（服务没起来时先装服务）。
  const installPanel = (
    <div>
      <p className="text-sm text-ink-500">
        {serviceInstalled
          ? t("The backend service is installed but the UI cannot connect to it (it may not be running, or the last restart is stuck).") +
            t(" Clicking \"Restart backend service\" force-stops the old process and starts it again; a normal install does nothing when it is \"already running\".")
          : t("The backend service is not installed yet. Click the button below to register it as a system service and start it (a system authorization dialog will appear).")}
      </p>
      <div className="mt-3 flex flex-wrap gap-2">
        {serviceInstalled ? (
          <>
            <button
              className="btn-primary"
              disabled={installing}
              onClick={() => void install(true)}
            >
              {installing ? t("Restarting…") : t("Restart backend service (needs authorization)")}
            </button>
            <button className="btn-ghost" disabled={installing} onClick={() => void install()}>
              {t("Reinstall")}
            </button>
          </>
        ) : (
          <button className="btn-primary" disabled={installing} onClick={() => void install()}>
            {installing ? t("Installing…") : t("Install and start backend service")}
          </button>
        )}
        <button className="btn-ghost" onClick={() => void reload()}>
          {t("Check again")}
        </button>
      </div>
      <p className="mt-3 text-xs text-ink-400">
        {t("You can also run client.exe (Windows) or client (Linux/macOS) from the service directory manually — temporary use only; it stops when the window is closed.")}
      </p>
    </div>
  );

  // 后台服务启动失败（典型：user_token 无效/与绑定用户不匹配）：明确告知
  const startupErrorBanner = startupError ? (
    <div className="mb-3 rounded-xl border border-bad/30 bg-bad-soft px-3 py-2.5 text-sm text-bad">
      <p className="font-medium">{t("Backend service failed to start")}</p>
      <p className="mt-1 break-words">{startupError.message}</p>
      <p className="mt-1 text-xs leading-5">
        {t("Server mode requires a valid bound user (standard mode does not). Go to the \"Account\" page to sign in/bind again, then restart the backend service; if that page reports \"unregistered connection\", the current credentials were rejected by the server. Enter a valid token provided by the service provider into user_token in config.ini and restart the backend service.")}
      </p>
      <div className="mt-2 flex gap-2">
        {props.onGoAccount ? (
          <button className="btn-primary px-2 py-1 text-xs" onClick={props.onGoAccount}>
            {t("Go to bind user")}
          </button>
        ) : null}
        <button
          className="btn-ghost px-2 py-1 text-xs"
          onClick={() => {
            void reload();
            void pollServiceStatus();
          }}
        >
          {t("Check again")}
        </button>
      </div>
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <input
          className="input h-8 w-64 text-xs"
          placeholder={t("Paste a valid token from the provider/account page")}
          value={recoveryToken}
          onChange={(event) => setRecoveryToken(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") void applyRecoveryToken();
          }}
        />
        <button
          className="btn-primary px-2 py-1 text-xs"
          disabled={recoveryBusy || recoveryToken.trim().length === 0}
          onClick={() => void applyRecoveryToken()}
        >
          {recoveryBusy ? t("Processing…") : t("Save and restart service")}
        </button>
      </div>
    </div>
  ) : null;

  // 服务器模式但还没有用户身份：先让用户登录/注册。
  if (props.serverMode && !props.userToken) {
    return (
      <Card
        title={t("Sign In or Register a User")}
        hint={t("Server edition requires a user identity ([Service] mode=server); a successful sign-in/registration writes back the config and restarts the service")}
      >
        {connected === false ? (
          installPanel
        ) : (
          <>
            <p className="mb-3 text-xs text-ink-500">
              {connected === null
                ? t("Connecting to the backend service…")
                : t("Sign in with account + password to bind this node; no need to enter a token manually. Recover a forgotten password via the registered email.")}
            </p>
            <div className="grid gap-4 md:grid-cols-2">
              <div>
                <h3 className="mb-2 text-sm text-ink-800">{t("Sign in with account + password")}</h3>
                <input
                  className="input"
                  value={loginAccount}
                  placeholder={t("Account name")}
                  onChange={(event) => setLoginAccount(event.target.value)}
                />
                <input
                  className="input mt-2"
                  type="password"
                  value={loginPassword}
                  placeholder={t("Password")}
                  onChange={(event) => setLoginPassword(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") void loginWithPassword();
                  }}
                />
                <div className="mt-2 flex flex-wrap gap-2">
                  <button
                    className="btn-primary"
                    disabled={
                      busy ||
                      connected !== true ||
                      loginAccount.trim().length === 0 ||
                      loginPassword.length === 0
                    }
                    onClick={() => void loginWithPassword()}
                  >
                    {busy ? t("Signing in…") : t("Sign in and restart")}
                  </button>
                  <button
                    className="btn-ghost"
                    disabled={forgotBusy}
                    onClick={() => {
                      setForgotEmail("");
                      setForgotCode("");
                      setForgotPassword("");
                      setForgotOpen((open) => !open);
                    }}
                  >
                    {t("Forgot password")}
                  </button>
                </div>
              </div>
              <div>
                <h3 className="mb-2 text-sm text-ink-800">{t("Register a New User")}</h3>
                <input
                  className="input"
                  value={account}
                  placeholder={t("Account name")}
                  onChange={(event) => setAccount(event.target.value)}
                />
                <input
                  className="input mt-2"
                  type="password"
                  value={accountPassword}
                  placeholder={t("Login password (at least 6 characters)")}
                  onChange={(event) => setAccountPassword(event.target.value)}
                />
                <input
                  className="input mt-2"
                  type="email"
                  value={email}
                  placeholder={t("Email (required, used for password recovery)")}
                  onChange={(event) => setEmail(event.target.value)}
                />
                <input
                  className="input mt-2"
                  type="tel"
                  value={phone}
                  placeholder={t("Phone (optional)")}
                  onChange={(event) => setPhone(event.target.value)}
                />
                <button
                  className="btn-primary mt-2"
                  disabled={
                    busy ||
                    connected !== true ||
                    !ACCOUNT_PATTERN.test(account.trim()) ||
                    accountPassword.length < 6 ||
                    !EMAIL_PATTERN.test(email.trim()) ||
                    (phone.trim().length > 0 && !PHONE_PATTERN.test(phone.trim()))
                  }
                  onClick={() => void register()}
                >
                  {busy ? t("Registering…") : t("Register and restart")}
                </button>
              </div>
            </div>

            {forgotOpen ? (
              <div className="mt-4 rounded-xl border border-indigo-500/30 bg-indigo-950/20 p-3">
                <h3 className="text-sm text-ink-800">{t("Recover password via email")}</h3>
                <p className="mt-1 text-xs text-ink-400">
                  {t("The verification code is generated by the Web Server and sent to the registered email; valid for 10 minutes. To prevent abuse, the same email can only be sent once per 60 seconds.")}
                </p>
                <div className="mt-2 flex flex-wrap items-end gap-2">
                  <label className="field w-64">
                    <span>{t("Registered email")}</span>
                    <input
                      className="input"
                      type="email"
                      value={forgotEmail}
                      placeholder="name@example.com"
                      onChange={(event) => setForgotEmail(event.target.value)}
                    />
                  </label>
                  <button
                    className="btn-ghost"
                    disabled={forgotBusy || !EMAIL_PATTERN.test(forgotEmail.trim())}
                    onClick={() => void sendForgotCode()}
                  >
                    {forgotBusy ? t("Sending…") : t("Send code")}
                  </button>
                  <label className="field w-36">
                    <span>{t("Verification code")}</span>
                    <input
                      className="input font-mono"
                      value={forgotCode}
                      maxLength={6}
                      placeholder={t("6-digit code")}
                      onChange={(event) => setForgotCode(event.target.value.replace(/\D/g, ""))}
                    />
                  </label>
                  <label className="field w-52">
                    <span>{t("New password")}</span>
                    <input
                      className="input"
                      type="password"
                      value={forgotPassword}
                      placeholder={t("At least 6 characters")}
                      onChange={(event) => setForgotPassword(event.target.value)}
                    />
                  </label>
                  <button
                    className="btn-primary"
                    disabled={forgotBusy}
                    onClick={() => void resetForgottenPassword()}
                  >
                    {forgotBusy ? t("Submitting…") : t("Reset password")}
                  </button>
                  <button className="btn-ghost" disabled={forgotBusy} onClick={() => setForgotOpen(false)}>
                    {t("Collapse")}
                  </button>
                </div>
              </div>
            ) : null}

            <p className="mt-3 text-xs text-ink-400">
              {t("Registration requires a valid email; the verification code is generated, sent and verified entirely by the Web Server. A successful registration/sign-in writes back config.ini and restarts the backend service so it comes online again as a Server.")}
            </p>
          </>
        )}
      </Card>
    );
  }

  // 刚启动、还没探明连接状态：别急着报"未运行"。
  if (connected === null) {
    return (
      <Card title={t("Connecting to the backend service…")} hint={t("On first launch, the local daemon is probed first")}>
        <div className="flex items-center gap-2">
          <span className="h-2 w-2 animate-pulse rounded-full bg-brand-500" />
          <span className="text-sm text-ink-500">{t("Detecting the backend service (daemon)…")}</span>
        </div>
        <button className="btn-ghost mt-3" onClick={() => void reload()}>
          {t("Retry now")}
        </button>
      </Card>
    );
  }

  // 守护进程没连上：先说清楚"服务没跑"，并给一键安装。
  if (connected === false) {
    return (
      <Card title={t("Backend Service Not Running")} hint={t("The daemon (backend service) is not connected; mesh and publishing are unavailable")}>
        {startupErrorBanner}
        {installPanel}
      </Card>
    );
  }

  // 连上了但没有组网服务：分"正在创建"和"没开启"两种情况。
  if (!service) {
    const starting = wireguard?.running === true;
    return (
      <Card
        title={t("Mesh Entry")}
        hint={
          startupError
            ? t("The backend service has not finished starting; follow the prompts below")
            : starting
              ? t("Mesh service is being created; requesting the 9-digit ID")
              : t("The daemon has not enabled the mesh service (_wireguard)")
        }
      >
        {startupErrorBanner}
        {startupError ? (
          <p className="text-sm text-ink-500">
            {t("After resolving the issue above, the backend service will re-register; this page refreshes every 3 seconds automatically, no need to reopen it.")}
            {starting ? t(" (The tunnel has started; waiting for server confirmation.)") : ""}
          </p>
        ) : starting ? (
          <p className="text-sm text-ink-500">
            {t("The tunnel has started and is requesting a 9-digit mesh ID from the server. This page refreshes every 3 seconds and shows it as soon as it arrives; no need to switch tabs or reload the window.")}
          </p>
        ) : (
          <p className="text-sm text-ink-500">
            {t("The daemon is connected but there is no mesh service. In config.ini, set ")}
            <code className="mx-1 rounded-xl bg-white px-1.5 py-0.5 text-xs">
              [WireGuard] enabled=1
            </code>
            {t(" (enabled by default), then restart the backend service.")}
          </p>
        )}
        {wireguard && !wireguard.running ? (
          <p className="mt-2 text-xs text-warn">
            {t("Mesh status: {status}", { status: wireguard.error ?? t("Not running") })}
            {wireguard.backend ? t(" (backend {backend})", { backend: wireguard.backend }) : ""}
          </p>
        ) : null}
      </Card>
    );
  }

  // 服务在、但还没拿到服务端签发的 9 位全局 ID（TUN 起不来时是占位
  if (!service.is_published) {
    return (
      <Card
        title={t("Mesh Entry")}
        hint={wireguard?.running ? t("Mesh service is created; waiting for the server to issue the 9-digit ID") : t("Mesh service is created, but the tunnel is not ready yet")}
      >
        {wireguard?.running ? (
          <p className="text-sm text-ink-500">
            {t("The tunnel is connected to the server and the 9-digit mesh ID is being issued (usually a few seconds). This page refreshes automatically and shows it as soon as it arrives.")}
          </p>
        ) : (
          <>
            <p className="text-sm text-ink-500">
              {t("The daemon has created the mesh service, but the tunnel did not start — usually because the TUN device cannot be created (missing administrator privileges, or wintun.dll missing from the service directory). The 9-digit ID appears automatically once fixed; no need to restart the UI.")}
            </p>
            {wireguard?.error ? (
              <p className="mt-2 text-xs text-warn">{t("Mesh status: {status}", { status: wireguard.error })}</p>
            ) : null}
            <p className="mt-3 text-xs text-ink-400">
              {t("Running as a service (Windows LocalSystem / Linux systemd) usually has permission to create the adapter; see service/service-daemon.log for details.")}
            </p>
          </>
        )}
      </Card>
    );
  }

  const virtualIp = wireguard?.running
    ? (wireguard.virtual_ip ?? "").split("/")[0]
    : "";
  const shortId = service.id.padStart(9, "0").slice(-9);

  return (
    <div className="space-y-4">
      {startupErrorBanner}
      <Card
        title={t("This Device")}
        hint={t("Give the 9-digit mesh ID and access password to the other party so they can connect to this machine")}
      >
        <div className="grid gap-6 lg:grid-cols-2">
          <div className="min-w-0">
            <p className="text-xs font-medium uppercase tracking-widest text-ink-400">
              {t("Mesh ID")}
            </p>
            <div className="mt-2 flex flex-wrap items-center gap-3">
              <span className="select-all whitespace-nowrap font-mono text-2xl font-semibold tracking-normal text-brand-600 sm:text-3xl lg:text-4xl">
                {formatNineDigitId(shortId)}
              </span>
              <button
                className="btn-ghost"
                onClick={() => {
                  void navigator.clipboard?.writeText(shortId);
                  props.onMessage("ok", t("Mesh ID copied"));
                }}
              >
                {t("Copy ID")}
              </button>
            </div>
            <p className="mt-2 text-xs text-ink-400">{t("9 digits · unique and fixed for this machine")}</p>
          </div>

          <div className="min-w-0">
            <p className="text-xs font-medium uppercase tracking-widest text-ink-400">
              {t("Access password")}
            </p>
            <div className="mt-2 flex flex-wrap items-center gap-2">
              <input
                className="input font-mono text-xl tracking-[0.18em] sm:text-2xl lg:max-w-[16rem]"
                value={password}
                maxLength={32}
                onChange={(event) => {
                  const value = event.target.value;
                  setPassword(value);
                  const dirty = value !== serverPassword;
                  passwordDirtyRef.current = dirty;
                  setPasswordDirty(dirty);
                }}
                placeholder={t("Access password")}
              />
              <button className="btn-primary" onClick={() => void save()} disabled={saving}>
                {saving ? t("Saving…") : t("Save")}
              </button>
              {passwordDirty ? (
                <button
                  className="btn-ghost"
                  disabled={saving}
                  onClick={() => {
                    setPassword(serverPassword);
                    passwordDirtyRef.current = false;
                    setPasswordDirty(false);
                  }}
                >
                  {t("Undo")}
                </button>
              ) : null}
            </div>
            <p className="mt-2 text-xs text-ink-400">
              {passwordDirty
                ? t("Unsaved changes: background polling will not overwrite the field while editing; click \"Save\" to submit.")
                : t("Default is an 8-character random password; changes take effect immediately and the peer uses the new password on the next connection.")}
            </p>
          </div>
        </div>

        <div className="mt-5 rounded-xl border border-line bg-muted0 px-3 py-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-xs font-medium uppercase tracking-widest text-ink-400">
              {t("Default allowed ranges (pushRoutes)")}
            </span>
            <div className="flex items-center gap-2">
              {pushRoutesDirty ? (
                <button
                  className="btn-ghost px-2 py-1 text-xs"
                  disabled={pushRoutesBusy}
                  onClick={() => {
                    pushRoutesDirtyRef.current = false;
                    setPushRoutesDirty(false);
                    setPushRoutesText((service?.push_routes ?? []).join(", "));
                  }}
                >
                  {t("Undo")}
                </button>
              ) : null}
              <button
                className="btn-primary px-2 py-1 text-xs"
                disabled={pushRoutesBusy}
                onClick={() => void savePushRoutes()}
              >
                {pushRoutesBusy ? t("Saving…") : t("Save")}
              </button>
            </div>
          </div>
          <input
            className="input mt-2 font-mono"
            value={pushRoutesText}
            placeholder={t("198.18.10.0/24, 198.18.11.0/24 (empty = push no defaults)")}
            onChange={(event) => {
              setPushRoutesText(event.target.value);
              pushRoutesDirtyRef.current = true;
              setPushRoutesDirty(true);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter") void savePushRoutes();
            }}
          />
          {props.router && (lanSubnet || wanSubnet) ? (
            <div className="mt-2 flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-ink-700">
              <span className="text-ink-400">{t("Add this router's own network:")}</span>
              {lanSubnet ? (
                <label className="flex cursor-pointer items-center gap-1.5">
                  <input
                    type="checkbox"
                    checked={hasSubnet(pushRoutesText, lanSubnet)}
                    onChange={(event) => togglePushRoute(lanSubnet, event.target.checked)}
                  />
                  <span>{t("LAN subnet")}</span>
                  <code className="font-mono text-ink-400">{lanSubnet}</code>
                </label>
              ) : null}
              {wanSubnet ? (
                <label className="flex cursor-pointer items-center gap-1.5">
                  <input
                    type="checkbox"
                    checked={hasSubnet(pushRoutesText, wanSubnet)}
                    onChange={(event) => togglePushRoute(wanSubnet, event.target.checked)}
                  />
                  <span>{t("WAN subnet")}</span>
                  <code className="font-mono text-ink-400">{wanSubnet}</code>
                </label>
              ) : null}
            </div>
          ) : null}
          <p className="mt-1 text-xs leading-5 text-ink-400">
            {t("Nodes that actively connect to this machine automatically apply these allowed ranges as defaults on first connection; the peer can still change them freely in its own mesh entry. Saving validates CIDR; overlaps with existing peers or directly connected virtual IPs are flagged (but do not block saving).")}
          </p>
        </div>

        <div className="mt-5 flex flex-wrap items-center gap-x-4 gap-y-1 rounded-xl border border-line bg-muted0 px-3 py-2 font-mono text-xs text-ink-500">
          <span title={t("Local Peer ID")}>{peerId || "—"}</span>
          <span className="text-ink-400">·</span>
          <span title={t("External IP")}>{publicIp || t("Fetching external IP…")}</span>
          <span className="text-ink-400">·</span>
          <span title={t("Virtual IP")}>{virtualIp || t("Virtual IP not ready")}</span>
          <span className="text-ink-400">·</span>
          {wireguard?.iface ? (
            <>
              <span title={t("System TUN interface (allocated by the kernel on macOS)")}>{wireguard.iface}</span>
              <span className="text-ink-400">·</span>
            </>
          ) : null}
          <span title={t("Bound user")}>{boundAccount || t("No user bound")}</span>
        </div>
        {wireguard && !wireguard.running && wireguard.error ? (
          <p className="mt-2 rounded-xl border border-amber-500/20 bg-amber-950/20 px-3 py-2 text-xs leading-5 text-warn">
            {t("Mesh tunnel not ready: {error}", { error: wireguard.error })}
          </p>
        ) : null}
      </Card>
    </div>
  );
}
