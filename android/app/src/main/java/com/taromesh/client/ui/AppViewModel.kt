package com.taromesh.client.ui

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.taromesh.client.core.AppFiles
import com.taromesh.client.core.ConfigIni
import com.taromesh.client.core.I18n
import com.taromesh.client.core.IpcClient
import com.taromesh.client.core.VpnState
import com.taromesh.client.data.AccessService
import com.taromesh.client.data.BrandingInfo
import com.taromesh.client.data.MeshPeer
import com.taromesh.client.data.PassiveService
import com.taromesh.client.data.PublishService
import com.taromesh.client.data.RdpRecent
import com.taromesh.client.data.TaroMeshRepository
import com.taromesh.client.data.ServerInfo
import com.taromesh.client.data.StatusInfo
import com.taromesh.client.data.UserInfo
import com.taromesh.client.rdp.RdpSession
import com.taromesh.client.service.VpnController
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * 全局 UI 状态与操作入口。
 *
 * 数据来源：`vpn.state` 文件（隧道进程写）+ IPC（Rust 守护进程）。守护进程
 * 只有在隧道起来后才有 UDS，所以“隧道未连接”时 IPC 失败是正常状态，不弹错。
 */
/** config.ini 里的核心功能开关（关闭后隐藏对应 tab，后台模块也不会启动）。 */
data class FeatureFlags(
    val wireguard: Boolean = true,
    val publish: Boolean = true,
    val rdp: Boolean = true,
    /** `[Publish] show_advanced_protocols`：是否在发布协议里露出 WS/WSS。 */
    val showAdvancedProtocols: Boolean = false,
)

class AppViewModel(app: Application) : AndroidViewModel(app) {

    private val context = app.applicationContext
    val vpn = VpnController(context)
    private val ipc = IpcClient(AppFiles.ipcSocketPath(context))
    val repository = TaroMeshRepository(ipc)
    val rdp = RdpSession(repository)

    // MARK: - 状态

    var vpnState by mutableStateOf(VpnState())
        private set
    var statusInfo by mutableStateOf(StatusInfo())
        private set
    var peers by mutableStateOf<List<MeshPeer>>(emptyList())
        private set
    var accessRows by mutableStateOf<List<AccessService>>(emptyList())
        private set
    var passiveServices by mutableStateOf<List<PassiveService>>(emptyList())
        private set
    var publishes by mutableStateOf<List<PublishService>>(emptyList())
        private set
    var servers by mutableStateOf<List<ServerInfo>>(emptyList())
        private set
    var recentRdp by mutableStateOf<List<RdpRecent>>(emptyList())
        private set
    /** 核心功能开关：决定底部导航显示哪些入口。 */
    var features by mutableStateOf(FeatureFlags())
        private set

    /** 品牌信息（登录后可能随账号变化；「我的」页展示）。 */
    var branding by mutableStateOf<BrandingInfo?>(null)
        private set
    /** 当前绑定用户（账号/角色/VIP）。未登录为 null。 */
    var userInfo by mutableStateOf<UserInfo?>(null)
        private set

    var ipcReady by mutableStateOf(false)
        private set
    var busy by mutableStateOf(false)
        private set
    var message by mutableStateOf<String?>(null)
    var error by mutableStateOf<String?>(null)
    var upPerSec by mutableStateOf(0L)
        private set
    var downPerSec by mutableStateOf(0L)
        private set

    val localId: String get() = passiveServices.firstOrNull { it.isWireguard }?.id.orEmpty()
    val localPassword: String get() = passiveServices.firstOrNull { it.isWireguard }?.password.orEmpty()
    val virtualIp: String
        get() = statusInfo.virtualIp.ifEmpty { vpnState.virtualIp }

    private var polling = false

    // MARK: - 轮询

    fun startPolling() {
        if (polling) return
        polling = true
        viewModelScope.launch {
            while (true) {
                refresh()
                delay(3_000)
            }
        }
    }

    private suspend fun refresh(showErrors: Boolean = false) {
        vpnState = vpn.state()
        features = readFeatures()
        if (!vpnState.running && !ipcReady) return
        try {
            statusInfo = repository.status()
            ipcReady = true
        } catch (failure: Exception) {
            ipcReady = false
            if (showErrors) error = failure.message
            return
        }
        runCatching { peers = repository.meshPeers() }
        runCatching { accessRows = repository.accessServices() }
        runCatching { passiveServices = repository.passiveServices() }
        runCatching { publishes = repository.publishServices() }
        runCatching { bandwidthRates().let { (up, down) -> upPerSec = up; downPerSec = down } }
    }

    private suspend fun bandwidthRates(): Pair<Long, Long> = runCatching {
        repository.bandwidthRates()
    }.getOrDefault(0L to 0L)

    /** 读 config.ini 的功能开关；文件不存在/读取失败时全部按启用处理。 */
    private fun readFeatures(): FeatureFlags {
        val file = AppFiles.configFile(context)
        return runCatching {
            FeatureFlags(
                wireguard = ConfigIni.isEnabled(file, "Wireguard"),
                publish = ConfigIni.isEnabled(file, "Publish"),
                rdp = ConfigIni.isEnabled(file, "Rdp"),
                showAdvancedProtocols = ConfigIni.readBool(
                    file, "Publish", "show_advanced_protocols", false),
            )
        }.getOrDefault(FeatureFlags())
    }

    /**
     * 重新读取功能开关（config.ini 变更后调用）。
     *
     * 语言切换不走这里（语言是纯 UI 偏好，不写 config.ini），但设置页切完
     * 语言后统一调用一次，保证底部导航与各处入口同步刷新。
     */
    fun refreshFeatures() {
        features = readFeatures()
    }

    suspend fun refreshNow() {
        refresh(showErrors = true)
        runCatching { recentRdp = repository.rdpRecent() }
    }

    // MARK: - 隧道

    /** Activity 注册 VPN 授权 launcher 后挂上来（UI 层不能自己 startActivity）。 */
    private var permissionLauncher: ((android.content.Intent) -> Unit)? = null

    fun attachPermissionLauncher(launcher: (android.content.Intent) -> Unit) {
        permissionLauncher = launcher
    }

    /** 用户点「运行后台服务」：没授权就先弹系统 VPN 授权。 */
    fun requestStartVpn() {
        error = null
        val intent = vpn.prepareIntent()
        if (intent == null) {
            vpn.start()
        } else {
            permissionLauncher?.invoke(intent) ?: run {
                error = I18n.t("System VPN authorization is required to start the backend service")
            }
        }
    }

    fun startVpn() {
        error = null
        vpn.start()
    }

    fun stopVpn() {
        vpn.stop()
    }

    /**
     * 重启后台服务。
     *
     * Rust 守护进程在同一进程内只能跑一次（tracing/SQLite 等是进程级
     * 全局状态），所以重启 = 停掉 `:taromesh_vpn` 进程 + 由 UI 重新
     * startForegroundService；不能只发 IPC `restart`（那样守护进程退出后
     * 没人拉起，界面永远连不上）。
     */
    fun restartVpn() {
        viewModelScope.launch {
            if (busy) return@launch
            busy = true
            try {
                val wasRunning = vpnState.running
                vpn.stop()
                delay(2_000)
                if (wasRunning) startServiceWithRetry()
            } finally {
                busy = false
            }
        }
    }

    /** 启动服务并在进程尚未就绪时重试（stop→start 之间进程退出的竞态）。 */
    private suspend fun startServiceWithRetry() {
        repeat(3) { attempt ->
            vpn.start()
            delay(2_500)
            val state = vpn.state()
            if (state.running || state.status == I18n.t("Start failed")) return
            if (attempt == 2) error = I18n.t("Backend service failed to start; check VPN authorization")
        }
    }

    /** 改完 config.ini（换账号）后：服务在跑才需要按新配置重启。 */
    private suspend fun restartServiceAfterConfigChange() {
        if (!vpnState.running) return
        vpn.stop()
        delay(2_000)
        startServiceWithRetry()
    }

    // MARK: - 组网

    fun joinMesh(id: String, password: String, name: String) {
        val serviceId = id.filter { it.isDigit() }
        if (serviceId.length != 9) {
            error = I18n.t("Enter the 9-digit mesh ID")
            return
        }
        if (password.isEmpty()) {
            error = I18n.t("Enter the access password")
            return
        }
        val displayName = name.trim()
        if (displayName.isEmpty()) {
            error = I18n.t("Enter a mesh name")
            return
        }
        perform(I18n.t("Joined the mesh, connecting…")) {
            val already = repository.joinMesh(serviceId, password, displayName)
            if (already) message = I18n.t("Already in this mesh")
            refresh()
        }
    }

    fun leaveMesh(peer: MeshPeer) {
        perform(I18n.t("Mesh disconnected; rejoin from history")) {
            if (peer.isPassive) {
                repository.disconnectPeer(peer.peerId)
            } else {
                repository.leaveMesh(peer.serviceId)
            }
            refresh()
        }
    }

    fun rejoin(serviceId: String, password: String, name: String) {
        perform(I18n.t("Rejoining {id}…", "id" to serviceId)) {
            repository.joinMesh(serviceId, password, name)
            refresh()
        }
    }

    /** 重命名一条组网历史记录。 */
    fun renameAccessService(id: Long, name: String) {
        val value = name.trim()
        if (value.isEmpty()) {
            error = I18n.t("Name cannot be empty")
            return
        }
        perform(I18n.t("Name updated")) {
            repository.renameAccessService(id, value)
            refresh()
        }
    }

    fun updateMeshPassword(password: String) {
        val value = password.trim()
        if (value.length < 4) {
            error = I18n.t("Mesh password must be at least 4 characters")
            return
        }
        perform(I18n.t("Mesh password updated; peers must rejoin with the new password")) {
            repository.updateWireGuardPassword(value)
            refresh()
        }
    }

    fun disconnectPeer(peerId: String) {
        perform(I18n.t("Peer disconnected")) {
            repository.disconnectPeer(peerId)
            refresh()
        }
    }

    // MARK: - 内网穿透（发布）

    fun addPublish(
        name: String, proto: String, localAddr: String, localPort: Int,
        remotePeerId: String, remotePort: Int,
    ) {
        perform(I18n.t("Publish service added")) {
            repository.addPublishService(name, proto, localAddr, localPort, remotePeerId, remotePort)
            refresh()
        }
    }

    fun updatePublish(
        id: String, name: String, proto: String, localAddr: String, localPort: Int,
        remotePeerId: String, remotePort: Int,
    ) {
        perform(I18n.t("Publish service updated")) {
            repository.updatePublishService(id, name, proto, localAddr, localPort, remotePeerId, remotePort)
            refresh()
        }
    }

    fun deletePublish(id: String) {
        perform(I18n.t("Publish service deleted")) {
            repository.deletePublishService(id)
            refresh()
        }
    }

    fun togglePublish(service: PublishService) {
        perform(if (service.disabled) I18n.t("Publishing resumed") else I18n.t("Publishing paused")) {
            repository.setPublishServiceEnabled(service.id, service.disabled)
            refresh()
        }
    }

    fun loadServers() {
        perform(null) {
            servers = repository.servers() + repository.customServers()
        }
    }

    fun addCustomServer(peerId: String, label: String) {
        perform(I18n.t("Publish target added")) {
            repository.addCustomServer(peerId, label)
            servers = repository.servers() + repository.customServers()
        }
    }

    // MARK: - 远程桌面

    fun connectRdp(serviceId: String, password: String, name: String) {
        val displayName = name.trim()
        if (displayName.isEmpty()) {
            error = I18n.t("Enter a connection name")
            return
        }
        viewModelScope.launch { rdp.connect(serviceId, password, displayName) }
    }

    fun disconnectRdp() {
        rdp.disconnect()
    }

    fun loadRecentRdp() {
        viewModelScope.launch { runCatching { recentRdp = repository.rdpRecent() } }
    }

    fun forgetRecentRdp(serviceId: String) {
        perform(null) {
            repository.rdpForgetRecent(serviceId)
            recentRdp = repository.rdpRecent()
        }
    }

    /** 重命名一条最近连接记录。 */
    fun renameRecentRdp(serviceId: String, name: String) {
        val value = name.trim()
        if (value.isEmpty()) {
            error = I18n.t("Name cannot be empty")
            return
        }
        perform(I18n.t("Name updated")) {
            repository.renameRdpRecent(serviceId, value)
            recentRdp = repository.rdpRecent()
        }
    }

    // MARK: - 账号

    fun login(account: String, password: String, onDone: (Boolean) -> Unit) {
        viewModelScope.launch {
            busy = true
            error = null
            try {
                val token = repository.login(account, password)
                if (token.isEmpty()) throw IllegalStateException(I18n.t("Login response is missing a token"))
                ConfigIni.write(AppFiles.configFile(context), "Service", "user_token", token)
                restartServiceAfterConfigChange()
                reloadProfileAfterRestart()
                message = I18n.t("Signed in; backend service restarted with the new account")
                onDone(true)
            } catch (failure: Exception) {
                error = failure.message ?: I18n.t("Sign-in failed")
                onDone(false)
            } finally {
                busy = false
            }
        }
    }

    fun register(
        account: String, password: String, email: String, phone: String,
        onDone: (Boolean) -> Unit,
    ) {
        viewModelScope.launch {
            busy = true
            error = null
            try {
                val token = repository.register(account, password, email, phone)
                if (token.isEmpty()) throw IllegalStateException(I18n.t("Registration response is missing a token"))
                ConfigIni.write(AppFiles.configFile(context), "Service", "user_token", token)
                restartServiceAfterConfigChange()
                reloadProfileAfterRestart()
                message = I18n.t("Registered; account bound and backend service restarted")
                onDone(true)
            } catch (failure: Exception) {
                error = failure.message ?: I18n.t("Registration failed")
                onDone(false)
            } finally {
                busy = false
            }
        }
    }

    /**
     * 退出登录 = 恢复到**未绑定**状态。
     *
     * 只清 `user_token` 不够：服务端把 peer_id 绑在该用户名下，匿名注册会被
     * 永久拒绝（"Peer a20013 已绑定用户 …，注册必须携带该用户的 token"），
     * 守护进程卡在启动流程、界面永远"正在启动"。所以要同时：
     *   1. 停掉守护进程；
     *   2. 清 `user_token` 与 `[Gui] node_id`；
     *   3. 写下身份重置标记（守护进程下次启动清除本端 Peer ID，
     *      向服务端申请全新匿名 Peer ID）；
     *   4. 清掉旧 Peer 的 VIP 缓存并重启服务。
     */
    fun logout() {
        viewModelScope.launch {
            if (busy) return@launch
            busy = true
            error = null
            try {
                val wasRunning = vpnState.running
                vpn.stop()
                delay(2_000)
                val config = AppFiles.configFile(context)
                ConfigIni.write(config, "Service", "user_token", "")
                ConfigIni.write(config, "Gui", "node_id", "")
                AppFiles.requestIdentityReset(context)
                context.getSharedPreferences("taromesh", android.content.Context.MODE_PRIVATE)
                    .edit().remove("virtual_ip").apply()
                userInfo = null
                statusInfo = StatusInfo()
                if (wasRunning) startServiceWithRetry()
                message = I18n.t("Signed out; device restored to the unbound state")
            } catch (failure: Exception) {
                error = failure.message ?: I18n.t("Sign-out failed")
            } finally {
                busy = false
            }
        }
    }

    /** 重启后等 IPC 就绪再拉一次品牌/用户信息（登录后品牌可能变化）。 */
    private suspend fun reloadProfileAfterRestart() {
        for (attempt in 0 until 10) {
            if (ipcReady) break
            delay(1_000)
        }
        loadProfile()
    }

    /** 按钮/界面事件用的非挂起入口。 */
    fun refreshProfile() {
        viewModelScope.launch { loadProfile() }
    }

    /** 读取品牌信息与当前用户（「我的」页）；IPC 未就绪时直接跳过。 */
    suspend fun loadProfile() {
        if (!ipcReady) return
        runCatching { branding = repository.branding() }
        runCatching { userInfo = repository.currentUser() }
    }

    // MARK: - 诊断/通用

    fun clearMessage() {
        message = null
        error = null
        noticeJob?.cancel()
    }

    private var noticeJob: kotlinx.coroutines.Job? = null

    /** 提示条 6 秒后自动消失（与 iOS 一致，避免跨页面残留）。 */
    private fun scheduleNoticeClear() {
        noticeJob?.cancel()
        noticeJob = viewModelScope.launch {
            delay(6_000)
            message = null
            error = null
        }
    }

    suspend fun probeServer(): Boolean = runCatching { repository.probeServer() != null }
        .getOrDefault(false)

    suspend fun wireGuardStatusJson(): String =
        runCatching { repository.status().toString() }.getOrElse { it.message ?: I18n.t("Unknown error") }

    override fun onCleared() {
        rdp.dispose()
        super.onCleared()
    }

    private fun perform(success: String?, block: suspend () -> Unit): kotlinx.coroutines.Job =
        viewModelScope.launch {
            busy = true
            error = null
            try {
                block()
                if (success != null) {
                    message = success
                    scheduleNoticeClear()
                }
            } catch (failure: Exception) {
                error = failure.message ?: I18n.t("Operation failed")
                scheduleNoticeClear()
            } finally {
                busy = false
            }
        }
}
