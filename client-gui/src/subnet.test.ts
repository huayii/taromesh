/**
 * 接口网段工具单测：LAN/WAN 快捷勾选项把接口地址换算成网络地址 CIDR。
 *
 * 运行：node --test src/subnet.test.ts（package.json 的 "test" 已包含）。
 */
import test from "node:test";
import assert from "node:assert/strict";

import {
  hasSubnet,
  ifaceSubnet,
  maskPrefix,
  normalizeEntry,
  splitEntries,
  toggleSubnet,
} from "./subnet.ts";

test("dotted netmask becomes prefix length", () => {
  assert.equal(maskPrefix("255.255.255.0"), 24);
  assert.equal(maskPrefix("255.255.0.0"), 16);
  assert.equal(maskPrefix("255.255.255.255"), 32);
  assert.equal(maskPrefix("0.0.0.0"), 0);
  assert.equal(maskPrefix("255.255.255.128"), 25);
});

test("prefix-length netmask is accepted as-is", () => {
  assert.equal(maskPrefix("24"), 24);
  assert.equal(maskPrefix("8"), 8);
  assert.equal(maskPrefix("33"), null);
});

test("non-contiguous or malformed netmask is rejected", () => {
  assert.equal(maskPrefix("255.0.255.0"), null);
  assert.equal(maskPrefix("255.255.255.1"), null);
  assert.equal(maskPrefix("not-a-mask"), null);
  assert.equal(maskPrefix(""), null);
});

test("interface address and netmask produce the network address", () => {
  assert.equal(ifaceSubnet("198.18.10.251", "255.255.255.0"), "198.18.10.0/24");
  // 前缀形式同样可用（uci 里两种都存在）
  assert.equal(ifaceSubnet("198.18.10.251", "24"), "198.18.10.0/24");
  // 主机位一律抹掉，/32 与 /8 边界也对
  assert.equal(ifaceSubnet("10.20.30.40", "255.255.128.0"), "10.20.0.0/17");
  assert.equal(ifaceSubnet("172.16.5.4", "255.255.255.255"), "172.16.5.4/32");
  assert.equal(ifaceSubnet("172.31.5.4", "255.0.0.0"), "172.0.0.0/8");
});

test("interface without an address yields nothing", () => {
  assert.equal(ifaceSubnet("", "255.255.255.0"), null);
  assert.equal(ifaceSubnet("0.0.0.0", "255.255.255.0"), null);
  assert.equal(ifaceSubnet("198.18.10.251", ""), null);
});

test("entries normalize to their network address", () => {
  assert.equal(normalizeEntry("198.18.10.0/24"), "198.18.10.0/24");
  assert.equal(normalizeEntry("198.18.10.5/24"), "198.18.10.0/24");
  assert.equal(normalizeEntry(" 198.18.10.5 "), "198.18.10.5/32");
  assert.equal(normalizeEntry("198.18.10.0/33"), null);
  assert.equal(normalizeEntry(""), null);
});

test("text is split on commas and whitespace like the backend does", () => {
  assert.deepEqual(splitEntries(" 198.18.10.0/24,198.18.11.0/24 "), [
    "198.18.10.0/24",
    "198.18.11.0/24",
  ]);
  assert.deepEqual(splitEntries("198.18.10.0/24\n10.0.0.0/8\t172.16.0.0/12"), [
    "198.18.10.0/24",
    "10.0.0.0/8",
    "172.16.0.0/12",
  ]);
  assert.deepEqual(splitEntries("   "), []);
});

test("membership compares network addresses, not raw text", () => {
  assert.equal(hasSubnet("198.18.10.0/24", "198.18.10.0/24"), true);
  assert.equal(hasSubnet("198.18.10.5/24", "198.18.10.0/24"), true);
  assert.equal(hasSubnet("198.18.11.0/24", "198.18.10.0/24"), false);
  assert.equal(hasSubnet("", "198.18.10.0/24"), false);
});

test("checking appends the subnet and unchecking removes it", () => {
  assert.equal(toggleSubnet("", "198.18.10.0/24", true), "198.18.10.0/24");
  assert.equal(
    toggleSubnet("198.18.11.0/24", "198.18.10.0/24", true),
    "198.18.11.0/24, 198.18.10.0/24",
  );
  assert.equal(
    toggleSubnet("198.18.11.0/24, 198.18.10.0/24", "198.18.10.0/24", false),
    "198.18.11.0/24",
  );
  // 已经是等价写法时不重复添加
  assert.equal(toggleSubnet("198.18.10.5/24", "198.18.10.0/24", true), "198.18.10.0/24");
});

test("LAN and WAN subnets can be selected at the same time", () => {
  const lan = "198.18.10.0/24";
  const wan = "10.133.147.0/24";
  const both = toggleSubnet(toggleSubnet("", lan, true), wan, true);
  assert.equal(both, `${lan}, ${wan}`);
  assert.equal(hasSubnet(both, lan), true);
  assert.equal(hasSubnet(both, wan), true);
  // 取消其中一个不影响另一个
  assert.equal(toggleSubnet(both, lan, false), wan);
});

test("invalid subnet leaves the text untouched", () => {
  assert.equal(toggleSubnet("198.18.11.0/24", "", true), "198.18.11.0/24");
});
