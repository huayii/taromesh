import test from "node:test";
import assert from "node:assert/strict";
import {
  SERVER_PROBE_INTERVAL_MS,
  RECONNECT_COUNTDOWN_SECONDS,
  connectionNoticeAfterProbe,
  tickReconnectCountdown,
} from "./connection.ts";

// 回归：静默断网时必须出现与启动失败相同的重连提示（历史 bug：界面无提示）。
test("failed control-plane probes show the server reconnect notice", () => {
  for (let i = 0; i < 200; i++) {
    assert.equal(connectionNoticeAfterProbe(false), "server");
    assert.equal(connectionNoticeAfterProbe(true), null);
  }
  assert.ok(SERVER_PROBE_INTERVAL_MS > 0 && SERVER_PROBE_INTERVAL_MS <= 15_000);
  assert.ok(RECONNECT_COUNTDOWN_SECONDS > 0 && RECONNECT_COUNTDOWN_SECONDS <= 10);
});

test("countdown reaches zero once and never wraps negative", () => {
  let seconds = RECONNECT_COUNTDOWN_SECONDS;
  const seen = [seconds];
  for (let i = 0; i < RECONNECT_COUNTDOWN_SECONDS + 3; i++) {
    seconds = tickReconnectCountdown(seconds);
    seen.push(seconds);
  }
  assert.deepEqual(seen, [5, 4, 3, 2, 1, 0, 0, 0, 0]);
  for (const value of [-10, -0.5, 0, Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.equal(tickReconnectCountdown(value), 0);
  }
});
