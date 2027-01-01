//  PacketTunnelProvider.swift
import Foundation
import NetworkExtension
import os.log
import Darwin

// MARK: - Darwin 常量与结构（<sys/kern_control.h>，Swift 不会自动导入 C 宏）
let CTLIOCGINFO: UInt = 0xc0644e03
let AF_SYSTEM: UInt8 = 32
let SYSPROTO_CONTROL: Int32 = 2
let UTUN_CONTROL_NAME: String = "com.apple.net.utun_control"

struct ctl_info_swift {
    var ctl_id: UInt32 = 0
    var ctl_name: (CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar,
                   CChar, CChar, CChar, CChar, CChar, CChar, CChar, CChar)
        = (0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
           0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
           0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
           0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
           0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,
           0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0)
}

struct sockaddr_ctl_swift {
    var sc_len: UInt8 = 0
    var sc_family: UInt8 = 0
    var ss_sysaddr: UInt16 = 0
    var sc_id: UInt32 = 0
    var sc_unit: UInt32 = 0
    var sc_reserved: (UInt32, UInt32, UInt32, UInt32, UInt32) = (0, 0, 0, 0, 0)
}

class PacketTunnelProvider: NEPacketTunnelProvider {

    private var wireguardStarted = false
    private var networkSettingsTask: Task<Void, Never>?
    private var ipcClient: IpcClient?
    private var currentRouteCIDRs: Set<String> = []
    private var currentVirtualIp = "100.64.0.2"

    /// macOS 的 App Nap / 后台调度会把 appex 的空闲唤醒合并，表现为
    private var dataPlaneActivity: NSObjectProtocol?

    override func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {
        // 1. FAKE 参数先把 tunnel 立起来：只有 setTunnelNetworkSettings 成功后
        applyNetworkSettings { [weak self] error in
            guard let self = self else { return }
            if let error = error {
                os_log("应用 Network Settings 失败: %{public}@", type: .error, error.localizedDescription)
                completionHandler(error)
                return
            }
            os_log("FAKE 网络配置已应用，解除 iOS Watchdog 超时", type: .info)
            completionHandler(nil) // 立刻返回，VPN 图标出现

            #if os(macOS)
            self.dataPlaneActivity = ProcessInfo.processInfo.beginActivity(
                options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical],
                reason: "TaroMesh 组网/远程桌面数据面"
            )
            #endif
            // 2. 后台：扫描 tun fd 并拉起 Rust 核心。
            self.startRustCore()
        }
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        networkSettingsTask?.cancel()
        networkSettingsTask = nil
        ipcClient = nil
        #if os(macOS)
        if let activity = dataPlaneActivity {
            ProcessInfo.processInfo.endActivity(activity)
            dataPlaneActivity = nil
        }
        #endif
        taromesh_ios_stop()
        wireguardStarted = false
        completionHandler()
    }

    // MARK: - 网络设置

    /// FAKE/更新共用：先占位启动，真实配置到达后再次调用以刷新路由/DNS。
    private func applyNetworkSettings(completion: @escaping (Error?) -> Void) {
        // remoteAddress 仅作占位（系统界面显示用）。
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "100.64.0.1")
        settings.mtu = 1280
        let ipv4 = NEIPv4Settings(addresses: ["100.64.0.2"], subnetMasks: ["255.192.0.0"])
        // 只把 TaroMesh 虚拟网段（100.64.0.0/10）导进隧道；不要用
        ipv4.includedRoutes = [
            NEIPv4Route(destinationAddress: "100.64.0.0", subnetMask: "255.192.0.0")
        ]
        // 只把 100.64.0.0/10 导进隧道；**必须显式排除默认路由**，否则
        ipv4.excludedRoutes = [NEIPv4Route.default()]
        settings.ipv4Settings = ipv4
        setTunnelNetworkSettings(settings, completionHandler: completion)
    }

    /// 真实 WireGuard 配置到达（App Group config.ini / IPC）后更新系统路由。
    public func updateNetworkSettings(virtualIp: String, includedRoutes: [NEIPv4Route], excludedRoutes: [NEIPv4Route], dnsServers: [String]) {
        let settings = NEPacketTunnelNetworkSettings(tunnelRemoteAddress: "100.64.0.1")
        settings.mtu = 1280
        let ipv4 = NEIPv4Settings(addresses: [virtualIp], subnetMasks: ["255.192.0.0"])
        ipv4.includedRoutes = includedRoutes
        // includedRoutes 不含 0.0.0.0/0 时，显式排除默认路由，避免系统把
        let coversDefault = includedRoutes.contains { route in
            route.destinationAddress == "0.0.0.0" && route.destinationSubnetMask == "0.0.0.0"
        }
        var merged = excludedRoutes
        if !coversDefault && !merged.contains(where: {
            $0.destinationAddress == "0.0.0.0" && $0.destinationSubnetMask == "0.0.0.0"
        }) {
            merged.append(NEIPv4Route.default())
        }
        ipv4.excludedRoutes = merged
        settings.ipv4Settings = ipv4
        if !dnsServers.isEmpty { settings.dnsSettings = NEDNSSettings(servers: dnsServers) }
        setTunnelNetworkSettings(settings) { error in
            if let error = error {
                os_log("更新 Network Settings 失败: %{public}@", type: .error, error.localizedDescription)
            } else {
                os_log("Network Settings 已按真实配置更新", type: .info)
            }
        }
    }

    /// 宿主 App 通过 `NETunnelProviderSession.sendProviderMessage` 下发真实
    override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        guard let object = try? JSONSerialization.jsonObject(with: messageData) as? [String: Any],
              let virtualIp = object["virtual_ip"] as? String,
              !virtualIp.trimmingCharacters(in: .whitespaces).isEmpty else {
            completionHandler?(nil)
            return
        }
        let trimmed = virtualIp.trimmingCharacters(in: .whitespaces)
        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            self.applyHostNetworkSettings(virtualIp: trimmed, extraRouteCIDRs: self.currentRouteCIDRs)
        }
        os_log("收到宿主下发的虚拟 IP: %{public}@", type: .info, trimmed)
        completionHandler?(Data("ok".utf8))
    }

    // MARK: - Rust 核心

    private func startRustCore() {
        guard let tunFd = Self.getTunFd() else {
            cancelTunnelWithError(NSError(domain: "TaroMeshNE", code: 2,
                userInfo: [NSLocalizedDescriptionKey: "无法获取底层 TUN FD"]))
            return
        }
        // macOS System Extension 以 root 运行，`containerURL(forSecurityApplicationGroupIdentifier:)`
        // 会解析到 /var/root 下的独立容器，和登录用户宿主 App 的 App Group 不是同一个目录。
        // 宿主已把真实 config.ini 路径放进 providerConfiguration["config"]；优先使用它，
        // 并从该路径推导 IPC socket / data 目录（iOS App Extension 仍走 App Group 回退）。
        let runtimeConfig: (config: String, home: URL)? = {
            if let proto = protocolConfiguration as? NETunnelProviderProtocol,
               let passed = proto.providerConfiguration?["config"] as? String,
               !passed.isEmpty {
                let home = URL(fileURLWithPath: passed).deletingLastPathComponent()
                return (passed, home)
            }
            if let config = TaroMeshAppGroup.configURL,
               let home = TaroMeshAppGroup.container() {
                return (config.path, home)
            }
            return nil
        }()
        guard let runtime = runtimeConfig else {
            os_log("找不到 NE 运行目录（providerConfiguration/config 与 App Group 均不可用）", type: .error)
            cancelTunnelWithError(NSError(domain: "TaroMeshNE", code: 3,
                userInfo: [NSLocalizedDescriptionKey: "NE 运行配置不可用"]))
            return
        }
        let data = runtime.home.appendingPathComponent("data", isDirectory: true)
        try? FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        let socket = runtime.home.appendingPathComponent("taromesh-ipc.sock").path
        ipcClient = IpcClient(socketPath: socket)
        unlink(socket) // 清掉上次异常退出留下的 socket，否则 bind 会失败
        setenv("TAROMESH_IPC_SOCKET", socket, 1)
        os_log("IPC socket 位于 App Group：%{public}@", type: .info, socket)
        setenv("TAROMESH_HOME", data.path, 1)
        // 键鼠注入助手（由托盘拉起的 client-gui --input-helper）：
        setenv(
            "TAROMESH_INPUT_SOCKET",
            data.appendingPathComponent("input.sock").path,
            1
        )
        // appex 的 stderr 不进统一日志，排查组网/数据面问题只能落文件。
        let logPath = data.appendingPathComponent("taromesh-ne.log").path
        setenv("TAROMESH_LOG_FILE", logPath, 1)
        os_log("Rust 核心日志文件：%{public}@", type: .info, logPath)
        // 仅 macOS：NE 以 root 运行，IPC socket 的权限逻辑会把属主改成
        #if os(macOS)
        setenv("HOME", runtime.home.path, 1)
        #endif
        let configPath = runtime.config
        // 设备信息采集（注册时上报）：系统版本/应用版本由宿主平台提供。
        let os = ProcessInfo.processInfo.operatingSystemVersion
        setenv(
            "TAROMESH_DEVICE_OS_VERSION",
            "\(os.majorVersion).\(os.minorVersion).\(os.patchVersion)",
            1
        )
        if let appVersion = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String {
            setenv("TAROMESH_APP_VERSION", appVersion, 1)
        }
        // 让 Rust 守护进程的 IPC/启动错误与系统首选语言一致。
        let languageTag = Locale.preferredLanguages.first ?? "en"
        languageTag.withCString { taromesh_ios_set_language($0) }
        let rc = configPath.withCString { taromesh_ios_start(tunFd, 1280, $0) }
        if rc == 0 {
            wireguardStarted = true
            startNetworkSettingsWatcher()
            os_log("Rust 核心启动成功（fd=%d, config=%@）", type: .info, tunFd, configPath)
        } else {
            cancelTunnelWithError(NSError(domain: "TaroMeshNE", code: Int(rc),
                userInfo: [NSLocalizedDescriptionKey: "Rust 核心启动失败"]))
        }
    }

    /// 轮询核心的虚拟 IP 与系统 VPN 远端网段。对端通过 `push_routes` 下发的
    /// LAN 网段只有写进 `includedRoutes`，系统才会把对应流量送进 utun。
    /// 核心重启或组网重连期间 IPC 可能短暂失败，下一轮会继续对齐。
    private func startNetworkSettingsWatcher() {
        networkSettingsTask?.cancel()
        networkSettingsTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self = self else { return }
                await self.refreshHostNetworkSettings()
                try? await Task.sleep(nanoseconds: 2_000_000_000)
            }
        }
    }

    private func refreshHostNetworkSettings() async {
        guard let ipc = ipcClient else { return }
        do {
            let status = try await ipc.call(["cmd": "status"], timeout: 5)
            guard let dict = status as? [String: Any],
                  let wireguard = dict["wireguard"] as? [String: Any],
                  let virtualIp = wireguard["virtual_ip"] as? String else { return }
            let trimmed = virtualIp.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { return }
            let routesPayload = try await ipc.call(["cmd": "vpn_routes"], timeout: 5)
            let extra = ((routesPayload as? [String: Any])?["routes"] as? [String]) ?? []
            DispatchQueue.main.async { [weak self] in
                self?.applyHostNetworkSettings(virtualIp: trimmed, extraRouteCIDRs: Set(extra))
            }
        } catch {
            // 守护进程启动/重启期间 IPC 会短暂失败，保持现状并在下一轮重试。
        }
    }

    /// 只在 VIP 或远端网段真正变化时重建 Network Settings，避免每轮重复下发。
    private func applyHostNetworkSettings(virtualIp: String, extraRouteCIDRs: Set<String>) {
        let normalized = normalizeRouteCIDRs(extraRouteCIDRs)
        guard virtualIp != currentVirtualIp || normalized != currentRouteCIDRs else { return }
        currentVirtualIp = virtualIp
        currentRouteCIDRs = normalized
        var included = [Self.meshRoute()]
        included.append(contentsOf: normalized.sorted().compactMap { Self.route(fromCIDR: $0) })
        updateNetworkSettings(virtualIp: virtualIp, includedRoutes: included,
                              excludedRoutes: [], dnsServers: [])
        if !normalized.isEmpty {
            os_log("已应用组网远端网段: %{public}@", type: .info,
                   normalized.sorted().joined(separator: ", "))
        }
    }

    private func normalizeRouteCIDRs(_ values: Set<String>) -> Set<String> {
        var result = Set<String>()
        for value in values {
            let cidr = value.trimmingCharacters(in: .whitespacesAndNewlines)
            guard Self.route(fromCIDR: cidr) != nil else { continue }
            // 100.64.0.0/10 由基础路由固定添加，避免重复。
            if cidr == "100.64.0.0/10" { continue }
            result.insert(cidr)
        }
        return result
    }

    private static func meshRoute() -> NEIPv4Route {
        NEIPv4Route(destinationAddress: "100.64.0.0", subnetMask: "255.192.0.0")
    }

    /// 把 IPv4 CIDR 转成 NEIPv4Route；非法条目返回 nil。
    private static func route(fromCIDR cidr: String) -> NEIPv4Route? {
        let parts = cidr.split(separator: "/", maxSplits: 1).map(String.init)
        guard parts.count == 2,
              let prefix = Int(parts[1]),
              (0...32).contains(prefix) else { return nil }
        var address = in_addr()
        guard inet_pton(AF_INET, parts[0], &address) == 1 else { return nil }
        let bits: UInt32 = prefix == 0 ? 0 : (~UInt32(0) << UInt32(32 - prefix))
        let mask = [24, 16, 8, 0].map {
            String((bits >> UInt32($0)) & 0xFF)
        }.joined(separator: ".")
        return NEIPv4Route(destinationAddress: parts[0], subnetMask: mask)
    }

    /// App Group 里共享的 config.ini 路径（App 与 NE 共用一份配置）。
    private static func appGroupConfigPath() -> String? {
        TaroMeshAppGroup.configURL?.path
    }

    // MARK: - WireGuard 官方 fd 扫描（getpeername + CTLIOCGINFO）

    private static func getTunFd() -> Int32? {
        if let fd = scanTunnelFileDescriptor() {
            return fd
        }
        os_log("WireGuard 扫描法失败，尝试 KVC 兜底...", type: .debug)
        return nil
    }

    private static func scanTunnelFileDescriptor() -> Int32? {
        var ctlInfo = ctl_info_swift()
        UTUN_CONTROL_NAME.utf8CString.withUnsafeBufferPointer { buffer in
            withUnsafeMutablePointer(to: &ctlInfo.ctl_name) {
                $0.withMemoryRebound(to: CChar.self, capacity: 96) { ptr in
                    for (index, byte) in buffer.prefix(96).enumerated() {
                        ptr[index] = byte
                    }
                }
            }
        }
        for fd: Int32 in 0...1024 {
            var addr = sockaddr_ctl_swift()
            var len = socklen_t(MemoryLayout<sockaddr_ctl_swift>.size)
            let ret = withUnsafeMutablePointer(to: &addr) {
                $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { addrPtr in
                    getpeername(fd, addrPtr, &len)
                }
            }
            if ret != 0 || addr.sc_family != AF_SYSTEM { continue }
            var info = ctlInfo
            var ioctlRet: Int32 = 0
            withUnsafeMutablePointer(to: &info) {
                $0.withMemoryRebound(to: ctl_info_swift.self, capacity: 1) { infoPtr in
                    ioctlRet = ioctl(fd, CTLIOCGINFO, infoPtr)
                }
            }
            if ioctlRet != 0 { continue }
            if addr.sc_id == info.ctl_id {
                os_log("成功找到 tun fd: %d", type: .info, fd)
                return fd
            }
        }
        return nil
    }
}
