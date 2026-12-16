import { useEffect, useMemo, useState } from "react";

import { api } from "../api";
import { confirmDialog, openExternalUrl } from "../platform";
import type {
  BandwidthRate,
  CustomServer,
  DaemonStatus,
  PublishService,
  ServerEntry,
} from "../types";
import Served from "./Served";
import { Card, OnlineDot, Pager, Segmented, StateBadge, usePaged } from "./ui";
import { t } from "../i18n";
import { publishProtoOptions, isWebProto, webDefaultPort, type PublishProto } from "../publishProto";

interface Latency {
  peerId: string;
  ms: number | null;
}


interface PublishForm {
  name: string;
  proto: PublishProto;
  localaddr: string;
  localport: string;
  target: string;
  remoteport: string;
  /** 自定义域名（逗号/换行分隔，仅 HTTP/HTTPS）。 */
  customDomains: string;
}

const EMPTY_FORM: PublishForm = {
  name: "",
  proto: "tcp",
  localaddr: "127.0.0.1",
  localport: "",
  target: "",
  remoteport: "0",
  customDomains: "",
};

/** 数字输入 → 整数（非法/空返回 0）。 */
function numberValue(text: string): number {
  const value = Number.parseInt(text.trim(), 10);
  return Number.isFinite(value) ? value : 0;
}

/** 速率文本：0 显示 "—"，其余按 KB/s / MB/s。 */
function formatRate(value: number): string {
  if (!value) return "—";
  if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(1)} MB/s`;
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB/s`;
  return `${value} B/s`;
}

/** 发布目标的可读地址：域名 > IPv4 > IPv6 > Peer ID。 */
function addressOf(server: ServerEntry | undefined, peerId: string): string {
  if (!server) return peerId;
  return server.domain || server.addr4 || server.addr6 || peerId;
}

/**
 * 发布页：把**本机服务**发布到某个 Server 节点，由那台服务器开一个对外
 * 入口（TCP/UDP 为 `<服务器地址>:<入口端口>`；HTTP/HTTPS 为
 * `<cname>.<base_domain>` 泛域名）。
 *
 * 三块内容：
 * - 我的发布服务：增/改/删/停止/启动；成功显示对外地址+端口，失败显示原因；
 * - 发布目标：在线的 Server 节点（可测速、一键填入发布表单）；
 * - 不活动目标（默认折叠）+ 自定义服务器管理。
 *
 * 所有列表分页（页大小来自 `[Gui] page_size`）。
 */
export default function Publish(props: {
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
  pageSize: number;
  /** 顶栏"速度反馈"开关：开启时才轮询并显示发布服务的实时速率。 */
  speedFeedback: boolean;
  /** 服务器模式额外提供"经我发布"视图。 */
  serverMode: boolean;
  /** `[Publish] enabled`：关闭后模块彻底停用，这里只提示去设置启用。 */
  publishEnabled: boolean;
  /** `[Publish] show_advanced_protocols`：是否在协议列表里露出 WS/WSS。 */
  showAdvancedProtocols: boolean;
}) {
  const [pane, setPane] = useState<"mine" | "served">("mine");
  const [services, setServices] = useState<PublishService[]>([]);
  const [rates, setRates] = useState<Record<string, BandwidthRate>>({});
  const [servers, setServers] = useState<ServerEntry[]>([]);
  const [custom, setCustom] = useState<CustomServer[]>([]);
  const [latencies, setLatencies] = useState<Record<string, number | null>>({});
  const [measuring, setMeasuring] = useState(false);
  const [form, setForm] = useState<PublishForm>(EMPTY_FORM);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [formError, setFormError] = useState("");
  const [busy, setBusy] = useState(false);
  const [inactiveOpen, setInactiveOpen] = useState(false);
  const [customPeer, setCustomPeer] = useState("");
  const [customLabel, setCustomLabel] = useState("");
  /** 本机 Peer ID：Server 模式下可选自己（= 本地端口转发）。 */
  const [localPeerId, setLocalPeerId] = useState("");
  /** 本机绑定账号（可为空）；用于筛选“本人名下”的 Server 节点。 */
  const [account, setAccount] = useState("");
  /** Server 模式下的本机对外地址：发布到本机时没有远端 Server 条目可查。 */
  const [selfServer, setSelfServer] = useState<DaemonStatus["server"]>(null);

  const applyStatus = (status: DaemonStatus) => {
    setLocalPeerId(status.peer_id || "");
    setAccount(status.account || "");
    setSelfServer(status.server ?? null);
  };

  useEffect(() => {
    let cancelled = false;
    void api
      .status()
      .then((status) => {
        if (!cancelled) applyStatus(status);
      })
      .catch(() => {
        /* 守护进程未就绪时留空；提交仍由后端兜底校验。 */
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const reload = async () => {
    try {
      const result = await api.publishServices();
      setServices(
        [...result.services].sort((left, right) => right.updated_at - left.updated_at),
      );
    } catch (error) {
      props.onMessage("error", String(error));
    }
    try {
      const result = await api.servers();
      setServers(result.servers);
    } catch {
      // Server 节点列表要走控制面中转，个别部署查不到（或超时）是常态。
      setServers([]);
    }
    try {
      const result = await api.customServers();
      setCustom(result.servers);
    } catch (error) {
      props.onMessage("error", String(error));
    }
    if (props.speedFeedback) {
      try {
        const result = await api.bandwidthRates();
        const map: Record<string, BandwidthRate> = {};
        for (const item of result.services) map[item.service_id] = item;
        setRates(map);
      } catch {
        // 统计未开启/刚启动：保持空映射。
      }
    }
  };

  /** 逐轮测速（并发 4）：不可达目标会等 3 秒，别一次全打出去把 IPC 挤满。 */
  const measure = async (targets: string[]) => {
    const unique = [...new Set(targets)];
    if (unique.length === 0) return;
    setMeasuring(true);
    const queue = [...unique];
    const results: Latency[] = [];
    const workers = Array.from({ length: Math.min(4, queue.length) }, async () => {
      for (;;) {
        const peerId = queue.shift();
        if (!peerId) return;
        try {
          const result = await api.measureLatency(peerId);
          results.push({ peerId, ms: result.latency_ms });
        } catch {
          results.push({ peerId, ms: null });
        }
      }
    });
    await Promise.all(workers);
    setLatencies((current) => {
      const next = { ...current };
      for (const item of results) next[item.peerId] = item.ms;
      return next;
    });
    setMeasuring(false);
  };

  useEffect(() => {
    void reload();
    // 发布状态（申请入口/被拒）是异步的：列表自己轮询，不用手动刷新。
    const timer = window.setInterval(() => void reload(), 3000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.speedFeedback]);

  /** 手动刷新目标列表：重新拉本机状态、Server 节点和自定义目标。 */
  const refreshTargets = async () => {
    try {
      applyStatus(await api.status());
    } catch {
      /* 守护进程暂不可用时保留旧目标，reload 仍会尝试。 */
    }
    await reload();
  };

  const currentAccount = useMemo(() => {
    if (account) return account;
    // 未登录时用本机 Server 记录上的账号，避免把本人节点全部过滤掉。
    return servers.find((server) => server.peer_id === localPeerId)?.account ?? "";
  }, [account, servers, localPeerId]);

  /**
   * Server 模式下的“本机”目标条目：即使服务端列表查不到（信令未连通），
   * 也应能选自己——本机发布走本地转发，不依赖信令在线状态。
   */
  const selfEntry = useMemo<ServerEntry | null>(() => {
    if (!props.serverMode || !localPeerId) return null;
    const known = servers.find((server) => server.peer_id === localPeerId);
    return {
      peer_id: localPeerId,
      online: true,
      addr4: known?.addr4 || selfServer?.addr4 || "",
      addr6: known?.addr6 || selfServer?.addr6 || "",
      domain: known?.domain || selfServer?.domain || "",
      port_range_begin:
        known?.port_range_begin ?? selfServer?.port_range_begin ?? undefined,
      port_range_end: known?.port_range_end ?? selfServer?.port_range_end ?? undefined,
      account: known?.account || currentAccount,
    };
  }, [props.serverMode, localPeerId, servers, selfServer, currentAccount]);

  const onlineServers = useMemo(() => {
    const list = servers.filter(
      (server) =>
        server.online &&
        // Server 模式下本机也可以作为发布目标：等价本地端口转发，
        // HTTP/HTTPS 由本机泛域名入口直接回源。普通客户端仍排除自己。
        (server.peer_id !== localPeerId || props.serverMode) &&
        (server.account === "system_server" ||
          (currentAccount !== "" && server.account === currentAccount)),
    );
    if (!selfEntry) return list;
    const index = list.findIndex((server) => server.peer_id === localPeerId);
    if (index >= 0) {
      const next = [...list];
      next[index] = selfEntry;
      return next;
    }
    return [selfEntry, ...list];
  }, [servers, localPeerId, currentAccount, props.serverMode, selfEntry]);

  // 首次拿到在线目标后自动测一轮（只针对在线目标；已测过就不再自动打）。
  useEffect(() => {
    if (onlineServers.length === 0) return;
    if (Object.keys(latencies).length > 0) return;
    // 本机不走 P2P，没有可测的通道延迟。
    void measure(
      onlineServers
        .map((server) => server.peer_id)
        .filter((peerId) => peerId !== localPeerId),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onlineServers]);

  const inactiveServers = useMemo(
    () =>
      servers.filter(
        (server) =>
          !server.online &&
          // 本机发布不依赖信令在线状态：Server 模式下不要把它列进“不活动目标”。
          (server.peer_id !== localPeerId || !props.serverMode),
      ),
    [servers, localPeerId, props.serverMode],
  );
  const serverById = useMemo(() => {
    const map = new Map<string, ServerEntry>();
    for (const server of servers) map.set(server.peer_id, server);
    return map;
  }, [servers]);

  const servicePager = usePaged(services, props.pageSize);
  const targetPager = usePaged(onlineServers, props.pageSize);
  const inactivePager = usePaged(inactiveServers, props.pageSize);
  const customPager = usePaged(custom, props.pageSize);

  const resetForm = () => {
    setForm(EMPTY_FORM);
    setEditingId(null);
    setFormError("");
  };

  const startEdit = (service: PublishService) => {
    setEditingId(service.id);
    setFormError("");
    setForm({
      name: service.name,
      proto: (isWebProto(service.proto) ? service.proto : service.proto === "udp" ? "udp" : "tcp") as PublishProto,
      localaddr: service.localaddr,
      localport: String(service.localport),
      target: service.remotepeerid,
      remoteport: String(service.remoteport),
      customDomains: (service.custom_domains ?? []).join(", "),
    });
  };

  const submit = async () => {
    setFormError("");
    if (!form.name.trim()) {
      setFormError(t("Please enter a service name (the name the peer sees)"));
      return;
    }
    const localport = numberValue(form.localport);
    if (localport <= 0 || localport > 65535) {
      setFormError(t("The local port must be between 1 and 65535"));
      return;
    }
    if (!form.target.trim()) {
      setFormError(t("Please choose a publishing target (a Server node)"));
      return;
    }
    // 目标是本机 = 本地端口转发（Server 模式允许）。后端会再校验本进程
    // 是否具备 Server 节点能力，普通客户端仍会被拒绝。
    const payload = {
      name: form.name.trim(),
      proto: form.proto,
      localaddr: form.localaddr.trim() || "127.0.0.1",
      localport,
      remotepeerid: form.target.trim(),
      // Web 发布由 Server 自动分配回环后端与泛域名，入口端口固定为 0。
      remoteport: isWebProto(form.proto)
        ? 0
        : Math.max(0, Math.min(65535, numberValue(form.remoteport))),
      // 只有 HTTP/HTTPS 接受自定义域名；后端会再归一化并校验冲突。
      domains: isWebProto(form.proto)
        ? form.customDomains
            .split(/[\s,，]+/)
            .map((value) => value.trim())
            .filter(Boolean)
        : [],
    };
    setBusy(true);
    try {
      if (editingId) {
        await api.updatePublishService({ id: editingId, ...payload });
        props.onMessage("ok", t("Publishing service updated; republishing…"));
      } else {
        await api.addPublishService(payload);
        props.onMessage("ok", t("Publish request submitted; the address and port will appear once the entry is ready"));
      }
      resetForm();
      await reload();
    } catch (error) {
      setFormError(String(error));
    } finally {
      setBusy(false);
    }
  };

  const toggleEnabled = async (service: PublishService) => {
    setBusy(true);
    try {
      await api.setPublishServiceEnabled(service.id, service.disabled);
      props.onMessage(
        "ok",
        service.disabled ? t("Connected (publishing resumed)") : t("Disconnected (publishing stopped)"),
      );
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  /** 卡在"正在发布"时强制重试：清空状态与错误，立即重新走一轮发布。 */
  const retry = async (service: PublishService) => {
    setBusy(true);
    try {
      await api.setPublishServiceEnabled(service.id, true);
      props.onMessage("ok", t("Publishing restarted; the address and port will appear once the entry is ready"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (service: PublishService) => {
    const ok = await confirmDialog(t("Delete the publishing service \"{name}\"?", { name: service.name }));
    if (!ok) return;
    setBusy(true);
    try {
      await api.deletePublishService(service.id);
      props.onMessage("ok", t("Publishing service deleted"));
      if (editingId === service.id) resetForm();
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy(false);
    }
  };

  const fillTarget = (peerId: string) => {
    setForm((current) => ({ ...current, target: peerId }));
    props.onMessage("info", t("Publishing target {peerId} selected; fill in the local port to publish", { peerId }));
  };

  const addCustom = async () => {
    if (!customPeer.trim()) return;
    try {
      await api.addCustomServer(customPeer.trim(), customLabel.trim());
      props.onMessage("ok", t("Custom server added"));
      setCustomPeer("");
      setCustomLabel("");
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const removeCustom = async (peerId: string) => {
    try {
      await api.removeCustomServer(peerId);
      props.onMessage("ok", t("Deleted"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  /** 发布成功后的对外地址；未就绪时返回 null（由状态/错误说明原因）。 */
  const publishedAddress = (service: PublishService): string | null => {
    if (service.disabled || service.state !== "Connected") {
      return null;
    }
    if (isWebProto(service.proto)) {
      if (!service.cname || !service.domain) return null;
      // 非 80/443 部署（例如 gzserver 用 8080/8443）必须带上端口。
      const webPort = service.web_port ?? 0;
      const defaultPort = webDefaultPort(service.proto);
      const suffix = webPort > 0 && webPort !== defaultPort ? `:${webPort}` : "";
      return `${service.proto}://${service.cname}.${service.domain}${suffix}`;
    }
    if (service.remoteport <= 0) return null;
    return `${addressOf(serverFor(service.remotepeerid), service.remotepeerid)}:${service.remoteport}`;
  };

  /** HTTP/HTTPS 的访问地址：用系统浏览器打开（桌面端 Tauri，Web 版新标签页）。 */
  const openAddress = async (address: string) => {
    try {
      await openExternalUrl(address);
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  /** 自定义域名的完整访问地址（端口规则与泛域名一致）。 */
  const customDomainUrls = (service: PublishService): string[] => {
    if (!isWebProto(service.proto)) return [];
    const webPort = service.web_port ?? 0;
    const defaultPort = webDefaultPort(service.proto);
    const suffix = webPort > 0 && webPort !== defaultPort ? `:${webPort}` : "";
    return (service.custom_domains ?? [])
      .filter(Boolean)
      .map((domain) => `${service.proto}://${domain}${suffix}`);
  };

  /** 目标 Server 条目：本机发布没有远端记录时用运行期地址兜底。 */
  const serverFor = (peerId: string): ServerEntry | undefined =>
    serverById.get(peerId) ??
    (peerId === localPeerId && selfEntry ? selfEntry : undefined);

  /** 未拿到地址时的原因/进度说明（失败优先显示对端给的原文）。 */
  const statusText = (service: PublishService): { text: string; tone: "error" | "warn" | "muted" } => {
    if (service.disabled) {
      return { text: t("Stopped (no longer publishing to the server)"), tone: "muted" };
    }
    if (service.last_error) {
      return { text: t("Failure reason: {error}", { error: service.last_error }), tone: "error" };
    }
    switch (service.state) {
      case "InvalidTarget":
        return { text: t("The target node is not a Server type and cannot be published to"), tone: "error" };
      case "PeerOffline":
        return { text: t("The target server is offline; it will republish automatically when it comes online"), tone: "warn" };
      case "Blacklisted":
        return { text: t("The target is not allowed by this machine's access policy (blacklist/whitelist)"), tone: "error" };
      case "BlacklistRejected":
        return { text: t("Blocked by the target server; publishing was rejected"), tone: "error" };
      case "AccessDenied":
        return { text: t("The target server's access policy rejected the publish (whitelist/blacklist)"), tone: "error" };
      case "AuthFailed":
        return { text: t("The peer rejected the publish (authentication failed)"), tone: "error" };
      case "Connected":
        return isWebProto(service.proto)
          ? { text: t("Connected; waiting for the server to assign a wildcard domain…"), tone: "warn" }
          : { text: t("Connected; waiting for the server to assign an entry port…"), tone: "warn" };
      default:
        return { text: t("Publishing; \"server address:port\" will appear here once the entry is ready"), tone: "warn" };
    }
  };

  const paneSwitch = props.serverMode ? (
    <Segmented
      value={pane}
      options={[
        { value: "mine", label: "My Publishing" },
        { value: "served", label: "Published via Me" },
      ]}
      onChange={setPane}
    />
  ) : null;

  const disabledBanner = props.publishEnabled ? null : (
    <div className="rounded-xl border border-bad/30 bg-bad-soft px-4 py-3 text-sm text-bad">
      {t("Tunneling (publishing) is disabled in Settings → Core Modules; enable it and restart the backend service before you can publish/receive services here.")}
    </div>
  );

  if (props.serverMode && pane === "served") {
    return (
      <div className="space-y-4">
        {paneSwitch}
        {disabledBanner}
        <Served
          speedFeedback={props.speedFeedback}
          pageSize={props.pageSize}
          onMessage={props.onMessage}
        />
      </div>
    );
  }

  return (
    <div className="space-y-4">
      {paneSwitch}
      {disabledBanner}
      <Card
        title={editingId ? t("Edit Publishing Service") : t("Publish a New Service")}
        hint={t("Map a local port to a Server node's public entry; the limit follows the UserPolicy sent by the Web Server (no_user policy for unbound users)")}
        actions={
          editingId ? (
            <button className="btn-ghost" onClick={resetForm}>
              {t("Cancel editing")}
            </button>
          ) : null
        }
      >
        <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
          <label className="field">
            <span>{t("Service name")}</span>
            <input
              className="input"
              value={form.name}
              placeholder={t("e.g. Company website / Remote Desktop")}
              onChange={(event) => setForm({ ...form, name: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Protocol")}</span>
            <select
              className="input"
              value={form.proto}
              onChange={(event) =>
                setForm({ ...form, proto: event.target.value as PublishProto })
              }
            >
              {publishProtoOptions(props.showAdvancedProtocols, form.proto).map((proto) => {
                const labels: Record<PublishProto, string> = {
                  tcp: "TCP",
                  udp: "UDP",
                  http: t("HTTP (wildcard domain)"),
                  https: t("HTTPS (wildcard domain)"),
                  ws: t("WS (wildcard domain)"),
                  wss: t("WSS (wildcard domain)"),
                };
                return (
                  <option key={proto} value={proto}>
                    {labels[proto]}
                  </option>
                );
              })}
            </select>
          </label>
          <label className="field">
            <span>{t("Local address")}</span>
            <input
              className="input font-mono"
              value={form.localaddr}
              placeholder="127.0.0.1"
              onChange={(event) => setForm({ ...form, localaddr: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{isWebProto(form.proto) ? t("Local service port (Web protocols)") : t("Local port")}</span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={form.localport}
              placeholder={t("e.g. 8080")}
              onChange={(event) => setForm({ ...form, localport: event.target.value })}
            />
          </label>
          <label className="field">
            <span>{t("Publishing target (Server node Peer ID)")}</span>
            <input
              className="input font-mono"
              list="publish-targets"
              value={form.target}
              placeholder={t("Choose an online Server or paste a Peer ID")}
              onChange={(event) => setForm({ ...form, target: event.target.value })}
            />
            <datalist id="publish-targets">
              {onlineServers.map((server) => (
                <option key={server.peer_id} value={server.peer_id}>
                  {addressOf(server, server.peer_id)}
                </option>
              ))}
            </datalist>
          </label>
          <label className="field">
            <span>
              {isWebProto(form.proto)
                ? t("Access domain (generated automatically by the server)")
                : t("Entry port (0 = assigned by the server)")}
            </span>
            <input
              className="input font-mono"
              inputMode="numeric"
              value={isWebProto(form.proto) ? "0" : form.remoteport}
              placeholder="0"
              disabled={isWebProto(form.proto)}
              onChange={(event) => setForm({ ...form, remoteport: event.target.value })}
            />
          </label>
          {isWebProto(form.proto) ? (
            <label className="field md:col-span-2 xl:col-span-3">
              <span>{t("Custom domains (optional, comma-separated)")}</span>
              <input
                className="input font-mono"
                value={form.customDomains}
                placeholder="www.example.com, app.example.com"
                onChange={(event) => setForm({ ...form, customDomains: event.target.value })}
              />
            </label>
          ) : null}
        </div>
        {isWebProto(form.proto) ? (
          <p className="mt-3 rounded-xl border border-indigo-500/30 bg-indigo-950/30 px-3 py-2 text-xs leading-6 text-brand-700">
            {t("HTTP/HTTPS publishing does not need a public port: the server generates a unique ")}
            <code className="mx-1 rounded-xl bg-white px-1">{t("<5-char code>.<base_domain>")}</code>
            {t(" domain and reverse-proxies 80/443 to the local service port you fill in. TLS seen by the browser is terminated by the server; whether the local port is plain HTTP (e.g. 8080) or HTTPS (e.g. 8443) is detected automatically on first access.")}
            <br />
            {t("Custom domains: point your own domain (CNAME) to the server wildcard root; the server routes by Host. You manage DNS and the certificate for your domain yourself. Domains must be unique on that server.")}
          </p>
        ) : null}
        {localPeerId && form.target.trim() === localPeerId ? (
          <p className="mt-3 rounded-xl border border-ok/30 bg-ok-soft px-3 py-2 text-xs leading-6 text-ok">
            {t("The target is this machine: the entry forwards directly to the local service (local port forwarding, no P2P tunnel). HTTP/HTTPS is served by this machine's own wildcard entry.")}
          </p>
        ) : null}
        {formError ? (
          <p className="mt-3 rounded-xl border border-bad/20 bg-bad-soft px-3 py-2 text-xs text-bad">
            {t("Publish failed: {error}", { error: formError })}
          </p>
        ) : null}
        <div className="mt-3 flex flex-wrap items-center gap-2">
          <button
            className="btn-primary"
            disabled={busy}
            onClick={() => void submit()}
          >
            {busy ? t("Submitting…") : editingId ? t("Save and republish") : t("Start publishing")}
          </button>
          <button
            className="btn-ghost"
            disabled={busy || measuring}
            onClick={() => void refreshTargets()}
          >
            {t("Refresh targets")}
          </button>
          {!editingId ? (
            <button className="btn-ghost" onClick={resetForm}>
              {t("Clear")}
            </button>
          ) : null}
          <span className="text-xs text-ink-400">
            {t("Tip: click \"Publish with this\" under \"Publishing Targets\" below to fill in the Peer ID automatically.")}
          </span>
        </div>
      </Card>

      <Card title={t("My Publishing Services")} hint={t("Shows the public access address once publishing succeeds; failures show the reason")}>
        {services.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No publishing services yet. Create one with the form above.")}</p>
        ) : (
          <>
            <ul className="divide-y divide-line">
              {servicePager.slice.map((service) => {
                const address = publishedAddress(service);
                const target = addressOf(serverFor(service.remotepeerid), service.remotepeerid);
                const rate = rates[service.id];
                return (
                  <li key={service.id} className="py-3">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sm font-medium text-ink-900">{service.name}</span>
                      <StateBadge state={service.state} disabled={service.disabled} />
                      <span className="font-mono text-xs text-ink-700">
                        {service.remotepeerid}
                      </span>
                      <span className="tag bg-muted text-ink-500 uppercase">{service.proto}</span>
                      <span className="font-mono text-xs">
                        {address ? (
                          isWebProto(service.proto) ? (
                            <button
                              className="text-ok underline decoration-dotted underline-offset-2 hover:text-brand-600"
                              title={t("Open in the system browser")}
                              onClick={() => void openAddress(address)}
                            >
                              {t("Access address: {address}", { address })}
                            </button>
                          ) : (
                            <span className="text-ok">{t("Access address: {address}", { address })}</span>
                          )
                        ) : (
                          <span className="text-ink-400">{service.disabled ? t("Disconnected") : t("Waiting for the server to assign an entry")}</span>
                        )}
                      </span>
                      {customDomainUrls(service).length ? (
                        <span className="flex flex-wrap items-center gap-2 font-mono text-xs">
                          {customDomainUrls(service).map((url) => (
                            <button
                              key={url}
                              className="text-brand-600 underline decoration-dotted underline-offset-2"
                              title={t("Custom domain")}
                              onClick={() => void openAddress(url)}
                            >
                              {url}
                            </button>
                          ))}
                        </span>
                      ) : null}
                      {props.speedFeedback ? (
                        <span className="font-mono text-xs text-ink-700">
                          ↑ {formatRate(rate?.up ?? 0)} ↓ {formatRate(rate?.down ?? 0)}
                        </span>
                      ) : null}
                      <div className="ml-auto flex gap-1">
                        {address ? (
                          <button
                            className="btn-danger px-2 py-1 text-xs"
                            disabled={busy}
                            onClick={() => void toggleEnabled(service)}
                          >
                            {t("Disconnect")}
                          </button>
                        ) : (
                          <>
                            {!service.disabled ? (
                              <button
                                className="btn-ghost px-2 py-1 text-xs"
                                disabled={busy}
                                onClick={() => void retry(service)}
                              >
                                {t("Retry")}
                              </button>
                            ) : null}
                            <button
                              className="btn-primary px-2 py-1 text-xs"
                              disabled={busy}
                              onClick={() => void toggleEnabled(service)}
                            >
                              {t("Connect")}
                            </button>
                          </>
                        )}
                        <button
                          className="btn-ghost px-2 py-1 text-xs"
                          onClick={() => startEdit(service)}
                        >
                          {t("Edit")}
                        </button>
                        <button
                          className="btn-ghost px-2 py-1 text-xs"
                          disabled={busy}
                          onClick={() => void remove(service)}
                        >
                          {t("Delete")}
                        </button>
                      </div>
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs">
                      <span className="font-mono text-ink-400">
                        {service.localaddr}:{service.localport} → {target}
                      </span>
                      {address ? null : (
                        <span
                          className={
                            statusText(service).tone === "error"
                              ? "text-bad"
                              : statusText(service).tone === "warn"
                                ? "text-warn"
                                : "text-ink-400"
                          }
                        >
                          {statusText(service).text}
                        </span>
                      )}
                    </div>
                  </li>
                );
              })}
            </ul>
            <Pager
              page={servicePager.page}
              pageCount={servicePager.pageCount}
              total={servicePager.total}
              pageSize={servicePager.pageSize}
              onChange={servicePager.setPage}
            />
          </>
        )}
      </Card>

      <Card
        title={t("Publishing Targets")}
        hint={t("Online Server nodes; latency is a real data-plane round trip, and unreachable ones show \"Unreachable\"")}
        actions={
          <div className="flex items-center gap-2">
            <button
              className="btn-ghost"
              disabled={measuring}
              onClick={() => void refreshTargets()}
            >
              {t("Refresh")}
            </button>
            <button
              className="btn-ghost"
              disabled={measuring || onlineServers.length === 0}
              onClick={() =>
                void measure(
                  onlineServers
                    .map((server) => server.peer_id)
                    .filter((peerId) => peerId !== localPeerId),
                )
              }
            >
              {measuring ? t("Measuring…") : t("Re-measure")}
            </button>
          </div>
        }
      >
        {onlineServers.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No available Server nodes.")}</p>
        ) : (
          <>
            <ul className="divide-y divide-line">
              {targetPager.slice.map((server) => {
                const ms = latencies[server.peer_id];
                const isSelf = server.peer_id === localPeerId;
                return (
                  <li key={server.peer_id} className="flex flex-wrap items-center gap-2 py-2">
                    <OnlineDot online={server.online} />
                    <span className="font-mono text-sm text-ink-800">{server.peer_id}</span>
                    {isSelf ? (
                      <span className="tag bg-ok-soft text-ok">
                        {t("This machine (local forwarding)")}
                      </span>
                    ) : null}
                    <span className="text-xs text-ink-400">
                      {addressOf(server, server.peer_id)}
                    </span>
                    {server.account ? (
                      <span className="tag bg-muted text-ink-500">{server.account}</span>
                    ) : null}
                    {server.port_range_begin ? (
                      <span className="tag bg-brand-50 text-brand-600">
                        {t("Ports {begin}-{end}", { begin: server.port_range_begin, end: server.port_range_end })}
                      </span>
                    ) : null}
                    <span className="ml-auto font-mono text-xs text-ink-700">
                      {isSelf
                        ? "—"
                        : ms === undefined
                          ? "—"
                          : ms === null
                            ? t("Unreachable")
                            : `${ms} ms`}
                    </span>
                    <button
                      className="btn-ghost px-2 py-1 text-xs"
                      onClick={() => fillTarget(server.peer_id)}
                    >
                      {t("Publish with this")}
                    </button>
                  </li>
                );
              })}
            </ul>
            <Pager
              page={targetPager.page}
              pageCount={targetPager.pageCount}
              total={targetPager.total}
              pageSize={targetPager.pageSize}
              onChange={targetPager.setPage}
            />
          </>
        )}

        {inactiveServers.length > 0 ? (
          <div className="mt-4 border-t border-line pt-3">
            <button
              className="flex w-full items-center gap-2 text-left text-xs text-ink-500 hover:text-ink-800"
              onClick={() => setInactiveOpen((open) => !open)}
            >
              <span className="font-mono">{inactiveOpen ? "▾" : "▸"}</span>
              {t("Inactive publishing targets ({count})", { count: inactiveServers.length })}
              <span className="text-ink-400">{t("— collapsed by default to avoid clutter")}</span>
            </button>
            {inactiveOpen ? (
              <>
                <ul className="mt-2 divide-y divide-line">
                  {inactivePager.slice.map((server) => (
                    <li
                      key={server.peer_id}
                      className="flex items-center gap-2 py-1.5 text-sm text-ink-500"
                    >
                      <OnlineDot online={false} />
                      <span className="font-mono">{server.peer_id}</span>
                      <span className="text-xs text-ink-400">
                        {addressOf(server, server.peer_id)}
                      </span>
                      <span className="ml-auto font-mono text-xs text-ink-400">{t("Offline")}</span>
                    </li>
                  ))}
                </ul>
                <Pager
                  page={inactivePager.page}
                  pageCount={inactivePager.pageCount}
                  total={inactivePager.total}
                  pageSize={inactivePager.pageSize}
                  onChange={inactivePager.setPage}
                />
              </>
            ) : null}
          </div>
        ) : null}
      </Card>

      <Card title={t("Custom Servers")} hint={t("Manually maintain publishing targets (usually also Server-type nodes)")}>
        <div className="flex flex-wrap items-end gap-2">
          <label className="field w-52">
            <span>Peer ID</span>
            <input
              className="input font-mono"
              value={customPeer}
              placeholder="a20001"
              onChange={(event) => setCustomPeer(event.target.value.trim())}
            />
          </label>
          <label className="field w-52">
            <span>{t("Label")}</span>
            <input
              className="input"
              value={customLabel}
              placeholder={t("Company server room")}
              onChange={(event) => setCustomLabel(event.target.value)}
            />
          </label>
          <button
            className="btn-primary"
            disabled={customPeer.length === 0}
            onClick={() => void addCustom()}
          >
            {t("Add")}
          </button>
        </div>

        {custom.length === 0 ? (
          <p className="mt-3 text-sm text-ink-400">{t("No custom servers yet.")}</p>
        ) : (
          <>
            <ul className="mt-3 divide-y divide-line">
              {customPager.slice.map((item) => (
                <li key={item.peer_id} className="flex items-center gap-3 py-2">
                  <span className="font-mono text-sm text-ink-800">{item.peer_id}</span>
                  <span className="text-xs text-ink-400">{item.label || "-"}</span>
                  <span className="ml-auto font-mono text-xs text-ink-700">
                    {latencies[item.peer_id] === undefined
                      ? "—"
                      : latencies[item.peer_id] === null
                        ? t("Unreachable")
                        : `${latencies[item.peer_id]} ms`}
                  </span>
                  <button
                    className="btn-ghost px-2 py-1 text-xs"
                    onClick={() => fillTarget(item.peer_id)}
                  >
                    {t("Fill as target")}
                  </button>
                  <button
                    className="btn-danger px-2 py-1 text-xs"
                    onClick={() => void removeCustom(item.peer_id)}
                  >
                    {t("Delete")}
                  </button>
                </li>
              ))}
            </ul>
            <Pager
              page={customPager.page}
              pageCount={customPager.pageCount}
              total={customPager.total}
              pageSize={customPager.pageSize}
              onChange={customPager.setPage}
            />
          </>
        )}
      </Card>
    </div>
  );
}
