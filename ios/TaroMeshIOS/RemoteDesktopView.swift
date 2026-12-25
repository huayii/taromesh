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
    @State private var fullscreen = false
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
        form
            .navigationTitle(L10n.t("Remote Desktop"))
            .navigationBarTitleDisplayMode(.inline)
            .onDisappear { rdp.disconnect() }
            .fullScreenCover(isPresented: Binding(
                get: { rdp.state == .connected },
                set: { presented in
                    if !presented && rdp.state == .connected { rdp.disconnect() }
                }
            )) {
                screen
                    .sheet(isPresented: $showClipboard) { ClipboardSheet(rdp: rdp) }
                    .sheet(isPresented: $showFiles) { FileBrowserView(session: rdp) }
            }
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
            Section {
                Picker(L10n.t("Encoding resolution"), selection: $rdp.resolutionPreference) {
                    Text(L10n.t("Original resolution")).tag(0)
                    Text("2560×1440").tag(2560)
                    Text("1920×1080").tag(1920)
                    Text("1600×900").tag(1600)
                    Text("1280×720").tag(1280)
                    Text("1024×768").tag(1024)
                    Text("800×600").tag(800)
                }
            } footer: {
                Text(L10n.t("Original resolution sends the host's native pixels; lower widths trade sharpness for less bandwidth."))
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
        ZStack(alignment: .top) {
            VStack(spacing: 0) {
                if !fullscreen { topBar }
                RemoteCanvas(image: rdp.frame, size: rdp.remoteSize, video: rdp.video,
                             button: buttonName) { phase in
                    handle(phase)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Color.black)
                if !fullscreen || keyboardVisible { inputBar }
            }
            if fullscreen {
                GeometryReader { proxy in
                    HStack(spacing: 8) {
                        Spacer()
                        Button {
                            keyboardVisible.toggle()
                        } label: {
                            Image(systemName: keyboardVisible ? "keyboard.chevron.compact.down" : "keyboard")
                        }
                        .accessibilityLabel(Text(L10n.t(keyboardVisible ? "Hide keyboard" : "Keyboard")))
                        Button {
                            rotateOrientation()
                        } label: {
                            Image(systemName: "rotate.right")
                        }
                        .accessibilityLabel(Text(L10n.t("Rotate")))
                        Button {
                            fullscreen = false
                        } label: {
                            Label(L10n.t("Exit fullscreen"),
                                  systemImage: "arrow.down.right.and.arrow.up.left")
                        }
                    }
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(.top, proxy.safeAreaInsets.top + 8)
                    .padding(.trailing, proxy.safeAreaInsets.trailing + 12)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }
        .background(Color.black)
        .ignoresSafeArea(fullscreen ? .all : [])
        .statusBar(hidden: fullscreen)
        .onAppear { fullscreen = false }
        .onDisappear {
            fullscreen = false
            keyboardVisible = false
            rdp.releaseAll()
            restoreAutoOrientation()
        }
    }

    private var topBar: some View {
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

            Button {
                rotateOrientation()
            } label: {
                Image(systemName: "rotate.right")
            }
            .accessibilityLabel(Text(L10n.t("Rotate")))

            Button {
                fullscreen = true
            } label: {
                Image(systemName: "arrow.up.left.and.arrow.down.right")
            }
            .accessibilityLabel(Text(L10n.t("Fullscreen")))

            Button(L10n.t("Disconnect")) { rdp.disconnect() }
                .buttonStyle(.bordered)
                .controlSize(.small)
        }
        .padding(.horizontal)
        .padding(.vertical, 6)
    }

    // MARK: - 横竖屏切换

    private func activeWindowScene() -> UIWindowScene? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    }

    private func rotateOrientation() {
        guard let scene = activeWindowScene() else { return }
        let isLandscape = scene.interfaceOrientation.isLandscape
        let target: UIInterfaceOrientationMask = isLandscape ? .portrait : .landscape
        if #available(iOS 16.0, *) {
            scene.requestGeometryUpdate(.iOS(interfaceOrientations: target)) { _ in }
            scene.windows.first(where: { $0.isKeyWindow })?
                .rootViewController?.setNeedsUpdateOfSupportedInterfaceOrientations()
        } else {
            let orientation: UIInterfaceOrientation = isLandscape ? .portrait : .landscapeRight
            UIDevice.current.setValue(orientation.rawValue, forKey: "orientation")
            UIViewController.attemptRotationToDeviceOrientation()
        }
    }

    private func restoreAutoOrientation() {
        guard let scene = activeWindowScene() else { return }
        if #available(iOS 16.0, *) {
            scene.requestGeometryUpdate(.iOS(interfaceOrientations: .allButUpsideDown)) { _ in }
            scene.windows.first(where: { $0.isKeyWindow })?
                .rootViewController?.setNeedsUpdateOfSupportedInterfaceOrientations()
        } else {
            UIDevice.current.setValue(UIDeviceOrientation.unknown.rawValue, forKey: "orientation")
            UIViewController.attemptRotationToDeviceOrientation()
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
            } onReturn: {
                rdp.tapKey("Enter", code: "Enter")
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

final class RemoteCanvasView: UIView, UIGestureRecognizerDelegate {
    enum Phase {
        case down(CGPoint)   // 归一化坐标 0..1
        case move(CGPoint)
        case up
        case wheel(dx: Double, dy: Double)
    }

    var onPhase: ((Phase) -> Void)?
    var button = "left"

    /// 画面容器：JPEG 与 H.264 共用同一层，缩放/平移整层生效。
    private let contentLayer = CALayer()
    private let imageLayer = CALayer()
    /// H.264 硬件解码输出（VideoToolbox）直接上屏，不经过 UIImage。
    let videoLayer = AVSampleBufferDisplayLayer()
    private var video: VideoOutput?
    private var timebase: CMTimebase?
    /// 适应窗口时的画面矩形（未缩放/未平移）。
    private var baseRect: CGRect = .zero
    /// 远端画面尺寸（RFV1 头），JPEG 帧尚未到达时也用于触摸坐标换算。
    var imageSize: CGSize = .zero {
        didSet {
            if oldValue != imageSize {
                resetZoom()
                setNeedsLayout()
            }
        }
    }
    private var zoom: CGFloat = 1
    private var pan: CGPoint = .zero
    private var lastLayoutSize: CGSize = .zero
    private var dragging = false
    private var singleMoved = false
    private var singleStart: CGPoint = .zero
    private var singleLast: CGPoint = .zero
    private var pinchActive = false
    private var pinchStartZoom: CGFloat = 1
    private var pinchAnchor: CGPoint = .zero
    private weak var pinchRecognizer: UIPinchGestureRecognizer?
    private weak var twoFingerPan: UIPanGestureRecognizer?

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
        clipsToBounds = true

        contentLayer.anchorPoint = .zero
        contentLayer.masksToBounds = true
        videoLayer.videoGravity = .resizeAspect
        videoLayer.backgroundColor = UIColor.black.cgColor
        imageLayer.contentsGravity = .resizeAspect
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

        // 顺序很重要：AVSampleBufferDisplayLayer 不透明（黑底），必须先于 JPEG 层。
        layer.addSublayer(contentLayer)
        contentLayer.addSublayer(videoLayer)
        contentLayer.addSublayer(imageLayer)

        // 双指缩放（看图式）；双指平行拖动在未放大时仍是滚轮。
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(handlePinch(_:)))
        pinch.delegate = self
        pinch.cancelsTouchesInView = false
        addGestureRecognizer(pinch)
        pinchRecognizer = pinch

        let panGesture = UIPanGestureRecognizer(target: self, action: #selector(handleTwoFingerPan(_:)))
        panGesture.minimumNumberOfTouches = 2
        panGesture.maximumNumberOfTouches = 2
        panGesture.delegate = self
        panGesture.cancelsTouchesInView = false
        addGestureRecognizer(panGesture)
        twoFingerPan = panGesture
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool {
        true
    }

    /// 绑定/解绑 H.264 输出（SwiftUI 生命周期里调用）。
    func bind(video next: VideoOutput?) {
        if video === next { return }
        video?.attach(nil)
        video = next
        next?.attach(videoLayer)
    }

    private func resetZoom() {
        zoom = 1
        pan = .zero
        pinchActive = false
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // 横竖屏切换 / 窗口尺寸变化后回到适应窗口，避免旧平移把画面留在屏外。
        if bounds.size != lastLayoutSize {
            lastLayoutSize = bounds.size
            resetZoom()
        }
        let size = image?.size ?? imageSize
        guard size.width > 0, size.height > 0, bounds.width > 0, bounds.height > 0 else {
            baseRect = .zero
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            contentLayer.isHidden = true
            CATransaction.commit()
            return
        }
        contentLayer.isHidden = false
        let scale = min(bounds.width / size.width, bounds.height / size.height)
        let width = size.width * scale
        let height = size.height * scale
        baseRect = CGRect(
            x: (bounds.width - width) / 2,
            y: (bounds.height - height) / 2,
            width: width,
            height: height
        )
        pan = clampPan(pan, zoom: zoom)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        contentLayer.bounds = CGRect(origin: .zero, size: baseRect.size)
        contentLayer.position = CGPoint(x: baseRect.minX + pan.x, y: baseRect.minY + pan.y)
        contentLayer.transform = CATransform3DMakeScale(zoom, zoom, 1)
        videoLayer.frame = contentLayer.bounds
        imageLayer.frame = contentLayer.bounds
        imageLayer.contentsScale = UIScreen.main.scale
        imageLayer.magnificationFilter = .linear
        CATransaction.commit()
    }

    private func applyTransform() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        contentLayer.position = CGPoint(x: baseRect.minX + pan.x, y: baseRect.minY + pan.y)
        contentLayer.transform = CATransform3DMakeScale(zoom, zoom, 1)
        CATransaction.commit()
    }

    private func displayRect() -> CGRect {
        CGRect(
            x: baseRect.minX + pan.x,
            y: baseRect.minY + pan.y,
            width: baseRect.width * zoom,
            height: baseRect.height * zoom
        )
    }

    private func normalized(_ point: CGPoint) -> CGPoint? {
        let rect = displayRect()
        guard rect.width > 0, rect.height > 0, rect.contains(point) else { return nil }
        return CGPoint(
            x: min(max((point.x - rect.minX) / rect.width, 0), 1),
            y: min(max((point.y - rect.minY) / rect.height, 0), 1)
        )
    }

    private func clampPan(_ value: CGPoint, zoom: CGFloat) -> CGPoint {
        guard zoom > 1.0001, baseRect.width > 0, baseRect.height > 0 else { return .zero }
        func axis(_ v: CGFloat, start: CGFloat, size: CGFloat, viewport: CGFloat) -> CGFloat {
            let scaled = size * zoom
            if scaled <= viewport + 0.5 { return 0 }
            return min(max(v, viewport - start - scaled), -start)
        }
        return CGPoint(
            x: axis(value.x, start: baseRect.minX, size: baseRect.width, viewport: bounds.width),
            y: axis(value.y, start: baseRect.minY, size: baseRect.height, viewport: bounds.height)
        )
    }

    @objc private func handlePinch(_ recognizer: UIPinchGestureRecognizer) {
        guard baseRect.width > 0, baseRect.height > 0 else { return }
        switch recognizer.state {
        case .began:
            pinchActive = true
            pinchStartZoom = zoom
            let center = recognizer.location(in: self)
            pinchAnchor = CGPoint(
                x: (center.x - baseRect.minX - pan.x) / max(zoom, 0.0001),
                y: (center.y - baseRect.minY - pan.y) / max(zoom, 0.0001)
            )
        case .changed:
            let center = recognizer.location(in: self)
            let nextZoom = min(max(pinchStartZoom * recognizer.scale, 1), 4)
            zoom = nextZoom
            if nextZoom <= 1.0001 {
                pan = .zero
            } else {
                let raw = CGPoint(
                    x: center.x - baseRect.minX - pinchAnchor.x * nextZoom,
                    y: center.y - baseRect.minY - pinchAnchor.y * nextZoom
                )
                pan = clampPan(raw, zoom: nextZoom)
            }
            applyTransform()
        default:
            if recognizer.state == .ended || recognizer.state == .cancelled || recognizer.state == .failed {
                pinchActive = false
            }
        }
    }

    @objc private func handleTwoFingerPan(_ recognizer: UIPanGestureRecognizer) {
        if pinchActive || pinchRecognizer?.state == .began || pinchRecognizer?.state == .changed {
            recognizer.setTranslation(.zero, in: self)
            return
        }
        let delta = recognizer.translation(in: self)
        switch recognizer.state {
        case .changed:
            recognizer.setTranslation(.zero, in: self)
            if zoom > 1.0001 {
                pan = clampPan(CGPoint(x: pan.x + delta.x, y: pan.y + delta.y), zoom: zoom)
                applyTransform()
            } else if abs(delta.x) > 0.01 || abs(delta.y) > 0.01 {
                // 未放大时两指拖动保持滚轮：手指上滑 = 内容上滚（远程滚轮向下）。
                onPhase?(.wheel(dx: Double(-delta.x) * 3, dy: Double(-delta.y) * 3))
            }
        default:
            break
        }
    }

    private func activeTouchCount(_ event: UIEvent?) -> Int {
        event?.allTouches?.filter {
            $0.phase == .began || $0.phase == .moved || $0.phase == .stationary
        }.count ?? 0
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        if (event?.allTouches?.count ?? touches.count) >= 2 {
            // 第二根手指落下：结束单指拖拽（避免左键卡住），改走缩放手势。
            if dragging {
                dragging = false
                singleMoved = false
                if zoom <= 1.0001 { onPhase?(.up) }
            }
            return
        }
        guard let touch = touches.first else { return }
        let point = touch.location(in: self)
        dragging = true
        singleMoved = false
        singleStart = point
        singleLast = point
        if zoom > 1.0001 {
            // 放大后单指拖动画面；轻点仍按落点发送左键点击。
            return
        }
        guard let norm = normalized(point) else {
            dragging = false
            return
        }
        onPhase?(.move(norm))
        onPhase?(.down(norm))
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if activeTouchCount(event) >= 2 { return }
        guard dragging, let touch = touches.first else { return }
        let point = touch.location(in: self)
        if zoom > 1.0001 {
            let delta = CGPoint(x: point.x - singleLast.x, y: point.y - singleLast.y)
            singleLast = point
            if hypot(point.x - singleStart.x, point.y - singleStart.y) > 6 {
                singleMoved = true
            }
            if hypot(delta.x, delta.y) > 0.2 {
                pan = clampPan(CGPoint(x: pan.x + delta.x, y: pan.y + delta.y), zoom: zoom)
                applyTransform()
            }
            return
        }
        singleLast = point
        guard let norm = normalized(point) else { return }
        onPhase?(.move(norm))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        let active = activeTouchCount(event)
        guard dragging else { return }
        if zoom > 1.0001 {
            guard active == 0 else { return }
            dragging = false
            if !singleMoved, let touch = touches.first, let norm = normalized(touch.location(in: self)) {
                onPhase?(.move(norm))
                onPhase?(.down(norm))
                onPhase?(.up)
            }
            return
        }
        if active == 0 {
            dragging = false
            onPhase?(.up)
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard dragging else { return }
        dragging = false
        singleMoved = false
        if zoom <= 1.0001 { onPhase?(.up) }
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

// MARK: - 系统键盘输入（捕获已提交文本，支持中文输入法组合态）

/// 不能只重写 insertText：软键盘/中文输入法（marked text）下部分输入不会经过它，
/// 组合期间还会把拼音字母误发到远端。改为让系统输入法在隐藏输入框里正常组合，
/// 只在组合结束、文本已提交后通过 editingChanged 取出内容清空并发送；
/// 空框的退格单独用 deleteBackward 捕获，Return 用 delegate 捕获。
final class KeyInputField: UITextField, UITextFieldDelegate {
    var onInsert: ((String) -> Void)?
    var onDelete: (() -> Void)?
    var onReturn: (() -> Void)?
    private var focusLogged: Bool?

    override init(frame: CGRect) {
        super.init(frame: frame)
        configureCapture()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        configureCapture()
    }

    private func configureCapture() {
        delegate = self
        addTarget(self, action: #selector(handleEditingChanged), for: .editingChanged)
    }

    @objc private func handleEditingChanged() {
        if markedTextRange != nil {
            RdpSession.diag("editingChanged: marked text active, wait for commit")
            return
        }
        let committed = text ?? ""
        guard !committed.isEmpty else { return }
        text = ""
        RdpSession.diag("editingChanged: commit chars=\(committed.count)")
        onInsert?(committed)
    }

    override func deleteBackward() {
        if markedTextRange == nil, (text ?? "").isEmpty {
            RdpSession.diag("deleteBackward: empty field")
            onDelete?()
            return
        }
        super.deleteBackward()
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        RdpSession.diag("textFieldShouldReturn")
        onReturn?()
        return false
    }

    override func caretRect(for position: UITextPosition) -> CGRect { .zero }

    override func selectionRects(for range: UITextRange) -> [UITextSelectionRect] { [] }

    func logFocusIfChanged(_ focused: Bool) {
        if focusLogged != focused {
            focusLogged = focused
            RdpSession.diag("updateUIView focused=\(focused) isFirstResponder=\(isFirstResponder) window=\(window != nil)")
        }
    }
}

struct KeyInputRepresentable: UIViewRepresentable {
    @Binding var focused: Bool
    var onInsert: (String) -> Void
    var onDelete: () -> Void
    var onReturn: () -> Void

    func makeUIView(context: Context) -> KeyInputField {
        let field = KeyInputField()
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.spellCheckingType = .no
        field.smartQuotesType = .no
        field.smartDashesType = .no
        field.keyboardType = .default
        field.backgroundColor = .secondarySystemBackground
        field.placeholder = L10n.t("Type here to send text directly to the peer")
        field.textAlignment = .center
        field.returnKeyType = .send
        field.enablesReturnKeyAutomatically = false
        return field
    }

    func updateUIView(_ field: KeyInputField, context: Context) {
        field.onInsert = onInsert
        field.onDelete = onDelete
        field.onReturn = onReturn
        if focused, !field.isFirstResponder {
            let became = field.becomeFirstResponder()
            RdpSession.diag("becomeFirstResponder -> \(became)")
        } else if !focused, field.isFirstResponder {
            field.resignFirstResponder()
            RdpSession.diag("resignFirstResponder")
        }
        field.logFocusIfChanged(focused)
    }
}
