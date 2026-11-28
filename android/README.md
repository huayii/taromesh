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

```bash
# 开发机（Windows）
pwsh -File scripts/build.android.ps1                 # release
pwsh -File scripts/build.android.ps1 -Mode debug     # debug
pwsh -File scripts/build.android.ps1 -CheckOnly      # 只检查

# 统一入口
pwsh -File scripts/build.ps1 -Platform android

# 构建机（rustdevhost）上直接执行
bash scripts/build.android.sh --debug --skip-tests
```

产物：`artifacts/android/<stamp>/*.apk`。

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
- ❌ 被控端（MediaProjection + 输入注入，后续单独评估）
