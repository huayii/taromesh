//  DiagnosticsView.swift
import SwiftUI
import UIKit

struct DiagnosticsView: View {
    @EnvironmentObject private var tunnel: TunnelController

    @State private var status: [String: Any] = [:]
    @State private var statusError: String?
    @State private var loading = false
    @State private var logTail = ""
    @State private var shareURL: URL?
    @State private var sharing = false

    private let logURL: URL? = TaroMeshAppGroup.dataDir?.appendingPathComponent("taromesh-ne.log")

    var body: some View {
        List {
            Section(header: Text(L10n.t("Mesh tunnel"))) {
                row(L10n.t("Status"), tunnel.statusText)
                row(L10n.t("VPN configuration"), "com.taromesh.client.ne")
            }

            Section(header: Text(L10n.t("Daemon (IPC)"))) {
                if loading && status.isEmpty {
                    HStack { ProgressView(); Text(L10n.t("Loading…")) }
                }
                if let statusError {
                    Text(statusError).foregroundStyle(.red).font(.footnote)
                }
                ForEach(statusRows, id: \.0) { item in
                    row(item.0, item.1)
                }
                Button(L10n.t("Refresh")) { refresh() }
                    .disabled(loading)
            }

            Section(header: Text(L10n.t("App Group files"))) {
                fileRow("config.ini", url: TaroMeshAppGroup.configURL)
                fileRow("taromesh-ipc.sock", url: TaroMeshAppGroup.socketPath.map { URL(fileURLWithPath: $0) })
                fileRow("taromesh-ne.log", url: logURL)
                if let logURL {
                    Button(L10n.t("Export NE log")) {
                        shareURL = logURL
                        sharing = true
                    }
                }
            }

            Section(header: Text(L10n.t("NE log tail"))) {
                ScrollView {
                    Text(logTail.isEmpty ? L10n.t("(No log available yet; try again after the tunnel starts)") : logTail)
                        .font(.system(.caption2, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(height: 220)
            }
        }
        .navigationTitle(L10n.t("Diagnostics"))
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { refresh() }
        .refreshable { refresh() }
        .sheet(isPresented: $sharing) {
            if let shareURL {
                ShareSheet(items: [shareURL])
            }
        }
    }

    private var statusRows: [(String, String)] {
        var rows: [(String, String)] = []
        if let peer = status["peer_id"] as? String { rows.append(("Peer ID", peer)) }
        if let ip = status["public_ip"] as? String { rows.append((L10n.t("Public IP"), ip)) }
        if let account = status["account"] as? String { rows.append((L10n.t("Username"), account)) }
        if let wireguard = status["wireguard"] as? [String: Any] {
            if let vip = wireguard["virtual_ip"] as? String { rows.append((L10n.t("Virtual IP"), vip)) }
            if let iface = wireguard["iface"] as? String { rows.append((L10n.t("Interface"), iface)) }
            if let backend = wireguard["backend"] as? String { rows.append((L10n.t("TUN backend"), backend)) }
            if let running = wireguard["running"] as? Bool {
                rows.append(("WireGuard", running ? L10n.t("Running") : L10n.t("Not running")))
            }
        }
        if rows.isEmpty { rows.append((L10n.t("Notice"), L10n.t("Cannot reach the backend IPC; the tunnel may be disconnected"))) }
        return rows
    }

    private func row(_ title: String, _ value: String) -> some View {
        HStack(alignment: .top) {
            Text(title).foregroundStyle(.secondary)
            Spacer()
            Text(value)
                .multilineTextAlignment(.trailing)
                .textSelection(.enabled)
        }
        .font(.footnote)
    }

    private func fileRow(_ title: String, url: URL?) -> some View {
        HStack {
            Text(title).font(.footnote)
            Spacer()
            if let url,
               let attributes = try? FileManager.default.attributesOfItem(atPath: url.path) {
                let size = (attributes[.size] as? NSNumber)?.intValue ?? 0
                Text(ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file))
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
            } else {
                Text(L10n.t("Missing")).font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private func refresh() {
        guard !loading else { return }
        loading = true
        statusError = nil
        Task {
            do {
                let payload = try await IpcClient.shared.call(["cmd": "status"], timeout: 15)
                status = payload as? [String: Any] ?? [:]
            } catch {
                statusError = error.localizedDescription
                status = [:]
            }
            logTail = readLogTail()
            loading = false
        }
    }

    private func readLogTail() -> String {
        guard let logURL,
              let handle = try? FileHandle(forReadingFrom: logURL) else { return "" }
        defer { try? handle.close() }
        let size = (try? handle.seekToEnd()) ?? 0
        let window: UInt64 = 64 * 1024
        let start = size > window ? size - window : 0
        try? handle.seek(toOffset: start)
        let data = (try? handle.readToEnd()) ?? Data()
        let text = String(decoding: data, as: UTF8.self)
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        return lines.suffix(40).joined(separator: "\n")
    }
}

/// 系统分享面板（iOS 15 没有 SwiftUI 的 ShareLink）。
struct ShareSheet: UIViewControllerRepresentable {
    let items: [Any]

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: items, applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}
