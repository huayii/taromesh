[English](CONTRIBUTING.md) | **简体中文**

---

# 贡献指南

感谢你愿意为 TaroMesh 做贡献！这份文档说明如何搭建环境、遵守哪些约定、以及一个
改动要满足什么条件才能被合并。

> 参与本项目即表示你同意遵守 [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.zh-CN.md)。
> 安全漏洞请不要公开提交 Issue，按 [`SECURITY.md`](SECURITY.zh-CN.md) 私密报告。

---

## 目录

- [可以贡献什么](#可以贡献什么)
- [开始之前](#开始之前)
- [开发环境](#开发环境)
- [常用命令](#常用命令)
- [编码规范](#编码规范)
- [测试要求](#测试要求)
- [跨平台一致性](#跨平台一致性)
- [提交与 PR](#提交与-pr)
- [许可证与署名](#许可证与署名)
- [社区渠道](#社区渠道)

---

## 可以贡献什么

- **Bug 报告**：附版本、平台、复现步骤、日志、配置（**务必脱敏**）。
- **功能建议**：先开 Discussion / Issue 说明场景与约束，重大改动先对齐方案。
- **文档与翻译**：部署指南、排障、API 文档、中英互译。
- **平台测试**：在 Windows / Linux / macOS / iOS / Android / OpenWrt 上跑构建与 E2E，
  回报结果。
- **代码**：修 bug、补测试、性能优化、平台适配。
- **安全**：按 [`SECURITY.md`](SECURITY.zh-CN.md) 私密报告，不要公开 Issue。

第一次贡献可以从 `good first issue`、文档修正、翻译或测试报告开始。涉及以下领域的
改动请**先讨论**，不要直接提大 PR：

- 数据面（QUIC / SCTP / 背压 / 帧调度 / WireGuard / TURN）
- 协议与 IPC（`SignalMessage`、IPC 命令、线上帧格式）
- 鉴权与密钥管理
- 跨平台行为与默认值
- 数据库 schema 与升级迁移

---

## 开始之前

1. 搜索现有 Issue / Discussion，避免重复。
2. 大改动先开 Issue 或 Discussion，写清楚：**要解决什么问题、影响哪些平台、如何验证**。
3. Fork 仓库，从 `main` 切分支（本仓库历史上使用 `master`，以远端默认分支为准）。
4. 一个 PR 只做一件事；不要混入无关格式化或重构。

---

## 开发环境

### 工具链

| 工具 | 版本 | 说明 |
|---|---|---|
| Rust | stable 1.85+ | 推荐最新 stable；`rustup default stable` |
| Node.js | 20+ | Web 管理端 / GUI |
| pnpm | 9+ | `corepack enable pnpm` 或 `npm i -g pnpm` |
| PowerShell | 7+ | Windows 构建脚本使用 `pwsh`，**不是** Windows PowerShell 5.1 |
| Python | 3.10+ | 仅部分 E2E / 辅助脚本需要，不是编译必需 |

### 平台依赖

**Windows**

- Visual Studio Build Tools，勾选「使用 C++ 的桌面开发」与 Windows SDK
- Microsoft Edge WebView2 Runtime
- `wintun.dll`（WireGuard system 后端运行时需要；不提交到 git）
- 可选：OpenSSH（通过 SSH 在 Linux / macOS 构建机上构建）

**Linux（Ubuntu / Debian 参考）**

```bash
sudo apt update
sudo apt install -y build-essential pkg-config libssl-dev libgtk-3-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
  patchelf curl wget file libxdo-dev \
  libxcb-shm0-dev libxcb-randr0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libxtst-dev libasound2-dev \
  libx11-dev libxcb1-dev ffmpeg xvfb x11-utils xdotool
```

运行需要：`libxcb-shm0 libxcb-randr0 libasound2`。TUN 需要 `CAP_NET_ADMIN` /
`CAP_NET_RAW` 或 root。

**macOS**

```bash
xcode-select --install
# Tauri 依赖系统 WebKit；Rust 需要 stable toolchain
```

**Android / iOS**：见 [`android/README.md`](android/README.md) 与 [`ios/README.md`](ios/README.md)。

### 仓库根目录的非入库文件

- `wintun.dll`（Windows）
- `sqlite3c.exe`（部分 E2E 脚本）
- `certs/`（开发证书，由 `scripts/gen-dev-certs.ps1` 生成）
- `config.ini`、SQLite 数据库、日志、`*.token`：运行时生成，**不要提交**

---

## 常用命令

```bash
# 编译检查（要求零错误零警告）
cargo check --workspace --all-targets

# 单元测试
cargo test --workspace

# 格式检查
cargo fmt --all --check

# Clippy（仓库仍有历史警告；新代码请尽量清零）
cargo clippy --workspace --all-targets

# 依赖审计
cargo machete

# 前端
pnpm --dir web/app install --frozen-lockfile
pnpm --dir web/app build
pnpm --dir web/app exec tsc --noEmit

pnpm --dir client-gui install --frozen-lockfile
pnpm --dir client-gui exec tsc --noEmit
pnpm --dir client-gui build

# 一键构建 + 测试 + 打包
pwsh -File scripts/build.ps1 -Components all -Test -Package
```

### 本地运行

```bash
# 控制面（二级模式，自带 /ws，不需要独立 signal）
cargo run -p web-server

# 两个节点（另一个终端 / 另一台机器）
cargo run -p client -- --node-id a20001
cargo run -p client -- --node-id a20002

# 桌面 GUI
pnpm --dir client-gui tauri dev
```

日志位置与排障见 [`docs/`](docs/) 与各组件源码中的 tracing 字段；发 Issue 时请附脱敏日志。

---

## 编码规范

### Rust

- 使用 `cargo fmt`；提交前 `cargo fmt --all --check` 必须通过。
- 新代码不应引入新的 clippy 警告；能修的顺手修。
- 错误处理：库代码用 `Result` + `thiserror` / `anyhow`；**不要在数据面路径 `unwrap()`**
  或 `expect()` 一个可能失败的操作。
- 日志用 `tracing`，不要 `println!`；不要打印密钥、Token、密码、完整配置。
- 数据面遵守本项目的**传输效率红线**：
  - 不在逐包 / 逐帧路径做同步磁盘 I/O、阻塞等待、无界分配；
  - 旁路能力使用有界队列 + 后台 worker + `try_send` 丢弃；
  - 影响吞吐 / 延迟 / CPU / 内存的改动必须附基准数据。
- 新增依赖前先做依赖审计；优先复用工作区已有依赖。
- 公共 API / 协议变更要同步更新文档与测试。

### TypeScript / React

- `tsc --noEmit` 必须通过；不要用 `any` 绕过类型。
- 组件保持「零业务逻辑」：状态与命令通过 IPC / HTTP 获取，不在前端复制业务规则。
- 新增用户可见文本必须走 i18n（中英双语），不要硬编码中文或英文。
- 改动 IPC 命令名时，同步修改 serde 名、GUI 调用点与快照测试。

### 配置与脚本

- `config.ini` 读写必须保留 BOM、换行与键顺序（`crates/appconfig`）。
- 新配置项要有默认值、注释、示例，并更新 `config.example.ini` / `config.default.ini`。
- PowerShell 脚本保持 `$ErrorActionPreference = 'Stop'`；Shell 脚本保持 `set -euo pipefail`。
- 脚本要可重复执行；失败时非零退出并打印可操作的提示。
- 不要在脚本、示例、文档中写死真实密码、Token、私钥或内网地址。

### 安全

- 不提交 `*.key`、`*.pem`、`*.pfx`、`*.token`、SQLite 数据库、生产配置。
- 文件传输路径必须限制在 `SharedDir` 根内，拒绝绝对路径、`..` 与越界符号链接。
- 新增控制面接口时：
  - 管理面默认挂 `require_admin`（读也要求 admin）；
  - Peer 面统一走 `trusted_peer_id`，不要直接信 `X-Peer-Id`；
  - 内部接口统一走 `X-Internal-Token`。
- 发现安全问题按 [`SECURITY.md`](SECURITY.zh-CN.md) 私密报告。

---

## 测试要求

### 必须通过

```bash
cargo check --workspace --all-targets
cargo test --workspace
cargo fmt --all --check
pnpm --dir web/app exec tsc --noEmit
pnpm --dir client-gui exec tsc --noEmit
```

CI 还会跑 clippy（当前为「可见但不阻断」，历史警告清零后会加 `-D warnings`）、
Linux 单测（xvfb）、macOS `cargo check` 与 iOS 核心 crate 交叉编译。

### 涉及数据面的改动

按本项目的 **E2E 验证要求**，至少完成：

1. Windows ↔ Windows 组网互 ping；
2. Windows ↔ Linux 组网互 ping；
3. 远程桌面 E2E（Windows→Windows、Windows→Linux，画面 + 文件通道）；
4. 两节点 TCP + UDP 发布/访问用例全绿（维护者使用内部 E2E 套件；外部贡献者可提供等效证据）。

如果本地没有完整测试环境，请在 PR 中明确写出**已验证到哪一步、哪些没验证、为什么**，
不要声称「已全部验证」。

### 涉及性能的改动

必须提供修改前后的可复现基准：组网吞吐、RDP 帧率 / 延迟、CPU、内存、线程数。
没有数据就不合并。测量时请固定硬件、网络条件、版本与命令，并在 PR 中附原始数据与复现步骤；
传输层选型背景见 [`docs/transport-plan.md`](docs/transport-plan.md)。

### 涉及数据库 / 配置迁移

- 迁移必须幂等，能在旧库上重复执行。
- 提供回滚方案与升级说明。
- 补迁移测试；不要假设用户会删库重来。

---

## 跨平台一致性

**同一功能只要在多个平台存在，就必须在所有平台同步修改。** 不允许只改 Windows 就
宣布完成。

提交 / PR 说明中必须列出：

- 本功能涉及哪些平台；
- 每个平台改了什么；
- 每个平台的构建 / 测试结果；
- 某平台确实无法实现时，写明差异与原因。

平台范围包括但不限于：Windows、Linux、macOS、iOS、Android、OpenWrt、Linux 静态服务端。

---

## 提交与 PR

### 提交信息

使用 [Conventional Commits](https://www.conventionalcommits.org/) 风格：

```
feat(rdp): 支持多显示器切换
fix(client): 修复 TURN 断链后不重新分配
docs(security): 补充内部 API 密钥轮换说明
perf(quic): 降低大文件丢包下的重传开销
```

- 类型：`feat` / `fix` / `docs` / `perf` / `refactor` / `test` / `build` / `ci` / `chore`。
- 每个提交只做一件逻辑上的事；不要在一个提交里混入格式化、重命名和功能。
- 中文或英文均可；保持清晰、可搜索。
- 建议使用 `git commit -s` 添加 DCO 签名（见下文）。

### PR 流程

1. 从最新默认分支切分支，保持历史线性（rebase / squash）。
2. 填写 PR 模板：**问题、方案、影响面、平台、测试结果、截图（UI 改动）**。
3. 确保 CI 通过；新代码不引入新警告。
4. 至少一位维护者 Review 通过后合并；默认使用 squash merge。
5. 用户可见的改动请更新 [`CHANGELOG.md`](CHANGELOG.zh-CN.md) 的 `Unreleased` 段。
6. UI 改动请附截图或录屏；远程桌面 / 组网改动请附 E2E 日志摘要。

### PR 自查清单

- [ ] 关联了 Issue / Discussion
- [ ] 代码通过 `cargo fmt` / `cargo check` / `cargo test`
- [ ] 前端 `tsc` / 构建通过
- [ ] 新增 / 修改了测试
- [ ] 涉及平台已全部同步修改并验证
- [ ] 数据面 / 性能改动附基准数据
- [ ] 文档、示例配置、i18n 已更新
- [ ] 没有提交密钥、Token、数据库、日志或本机路径
- [ ] 没有无关格式化 / 重命名

---

## 开源发布物

维护者发布时运行：

```bash
pwsh -File scripts/export-open-source.ps1 -Dest dist/open-source -Force
```

只推送生成的 `dist/open-source/`。该发布物**不包含** Signal 服务端
（`crates/signal/`）、`docs/internal/`、内部 E2E / 调试脚本、证书、密钥与本地环境文件。
不要直接推送开发工作区。

## 许可证与署名

- 本项目以 **AGPL-3.0-only** 发布。提交贡献即表示你同意你的贡献以同一许可证
  （inbound = outbound）授权给本项目及下游用户。
- 目前**没有 CLA**。建议在提交时使用 Developer Certificate of Origin（DCO）：
  `git commit -s`，提交信息末尾会出现 `Signed-off-by: Your Name <you@example.com>`。
- 引入第三方代码前必须确认许可证兼容 AGPL-3.0-only，并保留原版权与许可证声明。
  不兼容的代码（例如不能与 AGPL 组合的专有代码）不能合并。
- 新增源文件建议加 SPDX 头：

  ```rust
  // SPDX-License-Identifier: AGPL-3.0-only
  ```

- 如果你代表公司贡献，请确保你有权以 AGPL-3.0-only 授权该代码。

---

## 社区渠道

- **GitHub Issues**：Bug、功能请求、平台测试报告
- **GitHub Discussions**：方案讨论、RFC、使用问答
- **Security Advisories**：安全漏洞（不要公开 Issue）
- **官网**：<https://www.taromesh.com>

维护者也是普通人，回复可能延迟。请保持耐心与礼貌；清晰的复现步骤会大大加快处理速度。
