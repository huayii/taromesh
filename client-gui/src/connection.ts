/** 顶栏连接提示：控制面在线心跳与自动重连倒计时（纯函数，便于测试）。 */
export type ConnectionNoticeKind = "daemon" | "server";

/** 稳态下主动探测控制面的周期；断网后最迟约 12 秒出现重连提示。 */
export const SERVER_PROBE_INTERVAL_MS = 10_000;
/** 提示条出现后每次自动重连的间隔（秒）。 */
export const RECONNECT_COUNTDOWN_SECONDS = 5;

/** 一次探测的结果决定是否显示控制面断线提示。 */
export function connectionNoticeAfterProbe(probeSucceeded: boolean): ConnectionNoticeKind | null {
  return probeSucceeded ? null : "server";
}

/** 倒计时每秒递减，到 0 后由调用方触发探测。 */
export function tickReconnectCountdown(seconds: number): number {
  if (!Number.isFinite(seconds) || seconds <= 1) return 0;
  return Math.floor(seconds - 1);
}
