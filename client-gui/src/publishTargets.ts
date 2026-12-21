/** 发布目标延迟的显示状态。null 只表示还没有可用的数据面连接，
 *  不能据此判断服务器不可达——发布时数据面连接才会建立。 */
export type TargetLatencyState = "pending" | "not_connected" | "measured";

export function targetLatencyState(ms: number | null | undefined): TargetLatencyState {
  if (ms === undefined) return "pending";
  if (ms === null) return "not_connected";
  return "measured";
}
