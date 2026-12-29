/**
 * 发布服务协议的展示辅助：发布表单（Publish.tsx）与"经我发布"（Served.tsx）共用，
 * 保证两端对 ws/wss 的判定一致。
 *
 * WS/WSS 与 HTTP/HTTPS 共用 Server 的泛域名入口（80/443 反向代理），
 * 只是握手带 HTTP Upgrade 头，因此发布与展示规则完全相同，只有"是否在
 * 协议列表里露出"由 [Publish] show_advanced_protocols 控制（见 Publish.tsx）。
 */

export type PublishProto = "tcp" | "udp" | "http" | "https" | "ws" | "wss";

/**
 * 发布表单提交的入口端口：GUI 不允许手动修改。
 * - 新建服务固定 0（由 Server 节点分配）；
 * - 编辑既有服务时沿用原值（含迁移导入的旧服务）；
 * - Web 协议固定 0。
 * API 层仍接受调用方直接传入 remoteport，不受此函数限制。
 */
export function publishEntryPortForUi(
  proto: string,
  originalRemotePort?: number | null,
): number {
  if (isWebProto(proto)) return 0;
  const port = originalRemotePort ?? 0;
  return Number.isInteger(port) && port > 0 && port <= 65535 ? port : 0;
}

/** Web 发布：由 Server 的泛域名入口转发，不占用公网动态端口。 */
export function isWebProto(proto: string): boolean {
  return proto === "http" || proto === "https" || proto === "ws" || proto === "wss";
}

/** Web 协议里走 TLS 泛域名入口（443）的一半：https / wss。 */
export function isTlsWebProto(proto: string): boolean {
  return proto === "https" || proto === "wss";
}

/** Web 协议的默认对外端口：TLS 走 443，明文走 80。 */
export function webDefaultPort(proto: string): number {
  return isTlsWebProto(proto) ? 443 : 80;
}

/**
 * 发布协议下拉的选项顺序。
 *
 * ws/wss 默认（show_advanced_protocols=false）不在列表里：它们走与 HTTP/HTTPS
 * 相同的泛域名入口，多数用户不需要选，露出来只增加认知负担。
 * 专业用户把 [Publish] show_advanced_protocols=1 后才会出现在界面。
 *
 * currentProto 用于编辑既有服务：即使开关关闭，也要保留它已选中的协议，
 * 否则编辑框会因为选项消失而显示为空，用户改不了也删不掉。
 */
export function publishProtoOptions(
  showAdvancedProtocols: boolean,
  currentProto?: string,
): PublishProto[] {
  const options: PublishProto[] = ["tcp", "udp", "http", "https"];
  if (showAdvancedProtocols) {
    options.push("ws", "wss");
  } else if (currentProto === "ws" || currentProto === "wss") {
    options.push(currentProto);
  }
  return options;
}
