package com.taromesh.client.core

import android.content.Context
import org.json.JSONObject

/**
 * 隧道状态快照。
 *
 * `:taromesh_vpn` 进程写文件，UI 进程读取——两个进程不能直接共享内存，
 * 用文件是最轻量且不会因为 UI 重启而丢失的方式（内容很小，几字节）。
 */
data class VpnState(
    /** 用户是否点了“连接”且服务还活着。 */
    val running: Boolean = false,
    /** 面向用户的状态文案。 */
    val status: String = I18n.t("Not connected"),
    /** 当前下发的虚拟 IP（空 = 还没拿到）。 */
    val virtualIp: String = "",
    /** 最近一次错误。 */
    val error: String = "",
    /** 状态变化时间（epoch ms），用于判断状态是否是陈旧的。 */
    val updatedAt: Long = 0,
) {
    fun write(context: Context) {
        val json = JSONObject().apply {
            put("running", running)
            put("status", status)
            put("virtual_ip", virtualIp)
            put("error", error)
            put("updated_at", System.currentTimeMillis())
        }
        runCatching { AppFiles.stateFile(context).writeText(json.toString()) }
    }

    companion object {
        fun read(context: Context): VpnState {
            val file = AppFiles.stateFile(context)
            if (!file.exists()) return VpnState()
            val json = runCatching { JSONObject(file.readText()) }.getOrNull() ?: return VpnState()
            return VpnState(
                running = json.optBoolean("running", false),
                status = json.optString("status", I18n.t("Not connected")),
                virtualIp = json.optString("virtual_ip", ""),
                error = json.optString("error", ""),
                updatedAt = json.optLong("updated_at", 0),
            )
        }
    }
}
