//  ConfigBootstrap.swift
import Foundation

enum ConfigBootstrap {
    /// 幂等：任何地方（启动、连接前）都可以调用。
    static func prepare() {
        guard let container = TaroMeshAppGroup.container() else { return }
        let fm = FileManager.default
        let certsDir = container.appendingPathComponent("certs", isDirectory: true)
        try? fm.createDirectory(at: certsDir, withIntermediateDirectories: true)

        // CA：随 App 包分发，复制到容器。已存在则做内容比对：重新签发/
        // 轮换证书后升级 App，旧 CA 若不刷新，信令 wss 握手会报
        // "certificate not valid yet / expired"（iOS 真机复现过）。
        // 与 Android AppFiles.syncCaFromAssets 行为一致。
        if let bundledCA = Bundle.main.url(forResource: "dev-ca", withExtension: "crt") {
            let destination = certsDir.appendingPathComponent("dev-ca.crt")
            if !fm.fileExists(atPath: destination.path) {
                try? fm.copyItem(at: bundledCA, to: destination)
            } else if !Self.filesContentEqual(bundledCA, destination) {
                try? fm.removeItem(at: destination)
                try? fm.copyItem(at: bundledCA, to: destination)
            }
        }

        let configURL = container.appendingPathComponent("config.ini")
        guard !fm.fileExists(atPath: configURL.path),
              let bundled = Bundle.main.url(forResource: "config", withExtension: "ini"),
              let text = try? String(contentsOf: bundled, encoding: .utf8)
        else { return }
        let caPath = certsDir.appendingPathComponent("dev-ca.crt").path
        let rewritten = rewrite(text, caPath: caPath)
        try? rewritten.write(to: configURL, atomically: true, encoding: .utf8)
    }

    // MARK: - 功能开关（[Wireguard]/[Rdp]/[Publish] enabled）

    /// 读取 `[section] enabled=`；缺省/空视为启用，`0/false/no/off` 视为禁用。
    static func isEnabled(_ section: String) -> Bool {
        guard let url = configURL,
              let text = try? String(contentsOf: url, encoding: .utf8) else { return true }
        var inSection = false
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(raw).trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("[") {
                inSection = line.lowercased() == "[\(section.lowercased())]"
                continue
            }
            if inSection, line.lowercased().hasPrefix("enabled="), !line.hasPrefix("##") {
                let value = line.dropFirst("enabled=".count)
                    .trimmingCharacters(in: .whitespaces)
                    .lowercased()
                return !["0", "false", "no", "off", "disabled"].contains(value)
            }
        }
        return true
    }

    // MARK: - 用户 Token（[Service] user_token）

    private static var configURL: URL? {
        TaroMeshAppGroup.container()?.appendingPathComponent("config.ini")
    }

    /// 读取已保存的用户 Token（未登录为空串）。
    static func storedUserToken() -> String {
        guard let url = configURL,
              let text = try? String(contentsOf: url, encoding: .utf8) else { return "" }
        var inService = false
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(raw).trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("[") {
                inService = line.lowercased() == "[service]"
                continue
            }
            if inService, line.hasPrefix("user_token=") {
                return String(line.dropFirst("user_token=".count))
                    .trimmingCharacters(in: .whitespaces)
            }
        }
        return ""
    }

    /// 写入/清除用户 Token（与 macOS 的 save_user_token 等价）。
    static func setUserToken(_ token: String) {
        guard let url = configURL else { return }
        let text = (try? String(contentsOf: url, encoding: .utf8)) ?? ""
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var inService = false
        var replaced = false
        for index in lines.indices {
            let trimmed = lines[index].trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("[") {
                inService = trimmed.lowercased() == "[service]"
                continue
            }
            if inService, trimmed.hasPrefix("user_token="), !trimmed.hasPrefix("##") {
                lines[index] = "user_token=\(token)"
                replaced = true
                break
            }
        }
        if !replaced {
            // 没有 user_token= 行：插到 [Service] 段落下。
            if let start = lines.firstIndex(where: {
                $0.trimmingCharacters(in: .whitespaces).lowercased() == "[service]"
            }) {
                lines.insert("user_token=\(token)", at: start + 1)
            } else {
                lines.append("[Service]")
                lines.append("user_token=\(token)")
            }
        }
        try? lines.joined(separator: "\n").write(to: url, atomically: true, encoding: .utf8)
    }

    /// 清空 [Gui] node_id（配合删除 identity 库可让服务端重新分配 Peer ID）。
    static func clearNodeId() {
        guard let url = configURL else { return }
        let text = (try? String(contentsOf: url, encoding: .utf8)) ?? ""
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var inGui = false
        var replaced = false
        for index in lines.indices {
            let trimmed = lines[index].trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("[") {
                inGui = trimmed.lowercased() == "[gui]"
                continue
            }
            if inGui, trimmed.hasPrefix("node_id=") {
                lines[index] = "node_id="
                replaced = true
                break
            }
        }
        if !replaced {
            if let start = lines.firstIndex(where: {
                $0.trimmingCharacters(in: .whitespaces).lowercased() == "[gui]"
            }) {
                lines.insert("node_id=", at: start + 1)
            }
        }
        try? lines.joined(separator: "\n").write(to: url, atomically: true, encoding: .utf8)
    }

    /// 流式比对两个文件内容（CA 只有 ~1KB，但保持通用、不整载入内存）。
    private static func filesContentEqual(_ a: URL, _ b: URL) -> Bool {
        guard let fa = try? FileHandle(forReadingFrom: a),
              let fb = try? FileHandle(forReadingFrom: b) else { return false }
        defer { try? fa.close(); try? fb.close() }
        let chunk = 8 * 1024
        while true {
            let da = fa.readData(ofLength: chunk)
            let db = fb.readData(ofLength: chunk)
            if da != db { return false }
            if da.isEmpty { return true }
        }
    }

    private static func rewrite(_ text: String, caPath: String) -> String {
        var lines: [String] = []
        var inWireguard = false
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(raw)
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("[") {
                inWireguard = trimmed.lowercased() == "[wireguard]"
            }
            if trimmed.hasPrefix("signal_ca_file=") {
                lines.append("signal_ca_file=\(caPath)")
                continue
            }
            if inWireguard && trimmed.hasPrefix("backend=") {
                lines.append("backend=fd")
                continue
            }
            if inWireguard && trimmed.hasPrefix("mtu=") {
                lines.append("mtu=1280")
                continue
            }
            lines.append(line)
        }
        return lines.joined(separator: "\n")
    }
}
