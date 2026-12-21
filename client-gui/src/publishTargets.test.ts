import assert from "node:assert/strict";
import { test } from "node:test";

import { targetLatencyState } from "./publishTargets.ts";

test("probe results never turn an unconnected target into unreachable", () => {
  assert.equal(targetLatencyState(undefined), "pending");
  assert.equal(targetLatencyState(null), "not_connected");
  for (const ms of [0, 1, 50, 3000, Number.MAX_SAFE_INTEGER]) {
    assert.equal(targetLatencyState(ms), "measured");
  }
});
