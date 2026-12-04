import AppKit
import NetworkExtension
import SystemExtensions
import os.log
import Darwin

final class AppDelegate: NSObject, NSApplicationDelegate, OSSystemExtensionRequestDelegate {
    private var window: NSWindow!
    private let status = NSTextField(labelWithString: "未激活")
    private let paths = NSTextField(labelWithString: "")

    func applicationDidFinishLaunching(_ notification: Notification) {
        let activate = NSButton(title: "安装并启用 System Extension", target: self, action: #selector(activateExtension))
        let deactivate = NSButton(title: "停用并卸载", target: self, action: #selector(deactivateExtension))
        let startTunnel = NSButton(title: "启动隧道", target: self, action: #selector(startTunnelAction))
        let stopTunnel = NSButton(title: "停止隧道", target: self, action: #selector(stopTunnelAction))
        let query = NSButton(title: "查询 NE 状态（IPC）", target: self, action: #selector(queryStatus))
        let stack = NSStackView(views: [status, paths, activate, deactivate, startTunnel, stopTunnel, query])
        stack.orientation = .vertical
        stack.spacing = 10
        status.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
        paths.font = .monospacedSystemFont(ofSize: 11, weight: .regular)
        paths.lineBreakMode = .byTruncatingMiddle
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 620, height: 240),
                          styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.title = "TaroMesh NE 注册"
        window.contentView = stack
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        refreshPaths()
        // 开发/自动化联调：带 TAROMESH_AUTO_ACTIVATE=1 启动时直接提交激活，
        if ProcessInfo.processInfo.environment["TAROMESH_AUTO_ACTIVATE"] == "1" {
            activateExtension()
        }
    }

    private func refreshPaths() {
        TaroMeshAppGroup.prepare()
        let container = TaroMeshAppGroup.container()?.path ?? "App Group 不可用"
        let config = TaroMeshAppGroup.configURL.map { url -> String in
            FileManager.default.fileExists(atPath: url.path) ? url.path : url.path + "（不存在）"
        } ?? "-"
        let socket = TaroMeshAppGroup.socketPath ?? "-"
        paths.stringValue = "容器: \(container)\nconfig: \(config)\nsocket: \(socket)"
    }

    @objc private func activateExtension() {
        let request = OSSystemExtensionRequest.activationRequest(
            forExtensionWithIdentifier: "com.taromesh.client.ne", queue: .main)
        request.delegate = self
        OSSystemExtensionManager.shared.submitRequest(request)
        status.stringValue = "已提交激活请求：请在系统设置 → 隐私与安全性 中允许"
    }

    @objc private func deactivateExtension() {
        let request = OSSystemExtensionRequest.deactivationRequest(
            forExtensionWithIdentifier: "com.taromesh.client.ne", queue: .main)
        request.delegate = self
        OSSystemExtensionManager.shared.submitRequest(request)
        status.stringValue = "已提交停用请求"
    }

    @objc private func startTunnelAction() {
        TunnelController.shared.start { [weak self] text in
            DispatchQueue.main.async { self?.status.stringValue = text }
        }
    }

    @objc private func stopTunnelAction() {
        TunnelController.shared.stop { [weak self] text in
            DispatchQueue.main.async { self?.status.stringValue = text }
        }
    }

    @objc private func queryStatus() {
        guard let socket = TaroMeshAppGroup.socketPath else {
            status.stringValue = "App Group 不可用，无法定位 IPC socket"
            return
        }
        status.stringValue = "查询中…"
        IpcProbe.status(socketPath: socket) { [weak self] text in
            DispatchQueue.main.async { self?.status.stringValue = text }
        }
    }

    func request(_ request: OSSystemExtensionRequest, didFinishWithResult result: OSSystemExtensionRequest.Result) {
        os_log("system extension request finished: %d", result.rawValue)
        status.stringValue = "完成（result=\(result.rawValue)）"
    }

    func request(_ request: OSSystemExtensionRequest, didFailWithError error: Error) {
        let nsError = error as NSError
        os_log("system extension request failed: %{public}@ domain=%{public}@ code=%ld",
               error.localizedDescription, nsError.domain, nsError.code)
        status.stringValue = "失败：\(error.localizedDescription)（\(nsError.domain) \(nsError.code)）"
    }

    func requestNeedsUserApproval(_ request: OSSystemExtensionRequest) {
        status.stringValue = "等待用户在 系统设置 → 隐私与安全性 中允许"
    }

    func request(_ request: OSSystemExtensionRequest, actionForReplacingExtension existing: OSSystemExtensionProperties, withExtension ext: OSSystemExtensionProperties) -> OSSystemExtensionRequest.ReplacementAction {
        .replace
    }
}

/// 最小 IPC 客户端：4 字节大端长度前缀 + JSON（与 crates/ipc 的 IpcCodec 一致）。
enum IpcProbe {
    static func status(socketPath: String, completion: @escaping (String) -> Void) {
        DispatchQueue.global().async {
            guard let fd = connectUnix(path: socketPath) else {
                completion("无法连接 IPC（NE 是否已启动？socket=\(socketPath)）")
                return
            }
            defer { close(fd) }
            let hello = "{\"kind\":\"request\",\"id\":1,\"cmd\":{\"cmd\":\"hello\",\"version\":1}}"
            guard send(fd: fd, json: hello), recv(fd: fd) != nil else {
                completion("IPC 握手失败")
                return
            }
            let status = "{\"kind\":\"request\",\"id\":2,\"cmd\":{\"cmd\":\"status\"}}"
            guard send(fd: fd, json: status), let response = recv(fd: fd),
                  let text = String(data: response, encoding: .utf8) else {
                completion("status 请求失败")
                return
            }
            completion(text)
        }
    }

    private static func connectUnix(path: String) -> Int32? {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { return nil }
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        path.utf8CString.withUnsafeBufferPointer { src in
            withUnsafeMutableBytes(of: &addr.sun_path) { dst in
                let count = min(src.count, dst.count)
                dst.copyBytes(from: UnsafeRawBufferPointer(start: src.baseAddress, count: count))
            }
        }
        let result = withUnsafePointer(to: &addr) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        if result != 0 { close(fd); return nil }
        return fd
    }

    private static func send(fd: Int32, json: String) -> Bool {
        var frame = Data()
        var length = UInt32(json.utf8.count).bigEndian
        withUnsafeBytes(of: &length) { frame.append(contentsOf: $0) }
        frame.append(contentsOf: json.utf8)
        return frame.withUnsafeBytes { buffer -> Bool in
            var sent = 0
            while sent < buffer.count {
                let written = write(fd, buffer.baseAddress!.advanced(by: sent), buffer.count - sent)
                if written <= 0 { return false }
                sent += written
            }
            return true
        }
    }

    private static func recv(fd: Int32, timeout: TimeInterval = 3) -> Data? {
        var tv = timeval(tv_sec: Int(timeout), tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
        func readN(_ n: Int) -> Data? {
            var data = Data(count: n)
            let ok = data.withUnsafeMutableBytes { buffer -> Bool in
                var got = 0
                while got < n {
                    let count = read(fd, buffer.baseAddress!.advanced(by: got), n - got)
                    if count <= 0 { return false }
                    got += count
                }
                return true
            }
            return ok ? data : nil
        }
        guard let head = readN(4) else { return nil }
        let length = head.withUnsafeBytes { $0.load(as: UInt32.self) }.bigEndian
        guard length > 0, length <= 8 * 1024 * 1024 else { return nil }
        return readN(Int(length))
    }
}

/// 用 NETunnelProviderManager 启动/停止已注册的 NE Provider。
final class TunnelController {
    static let shared = TunnelController()
    private let bundleId = "com.taromesh.client.ne"

    private func manager(_ completion: @escaping (NETunnelProviderManager?, Error?) -> Void) {
        NETunnelProviderManager.loadAllFromPreferences { managers, error in
            if let error = error { completion(nil, error); return }
            let existing = managers?.first { manager in
                (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == self.bundleId
            }
            completion(existing ?? NETunnelProviderManager(), nil)
        }
    }

    func start(_ completion: @escaping (String) -> Void) {
        manager { manager, error in
            if let error = error { completion("加载 NE 管理器失败：\(error.localizedDescription)"); return }
            guard let manager = manager else { completion("无法创建 NE 管理器"); return }
            let proto = NETunnelProviderProtocol()
            proto.providerBundleIdentifier = self.bundleId
            proto.serverAddress = "TaroMesh"
            proto.providerConfiguration = ["config": TaroMeshAppGroup.configURL?.path ?? ""]
            manager.protocolConfiguration = proto
            manager.localizedDescription = "TaroMesh"
            manager.isEnabled = true
            manager.saveToPreferences { saveError in
                if let saveError = saveError { completion("保存 NE 配置失败：\(saveError.localizedDescription)"); return }
                manager.loadFromPreferences { loadError in
                    if let loadError = loadError { completion("加载 NE 配置失败：\(loadError.localizedDescription)"); return }
                    do {
                        try manager.connection.startVPNTunnel()
                        completion("已请求启动隧道")
                    } catch {
                        completion("启动隧道失败：\(error.localizedDescription)")
                    }
                }
            }
        }
    }

    func stop(_ completion: @escaping (String) -> Void) {
        manager { manager, error in
            if let error = error { completion("加载 NE 管理器失败：\(error.localizedDescription)"); return }
            manager?.connection.stopVPNTunnel()
            completion("已请求停止隧道")
        }
    }
}

let app = NSApplication.shared
let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
