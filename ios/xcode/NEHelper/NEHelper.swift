//  NEHelper.swift

import Foundation
import NetworkExtension
import SystemExtensions
import os.log

private let helperLog = OSLog(subsystem: "com.taromesh.client", category: "nehelper")

private func log(_ message: String, type: OSLogType = .default) {
    os_log("%{public}@", log: helperLog, type: type, message)
}

private func string(from pointer: UnsafePointer<CChar>?) -> String? {
    guard let pointer = pointer else { return nil }
    let value = String(cString: pointer).trimmingCharacters(in: .whitespacesAndNewlines)
    return value.isEmpty ? nil : value
}

private func error(_ code: String, _ message: String) -> NSError {
    NSError(domain: "com.taromesh.nehelper", code: 1,
            userInfo: [NSLocalizedDescriptionKey: message, "code": code])
}

// MARK: - System Extension 激活

/// OSSystemExtensionRequest 的 delegate 必须被强引用到请求结束。
private var activeExtensionDelegate: ExtensionRequestDelegate?

private final class ExtensionRequestDelegate: NSObject, OSSystemExtensionRequestDelegate {
    private let semaphore: DispatchSemaphore
    private(set) var resultCode: Int32 = -3
    private(set) var approvalNeeded = false

    init(semaphore: DispatchSemaphore) {
        self.semaphore = semaphore
    }

    func request(_ request: OSSystemExtensionRequest,
                 didFinishWithResult result: OSSystemExtensionRequest.Result) {
        switch result {
        case .completed:
            resultCode = 0
            log("system extension request completed")
        case .willCompleteAfterReboot:
            // 重启后才会生效：对本地调试来说按“已提交”处理，界面会提示重启。
            resultCode = 2
            log("system extension request will complete after reboot", type: .error)
        @unknown default:
            resultCode = -3
            log("system extension request unknown result \(result.rawValue)", type: .error)
        }
        semaphore.signal()
    }

    func request(_ request: OSSystemExtensionRequest, didFailWithError error: Error) {
        resultCode = -1
        log("system extension request failed: \(error.localizedDescription)", type: .error)
        semaphore.signal()
    }

    func requestNeedsUserApproval(_ request: OSSystemExtensionRequest) {
        approvalNeeded = true
        log("system extension request needs user approval", type: .error)
        // 不 signal：等待用户在系统设置里点“允许”后 didFinish 再返回。
    }

    func request(_ request: OSSystemExtensionRequest,
                 actionForReplacingExtension existing: OSSystemExtensionProperties,
                 withExtension ext: OSSystemExtensionProperties) -> OSSystemExtensionRequest.ReplacementAction {
        .replace
    }
}

/// 提交激活请求并等待（超时返回 1 = 等待用户批准）。
@_cdecl("taromesh_ne_helper_ensure")
public func taromesh_ne_helper_ensure(_ bundleIdPointer: UnsafePointer<CChar>?,
                                    _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let semaphore = DispatchSemaphore(value: 0)
    let delegate = ExtensionRequestDelegate(semaphore: semaphore)
    activeExtensionDelegate = delegate

    let request = OSSystemExtensionRequest.activationRequest(
        forExtensionWithIdentifier: bundleId, queue: .main)
    request.delegate = delegate
    log("submitting activation request: \(bundleId)")
    OSSystemExtensionManager.shared.submitRequest(request)

    let timeout = DispatchTime.now() + .milliseconds(max(1000, Int(timeoutMilliseconds)))
    if semaphore.wait(timeout: timeout) == .timedOut {
        return delegate.approvalNeeded ? 1 : -3
    }
    // 请求完成后释放 delegate；若仍在等待批准则保留，后续回调仍能到达。
    if delegate.approvalNeeded && delegate.resultCode < 0 {
        activeExtensionDelegate = delegate
    } else {
        activeExtensionDelegate = nil
    }
    return delegate.resultCode
}

/// 停用并卸载 System Extension（本地“卸载”按钮用）。
@_cdecl("taromesh_ne_helper_deactivate")
public func taromesh_ne_helper_deactivate(_ bundleIdPointer: UnsafePointer<CChar>?,
                                        _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let semaphore = DispatchSemaphore(value: 0)
    let delegate = ExtensionRequestDelegate(semaphore: semaphore)
    activeExtensionDelegate = delegate

    let request = OSSystemExtensionRequest.deactivationRequest(
        forExtensionWithIdentifier: bundleId, queue: .main)
    request.delegate = delegate
    log("submitting deactivation request: \(bundleId)")
    OSSystemExtensionManager.shared.submitRequest(request)

    let timeout = DispatchTime.now() + .milliseconds(max(1000, Int(timeoutMilliseconds)))
    if semaphore.wait(timeout: timeout) == .timedOut {
        return -3
    }
    activeExtensionDelegate = nil
    return delegate.resultCode
}

// MARK: - NETunnelProviderManager 异步封装

private func loadManagers(timeout: TimeInterval) -> ([NETunnelProviderManager]?, Error?) {
    var managers: [NETunnelProviderManager]?
    var loadError: Error?
    let semaphore = DispatchSemaphore(value: 0)
    DispatchQueue.main.async {
        NETunnelProviderManager.loadAllFromPreferences { loaded, error in
            managers = loaded
            loadError = error
            semaphore.signal()
        }
    }
    if semaphore.wait(timeout: .now() + timeout) == .timedOut {
        return (nil, error("load_timeout", "加载 VPN 配置超时"))
    }
    return (managers, loadError)
}

private func matchingManager(_ bundleId: String, timeout: TimeInterval) -> (NETunnelProviderManager?, Error?) {
    let (managers, loadError) = loadManagers(timeout: timeout)
    if let loadError = loadError { return (nil, loadError) }
    let match = managers?.first { manager in
        (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == bundleId
    }
    return (match, nil)
}

private func save(_ manager: NETunnelProviderManager, timeout: TimeInterval) -> Error? {
    var saveError: Error?
    let semaphore = DispatchSemaphore(value: 0)
    DispatchQueue.main.async {
        manager.saveToPreferences { error in
            saveError = error
            semaphore.signal()
        }
    }
    if semaphore.wait(timeout: .now() + timeout) == .timedOut {
        return error("save_timeout", "保存 VPN 配置超时")
    }
    return saveError
}

/// 退出兜底：在主线程上跑 main run loop，同步停止隧道（保留 VPN 配置）。
@_cdecl("taromesh_ne_helper_stop_sync")
public func taromesh_ne_helper_stop_sync(_ bundleIdPointer: UnsafePointer<CChar>?,
                                       _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0
    guard Thread.isMainThread else { return -4 }

    var managers: [NETunnelProviderManager]?
    var loadDone = false
    NETunnelProviderManager.loadAllFromPreferences { loaded, _ in
        managers = loaded
        loadDone = true
    }
    pumpMain(until: { loadDone }, timeout: min(timeout, 10))
    guard let manager = managers?.first(where: {
        ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == bundleId
    }) else {
        return 0
    }
    manager.connection.stopVPNTunnel()
    return 0
}

/// CLI 专用（`client-gui --ne-deactivate`）：在主线程上跑 main run loop，
@_cdecl("taromesh_ne_helper_stop_and_remove_sync")
public func taromesh_ne_helper_stop_and_remove_sync(_ bundleIdPointer: UnsafePointer<CChar>?,
                                                  _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0
    guard Thread.isMainThread else { return -4 }

    var managers: [NETunnelProviderManager]?
    var loadDone = false
    NETunnelProviderManager.loadAllFromPreferences { loaded, _ in
        managers = loaded
        loadDone = true
    }
    pumpMain(until: { loadDone }, timeout: min(timeout, 10))

    guard let manager = managers?.first(where: {
        ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == bundleId
    }) else {
        return 0
    }
    manager.connection.stopVPNTunnel()
    var removeDone = false
    manager.removeFromPreferences { _ in removeDone = true }
    pumpMain(until: { removeDone }, timeout: min(timeout, 10))
    return removeDone ? 0 : -3
}

private func pumpMain(until done: () -> Bool, timeout: TimeInterval) {
    let deadline = Date().addingTimeInterval(timeout)
    while !done() && Date() < deadline {
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.05))
    }
}

private func reload(_ manager: NETunnelProviderManager, timeout: TimeInterval) -> Error? {
    var loadError: Error?
    let semaphore = DispatchSemaphore(value: 0)
    DispatchQueue.main.async {
        manager.loadFromPreferences { error in
            loadError = error
            semaphore.signal()
        }
    }
    if semaphore.wait(timeout: .now() + timeout) == .timedOut {
        return error("reload_timeout", "重新加载 VPN 配置超时")
    }
    return loadError
}

/// 启动 NE 隧道。configPath 会作为 providerConfiguration["config"] 传给扩展。
@_cdecl("taromesh_ne_helper_start")
public func taromesh_ne_helper_start(_ bundleIdPointer: UnsafePointer<CChar>?,
                                   _ configPathPointer: UnsafePointer<CChar>?,
                                   _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    guard let configPath = string(from: configPathPointer) else { return -2 }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0

    let (existing, loadError) = matchingManager(bundleId, timeout: timeout)
    if let loadError = loadError {
        log("load managers failed: \(loadError.localizedDescription)", type: .error)
        return -3
    }
    // 复用已有 VPN 配置：只有第一次创建时系统会弹一次授权；每次删除重建
    let manager = existing ?? NETunnelProviderManager()
    let proto = NETunnelProviderProtocol()
    proto.providerBundleIdentifier = bundleId
    proto.serverAddress = "TaroMesh"
    proto.providerConfiguration = ["config": configPath]
    manager.protocolConfiguration = proto
    manager.localizedDescription = "TaroMesh"
    manager.isEnabled = true

    if let saveError = save(manager, timeout: timeout) {
        log("save preferences failed: \(saveError.localizedDescription)", type: .error)
        return -4
    }
    if let reloadError = reload(manager, timeout: timeout) {
        log("reload preferences failed: \(reloadError.localizedDescription)", type: .error)
        return -5
    }
    do {
        try manager.connection.startVPNTunnel()
        log("startVPNTunnel requested")
        return 0
    } catch {
        log("startVPNTunnel failed: \(error.localizedDescription)", type: .error)
        return -6
    }
}

/// 停止 NE 隧道。返回 0 成功；<0 失败。
@_cdecl("taromesh_ne_helper_stop")
public func taromesh_ne_helper_stop(_ bundleIdPointer: UnsafePointer<CChar>?,
                                  _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0
    let (manager, loadError) = matchingManager(bundleId, timeout: timeout)
    if let loadError = loadError {
        log("load managers failed: \(loadError.localizedDescription)", type: .error)
        return -3
    }
    manager?.connection.stopVPNTunnel()
    log("stopVPNTunnel requested")
    return 0
}

/// 把守护进程实际拿到的虚拟 IP 下发给 NE，让 utun 的地址/路由从占位值
@_cdecl("taromesh_ne_helper_set_virtual_ip")
public func taromesh_ne_helper_set_virtual_ip(_ ipPointer: UnsafePointer<CChar>?,
                                            _ bundleIdPointer: UnsafePointer<CChar>?,
                                            _ timeoutMilliseconds: Int32) -> Int32 {
    guard let ip = string(from: ipPointer), let bundleId = string(from: bundleIdPointer) else {
        return -2
    }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0
    let (manager, loadError) = matchingManager(bundleId, timeout: timeout)
    if let loadError = loadError {
        log("set virtual ip: load managers failed: \(loadError.localizedDescription)", type: .error)
        return -3
    }
    guard let manager = manager,
          let session = manager.connection as? NETunnelProviderSession else {
        return -7
    }
    guard let payload = try? JSONSerialization.data(withJSONObject: ["virtual_ip": ip]) else {
        return -2
    }
    var result: Int32 = -8
    let semaphore = DispatchSemaphore(value: 0)
    do {
        // NETunnelProviderSession 的回调只有 Data?（没有 error 参数）；
        try session.sendProviderMessage(payload) { response in
            if response == nil {
                log("sendProviderMessage returned no response", type: .error)
                result = -8
            } else {
                result = 0
            }
            semaphore.signal()
        }
    } catch {
        log("sendProviderMessage threw: \(error.localizedDescription)", type: .error)
        return -8
    }
    if semaphore.wait(timeout: .now() + timeout) == .timedOut {
        return -3
    }
    return result
}

/// 删除为本 App 创建的 VPN 配置（卸载时清理系统设置里的残留）。
@_cdecl("taromesh_ne_helper_remove_config")
public func taromesh_ne_helper_remove_config(_ bundleIdPointer: UnsafePointer<CChar>?,
                                           _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let timeout = TimeInterval(max(1000, timeoutMilliseconds)) / 1000.0
    let (manager, loadError) = matchingManager(bundleId, timeout: timeout)
    if let loadError = loadError {
        log("load managers failed: \(loadError.localizedDescription)", type: .error)
        return -3
    }
    guard let manager = manager else { return 0 }
    var removeError: Error?
    let semaphore = DispatchSemaphore(value: 0)
    DispatchQueue.main.async {
        manager.removeFromPreferences { error in
            removeError = error
            semaphore.signal()
        }
    }
    if semaphore.wait(timeout: .now() + timeout) == .timedOut {
        return -3
    }
    if let removeError = removeError {
        log("remove preferences failed: \(removeError.localizedDescription)", type: .error)
        return -4
    }
    return 0
}

/// NEVPNStatus 原始值：0 invalid / 1 disconnected / 2 connecting /
@_cdecl("taromesh_ne_helper_status")
public func taromesh_ne_helper_status(_ bundleIdPointer: UnsafePointer<CChar>?,
                                    _ timeoutMilliseconds: Int32) -> Int32 {
    guard let bundleId = string(from: bundleIdPointer) else { return -2 }
    let timeout = TimeInterval(max(500, timeoutMilliseconds)) / 1000.0
    let (manager, loadError) = matchingManager(bundleId, timeout: timeout)
    if loadError != nil { return -1 }
    guard let manager = manager else { return -1 }
    return Int32(manager.connection.status.rawValue)
}

/// App Group 容器路径（由系统按 entitlement 解析）。buf 不足返回 -1。
@_cdecl("taromesh_ne_helper_group_dir")
public func taromesh_ne_helper_group_dir(_ buffer: UnsafeMutablePointer<CChar>?,
                                       _ length: Int32) -> Int32 {
    guard let buffer = buffer, length > 1 else { return -1 }
    guard let url = FileManager.default.containerURL(
        forSecurityApplicationGroupIdentifier: "group.com.taromesh") else {
        return -1
    }
    let path = url.path
    let bytes = Array(path.utf8)
    guard bytes.count + 1 <= Int(length) else { return -1 }
    for (index, byte) in bytes.enumerated() {
        buffer[index] = CChar(bitPattern: byte)
    }
    buffer[bytes.count] = 0
    return Int32(bytes.count)
}
