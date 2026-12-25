import Foundation

/// ConfigBootstrap 升级迁移自检（在 Mac 上编译真实源码运行，不依赖 XCTest）：
///   xcrun swiftc -o /tmp/taromesh-config-test \
///     ios/xcode/Shared/AppGroup.swift ios/TaroMeshIOS/ConfigBootstrap.swift \
///     ios/tests/ConfigBootstrapTests.swift && /tmp/taromesh-config-test
@main
struct ConfigBootstrapTests {
    static func main() {
        let old = "wss://signal.example.com:8081/ws"
        let new = "wss://ws.taromesh.com/ws"
        let existing = """
        [Service]
        signal=\(old)
        control_server_url=https://self.example
        auto_update_url=https://update.example
        signal_ca_file=/var/mobile/Containers/Shared/AppGroup/x/certs/dev-ca.crt
        user_token=token-abc

        [Wireguard]
        backend=fd
        mtu=1280

        [Gui]
        node_id=a20024

        [Other]
        signal=keep-me
        """
        let bundled = existing
            .replacingOccurrences(of: "signal=\(old)", with: "signal=\(new)")
            .replacingOccurrences(of: "control_server_url=https://self.example", with: "control_server_url=")
            .replacingOccurrences(of: "auto_update_url=https://update.example", with: "auto_update_url=")
            .replacingOccurrences(of: "user_token=token-abc", with: "user_token=")
            .replacingOccurrences(of: "node_id=a20024", with: "node_id=")
            .replacingOccurrences(of: "signal=keep-me", with: "signal=other")

        // 1. 旧信令地址被替换，其余（token/node_id/自建控制面/更新源/CA 绝对路径）原样保留。
        guard let migrated = ConfigBootstrap.migratedSignal(existing: existing, bundled: bundled) else {
            fatalError("legacy signal should be migrated")
        }
        let expected = existing.replacingOccurrences(of: "signal=\(old)", with: "signal=\(new)")
        assert(migrated == expected, "only [Service] signal= should change")
        assert(migrated.contains("user_token=token-abc"))
        assert(migrated.contains("control_server_url=https://self.example"))
        assert(migrated.contains("auto_update_url=https://update.example"))
        assert(migrated.contains("signal=keep-me"))
        assert(migrated.contains("signal_ca_file=/var/mobile/Containers/Shared/AppGroup/x/certs/dev-ca.crt"))

        // 2. 幂等：再迁移一次返回 nil（不写盘）。
        assert(ConfigBootstrap.migratedSignal(existing: migrated, bundled: bundled) == nil, "migration must be idempotent")

        // 3. 缺失 signal= 时插到 [Service] 段首，不跑到文件末尾。
        let missing = "[Service]\nuser_token=token-abc\n\n[Gui]\nnode_id=a20024\n"
        let inserted = ConfigBootstrap.migratedSignal(existing: missing, bundled: "[Service]\nsignal=\(new)\n")
        assert(inserted == "[Service]\nsignal=\(new)\nuser_token=token-abc\n\n[Gui]\nnode_id=a20024\n", "missing signal should be inserted under [Service]")

        // 4. 注释掉的 signal= 不算已有值。
        let commented = "[Service]\n# signal=\(old)\nuser_token=x\n"
        let fixed = ConfigBootstrap.migratedSignal(existing: commented, bundled: "[Service]\nsignal=\(new)\n")
        assert(fixed == "[Service]\nsignal=\(new)\n# signal=\(old)\nuser_token=x\n", "commented signal must not be treated as value")

        // 5. 包内 signal 为空或没有 [Service] 段时不改任何内容。
        assert(ConfigBootstrap.migratedSignal(existing: existing, bundled: "[Service]\nsignal=\n") == nil)
        assert(ConfigBootstrap.migratedSignal(existing: existing, bundled: "[Gui]\nnode_id=\n") == nil)

        print("ConfigBootstrapTests: all checks passed")
    }
}
