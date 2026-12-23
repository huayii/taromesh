# macOS 分发签名与公证指南（Developer ID + System Extension）

目标：把 `TaroMesh.app`（内含 `TaroMeshNE.systemextension`）用 **Developer ID**
签名、公证，并能在新机器上正常安装网络扩展。

## 前置条件

- Apple Developer Program 团队，并已为团队启用 Network Extension 能力；
- 钥匙串里有 `Developer ID Application: <Your Name> (<TEAM_ID>)` 证书；
- 已为 `com.taromesh.client` 与 `com.taromesh.client.ne` 创建 Developer ID
  provisioning profile，且包含 Network Extension entitlement
  （`packet-tunnel-provider-systemextension`）；
- Xcode 已登录对应的 Apple ID。

> 关键点：`com.apple.developer.networking.networkextension`、
> `com.apple.developer.system-extension.install`、App Group 都是**受限
> entitlement**，Developer ID 分发时必须在 provisioning profile 里出现，
> 并且 profile 要随 App 一起嵌入（`Contents/embedded.provisionprofile`）。
> Apple Development 的 profile 不能给 Developer ID 签名用。

---

## 1. 开发者后台一次性配置

登录 <https://developer.apple.com/account> → **Certificates, Identifiers & Profiles**。

### 1.1 App Group

Identifiers → **App Groups** → `+`：

- Identifier：`group.com.taromesh`
- Description：`TaroMesh shared container`

### 1.2 App ID（宿主）

Identifiers → **App IDs** → `+` → App（Bundle ID = Explicit）：

- Bundle ID：`com.taromesh.client`
- 勾选 **App Groups** → 选中 `group.com.taromesh`
- 勾选 **Network Extensions**（至少 Packet Tunnel Provider）

> `com.apple.developer.system-extension.install` 不需要单独的开关，只要
> 用 Developer ID 签名并在 profile 中包含即可；如果后台提示需要
> “System Extension”能力，按提示开启。

### 1.3 App ID（System Extension）

Identifiers → **App IDs** → `+` → App（Bundle ID = Explicit）：

- Bundle ID：`com.taromesh.client.ne`
- 勾选 **App Groups** → `group.com.taromesh`
- 勾选 **Network Extensions** → Packet Tunnel Provider

### 1.4 Developer ID provisioning profiles

Profiles → `+` → **Distribution → Developer ID**：

1. App ID：`com.taromesh.client` → 选 `Developer ID Application: <Your Name>
   (<TEAM_ID>)` → Generate → Download（命名如 `TaroMeshClient.provisionprofile`）。
2. App ID：`com.taromesh.client.ne` → 同一个证书 → Generate → Download
   （命名如 `TaroMeshNE.provisionprofile`）。

下载后双击安装（会落到
`~/Library/MobileDevice/Provisioning Profiles/`），或者把 `.provisionprofile`
文件放到 `~/taromesh-profiles/` 供打包脚本直接使用（推荐，路径可控）。

验证 profile 内容：

```bash
security cms -D -i ~/taromesh-profiles/TaroMeshNE.provisionprofile > /tmp/ne.plist
/usr/libexec/PlistBuddy -c "Print :Name" /tmp/ne.plist
/usr/libexec/PlistBuddy -c "Print :Entitlements:com.apple.developer.networking.networkextension" /tmp/ne.plist
/usr/libexec/PlistBuddy -c "Print :Entitlements:application-identifier" /tmp/ne.plist
```

应看到 `packet-tunnel-provider-systemextension` 和
`<TEAM_ID>.com.taromesh.client.ne`。

> 系统扩展（`SYSX`）的 Network Extension entitlement 值是
> **`packet-tunnel-provider-systemextension`**，不是
> `packet-tunnel-provider`；`scripts/package.macos.sh` 按前者签名。

---

## 2. 公证凭据（一次性）

任选一种。

### 2.1 App 专用密码（最简单）

1. <https://appleid.apple.com> → 登录 → **App 专用密码** → 生成
   （名称如 `taromesh-notary`），得到形如 `abcd-efgh-ijkl-mnop` 的密码。
2. 在 Mac 上存入钥匙串（**不要**把密码写进仓库/日志）：

   ```bash
   xcrun notarytool store-credentials taromesh-notary \
     --apple-id <your-apple-id@example.com> \
     --team-id <TEAM_ID> \
     --password 'abcd-efgh-ijkl-mnop'
   ```

### 2.2 API Key（CI 推荐）

App Store Connect → Users and Access → Integrations → App Store Connect API →
生成 Key（`.p8` 只可下载一次），然后：

```bash
xcrun notarytool store-credentials taromesh-notary \
  --key /path/AuthKey_XXXX.p8 --key-id XXXX --issuer <issuer-uuid>
```

---

## 3. 打包 / 签名 / 公证

在 Mac 上（源码在 `~/taromesh-macos`，已跑过 release 构建）：

```bash
cd ~/taromesh-macos
TAROMESH_NE_PROFILE_FILE=$HOME/taromesh-profiles/TaroMeshNE.provisionprofile \
TAROMESH_APP_PROFILE_FILE=$HOME/taromesh-profiles/TaroMeshClient.provisionprofile \
TAROMESH_NOTARY_PROFILE=taromesh-notary \
TAROMESH_SIGNAL_URL=wss://192.0.2.5:8081/ws \
bash scripts/package.macos.sh
```

产物：`~/taromesh-dist/TaroMesh.app` 和 `~/taromesh-dist/TaroMesh-<时间戳>.zip`。

脚本内部顺序（与 Apple 要求一致，由内到外）：

1. `xcodebuild ... CODE_SIGNING_ALLOWED=NO` 编译 NE；
2. 给 NE 嵌入 profile，用 Developer ID + `TaroMeshNE.entitlements` 签名；
3. 组装 Rust 二进制 / config / CA；
4. 给宿主 App 嵌入 profile，用 Developer ID + `TaroMeshApp.entitlements` 签名；
5. `ditto` 打 zip → `notarytool submit --wait` → `stapler staple`。

---

## 4. 验证

```bash
codesign --verify --deep --strict --verbose=2 ~/taromesh-dist/TaroMesh.app
spctl -a -vv --type execute ~/taromesh-dist/TaroMesh.app
xcrun stapler validate ~/taromesh-dist/TaroMesh.app
systemextensionsctl list | grep com.taromesh.client.ne
```

- `spctl` 应输出 `accepted`、`source=Notarized Developer ID`；
- NE 安装后 `systemextensionsctl list` 应为 `activated enabled`。

---

## 5. 常见问题

| 现象 | 原因/处理 |
|---|---|
| `No profiles for 'com.taromesh.client.ne'` | 还没创建 1.4 的 Developer ID profile，或 Xcode 团队选错 |
| `code object is not signed at all` | 用了未签名的 Xcode 产物；必须走 `package.macos.sh` 手动签名 |
| `spctl: rejected` | 未公证，或 hardened runtime/profile 不匹配 |
| NE 安装后不生效 | 系统设置 → 隐私与安全性 → 底部“允许”；或 `systemextensionsctl developer on` 仅用于开发 |
| 公证报 `Invalid` | 检查两个 profile 的 App ID/证书、entitlements 是否超出 profile、是否带 `--timestamp`、hardened runtime 是否开启 |
| 换签名/重装后 RDP 被控失效 | TCC 按签名身份记忆，需要在系统设置里重新授权“屏幕录制/辅助功能” |

---

## 6. 本轮与后续

- 本轮已把 `ios/xcode/project.yml` 固定为 `DEVELOPMENT_TEAM=<TEAM_ID>`、
  `ENABLE_HARDENED_RUNTIME=YES`、链接 `target/release/libclient.a`；
- `scripts/package.macos.sh` 是唯一打分发包的入口；
- 仍需做：在后台创建 1.2–1.4 的 App ID/profile；以及把
  `OSSystemExtensionRequest` 激活调用接进 Tauri（当前可用 Xcode 的
  `TaroMeshHost.app` 做一次激活验证）。
- **已创建 profile**（2026-11-12）：`~/taromesh-profiles/TaroMeshClient.provisionprofile`
  与 `TaroMeshNE.provisionprofile`；Developer ID 签名已通过。
- **2026-12-23 修复**：已在 App ID `com.taromesh.client` 启用
  `SYSTEM_EXTENSION_INSTALL` capability，并重新生成两份 Developer ID
  provisioning profile（`TaroMeshClientDevID20261223` /
  `TaroMeshNEDevID20261223`）。分发版恢复为真正的
  `TaroMeshNE.systemextension`（`CFBundlePackageType=SYSX`，`main.swift`
  调用 `NEProvider.startSystemExtensionMode()`），宿主 App 带
  `com.apple.developer.system-extension.install` entitlement。
  旧版 App Extension（`.appex`）+ `packet-tunnel-provider-systemextension`
  profile 的组合会被系统拒绝加载，表现为界面一直“网络扩展启动中/重新连接中”。
