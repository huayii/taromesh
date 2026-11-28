//  L10n.swift

import Foundation

enum L10n {
    /// 当前是否中文（进程启动时按系统首选语言确定）。
    static let isZh: Bool = {
        let preferred = Locale.preferredLanguages.first ?? Locale.current.identifier
        return preferred.lowercased().hasPrefix("zh")
    }()

    /// 翻译一条静态文案。
    static func t(_ en: String) -> String {
        isZh ? (zhEntries[en] ?? en) : en
    }

    /// 带占位符的文案：`t("Joined {name}", ["name": name])`。
    static func t(_ en: String, _ vars: [String: Any?]) -> String {
        let template = isZh ? (zhEntries[en] ?? en) : en
        guard !vars.isEmpty else { return template }
        var text = template
        for (key, value) in vars {
            text = text.replacingOccurrences(of: "{\(key)}", with: value.map { "\($0)" } ?? "{\(key)}")
        }
        return text
    }

    private static var zhEntries: [String: String] { L10nZh.entries }
}
