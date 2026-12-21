import test from "node:test";
import assert from "node:assert/strict";

import { draftFromRule, draftToRule, emptyDraft } from "./trafficRules.ts";
import type { TrafficRule } from "./types";

test("empty draft produces an unlimited rule targeting all objects", () => {
  const result = draftToRule({ ...emptyDraft(), id: "all" });
  assert.ok("rule" in result);
  assert.deepEqual(result.rule, {
    id: "all",
    enabled: true,
    selector: {},
    direction: "both",
    base_rate_kbps: null,
    daily_quota: null,
  });
});

test("form fields map to rule JSON with units and selector combinations", () => {
  const result = draftToRule({
    ...emptyDraft(),
    id: "peer-a-http",
    enabled: false,
    peers: "client-a，client-b, client-a",
    services: "svc-1\nsvc-2",
    domains: "API.Example.com., *.Example.com",
    destinationIps: "10.0.0.0/8, 127.0.0.1/32",
    vip: "normal",
    direction: "upload",
    baseRate: "0.5",
    baseRateUnit: "Mbps",
    quota: "1.5",
    quotaUnit: "GB",
    exceedAction: "throttle",
    exceedRate: "250",
    exceedRateUnit: "kbps",
  });
  assert.ok("rule" in result);
  assert.deepEqual(result.rule, {
    id: "peer-a-http",
    enabled: false,
    selector: {
      peers: ["client-a", "client-b"],
      services: ["svc-1", "svc-2"],
      domains: [{ exact: "api.example.com" }, { subdomain_of: "example.com" }],
      destination_ips: ["10.0.0.0/8", "127.0.0.1/32"],
      vip: false,
    },
    direction: "upload",
    base_rate_kbps: 500,
    daily_quota: {
      bytes: Math.round(1.5 * 1024 ** 3),
      exceeded: { throttle: { kbps: 250 } },
    },
  });
});

test("block-new-flows quota does not need an exceed rate", () => {
  const result = draftToRule({
    ...emptyDraft(),
    id: "block",
    quota: "64",
    quotaUnit: "KB",
    exceedAction: "block_new_flows",
    exceedRate: "",
  });
  assert.ok("rule" in result);
  assert.deepEqual(result.rule.daily_quota, {
    bytes: 64 * 1024,
    exceeded: "block_new_flows",
  });
  assert.equal(result.rule.base_rate_kbps, null);
});

test("rule JSON round-trips through the form builder", () => {
  const rules: TrafficRule[] = [
    {
      id: "vip",
      enabled: true,
      selector: { vip: true },
      direction: "both",
      base_rate_kbps: 2500,
      daily_quota: null,
    },
    {
      id: "quota",
      enabled: true,
      selector: { peers: ["client-a"], services: ["s1"] },
      direction: "download",
      base_rate_kbps: 333,
      daily_quota: { bytes: 1610612736, exceeded: { throttle: { kbps: 10 } } },
    },
    {
      id: "block",
      enabled: false,
      selector: {
        domains: [{ exact: "a.example.com" }, { subdomain_of: "example.com" }],
        destination_ips: ["10.0.0.0/8"],
      },
      direction: "upload",
      base_rate_kbps: null,
      daily_quota: { bytes: 1024, exceeded: "block_new_flows" },
    },
  ];
  for (const rule of rules) {
    const result = draftToRule(draftFromRule(rule));
    assert.ok("rule" in result, JSON.stringify(result));
    assert.deepEqual(result.rule, rule);
  }
});

test("invalid inputs are rejected instead of silently becoming unlimited", () => {
  const cases: Array<[Partial<ReturnType<typeof emptyDraft>>, string]> = [
    [{ id: "" }, "Rule ID is required"],
    [{ id: "x", baseRate: "abc" }, "Enter a valid number greater than 0"],
    [{ id: "x", baseRate: "0" }, "Enter a valid number greater than 0"],
    [{ id: "x", baseRate: "-1" }, "Enter a valid number greater than 0"],
    [{ id: "x", destinationIps: "10.0.0.1" }, "Invalid CIDR (use e.g. 10.0.0.0/8)"],
    [{ id: "x", domains: "a.*.example.com" }, "Invalid domain pattern (use example.com or *.example.com)"],
    [{ id: "x", quota: "-1" }, "Enter a non-negative number for the daily quota"],
    [{ id: "x", quota: "10", quotaUnit: "MB", exceedAction: "throttle", exceedRate: "" }, "Enter a rate greater than 0 for the quota action"],
    [{ id: "x", quota: "10", quotaUnit: "MB", exceedAction: "throttle", exceedRate: "0" }, "Enter a valid number greater than 0"],
  ];
  for (const [patch, error] of cases) {
    const result = draftToRule({ ...emptyDraft(), ...patch });
    assert.ok("error" in result, JSON.stringify(patch));
    assert.equal(result.error, error, JSON.stringify(patch));
  }
});
