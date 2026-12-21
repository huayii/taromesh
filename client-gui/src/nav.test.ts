/**
 * 导航可见性单测：config.ini 禁用的核心功能必须从左侧/底部导航消失。
 *
 * 运行：`node --test src/nav.test.ts`（package.json 的 `pnpm test` 已包含）。
 */
import test from "node:test";
import assert from "node:assert/strict";

import { visibleNav } from "./nav.ts";
import type { AppConfig } from "./types";

function config(
  wireguard: boolean,
  rdp: boolean,
  publish: boolean,
  extra: Partial<AppConfig> = {},
): AppConfig {
  return {
    wireguard: { enabled: wireguard },
    rdp: { enabled: rdp },
    publish: { enabled: publish },
    ...extra,
  } as unknown as AppConfig;
}

const keys = (items: { key: string }[]) => items.map((item) => item.key);

/** 模拟桌面端（Tauri 注入 `__TAURI_INTERNALS__`）。 */
function asDesktop<T>(run: () => T): T {
  const original = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = { __TAURI_INTERNALS__: {} };
  try {
    return run();
  } finally {
    (globalThis as { window?: unknown }).window = original;
  }
}

test("desktop shows mesh, remote desktop and tunneling when enabled", () => {
  asDesktop(() => {
    const items = keys(visibleNav(null, config(true, true, true)));
    assert.ok(items.includes("mesh"), items.join(","));
    assert.ok(items.includes("rdp"), items.join(","));
    assert.ok(items.includes("publish"), items.join(","));
  });
});

test("disabled remote desktop hides its tab", () => {
  asDesktop(() => {
    const items = keys(visibleNav(null, config(true, false, true)));
    assert.ok(!items.includes("rdp"), items.join(","));
    assert.ok(items.includes("mesh"));
    assert.ok(items.includes("publish"));
  });
});

test("disabled wireguard hides the mesh tab", () => {
  asDesktop(() => {
    const items = keys(visibleNav(null, config(false, true, true)));
    assert.ok(!items.includes("mesh"), items.join(","));
    assert.ok(items.includes("rdp"));
  });
});

test("disabled publish hides the tunneling tab", () => {
  asDesktop(() => {
    const items = keys(visibleNav(null, config(true, true, false)));
    assert.ok(!items.includes("publish"), items.join(","));
    assert.ok(items.includes("mesh"));
  });
});

test("browser edition never shows remote desktop", () => {
  const original = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = undefined;
  try {
    const items = keys(visibleNav({ web: true, router: false, rdp: true, server: false }, config(true, true, true)));
    assert.ok(!items.includes("rdp"), items.join(","));
    assert.ok(items.includes("mesh"));
  } finally {
    (globalThis as { window?: unknown }).window = original;
  }
});

test("traffic control follows effective config and mode default", () => {
  asDesktop(() => {
    const normal = keys(
      visibleNav(null, config(true, true, true, { mode: "normal", traffic: { enabled: false } })),
    );
    assert.ok(!normal.includes("traffic"), normal.join(","));
    const server = keys(
      visibleNav(null, config(true, true, true, { mode: "server", traffic: { enabled: true } })),
    );
    assert.ok(server.includes("traffic"), server.join(","));
    // 显式覆盖：normal 也可打开，server 也可关闭。
    const forcedOn = keys(
      visibleNav(null, config(true, true, true, { mode: "normal", traffic: { enabled: true } })),
    );
    assert.ok(forcedOn.includes("traffic"), forcedOn.join(","));
    const forcedOff = keys(
      visibleNav(null, config(true, true, true, { mode: "server", traffic: { enabled: false } })),
    );
    assert.ok(!forcedOff.includes("traffic"), forcedOff.join(","));
    // 旧后端缺少 traffic 字段时按 mode 默认。
    const legacyNormal = keys(
      visibleNav(null, config(true, true, true, { mode: "normal" } as Partial<AppConfig>)),
    );
    assert.ok(!legacyNormal.includes("traffic"), legacyNormal.join(","));
    const legacyServer = keys(
      visibleNav(null, config(true, true, true, { mode: "server" } as Partial<AppConfig>)),
    );
    assert.ok(legacyServer.includes("traffic"), legacyServer.join(","));
  });
});
