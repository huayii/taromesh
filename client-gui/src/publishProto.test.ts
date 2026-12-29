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
  publishEntryPortForUi,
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

/** GUI 只能让服务器分配入口端口；编辑既有服务必须原样带回（迁移设备设置的端口不能丢）。 */
test("publish form never changes entry port except preserving an existing one", () => {
  for (const proto of ["tcp", "udp"]) {
    assert.equal(publishEntryPortForUi(proto), 0);
    assert.equal(publishEntryPortForUi(proto, null), 0);
    assert.equal(publishEntryPortForUi(proto, 0), 0);
    for (const port of [1, 80, 20000, 65535]) {
      assert.equal(publishEntryPortForUi(proto, port), port);
    }
    for (const invalid of [-1, 65536, 1.5, Number.NaN]) {
      assert.equal(publishEntryPortForUi(proto, invalid), 0);
    }
  }
  for (const proto of ["http", "https", "ws", "wss"]) {
    assert.equal(publishEntryPortForUi(proto, 20000), 0);
  }
});
