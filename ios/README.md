# TaroMesh iOS / macOS Network Extension

## 目录

- `TaroMeshNE/PacketTunnelProvider.swift`：NE 插件（参考 TaropitsGuard 已验证实现），
  macOS 与 iOS 共用。
- `TaroMeshNE/TaroMesh-Bridging-Header.h`：Rust staticlib 的 FFI 声明。
- `xcode/`：macOS 工程（xcodegen spec `project.yml`，scheme `TaroMeshApp`）。
- `xcode-ios/`：iOS 工程（xcodegen spec `project.yml`，scheme `TaroMeshIOS`）。
- `TaroMeshIOS/`：iOS 容器 App（SwiftUI，功能见“当前状态”）：
  `TunnelController`（NETunnelProviderManager）、`ConfigBootstrap`（config/CA/
  token 引导）、`MeshController`（组网 ID/加入/成员/速率）、`RdpSession`（控制端
  协议）、`H264Decoder`、`AudioPlayer`、`FileTransfer`、`AccountView`（登录/品牌）、
  `SettingsView`、`DiagnosticsView`。

## 启动链路

1. 宿主 App 通过 `NETunnelProviderManager` 保存协议配置并 `startVPNTunnel`
   （macOS：client-gui 的 `ne_start`；iOS：`TunnelController.connect`）。
2. NE 的 `startTunnel`：先用 FAKE 参数 `setTunnelNetworkSettings` —— 只有这一步成功、
   系统建好 utun 之后，`getpeername + CTLIOCGINFO` 才能扫到 `com.apple.net.utun_control`
   的真实 fd（KVC 兜底）；随后立刻 `completionHandler(nil)` 解除 iOS Watchdog 超时。
3. NE 调用 `taromesh_ios_start(fd, mtu, config_path)`（Rust staticlib，crates/client/ios_ffi.rs）：
   Rust 侧把 fd 交给 FdTun 做 raw read/write（与原生 WireGuard 同性能，不走
   NEPacketTunnelFlow），然后运行完整守护进程（信令 + 组网 + 代理 + IPC）。
4. 真实 WireGuard 配置到达后（App Group 共享 config.ini / providerConfiguration），
   NE 再次 `setTunnelNetworkSettings` 更新路由/DNS（updateNetworkSettings）。

## 关键约定

- App Group：`group.com.taromesh`（宿主与 NE 共享 config.ini / IPC / 数据目录）。
- NE bundle id：`com.taromesh.client.ne`；宿主 App：`com.taromesh.client`
  （iOS 需要在门户为这两个 App ID 开启 Network Extension + App Groups）。
- MTU：1280；Darwin utun 的 4 字节地址族头在 `fd_tun.rs` 里处理。
- Rust 依赖：iOS 构建不带 `rdp/host`（**只做远程控制端，不做被控**）与
  `gotatun/tun`；`nix` 已 vendored（见 `vendor/nix/PATCH-iOS.md`）。
- iOS 资源（`TaroMeshIOS/Resources/config.ini`、`certs/dev-ca.crt`）是生成物，
  由 `scripts/prepare-ios-resources.sh` 生成，构建后复制进 App 包。

## 构建

```bash
# 开发机（Windows/Linux）一键：同步 + 模拟器 Release 构建 + 回传 .app
bash scripts/build.ios.sh
pwsh -File scripts/build.ps1 -Platform ios         # 等价入口

# 构建 + 自动装到模拟器并截图
bash scripts/build.ios.sh --install
pwsh -File scripts/build.ps1 -Platform ios -Install

# 真机构建（需要 iOS Development profile；在 Xcode 里 Run 安装到真机）
bash scripts/build.ios.sh --device
pwsh -File scripts/build.ps1 -Platform ios -Device

# 只检查工具链
bash scripts/build.ios.sh --check-only
```

### 上架 / TestFlight / 备案双版本打包

上架和备案需要**已签名的分发 .ipa**（不是模拟器 .app）。用 `scripts/package-ios-ipa.sh`
（SSH 驱动 Mac）一次产出两个同 Bundle ID、同分发证书的 .ipa：

```bash
# 两个版本都出（testflight + filing），并自动生成备案信息报告
bash scripts/package-ios-ipa.sh

# 只出备案版（信令 wss://signal.example.com/ws）/ 只出 TestFlight 版（signal.example.com）
bash scripts/package-ios-ipa.sh --filing
bash scripts/package-ios-ipa.sh --testflight

# SSH 构建需要解锁钥匙串（否则 CodeSign 报 errSecInternalComponent）
TAROMESH_KEYCHAIN_PASSWORD=<mac-login-pw> bash scripts/package-ios-ipa.sh --filing --skip-lib
```

- 产物：`artifacts/ios/release/TaroMeshIOS-{testflight-signal.example.com,filing-ws.taromesh.com}.ipa`；
- 流程：`xcodebuild archive`（自动签名）→ `-exportArchive`（app-store-connect，自动生成
  Apple Distribution 证书 + App Store 描述文件并重签）。**不要**在 archive 直接指定
  `CODE_SIGN_IDENTITY="Apple Distribution"`（会报 conflicting provisioning）。
- 两个版本仅包内 `config.ini` 的 `signal=` 不同，由 `TAROMESH_SIGNAL_URL` 注入；无需改代码。
- 备案信息：`pwsh -File scripts/app-filing-info-ios.ps1 -Ipa <filing.ipa>`（解析
  `embedded.mobileprovision` 得到 Bundle ID / 公钥 / 证书 SHA-1 / 域名）。腾讯云等 iOS 备案的
  「签名 MD5」填**证书 SHA-1**（16 进制），参考 <https://cloud.tencent.com/document/product/243/97789>。
- 设备版 Rust 静态库：脚本会自动检测并在缺失时 `PLATFORM_NAME=iphoneos CURRENT_ARCH=arm64`
  编译 `scripts/build-ios-lib.sh`（首次约 10-20 分钟）。

Xcode 本地：

```bash
cd ios/xcode-ios && xcodegen generate && open TaroMeshIOS.xcodeproj
# scheme TaroMeshIOS → Cmd+B（Release）
```

构建链路：

- `scripts/prepare-ios-resources.sh` 生成 config.ini + 复制开发 CA；
- `scripts/build-ios-lib.sh` 按 `PLATFORM_NAME/CURRENT_ARCH` 选择 Rust triple
  （`aarch64-apple-ios` / `x86_64-apple-ios` / `aarch64-apple-ios-sim`），
  产物固定为 `target/ios-lib/libclient.a`；
- Xcode 的 pre-build 阶段自动调用上面两个脚本，因此 Xcode 里 Cmd+B 也能
  自包含地完成 Rust 静态库构建。

## 账号与品牌（iOS）

- 登录/切换账号：`AccountView` 走 IPC `login_user` / `bind_user`；品牌信息
  （名称/邮箱/电话/Logo）来自 `branding`，失败会自动重试。
- **不要清 token 退出登录**：peer 已绑定用户时，清掉 `[Service] user_token`
  会让守护进程永久停在“正在启动”。页面提供两种自救：
  - 「手动绑定 Token」：从其它设备的 `config.ini` 复制 `user_token` 粘贴恢复；
  - 「重置本机身份」：清 `node_id` + 本端身份，由服务端重新分配 Peer ID
    （组网 ID 会变化，需要重新加入组网）。
- 调试钩子（仅调试构建）：`TAROMESH_AUTO_LOGIN="账号:密码"`、
  `TAROMESH_AUTO_REFRESH_ACCOUNT=1`、`TAROMESH_BANDWIDTH=1`（后台时关闭速率反馈）。

## 当前状态

- [x] `cargo check -p client --lib --target aarch64-apple-ios` 通过
      （仅 fd 后端；RDP 仅 controller）。
- [x] iOS Xcode 工程 + 容器 App + NE appex + 构建脚本。
- [x] 诊断页（`DiagnosticsView`）：IPC `status`（peer id / 公网 IP / 虚拟 IP /
      WireGuard 状态）、App Group 文件大小、NE 日志尾部与一键导出。
      依赖 `IpcClient`（4 字节大端长度 + JSON，与 crates/ipc 一致）。
- [x] 远程桌面控制端 UI（`RemoteDesktopView` / `RdpSession`）：
      9 位 ID + 密码 → IPC `rdp_connect` → 本地网关 WebSocket →
      解码 `RFV1` JPEG 帧渲染；单指移动/点击（左/右键切换）、双指滚动、
      快捷键条（Esc/Tab/Enter/退格/方向键/修饰键）、系统键盘逐字发送。
- [x] 协议链路在 macOS 上做过端到端验证（同一份 daemon/gateway 代码）：
      IPC `rdp_connect` → `ws://127.0.0.1:.../rdp/...` 101 → `RFV1` JPEG 帧
      （1920×1080）→ 发送 `mouse_move` 控制事件成功。
- [x] 组网：本机 9 位 ID/密码、一键加入、成员列表/历史、实时速率、退出组网。
- [x] 远程桌面控制端：9 位 ID + 密码、JPEG/H.264 解码、触屏鼠标（左/右键、
      双指滚动）、快捷键条、系统键盘输入、剪贴板文本。
- [x] 账号/品牌、设置、诊断（IPC 状态 / App Group 文件 / NE 日志导出）。
- [x] 音频播放、文件传输（保存到 Documents，「文件」App 可见）。
- [x] **真机验证（iPad）**：重置身份 → 注册（peer a20012）→ testuser1 登录成功，
      VPN 正常（VIP 100.115.178.2），品牌信息拉取成功（name/email/phone/logo）。
- [ ] 后续：被控端（iOS 不做）、文件剪贴板、更完善的 H.264 能力协商。
