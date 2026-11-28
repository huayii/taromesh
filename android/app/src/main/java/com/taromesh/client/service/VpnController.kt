package com.taromesh.client.service

import android.content.Context
import android.content.Intent
import android.net.VpnService
import androidx.core.content.ContextCompat
import com.taromesh.client.core.VpnState

/**
 * UI 进程侧对 `:taromesh_vpn` 服务的最小控制面。
 *
 * 两个进程之间不共享内存：启动/停止通过 Intent 下发，状态通过
 * `filesDir/vpn.state` 文件传递（守护进程状态本身以 IPC 为准）。
 */
class VpnController(private val context: Context) {

    /** 还没授权时返回系统 VPN 授权 Intent（必须在 Activity 里 startActivityForResult）。 */
    fun prepareIntent(): Intent? = VpnService.prepare(context)

    fun start() {
        val intent = Intent(context, TaroMeshVpnService::class.java)
            .setAction(TaroMeshVpnService.ACTION_START)
        ContextCompat.startForegroundService(context, intent)
    }

    fun stop() {
        val intent = Intent(context, TaroMeshVpnService::class.java)
            .setAction(TaroMeshVpnService.ACTION_STOP)
        runCatching { context.startService(intent) }
    }

    fun restart() {
        val intent = Intent(context, TaroMeshVpnService::class.java)
            .setAction(TaroMeshVpnService.ACTION_RESTART)
        ContextCompat.startForegroundService(context, intent)
    }

    fun state(): VpnState = VpnState.read(context)
}
