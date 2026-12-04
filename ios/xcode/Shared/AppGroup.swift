import Foundation

/// App Group 共享容器：NE 与宿主 App 共用 config.ini、IPC socket 与数据目录。
enum TaroMeshAppGroup {
    static let identifier = "group.com.taromesh"

    static func container() -> URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: identifier)
    }

    /// 共享配置文件（config.ini）。
    static var configURL: URL? {
        container()?.appendingPathComponent("config.ini")
    }

    /// IPC Unix 域套接字（宿主 App ↔ NE 内的 Rust 核心）。
    static var socketPath: String? {
        container()?.appendingPathComponent("taromesh-ipc.sock").path
    }

    /// 共享数据目录（SQLite / 身份库 / 日志）。
    static var dataDir: URL? {
        container()?.appendingPathComponent("data", isDirectory: true)
    }

    /// 确保共享容器与数据目录存在。
    static func prepare() {
        if let data = dataDir {
            try? FileManager.default.createDirectory(at: data, withIntermediateDirectories: true)
        }
    }
}
