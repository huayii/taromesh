#!/usr/bin/env node
// 版本号统一传播脚本。
//
// 唯一真源是根 Cargo.toml 的 [workspace.package] version（语义版本）与
// [workspace.metadata.taromesh] version_code（单调构建号）。本脚本把它们
// 幂等写入各平台清单，避免 9 处版本号互相漂移。
//
// 用法：
//   node scripts/sync-version.mjs           # 写入；有改动则打印并返回 0
//   node scripts/sync-version.mjs --check   # 只检查；有漂移则返回 1（CI 用）
//
// 只改动匹配到的片段，保留原有缩进 / CRLF / BOM。

import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");
const CHECK = process.argv.includes("--check");

/** 从根 Cargo.toml 读出语义版本与构建号（按 section 逐行扫描，避免误匹配）。 */
function parseCanonical() {
  const text = readFileSync(join(root, "Cargo.toml"), "utf8");
  let section = "";
  let version = null;
  let versionCode = null;
  for (const line of text.split(/\r?\n/)) {
    const head = line.match(/^\s*\[([^\]]+)\]/);
    if (head) {
      section = head[1].trim();
      continue;
    }
    if (section === "workspace.package") {
      const m = line.match(/^\s*version\s*=\s*"([^"]+)"/);
      if (m) version = m[1];
    } else if (section === "workspace.metadata.taromesh") {
      const m = line.match(/^\s*version_code\s*=\s*(\d+)/);
      if (m) versionCode = Number(m[1]);
    }
  }
  if (!version) throw new Error("根 Cargo.toml 缺少 [workspace.package] version");
  if (versionCode == null) {
    throw new Error("根 Cargo.toml 缺少 [workspace.metadata.taromesh] version_code");
  }
  return { version, versionCode };
}

const { version: V, versionCode: C } = parseCanonical();

// 文档与官网里的当前版本号（不误伤 198.18.10.0 之类的 IP/四段版本）。
const patchCurrentVersion = (t) =>
  t.replace(/(?<![\d.])\d+\.\d+\.\d+(?!\d|\.\d)/g, V);

/**
 * 每个目标：相对仓库根的文件 + patch(text) 函数（纯字符串替换）。
 * patch 返回新文本；若与原文相同则视为无漂移。
 */
const targets = [
  {
    file: "client-gui/src-tauri/Cargo.toml",
    patch: (t) => t.replace(/^version\s*=\s*"[^"]+"/m, `version = "${V}"`),
  },
  {
    file: "client-gui/src-tauri/tauri.conf.json",
    patch: (t) => t.replace(/"version"\s*:\s*"[^"]+"/, `"version": "${V}"`),
  },
  {
    file: "client-gui/package.json",
    patch: (t) => t.replace(/"version"\s*:\s*"[^"]+"/, `"version": "${V}"`),
  },
  {
    file: "taromesh-web/package.json",
    patch: (t) => t.replace(/"version"\s*:\s*"[^"]+"/, `"version": "${V}"`),
  },
  {
    file: "taromesh-web/src/lib/site-config.ts",
    patch: (t) =>
      t.replace(/export const RELEASE_VERSION = "[^"]+";/, `export const RELEASE_VERSION = "${V}";`),
  },
  { file: "taromesh-web/src/lib/i18n.ts", patch: patchCurrentVersion },
  { file: "taromesh-web/src/lib/docs/content.en.ts", patch: patchCurrentVersion },
  { file: "taromesh-web/src/lib/docs/content.zh.ts", patch: patchCurrentVersion },
  { file: "taromesh-web/README.md", patch: patchCurrentVersion },
  {
    file: "client-gui/src/components/About.tsx",
    patch: (t) =>
      t.replace(/export const APP_VERSION = "[^"]+";/, `export const APP_VERSION = "${V}";`),
  },
  {
    file: "client-gui/src/App.tsx",
    patch: (t) => t.replace(/\{brandName\} v[0-9][0-9A-Za-z.\-]*/, `{brandName} v${V}`),
  },
  {
    file: "android/app/build.gradle.kts",
    patch: (t) =>
      t
        .replace(/versionCode\s*=\s*\d+/, `versionCode = ${C}`)
        .replace(/versionName\s*=\s*"[^"]+"/, `versionName = "${V}"`),
  },
  {
    file: "ios/xcode-ios/project.yml",
    patch: (t) =>
      t
        .replace(/CFBundleShortVersionString:\s*"[^"]+"/g, `CFBundleShortVersionString: "${V}"`)
        .replace(/CFBundleVersion:\s*"[^"]+"/g, `CFBundleVersion: "${C}"`),
  },
  {
    // NE 的 Info.plist 由 build-ne.sh heredoc 生成（key/string 同行）。
    file: "ios/build-ne.sh",
    patch: (t) =>
      t
        .replace(
          /(<key>CFBundleShortVersionString<\/key><string>)[^<]+(<\/string>)/g,
          `$1${V}$2`,
        )
        .replace(/(<key>CFBundleVersion<\/key><string>)[^<]+(<\/string>)/g, `$1${C}$2`),
  },
  {
    file: "ios/xcode/TrayHelper/Info.plist",
    patch: (t) =>
      t
        .replace(
          /(<key>CFBundleShortVersionString<\/key>\s*<string>)[^<]+(<\/string>)/g,
          `$1${V}$2`,
        )
        .replace(/(<key>CFBundleVersion<\/key>\s*<string>)[^<]+(<\/string>)/g, `$1${C}$2`),
  },
  {
    file: "ios/TaroMeshIOS/SettingsView.swift",
    patch: (t) =>
      t.replace(
        /(Text\("版本"\)\s*\n\s*Spacer\(\)\s*\n\s*Text\(")[^"]+("\))/,
        `$1${V}$2`,
      ),
  },
  {
    file: "openwrt/package/taromesh/Makefile",
    patch: (t) => t.replace(/^PKG_VERSION:=.*$/m, `PKG_VERSION:=${V}`),
  },
  {
    file: "openwrt/package/taromesh/Makefile.mips",
    patch: (t) => t.replace(/^PKG_VERSION:=.*$/m, `PKG_VERSION:=${V}`),
  },
  {
    file: "openwrt/package/taromesh/Makefile.generic",
    patch: (t) => t.replace(/^PKG_VERSION:=.*$/m, `PKG_VERSION:=${V}`),
  },
];

let drift = 0;
let written = 0;

for (const { file, patch } of targets) {
  const abs = join(root, file);
  if (!existsSync(abs)) {
    console.warn(`[skip] 不存在: ${file}`);
    continue;
  }
  const original = readFileSync(abs, "utf8");
  const updated = patch(original);
  if (updated === original) continue;

  if (CHECK) {
    console.error(`[drift] ${file}`);
    drift += 1;
  } else {
    writeFileSync(abs, updated, "utf8");
    console.log(`[sync]  ${file}`);
    written += 1;
  }
}

if (CHECK) {
  if (drift > 0) {
    console.error(
      `\n版本漂移 ${drift} 处：请运行 \`node scripts/sync-version.mjs\` 后提交。`,
    );
    process.exit(1);
  }
  console.log(`版本一致：${V}（build ${C}）`);
} else {
  console.log(
    written > 0
      ? `已同步 ${written} 个文件到 ${V}（build ${C}）`
      : `版本已一致：${V}（build ${C}），无需改动`,
  );
}
