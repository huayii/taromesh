import { useEffect, useState } from "react";

import {
  api,
  authApi,
  routerApi,
  saveControlServer,
  saveFeatureSwitches,
  saveHttpTurnConfig,
  saveRdpConfig,
  saveRelayServers,
  saveServerConfig,
} from "../api";
import { confirmDialog, isTauri } from "../platform";
import { langLabel, langPreference, setLang, t, type LangPref } from "../i18n";
import type {
  AppConfig,
  HttpConfig,
  RdpFileConfig,
  ServerNodeConfig,
  ServerPortCheck,
  TurnConfig,
} from "../types";
import { Card } from "./ui";

const DEFAULT_HTTP: HttpConfig = {
  // 服务器模式默认生效；普通模式整张卡片不显示。
  enabled: true,
  http_listen: "0.0.0.0:80",
  https_listen: "0.0.0.0:443",
  base_domain: "",
  cert_mode: "manual",
  cert_file: "",
  key_file: "",
  turn_sni: "turn",
  acme_email: "",
  acme_extra_domains: "",
  acme_ca: "",
  dns_provider: "dnspod",
  dnspod_secret_id: "",
  dnspod_secret_key: "",
  acme_cert_dir: "certs/acme",
};

const DEFAULT_SERVER: ServerNodeConfig = {
  ipv4: "",
  ipv6: "",
  domain: "",
  port_begin: null,
  port_end: null,
};

const DEFAULT_RDP: RdpFileConfig = {
  enabled: false,
  password: "",
  port: 0,
  shared_dir: "rdp-shared",
  fps: 30,
  quality: 70,
  max_width: 1920,
  codec: "auto",
  ffmpeg_path: "",
  ffmpeg_encoder: "",
  vaapi_device: "/dev/dri/renderD128",
  audio_enabled: false,
  audio_device: "",
  disable_hardware_rendering: false,
  video_mode: "clear",
};

const DEFAULT_TURN: TurnConfig = {
  enabled: true,
  udp_listen: "0.0.0.0:3478",
  tcp_listen: "0.0.0.0:3478",
  internal_tcp_listen: "127.0.0.1:53490",
  external_ip: "",
  realm: "taromesh",
  username: "",
  password: "",
  static_auth_secret: "",
  relay_port_begin: 49152,
  relay_port_end: 65535,
};

/**
 * 设置页：自定义中继 + clientd 服务端入口。
 *
 * config.ini 是绿色包的唯一真源；这里保存的是 `[Service] relay_servers`
 * 与 `[Http]` / `[Turn]`，不改动其它键与注释。普通模式（mode=normal）
 * 不会读取 `[Http]` / `[Turn]`，界面仍显示但会标注“仅 clientd 生效”。
 */
export default function Settings(props: {
  config: AppConfig | null;
  onRelayServersChange: (value: string) => void;
  onFeatureSwitchesChange: (
    wireguardEnabled: boolean,
    publishEnabled: boolean,
    trafficEnabled: boolean,
  ) => void;
  onRdpConfigChange: (value: RdpFileConfig) => void;
  onServerConfigChange: (value: ServerNodeConfig) => void;
  /** 控制面地址保存后同步到顶层（决定“独立部署”徽标与 VIP 隐藏）。 */
  onControlServerChange: (value: string) => void;
  onHttpTurnConfigChange: (http: HttpConfig, turn: TurnConfig) => void;
  pageSize: number;
  onPageSizeChange: (value: number) => void;
  speedFeedback: boolean;
  onSpeedFeedbackChange: (value: boolean) => void;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [relayServers, setRelayServers] = useState("");
  const [busy, setBusy] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [httpConfig, setHttpConfig] = useState<HttpConfig>(DEFAULT_HTTP);
  const [turnConfig, setTurnConfig] = useState<TurnConfig>(DEFAULT_TURN);
  const [serverDirty, setServerDirty] = useState(false);
  const [serverConfig, setServerConfig] = useState<ServerNodeConfig>(DEFAULT_SERVER);
  const [serverNodeDirty, setServerNodeDirty] = useState(false);
  /** 本次编辑是否改过 `Http.base_domain`（改过才需要把值同步落盘到 Server.domain）。 */
  const [baseDomainMirrored, setBaseDomainMirrored] = useState(false);
  const [rdpConfig, setRdpConfig] = useState<RdpFileConfig>(DEFAULT_RDP);
  const [rdpDirty, setRdpDirty] = useState(false);
  const [wireguardEnabled, setWireguardEnabled] = useState(true);
  const [publishEnabled, setPublishEnabled] = useState(true);
  const [trafficEnabled, setTrafficEnabled] = useState(false);
  const [trafficDirty, setTrafficDirty] = useState(false);
  const [featureDirty, setFeatureDirty] = useState(false);
  /** 二级私有化控制面地址；空 = 官方 SaaS。 */
  const [controlServer, setControlServer] = useState("");
  const [controlDirty, setControlDirty] = useState(false);
  /** 服务器节点外网地址自动检测结果（仅填充表单，保存前不落盘）。 */
  const [detectingAddress, setDetectingAddress] = useState(false);
  const [portCheck, setPortCheck] = useState<ServerPortCheck | null>(null);
  const [checkingPorts, setCheckingPorts] = useState(false);

  useEffect(() => {
    if (!featureDirty && props.config) {
      setWireguardEnabled(props.config.wireguard.enabled);
      setPublishEnabled(props.config.publish.enabled);
      setTrafficEnabled(
        props.config.traffic?.enabled ?? props.config.mode === "server",
      );
    }
  }, [props.config, featureDirty]);

  useEffect(() => {
    if (!dirty) {
      setRelayServers(props.config?.relay_servers ?? "");
    }
  }, [props.config?.relay_servers, dirty]);

  useEffect(() => {
    if (!controlDirty) {
      setControlServer(props.config?.control_server_url ?? "");
    }
  }, [props.config?.control_server_url, controlDirty]);

  useEffect(() => {
    if (!serverDirty && props.config) {
      setHttpConfig({ ...DEFAULT_HTTP, ...props.config.http });
      setTurnConfig({ ...DEFAULT_TURN, ...props.config.turn });
    }
  }, [props.config, serverDirty]);

  useEffect(() => {
    if (!rdpDirty && props.config) {
      setRdpConfig({ ...DEFAULT_RDP, ...props.config.rdp });
    }
  }, [props.config, rdpDirty]);

  // `[Server] domain` 未填写时显示 `[Http] base_domain`（两者默认同源，
  useEffect(() => {
    // serverDirty 时 base_domain 可能刚镜像到 domain，不能用旧配置覆盖。
    if (!serverNodeDirty && !serverDirty && props.config) {
      setServerConfig({
        ...DEFAULT_SERVER,
        ...props.config.server,
        domain: props.config.server.domain || props.config.http.base_domain || "",
      });
    }
  }, [props.config, serverNodeDirty, serverDirty]);

  const save = async (restart = false) => {
    setBusy(true);
    const normalized = relayServers
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter(Boolean)
      .join(";");
    try {
      await saveRelayServers(normalized);
      setRelayServers(normalized);
      props.onRelayServersChange(normalized);
      setDirty(false);
      if (restart) {
        await api.restartDaemon();
        props.onMessage("ok", t("Relay list saved; the backend service is restarting to apply the new configuration"));
      } else {
        props.onMessage("ok", t("Relay list written to config.ini; takes effect after restarting the backend service"));
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const saveFeatures = async (restart = false) => {
    if (!wireguardEnabled && !publishEnabled && !(props.config?.rdp.enabled ?? false)) {
      props.onMessage("error", t("At least one of Mesh, Remote Desktop or Tunneling must be enabled"));
      return;
    }
    setBusy(true);
    try {
      await saveFeatureSwitches({
        wireguardEnabled,
        // 远程桌面开关仍由下方「远程桌面」卡片维护；这里只按已保存值参与
        rdpEnabled: props.config?.rdp.enabled ?? false,
        publishEnabled,
        // 只有用户显式改过流量控制开关才写 [Traffic] enabled；否则保留
        // “按 mode 取默认”的语义，之后切换 mode 仍能自动开/关。
        trafficEnabled: trafficDirty ? trafficEnabled : null,
      });
      props.onFeatureSwitchesChange(wireguardEnabled, publishEnabled, trafficEnabled);
      setTrafficDirty(false);
      setFeatureDirty(false);
      props.onMessage(
        "ok",
        restart
          ? t("Core feature switches saved; the backend service is restarting to stop/start the corresponding modules")
          : t("Core feature switches written to config.ini; the corresponding modules will stop/start after restarting the backend service"),
      );
      if (restart) {
        await api.restartDaemon();
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const saveControl = async (restart = false) => {
    const value = controlServer.trim().replace(/\/+$/, "");
    if (value && !/^(https?|wss?):\/\/[^\s/?#]+$/.test(value)) {
      props.onMessage(
        "error",
        t("The server address must be in the form https://host:port (no path/query string)"),
      );
      return;
    }
    if (
      !value &&
      (props.config?.control_server_url ?? "").trim().length > 0 &&
      !(await confirmDialog(
        t("Clearing the server address returns to the official SaaS topology. The backend service must be restarted after switching; continue?"),
        { title: t("Switch Control Plane"), kind: "warning" },
      ))
    ) {
      return;
    }
    if (
      value &&
      !(await confirmDialog(
        t("After setting a standalone deployment server address, this machine will only interconnect with nodes under that server and can no longer mesh / remote desktop / publish with other official nodes. Save anyway?"),
        { title: t("Standalone Deployment Notice"), kind: "warning" },
      ))
    ) {
      return;
    }
    setBusy(true);
    try {
      await saveControlServer(value);
      setControlServer(value);
      props.onControlServerChange(value);
      setControlDirty(false);
      if (restart) {
        await api.restartDaemon();
        props.onMessage("ok", t("Server address saved; the backend service is restarting to switch the control plane"));
      } else {
        props.onMessage(
          "ok",
          t("Server address written to config.ini; the control plane switches after restarting the backend service"),
        );
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const detectServerAddress = async () => {
    setDetectingAddress(true);
    try {
      const detected = await api.detectServerAddress();
      if (!detected.ipv4 && !detected.ipv6) {
        props.onMessage(
          "error",
          t("Could not detect the external address: check this machine's network/STUN reachability, or fill it in manually"),
        );
        return;
      }
      updateServer({
        ...(detected.ipv4 ? { ipv4: detected.ipv4 } : {}),
        ...(detected.ipv6 ? { ipv6: detected.ipv6 } : {}),
      });
      props.onMessage(
        "info",
        t("Auto-detected ({source}): IPv4 {ipv4} / IPv6 {ipv6}; click \"Save server node config\" to confirm", {
          source: detected.source,
          ipv4: detected.ipv4 || t("none"),
          ipv6: detected.ipv6 || t("none"),
        }),
      );
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setDetectingAddress(false);
    }
  };

  const checkPorts = async () => {
    if (!serverConfig.port_begin || !serverConfig.port_end) {
      props.onMessage(
        "error",
        t("Set and save the entry port range (port_begin / port_end) before checking external ports"),
      );
      return;
    }
    setCheckingPorts(true);
    try {
      const result = await api.checkServerPorts();
      setPortCheck(result);
      props.onMessage("info", result.message);
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setCheckingPorts(false);
    }
  };

  const updateHttp = (patch: Partial<HttpConfig>) => {
    setHttpConfig((current) => ({ ...current, ...patch }));
    // base_domain 变更同步到 Server.domain 的**显示**；反过来编辑
    if ("base_domain" in patch) {
      setServerConfig((current) => ({
        ...current,
        domain: patch.base_domain ?? "",
      }));
      setBaseDomainMirrored(true);
    }
    setServerDirty(true);
  };

  const updateTurn = (patch: Partial<TurnConfig>) => {
    setTurnConfig((current) => ({ ...current, ...patch }));
    setServerDirty(true);
  };

  const resetServer = () => {
    setHttpConfig({ ...DEFAULT_HTTP, ...(props.config?.http ?? {}) });
    setTurnConfig({ ...DEFAULT_TURN, ...(props.config?.turn ?? {}) });
    // 撤销 base_domain 的镜像：Server.domain 显示回到“显式值或 base_domain”。
    if (baseDomainMirrored) {
      setServerConfig((current) => ({
        ...current,
        domain:
          props.config?.server.domain ||
          props.config?.http.base_domain ||
          "",
      }));
      setBaseDomainMirrored(false);
    }
    setServerDirty(false);
  };

  const updateServer = (patch: Partial<ServerNodeConfig>) => {
    setServerConfig((current) => ({ ...current, ...patch }));
    setServerNodeDirty(true);
  };

  const resetServerNode = () => {
    setServerConfig({
      ...DEFAULT_SERVER,
      ...(props.config?.server ?? {}),
      domain:
        props.config?.server.domain || props.config?.http.base_domain || "",
    });
    setBaseDomainMirrored(false);
    setServerNodeDirty(false);
  };

  const saveServerNode = async (restart = false) => {
    const begin = Number(serverConfig.port_begin) || 0;
    const end = Number(serverConfig.port_end) || 0;
    if (begin > 0 && end > 0 && begin > end) {
      props.onMessage("error", t("The entry port range is reversed (start must be ≤ end)"));
      return;
    }
    setBusy(true);
    try {
      const normalized: ServerNodeConfig = {
        ipv4: serverConfig.ipv4.trim(),
        ipv6: serverConfig.ipv6.trim(),
        domain: serverConfig.domain.trim().replace(/^\.+|\.+$/g, ""),
        port_begin: begin > 0 ? Math.min(65535, begin) : null,
        port_end: end > 0 ? Math.min(65535, end) : null,
      };
      await saveServerConfig(normalized);
      setServerConfig(normalized);
      props.onServerConfigChange(normalized);
      setServerNodeDirty(false);
      if (restart) {
        await api.restartDaemon();
        props.onMessage("ok", t("Server node configuration saved; the backend service is restarting"));
      } else {
        props.onMessage("ok", t("Server node configuration written to config.ini; takes effect after restarting the backend service"));
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const saveServer = async (restart = false) => {
    if (httpConfig.enabled && !httpConfig.base_domain.trim()) {
      props.onMessage("error", t("Enabling HTTP publishing requires a wildcard domain root (e.g. abc.com)"));
      return;
    }
    const autoCert = httpConfig.cert_mode === "auto";
    if (
      !autoCert &&
      (httpConfig.cert_file.trim() === "") !== (httpConfig.key_file.trim() === "")
    ) {
      props.onMessage("error", t("The certificate and private key must be configured together"));
      return;
    }
    if (httpConfig.enabled && autoCert) {
      if (!httpConfig.base_domain.trim()) {
        props.onMessage("error", t("Automatic certificate issuance requires the wildcard domain root (base_domain) first"));
        return;
      }
      if (httpConfig.dns_provider.trim() !== "dnspod") {
        props.onMessage("error", t("Automatic certificates currently only support the dnspod DNS provider"));
        return;
      }
      if (
        !httpConfig.dnspod_secret_id.trim() ||
        !httpConfig.dnspod_secret_key.trim()
      ) {
        props.onMessage("error", t("Automatic certificates require DNSPod SecretId / SecretKey"));
        return;
      }
    }
    if (
      turnConfig.enabled &&
      !(turnConfig.username.trim() && turnConfig.password.trim()) &&
      !turnConfig.static_auth_secret.trim()
    ) {
      props.onMessage("error", t("Enabling TURN requires a username/password or a TURN REST shared secret"));
      return;
    }
    const begin = Math.max(1, Math.min(65535, Math.trunc(turnConfig.relay_port_begin)));
    const end = Math.max(begin, Math.min(65535, Math.trunc(turnConfig.relay_port_end)));
    const baseDomain = httpConfig.base_domain.trim().replace(/^\.+|\.+$/g, "");
    setBusy(true);
    const normalizedHttp: HttpConfig = {
      ...httpConfig,
      base_domain: baseDomain,
      cert_mode: httpConfig.cert_mode === "auto" ? "auto" : "manual",
      http_listen: httpConfig.http_listen.trim(),
      https_listen: httpConfig.https_listen.trim(),
      cert_file: httpConfig.cert_file.trim(),
      key_file: httpConfig.key_file.trim(),
      turn_sni: httpConfig.turn_sni.trim() || "turn",
      acme_email: httpConfig.acme_email.trim(),
      acme_extra_domains: httpConfig.acme_extra_domains.trim(),
      acme_ca: httpConfig.acme_ca.trim(),
      dns_provider: httpConfig.dns_provider.trim() || "dnspod",
      dnspod_secret_id: httpConfig.dnspod_secret_id.trim(),
      dnspod_secret_key: httpConfig.dnspod_secret_key.trim(),
      acme_cert_dir: httpConfig.acme_cert_dir.trim() || "certs/acme",
    };
    const normalizedTurn: TurnConfig = {
      ...turnConfig,
      udp_listen: turnConfig.udp_listen.trim(),
      tcp_listen: turnConfig.tcp_listen.trim(),
      internal_tcp_listen: turnConfig.internal_tcp_listen.trim(),
      external_ip: turnConfig.external_ip.trim(),
      realm: turnConfig.realm.trim(),
      username: turnConfig.username.trim(),
      password: turnConfig.password.trim(),
      static_auth_secret: turnConfig.static_auth_secret.trim(),
      relay_port_begin: begin,
      relay_port_end: end,
    };
    try {
      await saveHttpTurnConfig(
        normalizedHttp,
        normalizedTurn,
        // 只有本次真的改过 base_domain 才回写 Server.domain；否则用户在
        baseDomainMirrored ? baseDomain : undefined,
      );
      setHttpConfig(normalizedHttp);
      setTurnConfig(normalizedTurn);
      props.onHttpTurnConfigChange(normalizedHttp, normalizedTurn);
      if (baseDomainMirrored) {
        setServerConfig((current) => ({ ...current, domain: baseDomain }));
        // App 侧只同步“已落盘的”其余字段（来自上次读取/保存的配置），
        props.onServerConfigChange({
          ...(props.config?.server ?? DEFAULT_SERVER),
          domain: baseDomain,
        });
        setBaseDomainMirrored(false);
      }
      setServerDirty(false);
      if (restart) {
        await api.restartDaemon();
        props.onMessage("ok", t("Server entry configuration saved; the backend service is restarting to apply the new configuration"));
      } else {
        props.onMessage("ok", t("Server entry configuration written to config.ini; takes effect after restarting clientd"));
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const updateRdp = (patch: Partial<RdpFileConfig>) => {
    setRdpConfig((current) => ({ ...current, ...patch }));
    setRdpDirty(true);
  };

  const resetRdp = () => {
    setRdpConfig({ ...DEFAULT_RDP, ...(props.config?.rdp ?? {}) });
    setRdpDirty(false);
  };

  const saveRdp = async (restart = false) => {
    if (
      !rdpConfig.enabled &&
      !(props.config?.wireguard.enabled ?? true) &&
      !(props.config?.publish.enabled ?? true)
    ) {
      props.onMessage("error", t("At least one of Mesh, Remote Desktop or Tunneling must be enabled"));
      return;
    }
    setBusy(true);
    try {
      const normalized: RdpFileConfig = {
        ...rdpConfig,
        password: rdpConfig.password.trim(),
        shared_dir: rdpConfig.shared_dir.trim() || "rdp-shared",
        codec: rdpConfig.codec.trim() || "auto",
        ffmpeg_path: rdpConfig.ffmpeg_path.trim(),
        ffmpeg_encoder: rdpConfig.ffmpeg_encoder.trim(),
        vaapi_device: rdpConfig.vaapi_device.trim(),
        audio_device: rdpConfig.audio_device.trim(),
        disable_hardware_rendering: rdpConfig.disable_hardware_rendering,
        video_mode: rdpConfig.video_mode === "smooth" ? "smooth" : "clear",
        fps: Math.max(1, Math.min(60, Math.trunc(rdpConfig.fps) || 30)),
        quality: Math.max(1, Math.min(100, Math.trunc(rdpConfig.quality) || 70)),
        max_width: Math.max(0, Math.trunc(rdpConfig.max_width) || 0),
      };
      await saveRdpConfig(normalized);
      setRdpConfig(normalized);
      props.onRdpConfigChange(normalized);
      setRdpDirty(false);
      try {
        const passwordChanged =
          Boolean(normalized.password) &&
          normalized.password !== (props.config?.rdp.password ?? "");
        if (passwordChanged) {
          await api.rdpUpdatePassword(normalized.password);
          // Windows Worker needs a moment to restart with the new password.
          await new Promise((resolve) => window.setTimeout(resolve, 800));
        }
        await api.rdpSetProfile(
          normalized.max_width,
          normalized.quality,
          normalized.fps,
        );
        props.onMessage(
          "ok",
          restart
            ? t("Remote Desktop configuration saved; restarting the backend service to apply all settings")
            : t("Remote Desktop configuration saved; quality/frame rate/password applied immediately, codec/audio/port etc. take effect after restarting the service"),
        );
      } catch (error) {
        props.onMessage(
          "info",
          t("Configuration saved; the Remote Desktop service is not running or unreachable ({error}); it will take effect after restarting the service", { error: String(error) }),
        );
      }
      if (restart) {
        await api.restartDaemon();
      }
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const serverMode = props.config?.mode === "server";

  return (
    <div className="space-y-4">
      <AuthCard onMessage={props.onMessage} />
      <Card
        title={t("User Interface")}
        hint={t("Paging, live speed feedback and UI language; applied immediately")}
      >
        <div className="flex flex-wrap items-center gap-5 text-sm text-ink-800">
          <label className="flex items-center gap-2">
            {t("Rows per page")}
            <select
              className="rounded-xl border border-line bg-white px-2 py-1 text-sm"
              value={props.pageSize}
              onChange={(event) => props.onPageSizeChange(Number(event.target.value))}
            >
              {[10, 20, 50, 100].map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>
          </label>
          <label className="flex cursor-pointer items-center gap-2">
            <input
              type="checkbox"
              checked={props.speedFeedback}
              onChange={(event) => props.onSpeedFeedbackChange(event.target.checked)}
            />
            {t("Speed feedback (show live up/down rates in lists)")}
          </label>
          <label className="flex items-center gap-2">
            {t("Language")}
            <select
              className="rounded-xl border border-line bg-white px-2 py-1 text-sm"
              value={langPreference()}
              onChange={(event) => setLang(event.target.value as LangPref)}
            >
              <option value="auto">{t("Auto (follow system)")}</option>
              <option value="zh">中文</option>
              <option value="en">English</option>
            </select>
            <span className="text-xs text-ink-400">{langLabel(langPreference())}</span>
          </label>
        </div>
      </Card>

      <Card
        title={t("Server Address (Control Plane)")}
        hint={t("Empty = official SaaS; a secondary private Web Server address = standalone deployment")}
      >
        <div className="rounded-xl border border-amber-300 bg-amber-50 p-3 text-xs leading-6 text-amber-900">
          <p className="font-semibold">{t("Important Notice for Standalone Deployment")}</p>
          <p>
            {t("After setting a server address, this machine will only connect to that Web Server, and ")}
            <strong>{t("cannot interconnect with other official nodes")}</strong>
            {t(" (mesh, remote desktop and publishing all interoperate only within the same private control plane). The backend service must be restarted after switching; to return to the official SaaS, clear this address and restart.")}
          </p>
        </div>
        <label className="field mt-4">
          <span>{t("Server address control_server_url")}</span>
          <input
            className="input font-mono"
            spellCheck={false}
            placeholder={t("https://control.example.com:7080 (empty = official SaaS)")}
            value={controlServer}
            onChange={(event) => {
              setControlServer(event.target.value);
              setControlDirty(true);
            }}
          />
        </label>
        <p className="mt-2 text-xs leading-6 text-ink-400">
          {t("Supports ")}
          <code className="rounded bg-white px-1">http(s)://</code>
          {t(" or ")}
          <code className="rounded bg-white px-1">ws(s)://</code>
          {t(", with no path/query string; the same Web Server's API and WebSocket share this address (default `/ws`).")}
        </p>
        <div className="mt-4 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config || !controlDirty}
            onClick={() => void saveControl(false)}
          >
            {busy ? t("Saving…") : t("Save to config.ini")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void saveControl(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !controlDirty}
            onClick={() => {
              setControlServer(props.config?.control_server_url ?? "");
              setControlDirty(false);
            }}
          >
            {t("Discard changes")}
          </button>
          {(props.config?.control_server_url ?? "").trim() ? (
            <span className="rounded-full bg-emerald-100 px-2 py-1 text-xs font-medium text-emerald-800">
              {t("Current: standalone deployment")}
            </span>
          ) : (
            <span className="rounded-full bg-slate-100 px-2 py-1 text-xs font-medium text-slate-600">
              {t("Current: official SaaS")}
            </span>
          )}
        </div>
      </Card>

      <Card
        title={t("Core Modules")}
        hint={t("Disabling fully stops the corresponding module (not just hides the UI); restart the backend service after saving")}
      >
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={wireguardEnabled}
              onChange={(event) => {
                setWireguardEnabled(event.target.checked);
                setFeatureDirty(true);
              }}
            />
            {t("Mesh (WireGuard virtual network)")}
          </label>
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={publishEnabled}
              onChange={(event) => {
                setPublishEnabled(event.target.checked);
                setFeatureDirty(true);
              }}
            />
            {t("Tunneling (publishing)")}
          </label>
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={trafficEnabled}
              onChange={(event) => {
                setTrafficEnabled(event.target.checked);
                setTrafficDirty(true);
                setFeatureDirty(true);
              }}
            />
            {t("Traffic Control (quotas and rate limits)")}
          </label>
          <p className="flex items-center gap-2 text-sm text-ink-500">
            {t("Remote Desktop:")}
            <span className={rdpConfig.enabled ? "text-ink-800" : "text-ink-400"}>
              {rdpConfig.enabled ? t("Enabled") : t("Disabled")}
            </span>
            <span className="text-xs">{t("(toggle in the \"Remote Desktop\" card below)")}</span>
          </p>
        </div>
        <p className="mt-2 text-xs leading-6 text-ink-400">
          {t("At least one of the three core functions (Mesh, Remote Desktop, Tunneling) must remain enabled. Disabling Mesh removes the `_wireguard` service; disabling Tunneling stops publishing local services and rejects publishing from other nodes to this machine, but saved publishing services are not deleted and resume after re-enabling and restarting the backend service.")}
        </p>
        <div className="mt-4 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config || !featureDirty}
            onClick={() => void saveFeatures(false)}
          >
            {busy ? t("Saving…") : t("Save to config.ini")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void saveFeatures(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !featureDirty}
            onClick={() => {
              setWireguardEnabled(props.config?.wireguard.enabled ?? true);
              setPublishEnabled(props.config?.publish.enabled ?? true);
              setTrafficEnabled(
                props.config?.traffic?.enabled ?? props.config?.mode === "server",
              );
              setTrafficDirty(false);
              setFeatureDirty(false);
            }}
          >
            {t("Discard changes")}
          </button>
        </div>
      </Card>

      <Card
        title={t("Relay Servers")}
        hint={t("Custom TURN/TURNs list; tried in order, using the first one that connects successfully")}
      >
        <p className="text-xs leading-6 text-ink-500">
          {t("One per line (may also be separated by ")}
          <code className="rounded-xl bg-white px-1">;</code>
          {t("), in the format ")}
          <code className="rounded-xl bg-white px-1">url|username|password</code>
          {t(". For example:")}
          <br />
          <code className="break-all rounded-xl bg-white px-1 text-ink-700">
            turn:1.2.3.4:3478?transport=udp|user|pass
          </code>
          <br />
          <code className="break-all rounded-xl bg-white px-1 text-ink-700">
            turns:1.2.3.4:443?transport=tcp|user|pass
          </code>
        </p>
        <textarea
          className="input mt-3 min-h-36 w-full resize-y font-mono text-xs leading-6"
          spellCheck={false}
          placeholder={"turn:127.0.0.1:3478?transport=udp|user|pass\n"}
          value={relayServers}
          onChange={(event) => {
            setRelayServers(event.target.value);
            setDirty(true);
          }}
        />
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config}
            onClick={() => void save(false)}
          >
            {busy ? t("Saving…") : t("Save to config.ini")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void save(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !dirty}
            onClick={() => {
              setRelayServers(props.config?.relay_servers ?? "");
              setDirty(false);
            }}
          >
            {t("Discard changes")}
          </button>
          <span className="text-xs text-ink-400">
            {props.config?.config_path
              ? t("Config file: {path}", { path: props.config.config_path })
              : t("Config file not found yet")}
          </span>
        </div>
        <div className="mt-4 rounded-xl border border-line bg-muted p-3 text-xs leading-6 text-ink-500">
          <p className="font-medium text-ink-700">{t("Full order in which the client uses relays")}</p>
          <p>{t("1. config.ini `[Service] relay_servers` on this page")}</p>
          <p>{t("2. Environment variable `TAROMESH_RELAY_SERVERS` (legacy `TAROMESH_TURN_LIST` also supported)")}</p>
          <p>{t("3. List sent by UserPolicy (no_user when not signed in/bound)")}</p>
          <p>{t("4. Global default list")}</p>
          <p className="mt-1 text-ink-400">
            {t("Merging de-duplicates by URL, with earlier sources taking priority; during connection, relays listed earlier are tried first and whichever connects first is used. Use \"Save and restart backend service\" to apply automatically.")}
          </p>
        </div>
      </Card>

      <Card
        title={t("Remote Desktop")}
        hint={t("Quality/frame rate/resolution and password apply immediately after saving; codec, audio, port, shared folder etc. take effect after restarting the backend service")}
      >
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={rdpConfig.enabled}
              onChange={(event) => updateRdp({ enabled: event.target.checked })}
            />
            {t("Enable Remote Desktop (_rdp)")}
          </label>
          <label className="field">
            <span>{t("Access password")}</span>
            <input
              className="input font-mono"
              type="password"
              autoComplete="new-password"
              value={rdpConfig.password}
              onChange={(event) => updateRdp({ password: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Listen port (0 = automatic)")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={rdpConfig.port}
              onChange={(event) => updateRdp({ port: Number(event.target.value) || 0 })}
            />
          </label>
          <label className="field">
            <span>{t("Shared folder (file transfer)")}</span>
            <input
              className="input font-mono"
              value={rdpConfig.shared_dir}
              onChange={(event) => updateRdp({ shared_dir: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Frame rate")}</span>
            <select
              className="input"
              value={rdpConfig.fps}
              onChange={(event) => updateRdp({ fps: Number(event.target.value) })}
            >
              {[15, 24, 30, 60].map((value) => (
                <option key={value} value={value}>
                  {value} FPS
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>{t("Quality")}</span>
            <select
              className="input"
              value={rdpConfig.quality}
              onChange={(event) => updateRdp({ quality: Number(event.target.value) })}
            >
              {[40, 70, 85, 95].map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>{t("Encoding resolution")}</span>
            <select
              className="input"
              value={rdpConfig.max_width}
              onChange={(event) => updateRdp({ max_width: Number(event.target.value) })}
            >
              {[0, 1920, 1600, 1280, 1024, 800].map((value) => (
                <option key={value} value={value}>
                  {value === 0 ? t("Original resolution") : t("{value} wide", { value })}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>{t("Codec")}</span>
            <select
              className="input"
              value={rdpConfig.codec}
              onChange={(event) => updateRdp({ codec: event.target.value })}
            >
              {["auto", "jpeg", "h264", "vp9", "vp8", "av1", "h265"].map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>{t("Video preference")}</span>
            <select
              className="input"
              value={rdpConfig.video_mode}
              onChange={(event) => updateRdp({ video_mode: event.target.value })}
            >
              <option value="clear">{t("Clarity first (low latency uses JPEG for sharp text)")}</option>
              <option value="smooth">{t("Smoothness first (saves bandwidth, slightly blurrier text)")}</option>
            </select>
          </label>
          <label className="field">
            <span>{t("FFmpeg path (empty = auto-detect)")}</span>
            <input
              className="input font-mono"
              value={rdpConfig.ffmpeg_path}
              onChange={(event) => updateRdp({ ffmpeg_path: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Force FFmpeg encoder (empty = automatic)")}</span>
            <input
              className="input font-mono"
              value={rdpConfig.ffmpeg_encoder}
              onChange={(event) => updateRdp({ ffmpeg_encoder: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("VAAPI device (Linux)")}</span>
            <input
              className="input font-mono"
              value={rdpConfig.vaapi_device}
              onChange={(event) => updateRdp({ vaapi_device: event.target.value })}
            />
          </label>
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={rdpConfig.audio_enabled}
              onChange={(event) => updateRdp({ audio_enabled: event.target.checked })}
            />
            {t("Capture host audio")}
          </label>
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={rdpConfig.disable_hardware_rendering}
              onChange={(event) =>
                updateRdp({ disable_hardware_rendering: event.target.checked })
              }
            />
            {t("Disable hardware rendering (force software decoding; fixes gray/corrupt screens)")}
          </label>
          <label className="field">
            <span>{t("Audio device (empty = system default)")}</span>
            <input
              className="input font-mono"
              value={rdpConfig.audio_device}
              onChange={(event) => updateRdp({ audio_device: event.target.value })}
            />
          </label>
        </div>
        <div className="mt-4 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config}
            onClick={() => void saveRdp(false)}
          >
            {busy ? t("Saving…") : t("Save and apply settings")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void saveRdp(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button className="btn-ghost" disabled={busy || !rdpDirty} onClick={resetRdp}>
            {t("Discard changes")}
          </button>
        </div>
      </Card>

      {serverMode ? (
      <Card
        title={t("Server Node ([Server])")}
        hint={t("The external address registered with the control plane when mode=server; if the domain is empty, the wildcard domain root (base_domain) below is used")}
      >
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          <label className="field">
            <span>{t("External IPv4 (empty = auto-detect)")}</span>
            <input
              className="input font-mono"
              value={serverConfig.ipv4}
              placeholder="203.0.113.10"
              onChange={(event) => updateServer({ ipv4: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("External IPv6")}</span>
            <input
              className="input font-mono"
              value={serverConfig.ipv6}
              placeholder="2001:db8::10"
              onChange={(event) => updateServer({ ipv6: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Bound domain (Server.domain)")}</span>
            <input
              className="input font-mono"
              value={serverConfig.domain}
              placeholder={t("Uses base_domain automatically")}
              onChange={(event) => updateServer({ domain: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Entry port range (start, empty = unlimited)")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={serverConfig.port_begin ?? ""}
              onChange={(event) =>
                updateServer({
                  port_begin: Number(event.target.value) || null,
                })
              }
            />
          </label>
          <label className="field">
            <span>{t("Entry port range (end)")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={serverConfig.port_end ?? ""}
              onChange={(event) =>
                updateServer({ port_end: Number(event.target.value) || null })
              }
            />
          </label>
        </div>
        <div className="mt-3 flex flex-wrap items-center gap-3">
          <button
            type="button"
            className="btn-ghost"
            disabled={busy || detectingAddress}
            onClick={() => void detectServerAddress()}
          >
            {detectingAddress ? t("Checking…") : t("Auto-detect external address")}
          </button>
          <button
            type="button"
            className="btn-ghost"
            disabled={busy || checkingPorts}
            onClick={() => void checkPorts()}
          >
            {checkingPorts ? t("Checking…") : t("Check external ports")}
          </button>
          <span className="text-xs text-ink-400">
            {t("For first-time use, auto-detect the address first; the external address can be changed manually at any time.")}
          </span>
        </div>
        {portCheck ? (
          <div className="mt-3 rounded-xl border border-line bg-muted p-3 text-xs leading-6 text-ink-600">
            <p className="font-medium text-ink-800">{portCheck.message}</p>
            {portCheck.entries.length > 0 ? (
              <ul className="mt-1 grid gap-1 md:grid-cols-2">
                {portCheck.entries.map((entry) => (
                  <li key={`${entry.proto}-${entry.port}`} className="font-mono">
                    <span className="text-ink-800">
                      {entry.proto.toUpperCase()} {entry.port}
                    </span>
                    {" · "}
                    <span
                      className={
                        entry.in_use_by_self
                          ? "text-ink-400"
                          : entry.reachable === true
                            ? "text-emerald-700"
                            : entry.reachable === false || !entry.local_free
                              ? "text-red-600"
                              : "text-ink-500"
                      }
                    >
                      {entry.message}
                    </span>
                  </li>
                ))}
              </ul>
            ) : null}
            <p className="mt-1 text-ink-400">
              {t("A port used by this node itself (e.g. an already published entry) is normal and not a conflict; \"unreachable\" usually means port forwarding or a firewall rule is needed on the router. Large ranges are sampled (first and last + evenly spaced).")}
            </p>
          </div>
        ) : null}
        <p className="mt-2 text-xs leading-6 text-ink-400">
          {t("Changing the wildcard domain root (base_domain) also updates the domain shown here; conversely, editing Server.domain alone does not change base_domain — the former is the node identity, the latter the publishing entry.")}
        </p>
        <div className="mt-4 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config}
            onClick={() => void saveServerNode(false)}
          >
            {busy ? t("Saving…") : t("Save server node config")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void saveServerNode(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !serverNodeDirty}
            onClick={resetServerNode}
          >
            {t("Discard changes")}
          </button>
        </div>
      </Card>
      ) : null}

      {serverMode ? (
      <Card
        title={t("Server Entry (clientd)")}
        hint={
          serverMode
            ? t("Wildcard HTTP/HTTPS publishing and embedded TURN; port 443 is shared by both with the same certificate")
            : t("Currently in normal mode (mode=normal); the settings below only take effect in the clientd server edition")
        }
      >
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={httpConfig.enabled}
              onChange={(event) => updateHttp({ enabled: event.target.checked })}
            />
            {t("Enable HTTP/HTTPS wildcard publishing")}
          </label>
          <label className="field">
            <span>{t("HTTP listen address")}</span>
            <input
              className="input font-mono"
              value={httpConfig.http_listen}
              placeholder="0.0.0.0:80"
              onChange={(event) => updateHttp({ http_listen: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("HTTPS / TURN-TLS listen address")}</span>
            <input
              className="input font-mono"
              value={httpConfig.https_listen}
              placeholder="0.0.0.0:443"
              onChange={(event) => updateHttp({ https_listen: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Wildcard domain root (base_domain)")}</span>
            <input
              className="input font-mono"
              value={httpConfig.base_domain}
              placeholder="abc.com"
              onChange={(event) => updateHttp({ base_domain: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Certificate source")}</span>
            <select
              className="input"
              value={httpConfig.cert_mode === "auto" ? "auto" : "manual"}
              onChange={(event) => updateHttp({ cert_mode: event.target.value })}
            >
              <option value="manual">{t("Manual certificate (PEM files)")}</option>
              <option value="auto">{t("Automatic free certificate (certmagic + DNS-01)")}</option>
            </select>
          </label>
          <label className="field">
            <span>{t("TURN/TLS SNI prefix")}</span>
            <input
              className="input font-mono"
              value={httpConfig.turn_sni}
              placeholder="turn"
              onChange={(event) => updateHttp({ turn_sni: event.target.value })}
            />
          </label>
          {httpConfig.cert_mode !== "auto" ? (
            <>
              <label className="field">
                <span>{t("Certificate file (PEM)")}</span>
                <input
                  className="input font-mono"
                  value={httpConfig.cert_file}
                  placeholder="certs/dev-server-fullchain.pem"
                  onChange={(event) => updateHttp({ cert_file: event.target.value })}
                />
              </label>
              <label className="field">
                <span>{t("Private key file (PEM)")}</span>
                <input
                  className="input font-mono"
                  value={httpConfig.key_file}
                  placeholder="certs/dev-server-key.pem"
                  onChange={(event) => updateHttp({ key_file: event.target.value })}
                />
              </label>
            </>
          ) : null}
        </div>

        {httpConfig.cert_mode === "auto" ? (
          <div className="mt-4 rounded-xl border border-line bg-muted p-3">
            <p className="text-xs leading-6 text-ink-500">
              {t("certmagic automatically issues and renews ")}
              <code className="mx-1 rounded bg-white px-1">
                {httpConfig.base_domain ? `*.${httpConfig.base_domain}` : "*.abc.com"}
              </code>
              {t(" and the root domain certificate via DNS-01; no need to open port 80. DNS records are created/deleted automatically by DNSPod.")}
            </p>
            <div className="mt-3 grid gap-3 md:grid-cols-2 xl:grid-cols-3">
              <label className="field">
                <span>{t("DNS provider")}</span>
                <select
                  className="input"
                  value={httpConfig.dns_provider || "dnspod"}
                  onChange={(event) => updateHttp({ dns_provider: event.target.value })}
                >
                  <option value="dnspod">{t("DNSPod (Tencent Cloud)")}</option>
                </select>
              </label>
              <label className="field">
                <span>DNSPod SecretId</span>
                <input
                  className="input font-mono"
                  spellCheck={false}
                  autoComplete="off"
                  value={httpConfig.dnspod_secret_id}
                  onChange={(event) =>
                    updateHttp({ dnspod_secret_id: event.target.value })
                  }
                />
              </label>
              <label className="field">
                <span>DNSPod SecretKey</span>
                <input
                  className="input font-mono"
                  type="password"
                  autoComplete="new-password"
                  value={httpConfig.dnspod_secret_key}
                  onChange={(event) =>
                    updateHttp({ dnspod_secret_key: event.target.value })
                  }
                />
              </label>
              <label className="field">
                <span>{t("ACME contact email (optional)")}</span>
                <input
                  className="input font-mono"
                  value={httpConfig.acme_email}
                  placeholder="ops@example.com"
                  onChange={(event) => updateHttp({ acme_email: event.target.value })}
                />
              </label>
              <label className="field">
                <span>{t("ACME directory (empty = production; staging = test)")}</span>
                <input
                  className="input font-mono"
                  spellCheck={false}
                  value={httpConfig.acme_ca}
                  placeholder={t("Empty = Let's Encrypt production")}
                  onChange={(event) => updateHttp({ acme_ca: event.target.value })}
                />
              </label>
              <label className="field">
                <span>{t("Certificate storage directory")}</span>
                <input
                  className="input font-mono"
                  value={httpConfig.acme_cert_dir}
                  placeholder="certs/acme"
                  onChange={(event) =>
                    updateHttp({ acme_cert_dir: event.target.value })
                  }
                />
              </label>
            </div>
            <p className="mt-2 text-xs leading-6 text-ink-400">
              {t("Secret keys are stored only in the local config.ini (plaintext). Make sure the DNSPod key has the ")}
              <code className="mx-1 rounded bg-white px-1">QcloudDNSPodFullAccess</code>
              {t(" permission; the first issuance takes tens of seconds, and failure reasons are written to the backend service log.")}
            </p>
          </div>
        ) : null}
        <p className="mt-2 text-xs leading-6 text-ink-400">
          {t("Publishing an HTTP/HTTPS service automatically assigns a ")}
          <code className="mx-1 rounded-xl bg-white px-1">{t("<5-char code>.<base_domain>")}</code>
          {t(" domain.")}
          {httpConfig.cert_mode === "auto"
            ? t(" Automatic certificates cover both the root and wildcard domains, and TURN/TLS uses the same certificate.")
            : t(" The certificate must cover *.{domain} and {sni}.{domain}.", {
                domain: httpConfig.base_domain || "abc.com",
                sni: httpConfig.turn_sni || "turn",
              })}
        </p>

        <div className="mt-5 grid gap-3 border-t border-line pt-4 md:grid-cols-2 xl:grid-cols-3">
          <label className="flex items-center gap-2 text-sm text-ink-800">
            <input
              type="checkbox"
              checked={turnConfig.enabled}
              onChange={(event) => updateTurn({ enabled: event.target.checked })}
            />
            {t("Enable embedded TURN relay")}
          </label>
          <label className="field">
            <span>{t("TURN/UDP listen")}</span>
            <input
              className="input font-mono"
              value={turnConfig.udp_listen}
              placeholder="0.0.0.0:3478"
              onChange={(event) => updateTurn({ udp_listen: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("TURN/TCP listen")}</span>
            <input
              className="input font-mono"
              value={turnConfig.tcp_listen}
              placeholder="0.0.0.0:3478"
              onChange={(event) => updateTurn({ tcp_listen: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Internal TURN/TCP (443 reuse forwarding target)")}</span>
            <input
              className="input font-mono"
              value={turnConfig.internal_tcp_listen}
              placeholder="127.0.0.1:53490"
              onChange={(event) => updateTurn({ internal_tcp_listen: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("External IP (empty = use the [Server] address)")}</span>
            <input
              className="input font-mono"
              value={turnConfig.external_ip}
              placeholder="203.0.113.10"
              onChange={(event) => updateTurn({ external_ip: event.target.value })}
            />
          </label>
          <label className="field">
            <span>Realm</span>
            <input
              className="input font-mono"
              value={turnConfig.realm}
              placeholder="taromesh"
              onChange={(event) => updateTurn({ realm: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("TURN username")}</span>
            <input
              className="input font-mono"
              value={turnConfig.username}
              autoComplete="off"
              onChange={(event) => updateTurn({ username: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("TURN password")}</span>
            <input
              className="input font-mono"
              type="password"
              value={turnConfig.password}
              autoComplete="new-password"
              onChange={(event) => updateTurn({ password: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("TURN REST shared secret (optional)")}</span>
            <input
              className="input font-mono"
              type="password"
              value={turnConfig.static_auth_secret}
              autoComplete="new-password"
              onChange={(event) => updateTurn({ static_auth_secret: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Relay port range (start)")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={turnConfig.relay_port_begin}
              onChange={(event) =>
                updateTurn({ relay_port_begin: Number(event.target.value) || 0 })
              }
            />
          </label>
          <label className="field">
            <span>{t("Relay port range (end)")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={turnConfig.relay_port_end}
              onChange={(event) =>
                updateTurn({ relay_port_end: Number(event.target.value) || 0 })
              }
            />
          </label>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-3">
          <button
            className="btn-primary"
            disabled={busy || !props.config}
            onClick={() => void saveServer(false)}
          >
            {busy ? t("Saving…") : t("Save server entry config")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !props.config}
            onClick={() => void saveServer(true)}
          >
            {t("Save and restart backend service")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || !serverDirty}
            onClick={resetServer}
          >
            {t("Discard changes")}
          </button>
          <span className="text-xs text-ink-400">
            {t("\"Save and restart backend service\" is executed by the tray with administrator privileges, without a UAC prompt.")}
          </span>
        </div>
      </Card>
      ) : null}
    </div>
  );
}

/**
 * OpenWrt 管理界面的登录验证开关。
 *
 * 只在浏览器（OpenWrt Web 版）显示——桌面/移动端没有内嵌 Web 界面，也就
 * 没有这套登录。关闭后刷新页面即不再要求登录（会话同时作废）。
 */
function AuthCard(props: {
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [initialized, setInitialized] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (isTauri()) return;
    let alive = true;
    routerApi
      .settings()
      .then((settings) => {
        if (!alive) return;
        setEnabled(settings.auth_enabled);
        setInitialized(settings.auth_initialized);
      })
      .catch(() => {
        if (alive) setEnabled(null);
      });
    return () => {
      alive = false;
    };
  }, []);

  if (isTauri() || enabled === null) return null;

  const toggle = async (next: boolean) => {
    setBusy(true);
    try {
      await authApi.setEnabled(next);
      setEnabled(next);
      props.onMessage(
        "ok",
        next ? t("Login verification enabled: you will be taken to the login page after refreshing") : t("Login verification disabled"),
      );
    } catch (reason) {
      props.onMessage(
        "error",
        reason instanceof Error ? reason.message : String(reason),
      );
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title={t("Login Authentication")}
      hint={t("Require signing in to open the admin console; a forgotten password can be reset with the recovery code")}
      icon="lock"
    >
      <label className="flex cursor-pointer items-start gap-2 text-sm text-ink-800">
        <input
          type="checkbox"
          className="mt-0.5"
          checked={enabled}
          disabled={busy || (!initialized && !enabled)}
          onChange={(event) => void toggle(event.target.checked)}
        />
        <span>
          {t("Enable login verification")}
          <span className="mt-1 block text-xs leading-5 text-ink-500">
            {initialized
              ? t("Admin account configured: disabling no longer requires sign-in, and it can be re-enabled at any time.")
              : t("No account set yet: enabling will guide you through setting a username and password and generating a recovery code on first access.")}
          </span>
        </span>
      </label>
      {enabled ? (
        <button
          type="button"
          className="btn-ghost mt-3"
          onClick={() => {
            // 登出后整页重载：让顶层闸门重新探测一次登录状态。
            void authApi.logout().finally(() => window.location.reload());
          }}
        >
          {t("Sign out")}
        </button>
      ) : null}
    </Card>
  );
}
