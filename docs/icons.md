# 图标与品牌资源

TaroMesh 的所有平台图标都由**同一条流水线**从同一份矢量生成，不再各平台各画一套。

## 唯一真源

| 文件 | 用途 |
| --- | --- |
| `assets/branding/taromesh-icon.svg` | 主标矢量（取自 `taromesh_icon_design.html`） |
| `assets/branding/taromesh-icon-small.svg` | 16–48px 精简版（加粗描边、去掉内部细连线） |

**不要手工修改任何平台的图标二进制。** 需要改图时改 SVG，然后重新生成：

```powershell
pwsh -File scripts/gen-icons.ps1           # 生成全部平台图标
pwsh -File scripts/gen-icons.ps1 -Check    # 只校验，不写入（CI 用）
```

生成物是源码的一部分，必须一起提交；各平台的构建机直接消费这些文件，
**不在构建机上重新生成**（避免不同 Pillow 版本导致图标漂移）。

## 生成目标

| 目标 | 路径 | 说明 |
| --- | --- | --- |
| Windows / Linux 应用 | `client-gui/src-tauri/icons/{32x32,64x64,128x128,128x128@2x,icon}.png` | Tauri 打包与窗口图标 |
| Windows `.ico` | `client-gui/src-tauri/icons/icon.ico` | 16/24/32/48/64/96/128/256 多尺寸 |
| MSIX 磁贴 | `client-gui/src-tauri/icons/Square*Logo.png`、`StoreLogo.png` | Windows 商店/磁贴 |
| macOS `.icns` | `client-gui/src-tauri/icons/icon.icns` | 32→1024，按 Apple 栅格收内边距 |
| macOS 菜单栏 | `client-gui/src-tauri/icons/tray-template{,@2x,@3x}.png` | 黑色剪影模板图 |
| Android | `android/app/src/main/res/mipmap-*/ic_launcher*.png` | 传统位图 + 自适应前景/背景/单色 |
| Android 矢量 | `res/mipmap-anydpi-v26/ic_launcher*.xml`、`res/drawable/ic_notification.xml` | 自适应图标与通知栏剪影 |
| iOS | `ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset/` | 1024 不透明 + dark/tinted 外观 |
| iOS 全尺寸 | `dist/icons/ios/` | 上架素材与人工核对（20→1024） |
| Web / 管理端 | `client-gui/public/`、`web/app/public/` | favicon(.ico/.png)、PWA manifest、SVG |
| OpenWrt | `openwrt/package/taromesh/files/taromesh*.png` | LuCI 菜单图标 |
| 托盘位图 | `crates/client/assets/tray-{color,gray}-{22,44,64}.{png,rgba}` | 编译期嵌入托盘二进制 |
| 预览 | `dist/icons/`（含 `manifest.json`） | 各平台尺寸预览与校验清单 |

## Android 自适应图标

自适应图标画布是 108dp，各 launcher 只保证中间 72dp 可见，图形落在直径 66dp
以内才不会被裁。生成器按 `ANDROID_SAFE_FILL = 0.58` 摆放符号，并提供：

* `ic_launcher_foreground.png` —— 透明底 + 安全区内的符号；
* `values/ic_launcher_background.xml` —— 深色底板 `#0B1220`；
* `ic_launcher_monochrome.png` —— Android 13+ 主题图标（纯白剪影）；
* `ic_launcher.png` / `ic_launcher_round.png` —— API < 26 的传统位图。

## iOS 图标

App Store 拒绝带 alpha 通道的图标，生成器统一输出不透明 RGB：

* `AppIcon-1024.png` —— 浅色底板；
* `AppIcon-1024-dark.png` —— iOS 18 深色外观；
* `AppIcon-1024-tinted.png` —— iOS 18 着色外观（白色剪影，系统按主题上色）。

`Contents.json` 使用 Xcode 15+ 的单尺寸 `universal/ios` 格式，并带
`appearances` 声明。

## 界面内品牌 logo

应用图标（exe/icns/apk 外壳）和**界面里的 logo** 是两回事，必须同时更新，否则
窗口图标是新的、侧边栏还写着首字母 `T`。

| 位置 | 来源 |
| --- | --- |
| 桌面端侧边栏 / 移动端顶栏 / 关于页 | 守护进程 `branding` IPC 返回的 `logo_base64` |
| 窗口标题栏 / 任务栏图标 | 同一份 logo，经 `apply_branding_logo` 命令应用到所有窗口 |
| taromesh-web 站点头部、页脚、登录页、控制台 | `taromesh-web/src/components/icons.tsx` 的内联 SVG |
| taromesh-web favicon / PWA | `taromesh-web/public/`（与 `web/app/public/` 同源） |
| Web 管理界面登录页 / 顶栏 | `web/app/public/favicon-192x192.png` |

守护进程的内置 logo 编在 `crates/client/assets/brand-logo-256.png`：

```rust
const LOGO_PNG: &[u8] = include_bytes!("../assets/brand-logo-256.png");
```

`branding::defaults()` 直接返回它，`branding::record()` 在服务端没配 logo 时
也回落到它——否则界面会退化成用名称首字母当图标的占位样式。
## 托盘图标状态（Windows / Linux / macOS）

托盘图标不只是品牌图，它同时是**健康指示器**：

| 状态 | 图标 | 触发条件 |
| --- | --- | --- |
| Normal | 品牌彩色 | 配置有效且已连上控制面（`status.public_ip` 非空） |
| Grayed | 灰色 | 配置有错：`config.ini` 缺失 / 无法解析 / `signal` 与 `control_server_url` 都为空 |
| Blinking | 彩色 ↔ 灰色每 600ms 交替 | 配置有效但还没连上服务器（守护进程刚启动 / 重连中） |

实现要点：

* 三个平台共用 `crates/client/src/bin/taromesh-tray.rs` 里的 `icon_state` 模块
  （配置体检 + 每 2 秒一次的短超时本地 IPC 探测）与 `tray_art` 模块
  （编译期嵌入的彩色/灰色帧）；
* 托盘本来就是独立进程，探测只读一个小配置文件 + 一次 800ms 上限的本地
  IPC，**不触碰任何数据面路径**；
* Android / iOS / OpenWrt 不实现该效果：系统不允许常驻进程随意改应用图标，
  灰色/闪现的语义在那里由界面内的状态提示承担。

## 依赖

* Node.js —— `tauri icon` 负责 SVG → 多尺寸 PNG 的栅格化；
* Python 3 + Pillow —— 底板合成、圆形遮罩、灰度帧、XPM、图标清单。

Python 解释器默认自动探测；可用 `-Python <路径>` 或 `TAROMESH_PYTHON` 指定。
