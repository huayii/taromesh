package com.taromesh.client.core

import android.net.LocalSocket
import android.net.LocalSocketAddress
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean

/** IPC 调用失败（不可用 / 超时 / 协议错误 / 守护进程拒绝）。 */
class IpcException(message: String, cause: Throwable? = null) : Exception(message, cause)

/**
 * 与 `:taromesh_vpn` 进程里的 Rust 守护进程通信的最小客户端。
 *
 * 协议与桌面/iOS 完全一致（见 crates/ipc）：
 *  - 传输：App 私有目录下的 unix domain socket（FILESYSTEM 命名空间）；
 *  - 帧：4 字节大端长度 + JSON；
 *  - 请求：`{"kind":"request","id":N,"cmd":{...}}`
 *  - 应答：`{"kind":"response","id":N,"ok":true,"payload":...}`
 *  - 事件帧（`kind":"event"`）与本次调用无关，直接跳过。
 */
class IpcClient(private val socketPath: String) {

    /** 单帧上限（与 Rust 端一致：8 MiB）。 */
    private val maxFrame = 8 * 1024 * 1024

    /**
     * 执行一条命令并返回 payload（可能为 null）。
     *
     * 注意 `command` 必须是完整命令对象（含 `cmd` 字段）；Rust 端按
     * `IpcCommand` 反序列化，展开成字符串会导致直接断连。
     */
    suspend fun call(command: JSONObject, timeoutMs: Long = 20_000): JSONObject? =
        withContext(Dispatchers.IO) {
            val timedOut = AtomicBoolean(false)
            val socket = LocalSocket()
            val watchdog = launch {
                delay(timeoutMs)
                timedOut.set(true)
                runCatching { socket.close() }
            }
            try {
                socket.connect(
                    LocalSocketAddress(socketPath, LocalSocketAddress.Namespace.FILESYSTEM)
                )
                val out = socket.outputStream
                val input = socket.inputStream

                send(out, request(1, JSONObject().apply {
                    put("cmd", "hello")
                    put("version", 1)
                }))
                waitForResponse(input, 1)

                send(out, request(2, command))
                waitForResponse(input, 2)
            } catch (error: IpcException) {
                throw error
            } catch (error: Exception) {
                if (timedOut.get()) {
                    throw IpcException(
                        I18n.t(
                            "Timed out waiting for IPC response ({seconds}s)",
                            "seconds" to timeoutMs / 1000,
                        )
                    )
                }
                throw IpcException(
                    I18n.t(
                        "Backend service unavailable: {error}",
                        "error" to (error.message ?: error.javaClass.simpleName),
                    ),
                    error,
                )
            } finally {
                watchdog.cancel()
                runCatching { socket.close() }
            }
        }

    /** 快速探活：能完成 hello 握手即认为守护进程已就绪。 */
    suspend fun ping(timeoutMs: Long = 3_000): Boolean = try {
        call(JSONObject().apply { put("cmd", "status") }, timeoutMs)
        true
    } catch (_: Exception) {
        false
    }

    private fun request(id: Int, command: JSONObject): JSONObject = JSONObject().apply {
        put("kind", "request")
        put("id", id)
        put("cmd", command)
    }

    private fun send(out: OutputStream, message: JSONObject) {
        val body = message.toString().toByteArray(Charsets.UTF_8)
        if (body.size > maxFrame) {
            throw IpcException(I18n.t("IPC frame too large ({size} bytes)", "size" to body.size))
        }
        val header = byteArrayOf(
            (body.size ushr 24).toByte(),
            (body.size ushr 16).toByte(),
            (body.size ushr 8).toByte(),
            body.size.toByte(),
        )
        out.write(header)
        out.write(body)
        out.flush()
    }

    private fun waitForResponse(input: InputStream, id: Int): JSONObject? {
        while (true) {
            val frame = readFrame(input)
            val objectValue = runCatching { JSONObject(String(frame, Charsets.UTF_8)) }.getOrNull()
                ?: throw IpcException(I18n.t("IPC response is not valid JSON"))
            if (objectValue.optString("kind") != "response") continue
            if (objectValue.optInt("id", -1) != id) continue
            if (objectValue.optBoolean("ok", false)) {
                return if (objectValue.isNull("payload")) null else objectValue.optJSONObject("payload")
                    ?: JSONObject().put("value", objectValue.opt("payload"))
            }
            throw IpcException(
                objectValue.optString("error").ifEmpty { I18n.t("IPC request failed (no reason given)") }
            )
        }
    }

    private fun readFrame(input: InputStream): ByteArray {
        val header = readExactly(input, 4)
        val length = ((header[0].toInt() and 0xFF) shl 24) or
            ((header[1].toInt() and 0xFF) shl 16) or
            ((header[2].toInt() and 0xFF) shl 8) or
            (header[3].toInt() and 0xFF)
        if (length < 0 || length > maxFrame) {
            throw IpcException(I18n.t("Invalid IPC frame length: {length}", "length" to length))
        }
        return readExactly(input, length)
    }

    private fun readExactly(input: InputStream, count: Int): ByteArray {
        val buffer = ByteArray(count)
        var offset = 0
        while (offset < count) {
            val read = input.read(buffer, offset, count - offset)
            if (read <= 0) throw IOException(I18n.t("IPC connection closed"))
            offset += read
        }
        return buffer
    }
}
