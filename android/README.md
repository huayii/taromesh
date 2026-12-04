# TaroMesh Android

Kotlin + Jetpack Compose 原生壳，复用仓库里的 Rust 核心（`crates/client`）。

```
app/
  src/main/java/com/taromesh/client/
    core/        NativeBridge（JNI）、IpcClient（UDS）、配置/状态文件
    service/     TaroMeshVpnService（:taromesh_vpn 进程）、VpnController
    data/        IPC 类型化封装（组网 / 穿透 / 远程桌面 / 账号）
    rdp/         RFV1 帧解析 + OkHttp WebSocket 查看器
    ui/          Compose 页面（组网 / 穿透 / 远程桌面 / 设置 / 我的 / 诊断）
  src/main/assets/   config.ini + certs/dev-ca.crt（脚本生成，不入库）
  src/main/jniLibs/  libclient.so（cargo-ndk 产物，不入库）
```

## 进程模型

```
UI 进程（Compose）                    :taromesh_vpn 进程（前台服务）
  IpcClient ── UDS(filesDir/taromesh-ipc.sock) ──> Rust daemon（libclient.so）
                                                    ├─ 信令 / 组网（WireGuard over ICE）
                                                    ├─ 发布服务（内网穿透）
                                                    └─ RDP 本地网关 127.0.0.1:<port>
```

- TUN fd 来自 `VpnService.Builder.establish().detachFd()`，所有权交给 Rust
  （`FdTun`，Linux 语义：读写裸 IP 包）。
- 地址/路由由 `VpnService.Builder` 配置，Rust 不执行 `ip`/`ifconfig`。
- 本 App 自身通过 `addDisallowedApplication(packageName)` 不走隧道，避免
  守护进程的出站连接被卷进 tun。

## VIP 处理

Android 不能热改接口地址，所以：

1. 首次运行先用占位 `100.64.0.2/10` 起隧道；
2. 从 IPC `status` 读到服务端分配的真实 VIP 后重建一次接口（约 2 秒）；
3. VIP 缓存到 SharedPreferences，之后启动直接用缓存，不再重建；
4. 运行期每 10 秒对账一次（服务端按 peer 固定分配，正常不会变）。

## 构建

```powershell
# 开发机（Windows）：SSH 到 rustdevhost 交叉编译 + gradle 打包 + 签名 + 回传
pwsh -File scripts/build.android.ps1                       # release（已签名）
pwsh -File scripts/build.android.ps1 -Mode debug           # debug
pwsh -File scripts/build.android.ps1 -SkipTests            # 跳过 Rust workspace 测试
pwsh -File scripts/build.android.ps1 -CheckOnly            # 只检查工具链

# 构建完成后自动部署到 Android 设备/模拟器并验证
pwsh -File scripts/build.android.ps1 -Install -Launch -Verify
pwsh -File scripts/build.android.ps1 -Install -Device 198.18.243.139:5555 -Uninstall

# 统一入口（参数透传）
pwsh -File scripts/build.ps1 -Platform android -Install -AndroidDevice 198.18.243.139:5555 -Launch -Verify
```

构建机（rustdevhost）上直接执行：

```bash
bash scripts/build.android.sh --debug --skip-tests
bash scripts/build.android.sh --release --install-device 198.18.243.139:5555 --launch
```

产物：`artifacts/android/<stamp>/*.apk`，同时复制一份到 `dist/android/`。

### 参数说明（build.android.ps1）

| 参数 | 说明 |
|---|---|
| `-BuildHost` | SSH 构建机别名，默认 `rustdevhost` |
| `-Mode` | `release`（默认，已签名）/ `debug` |
| `-SkipTests` | 跳过 `cargo check/test --workspace` |
| `-CheckOnly` | 只检查构建机工具链 |
| `-Install` | 构建成功后安装到设备 |
| `-Device` | 设备序列号，默认 `198.18.243.139:5555`（`ip:port` 会自动 `adb connect`） |
| `-Launch` | 安装后启动应用 |
| `-Verify` | 安装/启动后校验进程 + 回传 logcat（含崩溃检查） |
| `-Uninstall` | 安装前先卸载（签名变更后覆盖安装失败时用） |
| `-SignalUrl` | APK 内置信令地址，默认 `wss://signal.example.com:8081/ws` |
| `-NoSign` | 不同步签名材料（仅调试签名问题时用） |

### Release 签名

- 签名配置在 `android/keystore.properties`（**已 gitignore，不入库**）：

  ```ini
  storeFile=keystore/taromesh-release.jks
  storePassword=******
  keyAlias=taromesh
  keyPassword=******
  ```

- keystore 放在 `android/keystore/`（同样已 gitignore）。`release` 缺签名材料时
  构建会直接失败，不会产出装不上的 unsigned 包。
- 构建时签名材料临时上传到构建机、权限收到 600，构建结束（含失败）自动删除。
- `apksigner verify` 在打包后立即校验；v2/v3 签名方案（minSdk 26 覆盖全机型）。

### 构建机依赖

- Android SDK：`platforms;android-35`、`build-tools;35.0.0`、`platform-tools`
- NDK：`27.2.12479018`
- JDK 17（默认 `~/opt/jdk17`）
- `cargo-ndk` + rust target `aarch64-linux-android` / `x86_64-linux-android`

详见 `docs/android-migration.md`。

## 范围

- ✅ 组网（VpnService + Rust daemon + IPC）
- ✅ 内网穿透（发布本机端口到 Server 节点，复用 PublishService）
- ✅ 远程桌面控制端：JPEG + **H.264（MediaCodec 硬解）**、触控/拖拽/右键、
  文本、剪贴板、**音频**、**文件通道**（浏览/下载/上传）
- ✅ 多语言：设置里可手动切换 简体中文 / English，或「跟随系统」；
  切换立即生效、无需重启，选择会持久化
- ❌ 被控端（MediaProjection + 输入注入，后续单独评估）

## 功能开关与「远程桌面」入口

底部导航按 `config.ini` 的开关显示：
`[Wireguard] enabled` → 组网，`[Publish] enabled` → 穿透，
`[Rdp] enabled` → **远程桌面**。

> ⚠️ `[Rdp] enabled` 在 Rust 侧是**本机被控端**开关（Android 端被控端已被
> `cfg` 编译掉），但 UI 复用它作为**控制端**入口的显示条件。
> 因此**不要**把它改成 0 —— 否则"控制别的设备"的入口会整块消失。
> 历史版本曾写死 `enabled=0`（bug），现已修复并会在启动时自动把旧配置修回 1。
