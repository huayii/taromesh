package com.taromesh.client.rdp

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.util.Log

/**
 * 远端音频播放（RFV1 的 RDA1 包）。
 *
 * 包格式（见 crates/rdp/src/protocol.rs 的 AudioHeader）：
 * ```
 * 0..4   "RDA1"
 * 4      version = 1
 * 5      采样格式 = 1（s16le interleaved）
 * 6      声道数
 * 8..12  采样率 (u32 LE)
 * 12..16 sequence (u32 LE)
 * 16..20 payload 长度 (u32 LE)
 * 20..   PCM s16le
 * ```
 *
 * 写采用非阻塞模式：解码/播放跟不上时宁可丢一点音频，也不能反压视频
 * 接收线程（传输效率红线）。
 */
class RdpAudio {

    private companion object {
        const val TAG = "TaroMeshAudio"
    }

    @Volatile var enabled: Boolean = true

    private var track: AudioTrack? = null
    private var sampleRate = 0
    private var channels = 0

    fun handle(packet: ByteArray) {
        if (!enabled || packet.size < 20) return
        if (packet[0] != 'R'.code.toByte() || packet[1] != 'D'.code.toByte() ||
            packet[2] != 'A'.code.toByte() || packet[3] != '1'.code.toByte()
        ) {
            return
        }
        val channelCount = packet[6].toInt() and 0xFF
        val rate = readU32(packet, 8)
        val length = readU32(packet, 16)
        if (channelCount <= 0 || rate !in 8_000..384_000) return
        if (length <= 0 || length > packet.size - 20) return
        ensureTrack(rate, channelCount)
        val sink = track ?: return
        runCatching {
            sink.write(packet, 20, length, AudioTrack.WRITE_NON_BLOCKING)
        }.onFailure { Log.w(TAG, "写入音频失败: ${it.message}") }
    }

    fun release() {
        runCatching { track?.pause() }
        runCatching { track?.flush() }
        runCatching { track?.release() }
        track = null
        sampleRate = 0
        channels = 0
    }

    private fun ensureTrack(rate: Int, channelCount: Int) {
        if (track != null && rate == sampleRate && channelCount == channels) return
        release()
        runCatching {
            val channelMask = if (channelCount == 1) {
                AudioFormat.CHANNEL_OUT_MONO
            } else {
                AudioFormat.CHANNEL_OUT_STEREO
            }
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(rate)
                .setChannelMask(channelMask)
                .build()
            val minBuffer = AudioTrack.getMinBufferSize(
                rate, channelMask, AudioFormat.ENCODING_PCM_16BIT,
            ).coerceAtLeast(4096)
            val sink = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                        .build()
                )
                .setAudioFormat(format)
                .setBufferSizeInBytes(minBuffer * 3)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .build()
            sink.play()
            track = sink
            sampleRate = rate
            channels = channelCount
            Log.i(TAG, "音频播放已启动 ${rate}Hz ${channelCount}ch")
        }.onFailure { Log.w(TAG, "创建 AudioTrack 失败: ${it.message}") }
    }

    private fun readU32(bytes: ByteArray, offset: Int): Int =
        (bytes[offset].toInt() and 0xFF) or
            ((bytes[offset + 1].toInt() and 0xFF) shl 8) or
            ((bytes[offset + 2].toInt() and 0xFF) shl 16) or
            ((bytes[offset + 3].toInt() and 0xFF) shl 24)
}
