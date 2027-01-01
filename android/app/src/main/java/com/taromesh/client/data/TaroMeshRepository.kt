package com.taromesh.client.data

import com.taromesh.client.core.I18n
import com.taromesh.client.core.IpcClient
import com.taromesh.client.core.IpcException
import org.json.JSONArray
import org.json.JSONObject

/**
 * 守护进程 IPC 的类型化封装。
 *
 * 所有命令名/字段与桌面 GUI、iOS 完全一致（crates/ipc/protocol.rs），
 * 新增命令时先对照那里的 `wire_command_names_match_gui_frontend` 快照。
 */
class TaroMeshRepository(private val ipc: IpcClient) {

    // MARK: - 基础

    private suspend fun call(vararg pairs: Pair<String, Any?>, timeoutMs: Long = 20_000): JSONObject? {
        val command = JSONObject()
        for ((key, value) in pairs) {
            when (value) {
                null -> command.put(key, JSONObject.NULL)
                is Int -> command.put(key, value)
                is Long -> command.put(key, value)
                is Boolean -> command.put(key, value)
                is JSONArray -> command.put(key, value)
                is List<*> -> command.put(key, JSONArray(value))
                else -> command.put(key, value.toString())
            }
        }
        return ipc.call(command, timeoutMs)
    }

    // MARK: - 状态

    suspend fun status(): StatusInfo {
        val payload = call("cmd" to "status") ?: return StatusInfo()
        val wireguard = payload.optJSONObject("wireguard")
        return StatusInfo(
            peerId = payload.optString("peer_id"),
            // 未登录时 `account` 是 JSON null；optString 会返回字符串 "null"，
            account = if (payload.isNull("account")) "" else payload.optString("account"),
            virtualIp = wireguard?.optString("virtual_ip").orEmpty(),
            wireguardRunning = wireguard?.optBoolean("running", false) ?: false,
            wireguardError = wireguard?.optString("error").orEmpty(),
        )
    }

    suspend fun probeServer(): Long? {
        val payload = call("cmd" to "probe_server", timeoutMs = 6_000) ?: return null
        return payload.optLong("latency_ms", -1).takeIf { it >= 0 }
    }

    // MARK: - 组网

    suspend fun meshPeers(): List<MeshPeer> {
        val payload = call("cmd" to "list_mesh_peers") ?: return emptyList()
        val array = payload.optJSONArray("peers") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            val peerId = item.optString("peer_id").ifEmpty { return@mapNotNull null }
            val allowipsArray = item.optJSONArray("allowips")
            val allowips = if (allowipsArray == null) emptyList() else
                (0 until allowipsArray.length())
                    .map { allowipsArray.optString(it) }
                    .filter { it.isNotEmpty() }
            MeshPeer(
                peerId = peerId,
                role = item.optString("role", "active"),
                serviceId = item.optString("service_id"),
                virtualIp = item.optString("virtual_ip"),
                transport = item.optString("transport"),
                live = item.optBoolean("live", false),
                accessId = item.optLong("access_id", 0),
                upPerSec = item.optLong("up_per_sec", 0),
                downPerSec = item.optLong("down_per_sec", 0),
                allowips = allowips,
            )
        }
    }

    suspend fun accessServices(): List<AccessService> {
        val payload = call("cmd" to "list_access_services") ?: return emptyList()
        val array = payload.optJSONArray("services") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            AccessService(
                id = item.optLong("id", 0),
                name = item.optString("name"),
                serviceId = item.optString("passive_service_id"),
                state = item.optString("state", "Disconnected"),
                peerId = item.optString("peer_id"),
                password = item.optString("password"),
                localPort = item.optInt("local_port", 0),
            )
        }
    }

    suspend fun passiveServices(): List<PassiveService> {
        val payload = call("cmd" to "list_passive_services") ?: return emptyList()
        val array = payload.optJSONArray("services") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            val routes = item.optJSONArray("push_routes")
            PassiveService(
                id = item.optString("id"),
                name = item.optString("name"),
                password = item.optString("password"),
                isWireguard = item.optBoolean("is_wireguard", false),
                pushRoutes = if (routes == null) emptyList() else
                    (0 until routes.length()).map { routes.optString(it) },
                localPort = item.optInt("localport", 0),
            )
        }
    }

    suspend fun joinMesh(serviceId: String, password: String, name: String): Boolean {
        val payload = call(
            "cmd" to "join_mesh", "service_id" to serviceId, "password" to password, "name" to name,
        )
        return payload?.optBoolean("already", false) ?: false
    }

    suspend fun leaveMesh(serviceId: String) {
        call("cmd" to "leave_mesh", "service_id" to serviceId)
    }

    suspend fun forgetMesh(serviceId: String) {
        call("cmd" to "forget_mesh", "service_id" to serviceId)
    }

    /** 重命名一条组网历史记录（按 access_services.id）。 */
    suspend fun renameAccessService(id: Long, name: String) {
        call("cmd" to "rename_access_service", "id" to id, "name" to name)
    }

    suspend fun disconnectPeer(peerId: String) {
        call("cmd" to "disconnect_peer", "peer_id" to peerId)
    }

    suspend fun updateWireGuardPassword(password: String) {
        call("cmd" to "update_wire_guard_password", "password" to password)
    }

    suspend fun setMeshAllowIps(peerId: String, allowIps: List<String>) {
        call("cmd" to "set_mesh_allow_ips", "peer_id" to peerId, "allowips" to JSONArray(allowIps))
    }

    suspend fun setWireGuardPushRoutes(routes: List<String>) {
        call("cmd" to "set_wire_guard_push_routes", "routes" to JSONArray(routes))
    }

    // MARK: - 内网穿透（端口发布）

    suspend fun publishServices(): List<PublishService> {
        val payload = call("cmd" to "list_publish_services") ?: return emptyList()
        val array = payload.optJSONArray("services") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            PublishService(
                id = item.optString("id"),
                name = item.optString("name"),
                proto = item.optString("proto"),
                localAddr = item.optString("localaddr"),
                localPort = item.optInt("localport", 0),
                remotePeerId = item.optString("remotepeerid"),
                remotePort = item.optInt("remoteport", 0),
                state = item.optString("state", "Disconnected"),
                disabled = item.optBoolean("disabled", false),
                lastError = item.optString("last_error"),
                cname = item.optString("cname"),
                domain = item.optString("domain"),
            )
        }
    }

    suspend fun addPublishService(
        name: String, proto: String, localAddr: String, localPort: Int,
        remotePeerId: String, remotePort: Int,
    ) {
        call(
            "cmd" to "add_publish_service", "name" to name, "proto" to proto,
            "localaddr" to localAddr, "localport" to localPort,
            "remotepeerid" to remotePeerId, "remoteport" to remotePort,
        )
    }

    suspend fun updatePublishService(
        id: String, name: String, proto: String, localAddr: String, localPort: Int,
        remotePeerId: String, remotePort: Int,
    ) {
        call(
            "cmd" to "update_publish_service", "id" to id, "name" to name, "proto" to proto,
            "localaddr" to localAddr, "localport" to localPort,
            "remotepeerid" to remotePeerId, "remoteport" to remotePort,
        )
    }

    suspend fun deletePublishService(id: String) {
        call("cmd" to "delete_publish_service", "id" to id)
    }

    suspend fun setPublishServiceEnabled(id: String, enabled: Boolean) {
        call("cmd" to "set_publish_service_enabled", "id" to id, "enabled" to enabled)
    }

    /** 可用作发布目标的 Server 节点（官方节点，来自控制面）。 */
    suspend fun servers(): List<ServerInfo> {
        val payload = call("cmd" to "list_servers", timeoutMs = 30_000) ?: return emptyList()
        val array = payload.optJSONArray("servers") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            val peerId = item.optString("peer_id").ifEmpty { return@mapNotNull null }
            val domain = item.optString("domain")
            val addr4 = item.optString("addr4")
            val account = item.optString("account")
            ServerInfo(
                peerId = peerId,
                label = domain.ifEmpty { addr4.ifEmpty { account } },
                online = item.optBoolean("online", false),
            )
        }
    }

    /** 用户手动添加的发布目标（peer_id + 备注）。 */
    suspend fun customServers(): List<ServerInfo> {
        val payload = call("cmd" to "list_custom_servers") ?: return emptyList()
        val array = payload.optJSONArray("servers") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            val peerId = item.optString("peer_id").ifEmpty { return@mapNotNull null }
            ServerInfo(peerId = peerId, label = item.optString("label"), online = true)
        }
    }

    suspend fun addCustomServer(peerId: String, label: String) {
        call("cmd" to "add_custom_server", "peer_id" to peerId, "label" to label)
    }

    suspend fun removeCustomServer(peerId: String) {
        call("cmd" to "remove_custom_server", "peer_id" to peerId)
    }

    // MARK: - 远程桌面控制端

    suspend fun rdpConnect(serviceId: String, password: String, name: String): RdpConnectInfo {
        val payload = call(
            "cmd" to "rdp_connect", "service_id" to serviceId, "password" to password,
            "name" to name, timeoutMs = 50_000,
        ) ?: throw IpcException(I18n.t("rdp_connect returned no data"))
        val wsUrl = payload.optString("ws_url")
        if (wsUrl.isEmpty()) throw IpcException(I18n.t("rdp_connect returned no ws_url"))
        val codecs = payload.optJSONArray("codecs")
        return RdpConnectInfo(
            sessionId = payload.optString("session_id"),
            wsUrl = wsUrl,
            fileAddr = payload.optString("file_addr"),
            filePassword = payload.optString("file_password"),
            width = payload.optInt("width", 0),
            height = payload.optInt("height", 0),
            audio = payload.optBoolean("audio", false),
            codecs = if (codecs == null) emptyList() else
                (0 until codecs.length()).map { codecs.optString(it) },
        )
    }

    suspend fun rdpDisconnect(sessionId: String) {
        call("cmd" to "rdp_disconnect", "session_id" to sessionId)
    }

    suspend fun rdpRecent(): List<RdpRecent> {
        val payload = call("cmd" to "rdp_recent") ?: return emptyList()
        val array = payload.optJSONArray("items") ?: return emptyList()
        return (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            val serviceId = item.optString("service_id").ifEmpty { return@mapNotNull null }
            RdpRecent(
                serviceId = serviceId,
                name = item.optString("name"),
                password = item.optString("password"),
                peerId = item.optString("peer_id"),
                lastSeen = item.optLong("last_seen", 0),
            )
        }
    }

    suspend fun rdpForgetRecent(serviceId: String) {
        call("cmd" to "rdp_forget_recent", "service_id" to serviceId)
    }

    /** 重命名一条最近连接记录。 */
    suspend fun renameRdpRecent(serviceId: String, name: String) {
        call("cmd" to "rename_rdp_recent", "service_id" to serviceId, "name" to name)
    }

    // MARK: - 账号

    suspend fun bindUser(token: String) {
        call("cmd" to "bind_user", "token" to token)
    }

    suspend fun login(account: String, password: String): String {
        val payload = call("cmd" to "login_user", "account" to account, "password" to password)
        return payload?.optString("token").orEmpty()
    }

    suspend fun register(account: String, password: String, email: String, phone: String): String {
        val payload = call(
            "cmd" to "register_user", "account" to account, "password" to password,
            "email" to email, "phone" to phone, timeoutMs = 30_000,
        )
        return payload?.optString("token").orEmpty()
    }

    suspend fun forgotPassword(email: String) {
        call("cmd" to "forgot_password", "email" to email)
    }

    suspend fun resetPassword(email: String, code: String, password: String) {
        call("cmd" to "reset_password", "email" to email, "code" to code, "password" to password)
    }

    suspend fun updateUserEmail(email: String) {
        call("cmd" to "update_user_email", "email" to email)
    }

    /** 品牌信息（名称/Logo/联系方式/文案）。 */
    suspend fun branding(): BrandingInfo? {
        val payload = call("cmd" to "branding") ?: return null
        val value = payload.optJSONObject("branding") ?: return null
        return BrandingInfo(
            name = value.optString("name"),
            email = value.optString("email"),
            phone = value.optString("phone"),
            text = value.optString("text"),
            logoBase64 = value.optString("logo_base64"),
        )
    }

    /** 当前绑定用户；未登录返回 null（服务端返回 `account: null`）。 */
    suspend fun currentUser(): UserInfo? {
        val payload = call("cmd" to "current_user") ?: return null
        if (payload.isNull("account")) return null
        val account = payload.optString("account")
        if (account.isEmpty()) return null
        return UserInfo(
            account = account,
            role = payload.optString("role", "Free"),
            vipLevel = payload.optInt("vip_level", 0),
            vipExpiresAt = payload.optLong("vip_expires_at", 0),
            vipDaysLeft = payload.optInt("vip_days_left", 0),
        )
    }

    suspend fun listUserNodes(token: String): JSONObject? =
        call("cmd" to "list_user_nodes", "token" to token, timeoutMs = 30_000)

    suspend fun restartDaemon() {
        call("cmd" to "restart", timeoutMs = 10_000)
    }

    // MARK: - 带宽

    /** 各服务最近一轮速率之和：`services[].up/down`（字节/秒）。 */
    suspend fun bandwidthRates(): Pair<Long, Long> {
        val payload = call("cmd" to "bandwidth_rates", timeoutMs = 8_000) ?: return 0L to 0L
        val array = payload.optJSONArray("services") ?: return 0L to 0L
        var up = 0L
        var down = 0L
        for (index in 0 until array.length()) {
            val item = array.optJSONObject(index) ?: continue
            up += item.optLong("up", 0)
            down += item.optLong("down", 0)
        }
        return up to down
    }
}
