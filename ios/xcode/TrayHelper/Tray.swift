//  Tray.swift
import AppKit
import Darwin

private let appBundleId = "com.taromesh.client"
private let neBundleId = "com.taromesh.client.ne"
private let appGroupId = "group.com.taromesh"

/// 托盘是独立编译的单文件可执行程序（见 scripts/package.macos-dev.sh），
private enum TrayL10n {
    static let isZh: Bool = {
        let preferred = Locale.preferredLanguages.first ?? Locale.current.identifier
        return preferred.lowercased().hasPrefix("zh")
    }()

    static func t(_ en: String) -> String {
        guard isZh else { return en }
        switch en {
        case "Open": return "打开"
        case "Quit": return "退出"
        default: return en
        }
    }
}

private func log(_ message: String) {
    // 托盘通常由 GUI spawn，stderr 不可见；用 os_log 便于 `log show` 排查。
    NSLog("[taromesh-tray] %@", message)
}

/// 从可执行文件位置向上找宿主 `TaroMesh.app`。
private func appBundleURL() -> URL {
    var url = URL(fileURLWithPath: CommandLine.arguments.first ?? "")
        .resolvingSymlinksInPath()
        .deletingLastPathComponent()
    let fm = FileManager.default
    for _ in 0..<8 {
        if url.pathExtension == "app",
           fm.isExecutableFile(atPath: url.appendingPathComponent("Contents/MacOS/client-gui").path) {
            return url
        }
        let parent = url.deletingLastPathComponent()
        if parent.path == url.path || parent.path == "/" { break }
        url = parent
    }
    // 兜底：TaroMeshTray.app → LoginItems → Library → Contents → TaroMesh.app
    let exe = URL(fileURLWithPath: CommandLine.arguments.first ?? "").resolvingSymlinksInPath()
    return exe.deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent()
}

/// 单实例锁目录（用户目录，不需要受限 entitlements）。
private func lockDir() -> URL {
    let home = FileManager.default.homeDirectoryForCurrentUser
    return home.appendingPathComponent("Library/Application Support/TaroMesh")
}

/// GUI 可执行文件：隧道管理必须由它来做——托盘只有普通签名，
private func guiBinary() -> String {
    appBundleURL().appendingPathComponent("Contents/MacOS/client-gui").path
}

/// 键鼠注入助手的 socket：放在 App Group 容器里（appex 沙箱可访问，
private func inputHelperSocket() -> URL {
    let home = FileManager.default.homeDirectoryForCurrentUser
    return home.appendingPathComponent("Library/Group Containers/\(appGroupId)/data/input.sock")
}

/// 键鼠注入助手可执行文件：优先用 GUI 首次运行复制到运行目录的副本，
private func inputHelperBinary() -> String {
    let home = FileManager.default.homeDirectoryForCurrentUser
    let runtime = home
        .appendingPathComponent("Library/Application Support/TaroMesh/service/taromesh-input").path
    if FileManager.default.isExecutableFile(atPath: runtime) {
        return runtime
    }
    return appBundleURL()
        .appendingPathComponent("Contents/Resources/taromesh/service/taromesh-input").path
}

/// 同步执行 GUI 的 CLI 模式（`--ne-stop` / `--uninstall`）。
private func runGui(_ arguments: [String], timeout: TimeInterval = 25) {
    let path = guiBinary()
    guard FileManager.default.isExecutableFile(atPath: path) else {
        log("找不到 client-gui，跳过 \(arguments)")
        return
    }
    let process = Process()
    process.executableURL = URL(fileURLWithPath: path)
    process.arguments = arguments
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    do {
        try process.run()
    } catch {
        log("执行 client-gui \(arguments) 失败：\(error.localizedDescription)")
        return
    }
    let deadline = Date().addingTimeInterval(timeout)
    while process.isRunning && Date() < deadline {
        Thread.sleep(forTimeInterval: 0.1)
    }
    if process.isRunning {
        log("client-gui \(arguments) 超时，强制结束")
        process.terminate()
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var statusItem: NSStatusItem?
    private var lockFD: Int32 = -1
    private var watchdog: Timer?
    private var quitting = false
    private var inputHelper: Process?

    func applicationDidFinishLaunching(_ notification: Notification) {
        // 单实例：拿不到锁就退出（GUI 每次启动都会尝试拉起托盘）。
        guard acquireLock() else {
            log("已有托盘实例在运行，退出")
            NSApp.terminate(nil)
            return
        }
        NSApp.setActivationPolicy(.accessory)
        installStatusItem()
        ensureInputHelper()
        watchdog = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            self?.checkBundlePresent()
            self?.ensureInputHelper()
        }
        log("托盘已启动")
    }

    // MARK: - 键鼠注入助手

    /// appex（Network Extension）拿不到“辅助功能”授权，键鼠注入必须由
    private func ensureInputHelper() {
        if quitting { return }
        if let helper = inputHelper, helper.isRunning { return }
        let socket = inputHelperSocket()
        // 已有实例（例如托盘崩溃后被其它路径拉起）就复用，避免重复 bind。
        if socketIsLive(socket.path) { return }
        // 确认没有监听者后清掉陈旧 socket 文件。
        try? FileManager.default.removeItem(at: socket)
        try? FileManager.default.createDirectory(
            at: socket.deletingLastPathComponent(),
            withIntermediateDirectories: true,
            attributes: nil
        )
        let path = inputHelperBinary()
        guard FileManager.default.isExecutableFile(atPath: path) else { return }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["--socket", socket.path]
        process.standardOutput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        do {
            try process.run()
            inputHelper = process
            log("已启动键鼠注入助手 pid=\(process.processIdentifier)")
        } catch {
            log("启动键鼠注入助手失败：\(error.localizedDescription)")
        }
    }

    /// 探测 Unix socket 上是否有监听者（connect 成功后立即关闭）。
    private func socketIsLive(_ path: String) -> Bool {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { close(fd) }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        let capacity = MemoryLayout.size(ofValue: addr.sun_path) - 1
        guard bytes.count <= capacity else { return false }
        withUnsafeMutablePointer(to: &addr.sun_path) { pointer in
            pointer.withMemoryRebound(to: CChar.self, capacity: capacity + 1) { destination in
                for (index, byte) in bytes.enumerated() {
                    destination[index] = CChar(bitPattern: byte)
                }
                destination[bytes.count] = 0
            }
        }
        let length = socklen_t(MemoryLayout<sockaddr_un>.size)
        let result = withUnsafePointer(to: &addr) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                connect(fd, $0, length)
            }
        }
        return result == 0
    }

    private func stopInputHelper() {
        guard let helper = inputHelper else { return }
        inputHelper = nil
        if helper.isRunning {
            helper.terminate()
            let deadline = Date().addingTimeInterval(2)
            while helper.isRunning && Date() < deadline {
                Thread.sleep(forTimeInterval: 0.05)
            }
        }
    }

    // MARK: - 单实例

    private func acquireLock() -> Bool {
        let dir = lockDir()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let path = dir.appendingPathComponent("tray.lock").path
        let fd = open(path, O_CREAT | O_RDWR, 0o600)
        guard fd >= 0 else { return true } // 拿不到锁文件时宁可多开，也不要没图标
        if flock(fd, LOCK_EX | LOCK_NB) != 0 {
            close(fd)
            return false
        }
        lockFD = fd
        return true
    }

    // MARK: - 菜单栏图标

    private func installStatusItem() {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        if let button = item.button {
            button.image = trayImage()
            button.image?.isTemplate = true
            button.toolTip = "TaroMesh"
        }
        let menu = NSMenu()
        let open = NSMenuItem(title: TrayL10n.t("Open"), action: #selector(openGui), keyEquivalent: "")
        open.target = self
        menu.addItem(open)
        menu.addItem(.separator())
        let quit = NSMenuItem(title: TrayL10n.t("Quit"), action: #selector(quitEverything), keyEquivalent: "")
        quit.target = self
        menu.addItem(quit)
        item.menu = menu
        statusItem = item
    }

    private func trayImage() -> NSImage? {
        let bundle = appBundleURL()
        let candidates = [
            bundle.appendingPathComponent("Contents/Resources/taromesh/tray-template.png"),
            bundle.appendingPathComponent("Contents/Resources/tray-template.png"),
        ]
        for path in candidates {
            if let image = NSImage(contentsOf: path) {
                image.size = NSSize(width: 18, height: 18)
                return image
            }
        }
        return NSImage(systemSymbolName: "network", accessibilityDescription: "TaroMesh")
    }

    // MARK: - 菜单动作

    /// 打开 GUI：没运行就启动；已运行则让 LaunchServices 送 reopen 事件
    @objc private func openGui() {
        let bundle = appBundleURL()
        guard FileManager.default.fileExists(atPath: bundle.path) else {
            log("App 包不存在，无法打开 GUI")
            return
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        NSWorkspace.shared.openApplication(at: bundle, configuration: configuration) { _, error in
            if let error = error {
                log("打开 GUI 失败：\(error.localizedDescription)")
            }
        }
    }

    /// 退出：停隧道（保留 VPN 配置）→ 关 GUI → 移除菜单栏图标。
    @objc private func quitEverything() {
        guard !quitting else { return }
        quitting = true
        watchdog?.invalidate()
        log("退出：停止隧道并关闭 GUI")
        DispatchQueue.global().async {
            runGui(["--ne-stop"])
            self.stopInputHelper()
            DispatchQueue.main.async {
                self.terminateGui()
                DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) {
                    NSApp.terminate(nil)
                }
            }
        }
    }

    private func terminateGui() {
        for app in NSRunningApplication.runningApplications(withBundleIdentifier: appBundleId) {
            if app.processIdentifier == getpid() { continue }
            let exe = app.executableURL?.lastPathComponent ?? ""
            // 只关 GUI（以及 GUI 的 CLI 子进程），别误杀别的。
            if exe == "client-gui" {
                app.terminate()
            }
        }
    }

    // MARK: - 卸载清理

    /// App 被删除（拖废纸篓）：停隧道、删 VPN 配置和用户数据，然后退出。
    private func checkBundlePresent() {
        if quitting { return }
        guard !FileManager.default.fileExists(atPath: appBundleURL().path) else { return }
        quitting = true
        watchdog?.invalidate()
        log("App 包已被删除，清理用户数据")
        DispatchQueue.global().async {
            // 能执行 GUI 时先删 VPN 配置；包已删除时只能清本地数据
            self.stopInputHelper()
            runGui(["--uninstall"], timeout: 30)
            self.cleanupLocalState()
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
    }

    private func cleanupLocalState() {
        let home = FileManager.default.homeDirectoryForCurrentUser
        let paths = [
            home.appendingPathComponent("Library/Group Containers/\(appGroupId)").path,
            home.appendingPathComponent("Library/Application Support/TaroMesh").path,
            home.appendingPathComponent("Library/Caches/\(appBundleId)").path,
            home.appendingPathComponent("Library/WebKit/\(appBundleId)").path,
            home.appendingPathComponent("Library/HTTPStorages/\(appBundleId)").path,
            home.appendingPathComponent("Library/Saved Application State/\(appBundleId).savedState").path,
        ]
        for path in paths {
            try? FileManager.default.removeItem(atPath: path)
        }
        let defaults = Process()
        defaults.executableURL = URL(fileURLWithPath: "/usr/bin/defaults")
        defaults.arguments = ["delete", appBundleId]
        try? defaults.run()
        defaults.waitUntilExit()
    }

}

let delegate = AppDelegate()
let app = NSApplication.shared
app.delegate = delegate
app.run()
