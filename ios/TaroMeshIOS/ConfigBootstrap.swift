//  ConfigBootstrap.swift
import Foundation

enum ConfigBootstrap {
    /// 幂等：任何地方（启动、连接前）都可以调用。
    static func prepare() {
        guard let container = TaroMeshAppGroup.container() else { return }
        let fm = FileManager.default
        let certsDir = container.appendingPathComponent("certs", isDirectory: true)
        try? fm.createDirectory(at: certsDir, withIntermediateDirectories: true)

        // CA：随 App 包分发，写入 App Group 容器。已存在则做内容比对：
        // 重新签发/轮换证书后升级 App，旧 CA 若不刷新，信令 wss 握手会报
        // "certificate not valid yet / expired"（iOS 真机复现过）。
        // 用 Data.write(.atomic) 先写临时文件再替换，避免 remove+copy 期间
        // 宿主 App 的并发 prepare() 或 NE 读到一个缺失/半截的 CA。
        if let bundledCA = Bundle.main.url(forResource: "dev-ca", withExtension: "crt") {
            let destination = certsDir.appendingPathComponent("dev-ca.crt")
            if let bytes = try? Data(contentsOf: bundledCA), !bytes.isEmpty {
                let current = try? Data(contentsOf: destination)
                if current != bytes {
                    try? bytes.write(to: destination, options: .atomic)
                }
            }
        }

        let configURL = container.appendingPathComponent("config.ini")
        guard let bundled = Bundle.main.url(forResource: "config", withExtension: "ini"),
              let text = try? String(contentsOf: bundled, encoding: .utf8)
        else { return }
        let caPath = certsDir.appendingPathComponent("dev-ca.crt").path
        let rewritten = rewrite(text, caPath: caPath)
        guard fm.fileExists(atPath: configURL.path) else {
            try? rewritten.write(to: configURL, atomically: true, encoding: .utf8)
            return
        }
        // 升级迁移：新包可能已更换信令域名/端口，但旧 config.ini 还在用上一版包内
        // 写入的 signal=（守护进程一直 Connection refused）。只同步 [Service] signal=，
        // 保留 user_token / node_id / auto_update_url / control_server_url 等用户态。
        guard let existing = try? String(contentsOf: configURL, encoding: .utf8),
              let migrated = migratedSignal(existing: existing, bundled: rewritten)
        else { return }
        try? migrated.write(to: configURL, atomically: true, encoding: .utf8)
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

    // MARK: - 升级迁移：同步包内 [Service] signal=

    /// 返回把 `bundled` 的 `[Service] signal=` 同步进 `existing` 后的文本；
    /// 已一致或包内没有非空 signal 时返回 nil（不写盘）。
    /// 只改这一行，其余行（注释、顺序、token、node_id 等）原样保留。
    static func migratedSignal(existing: String, bundled: String) -> String? {
        guard let desired = iniValue(bundled, section: "Service", key: "signal"), !desired.isEmpty else {
            return nil
        }
        if iniValue(existing, section: "Service", key: "signal") == desired { return nil }
        var lines = existing.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        var inService = false
        var insertAt: Int?
        for i in lines.indices {
            let trimmed = lines[i].trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("[") && trimmed.hasSuffix("]") {
                inService = trimmed.lowercased() == "[service]"
                if inService { insertAt = i + 1 }
                continue
            }
            guard inService, !trimmed.hasPrefix("#"), let eq = trimmed.firstIndex(of: "=") else { continue }
            if trimmed[..<eq].trimmingCharacters(in: .whitespaces).lowercased() == "signal" {
                let indent = String(lines[i].prefix { $0 == " " || $0 == "\t" })
                lines[i] = "\(indent)signal=\(desired)"
                return lines.joined(separator: "\n")
            }
        }
        if let insertAt {
            lines.insert("signal=\(desired)", at: insertAt)
        } else {
            if lines.last?.isEmpty == true { lines.removeLast() }
            lines.append("[Service]")
            lines.append("signal=\(desired)")
            lines.append("")
        }
        return lines.joined(separator: "\n")
    }

    /// 读取 INI 指定段里的 key 值（忽略注释与其它段），不存在返回 nil。
    static func iniValue(_ text: String, section: String, key: String) -> String? {
        var current = ""
        let wanted = "[\(section.lowercased())]"
        for raw in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = String(raw).trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("[") && line.hasSuffix("]") {
                current = line.lowercased()
                continue
            }
            guard current == wanted, !line.hasPrefix("#"), let eq = line.firstIndex(of: "=") else { continue }
            if line[..<eq].trimmingCharacters(in: .whitespaces).lowercased() == key.lowercased() {
                return line[line.index(after: eq)...].trimmingCharacters(in: .whitespaces)
            }
        }
        return nil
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
