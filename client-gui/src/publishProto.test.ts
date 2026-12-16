/**
 * 发布协议判定与选项可见性单测。
 *
 * 运行：node --test src/publishProto.test.ts（package.json 的 "test" 已包含）。
 */
import test from "node:test";
import assert from "node:assert/strict";

import {
  isTlsWebProto,
  isWebProto,
  publishProtoOptions,
  webDefaultPort,
} from "./publishProto.ts";

test("web publish covers http/https/ws/wss and nothing else", () => {
  for (const proto of ["http", "https", "ws", "wss"]) {
    assert.ok(isWebProto(proto), proto);
  }
  for (const proto of ["tcp", "udp", "", "smtp", "ftp"]) {
    assert.ok(!isWebProto(proto), proto);
  }
});

test("only https and wss use the 443 TLS entry", () => {
  for (const proto of ["https", "wss"]) {
    assert.ok(isTlsWebProto(proto), proto);
  }
  for (const proto of ["http", "ws", "tcp", "udp"]) {
    assert.ok(!isTlsWebProto(proto), proto);
  }
});

test("web default port follows the TLS flag", () => {
  assert.equal(webDefaultPort("https"), 443);
  assert.equal(webDefaultPort("wss"), 443);
  assert.equal(webDefaultPort("http"), 80);
  assert.equal(webDefaultPort("ws"), 80);
});

/** WS/WSS 默认不出现在协议下拉里，配置打开后才追加到末尾。 */
test("proto options hide ws/wss by default and expose them when enabled", () => {
  assert.deepEqual(publishProtoOptions(false), ["tcp", "udp", "http", "https"]);
  assert.deepEqual(
    publishProtoOptions(true),
    ["tcp", "udp", "http", "https", "ws", "wss"],
  );
});

/** 开关关闭时编辑既有 ws/wss 服务，必须保留它自己那一项，不能让选项消失。 */
test("editing an existing ws/wss service keeps its option when the switch is off", () => {
  assert.deepEqual(publishProtoOptions(false, "ws"), ["tcp", "udp", "http", "https", "ws"]);
  assert.deepEqual(publishProtoOptions(false, "wss"), ["tcp", "udp", "http", "https", "wss"]);
  assert.deepEqual(publishProtoOptions(false, "http"), ["tcp", "udp", "http", "https"]);
});
