/**
 * 流量控制规则表单 ↔ traffic_policy::Rule JSON 的纯转换/校验。
 * 单位约定：
 * - 速率输入 Mbps/kbps，JSON 存 kbps（千比特/秒，1 kbps = 125 B/s）；
 * - 额度输入 B/KB/MB/GB（二进制 1024 换算），JSON 存 bytes；
 * - 列表字段用逗号/空白/中文逗号分隔；域名 *.example.com 表示子域名通配。
 */
import type { TrafficRule } from "./types";

export type RateUnit = "Mbps" | "kbps";
export type QuotaUnit = "B" | "KB" | "MB" | "GB";
export type VipChoice = "any" | "vip" | "normal";

export interface RuleDraft {
  id: string;
  enabled: boolean;
  peers: string;
  services: string;
  domains: string;
  destinationIps: string;
  vip: VipChoice;
  direction: "both" | "upload" | "download";
  baseRate: string;
  baseRateUnit: RateUnit;
  quota: string;
  quotaUnit: QuotaUnit;
  exceedAction: "throttle" | "block_new_flows";
  exceedRate: string;
  exceedRateUnit: RateUnit;
}

export function emptyDraft(): RuleDraft {
  return {
    id: "",
    enabled: true,
    peers: "",
    services: "",
    domains: "",
    destinationIps: "",
    vip: "any",
    direction: "both",
    baseRate: "",
    baseRateUnit: "Mbps",
    quota: "",
    quotaUnit: "GB",
    exceedAction: "throttle",
    exceedRate: "1",
    exceedRateUnit: "Mbps",
  };
}

function splitList(raw: string): string[] {
  const seen = new Set<string>();
  const values: string[] = [];
  for (const part of raw.split(/[\s,，;；]+/)) {
    const value = part.trim();
    if (value && !seen.has(value)) {
      seen.add(value);
      values.push(value);
    }
  }
  return values;
}

function rateToDraft(kbps: number | null | undefined): { value: string; unit: RateUnit } {
  if (kbps == null) return { value: "", unit: "Mbps" };
  if (kbps > 0 && kbps % 1000 === 0) return { value: String(kbps / 1000), unit: "Mbps" };
  return { value: String(kbps), unit: "kbps" };
}

const QUOTA_UNITS: Array<[QuotaUnit, number]> = [
  ["GB", 1024 ** 3],
  ["MB", 1024 ** 2],
  ["KB", 1024],
  ["B", 1],
];

function quotaToDraft(bytes: number | null | undefined): { value: string; unit: QuotaUnit } {
  if (bytes == null) return { value: "", unit: "GB" };
  for (const [unit, factor] of QUOTA_UNITS) {
    if (bytes > 0 && bytes % factor === 0) {
      return { value: String(bytes / factor), unit };
    }
  }
  return { value: String(bytes), unit: "B" };
}

function quotaFactor(unit: QuotaUnit): number {
  return QUOTA_UNITS.find(([name]) => name === unit)?.[1] ?? 1;
}

function parseRateToKbps(raw: string, unit: RateUnit): { kbps: number | null } | { error: string } {
  const value = raw.trim();
  if (!value) return { kbps: null };
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    return { error: "Enter a valid number greater than 0" };
  }
  const kbps = Math.round(parsed * (unit === "Mbps" ? 1000 : 1));
  if (!Number.isSafeInteger(kbps) || kbps <= 0) {
    return { error: "Enter a valid number greater than 0" };
  }
  return { kbps };
}

export function draftFromRule(rule: TrafficRule): RuleDraft {
  const selector = rule.selector ?? {};
  const base = rateToDraft(rule.base_rate_kbps ?? null);
  const quota = quotaToDraft(rule.daily_quota?.bytes ?? null);
  const exceeded = rule.daily_quota?.exceeded;
  const block =
    exceeded === "block_new_flows" ||
    (typeof exceeded === "object" && exceeded !== null && !("throttle" in exceeded));
  const throttledKbps =
    typeof exceeded === "object" && exceeded !== null && "throttle" in exceeded
      ? exceeded.throttle.kbps
      : 1000;
  const throttle = rateToDraft(throttledKbps);
  return {
    id: rule.id,
    enabled: rule.enabled !== false,
    peers: (selector.peers ?? []).join(", "),
    services: (selector.services ?? []).join(", "),
    domains: (selector.domains ?? [])
      .map((domain) => ("exact" in domain ? domain.exact : `*.${domain.subdomain_of}`))
      .join(", "),
    destinationIps: (selector.destination_ips ?? []).join(", "),
    vip: selector.vip === true ? "vip" : selector.vip === false ? "normal" : "any",
    direction: rule.direction === "upload" || rule.direction === "download" ? rule.direction : "both",
    baseRate: base.value,
    baseRateUnit: base.unit,
    quota: quota.value,
    quotaUnit: quota.unit,
    exceedAction: block ? "block_new_flows" : "throttle",
    exceedRate: throttle.value,
    exceedRateUnit: throttle.unit,
  };
}

export function draftToRule(draft: RuleDraft): { rule: TrafficRule } | { error: string } {
  const id = draft.id.trim();
  if (!id) return { error: "Rule ID is required" };

  const selector: NonNullable<TrafficRule["selector"]> = {};
  const peers = splitList(draft.peers);
  if (peers.length) selector.peers = peers;
  const services = splitList(draft.services);
  if (services.length) selector.services = services;

  const domains: Array<{ exact: string } | { subdomain_of: string }> = [];
  for (const raw of splitList(draft.domains)) {
    const value = raw.toLowerCase().replace(/\.+$/, "");
    if (value.startsWith("*.")) {
      const parent = value.slice(2);
      if (!parent || parent.includes("*")) {
        return { error: "Invalid domain pattern (use example.com or *.example.com)" };
      }
      domains.push({ subdomain_of: parent });
    } else if (!value || value.includes("*")) {
      return { error: "Invalid domain pattern (use example.com or *.example.com)" };
    } else {
      domains.push({ exact: value });
    }
  }
  if (domains.length) selector.domains = domains;

  const destinationIps = splitList(draft.destinationIps);
  for (const cidr of destinationIps) {
    if (!/^[^/\s]+\/\d{1,3}$/.test(cidr)) {
      return { error: "Invalid CIDR (use e.g. 10.0.0.0/8)" };
    }
  }
  if (destinationIps.length) selector.destination_ips = destinationIps;

  if (draft.vip === "vip") selector.vip = true;
  else if (draft.vip === "normal") selector.vip = false;

  const base = parseRateToKbps(draft.baseRate, draft.baseRateUnit);
  if ("error" in base) return { error: base.error };

  let dailyQuota: TrafficRule["daily_quota"] = null;
  const quotaRaw = draft.quota.trim();
  if (quotaRaw) {
    const parsed = Number(quotaRaw);
    if (!Number.isFinite(parsed) || parsed < 0) {
      return { error: "Enter a non-negative number for the daily quota" };
    }
    const bytes = Math.round(parsed * quotaFactor(draft.quotaUnit));
    if (!Number.isSafeInteger(bytes)) {
      return { error: "Value is too large" };
    }
    if (bytes > 0) {
      if (draft.exceedAction === "block_new_flows") {
        dailyQuota = { bytes, exceeded: "block_new_flows" };
      } else {
        const exceed = parseRateToKbps(draft.exceedRate, draft.exceedRateUnit);
        if ("error" in exceed) return { error: exceed.error };
        if (exceed.kbps == null) {
          return { error: "Enter a rate greater than 0 for the quota action" };
        }
        dailyQuota = { bytes, exceeded: { throttle: { kbps: exceed.kbps } } };
      }
    }
  }

  return {
    rule: {
      id,
      enabled: draft.enabled,
      selector,
      direction: draft.direction,
      base_rate_kbps: base.kbps,
      daily_quota: dailyQuota,
    },
  };
}
