//  UpdateManager.swift

import Foundation
import UIKit

enum UpdateManager {
    struct CheckResult {
        let available: Bool
        let version: String?
        let url: String?
        let notes: String?
        let mandatory: Bool
        let message: String?
        let isError: Bool
    }

    /// 官网地址默认值（与 Rust `DEFAULT_WEBSITE_URL` 一致）。
    static let defaultWebsiteURL = "https://www.taromesh.com"

    /// 官方更新入口默认地址（与 Rust `DEFAULT_UPDATE_BASE_URL` 一致）。
    static let defaultBaseURL = "https://update.taromesh.com"

    /// 查询更新；失败不抛异常，在 `message`/`isError` 里说明原因。
    static func check() async -> CheckResult {
        guard let base = resolveBaseURL() else {
            return CheckResult(
                available: false, version: nil, url: nil, notes: nil,
                mandatory: false,
                message: L10n.t("No update URL configured"), isError: true
            )
        }
        let trimmed = base.hasSuffix("/") ? String(base.dropLast()) : base
        var components = URLComponents(string: "\(trimmed)/api/v1/update/check")
        let current = currentVersion()
        components?.queryItems = [
            URLQueryItem(name: "platform", value: "ios"),
            URLQueryItem(name: "arch", value: "arm64"),
            URLQueryItem(name: "channel", value: "stable"),
            URLQueryItem(name: "current_version", value: current),
            URLQueryItem(name: "install_kind", value: "store"),
            URLQueryItem(name: "variant", value: "link"),
        ]
        guard let url = components?.url else {
            return CheckResult(
                available: false, version: nil, url: nil, notes: nil,
                mandatory: false,
                message: L10n.t("Update check error: {error}", ["error": "invalid URL"]),
                isError: true
            )
        }
        do {
            let (data, response) = try await URLSession.shared.data(from: url)
            if let http = response as? HTTPURLResponse, !(200..<300).contains(http.statusCode) {
                return CheckResult(
                    available: false, version: nil, url: nil, notes: nil,
                    mandatory: false,
                    message: L10n.t("Update check failed: HTTP {code}", ["code": http.statusCode]),
                    isError: true
                )
            }
            guard let object = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                return CheckResult(
                    available: false, version: nil, url: nil, notes: nil,
                    mandatory: false,
                    message: L10n.t("Update check error: {error}", ["error": "invalid JSON"]),
                    isError: true
                )
            }
            let available = object["update_available"] as? Bool ?? false
            if !available {
                return CheckResult(
                    available: false, version: nil, url: nil, notes: nil,
                    mandatory: false,
                    message: L10n.t("You're up to date"), isError: false
                )
            }
            let rawURL = (object["url"] as? String ?? "").trimmingCharacters(in: .whitespaces)
            var resolvedURL: String? = nil
            if !rawURL.isEmpty {
                if rawURL.hasPrefix("http://") || rawURL.hasPrefix("https://") {
                    resolvedURL = rawURL
                } else if rawURL.hasPrefix("/") {
                    resolvedURL = trimmed + rawURL
                } else {
                    resolvedURL = trimmed + "/" + rawURL
                }
            }
            let minVersion = (object["min_version"] as? String)?.trimmingCharacters(in: .whitespaces)
            let mandatory: Bool
            if let explicit = object["mandatory"] as? Bool {
                mandatory = explicit
            } else {
                mandatory = isMandatoryVersion(current: current, minVersion: minVersion)
            }
            return CheckResult(
                available: true,
                version: object["latest_version"] as? String,
                url: resolvedURL,
                notes: object["notes"] as? String,
                mandatory: mandatory,
                message: nil,
                isError: false
            )
        } catch {
            return CheckResult(
                available: false, version: nil, url: nil, notes: nil,
                mandatory: false,
                message: L10n.t("Update check error: {error}", ["error": error.localizedDescription]),
                isError: true
            )
        }
    }

    /// 解析更新基地址（env > auto_update_url > 官方更新入口）。
    static func resolveBaseURL() -> String? {
        if let env = ProcessInfo.processInfo.environment["TAROMESH_AUTO_UPDATE"]?
            .trimmingCharacters(in: .whitespaces), !env.isEmpty {
            return env
        }
        if var configured = serviceValue("auto_update_url")?
            .trimmingCharacters(in: .whitespaces), !configured.isEmpty {
            while configured.hasSuffix("/") { configured.removeLast() }
            // 存量配置里的旧默认地址视同未配置，迁移到新的 update 子域。
            if configured.lowercased() != "https://www.taromesh.com" {
                return configured
            }
        }
        return defaultBaseURL
    }

    // MARK: - 官网 / 下载页

    /// 官网地址：环境变量 `TAROMESH_WEBSITE_URL` > `[Service] website_url` > 默认。
    static func resolveWebsiteURL() -> String {
        var chosen = ""
        if let env = ProcessInfo.processInfo.environment["TAROMESH_WEBSITE_URL"]?
            .trimmingCharacters(in: .whitespaces), !env.isEmpty {
            chosen = env
        } else if let configured = serviceValue("website_url"), !configured.isEmpty {
            chosen = configured
        } else {
            chosen = defaultWebsiteURL
        }
        while chosen.hasSuffix("/") { chosen.removeLast() }
        return chosen.isEmpty ? defaultWebsiteURL : chosen
    }

    /// 官网「下载客户端」二级页面地址。
    static func downloadPageURL() -> String {
        resolveWebsiteURL() + "/download"
    }

    /// 用系统默认浏览器打开 http(s) 链接。
    @discardableResult
    static func openURL(_ string: String) -> Bool {
        let target = string.trimmingCharacters(in: .whitespaces)
        guard let url = URL(string: target),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https" else {
            return false
        }
        DispatchQueue.main.async {
            UIApplication.shared.open(url, options: [:], completionHandler: nil)
        }
        return true
    }

    @discardableResult
    static func openWebsite() -> Bool {
        openURL(resolveWebsiteURL())
    }

    @discardableResult
    static func openDownloadPage() -> Bool {
        openURL(downloadPageURL())
    }

    /// 更新跳转地址：清单里的链接优先（App Store / 下载），缺失时回落官网下载页。
    static func updateTargetURL(_ result: CheckResult) -> String {
        if let url = result.url, !url.isEmpty {
            return url
        }
        return downloadPageURL()
    }

    // MARK: - 版本比较（与 Rust `common::version_compare` 一致）

    /// 语义版本比较（`major.minor.patch[-pre][+build]`），返回 -1 / 0 / 1。
    static func compareVersions(_ a: String, _ b: String) -> Int {
        func split(_ value: String) -> (String, String?) {
            let trimmed = value.trimmingCharacters(in: .whitespaces)
            let noBuild = trimmed.split(separator: "+", maxSplits: 1).first.map(String.init) ?? trimmed
            if let dash = noBuild.firstIndex(of: "-") {
                let core = String(noBuild[..<dash])
                let pre = String(noBuild[noBuild.index(after: dash)...])
                return (core, pre)
            }
            return (noBuild, nil)
        }
        func segments(_ core: String) -> [Int64] {
            core.split(separator: ".").map { part in
                let digits = part.prefix { $0.isNumber }
                return Int64(digits) ?? 0
            }
        }
        let (aCore, aPre) = split(a)
        let (bCore, bPre) = split(b)
        let aSegments = segments(aCore)
        let bSegments = segments(bCore)
        let length = max(aSegments.count, bSegments.count)
        for index in 0..<length {
            let x = index < aSegments.count ? aSegments[index] : 0
            let y = index < bSegments.count ? bSegments[index] : 0
            if x != y { return x < y ? -1 : 1 }
        }
        switch (aPre, bPre) {
        case (nil, nil): return 0
        case (nil, _): return 1
        case (_, nil): return -1
        case (let x?, let y?): return x < y ? -1 : (x > y ? 1 : 0)
        }
    }

    /// 当前版本是否低于最低要求版本（必须强制更新）。
    static func isMandatoryVersion(current: String, minVersion: String?) -> Bool {
        let min = (minVersion ?? "").trimmingCharacters(in: .whitespaces)
        if min.isEmpty { return false }
        return compareVersions(current, min) < 0
    }

    private static func currentVersion() -> String {
        Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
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
        // 运行期配置（App Group）优先于包内模板：用户修改 website_url /
        // auto_update_url 会写进 App Group 的 config.ini，不能被包内默认值盖住。
        var urls: [URL] = []
        if let shared = TaroMeshAppGroup.configURL {
            urls.append(shared)
        }
        if let bundled = Bundle.main.url(forResource: "config", withExtension: "ini") {
            urls.append(bundled)
        }
        return urls
    }
}
