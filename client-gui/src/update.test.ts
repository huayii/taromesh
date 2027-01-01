/**
 * 更新地址/版本比较/浏览器检查回归测试。
 *
 * 运行：`node --test src/update.test.ts`（package.json 的 `pnpm test` 已包含）。
 */
import test from "node:test";
import assert from "node:assert/strict";

import {
  DEFAULT_UPDATE_BASE_URL,
  DEFAULT_WEBSITE_URL,
  checkBrowserUpdate,
  checkDeviceUpdate,
  downloadClientUrl,
  isMandatoryUpdate,
  normalizeUpdateCheck,
  resolveUpdateBaseUrl,
  resolveWebsiteUrl,
  updateCheckUrl,
  versionCompare,
} from "./update.ts";

test("update URL default uses the dedicated update subdomain", () => {
  assert.equal(DEFAULT_UPDATE_BASE_URL, "https://update.taromesh.com");
  assert.equal(resolveUpdateBaseUrl(""), DEFAULT_UPDATE_BASE_URL);
  assert.equal(resolveUpdateBaseUrl("  "), DEFAULT_UPDATE_BASE_URL);
  assert.equal(resolveUpdateBaseUrl("https://cfg.example/"), "https://cfg.example");
  assert.equal(
    updateCheckUrl("https://cfg.example/", "openwrt", "0.1.2"),
    "https://cfg.example/api/v1/update/check?platform=openwrt&arch=&channel=stable&current_version=0.1.2",
  );
});

test("website URL default and download page", () => {
  assert.equal(DEFAULT_WEBSITE_URL, "https://www.taromesh.com");
  assert.equal(resolveWebsiteUrl(""), DEFAULT_WEBSITE_URL);
  assert.equal(resolveWebsiteUrl("https://site.example/"), "https://site.example");
  assert.equal(downloadClientUrl(""), "https://www.taromesh.com/download");
  assert.equal(downloadClientUrl("https://site.example/"), "https://site.example/download");
});

test("version compare and mandatory update match the Rust rules", () => {
  assert.equal(versionCompare("0.1.2", "0.1.2"), 0);
  assert.equal(versionCompare("0.1.2", "0.1.3"), -1);
  assert.equal(versionCompare("0.2.0", "0.1.9"), 1);
  assert.equal(versionCompare("1.0.0", "1.0.0-rc.1"), 1);
  assert.equal(versionCompare("1.0.0-rc.1", "1.0.0-rc.2"), -1);
  assert.equal(versionCompare("0.1.2+build5", "0.1.2"), 0);

  assert.equal(isMandatoryUpdate("0.1.2", "0.1.3"), true);
  assert.equal(isMandatoryUpdate("0.1.2", "0.1.2"), false);
  assert.equal(isMandatoryUpdate("0.1.2", ""), false);
  assert.equal(isMandatoryUpdate("0.1.2", undefined), false);

  // 属性化：当前版本严格小于 min_version 当且仅当强制更新。
  for (const [current, min] of [
    ["0.1.1", "0.1.2"],
    ["0.1.2", "0.2.0"],
    ["1.9.9", "2.0.0"],
    ["0.1.2", "0.1.1"],
    ["0.2.0", "0.1.9"],
  ]) {
    assert.equal(isMandatoryUpdate(current, min), versionCompare(current, min) < 0, `${current} vs ${min}`);
  }
});

test("normalizeUpdateCheck derives mandatory from min_version", () => {
  const check = normalizeUpdateCheck(
    { update_available: true, latest_version: "0.2.0", min_version: "0.1.3" },
    "0.1.2",
  );
  assert.equal(check.update_available, true);
  assert.equal(check.mandatory, true);

  // 桌面端 updater 显式给出 mandatory 时保持原值优先。
  const explicit = normalizeUpdateCheck({ update_available: true, mandatory: false }, "0.1.2");
  assert.equal(explicit.mandatory, false);
});

/** 构造最小 Response 模拟对象。 */
function mockResponse(status: number, body: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => (typeof body === "string" ? body : JSON.stringify(body)),
  } as Response;
}

test("browser update check surfaces request failure instead of reporting up to date", async () => {
  const failingFetch = (async () => {
    throw new Error("Failed to fetch");
  }) as unknown as typeof fetch;
  await assert.rejects(
    () =>
      checkBrowserUpdate("https://update.taromesh.com", "0.1.2", {
        platforms: ["openwrt", "linux"],
        fetchImpl: failingFetch,
      }),
    /Failed to fetch/,
  );
});

test("browser update check reports update_available false as null and returns manifest otherwise", async () => {
  const latestFetch = (async () =>
    mockResponse(200, { update_available: false })) as unknown as typeof fetch;
  assert.equal(await checkBrowserUpdate("https://update.taromesh.com", "0.1.2", { fetchImpl: latestFetch }), null);

  const updateFetch = (async () =>
    mockResponse(200, {
      update_available: true,
      latest_version: "0.2.0",
      min_version: "0.1.3",
    })) as unknown as typeof fetch;
  const check = await checkBrowserUpdate("https://update.taromesh.com", "0.1.2", {
    fetchImpl: updateFetch,
  });
  assert.ok(check);
  assert.equal(check?.latest_version, "0.2.0");
  assert.equal(check?.mandatory, true);
});

test("browser update check falls through HTTP errors and throws when all platforms fail", async () => {
  const fetchImpl = (async () => mockResponse(502, {})) as unknown as typeof fetch;
  await assert.rejects(
    () =>
      checkBrowserUpdate("https://update.taromesh.com", "0.1.2", {
        platforms: ["openwrt", "linux"],
        fetchImpl,
      }),
    /HTTP 502/,
  );

  // 第一个平台 404，第二个平台 200 → 使用第二个平台的结果（不应误报失败）。
  const calls: string[] = [];
  const mixedFetch = (async (url: string | URL | Request) => {
    calls.push(String(url));
    return calls.length === 1 ? mockResponse(404, {}) : mockResponse(200, { update_available: false });
  }) as unknown as typeof fetch;
  assert.equal(
    await checkBrowserUpdate("https://update.taromesh.com", "0.1.2", {
      platforms: ["openwrt", "linux"],
      fetchImpl: mixedFetch,
    }),
    null,
  );
  assert.equal(calls.length, 2);
});

test("browser update check continues to the next platform when the first has no artifact", async () => {
  const calls: string[] = [];
  const fetchImpl = (async (url: string | URL | Request) => {
    calls.push(String(url));
    if (calls.length === 1) return mockResponse(200, { update_available: false });
    return mockResponse(200, {
      update_available: true,
      latest_version: "0.3.0",
      min_version: "0.2.0",
    });
  }) as unknown as typeof fetch;
  const check = await checkBrowserUpdate("https://update.taromesh.com", "0.1.2", {
    platforms: ["openwrt", "linux"],
    fetchImpl,
  });
  assert.equal(calls.length, 2);
  assert.equal(check?.latest_version, "0.3.0");
  assert.equal(check?.mandatory, true);
});

test("device update check uses the same-origin backend with the installed architecture", async () => {
  const calls: Array<{ url: string; init?: RequestInit }> = [];
  const fetchImpl = (async (url: string | URL | Request, init?: RequestInit) => {
    calls.push({ url: String(url), init });
    return mockResponse(200, {
      update_available: true,
      latest_version: "0.2.0",
      min_version: "0.1.6",
      url: "https://github.com/huayii/taromesh/releases/download/v0.2.0/openwrt.ipk",
    });
  }) as unknown as typeof fetch;
  const check = await checkDeviceUpdate("0.1.5", { fetchImpl });
  assert.deepEqual(calls.map((call) => call.url), ["/api/update/check"]);
  assert.equal(check?.latest_version, "0.2.0");
  assert.equal(check?.mandatory, true);
});

test("device update check maps latest and backend errors to the existing failure messages", async () => {
  const latestFetch = (async () =>
    mockResponse(200, { update_available: false })) as unknown as typeof fetch;
  const latest = await checkDeviceUpdate("0.1.5", { fetchImpl: latestFetch });
  assert.equal(latest.update_available, false);

  const noCompatibleFetch = (async () =>
    mockResponse(200, {
      update_available: false,
      message: "No update package is available for this runtime and installation kind",
    })) as unknown as typeof fetch;
  const noCompatible = await checkDeviceUpdate("0.1.5", { fetchImpl: noCompatibleFetch });
  assert.equal(noCompatible.update_available, false);
  assert.equal(
    noCompatible.message,
    "No update package is available for this runtime and installation kind",
  );

  const offlineFetch = (async () => {
    throw new Error("Failed to fetch");
  }) as unknown as typeof fetch;
  await assert.rejects(() => checkDeviceUpdate("0.1.5", { fetchImpl: offlineFetch }), /Failed to fetch/);

  const errorFetch = (async () =>
    mockResponse(502, "upstream unavailable")) as unknown as typeof fetch;
  await assert.rejects(
    () => checkDeviceUpdate("0.1.5", { fetchImpl: errorFetch }),
    /upstream unavailable/,
  );
});
