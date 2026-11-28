//  H264Decoder.swift
import AVFoundation
import CoreMedia
import VideoToolbox
import os.log

/// 把解码后的 sample buffer 投递给 UI 层的 AVSampleBufferDisplayLayer。
final class VideoOutput {
    private let lock = NSLock()
    private weak var layer: AVSampleBufferDisplayLayer?
    private(set) var attached = false

    func attach(_ layer: AVSampleBufferDisplayLayer?) {
        lock.lock()
        self.layer = layer
        attached = layer != nil
        lock.unlock()
    }

    func enqueue(_ sampleBuffer: CMSampleBuffer) {
        DispatchQueue.main.async { [weak self] in
            guard let layer = self?.layer else { return }
            if layer.status == .failed {
                layer.flush()
            }
            layer.enqueue(sampleBuffer)
        }
    }

    /// 切回 JPEG 时清空上一帧 H.264 画面。
    func clear() {
        DispatchQueue.main.async { [weak self] in
            guard let layer = self?.layer else { return }
            if layer.status == .failed { layer.flush() }
            layer.flushAndRemoveImage()
        }
    }
}

/// Annex-B H.264 → CMSampleBuffer（AVCC 形式）。只在私有串行队列上运行。
final class H264Decoder {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "h264")

    private let queue = DispatchQueue(label: "com.taromesh.h264", qos: .userInteractive)
    private let output: VideoOutput

    // 只在 queue 上访问。
    private var format: CMFormatDescription?
    private var parameterSets: (sps: [UInt8], pps: [UInt8])?
    private var loggedFirst = false
    private var decoded = 0
    private var dropped = 0

    init(output: VideoOutput) {
        self.output = output
    }

    /// 提交一个 RFV1 payload。解码忙时返回 false（由调用方决定是否丢帧）。
    @discardableResult
    func submit(_ payload: Data, width: Int, height: Int, sequence: UInt32) -> Bool {
        // 背压：队列里积压超过 2 帧就丢弃（只看最新画面）。
        pendingLock.lock()
        let busy = pending >= 2
        if !busy { pending += 1 }
        pendingLock.unlock()
        if busy {
            dropped += 1
            return false
        }
        queue.async { [weak self] in
            guard let self else { return }
            self.decode(payload, width: width, height: height, sequence: sequence)
            self.pendingLock.lock()
            self.pending -= 1
            self.pendingLock.unlock()
        }
        return true
    }

    /// 会话结束/切换编码时重置（下一帧重新解析参数集）。
    func reset() {
        queue.async { [weak self] in
            self?.format = nil
            self?.parameterSets = nil
            self?.loggedFirst = false
        }
    }

    private var pending = 0
    private let pendingLock = NSLock()

    // MARK: - 解码（串行队列）

    private func decode(_ payload: Data, width: Int, height: Int, sequence: UInt32) {
        let nals = Self.splitAnnexB(payload)
        guard !nals.isEmpty else { return }

        var sps: [UInt8]?
        var pps: [UInt8]?
        var hasSlice = false
        for nal in nals {
            switch nal.type {
            case 7: sps = nal.bytes
            case 8: pps = nal.bytes
            case 1, 5: hasSlice = true
            default: break
            }
        }

        if let sps, let pps {
            let changed = parameterSets.map { $0.sps != sps || $0.pps != pps } ?? true
            if changed {
                parameterSets = (sps, pps)
                if buildFormat(sps: sps, pps: pps) {
                    // 参数集/分辨率变化：清掉旧画面，等这一帧的 IDR。
                    output.clear()
                }
            }
        }

        guard hasSlice, let format else { return }

        // 去掉 SPS/PPS（已在 format 里），NT 长度前缀改成 4 字节大端。
        var avcc = Data()
        avcc.reserveCapacity(payload.count)
        for nal in nals where nal.type != 7 && nal.type != 8 {
            var length = UInt32(nal.bytes.count).bigEndian
            withUnsafeBytes(of: &length) { avcc.append(contentsOf: $0) }
            avcc.append(contentsOf: nal.bytes)
        }
        guard avcc.count > 4 else { return }

        var blockBuffer: CMBlockBuffer?
        let status = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: avcc.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: avcc.count,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard status == kCMBlockBufferNoErr, let blockBuffer else { return }
        let copied = avcc.withUnsafeBytes { raw -> OSStatus in
            guard let base = raw.baseAddress else { return -1 }
            return CMBlockBufferReplaceDataBytes(
                with: base, blockBuffer: blockBuffer,
                offsetIntoDestination: 0, dataLength: avcc.count
            )
        }
        guard copied == kCMBlockBufferNoErr else { return }

        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: 30),
            presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()),
            decodeTimeStamp: .invalid
        )
        var size = avcc.count
        var sampleBuffer: CMSampleBuffer?
        let created = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: format,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &size,
            sampleBufferOut: &sampleBuffer
        )
        guard created == noErr, let sampleBuffer else { return }

        // 逐帧立即显示（没有可控的显示时间轴，低延迟优先）。
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: true) {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(
                dict,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                Unmanaged.passUnretained(kCFBooleanTrue).toOpaque()
            )
        }

        output.enqueue(sampleBuffer)
        decoded += 1
        if !loggedFirst {
            loggedFirst = true
            os_log("首帧 H.264 seq=%{public}@ %{public}@x%{public}@ nals=%{public}@ bytes=%{public}@",
                   log: Self.log, type: .info, String(sequence), String(width), String(height),
                   String(nals.count), String(payload.count))
        }
    }

    private func buildFormat(sps: [UInt8], pps: [UInt8]) -> Bool {
        var description: CMFormatDescription?
        let status = sps.withUnsafeBufferPointer { spsPointer in
            pps.withUnsafeBufferPointer { ppsPointer in
                var pointers: [UnsafePointer<UInt8>] = [spsPointer.baseAddress!, ppsPointer.baseAddress!]
                var sizes = [spsPointer.count, ppsPointer.count]
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: 2,
                    parameterSetPointers: &pointers,
                    parameterSetSizes: &sizes,
                    nalUnitHeaderLength: 4,
                    formatDescriptionOut: &description
                )
            }
        }
        guard status == noErr, let description else {
            os_log("SPS/PPS 解析失败：%{public}@", log: Self.log, type: .error, String(status))
            format = nil
            return false
        }
        format = description
        let size = CMVideoFormatDescriptionGetDimensions(description)
        os_log("H.264 参数集已更新：%{public}@x%{public}@", log: Self.log, type: .info,
               String(size.width), String(size.height))
        return true
    }

    // MARK: - Annex-B 解析

    struct NAL {
        let type: UInt8
        let bytes: [UInt8]
    }

    /// 按起始码切分 NAL；兼容 3/4 字节起始码与没有起始码的单 NAL。
    static func splitAnnexB(_ data: Data) -> [NAL] {
        let bytes = [UInt8](data)
        // (起始码起点, NAL 数据起点)
        var marks: [(code: Int, data: Int)] = []
        var index = 0
        while index + 3 <= bytes.count {
            if bytes[index] == 0, bytes[index + 1] == 0 {
                if bytes[index + 2] == 1 {
                    marks.append((index, index + 3))
                    index += 3
                    continue
                }
                if index + 4 <= bytes.count, bytes[index + 2] == 0, bytes[index + 3] == 1 {
                    marks.append((index, index + 4))
                    index += 4
                    continue
                }
            }
            index += 1
        }
        guard !marks.isEmpty else {
            // 没有起始码：当作单个 NAL（部分编码器直接给裸 NAL）。
            guard let first = bytes.first, bytes.count > 1 else { return [] }
            return [NAL(type: first & 0x1F, bytes: bytes)]
        }
        var nals: [NAL] = []
        for (offset, mark) in marks.enumerated() {
            let end = offset + 1 < marks.count ? marks[offset + 1].code : bytes.count
            guard end > mark.data else { continue }
            let type = bytes[mark.data] & 0x1F
            nals.append(NAL(type: type, bytes: Array(bytes[mark.data..<end])))
        }
        return nals
    }
}
