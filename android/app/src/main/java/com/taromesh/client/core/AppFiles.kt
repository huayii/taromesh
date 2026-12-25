package com.taromesh.client.core

import android.content.Context
import java.io.File
import java.io.FileOutputStream
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption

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
     *  - `signal_ca_file` 改私有目录的绝对路径。
     *
     * **不改写 `[Rdp] enabled`**：它是"本机被控端"开关（Android 已用 cfg
     * 编译掉被控端），而 UI 的"远程桌面"tab 用它决定是否显示，写成 0 会让
     * **控制别的设备**的入口整块消失。历史版本曾写死 enabled=0，见
     * [repairLegacyRdpDisabled]。
     */
    fun bootstrap(context: Context) {
        val dir = context.filesDir
        if (!dir.exists()) dir.mkdirs()
        val certs = File(dir, "certs")
        if (!certs.exists()) certs.mkdirs()

        // CA：assets 里有就复制。已存在的旧文件**按内容比对**：新包的 CA
        // 与运行目录的不一致（重新签发/轮换）时以新包为准覆盖——否则升级
        // 后守护进程仍拿着旧 CA，信令 wss 握手报 "certificate not valid
        // yet / expired"。用户手动替换过的 CA 也会被新包刷新；需要固定
        // 自有 CA 的私有化部署应改 config.ini 的 signal_ca_file 指向别处。
        val ca = caFile(context)
        syncCaFromAssets(context, ca)

        val config = configFile(context)
        val text = runCatching {
            context.assets.open(CONFIG_NAME).bufferedReader(Charsets.UTF_8).readText()
        }.getOrNull() ?: return
        // 产出的 config.ini 是一整行，INI 解析不到任何键（信令回落 127.0.0.1）。
        val corrupted = config.exists() && isCorruptedConfig(config.readText(Charsets.UTF_8))
        if (!config.exists() || corrupted) {
            config.writeText(rewriteForAndroid(text, ca.absolutePath), Charsets.UTF_8)
        } else {
            // 已安装设备：把历史版本写死的 [Rdp] enabled=0 修回 1。
            repairLegacyRdpDisabled(config)
            // 新包可能换了信令域名/端口；旧运行配置的 signal= 不会随升级更新。
            syncBundledSignal(config, text)
        }
    }

    /**
     * 升级迁移：把 assets 里 `[Service] signal=` 同步进已存在的运行配置。
     * 旧实现只在 config 缺失时写一次，升级后仍连上一版包内的旧信令地址
     * （Connection refused）。只改 signal=，保留 user_token / node_id /
     * auto_update_url / 手填的 control_server_url 等用户态。
     */
    private fun syncBundledSignal(config: File, bundled: String) {
        val desired = iniValue(bundled, "service", "signal")?.takeIf { it.isNotEmpty() } ?: return
        val current = runCatching { config.readText(Charsets.UTF_8) }.getOrNull() ?: return
        if (iniValue(current, "service", "signal") == desired) return
        val fixed = rewriteServiceSignal(current, desired)
        if (fixed != current) runCatching { config.writeText(fixed, Charsets.UTF_8) }
    }

    /** 读取 INI 指定段里的 key 值（忽略注释与其它段），不存在返回 null。 */
    fun iniValue(text: String, section: String, key: String): String? {
        val wanted = "[${section.lowercase()}]"
        var current = ""
        for (raw in text.split('\n')) {
            val line = raw.trimEnd('\r').trim()
            if (line.startsWith("[") && line.endsWith("]")) {
                current = line.lowercase()
                continue
            }
            if (current != wanted || line.startsWith("#")) continue
            val eq = line.indexOf('=')
            if (eq < 0) continue
            if (line.substring(0, eq).trim().lowercase() == key.lowercase()) {
                return line.substring(eq + 1).trim()
            }
        }
        return null
    }

    /** 只改 `[Service]` 段的 `signal=` 行；缺失时插到段首，保留其余行。 */
    fun rewriteServiceSignal(text: String, value: String): String {
        val out = ArrayList<String>()
        var section = ""
        var replaced = false
        var insertAt = -1
        for (raw in text.split('\n')) {
            val line = raw.trimEnd('\r')
            val trimmed = line.trim()
            if (trimmed.startsWith("[") && trimmed.endsWith("]")) {
                section = trimmed.lowercase()
                out.add(line)
                if (section == "[service]" && !replaced) insertAt = out.size
                continue
            }
            if (!replaced && section == "[service]" && trimmed.startsWith("signal=") && !trimmed.startsWith("##")) {
                out.add("signal=$value")
                replaced = true
                continue
            }
            out.add(line)
        }
        if (!replaced) {
            if (insertAt >= 0) {
                out.add(insertAt, "signal=$value")
            } else {
                out.add("[Service]")
                out.add("signal=$value")
            }
        }
        return out.joinToString("\n")
    }

    /**
     * 用 assets 里的 CA 刷新运行目录的 CA：不存在则复制；已存在则做内容
     * 比对（流式逐块读，不整文件载入内存），不一致时以 assets（新包）为准。
     * 失败静默（runCatching）：CA 同步失败不阻塞启动，守护进程会按旧文件
     * 继续尝试并在日志里报握手错误。
     */
    private fun syncCaFromAssets(context: Context, ca: File) {
        runCatching {
            val bytes = context.assets.open("certs/dev-ca.crt").use { it.readBytes() }
            syncCaBytes(ca, bytes)
        }
    }

    /**
     * 原子刷新 CA：先写同目录临时文件再 rename。
     *
     * UI 进程和 :taromesh_vpn 进程启动时都会调用 bootstrap；旧实现直接
     * `ca.outputStream()` 截断后写入，并发时另一方会看到空文件并把空文件
     * 当结果，导致信令报 "CA 证书为空文件"。
     */
    internal fun syncCaBytes(ca: File, bytes: ByteArray) {
        if (bytes.isEmpty()) return
        val current = runCatching { ca.readBytes() }.getOrNull()
        if (current != null && current.contentEquals(bytes)) return
        val dir = ca.parentFile ?: return
        if (!dir.exists()) dir.mkdirs()
        val tmp = File.createTempFile("dev-ca-", ".tmp", dir)
        try {
            FileOutputStream(tmp).use { output ->
                output.write(bytes)
                output.fd.sync()
            }
            try {
                Files.move(
                    tmp.toPath(),
                    ca.toPath(),
                    StandardCopyOption.REPLACE_EXISTING,
                    StandardCopyOption.ATOMIC_MOVE,
                )
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(tmp.toPath(), ca.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
        } finally {
            if (tmp.exists()) tmp.delete()
        }
    }

    /**
     * 修复历史配置：旧版本 bootstrap 会把 `[Rdp] enabled` 强制写成 0，
     * 导致升级上来的设备"远程桌面"入口仍然消失（config 已存在时不再覆盖）。
     *
     * 只在**被控端配置不适用于本平台**时修：Android 的 Rust 侧被控端已被
     * cfg 编译掉，这个值对守护进程无意义，只影响 UI 入口显示。
     */
    private fun repairLegacyRdpDisabled(config: File) {
        val text = runCatching { config.readText(Charsets.UTF_8) }.getOrNull() ?: return
        if (ConfigIni.isEnabled(config, "Rdp")) return
        val fixed = rewriteRdpEnabled(text, "1")
        if (fixed != text) config.writeText(fixed, Charsets.UTF_8)
    }

    /** 只改 `[Rdp]` 段的 `enabled=` 行，保留注释/顺序/其余内容。 */
    fun rewriteRdpEnabled(text: String, value: String): String {
        val out = ArrayList<String>()
        var section = ""
        for (raw in text.split('\n')) {
            val line = raw.trimEnd('\r')
            val trimmed = line.trim()
            if (trimmed.startsWith("[")) {
                section = trimmed.lowercase()
            }
            if (section == "[rdp]" && trimmed.startsWith("enabled=") && !trimmed.startsWith("##")) {
                out.add("enabled=$value")
                continue
            }
            out.add(line)
        }
        return out.joinToString("\n")
    }

    /**
     * 判断配置文件是否已损坏：正常模板有上百行，若整份文件只有个位数换行
     * 说明换行被吃掉（历史 bug），解析器会把它当成一条注释。
     */
    fun isCorruptedConfig(text: String): Boolean =
        text.length > 512 && text.count { it == '\n' } < 32

    /**
     * 请求重置本机身份：在数据目录写下标记文件，守护进程下次启动时清除
     * 本端 Peer ID（Peer 身份已与业务库合并，不能像以前那样直接删库文件）。
     *
     * 退出登录时**必须**做：服务端把 peer_id 绑在用户名下，只清 token 不清
     * peer_id 会让匿名注册被永久拒绝（"Peer a20013 已绑定用户 …，注册必须
     * 携带该用户的 token"），守护进程卡在启动流程、界面永远显示"正在启动"。
     * 标记清除后，下次启动会向服务端申请一个全新的匿名 Peer ID。
     */
    fun requestIdentityReset(context: Context) {
        runCatching {
            File(context.filesDir, "taromesh-reset-identity").writeText("")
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
            }
            out.add(line)
        }
        return out.joinToString("\n")
    }
}
