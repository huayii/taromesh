package com.taromesh.client.core

import android.content.Context

/**
 * UI 进程的本地偏好（SharedPreferences），只影响界面行为，不影响守护进程配置
 * （后者在 config.ini）。
 */
object AppSettings {
    private const val PREFS = "taromesh_ui"
    private const val KEY_AUTO_CONNECT = "auto_connect"
    private const val KEY_LAST_RDP_ID = "last_rdp_id"

    fun autoConnect(context: Context): Boolean =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getBoolean(KEY_AUTO_CONNECT, true)

    fun setAutoConnect(context: Context, enabled: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putBoolean(KEY_AUTO_CONNECT, enabled).apply()
    }

    fun lastRdpId(context: Context): String =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY_LAST_RDP_ID, "").orEmpty()

    fun setLastRdpId(context: Context, id: String) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit().putString(KEY_LAST_RDP_ID, id).apply()
    }
}
