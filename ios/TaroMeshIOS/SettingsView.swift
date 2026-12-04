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
                HStack {
                    Text(L10n.t("Version"))
                    Spacer()
                    Text("0.1.1").foregroundStyle(.secondary)
                }
                Button(L10n.t("Check for updates")) {
                    Task {
                        if let result = await UpdateManager.check() {
                            if result.available,
                               let urlString = result.url,
                               let url = URL(string: urlString) {
                                updateStatus = L10n.t("New version {version} available; opening the App Store…", ["version": result.version ?? ""])
                                await UIApplication.shared.open(url)
                            } else {
                                updateStatus = L10n.t("You're up to date")
                            }
                        } else {
                            updateStatus = L10n.t("No update URL configured")
                        }
                    }
                }
                if !updateStatus.isEmpty {
                    Text(updateStatus).font(.footnote).foregroundStyle(.secondary)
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
