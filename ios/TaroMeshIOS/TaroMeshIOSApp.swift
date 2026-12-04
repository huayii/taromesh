//  TaroMeshIOSApp.swift
import SwiftUI
import os.log

@main
struct TaroMeshIOSApp: App {
    @StateObject private var tunnel = TunnelController()
    @Environment(\.scenePhase) private var scenePhase

    init() {
        // 配置复制是小文件 I/O，放后台避免主线程卡顿（Xcode 会报 Hang Risk）。
        DispatchQueue.global(qos: .utility).async {
            ConfigBootstrap.prepare()
        }
        // 仅调试：直接读一次 branding，验证守护进程缓存与 IPC 通路。
        if ProcessInfo.processInfo.environment["TAROMESH_AUTO_REFRESH_ACCOUNT"] == "1" {
            DispatchQueue.main.asyncAfter(deadline: .now() + 14) {
                Task {
                    let payload = try? await IpcClient.shared.call(
                        ["cmd": "branding"], timeout: 10
                    )
                    os_log("调试品牌读取：%{public}@", type: .info,
                           String(describing: payload))
                }
            }
        }
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environmentObject(tunnel)
                // 界面退到后台后关闭速度反馈（与 macOS 的 TAROMESH_BANDWIDTH
                .onAppear { setSpeedFeedback(scenePhase == .active) }
                .onChange(of: scenePhase) { phase in
                    setSpeedFeedback(phase == .active)
                }
        }
    }

    private func setSpeedFeedback(_ enabled: Bool) {
        Task {
            _ = try? await IpcClient.shared.call(
                ["cmd": "set_speed_feedback", "enabled": enabled], timeout: 5
            )
        }
    }
}
