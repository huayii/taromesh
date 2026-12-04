//  AudioPlayer.swift
import AVFoundation
import os.log

final class AudioPlayer {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "audio")

    /// 播放开关（UI 控制）。关闭时直接丢弃，不做任何解码/分配。
    var isEnabled = true {
        didSet { if !isEnabled { queue.async { self.resetLocked() } } }
    }

    /// 已排队的采样数（用于背压判断），只在 queue 上读写。
    private var pendingFrames: AVAudioFramePosition = 0

    private let queue = DispatchQueue(label: "com.taromesh.audio", qos: .userInitiated)
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private var format: AVAudioFormat?
    private var running = false
    private var loggedFirst = false
    private var dropped = 0

    init() {
        engine.attach(player)
    }

    deinit {
        engine.stop()
    }

    /// 处理一个 `RDA1` 二进制包（已校验 magic）。返回是否识别。
    @discardableResult
    func handle(_ data: Data) -> Bool {
        guard data.count >= 20 else { return false }
        let bytes = [UInt8](data.prefix(20))
        guard bytes[0] == 0x52, bytes[1] == 0x44, bytes[2] == 0x41, bytes[3] == 0x31 else {
            return false
        }
        // bytes[4] = version，bytes[5] = 采样格式（当前只有 1 = s16le）
        guard bytes[5] == 1 else {
            os_log("不支持的音频采样格式：%{public}@", log: Self.log, type: .error,
                   String(bytes[5]))
            return true
        }
        let channels = Int(bytes[6])
        let rate = Double(u32(bytes, 8))
        let length = Int(u32(bytes, 16))
        guard channels >= 1, channels <= 8, rate >= 8_000, rate <= 384_000,
              length > 0, data.count >= 20 + length else {
            return true
        }
        guard isEnabled else { return true }
        let payload = data.subdata(in: 20..<(20 + length))
        let frames = payload.count / (2 * channels)
        guard frames > 0 else { return true }
        queue.async { [weak self] in
            self?.playLocked(payload, channels: channels, sampleRate: rate, frames: frames)
        }
        return true
    }

    /// 会话结束时停止并释放引擎。
    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.resetLocked()
            self.engine.stop()
        }
    }

    // MARK: - 音频线程

    private func playLocked(_ payload: Data, channels: Int, sampleRate: Double, frames: Int) {
        let fmt: AVAudioFormat
        if let current = format, current.channelCount == AVAudioChannelCount(channels),
           current.sampleRate == sampleRate {
            fmt = current
        } else {
            guard let next = AVAudioFormat(commonFormat: .pcmFormatFloat32,
                                           sampleRate: sampleRate,
                                           channels: AVAudioChannelCount(channels),
                                           interleaved: false) else { return }
            // 采样率/声道变化（换设备）：先停引擎再重连节点（运行中改
            resetLocked()
            engine.stop()
            running = false
            format = next
            engine.connect(player, to: engine.mainMixerNode, format: next)
            os_log("音频格式：%{public}@ Hz %{public}@ ch", log: Self.log, type: .info,
                   String(Int(sampleRate)), String(channels))
            fmt = next
        }

        // 背压：队列里已经排了 >500ms，丢掉这一包（保持低延迟）。
        let queued = Double(pendingFrames) / sampleRate
        if queued > 0.5 {
            dropped += 1
            if dropped % 50 == 1 {
                os_log("音频积压 %.2fs，丢弃新包（累计 %{public}@）",
                       log: Self.log, type: .info, queued, String(dropped))
            }
            return
        }

        ensureRunningLocked()

        guard let buffer = AVAudioPCMBuffer(pcmFormat: fmt,
                                            frameCapacity: AVAudioFrameCount(frames)) else {
            return
        }
        buffer.frameLength = AVAudioFrameCount(frames)
        guard let channelData = buffer.floatChannelData else { return }
        let channelCount = Int(fmt.channelCount)
        payload.withUnsafeBytes { raw in
            let samples = raw.bindMemory(to: Int16.self)
            for frame in 0..<frames {
                let base = frame * channelCount
                for channel in 0..<channelCount {
                    channelData[channel][frame] = Float(samples[base + channel]) / 32_768.0
                }
            }
        }

        let count = AVAudioFramePosition(frames)
        pendingFrames += count
        player.scheduleBuffer(buffer, at: nil, options: []) { [weak self] in
            self?.queue.async { self?.pendingFrames -= count }
        }

        if !loggedFirst {
            loggedFirst = true
            os_log("首包音频：%{public}@ 帧 %{public}@ ch %{public}@ Hz",
                   log: Self.log, type: .info, String(frames),
                   String(channels), String(Int(sampleRate)))
        }
    }

    private func ensureRunningLocked() {
        if !running {
            #if os(iOS)
            do {
                let session = AVAudioSession.sharedInstance()
                try session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
                try session.setActive(true)
            } catch {
                os_log("音频会话激活失败：%{public}@", log: Self.log, type: .error,
                       error.localizedDescription)
            }
            #endif
            do {
                engine.prepare()
                try engine.start()
                running = true
            } catch {
                os_log("音频引擎启动失败：%{public}@", log: Self.log, type: .error,
                       error.localizedDescription)
                return
            }
        }
        if !player.isPlaying {
            player.play()
        }
    }

    private func resetLocked() {
        player.stop()
        pendingFrames = 0
        dropped = 0
        loggedFirst = false
    }

    private func u32(_ bytes: [UInt8], _ offset: Int) -> UInt32 {
        UInt32(bytes[offset]) | (UInt32(bytes[offset + 1]) << 8)
            | (UInt32(bytes[offset + 2]) << 16) | (UInt32(bytes[offset + 3]) << 24)
    }
}
