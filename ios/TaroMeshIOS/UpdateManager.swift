//  UpdateManager.swift

import Foundation
import UIKit

enum UpdateManager {
    struct CheckResult {
        let available: Bool
        let version: String?
        let url: String?
        let notes: String?
    }

    /// 查询更新；未配置更新地址时返回 nil。
    static func check() async -> CheckResult? {
        guard let base = resolveBaseURL() else { return nil }
        let trimmed = base.hasSuffix("/") ? String(base.dropLast()) : base
        var components = URLComponents(string: "\(trimmed)/api/v1/update/check")
        let current = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
        components?.queryItems = [
            URLQueryItem(name: "platform", value: "ios"),
            URLQueryItem(name: "arch", value: "arm64"),
            URLQueryItem(name: "channel", value: "stable"),
            URLQueryItem(name: "current_version", value: current),
        ]
        guard let url = components?.url else { return nil }
        do {
            let (data, _) = try await URLSession.shared.data(from: url)
            guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                return nil
            }
            let available = object["update_available"] as? Bool ?? false
            return CheckResult(
                available: available,
                version: object["latest_version"] as? String,
                url: object["url"] as? String,
                notes: object["notes"] as? String
            )
        } catch {
            return nil
        }
    }

    /// 官方 taromesh-web 对外地址：与 Rust `DEFAULT_UPDATE_BASE_URL` 一致。
    static let defaultBaseURL = "https://www.taromesh.com"

    /// 解析更新基地址（env > auto_update_url > 官方 taromesh-web）。
    static func resolveBaseURL() -> String? {
        if let env = ProcessInfo.processInfo.environment["TAROMESH_AUTO_UPDATE"]?
            .trimmingCharacters(in: .whitespaces), !env.isEmpty {
            return env
        }
        if let configured = serviceValue("auto_update_url"), !configured.isEmpty {
            return configured
        }
        return defaultBaseURL
    }

    /// 读取 config.ini 的 `[Service]` 段里的键（先读包内，再读 App Group）。
    private static func serviceValue(_ key: String) -> String? {
        for url in configURLs() {
            guard let text = try? String(contentsOf: url, encoding: .utf8) else { continue }
            var inService = false
            for rawLine in text.split(separator: "\n") {
                let line = rawLine.trimmingCharacters(in: .whitespaces)
                if line.hasPrefix("[") {
                    inService = line.lowercased() == "[service]"
                    continue
                }
                guard inService, let eq = line.firstIndex(of: "=") else { continue }
                let name = line[..<eq].trimmingCharacters(in: .whitespaces)
                let value = line[line.index(after: eq)...].trimmingCharacters(in: .whitespaces)
                if name == key, !value.isEmpty {
                    return value
                }
            }
        }
        return nil
    }

    private static func configURLs() -> [URL] {
        var urls: [URL] = []
        if let bundled = Bundle.main.url(forResource: "config", withExtension: "ini") {
            urls.append(bundled)
        }
        if let shared = TaroMeshAppGroup.configURL {
            urls.append(shared)
        }
        return urls
    }
}
