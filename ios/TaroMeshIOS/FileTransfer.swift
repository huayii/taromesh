//  FileTransfer.swift
import Foundation
import Network
import SwiftUI
import UniformTypeIdentifiers

struct FileEntry: Identifiable, Equatable {
    let path: String
    let name: String
    let isDir: Bool
    let size: Int64
    let modified: Int64
    var id: String { path }
}

enum FileChannelError: LocalizedError {
    case unavailable(String)
    case closed
    case timeout
    case server(String)
    case malformed(String)

    var errorDescription: String? {
        switch self {
        case .unavailable(let message):
            return L10n.t("File channel unavailable: {reason}", ["reason": message])
        case .closed: return L10n.t("File channel disconnected")
        case .timeout: return L10n.t("File operation timed out")
        case .server(let message): return message
        case .malformed(let message):
            return L10n.t("Unexpected file channel response: {reason}", ["reason": message])
        }
    }
}

final class FileChannel {
    private static let chunkSize = 1 << 20

    private let password: String
    private let queue = DispatchQueue(label: "com.taromesh.filechannel")
    private var connection: NWConnection?
    private var buffer = Data()
    private var opened = false
    private var closed = false
    private var openCompletion: ((Error?) -> Void)?
    private var pending: [(Result<[String: Any], Error>) -> Void] = []

    init?(address: String, password: String) {
        let parts = address.split(separator: ":")
        guard parts.count == 2,
              let portValue = UInt16(String(parts[1])),
              let port = NWEndpoint.Port(rawValue: portValue) else { return nil }
        self.password = password
        let connection = NWConnection(host: NWEndpoint.Host(String(parts[0])),
                                      port: port, using: .tcp)
        self.connection = connection
        connection.stateUpdateHandler = { [weak self] state in
            self?.queue.async { self?.handle(state) }
        }
        connection.start(queue: queue)
    }

    // MARK: - 生命周期

    func open(completion: @escaping (Error?) -> Void) {
        queue.async {
            guard !self.closed else {
                completion(FileChannelError.closed)
                return
            }
            if self.opened {
                completion(nil)
                return
            }
            self.openCompletion = completion
        }
    }

    func close() {
        queue.async {
            self.closed = true
            self.connection?.cancel()
            self.connection = nil
            self.failPending(FileChannelError.closed)
            let open = self.openCompletion
            self.openCompletion = nil
            DispatchQueue.main.async { open?(FileChannelError.closed) }
        }
    }

    private func handle(_ state: NWConnection.State) {
        switch state {
        case .ready:
            readMore()
            sendFrame(["version": 1, "password": password,
                       "channel": "file", "client": "taromesh-ios"])
        case .failed(let error):
            failPending(error)
            let open = openCompletion
            openCompletion = nil
            DispatchQueue.main.async { open?(error) }
        case .cancelled:
            failPending(FileChannelError.closed)
            let open = openCompletion
            openCompletion = nil
            DispatchQueue.main.async { open?(FileChannelError.closed) }
        default:
            break
        }
    }

    // MARK: - 请求

    /// 请求（应答按 FIFO 对应）。
    func request(_ request: [String: Any], completion: @escaping (Result<[String: Any], Error>) -> Void) {
        queue.async {
            guard self.opened, !self.closed, self.connection != nil else {
                completion(.failure(FileChannelError.unavailable(L10n.t("Not connected"))))
                return
            }
            self.pending.append(completion)
            self.sendFrame(request)
        }
    }

    /// 同步等待应答，供批量循环使用（在后台线程调用）。
    private func callSync(_ request: [String: Any], timeout: TimeInterval = 60) -> Result<[String: Any], Error> {
        let semaphore = DispatchSemaphore(value: 0)
        var result: Result<[String: Any], Error>?
        self.request(request) { value in
            result = value
            semaphore.signal()
        }
        if semaphore.wait(timeout: .now() + timeout) == .timedOut {
            return .failure(FileChannelError.timeout)
        }
        return result ?? .failure(FileChannelError.timeout)
    }

    private func sendFrame(_ object: [String: Any]) {
        guard let connection,
              let body = try? JSONSerialization.data(withJSONObject: object) else {
            failPending(FileChannelError.malformed(L10n.t("Serialization failed")))
            return
        }
        var frame = Data()
        let length = UInt32(body.count).bigEndian
        withUnsafeBytes(of: length) { frame.append(contentsOf: $0) }
        frame.append(body)
        connection.send(content: frame, completion: .contentProcessed { [weak self] error in
            guard let error else { return }
            self?.queue.async { self?.failPending(error) }
        })
    }

    // MARK: - 接收

    private func readMore() {
        connection?.receive(minimumIncompleteLength: 1, maximumLength: 256 * 1024) {
            [weak self] data, _, isComplete, error in
            self?.queue.async {
                guard let self else { return }
                if let data { self.buffer.append(data) }
                self.drain()
                if let error {
                    self.failPending(error)
                    return
                }
                if isComplete {
                    self.failPending(FileChannelError.closed)
                    return
                }
                if !self.closed { self.readMore() }
            }
        }
    }

    private func drain() {
        while buffer.count >= 4 {
            let header = [UInt8](buffer.prefix(4))
            let length = (UInt32(header[0]) << 24) | (UInt32(header[1]) << 16)
                | (UInt32(header[2]) << 8) | UInt32(header[3])
            guard length <= 16 * 1024 * 1024 else {
                failPending(FileChannelError.malformed(L10n.t("Invalid frame length: {length}", ["length": length])))
                return
            }
            guard buffer.count >= 4 + Int(length) else { return }
            let body = buffer.subdata(in: 4..<(4 + Int(length)))
            buffer.removeFirst(4 + Int(length))
            guard let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any] else {
                continue
            }
            dispatch(object)
        }
    }

    private func dispatch(_ object: [String: Any]) {
        if !opened {
            opened = true
            let completion = openCompletion
            openCompletion = nil
            if let error = Self.serverError(object) {
                DispatchQueue.main.async { completion?(error) }
            } else {
                DispatchQueue.main.async { completion?(nil) }
            }
            return
        }
        guard !pending.isEmpty else { return }
        let completion = pending.removeFirst()
        completion(.success(object))
    }

    private func failPending(_ error: Error) {
        let waiters = pending
        pending.removeAll()
        for waiter in waiters { waiter(.failure(error)) }
    }

    // MARK: - 文件操作

    func list(path: String, completion: @escaping (Result<[FileEntry], Error>) -> Void) {
        request(["type": "list", "path": path]) { result in
            DispatchQueue.main.async {
                switch result {
                case .failure(let error):
                    completion(.failure(error))
                case .success(let object):
                    if let error = Self.serverError(object) {
                        completion(.failure(error))
                        return
                    }
                    let raw = object["entries"] as? [[String: Any]] ?? []
                    completion(.success(raw.compactMap(Self.entry)))
                }
            }
        }
    }

    /// 上传本地文件到远端目录，完成后回调远端正式路径。
    func upload(url: URL, remoteDir: String, progress: @escaping (Double) -> Void,
                completion: @escaping (Result<String, Error>) -> Void) {
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let self else { return }
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            guard let handle = try? FileHandle(forReadingFrom: url) else {
                DispatchQueue.main.async { completion(.failure(FileChannelError.unavailable(L10n.t("Unable to read the local file")))) }
                return
            }
            defer { try? handle.close() }
            let attributes = try? FileManager.default.attributesOfItem(atPath: url.path)
            let total = (attributes?[.size] as? NSNumber)?.int64Value ?? 0
            let name = url.lastPathComponent
            let target = Self.join(remoteDir, name)
            let part = target + ".taromesh-part"

            // 目录已存在时 mkdir 可能报错，忽略；write 会给出真实错误。
            _ = self.callSync(["type": "mkdir", "path": remoteDir])

            var offset: Int64 = 0
            while true {
                let chunk = (try? handle.read(upToCount: Self.chunkSize)) ?? nil
                guard let chunk, !chunk.isEmpty else { break }
                let result = self.callSync([
                    "type": "write", "path": part, "offset": offset,
                    "data": chunk.base64EncodedString(), "truncate": offset == 0,
                ])
                switch result {
                case .failure(let error):
                    _ = self.callSync(["type": "remove", "path": part, "recursive": false])
                    DispatchQueue.main.async { completion(.failure(error)) }
                    return
                case .success(let object):
                    if let error = Self.serverError(object) {
                        _ = self.callSync(["type": "remove", "path": part, "recursive": false])
                        DispatchQueue.main.async { completion(.failure(error)) }
                        return
                    }
                    offset += Int64(chunk.count)
                    let fraction = total > 0 ? Double(offset) / Double(total) : 0
                    DispatchQueue.main.async { progress(min(1, fraction)) }
                }
            }

            let renamed = self.callSync(["type": "rename", "from": part, "to": target])
            DispatchQueue.main.async {
                switch renamed {
                case .failure(let error):
                    completion(.failure(error))
                case .success(let object):
                    if let error = Self.serverError(object) {
                        completion(.failure(error))
                    } else {
                        completion(.success(target))
                    }
                }
            }
        }
    }

    /// 下载远端文件到本地目录。
    func download(path: String, directory: URL, progress: @escaping (Double) -> Void,
                  completion: @escaping (Result<URL, Error>) -> Void) {
        DispatchQueue.global(qos: .utility).async { [weak self] in
            guard let self else { return }
            var total: Int64 = 0
            if case .success(let stat) = self.callSync(["type": "stat", "path": path]),
               let entry = stat["entry"] as? [String: Any],
               let size = (entry["size"] as? NSNumber)?.int64Value {
                total = size
            }
            let name = (path as NSString).lastPathComponent
            let destination = directory.appendingPathComponent(name)
            let part = directory.appendingPathComponent(name + ".taromesh-part")
            FileManager.default.createFile(atPath: part.path, contents: nil)
            guard let handle = try? FileHandle(forWritingTo: part) else {
                DispatchQueue.main.async { completion(.failure(FileChannelError.unavailable(L10n.t("Unable to create the local file")))) }
                return
            }
            defer { try? handle.close() }

            var offset: Int64 = 0
            while true {
                let result = self.callSync([
                    "type": "read", "path": path, "offset": offset, "len": Self.chunkSize,
                ])
                switch result {
                case .failure(let error):
                    try? FileManager.default.removeItem(at: part)
                    DispatchQueue.main.async { completion(.failure(error)) }
                    return
                case .success(let object):
                    if let error = Self.serverError(object) {
                        try? FileManager.default.removeItem(at: part)
                        DispatchQueue.main.async { completion(.failure(error)) }
                        return
                    }
                    guard let encoded = object["data"] as? String,
                          let chunk = Data(base64Encoded: encoded) else {
                        try? FileManager.default.removeItem(at: part)
                        DispatchQueue.main.async {
                            completion(.failure(FileChannelError.malformed(L10n.t("Missing data field"))))
                        }
                        return
                    }
                    if !chunk.isEmpty {
                        try? handle.write(contentsOf: chunk)
                        offset += Int64(chunk.count)
                    }
                    if (object["eof"] as? Bool) == true || chunk.isEmpty { break }
                }
            }
            try? handle.close()
            try? FileManager.default.removeItem(at: destination)
            do {
                try FileManager.default.moveItem(at: part, to: destination)
                DispatchQueue.main.async {
                    progress(1)
                    completion(.success(destination))
                }
            } catch {
                DispatchQueue.main.async { completion(.failure(error)) }
            }
        }
    }

    // MARK: - 工具

    private static func serverError(_ object: [String: Any]) -> Error? {
        guard (object["type"] as? String) == "error" else { return nil }
        return FileChannelError.server((object["message"] as? String) ?? L10n.t("Remote file operation failed"))
    }

    private static func entry(_ raw: [String: Any]) -> FileEntry? {
        guard let path = raw["path"] as? String, let name = raw["name"] as? String else {
            return nil
        }
        return FileEntry(
            path: path,
            name: name,
            isDir: (raw["is_dir"] as? Bool) ?? false,
            size: (raw["size"] as? NSNumber)?.int64Value ?? 0,
            modified: (raw["modified"] as? NSNumber)?.int64Value ?? 0
        )
    }

    private static func join(_ directory: String, _ name: String) -> String {
        if directory.isEmpty { return name }
        return directory.hasSuffix("/") ? directory + name : directory + "/" + name
    }
}

// MARK: - UI

/// 远端共享目录浏览器：浏览 / 下载 / 上传。
struct FileBrowserView: View {
    let session: RdpSession
    @Environment(\.dismiss) private var dismiss

    @State private var channel: FileChannel?
    @State private var path = ""
    @State private var entries: [FileEntry] = []
    @State private var loading = false
    @State private var message: String?
    @State private var importing = false
    @State private var progress: Double?
    @State private var busy = false

    var body: some View {
        NavigationView {
            Group {
                if channel == nil {
                    Text(message ?? L10n.t("File channel not ready (connect to the remote desktop first)"))
                        .foregroundStyle(.secondary)
                        .padding()
                } else {
                    List {
                        if !path.isEmpty {
                            Button {
                                load(parent(of: path))
                            } label: {
                                Label(L10n.t("Up"), systemImage: "arrow.up.left")
                            }
                        }
                        ForEach(entries) { entry in
                            Button {
                                if entry.isDir {
                                    load(entry.path)
                                } else {
                                    download(entry)
                                }
                            } label: {
                                HStack {
                                    Image(systemName: entry.isDir ? "folder" : "doc")
                                        .foregroundStyle(entry.isDir ? Color.accentColor : .secondary)
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(entry.name)
                                        if !entry.isDir {
                                            Text(Self.sizeText(entry.size))
                                                .font(.caption)
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    Spacer()
                                    if !entry.isDir {
                                        Image(systemName: "arrow.down.circle")
                                            .foregroundStyle(.secondary)
                                    }
                                }
                            }
                        }
                    }
                    .overlay {
                        if loading {
                            ProgressView().padding(20)
                                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                        }
                    }
                    .refreshable { load(path) }
                }
            }
            .navigationTitle(path.isEmpty ? L10n.t("Remote files") : (path as NSString).lastPathComponent)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(L10n.t("Close")) { dismiss() }
                }
                ToolbarItem(placement: .primaryAction) {
                    Button {
                        importing = true
                    } label: {
                        Label(L10n.t("Upload"), systemImage: "square.and.arrow.up")
                    }
                    .disabled(channel == nil || busy)
                }
            }
            .safeAreaInset(edge: .bottom) {
                if let progress {
                    VStack(alignment: .leading, spacing: 6) {
                        ProgressView(value: progress)
                        Text(String(format: L10n.t("Transferring %.0f%%"), progress * 100))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .padding()
                    .background(.regularMaterial)
                } else if let message {
                    Text(message)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(10)
                        .background(.regularMaterial)
                }
            }
            .fileImporter(isPresented: $importing, allowedContentTypes: [.item],
                          allowsMultipleSelection: false) { result in
                switch result {
                case .failure(let error):
                    message = error.localizedDescription
                case .success(let urls):
                    if let url = urls.first { upload(url) }
                }
            }
        }
        .navigationViewStyle(.stack)
        .onAppear(perform: start)
        .onDisappear { channel?.close(); channel = nil }
    }

    private func start() {
        guard channel == nil else { return }
        guard let channel = session.makeFileChannel() else {
            message = L10n.t("File channel not ready (connect to the remote desktop first)")
            return
        }
        self.channel = channel
        channel.open { error in
            if let error {
                self.message = error.localizedDescription
                self.channel = nil
                return
            }
            self.load("")
        }
    }

    private func load(_ next: String) {
        guard let channel else { return }
        loading = true
        message = nil
        channel.list(path: next) { result in
            loading = false
            switch result {
            case .failure(let error):
                message = error.localizedDescription
            case .success(let list):
                path = next
                entries = list.sorted {
                    if $0.isDir != $1.isDir { return $0.isDir }
                    return $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending
                }
            }
        }
    }

    private func upload(_ url: URL) {
        guard let channel else { return }
        busy = true
        progress = 0
        message = L10n.t("Uploading {name}…", ["name": url.lastPathComponent])
        channel.upload(url: url, remoteDir: path, progress: { value in
            self.progress = value
            self.message = String(format: L10n.t("Uploading %@… %.0f%%"), url.lastPathComponent, value * 100)
        }) { result in
            busy = false
            progress = nil
            switch result {
            case .failure(let error):
                message = error.localizedDescription
            case .success(let target):
                message = L10n.t("Uploaded to {path}", ["path": target])
                load(path)
            }
        }
    }

    private func download(_ entry: FileEntry) {
        guard let channel else { return }
        guard let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first else {
            message = L10n.t("Unable to access the app documents directory")
            return
        }
        busy = true
        progress = 0
        message = L10n.t("Downloading {name}…", ["name": entry.name])
        channel.download(path: entry.path, directory: documents, progress: { value in
            self.progress = value
        }) { result in
            busy = false
            progress = nil
            switch result {
            case .failure(let error):
                message = error.localizedDescription
            case .success(let url):
                message = L10n.t("Saved to TaroMesh/{name} in the Files app", ["name": url.lastPathComponent])
            }
        }
    }

    private func parent(of path: String) -> String {
        let normalized = path.replacingOccurrences(of: "\\", with: "/")
        guard let index = normalized.lastIndex(of: "/") else { return "" }
        return String(normalized[..<index])
    }

    private static func sizeText(_ size: Int64) -> String {
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        return formatter.string(fromByteCount: size)
    }
}
