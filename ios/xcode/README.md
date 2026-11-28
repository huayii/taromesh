# TaroMeshNE Xcode 工程（本地开发用）

> 平台选择：**本地开发用 App Extension（`.appex`）**，宿主 App 嵌入
> `Contents/PlugIns/`；扩展以登录用户身份运行，和 GUI 共享 App Group，
> 不需要 System Extension 审批/开发者模式/SIP，删除 App 即清理。
> **System Extension（`.systemextension`）保留为后续分发路线**（需要
> Developer ID/苹果批准，且 root 扩展与用户 GUI 不能共享 App Group）。
> iOS 同样用 App Extension；共用 `PacketTunnelProvider.swift`，但 iOS 需要
> 单独的 iOS 工程与 iOS 版 Rust staticlib（`taromesh_ios_*` FFI）。

位置（Mac 上）：`~/taromesh-macos/ios/xcode/TaroMeshNE.xcodeproj`
（由 `xcodegen generate` 从 `project.yml` 生成，不要手改 `.xcodeproj`。）

## 1. 两个 scheme

| Scheme | 作用 |
|---|---|
| **TaroMeshApp** | 本地开发主入口：构建 `TaroMeshHost` → `TaroMeshNE`，然后运行 `scripts/package.macos-dev.sh` 组装真正的 Tauri **`TaroMesh.app`**（NE 已内嵌），输出到 `~/taromesh-dist/TaroMesh.app`。 |
| TaroMeshHost | 只构建 NE 宿主 App（`TaroMesh Host` 窗口：启动/停止隧道、IPC 查询）；System Extension 激活按钮仅对后续分发路线有效。 |

在 Xcode 里选 **TaroMeshApp** → **Product → Build（Cmd+B）**。Build 完成后
`~/taromesh-dist/TaroMesh.app` 就是可拖进 `/Applications` 的产物；点 Run 会直接
`open` 这个 App。

- scheme 的 Run/Archive 都是 **Release**；工程的 `ARCHS` 固定为
  `$(NATIVE_ARCH_ACTUAL)`（Rust 静态库只含本机架构），所以 Intel / Apple
  Silicon 都能直接 Cmd+B。
- 从 Xcode 触发时 `package.macos-dev.sh` 会清掉 Xcode 注入的
  `SDKROOT/ARCHS/...`，与远程脚本共用同一份 cargo/Tauri 缓存。
- 与远程 `bash scripts/build.macos-app.sh --dev` 的产物**功能一致**：同样
  嵌入 `TaroMeshNE.appex`、`TaroMeshTray.app`、`taromesh-input`，同样签名与
  `~/taromesh-dist/TaroMesh.app` 输出路径。

## 2. App ID / 能力（developer.apple.com）

团队：`<TEAM_ID>`（`<Your Name>`）。两个 App ID 都需要 **App Groups =
`group.com.taromesh`**。

| App ID | 必需能力 | 说明 |
|---|---|---|
| `com.taromesh.client`（宿主） | **Network Extension（Packet Tunnel）** + App Groups | 用于创建 `NETunnelProviderManager` 配置。本地 App Extension 不需要 System Extension（能力可保留也可去掉）。 |
| `com.taromesh.client.ne`（扩展） | **Network Extension（Packet Tunnel）** + App Groups | 不需要 System Extension 能力。 |

本地开发用 **Apple Development** 证书 + Xcode 自动生成的 development
profile；不需要 Developer ID / 公证，也不需要 Apple 人工批准。

## 3. 机器准备（一次性）

App Extension 不需要 `systemextensionsctl developer on` 或关闭 SIP。
确认钥匙串里有开发证书（Xcode GUI 会话通常已解锁；SSH 构建需要显式解锁）：

```bash
security find-identity -v -p codesigning
# 应包含 "Apple Development: <Your Name> (<TEAM_ID>)"
```

## 4. 构建

### Xcode（推荐日常调试）

```bash
cd ~/taromesh-macos
export PATH=/usr/local/bin:$HOME/.cargo/bin:$PATH
xcodegen generate    # project.yml 改动后执行
open ios/xcode/TaroMeshNE.xcodeproj
# 选 scheme TaroMeshApp → Cmd+B
```

首次构建会编译 Rust release（`libclient.a` + 绿色包二进制）与 Tauri GUI，
耗时较长；之后有增量缓存。

### 远程脚本（开发机 Windows/Linux → Mac）

```bash
# 从项目根目录（开发机）执行；会同步源码、release 构建、Xcode 打包、回传
TAROMESH_KEYCHAIN_PASSWORD=<keychain-password> bash scripts/build.macos-app.sh --dev
```

- `TAROMESH_KEYCHAIN_PASSWORD` 用于 SSH 会话解锁 Mac 的 login keychain；
  在 Xcode GUI 里构建不需要。
- 产物回传到 `artifacts/macos/TaroMesh.app`。

## 5. 安装 / 运行 / 卸载

```bash
# 安装：拖进 /Applications（或命令行）
ditto ~/taromesh-dist/TaroMesh.app /Applications/TaroMesh.app
open /Applications/TaroMesh.app
```

首次启动行为：

1. 把 `Contents/Resources/taromesh/config.ini` 复制到 App Group 容器
   `~/Library/Group Containers/group.com.taromesh/config.ini`，并把
   `[Wireguard] backend` 改为 `fd`、`signal_ca_file` 改为绝对路径、
   MTU 改为 1280；
2. 主进程用 `NETunnelProviderManager` 直接启动
   `Contents/PlugIns/TaroMeshNE.appex`；App Extension 以登录用户身份运行，
   不需要 `OSSystemExtensionRequest` 或系统批准。**第一次创建 VPN 配置会弹
   一次系统授权**（“TaroMesh 想要添加 VPN 配置”），点“允许”即可；之后复用
   同一份配置，不再重复弹（与 WireGuard 官方一致）；只有
   `--ne-deactivate`/卸载删除配置后重新创建才会再次弹。此时 App 仍是常规
   模式（有 Dock），NE 起来后才切菜单栏模式；
3. Rust 核心在 appex 进程里运行，IPC socket / config / 数据都在同一个
   App Group；
4. GUI 与 NE 共用 App Group 里的 config.ini / 数据目录，连接到
   `config.ini` 里的信令（默认 `wss://192.0.2.5:8081/ws`）；
5. NE 就绪后 App 切 `Accessory`：**Dock 图标消失，只留菜单栏图标**
   （WireGuard 风格）。

**菜单栏 / 窗口行为**（与 Windows/Linux 一致：托盘是独立进程）：

- `Contents/Library/LoginItems/TaroMeshTray.app`（bundle id
  `com.taromesh.client.tray`）负责菜单栏图标，GUI 启动时拉起（flock 单实例）。
  菜单：**打开 / 退出**。
  - 打开：`open TaroMesh.app`；GUI 没运行就启动，已在运行则送 reopen
    （GUI 的 `RunEvent::Reopen` 显示/重建主窗口）——GUI 重新加载后经 IPC
    连回仍在运行的后台服务，不重启隧道、不重新授权；
  - 退出：`client-gui --ne-stop` 停隧道（保留 VPN 配置）→ 关 GUI → 图标消失。
- **主窗口 X / Cmd+Q / AppleEvent quit**：GUI 进程**彻底退出**，但不停
  VPN/NE；托盘图标和 `TaroMeshNE.appex` 继续运行。
- 重新打开 TaroMesh（启动台/Finder 或托盘「打开」）：`start_ne_runtime` 只有
  在“状态 Connected 且 IPC socket 可连”时才跳过启动，否则重新
  `startVPNTunnel`（不弹授权）。

**卸载（拖到废纸篓即可）**：

- App 在运行时删除：GUI 的看门狗、或托盘自己的 5 秒看门狗（GUI 已关闭时）
  会停隧道 → 删除 TaroMesh VPN 配置 → 删除 App Group 容器 /
  `Application Support/TaroMesh` / 缓存 / 偏好设置 → 退出。**下次安装重新弹
  一次授权**。
- App 没运行就被删除：没人能执行清理，VPN 配置会残留；下次重装启动时，
  `install.json` 里记录的 App 包指纹（inode/创建时间）与当前不符，会先删
  旧配置再新建 → **重新弹一次授权**。同一份安装的普通启动复用配置，不再弹。
- `client-gui --uninstall` 等同于“停隧道 + 删 VPN 配置 + 删用户数据”；
  `scripts/uninstall.macos.sh` 已调用它。旧 System Extension 方案的
  `terminated waiting to uninstall on reboot` 条目需要重启清理。

```bash
bash scripts/uninstall.macos.sh /Applications/TaroMesh.app
```

## 6. 排查

```bash
# appex 是否注册为 packet-tunnel 插件
pluginkit -m -p com.apple.networkextension.packet-tunnel -A -D | grep taromesh
# 应用/扩展日志（GUI 启动、NE 拉起、Rust 核心）
log show --last 5m --predicate 'subsystem == "com.taromesh.client" OR process == "TaroMeshNE"' --style compact
# VPN 配置（应只有 TaroMesh）
scutil --nc list
# App Group 内容
ls -la ~/Library/Group\ Containers/group.com.taromesh
```

常见问题：

- **第一次启动 VPN 配置保存超时 / 一直 Connecting**：看屏幕上是否有
  “TaroMesh 想要添加 VPN 配置”的系统授权，点“允许”后重启 App。**只有第一次
  创建配置（以及删除 App 后重装）需要授权，之后复用同一份配置、不再弹**。
  启动阶段不要点菜单栏菜单（NSMenu 事件跟踪会阻塞保存回调）；菜单栏图标在
  NE 就绪后才出现。保存超时不会导致下次重复弹授权：安装指纹在保存前已
  落盘。点完“允许”后 App 会自动重试（等配置写入系统后启动隧道），不必
  手动重开。
- **每次启动都弹授权**：说明启动流程在删除/重建 VPN 配置。检查
  `ios/xcode/NEHelper/NEHelper.swift` 的 `taromesh_ne_helper_start` 是否仍
  复用 `existing ?? NETunnelProviderManager()`，以及 App 包目录 inode 是否
  每次都变（例如每次都用 `rm -rf` 重建安装目录会被当作新安装，重装后弹一次
  属正常）。
- **Dock 里没有 TaroMesh，但菜单栏有图标**：这是正常的 WireGuard 风格；
  点菜单栏「打开」显示窗口。
- **VPN 一直 Connecting、但 `ps` 里没有 `TaroMeshNE`**：先看
  `systemextensionsctl list`；如果同一个 bundle ID 还有
  `terminated waiting to uninstall on reboot` 的旧 System Extension 条目，
  系统会优先用旧注册。重启一次清理后即可改用 appex。
- **被控端（macOS）只能看不能操作**：TCC 的辅助功能按**责任进程**判定，
  Network Extension 的 appex 由 `neagent` 拉起，拿不到授权（appex 里也不弹
  授权框）。所以键鼠注入放在 `taromesh-input` 助手进程里：托盘/GUI
  （责任进程链有授权）在用户会话拉起它，appex 通过 App Group 容器里的
  `data/input.sock` 转发控制事件。排查：
  `cat ~/Library/Group Containers/group.com.taromesh/data/input-helper.status`
  应为 `accessibility_trusted=true`；appex 日志应出现
  `键鼠注入已委托给 taromesh-input 助手`。若为 false，确认 GUI 在
  `系统设置 → 隐私与安全性 → 辅助功能` 里已勾选 TaroMesh（列表里显示的
  可能就是运行中的 TaroMesh），并重开 App。屏幕录制权限只影响画面。
- **组网 ping 后掉线 / “等待 IPC 应答超时”**：先看
  `/Library/Logs/DiagnosticReports/TaroMeshNE_*.cpu_resource.diag`。appex
  被 CPU 限额处理会重启并丢失内存里的 WG 对端。`fd_tun` 的 `try_io`
  在 `EWOULDBLOCK` 后必须重新 `readable().await`，否则 100% CPU 忙等
  （2026-11-13 已修）。
- **组网 VPN Connected 但 ping 不通**：看
  `~/Library/Group Containers/group.com.taromesh/data/taromesh-ne.log`；
  Darwin 的 utun 需要 4 字节地址族头（`fd_tun.rs`），写错时表现为“隧道在、
  流量全丢”。另外确认对端组网是 Connected（`ipc-probe mesh`）。
- Xcode 报 profile 缺 Network Extension：回 developer.apple.com 给
  `com.taromesh.client` 检查 Network Extension（Packet Tunnel）+ App Groups，
  删除旧 profile 后让 Xcode 重新生成。
- App 启动后仍提示“安装服务”：说明 `libTaroMeshNEHelper.dylib` 或
  `Contents/PlugIns/TaroMeshNE.appex` 缺失，GUI 自动退回 launchd 服务模式；
  检查 `Contents/Frameworks` 与 `Contents/PlugIns`。
