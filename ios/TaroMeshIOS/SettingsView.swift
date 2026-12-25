//  SettingsView.swift
import SwiftUI
import UIKit

struct SettingsView: View {
    @EnvironmentObject private var tunnel: TunnelController
    @ObservedObject private var settings = AppSettings.shared
    @StateObject private var mesh = MeshController()
    @State private var confirmDisconnect = false
    @State private var showDiagnostics = false
    @State private var updateStatus = ""
    @State private var brandLogo: UIImage? = UIImage(named: "BrandLogo")
    @State private var updateNotes: String?

    private var appVersion: String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
    }

    var body: some View {
        Form {
            Section {
                HStack(spacing: 10) {
                    Circle()
                        .fill(tunnel.isConnected ? Color.green : Color.secondary)
                        .frame(width: 10, height: 10)
                    Text(tunnel.statusText).font(.headline)
                    Spacer()
                    Text(speedText)
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                Button {
                    if tunnel.isConnected { confirmDisconnect = true } else { tunnel.connect() }
                } label: {
                    HStack {
                        Spacer()
                        Image(systemName: tunnel.isConnected ? "stop.circle.fill" : "play.circle.fill")
                        Text(L10n.t(tunnel.isConnected ? "Stop backend service" : "Start backend service"))
                            .fontWeight(.semibold)
                        Spacer()
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(tunnel.isConnected ? .red : .green)
                .disabled(tunnel.busy)
                HStack {
                    Label(L10n.t("Upload"), systemImage: "arrow.up")
                    Spacer()
                    Text(rate(mesh.upPerSec)).monospacedDigit().foregroundStyle(.secondary)
                }
                HStack {
                    Label(L10n.t("Download"), systemImage: "arrow.down")
                    Spacer()
                    Text(rate(mesh.downPerSec)).monospacedDigit().foregroundStyle(.secondary)
                }
                Toggle(L10n.t("Connect automatically on launch"), isOn: $settings.autoConnect)
                Button(L10n.t("Restart backend service")) { tunnel.restart() }
                    .disabled(tunnel.busy)
                Button(L10n.t("Disconnect backend service"), role: .destructive) {
                    confirmDisconnect = true
                }
                .disabled(!tunnel.isConnected || tunnel.busy)
                if let error = tunnel.errorText {
                    Text(error).font(.footnote).foregroundStyle(.red)
                }
            } header: {
                Text(L10n.t("Backend service"))
            } footer: {
                Text(L10n.t("The backend service is a Network Extension tunnel required by both mesh and remote desktop. Disconnecting stops both; reconnecting takes a few seconds."))
            }

            Section {
                Picker(L10n.t("Default codec"), selection: $settings.defaultCodec) {
                    Text(L10n.t("Auto")).tag("auto")
                    Text(L10n.t("Clarity first (JPEG)")).tag("jpeg")
                    Text(L10n.t("Smoothness first (H.264)")).tag("h264")
                }
                Picker(L10n.t("Max width"), selection: $settings.maxWidth) {
                    Text(L10n.t("Original")).tag(0)
                    Text("2560").tag(2560)
                    Text("1920").tag(1920)
                    Text("1600").tag(1600)
                    Text("1280").tag(1280)
                }
                Picker(L10n.t("Frame rate"), selection: $settings.fps) {
                    Text("30").tag(30)
                    Text("20").tag(20)
                    Text("15").tag(15)
                    Text("12").tag(12)
                }
                Stepper(L10n.t("JPEG quality {quality}", ["quality": settings.quality]), value: $settings.quality, in: 60...95)
            } header: {
                Text(L10n.t("Remote desktop defaults"))
            } footer: {
                Text(L10n.t("Applies to new sessions; the connect form can still change the codec per session. H.264 bitrate is set by the host, and the quality option only affects JPEG."))
            }

            Section {
                Toggle(L10n.t("Enable audio by default"), isOn: $settings.audioEnabled)
            } header: {
                Text(L10n.t("Audio"))
            } footer: {
                Text(L10n.t("Audio plays only when the host enables it and captures a microphone (the host microphone, not system playback)."))
            }

            Section {
                Button(L10n.t("Diagnostics & logs")) { showDiagnostics = true }
            } footer: {
                Text(L10n.t("Backend service status, App Group files, and NE log export."))
            }

            Section(header: Text(L10n.t("About"))) {
                HStack(spacing: 12) {
                    Button {
                        _ = UpdateManager.openWebsite()
                    } label: {
                        if let logo = brandLogo ?? UIImage(named: "BrandLogo") {
                            Image(uiImage: logo)
                                .resizable()
                                .scaledToFit()
                                .frame(width: 48, height: 48)
                                .clipShape(RoundedRectangle(cornerRadius: 10))
                        } else {
                            Image(systemName: "app.dashed")
                                .font(.system(size: 32))
                                .frame(width: 48, height: 48)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("TaroMesh").font(.headline)
                        Text("v\(appVersion)").font(.caption).foregroundStyle(.secondary)
                    }
                }
                HStack {
                    Text(L10n.t("Version"))
                    Spacer()
                    Text(appVersion).foregroundStyle(.secondary)
                }
                if L10n.isZh {
                    HStack {
                        Text(L10n.t("ICP filing"))
                        Spacer()
                        Button("津ICP备2026020180号-2A") {
                            _ = UpdateManager.openURL("https://beian.miit.gov.cn/")
                        }
                        .font(.footnote)
                    }
                }
                HStack {
                    Button(L10n.t("Open website")) { _ = UpdateManager.openWebsite() }
                    Spacer()
                    Button(L10n.t("Download client")) { _ = UpdateManager.openDownloadPage() }
                }
                Button(L10n.t("Check for updates")) {
                    Task {
                        let result = await UpdateManager.check()
                        if result.available {
                            let version = result.version ?? ""
                            let mandatory = result.mandatory ? L10n.t(" (Mandatory update)") : ""
                            updateNotes = result.notes
                            updateStatus = L10n.t(
                                "New version {version} available; opening the App Store…",
                                ["version": version + mandatory]
                            )
                            _ = UpdateManager.openURL(UpdateManager.updateTargetURL(result))
                        } else {
                            updateNotes = nil
                            updateStatus = result.message ?? L10n.t("You're up to date")
                        }
                    }
                }
                if !updateStatus.isEmpty {
                    Text(updateStatus).font(.footnote).foregroundStyle(.secondary)
                }
                if let notes = updateNotes, !notes.isEmpty {
                    Text(notes).font(.footnote).foregroundStyle(.secondary)
                }
                HStack {
                    Text(L10n.t("iOS role"))
                    Spacer()
                    Text(L10n.t("Remote controller")).foregroundStyle(.secondary)
                }
            }
        }
        .navigationTitle(L10n.t("Settings"))
        .navigationBarTitleDisplayMode(.inline)
        .alert(L10n.t("Disconnect backend service?"), isPresented: $confirmDisconnect) {
            Button(L10n.t("Disconnect"), role: .destructive) { tunnel.disconnect() }
            Button(L10n.t("Cancel"), role: .cancel) {}
        } message: {
            Text(L10n.t("Mesh and remote desktop will stop immediately; reconnect the backend service to restore them."))
        }
        .onAppear {
            tunnel.refresh()
            mesh.start()
            Task {
                if let payload = try? await IpcClient.shared.call(["cmd": "branding"], timeout: 5),
                   let dict = payload as? [String: Any],
                   let encoded = dict["logo_base64"] as? String, !encoded.isEmpty,
                   let data = Data(base64Encoded: encoded) {
                    brandLogo = UIImage(data: data)
                }
            }
        }
        .onDisappear { mesh.stop() }
        .sheet(isPresented: $showDiagnostics) {
            NavigationView { DiagnosticsView() }
                .navigationViewStyle(.stack)
        }
    }

    private var speedText: String {
        "\(rate(mesh.upPerSec)) ↑  \(rate(mesh.downPerSec)) ↓"
    }

    private func rate(_ bytes: Int) -> String {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        return (formatter.string(fromByteCount: Int64(bytes)) + "/s")
    }
}
