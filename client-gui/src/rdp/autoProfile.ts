/**
 * 远程桌面连接后的自动画质 / 帧率 / 分辨率选择。
 *
 * 纯逻辑：不依赖 React 与 DOM，便于用 `node --test` 直接验证。
 *
 * 1. `initialProfile` 按两端环境给出一个"够用且清晰"的初始档位，尽快出画面：
 *    往返延迟决定画质，视口像素宽度决定分辨率，本机是否能硬解 H.264 决定编码。
 * 2. `step` 每个测量周期（约 2 秒）根据实际绘制帧率与帧间隔抖动调整：
 *    跑不满目标帧率并持续数秒，就逐级降档（画质 → 分辨率 → 帧率 → 换 H.264）；
 *    余量充足且稳定一段时间，再逐级升回去。每次变更后进入冷却，避免来回抖动。
 */

import { t } from "../i18n.ts";

export type Codec = "jpeg" | "h264";

export interface Profile {
  /** 0 = 主机原始宽度（不缩放）。 */
  maxWidth: number;
  /** JPEG 质量 1..100（H.264 时仅作记录）。 */
  quality: number;
  fps: number;
  codec: Codec;
}

export interface Environment {
  /** 主机采集的原始宽高（hello）。0 表示未知。 */
  hostWidth: number;
  hostHeight: number;
  /** 主机能产出的编码（hello.codecs，小写）。 */
  hostCodecs: string[];
  /** 本机是否能硬解 H.264（WebCodecs isConfigSupported）。 */
  canDecodeH264: boolean;
  /** 视口的设备像素宽度（CSS 宽度 × devicePixelRatio）。 */
  viewportPixelWidth: number;
  /** 设置里勾选了"禁用硬件渲染"：只允许 JPEG。 */
  forceJpeg: boolean;
  /**
   * 画面偏好：`true`（默认）= 清晰优先，低延迟链路走 RGB JPEG，避免 H.264 4:2:0
   * 抹糊小字；`false` = 流畅优先，尽早改用 H.264 省带宽。缺省按清晰优先处理。
   */
  preferClear?: boolean;
  /** 往返延迟中位数（毫秒），未知为 null。 */
  rttMs: number | null;
  /**
   * 用户手动锁定的编码；`null`/缺省 = 自动（由自动档位按链路与解码能力选择）。
   *
   * 锁定后自动档位只调画质/分辨率/帧率，不得改编码——否则用户选的
   * 「H.264」会在下一个测量周期被自动档位切回 JPEG（这正是需求里
   * 「只有自动模式、无法手动切换」的成因）。
   */
  lockedCodec?: Codec | null;
}

/** 一个测量窗口（约 2 秒）内观测到的结果。 */
export interface Measure {
  /** 实际绘制（解码后呈现）的帧率。 */
  drawnFps: number;
  /** 相邻绘制间隔的 p95（毫秒）。 */
  gapP95Ms: number;
  /** 当前往返延迟中位数（毫秒），未知为 null。 */
  rttMs: number | null;
}

export interface Controller {
  profile: Profile;
  /** 连续跑不满目标的周期数。 */
  slow: number;
  /** 连续余量充足的周期数。 */
  fast: number;
  /** 变更后剩余的冷却周期。 */
  cooldown: number;
}

export interface Decision {
  controller: Controller;
  /** 本周期的调整说明；未调整为 null。 */
  changed: { profile: Profile; reason: string } | null;
}

const MIN_WIDTH = 960;
const DEFAULT_WIDTH = 1920;
const MAX_WIDTH = 2560;
const MIN_QUALITY = 60;
const MAX_QUALITY = 95;
const FLOOR_FPS = 15;
const MAX_FPS_JPEG = 30;
const MAX_FPS_H264 = 60;
/** 跑不满目标 70% 持续两个周期（约 4 秒）才降档。 */
const SLOW_WINDOWS = 2;
/** 余量充足持续三个周期（约 6 秒）才升档：升档要比降档谨慎。 */
const FAST_WINDOWS = 3;
const COOLDOWN_AFTER_DOWN = 2;
const COOLDOWN_AFTER_UP = 3;

/** 主机端有效宽度（0 时取原始宽度）。 */
export function effectiveWidth(profile: Profile, env: Environment): number {
  if (profile.maxWidth > 0) return profile.maxWidth;
  return env.hostWidth > 0 ? env.hostWidth : DEFAULT_WIDTH;
}

function roundTo8(value: number): number {
  return Math.max(8, Math.round(value / 8) * 8);
}

function canUseH264(env: Environment): boolean {
  return env.canDecodeH264 && !env.forceJpeg && env.hostCodecs.includes("h264");
}

/// 用户手动锁定的编码；`null` = 自动。锁到本机/对端不支持的编码时退回自动。
function pinnedCodec(env: Environment): Codec | null {
  const lock = env.lockedCodec ?? null;
  if (lock === "jpeg") return "jpeg";
  if (lock === "h264") return canUseH264(env) ? "h264" : null;
  return null;
}

/** 连接刚建立时的初始档位。 */
export function initialProfile(env: Environment): Profile {
  // 延迟越高越要省带宽；局域网（≤5ms）保持高画质，文字边缘最清晰。
  const known = env.rttMs !== null;
  const rtt = env.rttMs ?? 25;
  const quality = !known ? 85 : rtt <= 5 ? 92 : rtt <= 30 ? 85 : rtt <= 100 ? 75 : 62;
  const hostWidth = env.hostWidth > 0 ? env.hostWidth : DEFAULT_WIDTH;
  // 局域网不缺带宽：直接按主机原始分辨率出图，缩放交给浏览器，文字最清晰。
  const wanted =
    known && rtt <= 5
      ? hostWidth
      : env.viewportPixelWidth > 0
        ? env.viewportPixelWidth
        : hostWidth;
  const width = Math.min(hostWidth, MAX_WIDTH, Math.max(MIN_WIDTH, Math.round(wanted)));
  const maxWidth = width >= hostWidth ? 0 : width;
  // 清晰优先：高画质走 JPEG（RGB，无 4:2:0 色度抹糊）；只有中高延迟链路才用 H.264。
  const preferClear = env.preferClear ?? true;
  const codec: Codec = !known
    ? "jpeg"
    : !canUseH264(env) || quality >= 90 || (preferClear && quality >= 85)
      ? "jpeg"
      : "h264";
  // 手动锁定优先于自动选择。
  return { maxWidth, quality, fps: 30, codec: pinnedCodec(env) ?? codec };
}

export function createController(profile: Profile): Controller {
  return { profile, slow: 0, fast: 0, cooldown: 0 };
}

/** 人类可读的档位描述（HUD 与提示用）。 */
export function describeProfile(profile: Profile): string {
  const width = profile.maxWidth === 0 ? t("Original") : `${profile.maxWidth}px`;
  const codec = profile.codec === "jpeg" ? `JPEG ${profile.quality}` : "H.264";
  return `${width} · ${codec} · ${profile.fps} FPS`;
}

/** 按一次测量结果给出下一档位（或保持不变）。 */
export function step(state: Controller, measure: Measure, env: Environment): Decision {
  const target = state.profile.fps;
  // 静态桌面本来就不产生新帧："没有帧"不等于"卡顿"，否则会自动把画质越降越低。
  const idle = measure.drawnFps < 1;
  const severe = !idle && measure.drawnFps < target * 0.5;
  const starved =
    !idle &&
    (measure.drawnFps < target * 0.7 || (measure.rttMs !== null && measure.rttMs > 180));
  const healthy =
    !idle && measure.drawnFps >= target * 0.92 && measure.gapP95Ms <= (1000 / target) * 2.2;

  let slow = starved ? state.slow + 1 : 0;
  let fast = !starved && healthy ? state.fast + 1 : 0;
  let cooldown = Math.max(0, state.cooldown - 1);
  let profile = state.profile;
  let reason: string | null = null;

  // 连续两个窗口都跑不满才动手；严重卡顿时改动更激进（直接降到 1280 宽）。
  if (cooldown === 0 && slow >= SLOW_WINDOWS) {
    const down = downgrade(profile, env, severe);
    if (down) {
      profile = down.profile;
      reason = down.reason;
      cooldown = COOLDOWN_AFTER_DOWN;
      slow = 0;
      fast = 0;
    }
  } else if (cooldown === 0 && fast >= FAST_WINDOWS) {
    const up = upgrade(profile, env);
    if (up) {
      profile = up.profile;
      reason = up.reason;
      cooldown = COOLDOWN_AFTER_UP;
      slow = 0;
      fast = 0;
    }
  }

  const controller: Controller = { profile, slow, fast, cooldown };
  return {
    controller,
    changed: reason ? { profile, reason } : null,
  };
}

function downgrade(
  profile: Profile,
  env: Environment,
  severe: boolean,
): { profile: Profile; reason: string } | null {
  // 严重卡顿：先砍像素数（编码耗时与像素数近似线性），一次降到 1280 宽。
  if (severe) {
    const width = effectiveWidth(profile, env);
    if (width > 1280) {
      return {
        profile: { ...profile, maxWidth: 1280 },
        reason: t("Frame rate too low; resolution lowered to 1280 first"),
      };
    }
    if (profile.codec === "jpeg" && profile.quality > MIN_QUALITY) {
      const quality = Math.max(MIN_QUALITY, profile.quality - 12);
      return { profile: { ...profile, quality }, reason: t("Frame rate too low; quality lowered to {quality}", { quality }) };
    }
    if (profile.fps > FLOOR_FPS) {
      const fps = Math.max(FLOOR_FPS, profile.fps - 6);
      return { profile: { ...profile, fps }, reason: t("Frame rate too low; frame rate lowered to {fps}", { fps }) };
    }
    if (profile.codec === "jpeg" && canUseH264(env) && !pinnedCodec(env)) {
      return { profile: { ...profile, codec: "h264" }, reason: t("Switching to H.264 to reduce CPU usage") };
    }
    return null;
  }
  // 1. 画质：JPEG 编码/解码都随质量下降而变快，代价最小。
  if (profile.codec === "jpeg" && profile.quality > MIN_QUALITY) {
    const quality = Math.max(MIN_QUALITY, profile.quality - 8);
    return { profile: { ...profile, quality }, reason: t("Display cannot keep up; quality lowered to {quality}", { quality }) };
  }
  // 2. 分辨率：像素数直接决定编码耗时，降到 1280 收益最大。
  const width = effectiveWidth(profile, env);
  if (width > 1280) {
    const next = Math.max(1280, roundTo8(width * 0.8));
    return { profile: { ...profile, maxWidth: next }, reason: t("Display cannot keep up; resolution lowered to {resolution}", { resolution: next }) };
  }
  // 3. 帧率：降到 15 仍然流畅，再低就不划算了。
  if (profile.fps > FLOOR_FPS) {
    const fps = Math.max(FLOOR_FPS, profile.fps - 6);
    return { profile: { ...profile, fps }, reason: t("Display cannot keep up; frame rate lowered to {fps}", { fps }) };
  }
  // 4. 编码：JPEG 对 CPU 压力最大，有硬解时改用 H.264（用户锁定时不动）。
  if (profile.codec === "jpeg" && canUseH264(env) && !pinnedCodec(env)) {
    return { profile: { ...profile, codec: "h264" }, reason: t("Switching to H.264 to reduce CPU usage") };
  }
  return null;
}

function upgrade(profile: Profile, env: Environment): { profile: Profile; reason: string } | null {
  // 1. 帧率：低于 30 先补到 30；只有 H.264 才从 30 继续升到 60（JPEG 编码量撑不住）。
  if (profile.fps < 30) {
    const fps = Math.min(30, profile.fps + 6);
    return { profile: { ...profile, fps }, reason: t("Headroom available; frame rate raised to {fps}", { fps }) };
  }
  const fpsCeiling = profile.codec === "h264" ? MAX_FPS_H264 : MAX_FPS_JPEG;
  if (profile.fps < fpsCeiling) {
    return { profile: { ...profile, fps: fpsCeiling }, reason: t("Headroom available; frame rate raised to {fps}", { fps: fpsCeiling }) };
  }
  // 2. 画质：只在 JPEG 下生效。
  if (profile.codec === "jpeg" && profile.quality < MAX_QUALITY) {
    const quality = Math.min(MAX_QUALITY, profile.quality + 4);
    return { profile: { ...profile, quality }, reason: t("Headroom available; quality raised to {quality}", { quality }) };
  }
  // 3. 分辨率：恢复原始宽度；超过 2560 的主机最多升到 2560。
  const native = env.hostWidth > 0 ? env.hostWidth : DEFAULT_WIDTH;
  const ceiling = Math.min(native, MAX_WIDTH);
  if (profile.maxWidth > 0 && profile.maxWidth < ceiling) {
    const next = Math.min(ceiling, roundTo8(profile.maxWidth * 1.25));
    const maxWidth = next >= native ? 0 : next;
    return {
      profile: { ...profile, maxWidth },
      reason: maxWidth === 0 ? t("Headroom available; resolution restored to original") : t("Headroom available; resolution raised to {resolution}", { resolution: next }),
    };
  }
  // 4. 编码：清晰优先时，链路持续健康就把 H.264 切回 RGB JPEG，消除单向滞回
  if (profile.codec === "h264" && (env.preferClear ?? true) && !pinnedCodec(env)) {
    const fps = Math.min(profile.fps, MAX_FPS_JPEG);
    return {
      profile: { ...profile, codec: "jpeg", fps },
      reason: t("Link is healthy; switching back to JPEG for sharper text"),
    };
  }
  return null;
}
