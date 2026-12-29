import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  api,
  appConfig,
  applyBrandingLogo,
  authApi,
  capabilities,
  installService,
  isConnected,
  onIpcEvent,
  serviceStatus,
  showTray,
  startServiceViaTray,
  type Capabilities,
} from "./api";
import { confirmDialog, invokeTauri, isTauri, openExternalUrl } from "./platform";
import { t } from "./i18n";
import About, { APP_VERSION } from "./components/About";
import Account from "./components/Account";
import Audit from "./components/Audit";
import Blacklist from "./components/Blacklist";
import Login from "./components/Login";
import Mesh from "./components/Mesh";
import Publish from "./components/Publish";
import RemoteDesktopDashboard from "./components/RemoteDesktopDashboard";
import RouterPage from "./components/Router";
import Settings from "./components/Settings";
import TrafficControl from "./components/TrafficControl";
import { Icon } from "./components/icons";
import { visibleNav, type Tab } from "./nav";
import { PageHeader, ToastStack, formatBytes, useToasts } from "./components/ui";
import {
  SERVER_PROBE_INTERVAL_MS,
  RECONNECT_COUNTDOWN_SECONDS,
  connectionNoticeAfterProbe,
  tickReconnectCountdown,
} from "./connection.ts";
import {
  checkBrowserUpdate,
  checkDeviceUpdate,
  normalizeUpdateCheck,
  resolveUpdateBaseUrl,
  resolveWebsiteUrl,
  type UpdateCheck,
} from "./update.ts";
import type {
  AppConfig,
  Branding,
  IpcEvent,
  MembershipInfo,
  ServiceStatus,
} from "./types";

/** 连接异常提示的类型：守护进程没起来，还是控制面（Signal/Web Server）不可达。 */
type ConnNoticeKind = "daemon" | "server";

/**
 * 这些错误属于「网络/控制面异常」，不弹一次性 toast，而是进入顶部红色
 * 提示条：显示恢复建议 + 倒计时，并定时调用 `probe_server` 探测。
 */
const CONN_ERROR_RE =
  /等待中转应答超时|中转应答通道|信令出站通道已关闭|未注册的连接|连接服务器失败|后台服务未连接|守护进程正在启动|连接守护进程失败|Timed out waiting for the relay response|relay response channel|signaling outbound channel is closed|not registered|Failed to connect to the server|not connected|daemon is starting|Failed to connect to the daemon|registration was rejected/;
const DAEMON_ERROR_RE =
  /后台服务未连接|守护进程正在启动|连接守护进程失败|not connected|daemon is starting|Failed to connect to the daemon|IPC/;

/** token 存本地：刷新页面不用重新登录。 */
const TOKEN_KEY = "taromesh.token";
/** 每页条数：配置给默认值，用户可在设置里临时改（存本地）。 */
const PAGE_SIZE_KEY = "taromesh.pageSize";

/**
 * 顶层闸门：OpenWrt Web 版先过登录验证，通过后才渲染管理界面；
 * 其它平台（Tauri 桌面/移动）恒为放行。
 */
export default function App() {
  const [gate, setGate] = useState<"checking" | "locked" | "open">(
    isTauri() ? "open" : "checking",
  );
  const [authEnabled, setAuthEnabled] = useState(false);
  const [authUser, setAuthUser] = useState("");

  const refresh = useCallback(async () => {
    if (isTauri()) {
      setGate("open");
      return;
    }
    try {
      const status = await authApi.status();
      setAuthEnabled(status.enabled);
      setAuthUser(status.username);
      setGate(status.enabled && !status.authenticated ? "locked" : "open");
    } catch {
      // 后台不可达：交给主界面自己的「未连接」提示，不卡在登录页。
      setGate("open");
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // 用户可能刚从托盘菜单「退出」（服务停止、图标隐藏）；打开 GUI 时
  useEffect(() => {
    void showTray();
  }, []);

  if (gate === "checking") {
    return (
      <div className="flex min-h-screen items-center justify-center bg-ink-50 text-sm text-ink-500">
        {t("Checking sign-in status…")}
      </div>
    );
  }
  if (gate === "locked") {
    return <Login onAuthenticated={() => void refresh()} />;
  }
  return (
    <Main
      authEnabled={authEnabled}
      authUser={authUser}
      onLogout={() => {
        void authApi.logout().then(() => refresh());
      }}
    />
  );
}

function Main(props: { authEnabled: boolean; authUser: string; onLogout: () => void }) {
  const [tab, setTab] = useState<Tab>("mesh");
  const [connected, setConnected] = useState(false);
  const [speed, setSpeed] = useState({ up: 0, down: 0 });
  const [speedFeedback, setSpeedFeedback] = useState(true);
  const [token, setToken] = useState<string>(() => localStorage.getItem(TOKEN_KEY) ?? "");
  const [account, setAccount] = useState<string | null>(null);
  const [pageSize, setPageSize] = useState<number>(() => {
    const stored = Number(localStorage.getItem(PAGE_SIZE_KEY));
    return Number.isFinite(stored) && stored >= 5 ? stored : 10;
  });
  const pageSizeTouched = useRef(localStorage.getItem(PAGE_SIZE_KEY) !== null);
  const [config, setConfig] = useState<AppConfig | null>(null);
  // 设置页切换界面语言后强制重渲染（`t()` 在渲染期读取当前语言）。
  const [, setLangTick] = useState(0);
  useEffect(() => {
    const onChange = () => setLangTick((value) => value + 1);
    window.addEventListener("taromesh-lang", onChange);
    return () => window.removeEventListener("taromesh-lang", onChange);
  }, []);
  // Web 版后端能力位：在独立 client-web 构建里 router=false，隐藏路由入口。
  const [caps, setCaps] = useState<Capabilities | null>(null);
  useEffect(() => {
    if (isTauri()) return;
    let cancelled = false;
    void capabilities()
      .then((value) => {
        if (!cancelled) setCaps(value);
      })
      .catch(() => {
        /* 旧后端没有该接口：保持最小能力（不显示路由功能） */
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const navItems = useMemo(
    () => visibleNav(caps, config),
    [
      caps,
      config?.wireguard.enabled,
      config?.rdp.enabled,
      config?.publish.enabled,
      config?.traffic?.enabled,
      config?.mode,
    ],
  );
  // 配置里的功能开关变化后，当前 tab 可能被隐藏：自动切到第一个可见入口。
  useEffect(() => {
    if (navItems.length > 0 && !navItems.some((item) => item.key === tab)) {
      setTab(navItems[0].key);
    }
  }, [navItems, tab]);
  const serverMode = config?.mode === "server";
  // macOS 内嵌网络扩展（App Extension）构建：守护进程由 NE 拉起，不再安装 launchd 服务。
  const neMode = config?.ne_mode ?? false;
  // 品牌信息（About / 动态图标）：默认由守护进程给出内置值，绑定用户后
  const [branding, setBranding] = useState<Branding | null>(null);
  // 会员信息：VIP 徽标/倒计时、Free/游客引导。独立部署（二级控制面）
  const [membership, setMembership] = useState<MembershipInfo | null>(null);
  const standalone = (config?.control_server_url ?? "").trim().length > 0;
  const appliedLogoRef = useRef<string | null>(null);
  const brandName = branding?.name?.trim() || "TaroMesh";
  const brandTagline = branding?.text?.trim() || t("Secure Mesh · Remote Desktop");
  const brandLogo = branding?.logo_base64
    ? `data:image/png;base64,${branding.logo_base64}`
    : "";
  const websiteUrl = resolveWebsiteUrl(config?.website_url);
  const openWebsite = useCallback(() => {
    void openExternalUrl(websiteUrl).catch(() => {
      /* 浏览器/系统打不开时忽略，不影响主界面 */
    });
  }, [websiteUrl]);
  const { toasts, push } = useToasts();
  const askedRef = useRef(false);
  // 连接异常提示条：同一类错误只保留一条提示，不随每次轮询刷屏。
  const [connNotice, setConnNotice] = useState<ConnNoticeKind | null>(null);
  const [retryIn, setRetryIn] = useState(5);
  const probingRef = useRef(false);

  const message = useCallback(
    (kind: "ok" | "error" | "info", text: string) => {
      if (kind === "error" && CONN_ERROR_RE.test(text)) {
        // 网络类错误走顶部提示条，不弹 toast；重复出现只刷新倒计时。
        setConnNotice(DAEMON_ERROR_RE.test(text) ? "daemon" : "server");
        setRetryIn(5);
        return;
      }
      push(kind, text);
    },
    [push],
  );

  /** 立即探测控制面连通性；成功则清除提示条，失败则重新开始倒计时。 */
  const probeNow = useCallback(async () => {
    if (probingRef.current) return;
    probingRef.current = true;
    try {
      await api.probeServer();
      setConnNotice(null);
      setRetryIn(5);
    } catch {
      setRetryIn(5);
    } finally {
      probingRef.current = false;
    }
  }, []);

  // 倒计时：提示条存在期间每秒递减，到 0 时自动探测一次。
  useEffect(() => {
    if (!connNotice) return;
    const timer = window.setInterval(() => {
      setRetryIn((current) => tickReconnectCountdown(current));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [connNotice]);

  useEffect(() => {
    if (!connNotice || retryIn > 0) return;
    void probeNow();
  }, [connNotice, retryIn, probeNow]);

  // 在线心跳：守护进程/界面本身正常时，也必须主动发现控制面断网。
  // 断网期间不显示任何提示是历史 bug：此前只有用户操作报错才进入
  // connNotice；静默断网 10 分钟界面仍显示正常。这里每 10 秒探测一次，
  // 失败即进入与启动失败相同的自动重连倒计时（connNotice 存在时由上面的
  // 倒计时逻辑每 5 秒重试，避免重复探测）。
  useEffect(() => {
    if (!connected || !config || connNotice) return;
    let alive = true;
    const probe = async () => {
      try {
        await api.probeServer();
      } catch {
        if (alive) {
          setConnNotice(connectionNoticeAfterProbe(false));
          setRetryIn(RECONNECT_COUNTDOWN_SECONDS);
        }
      }
    };
    const timer = window.setInterval(() => void probe(), SERVER_PROBE_INTERVAL_MS);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [connected, config, connNotice]);

  // 连接状态轮询：守护进程可能后启动、也可能重启。
  useEffect(() => {
    let alive = true;
    const check = async () => {
      try {
        const state = await isConnected();
        if (alive) setConnected(state);
      } catch {
        if (alive) setConnected(false);
      }
    };
    void check();
    const timer = window.setInterval(() => void check(), 2000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, []);

  // 守护进程推来的异步事件。
  useEffect(() => {
    const unlisten = onIpcEvent((event: IpcEvent) => {
      if (event.event === "speed") {
        setSpeed({ up: event.bytes_up_per_sec, down: event.bytes_down_per_sec });
      }
    });
    return () => {
      void unlisten.then((off) => off());
    };
  }, []);

  // 速度反馈开关与后台保持一致（守护进程重启后自动补同步）。
  useEffect(() => {
    if (!connected) return;
    const sync = () => {
      void api.setSpeedFeedback(speedFeedback).catch((error) => {
        message("error", t("Failed to sync speed feedback: {error}", { error: String(error) }));
      });
    };
    sync();
    const timer = window.setInterval(sync, 15000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected, speedFeedback]);

  // 读配置文件：模式、node_id、信令地址、用户 Token 都在里面。
  useEffect(() => {
    void (async () => {
      try {
        const loaded = await appConfig();
        setConfig(loaded);
        if (loaded.user_token) {
          setToken(loaded.user_token);
          localStorage.setItem(TOKEN_KEY, loaded.user_token);
        }
        if (!pageSizeTouched.current && loaded.page_size) {
          setPageSize(Math.max(5, Math.min(200, loaded.page_size)));
        }
      } catch (error) {
        message("error", t("Failed to load configuration: {error}", { error: String(error) }));
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 启动后自动检查更新：发现强制更新（min_version > 当前版本）时，
  // 桌面端自动在后台下载并应用；OpenWrt 交给设备上的 taromesh-update。
  const autoUpdateCheckedRef = useRef(false);
  useEffect(() => {
    if (autoUpdateCheckedRef.current) return;
    if (!config) return;
    if (!isTauri() && caps === null) return;
    autoUpdateCheckedRef.current = true;
    const timer = window.setTimeout(() => {
      void (async () => {
        let started = false;
        try {
          let check: UpdateCheck | null;
          if (isTauri()) {
            const raw = await invokeTauri<string>("update_check");
            check = normalizeUpdateCheck(JSON.parse(raw), APP_VERSION);
          } else {
            check = caps?.router
              ? await checkDeviceUpdate(APP_VERSION)
              : await checkBrowserUpdate(
                  resolveUpdateBaseUrl(config.auto_update_url),
                  APP_VERSION,
                );
          }
          if (!check?.update_available) return;
          const version = check.latest_version ?? "";
          if (!check.mandatory) {
            message(
              "info",
              t("New version v{version} available; update from About → Software Update", { version }),
            );
            return;
          }
          if (isTauri()) {
            started = true;
            message(
              "info",
              t("Mandatory update found; updating automatically to v{version}…", { version }),
            );
            await invokeTauri<string>("update_apply");
            message("ok", t("Restarting to finish the update, please wait…"));
          } else if (caps?.router) {
            started = true;
            message(
              "info",
              t("Mandatory update found; starting the background update to v{version}…", { version }),
            );
            const response = await fetch("/api/update/apply", { method: "POST" });
            if (!response.ok) {
              throw new Error(
                t("Update check returned HTTP {code}", { code: response.status }),
              );
            }
            message(
              "ok",
              t("Background update started; the device will restart the service automatically."),
            );
          }
        } catch (error) {
          // 检查失败静默（离线/未部署更新站点很常见）；已开始的强制更新失败必须可见。
          if (started) {
            message("error", t("Failed to update: {error}", { error: String(error) }));
          }
        }
      })();
    }, 3000);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [config, caps]);

  // 后台服务状态（系统服务那一侧）。
  const [service, setService] = useState<ServiceStatus | null>(null);
  useEffect(() => {
    const poll = async () => {
      try {
        setService(await serviceStatus());
      } catch {
        setService(null);
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 10000);
    return () => window.clearInterval(timer);
  }, []);

  // 品牌信息：守护进程在**信令注册/绑定完成后**才异步拉取定制品牌，而
  useEffect(() => {
    if (!connected) return;
    let alive = true;
    const same = (a: Branding | null, b: Branding) =>
      a != null &&
      a.name === b.name &&
      a.text === b.text &&
      a.email === b.email &&
      a.phone === b.phone &&
      a.logo_base64 === b.logo_base64;
    const load = async () => {
      try {
        const result = await api.branding();
        if (!alive) return;
        setBranding((previous) => (same(previous, result.branding) ? previous : result.branding));
      } catch {
        /* 守护进程正在启动 / 旧版本：保留当前品牌信息 */
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 5000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [connected]);

  // 打开「关于」页时立即再读一次，避免最多 5 秒的等待。
  useEffect(() => {
    if (!connected || tab !== "about") return;
    let alive = true;
    void api
      .branding()
      .then((result) => {
        if (alive) setBranding(result.branding);
      })
      .catch(() => {
        /* 同上 */
      });
    return () => {
      alive = false;
    };
  }, [connected, tab]);

  // 品牌 logo 一旦变化就应用到窗口/任务栏图标——不只 About 页生效。
  useEffect(() => {
    if (!branding) return;
    const logo = branding.logo_base64 ?? "";
    if (appliedLogoRef.current === logo) return;
    appliedLogoRef.current = logo;
    void applyBrandingLogo(logo).catch(() => {
      appliedLogoRef.current = null;
    });
  }, [branding]);

  // 读回当前身份（账号/角色/VIP 倒计时）。改用 60 秒低频刷新：
  useEffect(() => {
    let alive = true;
    const load = async () => {
      try {
        const result = await api.currentUser();
        if (alive) {
          setAccount(result.account ?? null);
          setMembership(result);
        }
      } catch {
        /* 守护进程没起来：忽略 */
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 60_000);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [connected]);

  // 连不上守护进程 → 提示安装/重启系统服务（只问一次）。
  useEffect(() => {
    const timer = window.setTimeout(() => {
      void (async () => {
        // 配置还没读回来时不要弹“安装服务”：NE 构建要靠 config.ne_mode
        if (!config) return;
        if (askedRef.current) return;
        try {
          if (await isConnected()) return;
        } catch {
          /* 后端还没就绪：继续 */
        }
        askedRef.current = true;
        if (neMode) {
          // NE 构建不安装系统服务：给一次提示后静默等待隧道就绪。
          message(
            "info",
            t("The Network Extension is starting… The first launch may take a few seconds to complete the handshake."),
          );
          return;
        }
        let status: ServiceStatus | null = null;
        try {
          status = await serviceStatus();
        } catch {
          /* 安装器缺失等：照样问 */
        }
        // 服务已安装（典型场景：用户从托盘「退出」把服务停了，托盘仍在后台）：
        if (status?.installed) {
          // 服务仍在运行、只是守护进程启动稍慢时，先给它一点时间，
          if (status.running) {
            for (let i = 0; i < 4; i++) {
              await new Promise((resolve) => window.setTimeout(resolve, 2000));
              try {
                if (await isConnected()) return;
              } catch {
                /* 继续等 */
              }
            }
          }
          if (await startServiceViaTray()) {
            // 托盘已把启动指令接走：后台服务正在起来，GUI 的 IPC 客户端会
            for (let i = 0; i < 20; i++) {
              await new Promise((resolve) => window.setTimeout(resolve, 1000));
              try {
                if (await isConnected()) return;
              } catch {
                /* 守护进程可能还在启动 */
              }
            }
            return;
          }
          // 托盘不在或启动失败：刷新一次状态，下面的授权提示按最新状态措辞。
          try {
            status = await serviceStatus();
          } catch {
            /* 保持原结果 */
          }
        }
        const stalled = status?.running ?? false;
        let ok = false;
        try {
          ok = await confirmDialog(
            stalled
              ? t("The backend service is running, but the UI cannot connect to it (the last restart may be stuck).\n" +
                  "Force restart the backend service? (A system authorization dialog will appear)")
              : serverMode
                ? t("No backend service detected. Register it as a system service and start it now?\n" +
                    "(Server mode starts per config.ini mode=server; if no user is bound yet, " +
                    "it will come online as a regular node first and restart as Server after registration)")
                : t("No backend service detected. Register it as a system service and start it now?\n" +
                    "(Windows service / systemd / launchd; the portable package needs no install)"),
          );
        } catch (error) {
          message("error", t("Unable to show the authorization dialog: {error}", { error: String(error) }));
          return;
        }
        if (!ok) return;
        try {
          await installService(stalled);
          message(
            "ok",
            stalled
              ? t("Force restarting the backend service; reconnecting in a few seconds…")
              : t("Installing the backend service; reconnecting in a few seconds…"),
          );
        } catch (error) {
          message("error", String(error));
        }
      })();
    }, 4000);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected, config, serverMode, neMode]);

  const toggleSpeed = async (enabled: boolean) => {
    setSpeedFeedback(enabled);
    try {
      await api.setSpeedFeedback(enabled);
    } catch (error) {
      message("error", String(error));
      setSpeedFeedback(!enabled);
    }
  };

  const changeToken = (value: string) => {
    setToken(value);
    if (value) localStorage.setItem(TOKEN_KEY, value);
    else localStorage.removeItem(TOKEN_KEY);
  };

  const active = useMemo(
    () => navItems.find((item) => item.key === tab) ?? navItems[0],
    [navItems, tab],
  );
  const daemon = connected ? t("Connected") : t("Disconnected");
  const serviceLabel = neMode
    ? connected
      ? t("Network Extension connected")
      : t("Network Extension starting")
    : service
      ? service.running
        ? t("Service running")
        : service.installed
          ? t("Service stopped")
          : t("Service not installed")
      : t("Service unknown");

  const statusPills = (
    <div className="flex flex-wrap items-center gap-2">
      <span
        className={`tag ${
          connected ? "bg-ok-soft text-ok" : "bg-bad-soft text-bad"
        }`}
      >
        <span className={`h-1.5 w-1.5 rounded-full ${connected ? "bg-ok" : "bg-bad"}`} />
        {t("Daemon {status}", { status: daemon })}
      </span>
      <span
        className={`tag ${
          (neMode ? connected : service?.running)
            ? "bg-brand-50 text-brand-700"
            : "bg-warn-soft text-warn"
        }`}
      >
        {serviceLabel}
      </span>
      <span className="hidden items-center gap-2 rounded-full border border-line bg-white px-3 py-1 font-mono text-[11px] text-ink-500 sm:flex">
        <span className="text-ok">↑ {formatBytes(speed.up)}</span>
        <span className="text-brand-600">↓ {formatBytes(speed.down)}</span>
      </span>
    </div>
  );

  const sidebar = (
    <aside className="fixed inset-y-0 left-0 z-30 hidden w-60 flex-col border-r border-line bg-white/90 px-4 py-5 backdrop-blur lg:flex">
      <button
        className="flex items-center gap-3 px-2 text-left transition hover:opacity-90"
        onClick={openWebsite}
        title={`${t("Open website")}: ${websiteUrl}`}
        aria-label={t("Open website")}
      >
        {brandLogo ? (
          <img
            src={brandLogo}
            alt={brandName}
            className="h-10 w-10 rounded-2xl border border-line bg-white object-contain p-0.5 shadow-card"
          />
        ) : (
          <span className="flex h-10 w-10 items-center justify-center rounded-2xl bg-brand-600 text-lg font-bold text-white shadow-card">
            {brandName.slice(0, 1).toUpperCase()}
          </span>
        )}
        <span className="text-left">
          <span className="block text-base font-semibold tracking-tight text-ink-900">
            {brandName}
          </span>
          <span className="block text-[11px] text-ink-400">{brandTagline}</span>
          {standalone ? (
            <span className="mt-1 inline-flex rounded-full bg-amber-100 px-2 py-0.5 text-[10px] font-medium text-amber-800">
              {t("Standalone deployment · server-local peers only")}
            </span>
          ) : null}
        </span>
      </button>

      <nav className="mt-7 flex flex-1 flex-col gap-1 overflow-y-auto">
        {navItems.map((item) => (
          <button
            key={item.key}
            className={`nav-item ${tab === item.key ? "nav-item-active" : ""}`}
            onClick={() => setTab(item.key)}
          >
            <Icon name={item.icon} size={19} />
            <span>{t(item.label)}</span>
            {tab === item.key ? (
              <span className="ml-auto h-1.5 w-1.5 rounded-full bg-brand-500" />
            ) : null}
          </button>
        ))}
      </nav>

      <div className="mt-4 rounded-2xl border border-line bg-muted p-3.5">
        <div className="flex items-center justify-between text-xs">
          <span className="font-medium text-ink-700">{t("Local status")}</span>
          <span className={`h-2 w-2 rounded-full ${connected ? "bg-ok" : "bg-bad"}`} />
        </div>
        <p className="mt-1 text-[11px] leading-4 text-ink-400">
          {connected
            ? t("Backend service ready; Mesh and Remote Desktop available")
            : t("Backend service not connected; install/restart above")}
        </p>
        <div className="mt-2 flex items-center justify-between font-mono text-[11px] text-ink-500">
          <span className="text-ok">↑ {formatBytes(speed.up)}</span>
          <span className="text-brand-600">↓ {formatBytes(speed.down)}</span>
        </div>
        {serverMode ? (
          <span className="mt-2 inline-flex rounded-full bg-brand-100 px-2 py-0.5 text-[10px] font-medium text-brand-700">
            {t("Server mode")}
          </span>
        ) : null}
        {!standalone ? (
          <div className="mt-2">
            <MembershipBadge info={membership} onGoAccount={() => setTab("account")} />
          </div>
        ) : null}
      </div>
      {props.authEnabled && !isTauri() ? (
        <div className="mt-3 flex items-center gap-2 rounded-xl border border-line px-3 py-2 text-xs">
          <span className="min-w-0 flex-1 truncate text-ink-600">
            {props.authUser ? t("Signed in: {user}", { user: props.authUser }) : t("Signed in")}
          </span>
          <button
            type="button"
            className="shrink-0 rounded-lg border border-line px-2 py-1 font-medium text-ink-700 transition hover:bg-ink-50"
            onClick={props.onLogout}
          >
            {t("Sign out")}
          </button>
        </div>
      ) : null}
      <p className="mt-3 text-center text-[10px] text-ink-300">
        {brandName} v0.1.9
      </p>
    </aside>
  );

  return (
    <div className="min-h-screen text-ink-900">
      {sidebar}

      {/* 移动端顶栏 */}
      <header className="sticky top-0 z-30 flex items-center gap-3 border-b border-line bg-white/90 px-4 py-3 backdrop-blur lg:hidden">
        <button
          type="button"
          onClick={openWebsite}
          title={`${t("Open website")}: ${websiteUrl}`}
          aria-label={t("Open website")}
        >
          {brandLogo ? (
            <img
              src={brandLogo}
              alt={brandName}
              className="h-9 w-9 rounded-xl border border-line bg-white object-contain p-0.5"
            />
          ) : (
            <span className="flex h-9 w-9 items-center justify-center rounded-xl bg-brand-600 text-sm font-bold text-white">
              {brandName.slice(0, 1).toUpperCase()}
            </span>
          )}
        </button>
        <div className="min-w-0">
          <div className="text-sm font-semibold text-ink-900">{brandName}</div>
          <div className="text-[10px] text-ink-400">
            {standalone ? t("Standalone deployment") : brandTagline}
          </div>
        </div>
        <div className="ml-auto flex items-center gap-2">
          <span className={`h-2 w-2 rounded-full ${connected ? "bg-ok" : "bg-bad"}`} />
          <span className="font-mono text-[10px] text-ink-500">
            ↑{formatBytes(speed.up)} ↓{formatBytes(speed.down)}
          </span>
          {!standalone ? (
            <MembershipBadge
              compact
              info={membership}
              onGoAccount={() => setTab("account")}
            />
          ) : null}
        </div>
      </header>

      <div className="lg:pl-60">
        <main className="mx-auto w-full max-w-[1440px] px-4 pb-24 pt-4 sm:px-6 lg:px-8 lg:pb-10 lg:pt-8">
          <PageHeader
            title={t(active.label)}
            subtitle={t(active.hint)}
            icon={active.icon}
            actions={statusPills}
          />

          {connNotice ? (
            <div className="mb-4 flex items-center justify-between gap-3 rounded-xl border border-bad/30 bg-bad-soft px-4 py-3 text-sm text-bad">
              <span className="min-w-0">
                {connNotice === "daemon"
                  ? t("The backend service is starting, please wait…")
                  : t("Connection lost; reconnecting automatically…")}
              </span>
              <button
                type="button"
                className="shrink-0 rounded-lg border border-bad/30 bg-white px-3 py-1 text-xs font-medium text-bad transition hover:bg-bad-soft disabled:opacity-60"
                onClick={() => void probeNow()}
              >
                {t("Reconnect ({seconds}s)", { seconds: retryIn })}
              </button>
            </div>
          ) : null}

          <div className="animate-fade-up">
            {tab === "mesh" ? (
              <Mesh
                websiteUrl={websiteUrl}
                token={token}
                account={account}
                serverMode={serverMode}
                userToken={config?.user_token ?? token}
                connected={connected}
                onTokenBound={(value) => {
                  changeToken(value);
                  setConfig((current) =>
                    current ? { ...current, user_token: value } : current,
                  );
                }}
                onGoAccount={() => setTab("account")}
                pageSize={pageSize}
                speedFeedback={speedFeedback}
                router={caps?.router ?? false}
                wireguardEnabled={config?.wireguard.enabled ?? true}
                onMessage={message}
              />
            ) : null}
            {tab === "rdp" && isTauri() ? (
              <RemoteDesktopDashboard
                websiteUrl={websiteUrl}
                rdpEnabled={config?.rdp.enabled ?? true}
                onMessage={message}
              />
            ) : null}
            {tab === "publish" ? (
              <Publish
                pageSize={pageSize}
                speedFeedback={speedFeedback}
                serverMode={serverMode}
                publishEnabled={config?.publish.enabled ?? true}
                showAdvancedProtocols={config?.publish.show_advanced_protocols ?? false}
                onMessage={message}
              />
            ) : null}
            {tab === "traffic" && (config?.traffic?.enabled ?? config?.mode === "server") ? (
              <TrafficControl onMessage={message} />
            ) : null}
            {tab === "blacklist" ? <Blacklist onMessage={message} /> : null}
            {tab === "account" ? (
              <Account
                token={token}
                account={account}
                onTokenChange={changeToken}
                onAccountChange={setAccount}
                onMessage={message}
              />
            ) : null}
            {tab === "audit" ? <Audit onMessage={message} /> : null}
            {tab === "router" && !isTauri() && caps?.router ? (
              <RouterPage onMessage={message} />
            ) : null}
            {tab === "settings" ? (
              <Settings
                config={config}
                onRelayServersChange={(value) =>
                  setConfig((current) =>
                    current ? { ...current, relay_servers: value } : current,
                  )
                }
                onFeatureSwitchesChange={(wireguardEnabled, publishEnabled, trafficEnabled) =>
                  setConfig((current) =>
                    current
                      ? {
                          ...current,
                          wireguard: { ...current.wireguard, enabled: wireguardEnabled },
                          publish: { ...current.publish, enabled: publishEnabled },
                          traffic: { ...current.traffic, enabled: trafficEnabled },
                        }
                      : current,
                  )
                }
                onRdpConfigChange={(value) =>
                  setConfig((current) => (current ? { ...current, rdp: value } : current))
                }
                onServerConfigChange={(value) =>
                  setConfig((current) =>
                    current ? { ...current, server: value } : current,
                  )
                }
                onControlServerChange={(value) =>
                  setConfig((current) =>
                    current ? { ...current, control_server_url: value } : current,
                  )
                }
                onHttpTurnConfigChange={(http, turn) =>
                  setConfig((current) =>
                    current ? { ...current, http, turn } : current,
                  )
                }
                pageSize={pageSize}
                onPageSizeChange={(value) => {
                  setPageSize(value);
                  pageSizeTouched.current = true;
                  localStorage.setItem(PAGE_SIZE_KEY, String(value));
                }}
                speedFeedback={speedFeedback}
                onSpeedFeedbackChange={(enabled) => void toggleSpeed(enabled)}
                onMessage={message}
              />
            ) : null}
            {tab === "about" ? (
              <About
                branding={branding}
                config={config}
                canApplyBrowserUpdate={caps?.router ?? false}
              />
            ) : null}
          </div>
        </main>
      </div>

      {/* 移动端底部导航 */}
      <nav
        className="safe-bottom fixed inset-x-0 bottom-0 z-40 grid border-t border-line bg-white/95 px-1 pt-1 backdrop-blur lg:hidden"
        style={{ gridTemplateColumns: `repeat(${Math.max(1, navItems.length)}, minmax(0, 1fr))` }}
      >
        {navItems.map((item) => (
          <button
            key={item.key}
            className={`flex flex-col items-center gap-0.5 rounded-xl px-1 py-1.5 text-[10px] transition ${
              tab === item.key ? "text-brand-700" : "text-ink-400"
            }`}
            onClick={() => setTab(item.key)}
          >
            <span
              className={`flex h-8 w-8 items-center justify-center rounded-xl ${
                tab === item.key ? "bg-brand-50" : ""
              }`}
            >
              <Icon name={item.icon} size={18} />
            </span>
            <span className="truncate">{t(item.label)}</span>
          </button>
        ))}
      </nav>

      <ToastStack toasts={toasts} />
    </div>
  );
}

/**
 * 会员标识：VIP（含剩余天数）、Free（引导升级）、游客（引导注册/登录）。
 *
 * 独立部署（`control_server_url` 非空）整块不渲染——私有化部署没有
 * 商业会员体系（需求 #3）。
 */
function MembershipBadge(props: {
  info: MembershipInfo | null;
  compact?: boolean;
  onGoAccount: () => void;
}) {
  const { info, compact, onGoAccount } = props;
  const role = (info?.role ?? "").trim().toLowerCase();
  const base = compact
    ? "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium"
    : "inline-flex items-center gap-1 rounded-full px-2.5 py-1 text-[11px] font-medium";
  if (role === "enterprise") {
    return (
      <button
        type="button"
        onClick={onGoAccount}
        className={`${base} bg-violet-100 text-violet-800 hover:bg-violet-200`}
        title={t("Enterprise user")}
      >
        <Icon name="users" size={12} />
        {t("Enterprise user")}
      </button>
    );
  }
  if (role === "vip" || role === "admin" || role === "system") {
    const days = info?.vip_days_left;
    // 0/1 级都显示 1 颗星，2 级 2 颗星，以此类推。
    const level = Math.max(1, Math.floor(Number(info?.vip_level) || 0));
    const stars = "★".repeat(Math.min(10, level));
    return (
      <span
        className={`${base} bg-amber-100 text-amber-800`}
        title={t("VIP Level {level}", { level })}
      >
        <span className="tracking-tight">{stars}</span>
        VIP{days != null ? t(" · {days} days", { days }) : ""}
      </span>
    );
  }
  if (!info?.account) {
    return (
      <button
        type="button"
        onClick={onGoAccount}
        className={`${base} bg-zinc-100 text-ink-600 hover:bg-zinc-200`}
        title={t("Sign in or register to use Mesh and Remote Desktop")}
      >
        <Icon name="key" size={12} />
        {t("Guest · Sign in / Register")}
      </button>
    );
  }
  return (
    <button
      type="button"
      onClick={onGoAccount}
      className={`${base} bg-emerald-100 text-emerald-800 hover:bg-emerald-200`}
      title={t("Upgrade to VIP for unlimited connections and more")}
    >
      <Icon name="users" size={12} />
      {t("Free · Upgrade to VIP")}
    </button>
  );
}
