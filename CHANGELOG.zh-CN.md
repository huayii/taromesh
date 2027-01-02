[English](CHANGELOG.md) | **简体中文**

---

# 更新日志

本文件记录 TaroMesh 的重要变更。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

> 0.2.x 处于快速迭代期：协议、配置、IPC 与数据库 schema 仍可能变化。升级前请备份
> `config.ini`、SQLite 数据库与证书，并阅读对应版本的「升级注意」。

## [Unreleased]

### 修复

- OpenWrt 组网补全两个方向的源地址转换：除 mesh→LAN 外，LAN 主机经组网访问
  对端时也从组网出口 MASQUERADE 成本机虚拟 IP。修复两台 OpenWrt 下的电脑互相
  ping/访问不通（路由器自身互 ping 正常）的问题；fw4 的 `config nat` 同时按
  出口 zone 修正为 `lan` / `taromesh` 两段。

### 计划中

- 见 [`ROADMAP.md`](ROADMAP.zh-CN.md)。

## [0.2.1] - 2027-01-01

### 修复

- 双端同时发起 SDP Offer 时不再破坏 WebRTC 会话角色与 SDP 代次。按稳定的
  peer_id 顺序只保留一个发起方，另一方撤销本端 Offer、以应答方重建，并忽略
  迟到或交叉的 Answer。这修复了组网与远程桌面停在 ICE Checking、反复出现
  Mid in answer is not in offer 与 TURN ChannelBind 403 的问题。
- 仍在使用旧版的节点主动发起 Offer 时，也能与已升级节点建立连接。所有节点
  都应升级：两端都未修复时问题仍然存在。

> 0.2.1 取代 0.2.0。0.2.0 的发布制品在本次修复之前构建，不能视为已修复版本。

## [0.2.0] - 2027-01-01

### 新增

- 多形态自动更新：服务端按平台、架构、runtime、安装形态和包变体选择制品，
  本地下发使用稳定的制品 ID。
- 安装版与便携版升级流程支持同版本共存、用户数据快照、回滚和 GUI 自动重启。
- 桌面安装包、Android APK、iOS 商店链接以及 OpenWrt 软件包和固件统一接入更新
  检查与发布流水线。
- OpenWrt 包携带 runtime 元数据（`openwrt-18.06`、`openwrt-19.07`、`openwrt-23.05`）、
  preinst 运行时守卫和 HTTPS 更新依赖。

### 修复

- PostgreSQL 启动迁移只在补出 runtime 等新列后创建多形态唯一索引，保留既有制品数据。
- OpenWrt fw3 SNAT include 设置 `reload='1'`，执行 `firewall reload` 后仍会恢复
  组网到 LAN 的 SNAT 规则。
- 旧迁移资源下载重新保留下载路由兼容，不再被新版多形态选择逻辑过滤为 404。
- HC-G60 的 23.05 源码构建只选择一个 libustream provider，并正确注入更新 runtime。
- 迁移脚本保留已绑定的 user_token；ip-full 与 libustream 的 opkg 安装会重试并校验安装状态。

---

## [0.1.1] - 2026-11-28

**首个公开开源版本。** 以 AGPL-3.0-only 发布。

### 新增

- **远程桌面（`_rdp`）**：9 位组网 ID + 密码；control / video / audio / file 四条独立
  通道；JPEG、H.264、H.265、VP8、VP9、AV1；硬件编码优先、软件回退；多显示器、顶层
  窗口、摄像头、剪贴板（文本 + 文件/文件夹）、共享白板、麦克风音频、文件传输。
- **虚拟组网**：WireGuard mesh，自动分配 `100.64.0.0/10` 虚拟 IP；允许网段（CIDR）、
  历史组网、主动/被动双侧展示、P2P / TURN 链路标识。
- **NAT 穿透**：自建 ICE / STUN / TURN；P2P 优先、TURN 回退；支持纯中继（relay-only）
  与多客户端共用 TURN。
- **多通道数据面**：QUIC 双向流 + DATAGRAM 优先，SCTP / WebRTC 兼容回退；按业务分流，
  背压与在途量控制。
- **端口发布**：TCP / UDP / HTTP(S) 发布到 Server 节点公网入口；HTTP(S) 泛域名。
- **控制面**：`web-server`（HTTP API + SQLite + 内置 `/ws`）与可选 `signal`；独立部署
  二级模式不再需要单独部署 Signal。
- **多端**：Windows / Linux / macOS 桌面端，iOS / Android 控制端，OpenWrt 路由节点，
  Linux musl 静态服务端（`clientd` + `client-web`）。
- **运维能力**：自动更新、品牌定制、用户 / 策略 / VIP、审计日志、黑白名单、TLS、
  内部 API 共享密钥、Peer 签名。
- **国际化**：桌面端、移动端与管理界面中英双语。
- **构建体系**：`scripts/build.ps1` 统一入口；Windows / Linux / macOS / iOS / Android /
  OpenWrt 独立脚本；产物统一到 `dist/<platform>/`；版本号单一真源。
- **文档**：README、CONTRIBUTING、SECURITY、CODE_OF_CONDUCT、ROADMAP、CHANGELOG、
  `.editorconfig` 与开源仓库清理。

### 变更

- **品牌重命名**：NodeDock → **TaroMesh**（全平台、二进制、服务名、目录、环境变量）。
  外部基础设施域名 `*.nodedock.dev` / `*.nodedock.net` 继续沿用，属于预期。
- **独立部署**：二级模式去除独立 Signal 依赖，`web-server` 自带 `/ws`。
- **Web 管理端 / 官网**：蓝白主题、深色模式、远程访问定位，避免 VPN / 代理 / 跨境表述。
- **OpenWrt**：拆分为 arm64 / mipsel 双形态 ipk；增加 Web 管理页登录验证与路由功能。
- **构建产物**：各平台统一同步到 `dist/`；Linux 服务端默认 musl 静态、无 RDP。
- **依赖升级**：str0m 0.24、quinn 0.11、sctp-proto 0.9；本地 patch 保留在 `vendor/`。
- **开源发布物**：新增 `scripts/export-open-source.ps1`；Signal 服务端、内部调试 /
  环境资料、内部 E2E 脚本与证书/密钥不进入公开树。
- **注释清理**：移除历史决策、日期、踩坑记录等过期注释，仅保留精简的现状说明与
  功能性指令；同步清理示例中的真实账号、内网地址与测试口令。

### 修复

- 修复 TURN 中继权限连坐、纯 TURN 下 WireGuard 不通、Windows 入站失败。
- 修复内嵌 TURN 的 idle 超时与中继断链后不重新分配。
- 修复 TURN 地址解析优先 IPv4，避免双栈域名连错地址族。
- 修复信令重启导致 `clientd` 直接退出（`UnexpectedEof` / `BrokenPipe` 归为瞬时错误）。
- 修复 `service-installer` 使用相对路径生成无效 systemd 单元。
- 修复 macOS Network Extension 的 App Nap、utun 重命名与 IPC 权限问题。
- 修复组网中转→直连切换误删直连路由导致 100% 丢包。
- 修复远程桌面 H.264 硬解下文字发虚；新增清晰优先 / 流畅优先。
- 修复 peer 上线 / 重连延迟（自适应刷新 + 信令首连不退避）。
- 修复大文件在丢包场景下的吞吐塌陷（SCTP 分片 / QUIC 流控 / 背压）。
- 修复 OpenWrt fw4 防火墙、WiFi 中继重复与诊断黑屏。

### 安全

- `/api/v1/internal/*` 增加 `X-Internal-Token` 共享密钥（常量时间比较，fail-closed）。
- 管理面读写一律要求 admin，修复普通用户越权读取全局节点 / 用户资料。
- 移除公开默认口令：`admin` 与 `system_server` 未配置时随机生成，只在启动日志打印一次；
  存量库的公开默认值自动轮换。
- Peer 面增加 `X-Peer-Signature`，Web Server 不直接信任客户端自带的 `X-Peer-Id`。
- 文件传输限制在 `shared_dir` 根内，拒绝绝对路径、`..` 与越界符号链接。
- 退役写死的内网默认 TURN 地址，避免跨服务器中继失配。

### 已知限制

- 9 位 ID 的查询 / 分配接口尚无专门速率限制；公网暴露请在前置代理限流。
- 自动更新依赖 HTTPS + SHA-256；制品签名验证仍在规划中。
- macOS 被控端受 TCC 限制，需在登录会话授予屏幕录制 / 辅助功能权限。
- iOS / Android 当前只做控制端，不做被控端。
- Linux Wayland 覆盖 GNOME Mutter；纯 wlroots（Sway 等）尚未接线。
- 远程桌面音频当前只传主机麦克风，尚未采集系统回放（loopback）。
- 0.1.x 协议 / 配置 / IPC 可能变化，不保证跨版本兼容。

---

## [0.1.0] - 2026-11-27

内部里程碑，**未公开发布**。主要完成：

- 远程桌面、组网、端口发布三条主链路贯通；
- Windows / Linux / macOS / iOS / Android / OpenWrt 多端构建；
- 控制面、账号体系、品牌定制、审计与访问控制；
- QUIC 数据面接入与 SCTP 回退；
- 自动更新与版本单一真源；
- 安全加固第一批（内部 API 鉴权、管理面 RBAC、默认口令随机化）。

更早的历史决策与踩坑记录保留在维护者内部资料中；公开仓库以 `git log` 与本文为准。

---

## 升级注意

### 0.1.0 → 0.1.1

- 品牌与二进制名称由 NodeDock 改为 TaroMesh；旧服务名 / 目录需要迁移，
  参考 `scripts/migrate-nodedock-to-taromesh.ps1` / `.sh`。
- 独立部署请把客户端 `[Service] control_server_url` 指向自建 `web-server`；
  不再需要单独部署 Signal。
- 存量部署升级后，`system_server` 的公开默认 Token 会被自动轮换；使用
  `--user-token` 注册的 Server 节点需要更新为新 Token（或提前配置固定值）。
- 升级前备份 SQLite 数据库与 `config.ini`。

[Unreleased]: https://github.com/taromesh/taromesh/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/taromesh/taromesh/releases/tag/v0.1.1
[0.1.0]: https://github.com/taromesh/taromesh/releases/tag/v0.1.0
