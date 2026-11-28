//  TunnelController.swift
import Foundation
import NetworkExtension
import os.log

@MainActor
final class TunnelController: ObservableObject {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "tunnel")
    private var pushedVirtualIP: String?
    /// 给 UI 显示的状态文案。
    @Published private(set) var statusText = L10n.t("Not connected")
    @Published private(set) var busy = false
    @Published var errorText: String?

    private var manager: NETunnelProviderManager?
    private var observer: NSObjectProtocol?

    /// app 内嵌的 NE 扩展 bundle id（Xcode 工程里 TaroMeshNEIOS 的
    static let providerBundleIdentifier = "com.taromesh.client.ne"

    init() {
        refresh()
        // 调试：启动后把 NE 日志尾部复制到 Documents，便于 devicectl 取回。
        if ProcessInfo.processInfo.environment["TAROMESH_DUMP_NE_LOG"] == "1" {
            DispatchQueue.main.asyncAfter(deadline: .now() + 6) { [weak self] in
                self?.dumpNeLogTail()
            }
        }
        // 后台服务是组网与远程桌面的基础：默认随 App 启动自动连接。
        let forced = ProcessInfo.processInfo.environment["TAROMESH_AUTO_CONNECT"] == "1"
        if forced || AppSettings.shared.autoConnect {
            os_log("后台服务将在启动后自动连接", log: Self.log, type: .info)
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
                self?.connect()
            }
        }
    }

    deinit {
        if let observer {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    var isConnected: Bool {
        guard let status = manager?.connection.status else { return false }
        return status == .connected || status == .connecting || status == .reasserting
    }

    // MARK: - 状态

    func refresh() {
        NETunnelProviderManager.loadAllFromPreferences { [weak self] managers, error in
            Task { @MainActor in
                guard let self else { return }
                if let error {
                    self.errorText = error.localizedDescription
                    return
                }
                if let manager = managers?.first {
                    self.attach(manager)
                } else {
                    self.statusText = L10n.t("VPN configuration not created yet")
                }
            }
        }
    }

    private func attach(_ manager: NETunnelProviderManager) {
        self.manager = manager
        if let observer {
            NotificationCenter.default.removeObserver(observer)
        }
        observer = NotificationCenter.default.addObserver(
            forName: .NEVPNStatusDidChange,
            object: manager.connection,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                let status = manager.connection.status
                self.statusText = Self.describe(status)
                os_log("VPN 状态变化：%{public}@", log: Self.log, type: .info,
                       String(describing: status.rawValue))
                if status == .connected {
                    self.pushVirtualIPIfNeeded(manager)
                } else {
                    // 隧道重建后 utun 会回到占位地址 100.64.0.2，必须允许
                    self.pushedVirtualIP = nil
                }
            }
        }
        statusText = Self.describe(manager.connection.status)
        // App 重新打开时隧道可能已经连着（GUI 退出/重进），这时没有状态
        if manager.connection.status == .connected {
            pushVirtualIPIfNeeded(manager)
        }
    }

    private static func describe(_ status: NEVPNStatus) -> String {
        switch status {
        case .invalid: return L10n.t("Not configured")
        case .disconnected: return L10n.t("Not connected")
        case .connecting: return L10n.t("Connecting…")
        case .connected: return L10n.t("Connected")
        case .reasserting: return L10n.t("Reconnecting…")
        case .disconnecting: return L10n.t("Disconnecting…")
        @unknown default: return L10n.t("Unknown status")
        }
    }

    // MARK: - 连接控制

    func connect() {
        guard !busy else { return }
        // 幂等：隧道已经连上时再 saveToPreferences + startVPNTunnel 会让
        if let status = manager?.connection.status,
           status == .connected || status == .connecting || status == .reasserting {
            os_log("组网已在运行（status=%{public}@），跳过重复连接",
                   log: Self.log, type: .info, String(status.rawValue))
            return
        }
        busy = true
        errorText = nil
        os_log("开始连接组网", log: Self.log, type: .info)
        Task { @MainActor in
            defer { busy = false }
            do {
                let manager = try await ensureManager()
                // refresh() 可能还没跑完（manager 为 nil）：从系统加载后
                if manager.connection.status == .connected
                    || manager.connection.status == .connecting
                    || manager.connection.status == .reasserting {
                    attach(manager)
                    os_log("加载后发现组网已连接（status=%{public}@），跳过启动",
                           log: Self.log, type: .info,
                           String(manager.connection.status.rawValue))
                    return
                }
                await prepareConfig()
                try await save(manager)
                // 与 macOS 的 NEHelper 一致：保存后必须重新加载配置，
                try await reload(manager)
                attach(manager)
                try manager.connection.startVPNTunnel()
                os_log("startVPNTunnel 已请求（status=%{public}@）",
                       log: Self.log, type: .info,
                       String(manager.connection.status.rawValue))
            } catch {
                errorText = error.localizedDescription
                os_log("连接组网失败：%{public}@", log: Self.log, type: .error,
                       error.localizedDescription)
            }
        }
    }

    func disconnect() {
        guard let manager else { return }
        pushedVirtualIP = nil
        manager.connection.stopVPNTunnel()
    }

    /// 改完配置（例如切换账号写入 user_token）后重启后台服务。
    func restart() {
        guard let manager else {
            connect()
            return
        }
        pushedVirtualIP = nil
        manager.connection.stopVPNTunnel()
        Task { @MainActor in
            for _ in 0..<30 {
                if manager.connection.status == .disconnected { break }
                try? await Task.sleep(nanoseconds: 300_000_000)
            }
            self.connect()
        }
    }

    // MARK: - 配置

    private func ensureManager() async throws -> NETunnelProviderManager {
        if let manager, manager.protocolConfiguration != nil {
            return manager
        }
        let managers = try await withCheckedThrowingContinuation {
            (continuation: CheckedContinuation<[NETunnelProviderManager], Error>) in
            NETunnelProviderManager.loadAllFromPreferences { managers, error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume(returning: managers ?? [])
                }
            }
        }
        if let existing = managers.first {
            return existing
        }
        let manager = NETunnelProviderManager()
        let proto = NETunnelProviderProtocol()
        proto.providerBundleIdentifier = Self.providerBundleIdentifier
        proto.serverAddress = "TaroMesh"
        proto.providerConfiguration = [:]
        manager.protocolConfiguration = proto
        manager.localizedDescription = "TaroMesh"
        manager.isEnabled = true
        return manager
    }

    /// 首次启动的配置复制放到后台，避免主线程文件 I/O（Xcode 会报 Hang Risk）。
    private func prepareConfig() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
            DispatchQueue.global(qos: .utility).async {
                ConfigBootstrap.prepare()
                continuation.resume()
            }
        }
    }

    /// 把服务端分配的真实虚拟 IP 下发给 NE（utun 的占位地址 100.64.0.2
    private func pushVirtualIPIfNeeded(_ manager: NETunnelProviderManager) {
        guard let session = manager.connection as? NETunnelProviderSession else {
            os_log("connection 不是 NETunnelProviderSession，无法下发虚拟 IP",
                   log: Self.log, type: .error)
            return
        }
        Task { [weak self] in
            guard let self else { return }
            for attempt in 0..<20 {
                do {
                    let payload = try await IpcClient.shared.call(["cmd": "status"], timeout: 8)
                    if let dict = payload as? [String: Any],
                       let wireguard = dict["wireguard"] as? [String: Any],
                       let vip = wireguard["virtual_ip"] as? String,
                       !vip.isEmpty {
                        if vip != self.pushedVirtualIP {
                            self.pushedVirtualIP = vip
                            let message = try JSONSerialization.data(withJSONObject: ["virtual_ip": vip])
                            do {
                                try session.sendProviderMessage(message) { response in
                                    os_log("已下发虚拟 IP：%{public}@（应答 %{public}@）",
                                           log: Self.log, type: .info, vip,
                                           String(data: response ?? Data(), encoding: .utf8) ?? "")
                                }
                            } catch {
                                os_log("下发虚拟 IP 失败：%{public}@", log: Self.log, type: .error,
                                       error.localizedDescription)
                            }
                        }
                        return
                    }
                } catch {
                    os_log("读取虚拟 IP 失败（第 %{public}@ 次）：%{public}@",
                           log: Self.log, type: .info, String(attempt + 1), error.localizedDescription)
                }
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
            os_log("未能从守护进程读取虚拟 IP", log: Self.log, type: .error)
            self.dumpNeLogTail()
        }
    }

    /// 把 NE 的 Rust 日志尾部打到统一日志，并复制到 App 的 Documents
    private func dumpNeLogTail() {
        guard let dataDir = TaroMeshAppGroup.dataDir else {
            os_log("App Group 不可用，无法读取 NE 日志", log: Self.log, type: .error)
            return
        }
        let logURL = dataDir.appendingPathComponent("taromesh-ne.log")
        guard let handle = try? FileHandle(forReadingFrom: logURL) else {
            os_log("NE 日志不存在：%{public}@", log: Self.log, type: .error, logURL.path)
            return
        }
        defer { try? handle.close() }
        let size = (try? handle.seekToEnd()) ?? 0
        let window: UInt64 = 256 * 1024
        try? handle.seek(toOffset: size > window ? size - window : 0)
        let data = (try? handle.readToEnd()) ?? Data()
        let text = String(decoding: data, as: UTF8.self)
        let tail = text.split(separator: "\n", omittingEmptySubsequences: false)
            .suffix(200)
            .joined(separator: "\n")
        os_log("NE 日志（%{public}@ 字节）尾部：\n%{public}@",
               log: Self.log, type: .error, String(size), tail)
        if let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first {
            try? data.write(to: docs.appendingPathComponent("taromesh-ne-tail.log"))
        }
    }

    private func reload(_ manager: NETunnelProviderManager) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            manager.loadFromPreferences { error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume()
                }
            }
        }
    }

    private func save(_ manager: NETunnelProviderManager) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            manager.saveToPreferences { error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume()
                }
            }
        }
    }
}
