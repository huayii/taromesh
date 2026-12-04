//  AppSettings.swift
import Foundation
import Combine

@MainActor
final class AppSettings: ObservableObject {
    static let shared = AppSettings()

    /// 后台服务（Network Extension）自动连接。断开它 = 组网与远程桌面都会停止。
    @Published var autoConnect: Bool {
        didSet { defaults.set(autoConnect, forKey: Keys.autoConnect) }
    }
    /// 远程桌面默认编码：jpeg（清晰）/ h264（硬解、省带宽）。
    @Published var defaultCodec: String {
        didSet { defaults.set(defaultCodec, forKey: Keys.codec) }
    }
    /// 0 = 主机原始宽度；否则按该宽度缩放。
    @Published var maxWidth: Int {
        didSet { defaults.set(maxWidth, forKey: Keys.maxWidth) }
    }
    @Published var fps: Int {
        didSet { defaults.set(fps, forKey: Keys.fps) }
    }
    /// JPEG 质量（H.264 时被控端忽略，码率由 host 配置决定）。
    @Published var quality: Int {
        didSet { defaults.set(quality, forKey: Keys.quality) }
    }
    @Published var audioEnabled: Bool {
        didSet { defaults.set(audioEnabled, forKey: Keys.audio) }
    }

    private let defaults: UserDefaults

    private enum Keys {
        static let autoConnect = "taromesh.autoConnect"
        static let codec = "taromesh.defaultCodec"
        static let maxWidth = "taromesh.maxWidth"
        static let fps = "taromesh.fps"
        static let quality = "taromesh.quality"
        static let audio = "taromesh.audioEnabled"
    }

    private init() {
        defaults = .standard
        defaults.register(defaults: [
            Keys.autoConnect: true,
            Keys.codec: "jpeg",
            Keys.maxWidth: 1920,
            Keys.fps: 30,
            Keys.quality: 92,
            Keys.audio: true,
        ])
        autoConnect = defaults.bool(forKey: Keys.autoConnect)
        defaultCodec = defaults.string(forKey: Keys.codec) ?? "jpeg"
        maxWidth = defaults.integer(forKey: Keys.maxWidth)
        fps = defaults.integer(forKey: Keys.fps)
        quality = defaults.integer(forKey: Keys.quality)
        audioEnabled = defaults.bool(forKey: Keys.audio)
    }
}
