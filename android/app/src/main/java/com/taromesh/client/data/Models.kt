package com.taromesh.client.data

import com.taromesh.client.core.I18n

/** 守护进程整体状态（IPC `status`）。 */
data class StatusInfo(
    val peerId: String = "",
    val account: String = "",
    val virtualIp: String = "",
    val wireguardRunning: Boolean = false,
    val wireguardError: String = "",
)

/** 组网成员（`list_mesh_peers`）。 */
data class MeshPeer(
    val peerId: String,
    val role: String,
    val serviceId: String,
    val virtualIp: String,
    val transport: String,
    val live: Boolean,
    val accessId: Long,
    val upPerSec: Long,
    val downPerSec: Long,
    /** 对端允许/推送且本机已应用的远端网段（只读展示）。 */
    val allowips: List<String> = emptyList(),
) {
    val isPassive: Boolean get() = role == "passive"
    val roleText: String get() = if (isPassive) I18n.t("Passive") else I18n.t("Active")
}

/** 历史/当前访问服务（`list_access_services`）。 */
data class AccessService(
    val id: Long,
    /** 用户起的名称（默认 wireguard1、wireguard2…，可随时修改）。 */
    val name: String,
    val serviceId: String,
    val state: String,
    val peerId: String,
    val password: String,
    val localPort: Int,
) {
    val joined: Boolean get() = state == "Connected" || state == "Connecting"
}

/** 被动服务（`list_passive_services`）：`_wireguard` 的 9 位 ID 与密码从这里看。 */
data class PassiveService(
    val id: String,
    val name: String,
    val password: String,
    val isWireguard: Boolean,
    val pushRoutes: List<String>,
    val localPort: Int,
)

/** 发布服务（内网穿透，`list_publish_services`）。 */
data class PublishService(
    val id: String,
    val name: String,
    val proto: String,
    val localAddr: String,
    val localPort: Int,
    val remotePeerId: String,
    val remotePort: Int,
    val state: String,
    val disabled: Boolean,
    val lastError: String,
    val cname: String,
    val domain: String,
) {
    /** 对外入口的可读描述。 */
    val entry: String
        get() = when {
            domain.isNotEmpty() -> domain
            cname.isNotEmpty() -> "$cname:$remotePort"
            // TCP/UDP 发布没有泛域名，公网入口是 Server 节点的 IP + 端口；
            remotePort > 0 -> I18n.t("Port {port}", "port" to remotePort)
            else -> I18n.t("Unassigned")
        }
}

/** Server 节点（发布目标，`list_servers`）。 */
data class ServerInfo(
    val peerId: String,
    val label: String,
    val online: Boolean,
)

/** 远程桌面连接历史（`rdp_recent`）。 */
data class RdpRecent(
    val serviceId: String,
    /** 用户起的名称（默认 Rdp1、Rdp2…，可随时修改）。 */
    val name: String,
    val password: String,
    val peerId: String,
    val lastSeen: Long,
)

/** `rdp_connect` 的应答：本地网关 + 文件通道地址。 */
data class RdpConnectInfo(
    val sessionId: String,
    val wsUrl: String,
    val fileAddr: String,
    val filePassword: String,
    val width: Int,
    val height: Int,
    val audio: Boolean,
    val codecs: List<String>,
)

/** 服务端下发的品牌信息（`branding` IPC；登录后可能随账号变化）。 */
data class BrandingInfo(
    val name: String = "",
    val email: String = "",
    val phone: String = "",
    val text: String = "",
    val logoBase64: String = "",
)

/** 当前绑定用户（`current_user` IPC）。未登录时为空。 */
data class UserInfo(
    val account: String = "",
    val role: String = "Free",
    val vipLevel: Int = 0,
    val vipExpiresAt: Long = 0,
    val vipDaysLeft: Int = 0,
) {
    val isVip: Boolean get() = vipLevel > 0 || role.equals("VIP", ignoreCase = true)
    val isEnterprise: Boolean get() = role.equals("Enterprise", ignoreCase = true)
}

/** 速率显示（字节/秒 → 人类可读）。 */
fun formatRate(bytesPerSec: Long): String {
    val units = listOf("B", "KB", "MB", "GB")
    var value = bytesPerSec.toDouble()
    var unit = 0
    while (value >= 1024 && unit < units.lastIndex) {
        value /= 1024
        unit++
    }
    return if (unit == 0) "${value.toLong()} B/s" else String.format("%.1f %s/s", value, units[unit])
}
