//  IpcClient.swift
import Foundation
import Darwin

enum IpcError: LocalizedError {
    case unavailable(String)
    case timeout
    case closed
    case rejected(String)
    case malformed(String)

    var errorDescription: String? {
        switch self {
        case .unavailable(let message):
            return L10n.t("Backend service unavailable: {reason}", ["reason": message])
        case .timeout: return L10n.t("Timed out waiting for the IPC response")
        case .closed: return L10n.t("IPC connection closed")
        case .rejected(let message): return message
        case .malformed(let message):
            return L10n.t("Malformed IPC response: {reason}", ["reason": message])
        }
    }
}

final class IpcClient {
    static let shared = IpcClient()
    private let explicitSocketPath: String?

    init(socketPath: String? = nil) {
        self.explicitSocketPath = socketPath
    }

    /// 单帧上限（与 Rust 端一致：8 MiB）。
    private static let maxFrame = 8 * 1024 * 1024

    /// 执行一条命令并返回 payload。
    func call(_ command: [String: Any], timeout: TimeInterval = 20) async throws -> Any {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                do {
                    let payload = try self.callSync(command, timeout: timeout)
                    continuation.resume(returning: payload)
                } catch {
                    continuation.resume(throwing: error)
                }
            }
        }
    }

    // MARK: - 同步实现（在后台线程执行）

    private func callSync(_ command: [String: Any], timeout: TimeInterval) throws -> Any {
        guard let path = explicitSocketPath ?? TaroMeshAppGroup.socketPath else {
            throw IpcError.unavailable(L10n.t("App Group container unavailable (check entitlements)"))
        }
        let fd = try connect(path: path)
        defer { close(fd) }
        try setTimeouts(fd: fd, seconds: timeout)

        // 握手：与 Rust IpcClient 相同，id=1。
        try send(fd: fd, message: ["kind": "request", "id": 1, "cmd": ["cmd": "hello", "version": 1]])
        _ = try waitForResponse(fd: fd, id: 1)

        // 正式命令：id=2。`cmd` 必须是整条命令对象，不能被展开到外层
        try send(fd: fd, message: ["kind": "request", "id": 2, "cmd": command])
        return try waitForResponse(fd: fd, id: 2)
    }

    private func connect(path: String) throws -> Int32 {
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else {
            throw IpcError.unavailable(L10n.t("Failed to create socket (errno {code})", ["code": errno]))
        }
        var address = sockaddr_un()
        address.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        let capacity = MemoryLayout.size(ofValue: address.sun_path) - 1
        guard bytes.count <= capacity else {
            close(fd)
            throw IpcError.unavailable(L10n.t("Socket path is too long"))
        }
        withUnsafeMutablePointer(to: &address.sun_path) { pointer in
            pointer.withMemoryRebound(to: CChar.self, capacity: capacity + 1) { destination in
                for (index, byte) in bytes.enumerated() {
                    destination[index] = CChar(bitPattern: byte)
                }
                destination[bytes.count] = 0
            }
        }
        let length = socklen_t(MemoryLayout<sockaddr_un>.size)
        let result = withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, length)
            }
        }
        guard result == 0 else {
            let code = errno
            close(fd)
            throw IpcError.unavailable(L10n.t("Failed to connect to {path} (errno {code})", ["path": path, "code": code]))
        }
        return fd
    }

    private func setTimeouts(fd: Int32, seconds: TimeInterval) throws {
        var timeout = timeval(tv_sec: Int(seconds), tv_usec: 0)
        let size = socklen_t(MemoryLayout<timeval>.size)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, size)
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, size)
    }

    // MARK: - 帧读写

    private func send(fd: Int32, message: [String: Any]) throws {
        let body = try JSONSerialization.data(withJSONObject: message)
        guard body.count <= Self.maxFrame else {
            throw IpcError.malformed(L10n.t("Frame too large ({size} bytes)", ["size": body.count]))
        }
        var frame = Data()
        let length = UInt32(body.count).bigEndian
        withUnsafeBytes(of: length) { frame.append(contentsOf: $0) }
        frame.append(body)
        try writeAll(fd: fd, data: frame)
    }

    /// 读到 `id` 匹配的应答，返回 payload；错误应答抛 `.rejected`。
    private func waitForResponse(fd: Int32, id: UInt64) throws -> Any {
        while true {
            let frame = try readFrame(fd: fd)
            guard let object = try JSONSerialization.jsonObject(with: frame) as? [String: Any] else {
                throw IpcError.malformed(L10n.t("Not a JSON object"))
            }
            guard (object["kind"] as? String) == "response" else {
                continue // event / 其它帧与本次调用无关
            }
            guard let responseId = (object["id"] as? NSNumber)?.uint64Value,
                  responseId == id else {
                continue
            }
            if (object["ok"] as? Bool) == true {
                return object["payload"] ?? NSNull()
            }
            throw IpcError.rejected((object["error"] as? String) ?? L10n.t("IPC request failed (no reason given)"))
        }
    }

    private func readFrame(fd: Int32) throws -> Data {
        let header = [UInt8](try readExactly(fd: fd, count: 4))
        let length = (UInt32(header[0]) << 24) | (UInt32(header[1]) << 16)
            | (UInt32(header[2]) << 8) | UInt32(header[3])
        guard length <= Self.maxFrame else {
            throw IpcError.malformed(L10n.t("Invalid frame length: {length}", ["length": length]))
        }
        return try readExactly(fd: fd, count: Int(length))
    }

    private func readExactly(fd: Int32, count: Int) throws -> Data {
        var buffer = [UInt8](repeating: 0, count: count)
        var offset = 0
        while offset < count {
            let read = buffer.withUnsafeMutableBytes { pointer in
                Darwin.read(fd, pointer.baseAddress!.advanced(by: offset), count - offset)
            }
            if read == 0 { throw IpcError.closed }
            if read < 0 {
                let code = errno
                if code == EAGAIN || code == EWOULDBLOCK { throw IpcError.timeout }
                throw IpcError.unavailable(L10n.t("Failed to read IPC (errno {code})", ["code": code]))
            }
            offset += read
        }
        return Data(buffer)
    }

    private func writeAll(fd: Int32, data: Data) throws {
        var offset = 0
        try data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            while offset < data.count {
                let written = Darwin.write(fd, base.advanced(by: offset), data.count - offset)
                if written < 0 {
                    let code = errno
                    if code == EAGAIN || code == EWOULDBLOCK { throw IpcError.timeout }
                    throw IpcError.unavailable(L10n.t("Failed to write IPC (errno {code})", ["code": code]))
                }
                offset += written
            }
        }
    }
}
