//  ContentView.swift
import SwiftUI
import UIKit

struct ContentView: View {
    /// 远程桌面会话放在 App 级别：切换到其它 tab 或重新进入时状态不丢，
    @StateObject private var rdp = RdpSession()
    /// config.ini 的功能开关：禁用后隐藏对应 tab（后台模块也不会启动）。
    @State private var wireguardEnabled = ConfigBootstrap.isEnabled("Wireguard")
    @State private var rdpEnabled = ConfigBootstrap.isEnabled("Rdp")
    @State private var selection = 0
    @State private var pendingUpdate: UpdateManager.CheckResult?
    @State private var showUpdateAlert = false
    @State private var updateChecked = false

    var body: some View {
        TabView(selection: $selection) {
            if wireguardEnabled {
                MeshView()
                    .tabItem { Label(L10n.t("Mesh"), systemImage: "network") }
                    .tag(0)
            }

            if rdpEnabled {
                NavigationView { RemoteDesktopView() }
                    .navigationViewStyle(.stack)
                    .tabItem { Label(L10n.t("Remote Desktop"), systemImage: "display") }
                    .tag(1)
            }

            NavigationView { SettingsView() }
                .navigationViewStyle(.stack)
                .tabItem { Label(L10n.t("Settings"), systemImage: "gearshape") }
                .tag(2)

            NavigationView { AccountView() }
                .navigationViewStyle(.stack)
                .tabItem { Label(L10n.t("Account"), systemImage: "person.crop.circle") }
                .tag(3)
        }
        .environmentObject(rdp)
        .onAppear {
            wireguardEnabled = ConfigBootstrap.isEnabled("Wireguard")
            rdpEnabled = ConfigBootstrap.isEnabled("Rdp")
            if !wireguardEnabled && selection == 0 { selection = rdpEnabled ? 1 : 2 }
            if !rdpEnabled && selection == 1 { selection = wireguardEnabled ? 0 : 2 }
            if !updateChecked {
                updateChecked = true
                Task {
                    let result = await UpdateManager.check()
                    if result.available {
                        pendingUpdate = result
                        showUpdateAlert = true
                    }
                }
            }
        }
        .alert(isPresented: $showUpdateAlert) {
            updateAlert()
        }
    }

    private func updateAlert() -> Alert {
        guard let info = pendingUpdate else {
            return Alert(title: Text("TaroMesh"))
        }
        let version = info.version ?? ""
        var lines: [String] = [
            L10n.t("Please update to the latest version ({version}).", ["version": version])
        ]
        if let notes = info.notes, !notes.isEmpty { lines.append(notes) }
        if info.mandatory {
            lines.append(L10n.t("This update is mandatory to continue using the app."))
        }
        let title = info.mandatory
            ? L10n.t("Update required")
            : L10n.t("New version available: {version}", ["version": version])
        let updateButton = Alert.Button.default(Text(L10n.t("Update now"))) {
            _ = UpdateManager.openURL(UpdateManager.updateTargetURL(info))
        }
        if info.mandatory {
            return Alert(
                title: Text(title),
                message: Text(lines.joined(separator: "\n\n")),
                primaryButton: updateButton,
                secondaryButton: .default(Text(L10n.t("Open download page"))) {
                    _ = UpdateManager.openDownloadPage()
                }
            )
        }
        return Alert(
            title: Text(title),
            message: Text(lines.joined(separator: "\n\n")),
            primaryButton: updateButton,
            secondaryButton: .cancel(Text(L10n.t("Later")))
        )
    }
}

/// 组网页：隧道开关 + 一键加入（9 位 ID + 密码）+ 成员列表。
private struct MeshView: View {
    @EnvironmentObject private var tunnel: TunnelController
    @StateObject private var mesh = MeshController()
    @State private var renameRow: MeshAccessRow?
    @State private var renameText = ""

    var body: some View {
        NavigationView {
            ScrollView {
                VStack(spacing: 14) {
                    statusCard
                    HStack {
                        Spacer()
                        Button(L10n.t("Download client")) {
                            _ = UpdateManager.openDownloadPage()
                        }
                        .font(.footnote)
                    }
                    if !mesh.localId.isEmpty || mesh.ipcReady {
                        localCard
                    }
                    joinCard
                    peersCard
                    if !mesh.access.isEmpty {
                        historyCard
                    }
                    Text(L10n.t("The iOS app is a remote controller only (it cannot be controlled).\nMesh uses Network Extension + utun fd (not NEPacketTunnelFlow)."))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.top, 4)
                }
                .padding()
            }
            .navigationTitle(L10n.t("Mesh"))
            .navigationBarTitleDisplayMode(.inline)
            .onAppear {
                tunnel.refresh()
                mesh.start()
            }
            .onDisappear { mesh.stop() }
        }
        .navigationViewStyle(.stack)
    }

    /// peer_id · 虚拟 IP · 账号（空的项不显示）。
    private var statusDetail: String {
        [mesh.peerId, mesh.virtualIP, mesh.accountName]
            .filter { !$0.isEmpty }
            .joined(separator: " · ")
    }

    private var statusCard: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 10) {
                    Image(systemName: tunnel.isConnected ? "lock.shield.fill" : "lock.shield")
                        .font(.title3)
                        .foregroundStyle(tunnel.isConnected ? .green : .secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(L10n.t("Backend service: {status}", ["status": tunnel.statusText]))
                            .font(.subheadline)
                        Text(statusDetail)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer()
                    Button {
                        Task { await mesh.refresh() }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .buttonStyle(.bordered)
                }
                if let error = tunnel.errorText {
                    Text(error).font(.footnote).foregroundStyle(.red)
                }
            }
            .padding(.vertical, 2)
        }
    }

    /// 本机可被别人加入的 9 位 ID 与密码（守护进程启动后自动创建）。
    private var localCard: some View {
        GroupBox(label: Label(L10n.t("My mesh ID"), systemImage: "person.crop.circle.badge.checkmark")) {
            VStack(alignment: .leading, spacing: 6) {
                if mesh.localId.isEmpty {
                    Text(L10n.t("Waiting for the backend service…"))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                } else {
                    HStack {
                        Text(NineDigitID.display(mesh.localId))
                            .font(.headline.monospaced())
                            .textSelection(.enabled)
                        Spacer()
                        Button {
                            UIPasteboard.general.string = mesh.localId
                        } label: {
                            Image(systemName: "doc.on.doc")
                        }
                    }
                    if !mesh.localPassword.isEmpty {
                        HStack {
                            Text(L10n.t("Password: {password}", ["password": mesh.localPassword]))
                                .font(.footnote.monospaced())
                                .textSelection(.enabled)
                            Spacer()
                            Button {
                                UIPasteboard.general.string = mesh.localPassword
                            } label: {
                                Image(systemName: "doc.on.doc")
                            }
                        }
                    }
                    HStack {
                        SecureField(L10n.t("New mesh password (at least 4 characters)"), text: $mesh.newPassword)
                            .textFieldStyle(.roundedBorder)
                        Button(L10n.t("Change")) {
                            Task { await mesh.updatePassword() }
                        }
                        .buttonStyle(.bordered)
                        .disabled(mesh.newPassword.count < 4 || mesh.busy)
                    }
                    Text(L10n.t("Others can enter this ID and password in TaroMesh to access this device."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 4)
        }
    }

    private var joinCard: some View {
        GroupBox(label: Label(L10n.t("Join mesh"), systemImage: "link")) {
            VStack(alignment: .leading, spacing: 8) {
                TextField(L10n.t("Name (required)"), text: Binding(
                    get: { mesh.joinName },
                    set: { mesh.joinName = $0; mesh.joinNameTouched = true }
                ))
                .textFieldStyle(.roundedBorder)
                TextField(L10n.t("Peer's 9-digit mesh ID"), text: $mesh.joinId)
                    .keyboardType(.numberPad)
                    .textFieldStyle(.roundedBorder)
                    .onChange(of: mesh.joinId) { value in
                        let digits = value.filter(\.isNumber)
                        if digits.count > 9 { mesh.joinId = String(digits.prefix(9)) }
                    }
                SecureField(L10n.t("Access password"), text: $mesh.joinPassword)
                    .textFieldStyle(.roundedBorder)
                Button {
                    Task { await mesh.join(tunnel: tunnel) }
                } label: {
                    HStack {
                        Spacer()
                        if mesh.busy { ProgressView().padding(.trailing, 6) }
                        Text(L10n.t(mesh.busy ? "Joining…" : "Join"))
                        Spacer()
                    }
                }
                .buttonStyle(.borderedProminent)
                .disabled(
                    mesh.busy || mesh.joinId.isEmpty || mesh.joinPassword.isEmpty
                        || mesh.joinName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )

                if let error = mesh.errorMessage {
                    Text(error).font(.footnote).foregroundStyle(.red)
                }
                if let message = mesh.message {
                    Text(message).font(.footnote).foregroundStyle(.green)
                }
                Text(L10n.t("The backend service connects automatically first; peer status refreshes every 3 seconds after joining."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            .padding(.top, 4)
        }
    }

    private var peersCard: some View {
        GroupBox(label: Label(L10n.t("Mesh peers ({count})", ["count": mesh.peers.count]), systemImage: "person.2")) {
            if mesh.peers.isEmpty {
                Text(L10n.t("No peers"))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 4)
            } else {
                VStack(spacing: 10) {
                    ForEach(mesh.peers) { peer in
                        HStack(alignment: .top) {
                            VStack(alignment: .leading, spacing: 3) {
                                HStack(spacing: 6) {
                                    Text(peer.peerId).font(.subheadline.monospaced())
                                    Text(peer.roleText)
                                        .font(.caption2)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(Color.secondary.opacity(0.15), in: Capsule())
                                    Circle()
                                        .fill(peer.live ? Color.green : Color.orange)
                                        .frame(width: 7, height: 7)
                                }
                                if !peer.virtualIP.isEmpty {
                                    Text(L10n.t("Virtual IP {ip}{transport}", [
                                        "ip": peer.virtualIP,
                                        "transport": peer.transport.isEmpty ? "" : " · \(peer.transport)",
                                    ]))
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if !peer.serviceId.isEmpty {
                                    Text("ID \(NineDigitID.display(peer.serviceId))")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if !peer.allowedNetworks.isEmpty {
                                    Text(L10n.t("Allowed networks: {ranges}", [
                                        "ranges": peer.allowedNetworks.joined(separator: ", "),
                                    ]))
                                        .font(.system(.caption, design: .monospaced))
                                        .foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                            Button(L10n.t("Disconnect")) {
                                Task { await mesh.leave(peer) }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(mesh.busy)
                        }
                        if peer.id != mesh.peers.last?.id {
                            Divider()
                        }
                    }
                }
                .padding(.top, 4)
            }
        }
    }

    private var historyCard: some View {
        GroupBox(label: Label(L10n.t("Mesh history (tap to rejoin)"), systemImage: "clock.arrow.circlepath")) {
            VStack(alignment: .leading, spacing: 8) {
                TextField(L10n.t("Filter: name / mesh ID / peer ID"), text: $mesh.accessFilter)
                    .textFieldStyle(.roundedBorder)
                if let target = renameRow {
                    HStack {
                        TextField(L10n.t("Name (required)"), text: $renameText)
                            .textFieldStyle(.roundedBorder)
                        Button(L10n.t("Save")) {
                            Task {
                                await mesh.rename(target, to: renameText)
                                renameRow = nil
                            }
                        }
                        .buttonStyle(.borderedProminent)
                        .disabled(mesh.busy || renameText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        Button(L10n.t("Cancel")) { renameRow = nil }
                            .buttonStyle(.bordered)
                    }
                }
                if mesh.filteredAccess.isEmpty {
                    Text(L10n.t("No records matching “{query}”.", ["query": mesh.accessFilter]))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                } else {
                    VStack(spacing: 0) {
                        ForEach(mesh.filteredAccess) { row in
                            HStack(spacing: 8) {
                                Button {
                                    Task { await mesh.rejoin(row, tunnel: tunnel) }
                                } label: {
                                    HStack {
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(row.displayName).font(.subheadline)
                                            Text(NineDigitID.display(row.serviceId)).font(.caption.monospaced())
                                                .foregroundStyle(.secondary)
                                            if !row.peerId.isEmpty {
                                                Text(row.peerId)
                                                    .font(.caption)
                                                    .foregroundStyle(.secondary)
                                            }
                                        }
                                        Spacer()
                                        Text(MeshController.stateText(row.state))
                                            .font(.caption)
                                            .foregroundStyle(row.joined ? .green : .secondary)
                                        Image(systemName: "arrow.right.circle")
                                            .foregroundStyle(.secondary)
                                    }
                                    .padding(.vertical, 7)
                                }
                                .disabled(mesh.busy)
                                Button {
                                    renameRow = row
                                    renameText = row.name.isEmpty ? row.serviceId : row.name
                                } label: {
                                    Image(systemName: "pencil")
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                                .disabled(mesh.busy)
                            }
                            if row.id != mesh.filteredAccess.last?.id { Divider() }
                        }
                    }
                }
            }
            .padding(.top, 4)
        }
    }
}

struct ContentView_Previews: PreviewProvider {
    static var previews: some View {
        ContentView().environmentObject(TunnelController())
    }
}
