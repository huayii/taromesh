//  RdpSession.swift
import Foundation
import UIKit
import os.log

@MainActor
final class RdpSession: ObservableObject {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "rdp")
    private nonisolated static let diagLock = NSLock()

    /// 调试诊断：仅当设置 TAROMESH_RDP_DIAG=1 时追加到 App Documents/rdp-diag.log
    /// （devicectl 可从 appDataContainer 拉取）。用于排查 iOS 软键盘/输入法问题。
    nonisolated static func diag(_ message: String) {
        guard ProcessInfo.processInfo.environment["TAROMESH_RDP_DIAG"] == "1",
              let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first else {
            return
        }
        let url = docs.appendingPathComponent("rdp-diag.log")
        let line = "\(Date().timeIntervalSince1970) \(message)\n"
        let data = Data(line.utf8)
        diagLock.lock()
        defer { diagLock.unlock() }
        if let handle = try? FileHandle(forWritingTo: url) {
            defer { try? handle.close() }
            _ = try? handle.seekToEnd()
            try? handle.write(contentsOf: data)
        } else {
            try? data.write(to: url, options: .atomic)
        }
    }

    enum State: Equatable {
        case idle
        case connecting
        case connected
        case failed(String)
    }

    @Published private(set) var state: State = .idle
    @Published private(set) var frame: UIImage?
    @Published private(set) var remoteSize = CGSize.zero
    @Published private(set) var hud = ""
    @Published var serviceId = ""
    @Published var password = ""
    /// 连接记录的显示名称（默认 RdpN，用户可改；不能为空）。
    @Published var connectName = ""
    /// 用户是否手动改过名称：没改过时随最近连接/ID 自动刷新默认名。
    var connectNameTouched = false
    /// 编码偏好。与 macOS 端一致：局域网默认 JPEG 92（RGB，文字最清晰）；
    /// 编码档位："auto"（默认，交给被控端按链路选）/ "jpeg" / "h264"。
    /// 与桌面端三档（自动 / JPEG / H.264）保持一致。
    @Published var codecPreference = "auto"
    /// 远端编码宽度上限：0 = 原始分辨率（默认不缩放）。
    @Published var resolutionPreference = 0 {
        didSet { if videoProfileReady { sendVideoProfile() } }
    }
    /// 远端音频（被控端麦克风，单向）。默认开启，无音频源时自动静默。
    @Published var audioEnabled = true {
        didSet { audio.isEnabled = audioEnabled }
    }
    /// 远端剪贴板文本（clipboard_text 事件）。
    @Published private(set) var remoteClipboard = ""
    @Published private(set) var clipboardNotice: String?
    @Published private(set) var audioAvailable = false
    @Published private(set) var recent: [RdpRecent] = []

    /// H.264 解码输出，由 RemoteCanvas 挂载 AVSampleBufferDisplayLayer。
    let video = VideoOutput()
    private lazy var h264 = H264Decoder(output: video)
    private let audio = AudioPlayer()
    private var wsUrl: URL?
    /// 直连文件通道（TCP，4 字节大端长度前缀 JSON）。
    private(set) var fileAddress: String?
    private(set) var filePassword: String?

    private var socket: URLSessionWebSocketTask?
    private var session: URLSession?
    private var sessionId: String?
    private var pingTimer: Timer?
    private var startedAt = Date()
    private var framesDrawn = 0
    private var framesReceived = 0
    private var currentCodec: UInt8 = 0
    private var loggedFirstFrame = false
    private var videoProfileReady = false
    private var hostQuality = 70
    private var hostFps = 12

    init() {
        let settings = AppSettings.shared
        codecPreference = settings.defaultCodec
        audioEnabled = settings.audioEnabled
        audio.isEnabled = settings.audioEnabled
        loadRecent()
        // 真机调试快捷方式：TAROMESH_AUTO_RDP="9位ID:密码" 启动后自动建链。
        if let spec = ProcessInfo.processInfo.environment["TAROMESH_AUTO_RDP"], !spec.isEmpty {
            let parts = spec.split(separator: ":", maxSplits: 1).map(String.init)
            if parts.count == 2 {
                serviceId = parts[0]
                password = parts[1]
                os_log("TAROMESH_AUTO_RDP 已设置，8 秒后连接 %{public}@", log: Self.log, type: .info, parts[0])
                DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
                    self?.connect()
                }
            }
        }
    }

    // MARK: - 连接

    func connect() {
        guard state != .connecting, state != .connected else { return }
        let id = serviceId.trimmingCharacters(in: .whitespacesAndNewlines)
        let pw = password
        guard !id.isEmpty else {
            state = .failed(L10n.t("Enter the peer's 9-digit remote desktop ID"))
            return
        }
        guard !pw.isEmpty else {
            state = .failed(L10n.t("Enter the remote desktop password"))
            return
        }
        let displayName = connectName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !displayName.isEmpty else {
            state = .failed(L10n.t("Enter a connection name"))
            return
        }
        state = .connecting
        audio.isEnabled = audioEnabled
        Task {
            do {
                let payload = try await IpcClient.shared.call(
                    ["cmd": "rdp_connect", "service_id": id, "password": pw,
                     "name": displayName],
                    timeout: 50
                )
                guard let info = payload as? [String: Any],
                      let ws = info["ws_url"] as? String,
                      let url = URL(string: ws) else {
                    throw IpcError.malformed(L10n.t("rdp_connect did not return ws_url"))
                }
                sessionId = info["session_id"] as? String
                fileAddress = info["file_addr"] as? String
                filePassword = info["file_password"] as? String
                wsUrl = url
                audioAvailable = (info["audio"] as? Bool) ?? false
                os_log("rdp_connect 成功 session=%{public}@ size=%{public}@ audio=%{public}@",
                       log: Self.log, type: .info, sessionId ?? "-",
                       String(describing: info["codecs"] ?? "-"), String(audioAvailable))
                if let width = info["width"] as? NSNumber,
                   let height = info["height"] as? NSNumber {
                    remoteSize = CGSize(width: width.doubleValue, height: height.doubleValue)
                }
                openSocket(url)
                loadRecent()
            } catch {
                state = .failed(error.localizedDescription)
                os_log("rdp_connect 失败：%{public}@", log: Self.log, type: .error, error.localizedDescription)
            }
        }
    }

    private func openSocket(_ url: URL) {
        let configuration = URLSessionConfiguration.default
        configuration.timeoutIntervalForRequest = 30
        let session = URLSession(configuration: configuration)
        let socket = session.webSocketTask(with: url)
        self.session = session
        self.socket = socket
        socket.resume()
        state = .connected
        os_log("RDP WebSocket 已连接", log: Self.log, type: .info)
        startedAt = Date()
        framesDrawn = 0
        currentCodec = 0
        loggedFirstFrame = false
        h264.reset()
        receiveNext(socket)
        startPing()
    }

    func disconnect() {
        releaseAll()
        audio.stop()
        h264.reset()
        video.clear()
        wsUrl = nil
        fileAddress = nil
        filePassword = nil
        socket?.cancel(with: .normalClosure, reason: nil)
        socket = nil
        session?.invalidateAndCancel()
        session = nil
        pingTimer?.invalidate()
        pingTimer = nil
        let id = sessionId
        sessionId = nil
        videoProfileReady = false
        state = .idle
        frame = nil
        hud = ""
        if let id {
            Task {
                _ = try? await IpcClient.shared.call(
                    ["cmd": "rdp_disconnect", "session_id": id],
                    timeout: 15
                )
            }
        }
    }

    private func startPing() {
        pingTimer?.invalidate()
        pingTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.sendRaw(["type": "ping"])
                self?.updateHud()
            }
        }
    }

    private func updateHud() {
        guard state == .connected else { return }
        let seconds = max(1, Date().timeIntervalSince(startedAt))
        let fps = Double(framesDrawn) / seconds
        let codec = currentCodec == 4 ? "H.264" : (currentCodec == 0 ? "JPEG" : "codec \(currentCodec)")
        hud = String(format: "%dx%d · %@ · %.1f fps", Int(remoteSize.width), Int(remoteSize.height),
                     codec, fps)
        os_log("RDP 统计：recv=%{public}@ drawn=%{public}@ codec=%{public}@ fps=%.1f",
               log: Self.log, type: .info, String(framesReceived), String(framesDrawn), codec, fps)
    }

    // MARK: - 接收

    private func receiveNext(_ socket: URLSessionWebSocketTask) {
        socket.receive { [weak self] result in
            Task { @MainActor in
                guard let self, self.socket === socket else { return }
                switch result {
                case .failure(let error):
                    if self.state == .connected {
                        self.state = .failed(L10n.t("Remote desktop disconnected: {reason}", ["reason": error.localizedDescription]))
                        os_log("RDP 断开：%{public}@", log: Self.log, type: .error, error.localizedDescription)
                    }
                    self.stopSocket()
                case .success(let message):
                    switch message {
                    case .data(let data):
                        self.handleBinary(data)
                    case .string(let text):
                        self.handleText(text)
                    @unknown default:
                        break
                    }
                    self.receiveNext(socket)
                }
            }
        }
    }

    private func stopSocket() {
        socket?.cancel(with: .goingAway, reason: nil)
        socket = nil
        session?.invalidateAndCancel()
        session = nil
        pingTimer?.invalidate()
        pingTimer = nil
    }

    private func handleText(_ text: String) {
        guard let data = text.data(using: .utf8),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let type = object["type"] as? String else { return }
        switch type {
        case "hello":
            let serverCodec = object["codec"] as? String
            let codecs = object["codecs"] as? [String] ?? []
            audioAvailable = (object["audio"] as? Bool) ?? audioAvailable
            os_log("RDP Hello codec=%{public}@ codecs=%{public}@ size=%{public}@x%{public}@ audio=%{public}@",
                   log: Self.log, type: .info, serverCodec ?? "-", String(describing: codecs),
                   String(describing: object["width"] ?? "-"),
                   String(describing: object["height"] ?? "-"), String(audioAvailable))
            if let width = object["width"] as? NSNumber,
               let height = object["height"] as? NSNumber {
                remoteSize = CGSize(width: width.doubleValue, height: height.doubleValue)
            }
            if let quality = object["quality"] as? NSNumber, quality.intValue > 0 {
                hostQuality = quality.intValue
            }
            if let fps = object["fps"] as? NSNumber, fps.intValue > 0 {
                hostFps = fps.intValue
            }
            // 与桌面端一致：先 set_codec 锁住编码（避免 quality>=90 时
            let canH264 = codecs.contains("h264") || serverCodec == "h264"
            // 三档语义：auto 把选择权交回被控端；手动锁定则如实下发，
            // 被控端编不出来会自己退回 JPEG，不会黑屏。
            let codec: String
            switch codecPreference {
            case "h264": codec = canH264 ? "h264" : "jpeg"
            case "jpeg": codec = "jpeg"
            default: codec = "auto"
            }
            // 与桌面端一致：先 set_codec 锁住编码。
            sendControl(["type": "set_codec", "codec": codec])
            // 被控端配置默认 max_width=1920；手机端之前从不发 profile，
            // 2560×1440 桌面会先被缩到 1920 再编码。默认请求原始分辨率。
            videoProfileReady = true
            sendVideoProfile()
        case "control":
            handleControl(object["event"] as? [String: Any])
        case "error":
            state = .failed((object["message"] as? String) ?? L10n.t("The remote desktop returned an error"))
            os_log("RDP 错误：%{public}@", log: Self.log, type: .error,
                   (object["message"] as? String) ?? "unknown")
        default:
            break
        }
    }

    private func sendVideoProfile() {
        let width = min(max(resolutionPreference, 0), 7680)
        let quality = min(max(hostQuality, 1), 100)
        let fps = min(max(hostFps, 1), 60)
        sendControl([
            "type": "set_video_profile",
            "max_width": width,
            "quality": quality,
            "fps": fps,
        ])
    }

    private func handleControl(_ event: [String: Any]?) {
        guard let event, let type = event["type"] as? String else { return }
        switch type {
        case "clipboard_text":
            let text = (event["text"] as? String) ?? ""
            remoteClipboard = text
            // 只可能是我们主动 clipboard_get 的应答，直接落到系统剪贴板。
            if !text.isEmpty {
                UIPasteboard.general.string = text
                clipboardNotice = L10n.t("Fetched remote clipboard ({count} characters, copied)", ["count": text.count])
            } else {
                clipboardNotice = L10n.t("Remote clipboard is empty")
            }
            os_log("收到远端剪贴板：%{public}@ 字符", log: Self.log, type: .info,
                   String(text.count))
        case "clipboard_files_changed":
            let count = (event["count"] as? NSNumber)?.intValue ?? 0
            clipboardNotice = L10n.t("The remote side copied {count} files (receive them on the desktop)", ["count": count])
            os_log("远端文件剪贴板变化：%{public}@ 项", log: Self.log, type: .info,
                   String(count))
        case "error":
            clipboardNotice = (event["message"] as? String) ?? L10n.t("Operation failed")
        default:
            break
        }
    }

    private func handleBinary(_ data: Data) {
        // 音频包 RDA1（20 字节头 + 裸 PCM s16le），与 RFV1 视频包并列。
        if data.count >= 20, data[0] == 0x52, data[1] == 0x44, data[2] == 0x41, data[3] == 0x31 {
            audio.handle(data)
            return
        }
        guard data.count >= 24 else { return }
        let bytes = [UInt8](data.prefix(24))
        guard bytes[0] == 0x52, bytes[1] == 0x46, bytes[2] == 0x56, bytes[3] == 0x31 else {
            return // "RFV1"
        }
        framesReceived += 1
        let codec = bytes[5]
        let sequence = u32(bytes, 8)
        let width = u32(bytes, 12)
        let height = u32(bytes, 16)
        let length = Int(u32(bytes, 20))
        guard data.count >= 24 + length else { return }
        if width > 0, height > 0 {
            let size = CGSize(width: CGFloat(width), height: CGFloat(height))
            if remoteSize != size { remoteSize = size }
        }
        let payload = data.subdata(in: 24..<(24 + length))

        // H.264：VideoToolbox 硬解（AVSampleBufferDisplayLayer）。
        if codec == 4 {
            if currentCodec != 4 {
                currentCodec = 4
                frame = nil            // 清掉 JPEG 画面
                loggedFirstFrame = false
                h264.reset()
                os_log("切换到 H.264（codec=4）", log: Self.log, type: .info)
            }
            if h264.submit(payload, width: Int(width), height: Int(height), sequence: sequence) {
                framesDrawn += 1
            }
            return
        }

        guard codec == 0 else {
            os_log("不支持的视频编码 codec=%{public}@", log: Self.log, type: .error, String(codec))
            return
        }
        if currentCodec == 4 {
            // 从 H.264 回落（对方编码器不可用）：清掉视频层，切回 JPEG。
            video.clear()
            h264.reset()
        }
        currentCodec = 0
        if !loggedFirstFrame {
            loggedFirstFrame = true
            os_log("RDP 首帧 codec=%{public}@ size=%{public}@x%{public}@ bytes=%{public}@", log: Self.log, type: .info,
                   String(codec), String(width), String(height), String(length))
        }
        // 解码放到后台，避免主线程掉帧；解码忙时直接丢帧（只画最新）。
        if decoding { return }
        decoding = true
        DispatchQueue.global(qos: .userInteractive).async {
            let image = UIImage(data: payload)
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.decoding = false
                if let image {
                    self.frame = image
                    self.framesDrawn += 1
                    self.updateHud()
                }
            }
        }
    }

    private var decoding = false

    private func u32(_ bytes: [UInt8], _ offset: Int) -> UInt32 {
        UInt32(bytes[offset]) | (UInt32(bytes[offset + 1]) << 8)
            | (UInt32(bytes[offset + 2]) << 16) | (UInt32(bytes[offset + 3]) << 24)
    }

    // MARK: - 发送控制事件

    func sendRaw(_ message: [String: Any]) {
        guard let socket,
              let data = try? JSONSerialization.data(withJSONObject: message),
              let text = String(data: data, encoding: .utf8) else {
            Self.diag("sendRaw dropped: socket/encode unavailable")
            return
        }
        let kind = (message["type"] as? String) ?? "?"
        if kind == "control",
           let event = message["event"] as? [String: Any],
           let eventType = event["type"] as? String,
           eventType == "text" || eventType == "key" {
            Self.diag("send \(eventType) \(text.prefix(160))")
        }
        socket.send(.string(text)) { error in
            if let error {
                Self.diag("send error kind=\(kind): \(error.localizedDescription)")
            }
        }
    }

    private func sendControl(_ event: [String: Any]) {
        sendRaw(["type": "control", "event": event])
    }

    func move(x: Double, y: Double) {
        sendControl(["type": "mouse_move", "x": x, "y": y])
    }

    func button(_ name: String, down: Bool) {
        sendControl(["type": "mouse_button", "button": name, "down": down])
    }

    func wheel(dx: Double, dy: Double) {
        sendControl(["type": "mouse_wheel", "dx": dx, "dy": dy])
    }

    func key(_ key: String, code: String, down: Bool) {
        sendControl(["type": "key", "key": key, "code": code, "down": down])
    }

    func tapKey(_ name: String, code: String) {
        key(name, code: code, down: true)
        key(name, code: code, down: false)
    }

    func text(_ text: String) {
        sendControl(["type": "text", "text": text])
    }

    func releaseAll() {
        sendControl(["type": "release_all"])
    }

    // MARK: - 剪贴板

    /// 主动拉取远端剪贴板文本（协议没有自动文本同步）。
    func requestClipboard() {
        clipboardNotice = nil
        sendControl(["type": "clipboard_get"])
    }

    /// 把本机文本推到远端剪贴板。
    func sendClipboard(_ text: String) {
        guard !text.isEmpty else {
            clipboardNotice = L10n.t("Local clipboard is empty")
            return
        }
        sendControl(["type": "clipboard_set", "text": text])
        clipboardNotice = L10n.t("Clipboard sent ({count} characters)", ["count": text.count])
    }

    /// 文件通道（直连 file_addr，密码与 rdp_connect 相同）。
    func makeFileChannel() -> FileChannel? {
        guard let address = fileAddress, let password = filePassword else { return nil }
        return FileChannel(address: address, password: password)
    }

    // MARK: - 连接记录（服务端 rdp_recent）

    struct RdpRecent: Identifiable, Equatable {
        let serviceId: String
        /// 用户起的名称（默认 Rdp1、Rdp2…，可随时修改）。
        let name: String
        let password: String
        let peerId: String
        let lastSeen: Int
        var id: String { serviceId }
        var displayName: String { name.isEmpty ? L10n.t("Unnamed") : name }
    }

    /// 生成默认名称：`Rdp1`、`Rdp2`… 取第一个未占用的序号。
    private func nextDefaultName(_ names: [String], prefix: String) -> String {
        let used = Set(names.filter { !$0.isEmpty })
        var index = 1
        while used.contains("\(prefix)\(index)") { index += 1 }
        return "\(prefix)\(index)"
    }

    func loadRecent() {
        Task {
            guard let payload = try? await IpcClient.shared.call(["cmd": "rdp_recent"], timeout: 10),
                  let dict = payload as? [String: Any] else { return }
            let items = dict["items"] as? [[String: Any]] ?? []
            recent = items.compactMap { item in
                guard let id = item["service_id"] as? String else { return nil }
                return RdpRecent(
                    serviceId: id,
                    name: (item["name"] as? String) ?? "",
                    password: (item["password"] as? String) ?? "",
                    peerId: (item["peer_id"] as? String) ?? "",
                    lastSeen: (item["last_seen"] as? NSNumber)?.intValue ?? 0
                )
            }
            if !connectNameTouched {
                if let match = recent.first(where: { $0.serviceId == serviceId }),
                   !match.name.isEmpty {
                    connectName = match.name
                } else {
                    connectName = nextDefaultName(recent.map(\.name), prefix: "Rdp")
                }
            }
        }
    }

    func connectRecent(_ item: RdpRecent) {
        serviceId = item.serviceId
        password = item.password
        connectName = item.name
        connectNameTouched = true
        connect()
    }

    /// ID 输入变化时刷新默认名称（用户手动改过名称后不再覆盖）。
    func refreshDefaultName(for id: String) {
        guard !connectNameTouched else { return }
        if let match = recent.first(where: { $0.serviceId == id }), !match.name.isEmpty {
            connectName = match.name
        } else {
            connectName = nextDefaultName(recent.map(\.name), prefix: "Rdp")
        }
    }

    /// 重命名一条最近连接记录。
    func renameRecent(_ item: RdpRecent, to newName: String) {
        let value = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            state = .failed(L10n.t("Name cannot be empty"))
            return
        }
        Task {
            do {
                _ = try await IpcClient.shared.call(
                    ["cmd": "rename_rdp_recent", "service_id": item.serviceId, "name": value],
                    timeout: 15
                )
                loadRecent()
            } catch {
                state = .failed(error.localizedDescription)
            }
        }
    }
}
