//  MeshController.swift
import Foundation
import os.log

struct MeshPeerRow: Identifiable {
    let peerId: String
    let role: String
    let serviceId: String
    let virtualIP: String
    let transport: String
    let live: Bool
    let accessId: Int
    /// 对端允许/推送且本机已应用的远端网段（只读展示）。
    let allowedNetworks: [String]
    var id: String { peerId + "/" + serviceId }
    var roleText: String { role == "passive" ? L10n.t("Passive") : L10n.t("Active") }
}

struct MeshAccessRow: Identifiable {
    let id: Int
    /// 用户起的名称（默认 wireguard1、wireguard2…，可随时修改）。
    let name: String
    let serviceId: String
    let state: String
    let peerId: String
    /// 服务端保存的访问密码，用于“点记录一键重新加入”（不展示）。
    let password: String
    var joined: Bool { state == "Connected" || state == "Connecting" }
    var displayName: String { name.isEmpty ? L10n.t("Unnamed") : name }
}

@MainActor
final class MeshController: ObservableObject {
    private static let log = OSLog(subsystem: "com.taromesh.client", category: "mesh")

    @Published private(set) var peers: [MeshPeerRow] = []
    @Published private(set) var access: [MeshAccessRow] = []
    @Published private(set) var localId = ""
    @Published private(set) var localPassword = ""
    /// 操作提示；6 秒后自动消失（避免“正在重新加入…”永久停留）。
    @Published private(set) var message: String? {
        didSet {
            guard let value = message else { return }
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 6_000_000_000)
                if self?.message == value { self?.message = nil }
            }
        }
    }
    /// 组网通道的实时速率（来自 list_mesh_peers 的 up/down_per_sec 之和）。
    @Published private(set) var upPerSec = 0
    @Published private(set) var downPerSec = 0
    /// 顶部状态条：本机 peer_id、虚拟 IP、当前账号（未绑定为空）。
    @Published private(set) var peerId = ""
    @Published private(set) var virtualIP = ""
    @Published private(set) var accountName = ""
    @Published private(set) var errorMessage: String?
    @Published private(set) var busy = false
    /// IPC 是否可用（隧道已连但守护进程可能还在启动）。
    @Published private(set) var ipcReady = false

    @Published var joinId = ""
    @Published var joinPassword = ""
    /// 加入组网的显示名称（默认 wireguardN，用户可改；不能为空）。
    @Published var joinName = ""
    var joinNameTouched = false
    @Published var accessFilter = ""
    /// 本机组网密码编辑框。
    @Published var newPassword = ""

    private var pollTask: Task<Void, Never>?

    /// 生成默认名称：`wireguard1`、`wireguard2`… 取第一个未占用的序号。
    private func nextDefaultName(_ names: [String], prefix: String) -> String {
        let used = Set(names.filter { !$0.isEmpty })
        var index = 1
        while used.contains("\(prefix)\(index)") { index += 1 }
        return "\(prefix)\(index)"
    }

    var filteredAccess: [MeshAccessRow] {
        let query = accessFilter.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !query.isEmpty else { return access }
        return access.filter {
            $0.name.lowercased().contains(query)
                || $0.serviceId.lowercased().contains(query)
                || $0.peerId.lowercased().contains(query)
        }
    }

    // MARK: - 轮询

    func start() {
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refresh(showErrors: false)
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    func stop() {
        pollTask?.cancel()
        pollTask = nil
    }

    func refresh(showErrors: Bool = true) async {
        do {
            let status = try await IpcClient.shared.call(["cmd": "status"], timeout: 10)
            ipcReady = true
            if let dict = status as? [String: Any] {
                peerId = (dict["peer_id"] as? String) ?? peerId
                accountName = (dict["account"] as? String) ?? ""
                if let wireguard = dict["wireguard"] as? [String: Any] {
                    virtualIP = (wireguard["virtual_ip"] as? String) ?? ""
                    if let running = wireguard["running"] as? Bool, !running,
                       let error = wireguard["error"] as? String, showErrors {
                        errorMessage = L10n.t("Mesh not running: {reason}", ["reason": error])
                    }
                }
            }
        } catch {
            ipcReady = false
            if showErrors { errorMessage = error.localizedDescription }
            return
        }

        do {
            let payload = try await IpcClient.shared.call(["cmd": "list_mesh_peers"], timeout: 10)
            if let dict = payload as? [String: Any] {
                let raw = dict["peers"] as? [[String: Any]] ?? []
                var up = 0
                var down = 0
                peers = raw.compactMap { item in
                    up += (item["up_per_sec"] as? NSNumber)?.intValue ?? 0
                    down += (item["down_per_sec"] as? NSNumber)?.intValue ?? 0
                    guard let peerId = item["peer_id"] as? String else { return nil }
                    return MeshPeerRow(
                        peerId: peerId,
                        role: (item["role"] as? String) ?? "active",
                        serviceId: (item["service_id"] as? String) ?? "",
                        virtualIP: (item["virtual_ip"] as? String) ?? "",
                        transport: (item["transport"] as? String) ?? "",
                        live: (item["live"] as? Bool) ?? false,
                        accessId: (item["access_id"] as? NSNumber)?.intValue ?? 0,
                        allowedNetworks: (item["allowips"] as? [String]) ?? []
                    )
                }
                upPerSec = up
                downPerSec = down
                os_log("list_mesh_peers：%{public}@ 条", log: Self.log, type: .info,
                       String(peers.count))
            } else {
                os_log("list_mesh_peers 应答不是对象：%{public}@", log: Self.log, type: .error,
                       String(describing: payload))
            }
        } catch {
            os_log("list_mesh_peers 失败：%{public}@", log: Self.log, type: .error,
                   error.localizedDescription)
        }

        if let payload = try? await IpcClient.shared.call(["cmd": "list_access_services"], timeout: 10),
           let dict = payload as? [String: Any] {
            let raw = dict["services"] as? [[String: Any]] ?? []
            access = raw.compactMap { item in
                guard let serviceId = item["passive_service_id"] as? String,
                      let id = (item["id"] as? NSNumber)?.intValue else { return nil }
                return MeshAccessRow(
                    id: id,
                    name: (item["name"] as? String) ?? "",
                    serviceId: serviceId,
                    state: (item["state"] as? String) ?? "Disconnected",
                    peerId: (item["peer_id"] as? String) ?? "",
                    password: (item["password"] as? String) ?? ""
                )
            }
            os_log("list_access_services：%{public}@ 条 %{public}@", log: Self.log, type: .info,
                   String(access.count),
                   access.map { "\($0.serviceId):\($0.state)" }.joined(separator: ","))
            if !joinNameTouched {
                joinName = nextDefaultName(access.map(\.name), prefix: "wireguard")
            }
        }

        // 兜底：守护进程的 mesh 快照还没登记（刚建链/握手进行中）时，
        if peers.isEmpty {
            peers = access.filter(\.joined).map { row in
                MeshPeerRow(
                    peerId: row.peerId.isEmpty ? row.serviceId : row.peerId,
                    role: "active",
                    serviceId: row.serviceId,
                    virtualIP: "",
                    transport: "",
                    live: row.state == "Connected",
                    accessId: row.id,
                    allowedNetworks: []
                )
            }
        }

        if let payload = try? await IpcClient.shared.call(["cmd": "list_passive_services"], timeout: 10),
           let dict = payload as? [String: Any] {
            let raw = dict["services"] as? [[String: Any]] ?? []
            if let mine = raw.first(where: { ($0["is_wireguard"] as? Bool) == true }) {
                localId = (mine["id"] as? String) ?? ""
                localPassword = (mine["password"] as? String) ?? ""
            }
        }
    }

    // MARK: - 加入 / 离开

    func join(tunnel: TunnelController) async {
        let id = joinId.filter(\.isNumber)
        guard id.count == 9 else {
            errorMessage = L10n.t("Enter the 9-digit mesh ID")
            return
        }
        guard !joinPassword.isEmpty else {
            errorMessage = L10n.t("Enter the access password")
            return
        }
        let displayName = joinName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !displayName.isEmpty else {
            errorMessage = L10n.t("Enter a mesh name")
            return
        }
        if displayName.count > 64 {
            errorMessage = L10n.t("Mesh name cannot exceed 64 characters")
            return
        }
        busy = true
        errorMessage = nil
        message = nil
        defer { busy = false }

        do {
            try await ensureTunnel(tunnel)
            let payload = try await IpcClient.shared.call(
                ["cmd": "join_mesh", "service_id": id, "password": joinPassword,
                 "name": displayName],
                timeout: 20
            )
            let dict = payload as? [String: Any] ?? [:]
            let already = (dict["already"] as? Bool) ?? false
            message = already ? L10n.t("Already in this mesh") : L10n.t("Joined mesh; establishing connection…")
            os_log("join_mesh 成功 id=%{public}@ already=%{public}@", log: Self.log,
                   type: .info, id, String(already))
            joinId = ""
            joinPassword = ""
            joinNameTouched = false
            await refresh(showErrors: false)
        } catch {
            errorMessage = error.localizedDescription
            os_log("join_mesh 失败：%{public}@", log: Self.log, type: .error,
                   error.localizedDescription)
        }
    }

    /// 主动条目走 leave_mesh；被动条目（对端加入本机）走 disconnect_peer。
    func leave(_ peer: MeshPeerRow) async {
        busy = true
        defer { busy = false }
        do {
            if peer.role == "passive" && peer.accessId == 0 {
                _ = try await IpcClient.shared.call(
                    ["cmd": "disconnect_peer", "peer_id": peer.peerId], timeout: 15
                )
                message = L10n.t("Disconnected from this node; rejoin from mesh history")
            } else {
                _ = try await IpcClient.shared.call(
                    ["cmd": "leave_mesh", "service_id": peer.serviceId], timeout: 15
                )
                message = L10n.t("Mesh disconnected; rejoin from mesh history")
            }
            await refresh(showErrors: false)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// 修改本机 `_wireguard` 服务的访问密码（别人用它加入本机）。
    func updatePassword() async {
        let value = newPassword.trimmingCharacters(in: .whitespacesAndNewlines)
        guard value.count >= 4 else {
            errorMessage = L10n.t("Mesh password must be at least 4 characters")
            return
        }
        busy = true
        errorMessage = nil
        message = nil
        defer { busy = false }
        do {
            _ = try await IpcClient.shared.call(
                ["cmd": "update_wire_guard_password", "password": value],
                timeout: 15
            )
            localPassword = value
            newPassword = ""
            message = L10n.t("Mesh password updated; peers must join with the new password")
            os_log("update_wire_guard_password 成功", log: Self.log, type: .info)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func rejoin(_ row: MeshAccessRow, tunnel: TunnelController) async {
        guard !row.serviceId.isEmpty else { return }
        busy = true
        errorMessage = nil
        message = nil
        defer { busy = false }
        do {
            try await ensureTunnel(tunnel)
            _ = try await IpcClient.shared.call(
                ["cmd": "join_mesh", "service_id": row.serviceId, "password": row.password,
                 "name": row.name],
                timeout: 20
            )
            message = L10n.t("Rejoining {id}…", ["id": row.serviceId])
            await refresh(showErrors: false)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    func rename(_ row: MeshAccessRow, to newName: String) async {
        let value = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            errorMessage = L10n.t("Name cannot be empty")
            return
        }
        guard value.count <= 64 else {
            errorMessage = L10n.t("Name cannot exceed 64 characters")
            return
        }
        busy = true
        errorMessage = nil
        defer { busy = false }
        do {
            _ = try await IpcClient.shared.call(
                ["cmd": "rename_access_service", "id": row.id, "name": value],
                timeout: 15
            )
            message = L10n.t("Name updated")
            await refresh(showErrors: false)
        } catch {
            errorMessage = error.localizedDescription
        }
    }

    /// 隧道没连上时先连隧道，并等待 IPC 守护进程就绪。
    private func ensureTunnel(_ tunnel: TunnelController) async throws {
        if !tunnel.isConnected {
            tunnel.connect()
            var connected = false
            for _ in 0..<30 {
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                if tunnel.isConnected { connected = true; break }
            }
            guard connected else {
                throw MeshError.tunnelTimeout
            }
        }
        // 隧道 connected 后 Rust 守护进程/ipc socket 可能还要几秒。
        for _ in 0..<20 {
            if (try? await IpcClient.shared.call(["cmd": "status"], timeout: 5)) != nil {
                ipcReady = true
                return
            }
            try? await Task.sleep(nanoseconds: 1_000_000_000)
        }
        throw MeshError.ipcTimeout
    }
}

enum MeshError: LocalizedError {
    case tunnelTimeout
    case ipcTimeout

    var errorDescription: String? {
        switch self {
        case .tunnelTimeout: return L10n.t("The mesh tunnel could not connect (allow TaroMesh in VPN settings first)")
        case .ipcTimeout: return L10n.t("The backend service is not ready yet; try again shortly")
        }
    }
}

extension MeshController {
    static func stateText(_ state: String) -> String {
        switch state {
        case "Disconnected": return L10n.t("Not connected")
        case "Connecting": return L10n.t("Connecting…")
        case "Connected": return L10n.t("Connected")
        case "AuthFailed": return L10n.t("Wrong password")
        case "PeerOffline": return L10n.t("Peer offline")
        case "BlacklistRejected", "Blacklisted": return L10n.t("Rejected by peer")
        case "AccessDenied": return L10n.t("Access denied")
        case "Stopped": return L10n.t("Paused")
        default: return state
        }
    }
}
