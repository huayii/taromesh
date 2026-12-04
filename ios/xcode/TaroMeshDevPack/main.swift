import Foundation

// 这个命令行工具只是 Xcode scheme 的占位 product：真正的工作在
let app = "\(NSHomeDirectory())/taromesh-dist/TaroMesh.app"
guard FileManager.default.fileExists(atPath: app) else {
    FileHandle.standardError.write(
        Data("TaroMesh.app 尚未打包：先在 Xcode 里 Build（Cmd+B）\n".utf8))
    exit(1)
}
let process = Process()
process.executableURL = URL(fileURLWithPath: "/usr/bin/open")
process.arguments = [app]
try process.run()
process.waitUntilExit()
