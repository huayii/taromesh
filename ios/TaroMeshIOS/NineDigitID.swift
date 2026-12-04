import Foundation

/// 9 位组网 / 远程桌面 ID 的展示格式：每 3 位用空格分隔（ToDesk 风格）。
///
/// 只影响展示；复制、提交、搜索仍然使用不带空格的原始数字串。非 9 位
/// 数字的 ID（例如 6 位 peer_id `a20001`）原样返回，调用方可统一套用。
enum NineDigitID {
    static func display(_ value: String?) -> String {
        let text = (value ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard text.count == 9, text.allSatisfy({ $0.isNumber }) else { return text }
        let chars = Array(text)
        return "\(String(chars[0..<3])) \(String(chars[3..<6])) \(String(chars[6..<9]))"
    }
}
