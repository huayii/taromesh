// 运行：pnpm test（node --test，直接执行 TypeScript 类型擦除）。
import { test } from "node:test";
import assert from "node:assert/strict";

import {
  createController,
  describeProfile,
  initialProfile,
  step,
  type Environment,
  type Measure,
  type Profile,
} from "./autoProfile.ts";
import { setLang } from "../i18n.ts";

// 断言基于英文文案：显式固定语言，避免宿主系统区域（navigator.language）影响结果。
setLang("en");

const lan: Environment = {
  hostWidth: 1918,
  hostHeight: 918,
  hostCodecs: ["jpeg", "h264"],
  canDecodeH264: true,
  viewportPixelWidth: 1280,
  forceJpeg: false,
  rttMs: 2,
};

const starved: Measure = { drawnFps: 9, gapP95Ms: 140, rttMs: 2 };
const healthy: Measure = { drawnFps: 30, gapP95Ms: 34, rttMs: 2 };

test("LAN start keeps native resolution and high JPEG quality", () => {
  const profile = initialProfile(lan);
  assert.deepEqual(profile, { maxWidth: 0, quality: 92, fps: 30, codec: "jpeg" });
});

test("WAN start trades quality for bandwidth and uses H.264 when decodable", () => {
  const profile = initialProfile({ ...lan, rttMs: 80, viewportPixelWidth: 2400 });
  assert.equal(profile.quality, 75);
  assert.equal(profile.codec, "h264");
  assert.equal(profile.maxWidth, 0, "wider than the host means native size");
});

test("clear mode keeps RGB JPEG on low-latency links (RTT≤30ms) to keep text sharp", () => {
  // RTT 6–30ms 是健康的局域网/近端链路；清晰优先模式不能在这里降到会抹糊小字的
  const profile = initialProfile({ ...lan, rttMs: 20, preferClear: true });
  assert.equal(profile.quality, 85);
  assert.equal(profile.codec, "jpeg");
  // 流畅优先模式在这一档改用 H.264 省带宽。
  assert.equal(initialProfile({ ...lan, rttMs: 20, preferClear: false }).codec, "h264");
});

test("clear mode upgrades a healthy H.264 stream back to JPEG (no one-way hysteresis)", () => {
  const healthy60: Measure = { drawnFps: 60, gapP95Ms: 16, rttMs: 20 };
  const env: Environment = { ...lan, rttMs: 20 };
  let decision = step(
    createController({ maxWidth: 0, quality: 85, fps: 60, codec: "h264" }),
    healthy60,
    env,
  );
  decision = step(decision.controller, healthy60, env);
  decision = step(decision.controller, healthy60, env);
  assert.equal(decision.changed?.profile.codec, "jpeg", "H.264 → JPEG after sustained health");
  assert.equal(decision.changed?.profile.fps, 30, "JPEG caps at 30fps");

  // 流畅优先：链路再健康也保持 H.264，不切回 JPEG。
  let smooth = createController({ maxWidth: 0, quality: 85, fps: 60, codec: "h264" });
  for (let window = 0; window < 5; window += 1) {
    const next = step(smooth, healthy60, { ...lan, rttMs: 20, preferClear: false });
    smooth = next.controller;
    assert.notEqual(next.changed?.profile.codec, "jpeg");
  }
});

test("an unknown RTT starts safe and clear: JPEG, viewport width, no H.264 gamble", () => {
  const profile = initialProfile({ ...lan, rttMs: null });
  assert.deepEqual(profile, { maxWidth: 1280, quality: 85, fps: 30, codec: "jpeg" });
});

test("forced JPEG and missing decoder both pin the codec to JPEG", () => {
  assert.equal(initialProfile({ ...lan, rttMs: 80, forceJpeg: true }).codec, "jpeg");
  assert.equal(initialProfile({ ...lan, rttMs: 80, canDecodeH264: false }).codec, "jpeg");
  assert.equal(initialProfile({ ...lan, rttMs: 80, hostCodecs: ["jpeg"] }).codec, "jpeg");
});

test("severe starvation drops to 1280 first, then steps quality with cooldown", () => {
  let state = createController({ ...initialProfile(lan), maxWidth: 1280 });
  const reasons: string[] = [];
  const qualities: number[] = [];
  for (let window = 0; window < 4; window += 1) {
    const decision = step(state, starved, lan);
    state = decision.controller;
    if (decision.changed) {
      reasons.push(decision.changed.reason);
      qualities.push(decision.changed.profile.quality);
    }
  }
  assert.deepEqual(qualities, [80, 68]);
  assert.match(reasons[0], /quality/i);

  let native = createController(initialProfile(lan));
  let decision = step(native, starved, lan);
  decision = step(decision.controller, starved, lan);
  assert.equal(decision.changed?.profile.maxWidth, 1280);
  assert.match(decision.changed?.reason ?? "", /resolution/i);
});

test("sustained starvation walks down resolution, frame rate and then codec", () => {
  let state = createController({ maxWidth: 0, quality: 60, fps: 30, codec: "jpeg" });
  const seen: Profile[] = [];
  for (let window = 0; window < 40; window += 1) {
    const decision = step(state, starved, lan);
    state = decision.controller;
    if (decision.changed) seen.push(decision.changed.profile);
  }
  assert.ok(seen.some((profile) => profile.maxWidth === 1280), "width jumps to 1280");
  assert.ok(seen.some((profile) => profile.fps === 24), "frame rate steps down");
  assert.equal(seen.at(-1)?.codec, "h264", "last resort is H.264");
  assert.ok(seen.at(-1)!.fps >= 15, "frame rate never drops below the floor");
  assert.ok(seen.at(-1)!.maxWidth >= 1280, "width never drops below 1280");
});

test("a static desktop (no frames) is idle, not slow, and never downgrades", () => {
  let state = createController(initialProfile(lan));
  const idle: Measure = { drawnFps: 0, gapP95Ms: 0, rttMs: 2 };
  for (let window = 0; window < 20; window += 1) {
    const decision = step(state, idle, lan);
    state = decision.controller;
    assert.equal(decision.changed, null);
  }
  assert.deepEqual(state.profile, initialProfile(lan));
});

test("alternating good and bad windows never flap", () => {
  let state = createController(initialProfile(lan));
  let changes = 0;
  for (let window = 0; window < 20; window += 1) {
    const decision = step(state, window % 2 === 0 ? starved : healthy, lan);
    state = decision.controller;
    if (decision.changed) changes += 1;
  }
  assert.equal(changes, 0);
});

test("three healthy windows upgrade quality, and H.264 may raise the frame rate to 60", () => {
  let state = createController({ maxWidth: 0, quality: 92, fps: 30, codec: "jpeg" });
  let decision = step(state, healthy, lan);
  decision = step(decision.controller, healthy, lan);
  decision = step(decision.controller, healthy, lan);
  assert.equal(decision.changed?.profile.quality, 95);
  assert.equal(decision.changed?.profile.fps, 30);

  state = createController({ maxWidth: 0, quality: 75, fps: 30, codec: "h264" });
  decision = step(state, healthy, lan);
  decision = step(decision.controller, healthy, lan);
  decision = step(decision.controller, healthy, lan);
  assert.equal(decision.changed?.profile.fps, 60);
});


test("manual codec lock survives the auto controller", () => {
  // 需求：远程桌面要能手动选 自动 / JPEG / H.264。锁定编码后自动档位只调
  // 画质/分辨率/帧率，绝不能再把编码切回去（否则用户看到的就是「只有自动」）。
  const env: Environment = { ...lan, rttMs: 2, lockedCodec: "h264" };
  assert.equal(initialProfile(env).codec, "h264", "锁 H.264 时初始档位就得是 H.264");

  // 链路健康且清晰优先时自动档位会把编码切回 JPEG —— 锁定后必须保持 H.264。
  const healthy60: Measure = { drawnFps: 60, gapP95Ms: 16, rttMs: 2 };
  let controller = createController({ ...initialProfile(env), fps: 60 });
  for (let round = 0; round < 6; round += 1) {
    const decision = step(controller, healthy60, env);
    controller = decision.controller;
    assert.equal(controller.profile.codec, "h264", `第 {round} 轮不该改编码`);
  }

  // 卡顿降档时同样不能把用户选的编码换掉。
  const pinnedJpeg: Environment = { ...lan, rttMs: 2, lockedCodec: "jpeg" };
  let jpeg = createController(initialProfile(pinnedJpeg));
  for (let round = 0; round < 6; round += 1) {
    const decision = step(jpeg, starved, pinnedJpeg);
    jpeg = decision.controller;
    assert.equal(jpeg.profile.codec, "jpeg", `第 {round} 轮降档不该改编码`);
  }

  // 对端不产 H.264 / 本机解不了时，锁 H.264 必须退回自动（JPEG），不能黑屏。
  assert.equal(
    initialProfile({ ...lan, rttMs: 2, hostCodecs: ["jpeg"], lockedCodec: "h264" }).codec,
    "jpeg",
  );
  assert.equal(
    initialProfile({ ...lan, rttMs: 2, canDecodeH264: false, lockedCodec: "h264" }).codec,
    "jpeg",
  );
});

test("describeProfile names width, codec and frame rate", () => {
  assert.equal(
    describeProfile({ maxWidth: 1280, quality: 92, fps: 30, codec: "jpeg" }),
    "1280px · JPEG 92 · 30 FPS",
  );
  assert.equal(
    describeProfile({ maxWidth: 0, quality: 75, fps: 60, codec: "h264" }),
    "Original · H.264 · 60 FPS",
  );
});
