package com.taromesh.client.data

/**
 * 发布表单提交的入口端口：GUI 不允许手动修改。
 * - 新建服务固定 0（由 Server 节点分配）；
 * - 编辑既有服务时沿用原值（含迁移导入的旧服务）；
 * - Web 协议固定 0。
 * API 层（IPC / Repository）仍接受调用方直接传入 remotePort，不受此函数限制。
 */
fun publishEntryPortForUi(proto: String, originalRemotePort: Int?): Int {
    if (proto.lowercase() in setOf("http", "https", "ws", "wss")) return 0
    return originalRemotePort?.takeIf { it in 1..65535 } ?: 0
}
