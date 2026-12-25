package com.taromesh.client.rdp

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import com.taromesh.client.core.I18n
import com.taromesh.client.data.RdpConnectInfo
import com.taromesh.client.data.TaroMeshRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import org.json.JSONObject
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/** 下发给被控端的视频参数；`maxWidth=0` 表示保持远端原始分辨率。 */
internal data class RdpVideoProfile(
    val maxWidth: Int,
    val quality: Int,
    val fps: Int,
)

/** 保留被控端当前画质/帧率，只覆盖客户端显式选择的宽度上限。 */
internal fun rdpVideoProfile(maxWidth: Int, hostQuality: Int, hostFps: Int): RdpVideoProfile =
    RdpVideoProfile(
        maxWidth = maxWidth.coerceIn(0, 7680),
        quality = (if (hostQuality > 0) hostQuality else 70).coerceIn(1, 100),
        fps = (if (hostFps > 0) hostFps else 12).coerceIn(1, 60),
    )

/**
 * 远程桌面**控制端**会话（第一阶段 JPEG）。
 *
 * 流程与 iOS RdpSession 一致：
 *  1. IPC `rdp_connect` 拿到本地网关的 `ws_url`；
 *  2. OkHttp WebSocket 接收二进制视频帧（RFV1）与 JSON 事件；
 *  3. 触控/键盘编码成 ControlEvent 发回网关。
 *
 * `RFV1` 帧头（24 字节，见 crates/rdp/src/protocol.rs）：
 * ```
 * 0..4   "RFV1"
 * 4      version
 * 5      codec（0=jpeg, 4=h264）
 * 6      keyframe
 * 8..12  sequence (u32 LE)
 * 12..16 width    (u32 LE)
 * 16..20 height   (u32 LE)
 * 20..24 payload length (u32 LE)
 * ```
 */
class RdpSession(private val repository: TaroMeshRepository) {

    sealed interface State {
        data object Idle : State
        data object Connecting : State
        data object Connected : State
        data class Failed(val message: String) : State
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val client = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(0, TimeUnit.MILLISECONDS) // WebSocket 长连接
        .build()

    private val _state = MutableStateFlow<State>(State.Idle)
    val state: StateFlow<State> = _state

    private val _frame = MutableStateFlow<Bitmap?>(null)
    val frame: StateFlow<Bitmap?> = _frame

    private val _remoteSize = MutableStateFlow(0 to 0)
    val remoteSize: StateFlow<Pair<Int, Int>> = _remoteSize

    private val _hud = MutableStateFlow("")
    val hud: StateFlow<String> = _hud

    private val _notice = MutableStateFlow("")
    val notice: StateFlow<String> = _notice

    /** 当前编码：0 = JPEG（Bitmap 上屏），4 = H.264（MediaCodec → Surface）。 */
    private val _codec = MutableStateFlow(-1)
    val codec: StateFlow<Int> = _codec

    /** H.264 硬解（SurfaceView 输出）。 */
    val video = H264Decoder()
    /** 远端音频（RDA1 包）。 */
    val audio = RdpAudio()

    /** 音频默认开启；被控端没有音频源时不会收到包，自动静默。 */
    var audioEnabled: Boolean
        get() = audio.enabled
        set(value) { audio.enabled = value }

    /** UI 把 SurfaceView 的 Surface 交进来（H.264 解码输出）。 */
    fun attachSurface(surface: android.view.Surface?) = video.attach(surface)

    /**
     * 偏好的编码：`"auto"`（默认，交给被控端按链路选）/ `"jpeg"` / `"h264"`。
     * 与桌面端三档（自动 / JPEG / H.264）保持一致。
     */
    @Volatile private var codecPreference = "auto"

    private val _codecPreferenceFlow = MutableStateFlow("auto")
    /** 用户选择的编码档位（auto/jpeg/h264），供界面回显。 */
    val codecPreferenceFlow: StateFlow<String> = _codecPreferenceFlow

    /** 远端编码宽度上限：0 = 原始分辨率（默认），其余为等比缩放后的最大宽度。 */
    private val _resolutionPreference = MutableStateFlow(0)
    val resolutionPreference: StateFlow<Int> = _resolutionPreference

    /** 被控端 hello 带回的当前参数；切换分辨率时原样保留，避免顺带改画质/帧率。 */
    @Volatile private var hostQuality = 70
    @Volatile private var hostFps = 12
    @Volatile private var helloReceived = false

    /** 运行期切换编码（被控端支持热切）。`auto` 把选择权交回被控端。 */
    fun setCodec(name: String) {
        val normalized = if (name == "jpeg" || name == "h264") name else "auto"
        codecPreference = normalized
        _codecPreferenceFlow.value = normalized
        sendControl(JSONObject().apply {
            put("type", "set_codec")
            put("codec", normalized)
        })
        _notice.value = when (normalized) {
            "h264" -> I18n.t("Switched to Smooth (H.264)")
            "jpeg" -> I18n.t("Switched to Sharp (JPEG)")
            else -> I18n.t("Codec back to auto")
        }
    }

    /** 运行期切换远端编码分辨率（0 = 原始分辨率，不缩放）。 */
    fun setResolution(maxWidth: Int) {
        val normalized = maxWidth.coerceIn(0, 7680)
        _resolutionPreference.value = normalized
        if (helloReceived) sendVideoProfile(normalized)
        _notice.value = if (normalized == 0) {
            I18n.t("Resolution: original")
        } else {
            I18n.t("Resolution: {width}px", "width" to normalized)
        }
    }

    private fun sendVideoProfile(maxWidth: Int) {
        val profile = rdpVideoProfile(maxWidth, hostQuality, hostFps)
        sendControl(JSONObject().apply {
            put("type", "set_video_profile")
            put("max_width", profile.maxWidth)
            put("quality", profile.quality)
            put("fps", profile.fps)
        })
    }

    @Volatile private var socket: WebSocket? = null
    private var sessionId: String = ""
    @Volatile var audioAvailable: Boolean = false
        private set
    var fileAddress: String = ""
        private set
    var filePassword: String = ""
        private set

    private var pingJob: Job? = null

    private val startedAt = System.currentTimeMillis()
    private var framesReceived = 0
    private var framesDrawn = 0
    private var currentCodec = -1

    private val decoding = AtomicBoolean(false)

    suspend fun connect(serviceId: String, password: String, name: String) {
        if (_state.value is State.Connecting || _state.value is State.Connected) return
        _state.value = State.Connecting
        try {
            val info: RdpConnectInfo = repository.rdpConnect(serviceId, password, name)
            sessionId = info.sessionId
            fileAddress = info.fileAddr
            filePassword = info.filePassword
            audioAvailable = info.audio
            if (info.width > 0 && info.height > 0) {
                _remoteSize.value = info.width to info.height
            }
            openSocket(info.wsUrl)
        } catch (error: Exception) {
            _state.value = State.Failed(error.message ?: I18n.t("Connection failed"))
        }
    }

    private fun openSocket(url: String) {
        val request = Request.Builder().url(url).build()
        val listener = object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                socket = webSocket
                _state.value = State.Connected
                startPing()
            }

            override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                handleBinary(bytes.toByteArray())
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                handleText(text)
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                socket = null
                if (_state.value is State.Connected || _state.value is State.Connecting) {
                    _state.value = State.Failed(
                        I18n.t(
                            "Remote desktop connection lost: {error}",
                            "error" to (t.message ?: I18n.t("Network error")),
                        )
                    )
                }
                stopTimers()
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                socket = null
                if (_state.value is State.Connected) _state.value = State.Idle
                stopTimers()
            }
        }
        client.newWebSocket(request, listener)
    }

    fun disconnect() {
        stopTimers()
        socket?.close(1000, null)
        socket = null
        _frame.value = null
        _hud.value = ""
        audio.release()
        video.reset()
        _codec.value = -1
        currentCodec = -1
        helloReceived = false
        val id = sessionId
        sessionId = ""
        _state.value = State.Idle
        scope.launch {
            runCatching { repository.rdpDisconnect(id) }
        }
    }

    fun dispose() {
        disconnect()
        client.dispatcher.executorService.shutdown()
        scope.cancel()
    }

    // MARK: - 编解码

    private fun handleBinary(data: ByteArray) {
        if (data.size < 20) return
        // 音频包 RDA1（20 字节头 + PCM s16le），与 RFV1 视频包并列。
        if (data[0] == 'R'.code.toByte() && data[1] == 'D'.code.toByte() &&
            data[2] == 'A'.code.toByte() && data[3] == '1'.code.toByte()
        ) {
            audio.handle(data)
            return
        }
        if (data.size < 24) return
        if (data[0] != 'R'.code.toByte() || data[1] != 'F'.code.toByte() ||
            data[2] != 'V'.code.toByte() || data[3] != '1'.code.toByte()
        ) {
            return
        }
        framesReceived++
        val codec = data[5].toInt() and 0xFF
        val width = readU32(data, 12)
        val height = readU32(data, 16)
        val length = readU32(data, 20)
        // 长度校验用减法，避免 24 + length 在超大 length 下整数溢出。
        if (length <= 0 || length > data.size - 24) return
        if (width > 0 && height > 0) _remoteSize.value = width to height

        if (codec == 4) {
            // H.264：MediaCodec 硬解 → SurfaceView。
            if (currentCodec != 4) {
                currentCodec = 4
                _frame.value = null // 清掉 JPEG 画面，改由 Surface 上屏
                video.reset()
                _codec.value = 4
            }
            val payload = data.copyOfRange(24, 24 + length)
            if (video.submit(payload, width, height)) {
                framesDrawn++
                updateHud()
            }
            return
        }

        if (codec != 0) {
            if (codec != currentCodec) {
                currentCodec = codec
                _notice.value = I18n.t("Codec codec={codec} is not supported yet", "codec" to codec)
            }
            return
        }
        if (currentCodec == 4) {
            // 从 H.264 回落：丢弃解码器，切回 Bitmap。
            video.reset()
        }
        currentCodec = 0
        _codec.value = 0
        // 解码并发上限 1：解码慢时直接丢弃新帧，只画最新。
        if (!decoding.compareAndSet(false, true)) return
        scope.launch(Dispatchers.Default) {
            try {
                val payload = data.copyOfRange(24, 24 + length)
                val bitmap = runCatching {
                    BitmapFactory.decodeByteArray(payload, 0, payload.size)
                }.getOrNull()
                if (bitmap != null) {
                    _frame.value = bitmap
                    framesDrawn++
                }
            } finally {
                decoding.set(false)
                updateHud()
            }
        }
    }

    private fun readU32(bytes: ByteArray, offset: Int): Int =
        (bytes[offset].toInt() and 0xFF) or
            ((bytes[offset + 1].toInt() and 0xFF) shl 8) or
            ((bytes[offset + 2].toInt() and 0xFF) shl 16) or
            ((bytes[offset + 3].toInt() and 0xFF) shl 24)

    private fun handleText(text: String) {
        val objectValue = runCatching { JSONObject(text) }.getOrNull() ?: return
        when (objectValue.optString("type")) {
            "hello" -> {
                audioAvailable = objectValue.optBoolean("audio", audioAvailable)
                val width = objectValue.optInt("width", 0)
                val height = objectValue.optInt("height", 0)
                if (width > 0 && height > 0) _remoteSize.value = width to height
                hostQuality = objectValue.optInt("quality", hostQuality)
                hostFps = objectValue.optInt("fps", hostFps)
                // 与桌面端一致：先 set_codec 锁住编码，避免 quality>=90 时
                val codecs = objectValue.optJSONArray("codecs")
                val available = if (codecs == null) emptyList() else
                    (0 until codecs.length()).map { codecs.optString(it) }
                val serverCodec = objectValue.optString("codec")
                val supportsH264 = available.contains("h264") || serverCodec == "h264"
                // 三档语义：auto 把选择权交回被控端（不覆盖它的自动选择）；
                // 手动锁定则如实下发，被控端编不出来会自己退回 JPEG。
                val chosen = when (codecPreference) {
                    "h264" -> if (supportsH264) "h264" else "jpeg"
                    "jpeg" -> "jpeg"
                    else -> "auto"
                }
                sendControl(JSONObject().apply {
                    put("type", "set_codec")
                    put("codec", chosen)
                })
                // Android 之前从不发 set_video_profile，被控端一直沿用配置里的
                // 默认 max_width=1920，2560×1440 的桌面会被先缩到 1920 再编码。
                // 连接后默认请求原始分辨率（0），用户可在工具栏手动降档。
                helloReceived = true
                sendVideoProfile(_resolutionPreference.value)
            }

            "control" -> handleControl(objectValue.optJSONObject("event"))
            "error" -> _state.value = State.Failed(
                objectValue.optString("message", I18n.t("Remote desktop returned an error"))
            )
            else -> Unit
        }
    }

    private fun handleControl(event: JSONObject?) {
        if (event == null) return
        when (event.optString("type")) {
            "clipboard_text" -> {
                val value = event.optString("text")
                _notice.value = if (value.isEmpty()) I18n.t("Remote clipboard is empty")
                else I18n.t("Received remote clipboard ({count} characters)", "count" to value.length)
            }

            "clipboard_files_changed" ->
                _notice.value = I18n.t(
                    "Remote copied {count} file(s) (receive them on the desktop)",
                    "count" to event.optInt("count", 0),
                )

            "error" -> _notice.value = event.optString("message", I18n.t("Operation failed"))
            else -> Unit
        }
    }

    private fun updateHud() {
        if (_state.value !is State.Connected) return
        val seconds = ((System.currentTimeMillis() - startedAt) / 1000).coerceAtLeast(1)
        val fps = framesDrawn.toDouble() / seconds
        val (width, height) = _remoteSize.value
        _hud.value = "%dx%d · JPEG · %.1f fps".format(width, height, fps)
    }

    // MARK: - 发送

    fun sendRaw(message: JSONObject) {
        socket?.send(message.toString())
    }

    fun sendControl(event: JSONObject) {
        sendRaw(JSONObject().apply {
            put("type", "control")
            put("event", event)
        })
    }

    fun mouseMove(x: Double, y: Double) = sendControl(
        JSONObject().apply {
            put("type", "mouse_move"); put("x", x); put("y", y)
        }
    )

    fun mouseButton(button: String, down: Boolean) {
        // 诊断用（logcat -s TaroMeshRdp）：确认长按/工具栏的按键真的发出去了。
        android.util.Log.d("TaroMeshRdp", "mouse_button $button down=$down")
        sendControl(JSONObject().apply {
            put("type", "mouse_button"); put("button", button); put("down", down)
        })
    }

    fun wheel(dx: Double, dy: Double) = sendControl(
        JSONObject().apply {
            put("type", "mouse_wheel"); put("dx", dx); put("dy", dy)
        }
    )

    fun key(key: String, code: String, down: Boolean) = sendControl(
        JSONObject().apply {
            put("type", "key"); put("key", key); put("code", code); put("down", down)
        }
    )

    fun tapKey(key: String, code: String) {
        key(key, code, true)
        key(key, code, false)
    }

    fun text(value: String) = sendControl(
        JSONObject().apply {
            put("type", "text"); put("text", value)
        }
    )

    fun releaseAll() = sendControl(JSONObject().apply { put("type", "release_all") })

    fun requestClipboard() = sendControl(JSONObject().apply { put("type", "clipboard_get") })

    fun sendClipboard(value: String) = sendControl(
        JSONObject().apply {
            put("type", "clipboard_set"); put("text", value)
        }
    )

    // MARK: - 定时任务

    private fun startPing() {
        pingJob?.cancel()
        pingJob = scope.launch {
            while (true) {
                sendRaw(JSONObject().apply { put("type", "ping") })
                updateHud()
                delay(5_000)
            }
        }
    }

    private fun stopTimers() {
        pingJob?.cancel()
        pingJob = null
    }
}
