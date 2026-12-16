//  RemoteDesktopView.swift
import SwiftUI
import UIKit
import AVFoundation
import CoreMedia

struct RemoteDesktopView: View {
    @EnvironmentObject private var rdp: RdpSession
    @State private var buttonName = "left"
    @State private var modifiers: Set<String> = []
    @State private var keyboardVisible = false
    @State private var showClipboard = false
    @State private var showFiles = false
    @State private var recentFilter = ""
    @State private var renameTarget: RdpSession.RdpRecent?
    @State private var renameText = ""

    /// 最近连接过滤：名称 / 服务 ID / Peer ID 模糊匹配。
    private var filteredRecent: [RdpSession.RdpRecent] {
        let query = recentFilter.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !query.isEmpty else { return rdp.recent }
        return rdp.recent.filter {
            $0.name.lowercased().contains(query)
                || $0.serviceId.lowercased().contains(query)
                || $0.peerId.lowercased().contains(query)
        }
    }

    var body: some View {
        Group {
            switch rdp.state {
            case .connected:
                screen
            default:
                form
            }
        }
        .navigationTitle(L10n.t("Remote Desktop"))
        .navigationBarTitleDisplayMode(.inline)
        .sheet(isPresented: $showClipboard) { ClipboardSheet(rdp: rdp) }
        .sheet(isPresented: $showFiles) { FileBrowserView(session: rdp) }
        .onDisappear { rdp.disconnect() }
    }

    // MARK: - 连接表单

    private var form: some View {
        Form {
            Section(header: Text(L10n.t("Peer ID and password"))) {
                TextField(L10n.t("Name (required)"), text: Binding(
                    get: { rdp.connectName },
                    set: { rdp.connectName = $0; rdp.connectNameTouched = true }
                ))
                TextField(L10n.t("9-digit remote desktop ID"), text: $rdp.serviceId)
                    .keyboardType(.numberPad)
                    .textContentType(.none)
                    .onChange(of: rdp.serviceId) { value in
                        rdp.refreshDefaultName(for: value)
                    }
                SecureField(L10n.t("Remote desktop password"), text: $rdp.password)
            }
            Section {
                Picker(L10n.t("Codec"), selection: $rdp.codecPreference) {
                    Text(L10n.t("Auto")).tag("auto")
                    Text(L10n.t("Clarity first (JPEG)")).tag("jpeg")
                    Text(L10n.t("Smoothness first (H.264)")).tag("h264")
                }
                .pickerStyle(.segmented)
            } header: {
                Text(L10n.t("Video codec"))
            } footer: {
                Text(L10n.t("Clarity first: JPEG is recommended on LANs (RGB 92, sharpest text). Smoothness first: H.264 is hardware-decoded by the iPad and saves bandwidth, but the host bitrate is fixed at 2500kbps and fast dragging appears blurry."))
            }
            if !rdp.recent.isEmpty {
                Section(header: Text(L10n.t("Recent connections (tap to connect)"))) {
                    TextField(L10n.t("Filter: name / service ID / peer ID"), text: $recentFilter)
                    if let target = renameTarget {
                        HStack {
                            TextField(L10n.t("Name (required)"), text: $renameText)
                            Button(L10n.t("Save")) {
                                rdp.renameRecent(target, to: renameText)
                                renameTarget = nil
                            }
                            .disabled(renameText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                            Button(L10n.t("Cancel")) { renameTarget = nil }
                        }
                    }
                    if filteredRecent.isEmpty {
                        Text(L10n.t("No records matching “{query}”.", ["query": recentFilter]))
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    ForEach(filteredRecent) { item in
                        HStack(spacing: 8) {
                            Button {
                                rdp.connectRecent(item)
                            } label: {
                                HStack {
                                    Image(systemName: "clock.arrow.circlepath")
                                        .foregroundStyle(.secondary)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(item.displayName).font(.body)
                                        Text(NineDigitID.display(item.serviceId))
                                            .font(.caption.monospacedDigit())
                                            .foregroundStyle(.secondary)
                                        if !item.peerId.isEmpty {
                                            Text(item.peerId)
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    Spacer()
                                    Image(systemName: "arrow.right.circle")
                                        .foregroundStyle(.secondary)
                                }
                            }
                            .disabled(rdp.state == .connecting)
                            Button {
                                renameTarget = item
                                renameText = item.name.isEmpty ? item.serviceId : item.name
                            } label: {
                                Image(systemName: "pencil")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }
                }
            }
            if case .failed(let message) = rdp.state {
                Section {
                    Text(message).foregroundStyle(.red)
                }
            }
            Section {
                Button {
                    rdp.connect()
                } label: {
                    HStack {
                        Spacer()
                        if rdp.state == .connecting {
                            ProgressView().padding(.trailing, 6)
                            Text(L10n.t("Connecting…"))
                        } else {
                            Text(L10n.t("Connect"))
                        }
                        Spacer()
                    }
                }
                .disabled(
                    rdp.state == .connecting
                        || rdp.connectName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            } footer: {
                Text(L10n.t("Connect the VPN on the Mesh tab first; the peer must have remote desktop enabled and stay online."))
            }
            Section {
                Button(L10n.t("Download client")) {
                    _ = UpdateManager.openDownloadPage()
                }
            }
        }
        .overlay {
            if rdp.state == .connecting {
                ProgressView(L10n.t("Starting remote desktop (up to 35 seconds)…"))
                    .padding(20)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            }
        }
        .onAppear { rdp.loadRecent() }
    }

    // MARK: - 画面

    private var screen: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Text(rdp.hud.isEmpty ? L10n.t("Connected") : rdp.hud)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    rdp.audioEnabled.toggle()
                } label: {
                    Image(systemName: rdp.audioEnabled ? "speaker.wave.2.fill" : "speaker.slash.fill")
                }
                .disabled(!rdp.audioAvailable)
                .accessibilityLabel(Text(L10n.t(rdp.audioEnabled ? "Turn sound off" : "Turn sound on")))

                Button {
                    showClipboard = true
                } label: {
                    Image(systemName: "doc.on.clipboard")
                }
                .accessibilityLabel(Text(L10n.t("Clipboard")))

                Button {
                    showFiles = true
                } label: {
                    Image(systemName: "folder")
                }
                .accessibilityLabel(Text(L10n.t("File transfer")))

                Button(L10n.t("Disconnect")) { rdp.disconnect() }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
            .padding(.horizontal)
            .padding(.vertical, 6)

            RemoteCanvas(image: rdp.frame, size: rdp.remoteSize, video: rdp.video,
                         button: buttonName) { phase in
                handle(phase)
            }
            .background(Color.black)

            inputBar
        }
    }

    private func handle(_ phase: RemoteCanvasView.Phase) {
        switch phase {
        case .move(let point):
            rdp.move(x: Double(point.x), y: Double(point.y))
        case .down(let point):
            rdp.move(x: Double(point.x), y: Double(point.y))
            rdp.button(buttonName, down: true)
        case .up:
            rdp.button(buttonName, down: false)
        case .wheel(let dx, let dy):
            rdp.wheel(dx: dx, dy: dy)
        }
    }

    // MARK: - 底部输入条

    private var inputBar: some View {
        VStack(spacing: 6) {
            HStack(spacing: 8) {
                Picker(L10n.t("Mouse button"), selection: $buttonName) {
                    Text(L10n.t("Left")).tag("left")
                    Text(L10n.t("Right")).tag("right")
                }
                .pickerStyle(.segmented)
                .frame(width: 140)

                Button(L10n.t(keyboardVisible ? "Hide keyboard" : "Keyboard")) {
                    keyboardVisible.toggle()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .frame(maxWidth: .infinity, alignment: .trailing)
            }
            .padding(.horizontal)

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    keyButton("Esc", key: "Escape", code: "Escape")
                    keyButton("Tab", key: "Tab", code: "Tab")
                    keyButton("⏎", key: "Enter", code: "Enter")
                    keyButton("⌫", key: "Backspace", code: "Backspace")
                    keyButton("←", key: "ArrowLeft", code: "ArrowLeft")
                    keyButton("↑", key: "ArrowUp", code: "ArrowUp")
                    keyButton("↓", key: "ArrowDown", code: "ArrowDown")
                    keyButton("→", key: "ArrowRight", code: "ArrowRight")
                    modifierButton("Ctrl", key: "Control", code: "ControlLeft")
                    modifierButton("Alt", key: "Alt", code: "AltLeft")
                    modifierButton("Shift", key: "Shift", code: "ShiftLeft")
                    modifierButton("Cmd", key: "Meta", code: "MetaLeft")
                }
                .padding(.horizontal)
            }
            .frame(height: 34)

            // 1pt 的隐藏输入框：挂系统键盘，逐字发送 text 事件。
            KeyInputRepresentable(focused: $keyboardVisible) { text in
                rdp.text(text)
            } onDelete: {
                rdp.tapKey("Backspace", code: "Backspace")
            }
            .frame(height: keyboardVisible ? 34 : 1)
            .opacity(keyboardVisible ? 1 : 0.02)
        }
        .padding(.vertical, 6)
        .background(.regularMaterial)
    }

    private func keyButton(_ title: String, key: String, code: String) -> some View {
        Button(title) { rdp.tapKey(key, code: code) }
            .buttonStyle(.bordered)
            .controlSize(.small)
    }

    private func modifierButton(_ title: String, key: String, code: String) -> some View {
        let active = modifiers.contains(code)
        return Button(title) {
            if active {
                modifiers.remove(code)
                rdp.key(key, code: code, down: false)
            } else {
                modifiers.insert(code)
                rdp.key(key, code: code, down: true)
            }
        }
        .buttonStyle(.borderedProminent)
        .tint(active ? .accentColor : .gray.opacity(0.35))
        .controlSize(.small)
    }
}

// MARK: - 画布（触屏 → 鼠标/滚轮）

final class RemoteCanvasView: UIView {
    enum Phase {
        case down(CGPoint)   // 归一化坐标 0..1
        case move(CGPoint)
        case up
        case wheel(dx: Double, dy: Double)
    }

    var onPhase: ((Phase) -> Void)?
    var button = "left"

    private let imageLayer = CALayer()
    /// H.264 硬件解码输出（VideoToolbox）直接上屏，不经过 UIImage。
    let videoLayer = AVSampleBufferDisplayLayer()
    private var video: VideoOutput?
    private var timebase: CMTimebase?
    private var imageRect: CGRect = .zero
    /// 远端画面尺寸（RFV1 头），JPEG 帧尚未到达时也用于触摸坐标换算。
    var imageSize: CGSize = .zero {
        didSet { if oldValue != imageSize { setNeedsLayout() } }
    }
    private var panLast: CGPoint?
    private var dragging = false

    var image: UIImage? {
        didSet {
            imageLayer.contents = image?.cgImage
            setNeedsLayout()
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
        backgroundColor = .black

        videoLayer.videoGravity = .resizeAspect
        videoLayer.backgroundColor = UIColor.black.cgColor
        var tb: CMTimebase?
        CMTimebaseCreateWithSourceClock(
            allocator: kCFAllocatorDefault,
            sourceClock: CMClockGetHostTimeClock(),
            timebaseOut: &tb
        )
        if let tb {
            CMTimebaseSetTime(tb, time: CMClockGetTime(CMClockGetHostTimeClock()))
            CMTimebaseSetRate(tb, rate: 1)
            videoLayer.controlTimebase = tb
            timebase = tb
        }

        // 顺序很重要：AVSampleBufferDisplayLayer 不透明（黑底），必须在
        layer.addSublayer(videoLayer)
        layer.addSublayer(imageLayer)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    /// 绑定/解绑 H.264 输出（SwiftUI 生命周期里调用）。
    func bind(video next: VideoOutput?) {
        if video === next { return }
        video?.attach(nil)
        video = next
        next?.attach(videoLayer)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        videoLayer.frame = bounds
        imageLayer.contentsScale = UIScreen.main.scale
        imageLayer.magnificationFilter = .linear
        let size = image?.size ?? imageSize
        guard size.width > 0, size.height > 0 else {
            imageLayer.frame = .zero
            imageRect = .zero
            return
        }
        let scale = min(bounds.width / size.width, bounds.height / size.height)
        let width = size.width * scale
        let height = size.height * scale
        imageRect = CGRect(
            x: (bounds.width - width) / 2,
            y: (bounds.height - height) / 2,
            width: width,
            height: height
        )
        imageLayer.frame = imageRect
    }

    private func normalized(_ point: CGPoint) -> CGPoint? {
        guard imageRect.width > 0, imageRect.height > 0, imageRect.contains(point) else {
            return nil
        }
        return CGPoint(
            x: (point.x - imageRect.minX) / imageRect.width,
            y: (point.y - imageRect.minY) / imageRect.height
        )
    }

    private func centroid(_ event: UIEvent?) -> CGPoint? {
        guard let touches = event?.allTouches, !touches.isEmpty else { return nil }
        var sum = CGPoint.zero
        for touch in touches {
            sum.x += touch.location(in: self).x
            sum.y += touch.location(in: self).y
        }
        return CGPoint(x: sum.x / CGFloat(touches.count), y: sum.y / CGFloat(touches.count))
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        if (event?.allTouches?.count ?? touches.count) >= 2 {
            // 第二根手指落下：结束单指拖拽（避免左键卡住），转为滚轮手势。
            if dragging {
                dragging = false
                onPhase?(.up)
            }
            panLast = centroid(event)
            return
        }
        guard let touch = touches.first, let point = normalized(touch.location(in: self)) else {
            return
        }
        dragging = true
        onPhase?(.move(point))
        onPhase?(.down(point))
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if (event?.allTouches?.count ?? touches.count) >= 2 {
            guard let last = panLast, let now = centroid(event) else { return }
            panLast = now
            let dx = now.x - last.x
            let dy = now.y - last.y
            if abs(dx) > 0.01 || abs(dy) > 0.01 {
                // 手指上滑 = 内容上滚（远程滚轮向下）。
                onPhase?(.wheel(dx: Double(-dx) * 3, dy: Double(-dy) * 3))
            }
            return
        }
        guard dragging, let touch = touches.first,
              let point = normalized(touch.location(in: self)) else { return }
        onPhase?(.move(point))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        panLast = nil
        guard dragging else { return }
        // 事件里仍包含刚结束的手指；只剩它自己时才算真正抬起。
        let active = event?.allTouches?.filter {
            $0.phase == .began || $0.phase == .moved || $0.phase == .stationary
        }.count ?? 0
        if active == 0 {
            dragging = false
            onPhase?(.up)
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        panLast = nil
        if dragging {
            dragging = false
            onPhase?(.up)
        }
    }
}

struct RemoteCanvas: UIViewRepresentable {
    var image: UIImage?
    var size: CGSize
    var video: VideoOutput?
    var button: String
    var onPhase: (RemoteCanvasView.Phase) -> Void

    func makeUIView(context: Context) -> RemoteCanvasView {
        let view = RemoteCanvasView()
        view.onPhase = onPhase
        view.imageSize = size
        view.bind(video: video)
        return view
    }

    func updateUIView(_ view: RemoteCanvasView, context: Context) {
        view.button = button
        view.onPhase = onPhase
        view.imageSize = size
        view.bind(video: video)
        if let current = view.image, let next = image, current === next {
            return
        }
        view.image = image
    }

    static func dismantleUIView(_ view: RemoteCanvasView, coordinator: ()) {
        view.bind(video: nil)
    }
}

// MARK: - 剪贴板

/// 文本剪贴板：iOS 没有自动同步，按协议显式 get/set。
struct ClipboardSheet: View {
    @ObservedObject var rdp: RdpSession
    @Environment(\.dismiss) private var dismiss
    @State private var localText = ""

    var body: some View {
        NavigationView {
            Form {
                Section(header: Text(L10n.t("Local → Remote"))) {
                    TextEditor(text: $localText)
                        .frame(minHeight: 90)
                    Button(L10n.t("Send entered text")) { rdp.sendClipboard(localText) }
                        .disabled(localText.isEmpty)
                    Button(L10n.t("Read local clipboard and send")) {
                        let text = UIPasteboard.general.string ?? ""
                        localText = text
                        rdp.sendClipboard(text)
                    }
                }
                Section(header: Text(L10n.t("Remote → Local"))) {
                    Text(rdp.remoteClipboard.isEmpty ? L10n.t("Not fetched yet") : rdp.remoteClipboard)
                        .font(.footnote)
                        .textSelection(.enabled)
                    Button(L10n.t("Fetch remote clipboard")) { rdp.requestClipboard() }
                    Button(L10n.t("Copy to local clipboard")) {
                        UIPasteboard.general.string = rdp.remoteClipboard
                    }
                    .disabled(rdp.remoteClipboard.isEmpty)
                }
                if let notice = rdp.clipboardNotice {
                    Section {
                        Text(notice).font(.footnote).foregroundStyle(.secondary)
                    }
                }
            }
            .navigationTitle(L10n.t("Clipboard"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button(L10n.t("Done")) { dismiss() }
                }
            }
        }
        .navigationViewStyle(.stack)
    }
}

// MARK: - 系统键盘输入（逐字发送 text 事件）

final class KeyInputField: UITextField {
    var onInsert: ((String) -> Void)?
    var onDelete: (() -> Void)?

    override func insertText(_ text: String) {
        onInsert?(text)
    }

    override func deleteBackward() {
        onDelete?()
    }

    override func caretRect(for position: UITextPosition) -> CGRect { .zero }

    override func selectionRects(for range: UITextRange) -> [UITextSelectionRect] { [] }
}

struct KeyInputRepresentable: UIViewRepresentable {
    @Binding var focused: Bool
    var onInsert: (String) -> Void
    var onDelete: () -> Void

    func makeUIView(context: Context) -> KeyInputField {
        let field = KeyInputField()
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.spellCheckingType = .no
        field.smartQuotesType = .no
        field.smartDashesType = .no
        field.backgroundColor = .secondarySystemBackground
        field.placeholder = L10n.t("Type here to send text directly to the peer")
        field.textAlignment = .center
        return field
    }

    func updateUIView(_ field: KeyInputField, context: Context) {
        field.onInsert = onInsert
        field.onDelete = onDelete
        if focused, !field.isFirstResponder {
            field.becomeFirstResponder()
        } else if !focused, field.isFirstResponder {
            field.resignFirstResponder()
        }
    }
}
