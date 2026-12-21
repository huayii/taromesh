import { useEffect, useMemo, useState } from "react";

import { api } from "../api";
import type { TrafficPeerUsage, TrafficRule, TrafficUsage } from "../types";
import { t } from "../i18n";
import { Card } from "./ui";
import {
  draftFromRule,
  draftToRule,
  emptyDraft,
  type RuleDraft,
} from "../trafficRules";

type Message = (kind: "ok" | "error" | "info", text: string) => void;

const GB = 1024 ** 3;

function formatBytes(bytes: number): string {
  if (bytes >= GB) return `${(bytes / GB).toFixed(2)} GB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function formatSpeed(bytesPerSec: number): string {
  if (bytesPerSec >= 1024 ** 2) return `${(bytesPerSec / 1024 ** 2).toFixed(2)} MB/s`;
  if (bytesPerSec >= 1024) return `${(bytesPerSec / 1024).toFixed(1)} KB/s`;
  return `${bytesPerSec.toFixed(0)} B/s`;
}

function formatKbps(kbps: number): string {
  if (kbps % 1000 === 0) return `${kbps / 1000} Mbps`;
  return `${kbps} kbps`;
}

/** 解析可留空的非负数；空白 = 0（不限），非法输入明确报错而不是静默变不限。 */
function parseOptionalNonNegative(raw: string): number {
  if (!raw.trim()) return 0;
  const value = Number(raw);
  if (!Number.isFinite(value) || value < 0) {
    throw new Error(t("Enter non-negative numbers for rate and quota"));
  }
  return value;
}

function describeTarget(rule: TrafficRule): string {
  const selector = rule.selector ?? {};
  const parts: string[] = [];
  if (selector.vip === true) parts.push(t("VIP only"));
  if (selector.vip === false) parts.push(t("Non-VIP only"));
  if (selector.peers?.length) parts.push(selector.peers.join(", "));
  if (selector.services?.length) {
    parts.push(`${t("Services")}: ${selector.services.join(", ")}`);
  }
  if (selector.domains?.length) {
    parts.push(
      selector.domains
        .map((domain) =>
          "exact" in domain ? domain.exact : `*.${domain.subdomain_of}`,
        )
        .join(", "),
    );
  }
  if (selector.destination_ips?.length) {
    parts.push(`${t("Destination IPs")}: ${selector.destination_ips.join(", ")}`);
  }
  return parts.length ? parts.join(" · ") : t("All");
}

function describeDirection(rule: TrafficRule): string {
  if (rule.direction === "upload") return t("Upload");
  if (rule.direction === "download") return t("Download");
  return t("Both");
}

/**
 * 节点流量规则。只限制经过本节点转发的 TCP / HTTP(S) / WS(S) 发布服务；
 * 直连 P2P、UDP 发布与 9 位 ID 被动访问不在这里计费/限速。
 * 筛选只生成本次勾选集合，提交时固化为 peer 列表，不会持续套用到后来者。
 */
export default function TrafficControl(props: { onMessage: Message }) {
  const [rules, setRules] = useState<TrafficRule[]>([]);
  const [revision, setRevision] = useState(0);
  const [usage, setUsage] = useState<TrafficUsage[]>([]);
  const [peers, setPeers] = useState<TrafficPeerUsage[]>([]);
  const [vipPeers, setVipPeers] = useState<Set<string>>(new Set());
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [peerFilter, setPeerFilter] = useState("");
  const [vipFilter, setVipFilter] = useState<"any" | "vip" | "normal">("any");
  const [minGb, setMinGb] = useState("");
  const [minMbps, setMinMbps] = useState("");
  const [baseMbps, setBaseMbps] = useState("");
  const [dailyGb, setDailyGb] = useState("");
  const [exceedMbps, setExceedMbps] = useState("1");
  const [editor, setEditor] = useState("[]");
  const [draft, setDraft] = useState<RuleDraft | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);

  const reloadStats = async () => {
    const [usageResult, vipResult] = await Promise.all([
      api.trafficUsage(),
      api.trafficVipPeers(),
    ]);
    setUsage(usageResult.usage);
    setPeers(usageResult.peers);
    setVipPeers(new Set(vipResult.peers));
  };

  const reload = async () => {
    try {
      const [ruleResult] = await Promise.all([
        api.trafficRules(),
        reloadStats(),
      ]);
      setRules(ruleResult.rules);
      setRevision(ruleResult.revision);
      setEditor(JSON.stringify(ruleResult.rules, null, 2));
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  useEffect(() => {
    void reload();
    // 观测数据独立于规则开关，定时刷新用量/速度，不覆盖正在编辑的规则文本。
    const timer = window.setInterval(() => {
      void reloadStats().catch(() => undefined);
    }, 5000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const allPeers = useMemo(() => {
    const ids = new Set<string>();
    peers.forEach((row) => ids.add(row.peer_id));
    usage.forEach((row) => ids.add(row.peer_id));
    vipPeers.forEach((peer) => ids.add(peer));
    return [...ids].sort();
  }, [peers, usage, vipPeers]);

  const rows = allPeers
    .map((peerId) => {
      const peer = peers.find((row) => row.peer_id === peerId);
      const quota = usage.find((row) => row.peer_id === peerId);
      return {
        peerId,
        bytes: peer?.total_bytes ?? quota?.used_bytes ?? 0,
        speed: peer?.average_bytes_per_sec ?? 0,
        vip: vipPeers.has(peerId),
      };
    })
    .filter((row) => {
      if (peerFilter && !row.peerId.toLowerCase().includes(peerFilter.toLowerCase())) {
        return false;
      }
      if (vipFilter === "vip" && !row.vip) return false;
      if (vipFilter === "normal" && row.vip) return false;
      if (minGb && row.bytes < Number(minGb) * GB) return false;
      if (minMbps && row.speed * 8 < Number(minMbps) * 1_000_000) return false;
      return true;
    });

  const visibleIds = rows.map((row) => row.peerId);
  const allVisibleSelected =
    visibleIds.length > 0 && visibleIds.every((id) => selected.has(id));

  const toggle = (peerId: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(peerId)) next.delete(peerId);
      else next.add(peerId);
      return next;
    });
  };

  const toggleVisible = () => {
    setSelected((current) => {
      const next = new Set(current);
      if (allVisibleSelected) visibleIds.forEach((id) => next.delete(id));
      else visibleIds.forEach((id) => next.add(id));
      return next;
    });
  };

  const save = async (next: TrafficRule[], okText: string): Promise<boolean> => {
    try {
      const result = await api.replaceTrafficRules(next, revision);
      setRules(result.rules);
      setRevision(result.revision);
      setEditor(JSON.stringify(result.rules, null, 2));
      props.onMessage("ok", okText);
      return true;
    } catch (error) {
      props.onMessage("error", String(error));
      return false;
    }
  };

  const applyBulk = async () => {
    if (selected.size === 0) {
      props.onMessage("info", t("Filter and select clients first"));
      return;
    }
    let dailyBytes = 0;
    let exceedKbps = 0;
    let baseKbps = 0;
    try {
      const dailyValue = parseOptionalNonNegative(dailyGb);
      const exceedValue = parseOptionalNonNegative(exceedMbps);
      const baseValue = parseOptionalNonNegative(baseMbps);
      dailyBytes = Math.round(dailyValue * GB);
      exceedKbps = Math.round(exceedValue * 1000);
      baseKbps = Math.round(baseValue * 1000);
      if (!Number.isSafeInteger(dailyBytes)) {
        throw new Error(t("Enter non-negative numbers for rate and quota"));
      }
      if (baseValue > 0 && baseKbps <= 0) baseKbps = 1;
      if (exceedValue > 0 && exceedKbps <= 0) exceedKbps = 1;
    } catch (error) {
      props.onMessage("error", String(error));
      return;
    }
    if (dailyBytes > 0 && exceedKbps <= 0) {
      props.onMessage("error", t("Enter a rate greater than 0 for the quota action, or use the full rule editor"));
      return;
    }
    const bulkRules: TrafficRule[] = [...selected].map((peerId) => ({
      id: `ui-peer-${peerId}`,
      enabled: true,
      selector: { peers: [peerId] },
      direction: "both",
      base_rate_kbps: baseKbps > 0 ? baseKbps : null,
      daily_quota:
        dailyBytes > 0
          ? { bytes: dailyBytes, exceeded: { throttle: { kbps: exceedKbps } } }
          : null,
    }));
    const ids = new Set(bulkRules.map((rule) => rule.id));
    const next = [...rules.filter((rule) => !ids.has(rule.id)), ...bulkRules];
    await save(
      next,
      t("Saved independent rules for {count} clients", { count: bulkRules.length }),
    );
  };

  const removeRule = async (id: string) => {
    const ok = await save(
      rules.filter((rule) => rule.id !== id),
      t("Rule deleted"),
    );
    if (ok && editingId === id) {
      setDraft(null);
      setEditingId(null);
    }
  };

  const saveEditor = async () => {
    try {
      const parsed = JSON.parse(editor) as TrafficRule[];
      if (!Array.isArray(parsed)) throw new Error(t("Rules must be a JSON array"));
      await save(parsed, t("Rules saved"));
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const openCreate = () => {
    setEditingId(null);
    setDraft(emptyDraft());
  };

  const openEdit = (rule: TrafficRule) => {
    setEditingId(rule.id);
    setDraft(draftFromRule(rule));
  };

  const updateDraft = <K extends keyof RuleDraft>(key: K, value: RuleDraft[K]) => {
    setDraft((current) => (current ? { ...current, [key]: value } : current));
  };

  const saveDraft = async () => {
    if (!draft) return;
    const result = draftToRule(draft);
    if ("error" in result) {
      props.onMessage("error", t(result.error));
      return;
    }
    const nextId = result.rule.id;
    if (rules.some((rule) => rule.id === nextId && rule.id !== editingId)) {
      props.onMessage("error", t("Rule ID already exists"));
      return;
    }
    const next =
      editingId === null
        ? [...rules, result.rule]
        : rules.map((rule) => (rule.id === editingId ? result.rule : rule));
    const ok = await save(
      next,
      t(editingId === null ? "Rule added" : "Rule updated"),
    );
    if (ok) {
      setDraft(null);
      setEditingId(null);
    }
  };

  const throttleNeedsRate =
    draft !== null && draft.exceedAction === "throttle" && draft.quota.trim() !== "";
  const enabledRules = rules.filter((rule) => rule.enabled !== false).length;

  return (
    <Card
      title={t("Traffic Control")}
      hint={t("Quotas and rate limits apply only to TCP / HTTP(S) / WS(S) published traffic forwarded by this node. UDP publishing, direct P2P, and 9-digit access sessions are not counted or limited. Rate limits are per rule, per peer, per direction; daily quotas are per rule, per peer and reset at 00:00 UTC (08:00 Beijing time). VIP status comes from the control plane and is only cached by this node.")}
      actions={
        <button className="btn-ghost btn-sm" onClick={() => void reload()}>
          {t("Refresh")}
        </button>
      }
    >
      <div className="mb-5 grid gap-3 sm:grid-cols-3">
        <div className="rounded-xl border border-line bg-white px-4 py-3">
          <div className="text-xs text-ink-400">{t("Observed clients")}</div>
          <div className="mt-1 text-xl font-semibold text-ink-900">{allPeers.length}</div>
        </div>
        <div className="rounded-xl border border-line bg-white px-4 py-3">
          <div className="text-xs text-ink-400">{t("Existing rules")}</div>
          <div className="mt-1 text-xl font-semibold text-ink-900">
            {rules.length}
            <span className="ml-1 text-xs font-normal text-ink-400">
              {t("Enabled")} {enabledRules}
            </span>
          </div>
        </div>
        <div className="rounded-xl border border-line bg-white px-4 py-3">
          <div className="text-xs text-ink-400">{t("VIP (control plane)")}</div>
          <div className="mt-1 text-xl font-semibold text-ink-900">{vipPeers.size}</div>
        </div>
      </div>

      <section className="mb-6">
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-sm font-semibold text-ink-900">{t("Observed clients")}</h3>
            <p className="mt-0.5 text-xs text-ink-400">
              {t("Filter and select clients, then apply rate/quota in bulk or create a rule for finer conditions.")}
            </p>
          </div>
          <button
            className="btn-ghost btn-sm"
            disabled={rows.length === 0}
            onClick={toggleVisible}
          >
            {allVisibleSelected ? t("Clear selection") : t("Select all")}
          </button>
        </div>

        <div className="mb-3 grid gap-2 md:grid-cols-2 xl:grid-cols-4">
          <input
            className="input"
            placeholder={t("Filter by peer ID")}
            value={peerFilter}
            onChange={(event) => setPeerFilter(event.target.value)}
          />
          <select
            className="input"
            value={vipFilter}
            onChange={(event) => setVipFilter(event.target.value as typeof vipFilter)}
          >
            <option value="any">{t("All identities")}</option>
            <option value="vip">{t("VIP only")}</option>
            <option value="normal">{t("Non-VIP only")}</option>
          </select>
          <input
            className="input"
            placeholder={t("Daily traffic ≥ GB")}
            value={minGb}
            onChange={(event) => setMinGb(event.target.value)}
          />
          <input
            className="input"
            placeholder={t("Average speed ≥ Mbps")}
            value={minMbps}
            onChange={(event) => setMinMbps(event.target.value)}
          />
        </div>

        <div className="overflow-x-auto rounded-xl border border-line">
          <table className="w-full min-w-[680px] text-left text-sm">
            <thead className="bg-muted text-[11px] uppercase tracking-wide text-ink-400">
              <tr>
                <th className="w-10 px-3 py-2" />
                <th className="px-3 py-2">{t("Client")}</th>
                <th className="px-3 py-2">{t("Daily traffic")}</th>
                <th className="px-3 py-2">{t("Average speed")}</th>
                <th className="px-3 py-2">{t("Identity")}</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {rows.length === 0 ? (
                <tr>
                  <td colSpan={5} className="px-3 py-8 text-center text-xs text-ink-400">
                    {t("No clients observed yet. Clients appear here after they publish or forward traffic through this node.")}
                  </td>
                </tr>
              ) : (
                rows.map((row) => (
                  <tr
                    key={row.peerId}
                    className={
                      selected.has(row.peerId)
                        ? "bg-brand-50/70"
                        : "transition-colors hover:bg-muted/60"
                    }
                  >
                    <td className="px-3 py-2">
                      <input
                        type="checkbox"
                        className="h-4 w-4 accent-brand-600"
                        checked={selected.has(row.peerId)}
                        onChange={() => toggle(row.peerId)}
                      />
                    </td>
                    <td className="px-3 py-2 font-mono text-xs text-ink-800">{row.peerId}</td>
                    <td className="px-3 py-2 text-xs text-ink-600">{formatBytes(row.bytes)}</td>
                    <td className="px-3 py-2 text-xs text-ink-600">{formatSpeed(row.speed)}</td>
                    <td className="px-3 py-2">
                      <span
                        className={
                          row.vip
                            ? "tag bg-amber-50 text-amber-700"
                            : "tag bg-slate-100 text-ink-500"
                        }
                      >
                        {row.vip ? t("VIP (control plane)") : t("Regular")}
                      </span>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>

        <div className="mt-3 rounded-xl border border-brand-100 bg-brand-50/60 p-4">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <h4 className="text-sm font-semibold text-ink-900">{t("Bulk apply")}</h4>
            <span className="text-xs text-ink-500">
              {t("Selected: {count}", { count: selected.size })}
            </span>
          </div>
          <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-4">
            <label className="field">
              <span>{t("Base rate Mbps (blank = unlimited)")}</span>
              <input
                className="input"
                inputMode="decimal"
                value={baseMbps}
                onChange={(event) => setBaseMbps(event.target.value)}
                placeholder="2"
              />
            </label>
            <label className="field">
              <span>{t("Daily quota GB (blank = unlimited)")}</span>
              <input
                className="input"
                inputMode="decimal"
                value={dailyGb}
                onChange={(event) => setDailyGb(event.target.value)}
                placeholder="10"
              />
            </label>
            <label className="field">
              <span>{t("Rate after quota Mbps")}</span>
              <input
                className="input"
                inputMode="decimal"
                value={exceedMbps}
                onChange={(event) => setExceedMbps(event.target.value)}
                placeholder="1"
              />
            </label>
            <div className="flex items-end">
              <button
                className="btn-primary w-full"
                onClick={() => void applyBulk()}
              >
                {t("Apply to selected ({count})", { count: selected.size })}
              </button>
            </div>
          </div>
          <p className="mt-2 text-xs leading-5 text-ink-500">
            {t("Bulk apply pins the current selection to one rule per peer. Existing rules with the same ID are replaced, and clients that connect later are not matched automatically. Quota resets at 00:00 UTC (08:00 Beijing time); both directions share the daily quota of one rule, while upload and download each have their own rate bucket.")}
          </p>
        </div>
      </section>

      <section className="mb-6">
        <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="text-sm font-semibold text-ink-900">{t("Existing rules")}</h3>
            <p className="mt-0.5 text-xs text-ink-400">
              {t("Changes take effect immediately and are saved to the node; a revision check prevents overwriting others' edits.")}
            </p>
          </div>
          <button className="btn-primary btn-sm" onClick={openCreate}>
            {t("Add rule")}
          </button>
        </div>
        <div className="overflow-x-auto rounded-xl border border-line">
          <table className="w-full min-w-[860px] text-left text-sm">
            <thead className="bg-muted text-[11px] uppercase tracking-wide text-ink-400">
              <tr>
                <th className="px-3 py-2">ID</th>
                <th className="px-3 py-2">{t("Target")}</th>
                <th className="px-3 py-2">{t("Direction")}</th>
                <th className="px-3 py-2">{t("Base rate")}</th>
                <th className="px-3 py-2">{t("Daily quota")}</th>
                <th className="px-3 py-2" />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {rules.length === 0 ? (
                <tr>
                  <td colSpan={6} className="px-3 py-8 text-center text-xs text-ink-400">
                    {t("No rules yet. Click \"Add rule\" to create one; rate and quota are unlimited until a rule matches.")}
                  </td>
                </tr>
              ) : (
                rules.map((rule) => (
                  <tr key={rule.id} className="align-top transition-colors hover:bg-muted/60">
                    <td className="px-3 py-2">
                      <div className="font-mono text-xs text-ink-800">{rule.id}</div>
                      <span
                        className={
                          rule.enabled === false
                            ? "tag mt-1 bg-slate-100 text-ink-500"
                            : "tag mt-1 bg-emerald-50 text-emerald-700"
                        }
                      >
                        {rule.enabled === false ? t("Disabled") : t("Enabled")}
                      </span>
                    </td>
                    <td className="max-w-[22rem] px-3 py-2 text-xs leading-5 text-ink-600">
                      {describeTarget(rule)}
                    </td>
                    <td className="px-3 py-2">
                      <span className="tag bg-brand-50 text-brand-700">
                        {describeDirection(rule)}
                      </span>
                    </td>
                    <td className="px-3 py-2 text-xs text-ink-600">
                      {rule.base_rate_kbps
                        ? formatKbps(rule.base_rate_kbps)
                        : t("Unlimited")}
                    </td>
                    <td className="px-3 py-2 text-xs leading-5 text-ink-600">
                      {rule.daily_quota
                        ? t(
                            rule.daily_quota.exceeded === "block_new_flows"
                              ? "{quota}; then block new connections"
                              : "{quota}; then limit to {rate}",
                            {
                              quota: formatBytes(rule.daily_quota.bytes),
                              rate:
                                rule.daily_quota.exceeded === "block_new_flows"
                                  ? ""
                                  : formatKbps(rule.daily_quota.exceeded.throttle.kbps),
                            },
                          )
                        : t("Unlimited")}
                    </td>
                    <td className="whitespace-nowrap px-3 py-2">
                      <div className="flex gap-1.5">
                        <button
                          className="btn-ghost btn-sm"
                          onClick={() => openEdit(rule)}
                        >
                          {t("Edit")}
                        </button>
                        <button
                          className="btn-danger btn-sm"
                          onClick={() => void removeRule(rule.id)}
                        >
                          {t("Delete")}
                        </button>
                      </div>
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </section>

      {draft ? (
        <section className="mb-6 rounded-2xl border border-brand-100 bg-brand-50/40 p-4">
          <div className="mb-3 flex flex-wrap items-start justify-between gap-2">
            <div>
              <h3 className="text-sm font-semibold text-ink-900">
                {editingId === null ? t("Add rule") : t("Edit rule")}
              </h3>
              <p className="mt-0.5 text-xs text-ink-400">
                {t("Fill in the form and save. The rule JSON is generated automatically; leave selector fields blank to match all publishers.")}
              </p>
            </div>
          </div>
          <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
            <label className="field">
              <span>{t("Rule ID")}</span>
              <input
                className="input font-mono"
                value={draft.id}
                onChange={(event) => updateDraft("id", event.target.value)}
                placeholder="peer-client-a"
              />
            </label>
            <label className="field">
              <span>{t("Direction")}</span>
              <select
                className="input"
                value={draft.direction}
                onChange={(event) =>
                  updateDraft("direction", event.target.value as RuleDraft["direction"])
                }
              >
                <option value="both">{t("Both")}</option>
                <option value="upload">{t("Upload")}</option>
                <option value="download">{t("Download")}</option>
              </select>
            </label>
            <label className="field">
              <span>{t("Identity")}</span>
              <select
                className="input"
                value={draft.vip}
                onChange={(event) =>
                  updateDraft("vip", event.target.value as RuleDraft["vip"])
                }
              >
                <option value="any">{t("All identities")}</option>
                <option value="vip">{t("VIP only")}</option>
                <option value="normal">{t("Non-VIP only")}</option>
              </select>
            </label>
            <label className="field md:col-span-2 xl:col-span-3">
              <span>{t("Peers (comma separated)")}</span>
              <input
                className="input font-mono"
                value={draft.peers}
                onChange={(event) => updateDraft("peers", event.target.value)}
                placeholder="client-a, client-b"
              />
            </label>
            <label className="field">
              <span>{t("Services (comma separated)")}</span>
              <input
                className="input font-mono"
                value={draft.services}
                onChange={(event) => updateDraft("services", event.target.value)}
                placeholder="svc-http, svc-tcp"
              />
            </label>
            <label className="field">
              <span>{t("Domains (comma separated)")}</span>
              <input
                className="input font-mono"
                value={draft.domains}
                onChange={(event) => updateDraft("domains", event.target.value)}
                placeholder="api.example.com, *.example.com"
              />
            </label>
            <label className="field">
              <span>{t("Destination IPs (CIDR, comma separated)")}</span>
              <input
                className="input font-mono"
                value={draft.destinationIps}
                onChange={(event) =>
                  updateDraft("destinationIps", event.target.value)
                }
                placeholder="10.0.0.0/8, 127.0.0.1/32"
              />
            </label>
            <label className="field">
              <span>{t("Base rate (blank = unlimited)")}</span>
              <span className="flex gap-2">
                <input
                  className="input"
                  inputMode="decimal"
                  value={draft.baseRate}
                  onChange={(event) => updateDraft("baseRate", event.target.value)}
                  placeholder="2"
                />
                <select
                  className="input w-28"
                  value={draft.baseRateUnit}
                  onChange={(event) =>
                    updateDraft(
                      "baseRateUnit",
                      event.target.value as RuleDraft["baseRateUnit"],
                    )
                  }
                >
                  <option value="Mbps">Mbps</option>
                  <option value="kbps">kbps</option>
                </select>
              </span>
            </label>
            <label className="field">
              <span>{t("Daily quota (blank = unlimited)")}</span>
              <span className="flex gap-2">
                <input
                  className="input"
                  inputMode="decimal"
                  value={draft.quota}
                  onChange={(event) => updateDraft("quota", event.target.value)}
                  placeholder="10"
                />
                <select
                  className="input w-28"
                  value={draft.quotaUnit}
                  onChange={(event) =>
                    updateDraft(
                      "quotaUnit",
                      event.target.value as RuleDraft["quotaUnit"],
                    )
                  }
                >
                  <option value="GB">GB</option>
                  <option value="MB">MB</option>
                  <option value="KB">KB</option>
                  <option value="B">B</option>
                </select>
              </span>
            </label>
            <label className="field">
              <span>{t("After daily quota is used up")}</span>
              <select
                className="input"
                value={draft.exceedAction}
                onChange={(event) =>
                  updateDraft(
                    "exceedAction",
                    event.target.value as RuleDraft["exceedAction"],
                  )
                }
              >
                <option value="throttle">{t("Throttle existing and new connections")}</option>
                <option value="block_new_flows">{t("Block new connections")}</option>
              </select>
            </label>
            {throttleNeedsRate ? (
              <label className="field">
                <span>{t("Rate after quota")}</span>
                <span className="flex gap-2">
                  <input
                    className="input"
                    inputMode="decimal"
                    value={draft.exceedRate}
                    onChange={(event) =>
                      updateDraft("exceedRate", event.target.value)
                    }
                    placeholder="1"
                  />
                  <select
                    className="input w-28"
                    value={draft.exceedRateUnit}
                    onChange={(event) =>
                      updateDraft(
                        "exceedRateUnit",
                        event.target.value as RuleDraft["exceedRateUnit"],
                      )
                    }
                  >
                    <option value="Mbps">Mbps</option>
                    <option value="kbps">kbps</option>
                  </select>
                </span>
              </label>
            ) : null}
            <label className="field">
              <span>{t("Enabled")}</span>
              <span className="flex h-9 items-center gap-2 text-sm text-ink-800">
                <input
                  type="checkbox"
                  className="h-4 w-4 accent-brand-600"
                  checked={draft.enabled}
                  onChange={(event) => updateDraft("enabled", event.target.checked)}
                />
                {t("Rule is enabled")}
              </span>
            </label>
          </div>
          <p className="mt-3 text-xs leading-5 text-ink-500">
            {t("Selector fields are combined with AND across categories and OR within a list; leave them empty to match all publishers. Domain matching uses the domains bound to the published service (not the request Host). Destination IP rules are evaluated on the publishing node against the real local target. Rate units are kilobits per second (1 Mbps = 1000 kbps, 1 kbps = 125 B/s); quota units use binary 1024.")}
          </p>
          <div className="mt-4 flex flex-wrap gap-2">
            <button className="btn-primary" onClick={() => void saveDraft()}>
              {t("Save rule")}
            </button>
            <button
              className="btn-ghost"
              onClick={() => {
                setDraft(null);
                setEditingId(null);
              }}
            >
              {t("Cancel")}
            </button>
          </div>
        </section>
      ) : null}

      <details className="rounded-xl border border-line bg-white">
        <summary className="cursor-pointer select-none px-4 py-3 text-sm font-medium text-ink-700">
          {t("Advanced: full rule JSON")}
        </summary>
        <div className="border-t border-line p-4">
          <p className="mb-3 text-xs leading-5 text-ink-500">
            {t("The form above generates this JSON. You can still paste or edit it directly for bulk changes; destination IP rules are evaluated on the publishing node against the real local target address, not on a remote relay node.")}
          </p>
          <textarea
            className="input min-h-[16rem] font-mono text-xs leading-5"
            rows={14}
            value={editor}
            onChange={(event) => setEditor(event.target.value)}
          />
          <div className="mt-3 flex flex-wrap gap-2">
            <button className="btn-primary btn-sm" onClick={() => void saveEditor()}>
              {t("Save full rules")}
            </button>
            <button className="btn-ghost btn-sm" onClick={() => void reload()}>
              {t("Refresh")}
            </button>
          </div>
        </div>
      </details>
    </Card>
  );
}
