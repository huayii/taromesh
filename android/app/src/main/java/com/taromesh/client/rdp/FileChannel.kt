package com.taromesh.client.rdp

import android.util.Base64
import com.taromesh.client.core.I18n
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket

/** 远端共享目录里的一项。 */
data class RemoteFile(
    val path: String,
    val name: String,
    val isDir: Boolean,
    val size: Long,
    val modified: Long,
)

/**
 * 文件通道（与桌面端 crates/rdp/src/transfer.rs、iOS FileChannel 同一协议）：
 *  - 直连 `rdp_connect` 返回的 `file_addr`（127.0.0.1:port）；
 *  - 帧 = 4 字节大端长度 + JSON；
 *  - Hello{version,password,channel:"file"} → HelloAck，之后 FileRequest /
 *    FileResponse 按 FIFO 一一对应（无请求 id，所以必须串行化）。
 *  - 路径是共享目录下的相对路径；写入先落到 `.taromesh-part` 再改名。
 */
class FileChannel(private val address: String, private val password: String) {

    private companion object {
        const val CHUNK = 1 shl 20 // 1 MiB
        const val MAX_FRAME = 8 shl 20
    }

    private val gate = Mutex()
    private var socket: Socket? = null
    private var input: DataInputStream? = null
    private var output: DataOutputStream? = null

    suspend fun connect() = withContext(Dispatchers.IO) {
        gate.withLock {
            if (socket?.isConnected == true) return@withLock
            val (host, port) = parseAddress(address)
            val sock = Socket()
            sock.connect(InetSocketAddress(host, port), 8_000)
            sock.soTimeout = 20_000
            val out = DataOutputStream(sock.getOutputStream())
            val inp = DataInputStream(sock.getInputStream())
            socket = sock
            output = out
            input = inp
            sendFrame(JSONObject().apply {
                put("version", 1)
                put("password", password)
                put("channel", "file")
                put("client", "taromesh-android")
            })
            // HelloAck（或 Error）。
            val ack = readFrame()
            if (ack.optString("type") == "error") {
                closeLocked()
                throw IOException(ack.optString("message", I18n.t("File channel authentication failed")))
            }
        }
    }

    suspend fun list(path: String): List<RemoteFile> = withContext(Dispatchers.IO) {
        val response = request(JSONObject().apply {
            put("type", "list")
            put("path", path)
        })
        if (response.optString("type") != "listing") {
            throw IOException(responseError(response))
        }
        val array = response.optJSONArray("entries") ?: return@withContext emptyList()
        (0 until array.length()).mapNotNull { index ->
            val item = array.optJSONObject(index) ?: return@mapNotNull null
            RemoteFile(
                path = item.optString("path"),
                name = item.optString("name"),
                isDir = item.optBoolean("is_dir", false),
                size = item.optLong("size", 0),
                modified = item.optLong("modified", 0),
            )
        }
    }

    /** 读取一段（base64 分块）；返回数据与是否 EOF。 */
    suspend fun read(path: String, offset: Long, length: Int = CHUNK): Pair<ByteArray, Boolean> =
        withContext(Dispatchers.IO) {
            val response = request(JSONObject().apply {
                put("type", "read")
                put("path", path)
                put("offset", offset)
                put("len", length)
            })
            if (response.optString("type") != "chunk") {
                throw IOException(responseError(response))
            }
            val data = Base64.decode(response.optString("data"), Base64.DEFAULT)
            data to response.optBoolean("eof", false)
        }

    suspend fun write(path: String, offset: Long, data: ByteArray, truncate: Boolean) =
        withContext(Dispatchers.IO) {
            val response = request(JSONObject().apply {
                put("type", "write")
                put("path", path)
                put("offset", offset)
                put("data", Base64.encodeToString(data, Base64.NO_WRAP))
                put("truncate", truncate)
            })
            if (response.optString("type") != "ok") {
                throw IOException(responseError(response))
            }
        }

    suspend fun mkdir(path: String) = withContext(Dispatchers.IO) {
        val response = request(JSONObject().apply {
            put("type", "mkdir")
            put("path", path)
        })
        if (response.optString("type") != "ok") throw IOException(responseError(response))
    }

    suspend fun remove(path: String, recursive: Boolean) = withContext(Dispatchers.IO) {
        val response = request(JSONObject().apply {
            put("type", "remove")
            put("path", path)
            put("recursive", recursive)
        })
        if (response.optString("type") != "ok") throw IOException(responseError(response))
    }

    fun close() {
        runCatching { socket?.close() }
        socket = null
        input = null
        output = null
    }

    // MARK: - 帧读写

    private fun request(message: JSONObject): JSONObject {
        val out = output ?: throw IOException(I18n.t("File channel not connected"))
        val inp = input ?: throw IOException(I18n.t("File channel not connected"))
        sendFrame(message)
        return readFrame()
    }

    private fun sendFrame(message: JSONObject) {
        val out = output ?: throw IOException(I18n.t("File channel not connected"))
        val body = message.toString().toByteArray(Charsets.UTF_8)
        if (body.size > MAX_FRAME) throw IOException(I18n.t("File channel frame too large"))
        out.writeInt(body.size)
        out.write(body)
        out.flush()
    }

    private fun readFrame(): JSONObject {
        val inp = input ?: throw IOException(I18n.t("File channel not connected"))
        val length = inp.readInt()
        if (length <= 0 || length > MAX_FRAME) {
            throw IOException(I18n.t("Invalid file channel frame length: {length}", "length" to length))
        }
        val body = ByteArray(length)
        inp.readFully(body)
        return JSONObject(String(body, Charsets.UTF_8))
    }

    private fun responseError(response: JSONObject): String =
        response.optString("message").ifEmpty { I18n.t("File operation failed") }

    private fun closeLocked() {
        runCatching { socket?.close() }
        socket = null
        input = null
        output = null
    }

    private fun parseAddress(value: String): Pair<String, Int> {
        val index = value.lastIndexOf(':')
        if (index <= 0) throw IOException(I18n.t("Invalid file channel address: {value}", "value" to value))
        val host = value.substring(0, index)
        val port = value.substring(index + 1).toIntOrNull()
            ?: throw IOException(I18n.t("Invalid file channel port: {value}", "value" to value))
        return host to port
    }
}
