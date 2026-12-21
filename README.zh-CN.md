[English](README.md) | **简体中文**

---

# TaroMesh

[![CI](https://github.com/taromesh/taromesh/actions/workflows/ci.yml/badge.svg)](https://github.com/taromesh/taromesh/actions/workflows/ci.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-blue.svg)](LICENSE.zh-CN.md)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20Linux%20%7C%20macOS%20%7C%20iOS%20%7C%20Android%20%7C%20OpenWrt-lightgrey.svg)](#平台支持)

> **开源、可自托管的远程访问与虚拟组网工具。**
> 9 位 ID 远程桌面 · P2P / TURN 穿透 · WireGuard 组网 · 端口发布 · 全平台控制端。
>
> 官方网站：<https://www.taromesh.com>　|　文档：[`docs/`](docs/)　|　路线图：[`ROADMAP.md`](ROADMAP.zh-CN.md)　|　English：[below](#english)

TaroMesh 面向**访问自己拥有或获授权的设备**：把家里的电脑、公司的服务器、分支机构的
路由器连成一张虚拟网，用 9 位 ID 和密码远程操作桌面、传文件、发布内网端口。控制面
可以完全自托管，数据默认走 P2P，打不通时自动回退到 TURN 中继。

> **定位与合规**：TaroMesh 不是面向公网的匿名代理、翻墙工具或消费级 VPN 服务。
> 请仅在合法合规、且你拥有或获得明确授权的设备与网络中使用。
>
> **开源发布物**：由 `scripts/export-open-source.ps1` 生成。多节点模式所需的
> Signal 服务端、内部调试 / 环境资料与内部 E2E 脚本**不在开源发布物中**；
> 独立部署使用 `web-server` 内置 `/ws` 即可。详见
> [`OPEN_SOURCE_DISTRIBUTION.md`](OPEN_SOURCE_DISTRIBUTION.zh-CN.md)。

---

## 目录

- [核心能力](#核心能力)
- [架构](#架构)
- [平台支持](#平台支持)
- [快速开始](#快速开始)
- [部署形态](#部署形态)
- [仓库结构](#仓库结构)
- [文档](#文档)
- [安全](#安全)
- [为什么选择 AGPL-3.0](#为什么选择-agpl-30)
- [参与贡献](#参与贡献)
- [路线图](#路线图)
- [致谢](#致谢)
- [许可证](#许可证)
- [English](#english)

---

## 核心能力

| 能力 | 说明 |
|---|---|
| **9 位 ID 远程桌面** | 控制端输入被控端的 9 位组网 ID + 密码即可连接；控制 / 视频 / 音频 / 文件四条独立通道，互不阻塞 |
| **虚拟组网** | 基于 WireGuard 的 mesh，自动分配 `100.64.0.0/10` 虚拟 IP；支持允许网段、历史组网、黑白名单 |
| **NAT 穿透** | 自建 ICE / STUN / TURN；优先 P2P 直连，失败自动走 TURN 中继；支持纯中继（relay-only）场景 |
| **多通道数据面** | QUIC 优先（双向流 + DATAGRAM），SCTP / WebRTC 兼容回退；按业务类型分流，单流拥塞不拖垮其它业务 |
| **端口发布** | 把本机 TCP / UDP 端口发布到 Server 节点的公网入口；HTTP(S) 支持泛域名 |
| **自托管控制面** | `web-server` 提供 HTTP API、SQLite、内置 `/ws` 控制通道；简单部署**不需要**单独跑 Signal |
| **多端覆盖** | Windows / Linux / macOS 桌面端，iOS / Android 控制端，OpenWrt 路由节点，Linux 静态服务端 |
| **远程桌面细节** | JPEG / H.264 / H.265 / VP8 / VP9 / AV1；硬件编码优先、软件回退；多显示器、窗口、摄像头、剪贴板、白板、文件传输、麦克风音频 |
| **运维能力** | 自动更新、品牌定制、用户与策略、审计日志、访问控制、TLS、内部 API 共享密钥 |
| **中英双语** | 桌面端、移动端与管理界面均支持中文 / English |

### 设计取向

- **数据面优先**：逐包 / 逐帧路径上不放同步磁盘 I/O、不做阻塞等待、不用无界队列；
  审计与统计走有界队列 + 后台 worker + `try_send` 丢弃。
- **P2P 优先**：能直连就不中继；中继只作为可达性兜底。
- **控制面可替换**：自托管一套 `web-server` 即可独立运营，不依赖官方服务。
- **平台一致性**：同一功能在桌面 / iOS / Android / OpenWrt 上尽量保持相同语义与默认值。

---

## 架构

TaroMesh 刻意把系统分成**三条互不相干的链路**：

1. **控制面**：谁在线、谁是谁、能干什么；只走 HTTP / WebSocket，不碰业务字节。
2. **数据面**：所有 TCP / UDP / 组网 / 桌面字节；QUIC 或 SCTP，P2P 或 TURN。
3. **界面层**：桌面 GUI、Web 管理端、移动端；零业务逻辑，只通过 IPC / HTTP 拿状态。

```mermaid
flowchart LR
  subgraph CP["控制面（可选，自托管）"]
    W["web-server :7080<br/>HTTP API + /ws + SQLite"]
    S["signal :8081<br/>WebSocket 信令<br/>（多节点部署；不在开源发布物中）"]
    W -.-> S
  end

  A["Peer A<br/>client 守护进程<br/>_wireguard / _rdp"]
  B["Peer B<br/>client 守护进程<br/>_wireguard / _rdp"]

  A <-->|"QUIC / SCTP<br/>P2P 或 TURN"| B
  A -.->|HTTPS / WSS| W
  B -.->|HTTPS / WSS| W

  GA["client-gui"] <-->|IPC| A
  GB["client-gui"] <-->|IPC| B
  WEB["Web 管理端"] -.->|HTTP| W
```

- **二级模式（推荐自托管）**：`web-server` + 服务端节点（`clientd`，可选内嵌 TURN / HTTP 发布）
  + 客户端。`web-server` 自带 `/ws`，不需要 Signal。
- **三级模式（多节点 / 社区版）**：`web-server` + 一个或多个 `signal` 节点，适合跨区域、
  多入口的分布式部署。

---

## 平台支持

| 平台 | 角色 | 状态 | 说明 |
|---|---|---|---|
| **Windows 10/11 x64** | 控制端 + 被控端 | ✅ | 桌面 GUI、系统服务、WireGuard、远程桌面；需要 WebView2 / wintun |
| **Linux x64** | 控制端 + 被控端 + 服务端 | ✅ | X11 / GNOME Wayland；systemd；`clientd` + `client-web` 可 musl 静态部署 |
| **macOS 13+** | 控制端 + 被控端 | ✅ | Network Extension；被控端需授予屏幕录制 / 辅助功能权限 |
| **iOS 15+** | 控制端 | ✅ | 远程桌面 / 组网 / 文件 / 音频；**不做被控端** |
| **Android 8+** | 控制端 | ✅ | Compose 原生壳；远程桌面 / 组网 / 穿透 / 文件；**被控端后续评估** |
| **OpenWrt** | 组网节点 / 发布端 | ✅ | arm64 / mipsel 双形态；内置 Web 管理页；无远程桌面 |
| **Linux 静态服务端** | 服务端 | ✅ | musl 静态、无 RDP 依赖；`clientd` + `client-web` |

> **服务端发布规则**：部署到 Linux 服务器的 release 产物必须使用 musl 静态版本
> （`--no-default-features --features server,web-ui`），避免目标机 GLIBC 版本不匹配。
> **带 RDP 的完整客户端不能 musl 静态**，它依赖 `libxcb-shm`、`libasound2` 等系统库，
> 必须使用 glibc 动态版。

---

## 快速开始

### 1. 构建依赖

| 依赖 | 版本 / 说明 |
|---|---|
| Rust | stable 1.85+（推荐最新 stable） |
| Node.js | 20+ |
| pnpm | 9+ |
| PowerShell | **7+**（`pwsh`，不是 Windows PowerShell 5.1） |
| Git | 任意较新版本 |
| Windows | Visual Studio Build Tools（C++ 桌面开发 + Windows SDK）、WebView2、wintun.dll |
| Linux | `build-essential pkg-config libssl-dev libgtk-3-dev libwebkit2gtk-4.1-dev libxcb-shm0-dev libasound2-dev` 等（详见 [`docs/linux-build.md`](docs/linux-build.md)） |
| macOS | Xcode Command Line Tools |
| Android / iOS | 分别需要 Android SDK/NDK 与 Xcode；见 [`android/README.md`](android/README.md)、[`ios/README.md`](ios/README.md) |

### 2. 一键构建桌面端

```bash
git clone https://github.com/taromesh/taromesh.git
cd taromesh

# 当前平台的桌面组件（client / clientd / client-gui / web-server / web-ui）
# 注：多节点模式所需的 Signal 服务端不在开源发布物中；独立部署用 web-server 内置 /ws 即可。
pwsh -File scripts/build.ps1 -Components client,client-gui,web-server,web-ui -Package

# 产物：dist/windows | dist/linux | dist/macos
```

常用参数：

```bash
pwsh -File scripts/build.ps1 -Components client-gui      # 只构建桌面 GUI
pwsh -File scripts/build.ps1 -Mode debug -Components client
pwsh -File scripts/build.ps1 -CheckOnly                  # 只检查工具链
pwsh -File scripts/build.ps1 -DryRun                     # 只打印将执行的命令
```

### 3. 本地联调（三个终端）

```bash
# 终端 1：控制面（二级模式，自带 /ws，不需要独立 signal）
cargo run -p web-server

# 终端 2 / 3：两个节点（另一台机器也行）
# 首次运行前在各自 config.ini 设置 [Service] control_server_url=http://127.0.0.1:7080
cargo run -p client -- --node-id a20001
cargo run -p client -- --node-id a20002

# 终端 4：桌面 GUI
pnpm --dir client-gui install
pnpm --dir client-gui tauri dev
```

首次启动 `web-server` 会随机生成管理员口令并**只在启动日志打印一次**；请按日志提示登录
Web 管理端并立即修改。更多配置见 [`config.example.ini`](config.example.ini)。

### 4. 构建 Linux 静态服务端

```bash
# 在 Linux 构建机上（需要 rustup target + musl-tools）
pwsh -File scripts/build.ps1 -Platform linux -Static -Package

# 或在 Windows 开发机上通过 SSH 驱动 Linux 构建机
pwsh -File scripts/build-linux.ps1 -Static
```

产物：`dist/linux-static/clientd`、`dist/linux-static/client-web`。

```bash
# 服务端运行示例（详见 docs/linux-build.md）
sudo mkdir -p /etc/taromesh /var/lib/taromesh
sudo chown "$USER" /var/lib/taromesh
./clientd    --config /etc/taromesh/config.ini --home /var/lib/taromesh
./client-web --config /etc/taromesh/config.ini   # 管理页，停掉不影响数据面
```

### 5. 验证

```bash
cargo check --workspace --all-targets
cargo test --workspace

# 前端类型检查 / 构建
pnpm --dir web/app build
pnpm --dir client-gui exec tsc --noEmit

# 两节点 E2E 由维护者在内部测试环境运行（不随开源发布物提供）
```

---

## 发布与自动更新

推送形如 `v0.1.1` 的 tag 会触发 `.github/workflows/release.yml`。Release 中包含桌面端、
Linux 静态服务端、Android APK（Android job 成功时）、OpenWrt `x86_64` / `aarch64` /
`mipsel` 的 `plain` 与 `compressed` 两种 `.ipk`，以及 `SHA256SUMS` 和
`update-artifacts.json`。

`update-artifacts.json` 使用 GitHub Release 的 external URL，可导入自建 `web-server`：

```bash
python scripts/ci/import-update-artifacts.py \
  --manifest update-artifacts.json \
  --base-url https://web.example.com:7080 \
  --token <admin-session-token>
```

`taromesh-web` 下载页指向 `https://github.com/taromesh/taromesh/releases/latest`，
无需额外部署；Vercel 推送暂缓。

## 部署形态

### 自托管（二级模式）

```
web-server（控制面，HTTP/HTTPS + /ws + SQLite）
      │
      ├── clientd（Server 节点：公网入口、端口发布、可选内嵌 TURN）
      │
      └── 客户端（桌面 / 移动 / OpenWrt）
```

客户端把 `[Service] control_server_url` 指向自建 `web-server` 即可。该模式下客户端
只能与同一控制面下的节点互联，不会与官方节点互通。

### 分布式（三级模式）

```
web-server ── 多个 signal 节点（按区域 / 按入口）── 客户端
```

适合需要多地域接入、独立信令集群或大规模部署的场景。Signal 只保存在线表与转发信令，
权威数据仍在 `web-server`。

### 部署清单

- 修改默认管理员口令 / `system_server` Token（首次启动随机生成，日志只打印一次）。
- 跨机部署时，`web-server` 与 `signal` 必须配置**同一个** `internal_token`。
- 对外只暴露必要端口：`7080`（控制面）、`8081`（Signal，可选）、`3478/443`（TURN）。
- 生产环境使用正式 CA 证书；自签证书仅用于开发 / 内网测试。
- 不要把 `config.ini`、SQLite 数据库、`certs/*.key`、`taromesh-internal.token` 提交到仓库。
- 参考 [`docs/secure-deploy.md`](docs/secure-deploy.md) 与 [`SECURITY.md`](SECURITY.zh-CN.md)。

---

## 仓库结构

```
crates/
  client/          守护进程：数据面、组网、RDP、发布、IPC、服务化
  rdp/             远程桌面协议 / 捕获 / 编码 / 输入 / 文件 / 剪贴板
  web-server/      控制面 HTTP API + 静态资源 + 内置 /ws + SQLite
  # 注：Signal 服务端（多节点模式）不在开源发布物中；独立部署用 web-server 内置 /ws。
  ipc/             守护进程 ↔ GUI 的 IPC 协议与三平台传输
  appconfig/       config.ini 读写（保留 BOM / 换行 / 键顺序）
  service/         系统服务安装（Windows SCM / systemd / launchd）
  common/          共享类型、内部密钥、Peer 鉴权、TLS 工具
  shared_control/  控制面数据模型与表结构
client-gui/        Tauri v2 + React 桌面 GUI
web/app/           React + Vite Web 管理端
taromesh-web/      Next.js 官网 + 账号自助后台（独立部署）
android/           Kotlin + Compose Android 控制端
ios/               SwiftUI iOS 控制端 + Network Extension
openwrt/           OpenWrt 包与 Web 管理页
docker/            TURN（coturn）部署示例
docs/              设计、部署与排障文档
scripts/           构建、打包与发布脚本
vendor/            本地 patch 的第三方 crate（str0m / sctp-proto / turn-server / scrap / nix）
```

---

## 文档

| 文档 | 内容 |
|---|---|
| [`docs/transport-plan.md`](docs/transport-plan.md) | QUIC / SCTP 选型、POC 结论、待验证项 |
| [`docs/remote-desktop.md`](docs/remote-desktop.md) | 远程桌面协议、配置、已知边界 |
| [`docs/turn-relay.md`](docs/turn-relay.md) | TURN 部署与客户端中继排坑 |
| [`docs/linux-build.md`](docs/linux-build.md) | Linux 构建、静态部署、systemd |
| [`docs/secure-deploy.md`](docs/secure-deploy.md) | HTTPS / WSS 安全部署 |
| [`docs/auto-update.md`](docs/auto-update.md) | 跨平台自动更新 |
| [`docs/access-control.md`](docs/access-control.md) | 黑白名单与访问控制 |
| [`docs/traffic-control.md`](docs/traffic-control.md) | 节点流量控制：配置开关、规则表单/JSON、额度与限速语义 |
| [`docs/audit-logging.md`](docs/audit-logging.md) | 审计日志 |
| [`docs/i18n.md`](docs/i18n.md) | 国际化约定 |

### 文档语言

英文为默认语言；中文版本为 `*.zh-CN.md`
（[README](README.zh-CN.md)、[CONTRIBUTING](CONTRIBUTING.zh-CN.md)、
[SECURITY](SECURITY.zh-CN.md)、[ROADMAP](ROADMAP.zh-CN.md)、
[CHANGELOG](CHANGELOG.zh-CN.md)、[CODE_OF_CONDUCT](CODE_OF_CONDUCT.zh-CN.md)、
[LICENSE 中文说明](LICENSE.zh-CN.md)）。

GitHub 始终渲染 `README.md`，与浏览器语言无关。托管文档入口
（[`docs/index.html`](docs/index.html)，通过 GitHub Pages 部署）会读取
`navigator.language`：中文浏览器跳转到中文文档，其它语言默认英文；用户的手动选择会
保存在 `localStorage` 中。

---

## 安全

- **不要**在公开 Issue 中报告安全漏洞。请使用 GitHub 的 **Private vulnerability reporting**
  或按 [`SECURITY.md`](SECURITY.zh-CN.md) 的流程私密联系维护者。
- 9 位 ID 是**标识符，不是密码**；访问控制依赖被控端密码 + 控制面鉴权 + 黑白名单。
- 生产部署前请阅读 [`SECURITY.md`](SECURITY.zh-CN.md) 的「部署基线」。
- 本仓库不包含任何生产私钥；公开的社区 Signal CA（`certs/dev-ca.crt`）随仓库提供，
  `*.key`、`*.token`、SQLite 数据库均不应入库。

---

## 为什么选择 AGPL-3.0

TaroMesh 以 **AGPL-3.0-only** 发布，核心目的是：

1. **个人 / 家庭 / 企业内部使用自由**：可以自由运行、研究、修改、分发。
2. **防止闭源白嫖**：如果你修改 TaroMesh 并通过网络向用户提供服务，必须按 AGPL
   向这些用户提供对应的完整源码（包括你的修改）。
3. **保持生态开放**：任何基于 TaroMesh 的改进都应回到社区，而不是变成某家云厂商的
   私有闭源服务。

如果你希望在闭源产品中集成 TaroMesh，或提供不公开源码的商业托管服务，需要取得
**单独的商业授权**。请通过官网 <https://www.taromesh.com> 联系维护者；在取得书面
授权前，AGPL-3.0-only 是唯一适用的许可。

> 这不是法律建议。商用前请咨询你自己的法律顾问。

---

## 参与贡献

欢迎 Issue、Discussion、文档、翻译、测试与代码贡献。开始之前请阅读：

- [`CONTRIBUTING.md`](CONTRIBUTING.zh-CN.md) —— 开发环境、编码规范、测试要求、PR 流程
- [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.zh-CN.md) —— 社区行为准则
- [`SECURITY.md`](SECURITY.zh-CN.md) —— 安全报告流程

**第一次贡献？** 可以从 `good first issue`、文档修正、翻译、平台测试报告开始。
涉及数据面 / 协议 / 性能的改动，请先开 Issue 或 Discussion 对齐方案——这类改动必须
附带可复现的基准数据。

---

## 路线图

近期、中期与长期计划见 [`ROADMAP.md`](ROADMAP.zh-CN.md)。路线图按**优先级**而非固定日期推进；
社区可以通过 GitHub Discussions、Issue 与 RFC 影响排序。

当前版本 **0.1.x**：功能可用，但仍在快速迭代；协议、配置与 IPC 可能变化。生产部署请
先阅读 [`SECURITY.md`](SECURITY.zh-CN.md)，并做好备份与回滚。

---

## 致谢

TaroMesh 站在许多优秀开源项目之上，包括但不限于：

- [Rust](https://www.rust-lang.org/)、[Tokio](https://tokio.rs/)、[quinn](https://github.com/quinn-rs/quinn)、
  [str0m](https://github.com/algesten/str0m)、[rustls](https://github.com/rustls/rustls)
- [Tauri](https://tauri.app/)、[React](https://react.dev/)、[Vite](https://vitejs.dev/)
- [WireGuard](https://www.wireguard.com/)、[coturn](https://github.com/coturn/coturn)
- [FFmpeg](https://ffmpeg.org/)、[scrap](https://github.com/quadrupleslap/scrap)、[enigo](https://github.com/enigo-rs/enigo)
- [RustDesk](https://github.com/rustdesk/rustdesk) 社区在远程桌面架构上的公开实践

第三方组件的许可证与本地补丁说明见各 `vendor/*/` 目录及 `Cargo.lock`。如果你认为
某处署名不完整，请开 Issue 告诉我们。

---

## 许可证

TaroMesh 以 **GNU Affero General Public License v3.0 only（AGPL-3.0-only）** 发布。
完整条款见 [`LICENSE.md`](LICENSE.zh-CN.md)。SPDX 标识符：`AGPL-3.0-only`。

---

## English

English documentation: [README.md](README.md)
