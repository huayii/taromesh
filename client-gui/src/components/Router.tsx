// OpenWrt「路由功能」页（只在浏览器/OpenWrt Web 版出现）。
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";

import { routerApi } from "../api";
import { t } from "../i18n";
import { Card, EmptyState, OnlineDot, Segmented } from "./ui";
import type {
  RouterDhcpHost,
  RouterForward,
  RouterIfaceOption,
  RouterLanConfig,
  RouterPackage,
  RouterRoute,
  RouterScanResult,
  RouterSettings,
  RouterStatus,
  RouterWanConfig,
  RouterWifiIface,
} from "../types";

type Section =
  | "status"
  | "wan"
  | "lan"
  | "wifi"
  | "routes"
  | "forwards"
  | "dhcp"
  | "diag"
  | "terminal"
  | "packages"
  | "settings";

type Message = (kind: "ok" | "error" | "info", text: string) => void;

const SECTIONS: { key: Section; label: string }[] = [
  { key: "status", label: "Network Status" },
  { key: "wan", label: "WAN Settings" },
  { key: "lan", label: "LAN Settings" },
  { key: "wifi", label: "WiFi Settings" },
  { key: "routes", label: "Static Routes" },
  { key: "forwards", label: "Virtual Servers" },
  { key: "dhcp", label: "MAC Binding" },
  { key: "diag", label: "Network Diagnostics" },
  { key: "terminal", label: "Terminal" },
  { key: "packages", label: "Software Management" },
  { key: "settings", label: "Settings" },
];

function fmtUptime(seconds: number): string {
  if (!seconds) return "—";
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const parts = [days ? t("{days} d", { days }) : "", hours ? t("{hours} h", { hours }) : "", t("{minutes} min", { minutes })];
  return parts.filter(Boolean).join(" ");
}

function fmtBytes(bytes: number): string {
  if (!bytes) return "—";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let index = 0;
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024;
    index += 1;
  }
  return `${value.toFixed(value >= 10 || index === 0 ? 0 : 1)} ${units[index]}`;
}

function errorText(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason);
}

/** 简单的异步数据钩子：加载中/错误/数据 + 手动刷新。 */
function useAsync<T>(loader: () => Promise<T>, deps: unknown[] = []) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const loaderRef = useRef(loader);
  loaderRef.current = loader;

  const reload = useCallback(async () => {
    setLoading(true);
    setError("");
    try {
      setData(await loaderRef.current());
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  return { data, error, loading, reload, setData };
}

export default function RouterPage({ onMessage }: { onMessage: Message }) {
  const [section, setSection] = useState<Section>("status");

  return (
    <div>
      <div className="mb-4 flex flex-wrap gap-2">
        {SECTIONS.map((item) => (
          <button
            key={item.key}
            type="button"
            className={`rounded-xl px-3 py-1.5 text-xs font-medium transition ${
              section === item.key
                ? "bg-brand-600 text-white shadow-sm"
                : "bg-white text-ink-600 hover:bg-brand-50 hover:text-brand-700"
            }`}
            onClick={() => setSection(item.key)}
          >
            {t(item.label)}
          </button>
        ))}
      </div>

      {section === "status" ? (
        <StatusSection onMessage={onMessage} />
      ) : section === "wan" ? (
        <WanSection onMessage={onMessage} />
      ) : section === "lan" ? (
        <LanSection onMessage={onMessage} />
      ) : section === "wifi" ? (
        <WifiSection onMessage={onMessage} />
      ) : section === "routes" ? (
        <RoutesSection onMessage={onMessage} />
      ) : section === "forwards" ? (
        <ForwardsSection onMessage={onMessage} />
      ) : section === "dhcp" ? (
        <DhcpHostsSection onMessage={onMessage} />
      ) : section === "diag" ? (
        <DiagSection onMessage={onMessage} />
      ) : section === "terminal" ? (
        <TerminalSection onMessage={onMessage} />
      ) : section === "packages" ? (
        <PackagesSection onMessage={onMessage} />
      ) : (
        <SettingsSection onMessage={onMessage} />
      )}
    </div>
  );
}

// —— 网络状态 ——

function StatusSection(_props: { onMessage: Message }) {
  const { data, error, loading, reload } = useAsync<RouterStatus>(
    () => routerApi.status(),
    [],
  );

  // 轻量自动刷新（15 秒）：只看状态，不写配置。
  useEffect(() => {
    const timer = window.setInterval(() => void reload(), 15000);
    return () => window.clearInterval(timer);
  }, [reload]);

  if (error) return <Card title={t("Network Status")} icon="server"><ErrorBox text={error} onRetry={reload} /></Card>;
  if (!data) return <Card title={t("Network Status")} icon="server"><Hint text={loading ? t("Reading…") : t("No data")} /></Card>;

  return (
    <div className="space-y-4">
      <Card
        title={t("System Information")}
        hint={t("Router model, firmware and resource usage")}
        icon="server"
        actions={<button className="btn-ghost btn-sm" onClick={() => void reload()}>{t("Refresh")}</button>}
      >
        <dl className="grid grid-cols-2 gap-3 text-sm sm:grid-cols-3">
          <Info label={t("Model")} value={data.model || "—"} />
          <Info label={t("Firmware")} value={data.firmware || "—"} />
          <Info label={t("Uptime")} value={fmtUptime(data.uptime_secs)} />
          <Info
            label={t("Memory")}
            value={t("{available} available / {total}", { available: fmtBytes(data.memory.available), total: fmtBytes(data.memory.total) })}
          />
          <Info label={t("Load")} value={(data.load ?? []).map((n) => n.toFixed(2)).join(" / ") || "—"} />
          <Info label={t("Internet")} value={data.internet ? t("Connected") : t("Disconnected")} tone={data.internet ? "ok" : "bad"} />
        </dl>
      </Card>

      <div className="grid gap-4 lg:grid-cols-2">
        <IfaceCard
          title={t("WAN (external)")}
          status={data.wan}
          protoFallback={data.wan_config.proto}
          macFallback={data.wan_config.mac}
        />
        <IfaceCard
          title={t("LAN (internal)")}
          status={data.lan}
          protoFallback={data.lan_config.mode === "switch" ? "dhcp" : "static"}
          macFallback={data.lan_config.mac}
        />
      </div>

      <Card title={t("Wireless")} hint={t("Current status of each radio")} icon="wifi">
        {data.wifi.length === 0 ? (
          <EmptyState title={t("No wireless interfaces")} hint={t("This device may not have a WiFi module")} />
        ) : (
          <div className="space-y-2">
            {data.wifi.map((iface, index) => (
              <div
                key={`${iface.radio}-${iface.ifname}-${index}`}
                className="flex flex-wrap items-center gap-3 rounded-xl border border-line px-3 py-2 text-sm"
              >
                <OnlineDot online={iface.up && !iface.disabled} />
                <span className="font-medium text-ink-900">{iface.ssid || t("(not configured)")}</span>
                <span className="text-xs text-ink-500">
                  {iface.band === "5g" ? "5 GHz" : iface.band === "2g" ? "2.4 GHz" : iface.band}
                  {" · "}
                  {iface.mode === "sta" ? t("Repeater") : t("Wireless router")}
                </span>
                <span className="ml-auto font-mono text-xs text-ink-400">
                  {iface.disabled ? t("Disabled") : iface.encryption || t("Open network")}
                </span>
              </div>
            ))}
          </div>
        )}
      </Card>
    </div>
  );
}

function IfaceCard(props: {
  title: string;
  status: RouterStatus["wan"];
  protoFallback: string;
  macFallback: string;
}) {
  const { status } = props;
  return (
    <Card title={props.title} icon="tunnel">
      <dl className="grid grid-cols-2 gap-3 text-sm">
        <Info label={t("Status")} value={status.up ? t("Connected") : t("Disconnected")} tone={status.up ? "ok" : "bad"} />
        <Info label={t("Connection type")} value={status.proto || props.protoFallback || "—"} />
        <Info label={t("IP address")} value={status.ip || "—"} />
        <Info label={t("Subnet mask")} value={status.netmask || "—"} />
        <Info label={t("Gateway")} value={status.gateway || "—"} />
        <Info label="MAC" value={status.mac || props.macFallback || "—"} />
        <Info label="DNS" value={status.dns.join(", ") || "—"} span />
      </dl>
    </Card>
  );
}

function Info(props: { label: string; value: string; tone?: "ok" | "bad"; span?: boolean }) {
  return (
    <div className={props.span ? "col-span-2" : ""}>
      <dt className="text-xs text-ink-400">{props.label}</dt>
      <dd
        className={`mt-0.5 break-all font-mono text-[13px] ${
          props.tone === "ok" ? "text-ok" : props.tone === "bad" ? "text-bad" : "text-ink-800"
        }`}
      >
        {props.value}
      </dd>
    </div>
  );
}

// —— WAN ——

function WanSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<RouterWanConfig>(() => routerApi.wan(), []);
  const [form, setForm] = useState<RouterWanConfig | null>(null);
  // 宽带密码不走回显（后端也不返回），留空表示不修改。
  const [wanPassword, setWanPassword] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (data) setForm(data);
  }, [data]);

  if (error) return <Card title={t("WAN Settings")} icon="tunnel"><ErrorBox text={error} onRetry={reload} /></Card>;
  if (!form) return <Card title={t("WAN Settings")} icon="tunnel"><Hint text={t("Reading…")} /></Card>;

  const patch = (next: Partial<RouterWanConfig>) => setForm({ ...form, ...next });
  const submit = async () => {
    setBusy(true);
    try {
      await routerApi.saveWan({
        proto: form.proto,
        ipaddr: form.ipaddr,
        netmask: form.netmask,
        gateway: form.gateway,
        dns: form.dns,
        username: form.username,
        password: wanPassword,
      });
      props.onMessage("ok", t("WAN settings saved; the network is reloading"));
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card title={t("WAN Settings")} hint={t("Internet access method; the network will briefly drop after changes")} icon="tunnel">
      <div className="space-y-3">
        <label className="field">
          <span className="label">{t("Connection type")}</span>
          <Segmented
            value={form.proto}
            options={[
              { value: "dhcp", label: "DHCP (automatic)" },
              { value: "static", label: "Static IP" },
              { value: "pppoe", label: "PPPoE" },
            ]}
            onChange={(value) => patch({ proto: value })}
          />
        </label>

        {form.proto === "static" ? (
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label={t("IP address")} value={form.ipaddr} onChange={(value) => patch({ ipaddr: value })} placeholder="198.18.1.2" />
            <Field label={t("Subnet mask")} value={form.netmask} onChange={(value) => patch({ netmask: value })} placeholder="255.255.255.0" />
            <Field label={t("Gateway address")} value={form.gateway} onChange={(value) => patch({ gateway: value })} placeholder="198.18.1.1" />
            <Field label={t("DNS (space separated)")} value={form.dns} onChange={(value) => patch({ dns: value })} placeholder="1.1.1.1 8.8.8.8" />
          </div>
        ) : null}

        {form.proto === "pppoe" ? (
          <div className="grid gap-3 sm:grid-cols-2">
            <Field label={t("ISP account")} value={form.username} onChange={(value) => patch({ username: value })} placeholder={t("ISP account")} />
            <Field label={t("ISP password")} value={wanPassword} onChange={setWanPassword} type="password" placeholder={t("Leave empty to keep unchanged")} />
          </div>
        ) : null}

        <label className="field">
          <span className="label">{t("MAC address (read-only)")}</span>
          <input className="input bg-ink-50 font-mono" value={form.mac || data?.mac || "—"} readOnly />
        </label>

        <div className="flex gap-2">
          <button className="btn btn-primary" disabled={busy} onClick={() => void submit()}>
            {busy ? t("Saving…") : t("Save and apply settings")}
          </button>
          <button className="btn-ghost" disabled={busy} onClick={() => data && setForm(data)}>
            {t("Reset")}
          </button>
        </div>
      </div>
    </Card>
  );
}

// —— LAN ——

function LanSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<RouterLanConfig>(() => routerApi.lan(), []);
  const [form, setForm] = useState<RouterLanConfig | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (data) setForm(data);
  }, [data]);

  if (error) return <Card title={t("LAN Settings")} icon="mesh"><ErrorBox text={error} onRetry={reload} /></Card>;
  if (!form) return <Card title={t("LAN Settings")} icon="mesh"><Hint text={t("Reading…")} /></Card>;

  const patch = (next: Partial<RouterLanConfig>) => setForm({ ...form, ...next });
  const submit = async () => {
    setBusy(true);
    try {
      await routerApi.saveLan({
        mode: form.mode,
        ipaddr: form.ipaddr,
        netmask: form.netmask,
        gateway: form.gateway,
        dns: form.dns,
        dhcp_enabled: form.dhcp_enabled,
        dhcp_start: form.dhcp_start,
        dhcp_limit: form.dhcp_limit,
      });
      props.onMessage(
        "ok",
        form.mode === "router"
          ? t("LAN settings saved; if you changed the IP, reopen this page using the new address")
          : t("Switched to switch mode"),
      );
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card title={t("LAN Settings")} hint={t("LAN address and DHCP service")} icon="mesh">
      <div className="space-y-3">
        <label className="field">
          <span className="label">{t("Operating mode")}</span>
          <Segmented
            value={form.mode}
            options={[
              { value: "router", label: "Use as router" },
              { value: "switch", label: "Use as switch" },
            ]}
            onChange={(value) => patch({ mode: value })}
          />
        </label>

        <p className="rounded-lg border border-line bg-ink-50 px-3 py-2 text-xs leading-5 text-ink-600">
          {form.mode === "router"
            ? t("The WAN port connects to the internet; devices under the LAN ports get addresses from this machine.")
            : t("The LAN port gets an address from the upstream router (or a manual one); this machine no longer provides DHCP.")}
        </p>

        <div className="grid gap-3 sm:grid-cols-2">
          <Field
            label={form.mode === "router" ? t("IP address") : t("IP address (empty = request from upstream)")}
            value={form.ipaddr}
            onChange={(value) => patch({ ipaddr: value })}
            placeholder={form.mode === "router" ? "198.18.1.1" : t("Empty = DHCP")}
          />
          <Field label={t("Subnet mask")} value={form.netmask} onChange={(value) => patch({ netmask: value })} placeholder="255.255.255.0" />
          {form.mode === "switch" ? (
            <>
              <Field label={t("Gateway (optional)")} value={form.gateway} onChange={(value) => patch({ gateway: value })} placeholder={t("Upstream router address")} />
              <Field label={t("DNS (optional, space separated)")} value={form.dns} onChange={(value) => patch({ dns: value })} placeholder="1.1.1.1" />
            </>
          ) : null}
        </div>

        {form.mode === "router" ? (
          <>
            <label className="flex items-center gap-2 text-sm text-ink-700">
              <input
                type="checkbox"
                checked={form.dhcp_enabled}
                onChange={(event) => patch({ dhcp_enabled: event.target.checked })}
              />
              {t("Enable DHCP service")}
            </label>
            {form.dhcp_enabled ? (
              <div className="grid gap-3 sm:grid-cols-2">
                <Field label={t("Start address")} value={form.dhcp_start} onChange={(value) => patch({ dhcp_start: value })} placeholder="100" />
                <Field label={t("Address count")} value={form.dhcp_limit} onChange={(value) => patch({ dhcp_limit: value })} placeholder="150" />
              </div>
            ) : null}
          </>
        ) : null}

        <label className="field">
          <span className="label">{t("MAC address (read-only)")}</span>
          <input className="input bg-ink-50 font-mono" value={form.mac || "—"} readOnly />
        </label>

        <div className="rounded-lg border border-warn/30 bg-warn-soft px-3 py-2 text-xs leading-5 text-warn">
          {t("Changing the LAN IP immediately drops this page: note the new address and reopen it after saving.")}
        </div>

        <div className="flex gap-2">
          <button className="btn btn-primary" disabled={busy} onClick={() => void submit()}>
            {busy ? t("Saving…") : t("Save and apply settings")}
          </button>
          <button className="btn-ghost" disabled={busy} onClick={() => data && setForm(data)}>
            {t("Reset")}
          </button>
        </div>
      </div>
    </Card>
  );
}

// —— WiFi ——

function WifiSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<{ interfaces: RouterWifiIface[] }>(
    () => routerApi.wifi(),
    [],
  );
  const [mode, setMode] = useState<"ap" | "sta">("ap");
  const [band, setBand] = useState("2.4");
  const [ssid, setSsid] = useState("");
  const [encryption, setEncryption] = useState("psk2");
  const [password, setPassword] = useState("");
  const [enabled, setEnabled] = useState(true);
  const [scan, setScan] = useState<RouterScanResult[]>([]);
  const [scanLimited, setScanLimited] = useState(false);
  const [scanning, setScanning] = useState(false);
  const [busy, setBusy] = useState(false);
  // 首次只决定「默认展示哪个频段/模式」，之后由用户的选择驱动。
  const [initialized, setInitialized] = useState(false);

  useEffect(() => {
    if (initialized) return;
    const first = data?.interfaces?.[0];
    if (!first) return;
    setMode(first.mode === "sta" ? "sta" : "ap");
    setBand(first.band === "5g" ? "5" : "2.4");
    setInitialized(true);
  }, [data, initialized]);

  // 切换「无线路由/无线中继」或「2.4G/5G」时，读出该频段该模式**现有**的配置。
  useEffect(() => {
    if (!initialized) return;
    const bandKey = band === "5" ? "5g" : "2g";
    const match = (data?.interfaces ?? []).find(
      (item) => item.band === bandKey && item.mode === mode,
    );
    setSsid(match?.ssid ?? "");
    setEncryption(match?.encryption || "psk2");
    setEnabled(match ? !match.disabled : true);
    setPassword("");
    setScan([]);
    setScanLimited(false);
  }, [mode, band, initialized, data]);

  const doScan = async () => {
    setScanning(true);
    try {
      // 带上频段：2.4G/5G 走不同无线接口，扫出来的热点才对应。
      const result = await routerApi.scanWifi(band);
      setScan(result.results ?? []);
      setScanLimited(Boolean(result.limited));
      if ((result.results ?? []).length === 0) {
        props.onMessage("info", t("No available WiFi found (it may be disabled or scanning is unsupported)"));
      }
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setScanning(false);
    }
  };

  const submit = async () => {
    if (!ssid.trim()) return props.onMessage("error", t("Please enter the WiFi name (SSID)"));
    // 留空 = 保持已保存的密码（切换模式/频段后直接保存不用重输）。
    if (encryption !== "none" && password.length > 0 && password.length < 8) {
      return props.onMessage("error", t("The WiFi password must be at least 8 characters"));
    }
    setBusy(true);
    try {
      await routerApi.saveWifi({ mode, band, ssid: ssid.trim(), encryption, password, enabled });
      props.onMessage("ok", t("WiFi settings saved; reloading wireless"));
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Wireless Settings")} hint={t("Act as a wireless router (AP) or a wireless repeater (connect to an upstream WiFi)")} icon="wifi">
        <div className="space-y-3">
          <label className="field">
            <span className="label">{t("Mode")}</span>
            <Segmented
              value={mode}
              options={[
                { value: "ap", label: "Wireless router (broadcast WiFi)" },
                { value: "sta", label: "Wireless repeater (connect upstream)" },
              ]}
              onChange={(value) => setMode(value as "ap" | "sta")}
            />
          </label>

          <label className="field">
            <span className="label">{t("Band")}</span>
            <Segmented
              value={band}
              options={[
                { value: "2.4", label: "2.4 GHz" },
                { value: "5", label: "5 GHz" },
              ]}
              onChange={setBand}
            />
          </label>

          <label className="field">
            <span className="label">{t("Name (SSID)")}</span>
            <div className="flex gap-2">
              <input
                className="input"
                value={ssid}
                onChange={(event) => setSsid(event.target.value)}
                placeholder={mode === "sta" ? t("Upstream WiFi name") : t("Local WiFi name")}
            />
              {mode === "sta" ? (
                <button className="btn-ghost shrink-0" disabled={scanning} onClick={() => void doScan()}>
                  {scanning ? t("Scanning…") : t("Scan")}
                </button>
              ) : null}
            </div>
          </label>

          {scanLimited ? (
            <p className="rounded-lg border border-warn/30 bg-warn-soft px-3 py-2 text-xs leading-5 text-warn">
              {t("Only the repeater interface is online on this band, so the scan usually shows just the AP already connected. Set this band to \"Wireless router\", save, and scan again to list more hotspots.")}
            </p>
          ) : null}

          {scan.length > 0 ? (
            <div className="max-h-48 overflow-auto rounded-xl border border-line">
              {scan.map((item) => (
                <button
                  key={item.ssid}
                  type="button"
                  className="flex w-full items-center justify-between gap-3 px-3 py-2 text-left text-sm hover:bg-brand-50"
                  onClick={() => setSsid(item.ssid)}
                >
                  <span className="truncate">{item.ssid}</span>
                  <span className="shrink-0 font-mono text-xs text-ink-400">
                    {item.signal} dBm{item.encryption ? ` · ${item.encryption}` : ""}
                  </span>
                </button>
              ))}
            </div>
          ) : null}

          <div className="grid gap-3 sm:grid-cols-2">
            <label className="field">
              <span className="label">{t("Encryption")}</span>
              <select className="input" value={encryption} onChange={(event) => setEncryption(event.target.value)}>
                <option value="psk2">WPA2-PSK</option>
                <option value="psk-mixed">{t("WPA/WPA2 mixed")}</option>
                <option value="sae">WPA3-SAE</option>
                <option value="sae-mixed">{t("WPA2/WPA3 mixed")}</option>
                <option value="none">{t("No encryption (open)")}</option>
              </select>
            </label>
            <Field
              label={t("Password")}
              value={password}
              onChange={setPassword}
              type="password"
              placeholder={
                encryption === "none" ? t("No password required") : t("Leave empty to keep unchanged (required for new)")
              }
            />
          </div>

          <label className="flex items-center gap-2 text-sm text-ink-700">
            <input type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} />
            {t("Enable this wireless")}
          </label>

          <div className="flex gap-2">
            <button className="btn btn-primary" disabled={busy} onClick={() => void submit()}>
              {busy ? t("Saving…") : t("Save and apply settings")}
            </button>
            <button className="btn-ghost" disabled={busy} onClick={() => void reload()}>
              {t("Refresh")}
            </button>
          </div>
        </div>
      </Card>

      <Card title={t("Current Wireless Interfaces")} icon="wifi">
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : !data || data.interfaces.length === 0 ? (
          <EmptyState title={t("No wireless interfaces")} hint={t("This device may not have a WiFi module")} />
        ) : (
          <div className="space-y-2">
            {data.interfaces.map((iface, index) => (
              <div key={`${iface.radio}-${index}`} className="flex flex-wrap items-center gap-3 rounded-xl border border-line px-3 py-2 text-sm">
                <OnlineDot online={iface.up && !iface.disabled} />
                <span className="font-medium">{iface.ssid || t("(not configured)")}</span>
                <span className="text-xs text-ink-500">
                  {iface.band === "5g" ? "5 GHz" : "2.4 GHz"} · {iface.mode === "sta" ? t("Repeater") : "AP"}
                </span>
                <span className="ml-auto font-mono text-xs text-ink-400">{iface.ifname}</span>
              </div>
            ))}
          </div>
        )}
      </Card>
    </div>
  );
}

// —— 静态路由 ——

function RoutesSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<{ routes: RouterRoute[] }>(
    () => routerApi.routes(),
    [],
  );
  const { data: ifaceData } = useAsync<{ interfaces: RouterIfaceOption[] }>(
    () => routerApi.interfaces(),
    [],
  );
  const interfaces = ifaceData?.interfaces ?? [];
  const [form, setForm] = useState({ interface: "lan", target: "", netmask: "255.255.255.0", gateway: "", metric: "0" });
  const [busy, setBusy] = useState(false);
  // 接口列表回来后初始化一次：优先选有网关的接口（WAN 类），否则 lan。
  const [initialized, setInitialized] = useState(false);

  useEffect(() => {
    if (initialized || interfaces.length === 0) return;
    const preferred =
      interfaces.find((item) => item.gateway) ??
      interfaces.find((item) => item.name === "lan") ??
      interfaces[0];
    setForm((current) => ({
      ...current,
      interface: preferred.name,
      gateway: preferred.gateway || current.gateway,
    }));
    setInitialized(true);
  }, [interfaces, initialized]);

  const selected = interfaces.find((item) => item.name === form.interface);

  const pickInterface = (name: string) => {
    const target = interfaces.find((item) => item.name === name);
    // 网关跟着接口带出来：静态路由的网关必须落在这个接口的网段里。
    setForm({ ...form, interface: name, gateway: target?.gateway || "" });
  };

  const add = async () => {
    setBusy(true);
    try {
      await routerApi.addRoute(form);
      props.onMessage("ok", t("Static route added"));
      setForm({ ...form, target: "", metric: "0" });
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (section: string) => {
    if (!window.confirm(t("Delete this static route?"))) return;
    try {
      await routerApi.deleteRoute(section);
      props.onMessage("ok", t("Deleted"));
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Add Static Route")} hint={t("Forward the target network via the specified interface/gateway")} icon="server">
        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          <label className="field">
            <span className="label">{t("Interface")}</span>
            <select
              className="input"
              value={form.interface}
              onChange={(event) => pickInterface(event.target.value)}
            >
              {interfaces.length === 0 ? (
                <option value={form.interface}>{form.interface || t("(loading)")}</option>
              ) : null}
              {interfaces.map((item) => (
                <option key={item.name} value={item.name}>
                  {item.name}
                  {item.ip ? ` (${item.ip})` : ""}
                  {item.proto ? ` · ${item.proto}` : ""}
                </option>
              ))}
            </select>
          </label>
          <Field label={t("Target network")} value={form.target} onChange={(value) => setForm({ ...form, target: value })} placeholder="10.0.0.0" />
          <Field label={t("Subnet mask")} value={form.netmask} onChange={(value) => setForm({ ...form, netmask: value })} placeholder="255.255.255.0" />
          <Field label={t("Gateway")} value={form.gateway} onChange={(value) => setForm({ ...form, gateway: value })} placeholder="198.18.1.1" />
          <Field label={t("Metric (lower is preferred)")} value={form.metric} onChange={(value) => setForm({ ...form, metric: value })} placeholder="0" />
        </div>
        <p className="mt-2 text-xs leading-5 text-ink-500">
          {selected
            ? t("Interface {name}: {ip}{mask}{gateway}. The gateway must be on the same subnet as the interface.", {
                name: selected.name,
                ip: selected.ip || t("no address assigned"),
                mask: selected.netmask ? ` / ${selected.netmask}` : "",
                gateway: selected.gateway
                  ? t(", default gateway {gateway}", { gateway: selected.gateway })
                  : t(", this interface has no default gateway"),
              })
            : t("The interface list comes from /etc/config/network; only interfaces defined there can be referenced by static routes.")}
        </p>
        <button className="btn btn-primary mt-3" disabled={busy} onClick={() => void add()}>
          {busy ? t("Adding…") : t("Add")}
        </button>
      </Card>

      <Card title={t("Configured Routes")} icon="server" actions={<button className="btn-ghost btn-sm" onClick={() => void reload()}>{t("Refresh")}</button>}>
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : !data || data.routes.length === 0 ? (
          <EmptyState title={t("No static routes yet")} />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead>
                <tr className="text-xs text-ink-400">
                  <th className="py-2 text-left font-medium">{t("Target")}</th>
                  <th className="text-left font-medium">{t("Netmask")}</th>
                  <th className="text-left font-medium">{t("Gateway")}</th>
                  <th className="text-left font-medium">{t("Interface")}</th>
                  <th className="text-right font-medium">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {data.routes.map((route) => (
                  <tr key={route.section} className="border-t border-line">
                    <td className="py-2 font-mono">{route.target}</td>
                    <td className="font-mono">{route.netmask}</td>
                    <td className="font-mono">{route.gateway}</td>
                    <td>{route.interface}</td>
                    <td className="text-right">
                      <button className="btn-ghost btn-sm text-bad" onClick={() => void remove(route.section)}>
                        {t("Delete")}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </div>
  );
}

// —— 虚拟主机（端口转发） ——

function ForwardsSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<{ forwards: RouterForward[] }>(
    () => routerApi.forwards(),
    [],
  );
  const [form, setForm] = useState({ name: "", dest_ip: "", dest_port: "", src_dport: "", proto: "tcp" });
  const [busy, setBusy] = useState(false);

  const add = async () => {
    if (!form.dest_ip || !form.dest_port || !form.src_dport) {
      return props.onMessage("error", t("Please fill in the LAN address, LAN port and router port"));
    }
    setBusy(true);
    try {
      await routerApi.addForward({
        name: form.name,
        dest_ip: form.dest_ip,
        dest_port: Number(form.dest_port),
        src_dport: Number(form.src_dport),
        proto: form.proto,
      });
      props.onMessage("ok", t("Port forwarding added"));
      setForm({ ...form, name: "", dest_ip: "", dest_port: "", src_dport: "" });
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (section: string) => {
    if (!window.confirm(t("Delete this port forward?"))) return;
    try {
      await routerApi.deleteForward(section);
      props.onMessage("ok", t("Deleted"));
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Add Port Forward")} hint={t("Map a router port to a port on a LAN host")} icon="tunnel">
        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
          <Field label={t("Name (optional)")} value={form.name} onChange={(value) => setForm({ ...form, name: value })} placeholder="nas-web" />
          <Field label={t("LAN host IP")} value={form.dest_ip} onChange={(value) => setForm({ ...form, dest_ip: value })} placeholder="198.18.1.100" />
          <Field label={t("LAN port")} value={form.dest_port} onChange={(value) => setForm({ ...form, dest_port: value })} placeholder="80" />
          <Field label={t("Router port")} value={form.src_dport} onChange={(value) => setForm({ ...form, src_dport: value })} placeholder="8080" />
          <label className="field">
            <span className="label">{t("Protocol")}</span>
            <select className="input" value={form.proto} onChange={(event) => setForm({ ...form, proto: event.target.value })}>
              <option value="tcp">TCP</option>
              <option value="udp">UDP</option>
              <option value="tcpudp">TCP + UDP</option>
            </select>
          </label>
        </div>
        <button className="btn btn-primary mt-3" disabled={busy} onClick={() => void add()}>
          {busy ? t("Adding…") : t("Add")}
        </button>
      </Card>

      <Card title={t("Configured Forwards")} icon="tunnel" actions={<button className="btn-ghost btn-sm" onClick={() => void reload()}>{t("Refresh")}</button>}>
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : !data || data.forwards.length === 0 ? (
          <EmptyState title={t("No port forwards yet")} />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead>
                <tr className="text-xs text-ink-400">
                  <th className="py-2 text-left font-medium">{t("Name")}</th>
                  <th className="text-left font-medium">{t("Router port")}</th>
                  <th className="text-left font-medium">{t("Protocol")}</th>
                  <th className="text-left font-medium">{t("LAN target")}</th>
                  <th className="text-right font-medium">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {data.forwards.map((item) => (
                  <tr key={item.section} className="border-t border-line">
                    <td className="py-2">{item.name || "—"}</td>
                    <td className="font-mono">{item.src_dport}</td>
                    <td className="uppercase">{item.proto}</td>
                    <td className="font-mono">
                      {item.dest_ip}:{item.dest_port}
                    </td>
                    <td className="text-right">
                      <button className="btn-ghost btn-sm text-bad" onClick={() => void remove(item.section)}>
                        {t("Delete")}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </div>
  );
}

// —— 静态 MAC 绑定 ——

function DhcpHostsSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<{ hosts: RouterDhcpHost[] }>(
    () => routerApi.dhcpHosts(),
    [],
  );
  const [form, setForm] = useState({ name: "", ip: "", mac: "" });
  const [busy, setBusy] = useState(false);

  const add = async () => {
    setBusy(true);
    try {
      await routerApi.addDhcpHost(form);
      props.onMessage("ok", t("MAC binding added"));
      setForm({ name: "", ip: "", mac: "" });
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (section: string) => {
    if (!window.confirm(t("Delete this MAC binding?"))) return;
    try {
      await routerApi.deleteDhcpHost(section);
      props.onMessage("ok", t("Deleted"));
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Add Static Binding")} hint={t("Make the specified device always receive the same IP")} icon="users">
        <div className="grid gap-3 sm:grid-cols-3">
          <Field label={t("Name (optional)")} value={form.name} onChange={(value) => setForm({ ...form, name: value })} placeholder="printer" />
          <Field label={t("IP address")} value={form.ip} onChange={(value) => setForm({ ...form, ip: value })} placeholder="198.18.1.50" />
          <Field label={t("MAC address")} value={form.mac} onChange={(value) => setForm({ ...form, mac: value })} placeholder="AA:BB:CC:DD:EE:FF" />
        </div>
        <button className="btn btn-primary mt-3" disabled={busy} onClick={() => void add()}>
          {busy ? t("Adding…") : t("Add")}
        </button>
      </Card>

      <Card title={t("Bound Devices")} icon="users" actions={<button className="btn-ghost btn-sm" onClick={() => void reload()}>{t("Refresh")}</button>}>
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : !data || data.hosts.length === 0 ? (
          <EmptyState title={t("No static bindings yet")} />
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-sm">
              <thead>
                <tr className="text-xs text-ink-400">
                  <th className="py-2 text-left font-medium">{t("Name")}</th>
                  <th className="text-left font-medium">{t("IP address")}</th>
                  <th className="text-left font-medium">{t("MAC address")}</th>
                  <th className="text-right font-medium">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {data.hosts.map((host) => (
                  <tr key={host.section} className="border-t border-line">
                    <td className="py-2">{host.name || "—"}</td>
                    <td className="font-mono">{host.ip}</td>
                    <td className="font-mono">{host.mac}</td>
                    <td className="text-right">
                      <button className="btn-ghost btn-sm text-bad" onClick={() => void remove(host.section)}>
                        {t("Delete")}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </div>
  );
}

// —— 网络诊断 ——

function DiagSection(props: { onMessage: Message }) {
  const [kind, setKind] = useState<"ping" | "traceroute" | "nslookup">("ping");
  const [target, setTarget] = useState("");
  const [count, setCount] = useState("4");
  const [busy, setBusy] = useState(false);
  const [output, setOutput] = useState("");

  const run = async () => {
    if (!target.trim()) return props.onMessage("error", t("Please enter an address or domain to diagnose"));
    setBusy(true);
    setOutput("");
    try {
      const result = await routerApi.diag({
        kind,
        target: target.trim(),
        count: Number(count) || 4,
      });
      setOutput(result.output || t("(no output)"));
    } catch (reason) {
      setOutput(errorText(reason));
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card title={t("Network Diagnostics")} hint={t("Ping / traceroute / DNS lookup")} icon="sparkles">
      <div className="grid gap-3 sm:grid-cols-3">
        <label className="field">
          <span className="label">{t("Diagnostic type")}</span>
          <select className="input" value={kind} onChange={(event) => setKind(event.target.value as typeof kind)}>
            <option value="ping">Ping</option>
            <option value="traceroute">Traceroute</option>
            <option value="nslookup">NSLookup</option>
          </select>
        </label>
        <Field label={t("Target address/domain")} value={target} onChange={setTarget} placeholder={t("8.8.8.8 or example.com")} />
        {kind === "ping" ? (
          <Field label={t("Count (1–10)")} value={count} onChange={setCount} placeholder="4" />
        ) : null}
      </div>
      <button className="btn btn-primary mt-3" disabled={busy} onClick={() => void run()}>
        {busy ? t("Running…") : t("Start diagnostics")}
      </button>
      {output ? (
        <pre className="mt-3 max-h-80 overflow-auto rounded-xl bg-ink-900 p-3 text-xs leading-5 text-ink-50">
          {output}
        </pre>
      ) : null}
    </Card>
  );
}

// —— 终端 ——

type TerminalEntry = { kind: "cmd" | "out" | "err"; text: string; cwd?: string };

function TerminalSection(props: { onMessage: Message }) {
  const [entries, setEntries] = useState<TerminalEntry[]>([
    {
      kind: "out",
      text: t(
        "TaroMesh router terminal (root)\nType a command and press Enter to run it; use ↑/↓ for history; type clear to clear the screen.\nInteractive programs (vi/top, etc.) cannot run.",
      ),
    },
  ]);
  const [cwd, setCwd] = useState("/");
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [history, setHistory] = useState<string[]>([]);
  const [historyIndex, setHistoryIndex] = useState(-1);
  const bottomRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ block: "end" });
  }, [entries, busy]);

  // 只保留最近 200 条：长时间调试时不至于把 DOM 越堆越大。
  const push = (entry: TerminalEntry) =>
    setEntries((current) => [...current, entry].slice(-200));

  const submit = async () => {
    const command = input;
    if (!command.trim() || busy) return;
    setInput("");
    setHistory((current) => [command, ...current].slice(0, 100));
    setHistoryIndex(-1);
    if (command.trim() === "clear") {
      setEntries([]);
      return;
    }
    push({ kind: "cmd", text: command, cwd });
    setBusy(true);
    try {
      const result = await routerApi.exec(command, cwd);
      if (result.output) push({ kind: "out", text: result.output });
      setCwd(result.cwd || cwd);
      if (result.code !== null && result.code !== 0) {
        push({ kind: "err", text: t("(exit code {code})", { code: result.code }) });
      }
    } catch (reason) {
      const message = errorText(reason);
      push({ kind: "err", text: message });
      props.onMessage("error", message);
    } finally {
      setBusy(false);
    }
  };

  const onKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") {
      event.preventDefault();
      void submit();
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      if (history.length === 0) return;
      const next = Math.min(historyIndex + 1, history.length - 1);
      setHistoryIndex(next);
      setInput(history[next] ?? "");
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      const next = historyIndex - 1;
      if (next < 0) {
        setHistoryIndex(-1);
        setInput("");
        return;
      }
      setHistoryIndex(next);
      setInput(history[next] ?? "");
    }
  };

  return (
    <Card
      title={t("Terminal")}
      hint={t("Run commands directly on the router for debugging")}
      icon="terminal"
      actions={
        <button className="btn-ghost btn-sm" onClick={() => setEntries([])}>
          {t("Clear")}
        </button>
      }
    >
      <div className="mb-3 rounded-lg border border-warn/30 bg-warn-soft px-3 py-2 text-xs leading-5 text-warn">
        {t("The terminal runs arbitrary commands as ")}
        <b>root</b>
        {t(" and is only available when signed in; mistakes can take the device offline. After changing config, remember to run ")}
        <code className="mx-1 rounded bg-white/60 px-1">uci commit</code>
        {t(" and reload the relevant service.")}
      </div>
      <div className="h-80 overflow-auto rounded-xl bg-ink-950 p-3 font-mono text-xs leading-5 text-ink-100">
        {entries.map((entry, index) => (
          <div
            key={index}
            className={
              entry.kind === "cmd"
                ? "whitespace-pre-wrap break-all text-brand-300"
                : entry.kind === "err"
                  ? "whitespace-pre-wrap break-all text-bad"
                  : "whitespace-pre-wrap break-all text-ink-100"
            }
          >
            {entry.kind === "cmd" ? (
              <span>
                <span className="text-ok">root@taromesh</span>
                <span className="text-ink-300">:{entry.cwd ?? cwd}$ </span>
                {entry.text}
              </span>
            ) : (
              entry.text
            )}
          </div>
        ))}
        {busy ? <div className="text-ink-400">{t("Running…")}</div> : null}
        <div ref={bottomRef} />
      </div>
      <div className="mt-3 flex items-center gap-2 rounded-xl border border-line bg-white px-3 py-1.5 font-mono text-xs">
        <span className="shrink-0 text-ok">root@taromesh</span>
        <span className="shrink-0 text-ink-400">:{cwd}$</span>
        <input
          className="min-w-0 flex-1 border-0 bg-transparent px-1 py-1 text-sm text-ink-900 outline-none"
          value={input}
          onChange={(event) => setInput(event.target.value)}
          onKeyDown={onKeyDown}
          placeholder={busy ? t("Waiting for the previous command to finish…") : t("Enter a command, e.g. uci show wireless")}
          autoComplete="off"
          autoCapitalize="off"
          spellCheck={false}
          disabled={busy}
        />
        <button className="btn btn-primary btn-sm shrink-0" disabled={busy || !input.trim()} onClick={() => void submit()}>
          {busy ? t("Running") : t("Run")}
        </button>
      </div>
    </Card>
  );
}

// —— 软件管理 ——

function PackagesSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<{ packages: RouterPackage[]; count: number }>(
    () => routerApi.packages(),
    [],
  );
  const [query, setQuery] = useState("");
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [output, setOutput] = useState("");

  const filtered = useMemo(() => {
    const list = data?.packages ?? [];
    const keyword = query.trim().toLowerCase();
    if (!keyword) return list;
    return list.filter((item) => item.name.toLowerCase().includes(keyword));
  }, [data, query]);

  const change = async (action: "install" | "remove", packageName: string) => {
    if (action === "remove" && !window.confirm(t("Uninstall {package}?", { package: packageName }))) return;
    setBusy(true);
    setOutput("");
    try {
      const result = await routerApi.changePackage(action, packageName);
      setOutput(result.output || t("Done"));
      props.onMessage("ok", action === "install" ? t("Installed") : t("Uninstalled"));
      void reload();
    } catch (reason) {
      const message = errorText(reason);
      setOutput(message);
      props.onMessage("error", message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Install Package")} hint={t("Equivalent to opkg install <package name>")} icon="download">
        <div className="flex flex-wrap gap-2">
          <input
            className="input max-w-xs"
            value={name}
            onChange={(event) => setName(event.target.value)}
            placeholder={t("e.g. luci-app-firewall")}
          />
          <button
            className="btn btn-primary"
            disabled={busy || !name.trim()}
            onClick={() => void change("install", name.trim())}
          >
            {busy ? t("Processing…") : t("Install")}
          </button>
        </div>
        {output ? (
          <pre className="mt-3 max-h-60 overflow-auto rounded-xl bg-ink-900 p-3 text-xs leading-5 text-ink-50">{output}</pre>
        ) : null}
      </Card>

      <Card
        title={t("Installed Software ({count})", { count: data?.count ?? 0 })}
        icon="server"
        actions={
          <div className="flex gap-2">
            <input
              className="input h-8 w-40 text-xs"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t("Search package name")}
            />
            <button className="btn-ghost btn-sm" onClick={() => void reload()}>
              {t("Refresh")}
            </button>
          </div>
        }
      >
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : !data ? (
          <Hint text={t("Reading…")} />
        ) : filtered.length === 0 ? (
          <EmptyState title={t("No matching packages")} />
        ) : (
          <div className="max-h-[26rem] overflow-auto">
            <table className="w-full text-sm">
              <thead className="sticky top-0 bg-white">
                <tr className="text-xs text-ink-400">
                  <th className="py-2 text-left font-medium">{t("Package")}</th>
                  <th className="text-left font-medium">{t("Version")}</th>
                  <th className="text-right font-medium">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((item) => (
                  <tr key={item.name} className="border-t border-line">
                    <td className="py-1.5 font-mono text-xs">{item.name}</td>
                    <td className="text-xs text-ink-500">{item.version}</td>
                    <td className="text-right">
                      <button
                        className="btn-ghost btn-sm text-bad"
                        disabled={busy || item.name === "taromesh"}
                        onClick={() => void change("remove", item.name)}
                      >
                        {t("Uninstall")}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>
    </div>
  );
}

// —— 设置 ——

function SettingsSection(props: { onMessage: Message }) {
  const { data, error, reload } = useAsync<RouterSettings>(() => routerApi.settings(), []);
  const [listen, setListen] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (data) setListen(data.listen);
  }, [data]);

  const save = async () => {
    setBusy(true);
    try {
      const result = await routerApi.saveSettings({ listen: listen.trim() });
      props.onMessage(
        "ok",
        result.restart_required
          ? t("Saved; the listen address will take effect after the service restarts")
          : t("Saved"),
      );
      void reload();
    } catch (reason) {
      props.onMessage("error", errorText(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-4">
      <Card title={t("Admin UI")} hint={t("Listen address for this GUI (default 0.0.0.0:7081)")} icon="settings">
        {error ? (
          <ErrorBox text={error} onRetry={reload} />
        ) : (
          <div className="space-y-3">
            <label className="field max-w-sm">
              <span className="label">{t("Listen address")}</span>
              <input
                className="input font-mono"
                value={listen}
                onChange={(event) => setListen(event.target.value)}
                placeholder="0.0.0.0:7081"
              />
            </label>
            <p className="text-xs leading-5 text-ink-500">
              {t("If you change it to a port other than 7081, the LuCI menu entry must be adjusted too; takes effect after the service restarts.")}
            </p>
            <div className="flex gap-2">
              <button className="btn btn-primary" disabled={busy} onClick={() => void save()}>
                {busy ? t("Saving…") : t("Save")}
              </button>
              <button className="btn-ghost" disabled={busy} onClick={() => void reload()}>
                {t("Refresh")}
              </button>
            </div>
          </div>
        )}
      </Card>

      <Card title={t("Login Authentication")} hint={t("Can be enabled/disabled on the Settings page")} icon="lock">
        <p className="text-sm text-ink-600">
          {t("Current status: ")}
          <b className={data?.auth_enabled ? "text-ok" : "text-ink-500"}>
            {data?.auth_enabled ? t("Enabled") : t("Disabled")}
          </b>
          {data?.auth_initialized ? t(" (account configured)") : t(" (no account configured)")}
        </p>
      </Card>
    </div>
  );
}

// —— 小部件 ——

function Field(props: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  type?: string;
}) {
  return (
    <label className="field">
      <span className="label">{props.label}</span>
      <input
        className="input"
        type={props.type ?? "text"}
        value={props.value}
        onChange={(event) => props.onChange(event.target.value)}
        placeholder={props.placeholder}
      />
    </label>
  );
}

function Hint(props: { text: string }) {
  return <p className="text-sm text-ink-500">{props.text}</p>;
}

function ErrorBox(props: { text: string; onRetry: () => void }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-bad/30 bg-bad-soft px-3 py-2 text-sm text-bad">
      <span className="min-w-0 break-all">{props.text}</span>
      <button className="btn-ghost btn-sm shrink-0" onClick={props.onRetry}>
        {t("Retry")}
      </button>
    </div>
  );
}
