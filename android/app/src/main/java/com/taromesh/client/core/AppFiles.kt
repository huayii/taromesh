package com.taromesh.client.core

import android.content.Context
import java.io.File

/**
 * App 私有目录布局（两个进程共用同一 UID，路径一致）：
 *
 * ```
 * filesDir/
 *   config.ini            # 守护进程配置（首次启动从 assets 复制并改写）
 *   certs/dev-ca.crt      # 信令 wss 的自签 CA
 *   taromesh-ipc.sock       # 守护进程的 UDS（UI 通过它发 IPC 命令）
 *   taromesh-android.log    # Rust 侧诊断日志（panic 也写这里）
 *   vpn.state             # 前端服务写出的隧道状态（供 UI 进程读取）
 * ```
 */
object AppFiles {
    const val CONFIG_NAME = "config.ini"
    const val IPC_SOCKET_NAME = "taromesh-ipc.sock"
    const val STATE_NAME = "vpn.state"
    const val LOG_NAME = "taromesh-android.log"

    fun configFile(context: Context): File = File(context.filesDir, CONFIG_NAME)
    fun caFile(context: Context): File = File(File(context.filesDir, "certs"), "dev-ca.crt")
    fun ipcSocket(context: Context): File = File(context.filesDir, IPC_SOCKET_NAME)
    fun ipcSocketPath(context: Context): String = ipcSocket(context).absolutePath
    fun stateFile(context: Context): File = File(context.filesDir, STATE_NAME)
    fun logFile(context: Context): File = File(context.filesDir, LOG_NAME)

    /**
     * 首次启动（或 assets 更新后）把配置与 CA 复制到私有目录，并改写成
     * Android（fd 后端）形态；之后归用户所有，不再覆盖。
     *
     * 与 iOS 的 ConfigBootstrap 等价：
     *  - `[Wireguard] backend=fd`：TUN 由 VpnService 传入；
     *  - `[Wireguard] mtu=1280`：移动网络下的安全值；
     *  - `signal_ca_file` 改私有目录的绝对路径；
     *  - `[Rdp] enabled=0`：移动端不提供被控端（只做控制端）。
     */
    fun bootstrap(context: Context) {
        val dir = context.filesDir
        if (!dir.exists()) dir.mkdirs()
        val certs = File(dir, "certs")
        if (!certs.exists()) certs.mkdirs()

        // CA：assets 里有就复制（已存在的保留用户替换过的版本）。
        val ca = caFile(context)
        if (!ca.exists()) {
            runCatching {
                context.assets.open("certs/dev-ca.crt").use { input ->
                    ca.outputStream().use { output -> input.copyTo(output) }
                }
            }
        }

        val config = configFile(context)
        val text = runCatching {
            context.assets.open(CONFIG_NAME).bufferedReader(Charsets.UTF_8).readText()
        }.getOrNull() ?: return
        // 产出的 config.ini 是一整行，INI 解析不到任何键（信令回落 127.0.0.1）。
        val corrupted = config.exists() && isCorruptedConfig(config.readText(Charsets.UTF_8))
        if (!config.exists() || corrupted) {
            config.writeText(rewriteForAndroid(text, ca.absolutePath), Charsets.UTF_8)
        }
    }

    /**
     * 判断配置文件是否已损坏：正常模板有上百行，若整份文件只有个位数换行
     * 说明换行被吃掉（历史 bug），解析器会把它当成一条注释。
     */
    fun isCorruptedConfig(text: String): Boolean =
        text.length > 512 && text.count { it == '\n' } < 32

    /**
     * 删除本机身份库（连同 SQLite 的 -wal/-shm）。
     *
     * 退出登录时**必须**做：服务端把 peer_id 绑在用户名下，只清 token 不清
     * peer_id 会让匿名注册被永久拒绝（"Peer a20013 已绑定用户 …，注册必须
     * 携带该用户的 token"），守护进程卡在启动流程、界面永远显示"正在启动"。
     * 删除后下次启动会向服务端申请一个全新的匿名 Peer ID。
     *
     * 调用前必须先停掉 `:taromesh_vpn` 进程（SQLite 连接仍持有时文件删不掉）。
     */
    fun deleteIdentity(context: Context) {
        val name = ConfigIni.read(configFile(context), "Service", "identity_database")
            .ifEmpty { "taromesh-identity.db" }
        val dir = context.filesDir
        for (suffix in listOf("", "-wal", "-shm")) {
            runCatching { File(dir, "$name$suffix").delete() }
        }
    }

    /** 把默认配置改写成移动端形态（幂等，纯文本处理，保留换行）。 */
    fun rewriteForAndroid(text: String, caPath: String): String {
        val out = ArrayList<String>()
        var section = ""
        for (raw in text.split('\n')) {
            val line = raw.trimEnd('\r')
            val trimmed = line.trim()
            if (trimmed.startsWith("[")) {
                section = trimmed.lowercase()
            }
            when {
                trimmed.startsWith("signal_ca_file=") -> {
                    out.add("signal_ca_file=$caPath")
                    continue
                }
                section == "[wireguard]" && trimmed.startsWith("backend=") -> {
                    out.add("backend=fd")
                    continue
                }
                section == "[wireguard]" && trimmed.startsWith("mtu=") -> {
                    out.add("mtu=1280")
                    continue
                }
                section == "[rdp]" && trimmed.startsWith("enabled=") -> {
                    out.add("enabled=0")
                    continue
                }
            }
            out.add(line)
        }
        return out.joinToString("\n")
    }
}
