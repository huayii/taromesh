# 图标与品牌资源

TaroMesh 的所有平台图标都由**同一条流水线**从四份矢量母版生成，不再各平台各画一套。
生成物是源码的一部分，必须一起提交；各平台构建机直接消费这些文件，不在构建机上
重新生成（避免不同 Pillow / tauri 版本导致图标漂移）。

## 矢量母版

| 文件 | 用途 |
| --- | --- |
| `assets/branding/taromesh-icon.svg` | 大尺寸彩色主标（>=64px），保留 softShadow 与中心氛围光 |
| `assets/branding/taromesh-icon-small.svg` | 小尺寸彩色母版（<=48px）：外环加粗到 120、内核 r30 / 中心内核 r48、取消节点切口；保留 softShadow 与氛围光 |
| `assets/branding/taromesh-icon-bg.svg` | 黑白商标大图（白底黑图） |
| `assets/branding/taromesh-icon-bg-small.svg` | 黑白商标小尺寸母版（与彩色小图共用同一路径、节点坐标与几何，仅替换颜色、去掉滤镜） |

**不要手工修改任何平台的图标二进制。** 需要改图时改 SVG，然后重新生成：

```powershell
pwsh -File scripts/gen-icons.ps1           # 生成全部平台图标（写入 icons + 清单）
pwsh -File scripts/gen-icons.ps1 -Check    # 只校验，不写入（CI 用）
```

```bash
bash scripts/gen-icons.sh                  # Linux / macOS 构建机
bash scripts/gen-icons.sh --check
```

生成逻辑集中在 `scripts/gen-icons.py`：按目标像素尺寸用 `tauri icon`（resvg）直接栅格化
SVG 母版，再由 Pillow 合成、打包与校验；两个入口脚本只负责探测带 Pillow 的 Python
并调用生成 / 校验。

## 尺寸与效果策略

* `<=48px`：使用小尺寸母版，并**按目标像素尺寸直接矢量栅格化**，不再从大图缩放；
* `>=64px`：使用主标大图；
* 彩色浅底 / 深色版保留 `softShadow` 与 `ambientGlow`（深色版氛围光改为适配
  `#0B1B2B` 的薄荷色，并在深蓝节点外保留 `#E6FFF8` 隔离描边）；
* 仅黑白商标、Android 前景/通知层、透明托盘层按设计不带阴影/氛围光（这些层需要
  纯 alpha 或单色剪影）。

## 生成目标

| 目标 | 路径 | 说明 |
| --- | --- | --- |
| Windows / Linux / macOS 应用 | `client-gui/src-tauri/icons/{32x32,64x64,128x128,128x128@2x,icon}.png` | Tauri 打包与窗口图标（浅底全出血） |
| Windows `.ico` | `client-gui/src-tauri/icons/icon.ico` | 16/24/32/48/64/128/256；<=48px 用小尺寸母版，保留 softShadow |
| MSIX 磁贴 | `client-gui/src-tauri/icons/Square*Logo.png`、`StoreLogo.png` | Windows 商店/磁贴（浅底） |
| Windows 安装器源图 | `client-gui/app-icon.png` | 1024 浅底主标 |
| macOS `.icns` | `client-gui/src-tauri/icons/icon.icns` | 16–1024，圆角底板 rx=224 |
| macOS 菜单栏 | `client-gui/src-tauri/icons/tray-template{,@2x,@3x}.png` | 黑色剪影模板图 |
| Android | `android/app/src/main/res/mipmap-*/ic_launcher*.png` 等 | 传统位图 + 自适应前景/背景/单色 + 通知剪影 |
| Android 矢量资源 | `res/mipmap-anydpi-v26/ic_launcher*.xml`、`res/drawable/ic_launcher_background.xml` | 自适应图标与浅色渐变背景 |
| Tauri Android 图标 | `client-gui/src-tauri/icons/android/` | 与 `android/app/src/main/res` 同步生成 |
| iOS | `ios/TaroMeshIOS/Assets.xcassets/AppIcon.appiconset/` | 1024 不透明浅底 + dark + tinted 外观 |
| iOS 全尺寸 | `dist/icons/ios/` | 上架素材与人工核对（20→1024） |
| iOS 内置品牌图 | `ios/TaroMeshIOS/Assets.xcassets/BrandLogo.imageset/` | 「关于」「我的」Tab 的 App 图标兜底（64/128/256） |
| Web / 管理端 | `client-gui/public/`、`web/app/public/`、`taromesh-web/public/` | favicon(.ico/.png)、PWA manifest、SVG、apple-touch-icon |
| OpenWrt / LuCI | `openwrt/package/taromesh/files/taromesh*.png`、`taromesh.xpm`、`taromesh-icon*.svg` | LuCI 菜单图标与品牌包 |
| 托盘位图 | `crates/client/assets/tray-{color,gray}-{22,44,64}.{png,rgba}` | 编译期嵌入托盘二进制 |
| 内置 logo | `crates/client/assets/brand-logo-{64,128,256}.png` | 守护进程 branding IPC 的默认 logo |
| 预览 | `dist/icons/`（含 `manifest.json`） | 各平台尺寸预览与校验清单 |

## Android 自适应图标

自适应图标画布是 108dp，各 launcher 只保证中间 72dp 可见，图形落在直径 66dp
以内才不会被裁。生成器按 66dp 安全圆反算前景缩放（约 75.4%），并提供：

* `mipmap-<density>/ic_launcher_foreground.png` —— 透明底 + 仅保留彩色 `icon-mark`；
* `mipmap-<density>/ic_launcher_background.png` / `drawable/ic_launcher_background.xml`
  —— `#FFFFFF → #F1FAFF` 浅色渐变底板；
* `mipmap-<density>/ic_launcher_monochrome.png` —— Android 13+ 主题图标单色层
  （使用黑白商标路径，纯白剪影，无渐变）；
* `mipmap-<density>/ic_launcher.png` / `ic_launcher_round.png` —— API < 26 传统位图
  （浅底圆角 / 圆形）；
* `drawable-<density>/ic_notification.png` —— 通知栏白色剪影（与黑白商标小图同源）。

## iOS 图标

App Store 拒绝带 alpha 通道的图标，生成器统一输出不透明 RGB：

* `AppIcon-1024.png` —— 浅色底板、全出血、不预裁圆角（系统自动裁 Squircle）；
* `AppIcon-1024-dark.png` —— iOS 18 深色外观（`#0B1B2B` + 薄荷氛围光 + 节点隔离描边）；
* `AppIcon-1024-tinted.png` —— iOS 18 着色外观（白色剪影，系统按主题上色）。

`Contents.json` 使用 Xcode 15+ 的单尺寸 `universal/ios` 格式，并带 `appearances` 声明。

「设置 → 关于」与「我的」Tab 的 App 图标优先显示守护进程 `branding` IPC 下发的
logo，缺省 / 暂不可用时回落到应用内置的 `BrandLogo` 资产，不再显示空占位。

## 界面内品牌 logo

应用图标（exe/icns/apk 外壳）和**界面里的 logo** 是两回事，必须同时更新，否则
窗口图标是新的、侧边栏还写着首字母 `T`。

| 位置 | 来源 |
| --- | --- |
| 桌面端侧边栏 / 移动端顶栏 / 关于页 | 守护进程 `branding` IPC 返回的 `logo_base64` |
| 窗口标题栏 / 任务栏图标 | 同一份 logo，经 `apply_branding_logo` 命令应用到所有窗口 |
| taromesh-web 站点头部、页脚、登录页、控制台 | `taromesh-web/src/components/icons.tsx` 的内联 SVG（与 `taromesh-icon-small.svg` 同几何） |
| taromesh-web favicon / PWA | `taromesh-web/public/`（与其他 Web 端点同源） |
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

* Node.js + `client-gui` 的 `@tauri-apps/cli` —— `tauri icon` 负责 SVG → 目标尺寸 PNG 的栅格化；
* Python 3 + Pillow —— 底板合成、圆角/圆形遮罩、打包 ICO/ICNS/XPM、灰度帧、图标清单。

Python 解释器默认自动探测；可用 `-Python <路径>` 或 `TAROMESH_PYTHON` 指定。
