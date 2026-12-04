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
    /**
     * 状态**码**（稳定英文 msgid，如 "Running"）。
     *
     * 不能存已翻译的文案：状态由 :taromesh_vpn 进程写盘，UI 切换语言后
     * 文件里的旧文案不会跟着变。UI 用 [localizedStatus] 现翻。
     */
    val code: String = "Not connected",
    /** 面向用户的状态文案（兼容旧文件/日志；UI 优先用 [localizedStatus]）。 */
    val status: String = I18n.t("Not connected"),
    /** 当前下发的虚拟 IP（空 = 还没拿到）。 */
    val virtualIp: String = "",
    /** 最近一次错误。 */
    val error: String = "",
    /** 状态变化时间（epoch ms），用于判断状态是否是陈旧的。 */
    val updatedAt: Long = 0,
) {
    /** 按当前语言翻译状态码（旧文件没有 code 时按 running 推断）。 */
    val localizedStatus: String
        get() = I18n.t(code)

    fun write(context: Context) {
        val json = JSONObject().apply {
            put("running", running)
            put("code", code)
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
            val isRunning = json.optBoolean("running", false)
            return VpnState(
                running = isRunning,
                // 旧版文件只有翻译后的 status，没有 code：按 running 推断。
                code = json.optString("code", "").ifEmpty {
                    if (isRunning) "Running" else "Not connected"
                },
                status = json.optString("status", I18n.t("Not connected")),
                virtualIp = json.optString("virtual_ip", ""),
                error = json.optString("error", ""),
                updatedAt = json.optLong("updated_at", 0),
            )
        }
    }
}
