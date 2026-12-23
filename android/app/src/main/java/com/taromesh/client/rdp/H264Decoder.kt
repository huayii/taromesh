package com.taromesh.client.rdp

import android.media.MediaCodec
import android.media.MediaFormat
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer

/**
 * H.264（RFV1 codec=4）→ MediaCodec 硬件解码 → Surface（TextureView）。
 *
 * 发送端是 ffmpeg，参数 `-g 1 -bf 0`：每个 access unit 都是 IDR、都带重复的
 * SPS/PPS、没有 B 帧（见 crates/rdp/src/ffmpeg.rs）。因此：
 *  - 不需要等关键帧/重排序，逐包喂即可；
 *  - SPS/PPS 只能从码流里解析（协议没有单独的 extradata 消息）；
 *  - 分辨率/参数集变化时重建解码器。
 */
class H264Decoder {

    private companion object {
        const val TAG = "TaroMeshH264"
    }

    private val lock = Any()
    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var width = 0
    private var height = 0
    private var sps: ByteArray? = null
    private var pps: ByteArray? = null
    private var ptsUs = 0L
    private var loggedFirst = false

    /** 绑定输出 Surface（TextureView 的 SurfaceTexture 包装出来的 Surface）。 */
    fun attach(surface: Surface?) {
        synchronized(lock) {
            this.surface = surface
            // Surface 变了必须重新配置解码器。
            releaseLocked()
        }
    }

    fun reset() {
        synchronized(lock) { releaseLocked() }
    }

    /**
     * 提交一个 RFV1 视频 payload（Annex-B）。返回 false 表示解码器忙/未就绪，
     * 调用方可以丢帧（只保留最新画面）。
     */
    fun submit(payload: ByteArray, width: Int, height: Int): Boolean {
        synchronized(lock) {
            val target = surface ?: return false
            val nals = splitAnnexB(payload)
            if (nals.isEmpty()) return false

            var newSps: ByteArray? = null
            var newPps: ByteArray? = null
            var hasSlice = false
            for (nal in nals) {
                when (nal[0].toInt() and 0x1F) {
                    7 -> newSps = nal
                    8 -> newPps = nal
                    1, 5 -> hasSlice = true
                }
            }
            if (newSps != null) sps = newSps
            if (newPps != null) pps = newPps

            // 只在**解码器不存在或分辨率变化**时重建。
            val sizeChanged = width != this.width || height != this.height
            if (codec == null || sizeChanged) {
                if (sps == null || pps == null) return false // 还没拿到参数集
                this.width = width
                this.height = height
                configureLocked(width, height, target) ?: return false
            }
            if (!hasSlice) return false // 只有参数集/SEI，没有可解的片

            val decoder = codec ?: return false
            val inputIndex = try {
                decoder.dequeueInputBuffer(0)
            } catch (error: IllegalStateException) {
                Log.w(TAG, "dequeueInputBuffer 失败: ${error.message}")
                releaseLocked()
                return false
            }
            if (inputIndex < 0) return false // 忙：丢帧

            val buffer: ByteBuffer = decoder.getInputBuffer(inputIndex) ?: return false
            buffer.clear()
            if (payload.size > buffer.capacity()) return false
            buffer.put(payload)
            ptsUs += 100_000L / 3 // 近似 30fps 的时间戳，仅用于出帧顺序
            decoder.queueInputBuffer(inputIndex, 0, payload.size, ptsUs, 0)

            drainLocked(decoder)
            if (!loggedFirst) {
                loggedFirst = true
                Log.i(TAG, "H.264 硬解首帧 ${width}x${height}")
            }
            return true
        }
    }

    private fun configureLocked(width: Int, height: Int, target: Surface): MediaCodec? {
        releaseLocked()
        val sps = sps ?: return null
        val pps = pps ?: return null
        return try {
            val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height)
            // csd 必须带 Annex-B 起始码。
            format.setByteBuffer("csd-0", ByteBuffer.wrap(withStartCode(sps)))
            format.setByteBuffer("csd-1", ByteBuffer.wrap(withStartCode(pps)))
            val decoder = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            decoder.configure(format, target, null, 0)
            decoder.start()
            codec = decoder
            decoder
        } catch (error: Exception) {
            Log.w(TAG, "创建 H.264 解码器失败: ${error.message}")
            codec = null
            null
        }
    }

    private fun drainLocked(decoder: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (true) {
            val index = try {
                decoder.dequeueOutputBuffer(info, 0)
            } catch (_: IllegalStateException) {
                return
            }
            when {
                index >= 0 -> {
                    // true = 直接渲染到 Surface，不做 CPU 拷贝。
                    decoder.releaseOutputBuffer(index, true)
                }
                index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val format = decoder.outputFormat
                    Log.i(
                        TAG,
                        "H.264 输出格式 ${format.getInteger(MediaFormat.KEY_WIDTH)}x" +
                            format.getInteger(MediaFormat.KEY_HEIGHT),
                    )
                }
                else -> return
            }
        }
    }

    private fun releaseLocked() {
        runCatching { codec?.stop() }
        runCatching { codec?.release() }
        codec = null
        loggedFirst = false
    }

    private fun withStartCode(nal: ByteArray): ByteArray {
        val out = ByteArray(nal.size + 4)
        out[0] = 0; out[1] = 0; out[2] = 0; out[3] = 1
        System.arraycopy(nal, 0, out, 4, nal.size)
        return out
    }

    /** 按 00 00 01 / 00 00 00 01 拆出 NAL（返回内容不含起始码）。 */
    private fun splitAnnexB(bytes: ByteArray): List<ByteArray> {
        // 记录每个起始码的起点与 NAL 内容起点：NAL 结束位置 = 下一个
        val scStarts = ArrayList<Int>()
        val nalStarts = ArrayList<Int>()
        var i = 0
        while (i + 2 < bytes.size) {
            if (bytes[i] == 0.toByte() && bytes[i + 1] == 0.toByte()) {
                if (bytes[i + 2] == 1.toByte()) {
                    scStarts.add(i)
                    nalStarts.add(i + 3)
                    i += 3
                    continue
                }
                if (i + 3 < bytes.size && bytes[i + 2] == 0.toByte() && bytes[i + 3] == 1.toByte()) {
                    scStarts.add(i)
                    nalStarts.add(i + 4)
                    i += 4
                    continue
                }
            }
            i++
        }
        if (nalStarts.isEmpty()) {
            // 没有起始码：按单个 NAL 处理（部分编码器给 AVCC）。
            return if (bytes.isNotEmpty()) listOf(bytes) else emptyList()
        }
        val out = ArrayList<ByteArray>(nalStarts.size)
        for (index in nalStarts.indices) {
            val begin = nalStarts[index]
            val end = if (index + 1 < scStarts.size) scStarts[index + 1] else bytes.size
            if (end > begin) out.add(bytes.copyOfRange(begin, end))
        }
        return out
    }
}
