package com.taromesh.client.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.VpnService
import android.os.Build
import android.util.Base64
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import com.taromesh.client.MainActivity
import com.taromesh.client.R
import com.taromesh.client.core.AppFiles
import com.taromesh.client.core.I18n
import com.taromesh.client.core.IpcClient
import com.taromesh.client.core.NativeBridge
import com.taromesh.client.core.VpnState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.json.JSONObject

/**
 * 组网隧道 + Rust 守护进程宿主（独立进程 `:taromesh_vpn`）。
 *
 * 生命周期原则（踩过的坑）：
 * - `run_daemon` 在**同一个进程里只能跑一次**（tracing 等是进程级全局状态），
 *   所以“重启”= 停掉本进程 + 由 UI 重新 startForegroundService；
 * - 停止时必须让 tun fd 真正关闭：`detachFd()` 之后 fd 归 Rust 所有，
 *   守护进程若卡在信令重连（现在能被 stop 唤醒），超时后仍要结束本进程，
 *   否则 VPN 图标会一直挂着。
 */
class TaroMeshVpnService : VpnService() {

    companion object {
        const val ACTION_START = "com.taromesh.client.action.START"
        const val ACTION_STOP = "com.taromesh.client.action.STOP"
        const val ACTION_RESTART = "com.taromesh.client.action.RESTART"
        /** 服务已停止（UI 据此关闭界面）。 */
        const val ACTION_STOPPED = "com.taromesh.client.action.STOPPED"
        /** 通知栏「断开」额外要求关闭界面；App 内停止按钮不带它。 */
        const val EXTRA_CLOSE_UI = "close_ui"

        private const val CHANNEL_ID = "taromesh_vpn"
        private const val NOTIFICATION_ID = 1001
        private const val MTU = 1280
        private const val PLACEHOLDER_VIP = "100.64.0.2"
        private const val PREFS = "taromesh"
        private const val KEY_VIP = "virtual_ip"
        /** 系统 VPN 需要对端 LAN 路由的远端网段（来自核心 `vpn_routes`）。 */
        private const val KEY_ROUTES = "vpn_routes_v2"
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val gate = Mutex()
    private lateinit var ipc: IpcClient

    /** 交给 Rust 的 TUN fd（所有权已转移，Kotlin 不再关闭）。 */
    @Volatile private var tunFd: Int = -1
    @Volatile private var running = false
    @Volatile private var currentVip = ""
    @Volatile private var currentRoutes: Set<String> = emptySet()
    /** 本进程内是否已经拉起过 Rust 核心（不可重复 start）。 */
    @Volatile private var coreStarted = false

    @Volatile private var brandName = ""
    @Volatile private var brandIcon: Bitmap? = null

    private var watcher: Job? = null

    override fun onCreate() {
        super.onCreate()
        createChannel()
        AppFiles.bootstrap(this)
        ipc = IpcClient(AppFiles.ipcSocketPath(this))
        // 与界面同一套语言：Rust 守护进程在 Android 上拿不到 LANG，需显式传入。
        NativeBridge.setLanguage(java.util.Locale.getDefault().language)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                val closeUi = intent.getBooleanExtra(EXTRA_CLOSE_UI, false)
                scope.launch { shutdown(I18n.t("Connection closed"), closeUi) }
                return START_NOT_STICKY
            }
            ACTION_RESTART -> {
                // 进程级重启：停掉本进程，由 UI 重新拉起（新进程才能再跑
                scope.launch { shutdown(I18n.t("Restarting…")) }
                return START_NOT_STICKY
            }
            else -> scope.launch { startTunnel() }
        }
        return START_STICKY
    }

    override fun onRevoke() {
        scope.launch { shutdown(I18n.t("System or another VPN app revoked permission")) }
        super.onRevoke()
    }

    override fun onDestroy() {
        watcher?.cancel()
        watcher = null
        running = false
        if (coreStarted && NativeBridge.isStarted() == 1) NativeBridge.stop()
        VpnState(false, "Service stopped", I18n.t("Service stopped"), currentVip).write(this)
        scope.coroutineContext[Job]?.cancel()
        super.onDestroy()
    }

    // MARK: - 启动 / 停止

    private suspend fun startTunnel() = gate.withLock {
        if (running) {
            publish(VpnState(true, "Running", I18n.t("Running"), currentVip))
            return@withLock
        }
        startForegroundCompat(I18n.t("Starting…"))
        publish(VpnState(true, "Starting…", I18n.t("Starting…"), ""))

        val prefs = getSharedPreferences(PREFS, MODE_PRIVATE)
        val cached = prefs.getString(KEY_VIP, "").orEmpty()
        val bootstrapVip = cached.ifEmpty { PLACEHOLDER_VIP }
        currentVip = bootstrapVip
        currentRoutes = prefs.getStringSet(KEY_ROUTES, emptySet())?.toSet() ?: emptySet()

        val fd = establish(bootstrapVip, currentRoutes)
        if (fd < 0) {
            publish(
                VpnState(
                    false,
                    "Start failed",
                    I18n.t("Start failed"),
                    "",
                    I18n.t("Unable to create the VPN interface (check VPN authorization)"),
                )
            )
            stopSelf()
            return@withLock
        }
        tunFd = fd
        // 同一进程只允许拉起一次 run_daemon；正常情况下这里 coreStarted
        if (!coreStarted) {
            val rc = NativeBridge.start(fd, MTU, AppFiles.configFile(this).absolutePath)
            if (rc != 0) {
                publish(VpnState(false, "Start failed", I18n.t("Start failed"), "", I18n.t("Rust core failed to start ({code})", "code" to rc)))
                NativeBridge.stop()
                stopSelf()
                return@withLock
            }
            coreStarted = true
        }
        running = true
        publish(VpnState(true, "Connecting to the server…", I18n.t("Connecting to the server…"), bootstrapVip))
        updateNotification(I18n.t("Connecting to the server…"))

        scope.launch {
            loadBranding()
            updateNotification(I18n.t("Connecting to the server…"))
        }

        // 首次运行/服务端换了地址：拿到真实 VIP 后重建一次接口。
        scope.launch {
            val real = awaitVirtualIp(25_000)
            if (real != null && real != currentVip) {
                rebuildTunnel(real, currentRoutes)
            }
            publish(VpnState(true, "Running", I18n.t("Running"), currentVip))
            updateNotification(I18n.t("Running · {ip}", "ip" to currentVip))
        }
        startWatcher()
    }

    /**
     * 定期对齐 VIP 与系统 VPN 的远端网段。对端 `push_routes` 在组网成功后才
     * 落地到核心，必须随核心返回的 `vpn_routes` 重新建立 VpnService 路由。
     */
    private fun startWatcher() {
        watcher?.cancel()
        watcher = scope.launch {
            var first = true
            while (isActive && running) {
                delay(if (first) 1_500 else 5_000)
                first = false
                if (!running) break
                val status = queryStatus() ?: continue
                val virtualIp = status.optJSONObject("wireguard")?.optString("virtual_ip").orEmpty()
                val routes = queryVpnRoutes()
                if (virtualIp.isNotEmpty() && virtualIp != currentVip) {
                    rebuildTunnel(virtualIp, routes ?: currentRoutes)
                } else if (routes != null && routes != currentRoutes) {
                    rebuildTunnel(currentVip, routes)
                }
            }
        }
    }

    /** VIP 或远端网段变化时重建 TUN；核心重启后会自动恢复已保存的组网连接。 */
    private suspend fun rebuildTunnel(vip: String, routes: Set<String>) = gate.withLock {
        if (!running || (vip == currentVip && routes == currentRoutes)) return@withLock
        val vipChanged = vip != currentVip
        val title = if (vipChanged) "Switching virtual IP…" else "Updating mesh routes…"
        publish(VpnState(true, title, I18n.t(title), vip))
        NativeBridge.stop()
        if (!awaitCoreExit(15_000)) {
            // 旧核心未退出时绝不能启动新核心：NativeBridge.start 会因 STARTED 仍为真
            // 而直接返回 0，留下“路由已变、数据面仍由旧 TUN 接管”的假成功状态。
            publish(
                VpnState(
                    false,
                    "Failed to stop the backend service",
                    I18n.t("Failed to stop the backend service"),
                    currentVip,
                    I18n.t("Unable to stop the old backend service; please restart the app"),
                )
            )
            updateNotification(I18n.t("Failed to stop the backend service"))
            return@withLock
        }
        coreStarted = false
        val fd = establish(vip, routes)
        if (fd < 0) {
            publish(
                VpnState(
                    false,
                    if (vipChanged) "Failed to switch virtual IP" else "Failed to update mesh routes",
                    I18n.t(if (vipChanged) "Failed to switch virtual IP" else "Failed to update mesh routes"),
                    currentVip,
                    I18n.t("Unable to rebuild the VPN interface"),
                )
            )
            running = false
            stopSelf()
            return@withLock
        }
        tunFd = fd
        currentVip = vip
        currentRoutes = routes
        getSharedPreferences(PREFS, MODE_PRIVATE).edit()
            .putString(KEY_VIP, vip)
            .putStringSet(KEY_ROUTES, routes.toSet())
            .apply()
        val rc = NativeBridge.start(fd, MTU, AppFiles.configFile(this).absolutePath)
        if (rc != 0) {
            publish(
                VpnState(
                    false,
                    "Start failed",
                    I18n.t("Start failed"),
                    currentVip,
                    I18n.t("Rust core failed to start ({code})", "code" to rc),
                )
            )
            NativeBridge.stop()
            running = false
            stopSelf()
            return@withLock
        }
        coreStarted = true
        publish(VpnState(true, "Running", I18n.t("Running"), vip))
        updateNotification(I18n.t("Running · {ip}", "ip" to vip))
    }

    /** 停止服务：先请求守护进程优雅退出，超时也结束本进程以确保 fd 释放。 */
    private suspend fun shutdown(reason: String, closeUi: Boolean = false) {
        watcher?.cancel()
        watcher = null
        val wasRunning = running
        running = false
        if (coreStarted) {
            NativeBridge.stop()
            awaitCoreExit(3_000)
            coreStarted = false
        }
        publish(VpnState(false, "Service stopped", reason, currentVip))
        if (wasRunning) stopForegroundCompat()
        // 只有通知栏「断开」才关闭界面；App 内停止按钮保持界面可继续操作。
        if (closeUi) {
            sendBroadcast(Intent(ACTION_STOPPED).setPackage(packageName))
        }
        stopSelf()
        // 等系统把 stopSelf 落库（避免 START_STICKY 重新拉起），然后结束
        kotlin.concurrent.thread(name = "taromesh-vpn-exit", isDaemon = true) {
            Thread.sleep(300)
            android.os.Process.killProcess(android.os.Process.myPid())
        }
    }

    // MARK: - TUN

    /** 创建/重建 TUN 接口；返回 detach 后的裸 fd，失败返回 -1。 */
    private fun establish(vip: String, routes: Set<String>): Int {
        return try {
            val builder = Builder()
                .setSession("TaroMesh")
                .setMtu(MTU)
                .addAddress(vip, 10) // 100.64.0.0/10
                .addRoute("100.64.0.0", 10)
                .setBlocking(false)
            routes.sorted().forEach { route -> addRoute(builder, route) }
            // 本 App 自身（守护进程的信令/TURN/网关连接）不走隧道，避免回环。
            runCatching { builder.addDisallowedApplication(packageName) }
            val descriptor = builder.establish() ?: return -1
            descriptor.detachFd()
        } catch (error: Exception) {
            publish(
                VpnState(
                    false,
                    "Failed to create interface",
                    I18n.t("Failed to create interface"),
                    "",
                    error.message ?: I18n.t("Unknown error"),
                )
            )
            -1
        }
    }

    /** 把核心返回的 `address/prefix` 加入 VPN 路由；非法条目跳过，不影响基础路由。 */
    private fun addRoute(builder: Builder, cidr: String) {
        val text = cidr.trim()
        val slash = text.lastIndexOf('/')
        if (slash <= 0) return
        val prefix = text.substring(slash + 1).toIntOrNull() ?: return
        if (prefix !in 0..32) return
        runCatching { builder.addRoute(text.substring(0, slash), prefix) }
    }

    private suspend fun awaitCoreExit(timeoutMs: Long): Boolean {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            if (NativeBridge.isStarted() == 0) return true
            delay(100)
        }
        return NativeBridge.isStarted() == 0
    }

    // MARK: - IPC / 品牌

    private suspend fun queryStatus(): JSONObject? = try {
        ipc.call(JSONObject().apply { put("cmd", "status") }, 5_000)
    } catch (_: Exception) {
        null
    }

    private suspend fun queryVpnRoutes(): Set<String>? {
        val payload = try {
            ipc.call(JSONObject().apply { put("cmd", "vpn_routes") }, 5_000)
        } catch (_: Exception) {
            return null
        } ?: return null
        val array = payload.optJSONArray("routes") ?: return emptySet()
        val routes = mutableSetOf<String>()
        for (index in 0 until array.length()) {
            val route = array.optString(index).trim()
            if (route.isNotEmpty()) routes.add(route)
        }
        return routes
    }

    private suspend fun awaitVirtualIp(timeoutMs: Long): String? {
        val deadline = System.currentTimeMillis() + timeoutMs
        while (System.currentTimeMillis() < deadline) {
            val status = queryStatus()
            val vip = status?.optJSONObject("wireguard")?.optString("virtual_ip").orEmpty()
            if (vip.isNotEmpty()) return vip
            delay(1_000)
        }
        return null
    }

    /**
     * 从守护进程取品牌信息（名称/Logo）。用户登录后控制面可能下发新的
     * 品牌，通知栏名称与图标随之变化，不能把 "TaroMesh" 写死。
     */
    private suspend fun loadBranding() {
        val payload = runCatching {
            ipc.call(JSONObject().apply { put("cmd", "branding") }, 8_000)
        }.getOrNull() ?: return
        val branding = payload.optJSONObject("branding") ?: return
        brandName = branding.optString("name").ifEmpty { defaultAppName() }
        val logo = branding.optString("logo_base64")
        if (logo.isNotEmpty()) {
            runCatching {
                val bytes = Base64.decode(logo, Base64.DEFAULT)
                brandIcon = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
            }
        }
    }

    private fun defaultAppName(): String =
        applicationInfo.loadLabel(packageManager).toString().ifEmpty { "TaroMesh" }

    // MARK: - 状态与通知

    private fun publish(state: VpnState) {
        state.write(this)
    }

    private fun createChannel() {
        val manager = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL_ID,
            I18n.t("Backend service"),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            setShowBadge(false)
            description = I18n.t("Backend service status")
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildNotification(text: String): Notification {
        val open = PendingIntent.getActivity(
            this, 0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val stop = PendingIntent.getService(
            this, 1,
            Intent(this, TaroMeshVpnService::class.java)
                .setAction(ACTION_STOP)
                .putExtra(EXTRA_CLOSE_UI, true),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val name = brandName.ifEmpty { defaultAppName() }
        val builder = NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle(I18n.t("{name} is running", "name" to name))
            .setContentText(text)
            .setSmallIcon(R.drawable.ic_notification)
            .setOngoing(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setContentIntent(open)
            .addAction(0, I18n.t("Disconnect"), stop)
        brandIcon?.let { builder.setLargeIcon(it) }
        return builder.build()
    }

    private fun startForegroundCompat(text: String) {
        val type = if (Build.VERSION.SDK_INT >= 34) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        } else {
            0
        }
        ServiceCompat.startForeground(this, NOTIFICATION_ID, buildNotification(text), type)
    }

    private fun updateNotification(text: String) {
        runCatching {
            getSystemService(NotificationManager::class.java)
                .notify(NOTIFICATION_ID, buildNotification(text))
        }
    }

    private fun stopForegroundCompat() {
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    }
}
