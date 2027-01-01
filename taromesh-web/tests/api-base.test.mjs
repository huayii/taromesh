import test from "node:test";
import assert from "node:assert/strict";

import {
  OFFICIAL_API_BASE,
  apiBaseForHost,
  isOfficialSiteHost,
  normalizeHost,
  resolveApiBase,
} from "../src/lib/api-base.ts";

test("official website hosts use the official API even when the provider env is stale", () => {
  for (const host of [
    "www.taromesh.com",
    "www.taromesh.com:443",
    "taromesh.com",
    "www.taromesh.com, proxy.internal",
    "proxy.internal, www.taromesh.com",
  ]) {
    assert.equal(apiBaseForHost(host, "https://old-api.invalid:7080"), OFFICIAL_API_BASE, host);
  }
});

test("self-hosted and lookalike domains keep their configured upstream", () => {
  for (const host of [
    "panel.example.com",
    "www.taromesh.com.evil.example",
    "evil-www.taromesh.com",
    "www.taromesh.com.cn",
    "",
  ]) {
    assert.equal(apiBaseForHost(host, "https://panel.example.com"), "https://panel.example.com", host);
  }
});

test("legacy HK configuration migrates but custom deployments do not", () => {
  assert.equal(resolveApiBase("https://signal-hk.example.com:7080"), OFFICIAL_API_BASE);
  assert.equal(resolveApiBase("https://api.signal-hk.example.com/"), OFFICIAL_API_BASE);
  assert.equal(resolveApiBase(" https://panel.example.com:7080/// "), "https://panel.example.com:7080");
  assert.equal(resolveApiBase(""), "");
});

test("host normalization handles ports and trailing dots", () => {
  assert.equal(normalizeHost("WWW.TaroMesh.com:443"), "www.taromesh.com");
  assert.equal(normalizeHost("www.taromesh.com."), "www.taromesh.com");
  assert.equal(isOfficialSiteHost("api.example.com,www.taromesh.com"), true);
});
