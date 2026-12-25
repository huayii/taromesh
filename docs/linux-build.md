# Linux 一键构建 / 测试

## 无桌面 Linux 服务器版（静态 musl，无 RDP）

适合**没有桌面环境、GLIBC 版本较旧**的服务器（Debian 11 / Ubuntu 20.04 /
CentOS 7 等）。产物是纯静态 ELF：

```text
clientd      # 守护进程：组网、内网穿透、内嵌 TURN、泛域名 HTTP/HTTPS
client-web   # 独立 Web 管理界面（客户端管理页面，停止不影响 clientd 数据面）
```

特点：

- **不依赖目标机 GLIBC**（musl 静态链接），不会再出现
  `version 'GLIBC_2.38' not found`；
- **不编译 RDP**：不链接 `libxcb-shm0` / `libxcb-randr0` / `libasound2`，
  不需要桌面、X11、FFmpeg；
- `clientd` 与 `client-web` 是**两个进程**：`client-web` 只通过本机 IPC
  读写控制面，停掉它只影响管理页面；clientd 的隧道/中继继续运行。

### 构建（Windows 开发机 → Linux 构建机）

```powershell
# 1) 本机先构建前端（client-web 内嵌 client-gui/ui-dist）
pnpm --dir client-gui build

# 2) 同步源码到构建机，静态编译、跑静态版单测、回传并归档
#    默认构建机是 rustdevhost；本次验证使用 devserver：
.\scripts\build-linux.ps1 -Static -BuildHost user@build-host

# 只构建、不测试 / 不部署
.\scripts\build-linux.ps1 -Static -BuildHost user@build-host -SkipTests -SkipDeploy
```

产物：

```text
dist\linux-static\clientd
dist\linux-static\client-web
artifacts\linux-static\<时间戳>\clientd
artifacts\linux-static\<时间戳>\client-web
artifacts\linux-static\<时间戳>\build-info.txt   # SHA-256 + feature 组合
```

构建机要求：

```bash
rustup target add x86_64-unknown-linux-musl
sudo apt-get install -y musl-tools        # 提供 musl-gcc（ring/libsqlite3 的 C 代码）
```

### 在 Linux 本机构建

```bash
pnpm --dir client-gui build
pwsh -File scripts/build.ps1 -Platform linux -Static -Package -Test
```

等价命令（可直接放进 CI）：

```bash
export CC_x86_64_unknown_linux_musl=musl-gcc
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc
cargo build --release --locked --target x86_64-unknown-linux-musl \
  --no-default-features --features "server,web-ui" \
  -p client --bin clientd --bin client-web
```

验证静态链接：

```bash
file clientd        # ELF 64-bit ... statically linked
ldd clientd         # not a dynamic executable
```

### 运行（不再需要 sudo）

`/lib/x86_64-linux-gnu/libc.so.6: version 'GLIBC_2.38' not found` 只说明
二进制是在更新 GLIBC 的系统上编译的；换成本静态版即可。

`clientd` 需要 `sudo` 的另一个常见原因是**运行目录不可写**：旧版默认把
SQLite 库写到可执行文件目录，而 `/usr/local/bin`、`/opt/taromesh` 通常归
root 所有，普通用户启动时报 `unable to open database file`。现在自动
回退：

1. `--home` / `TAROMESH_HOME`；
2. 可执行文件目录（可写时，绿色包行为不变）；
3. `config.ini` 所在目录；
4. 当前工作目录；
5. 用户数据目录（`$XDG_DATA_HOME/taromesh` 或 `~/.local/share/taromesh`）。

推荐把配置与数据分开固定（`config.ini` 需要可写，见文末 systemd 说明）：

```bash
sudo mkdir -p /etc/taromesh /var/lib/taromesh
sudo chown "$USER" /var/lib/taromesh
./clientd    --config /etc/taromesh/config.ini --home /var/lib/taromesh
./client-web --config /etc/taromesh/config.ini
```

无 WireGuard / RDP、只用 HTTP + TURN 的服务器最小配置：

```ini
[Service]
signal=wss://ws.taromesh.com/ws
mode=server
user_token=<控制面用户 Token>
database=taromesh.db
ipc_port=7420

[Wireguard]
enabled=0

[Rdp]
enabled=0

[Publish]
enabled=1

[Http]
enabled=1
http_listen=0.0.0.0:8080
https_listen=0.0.0.0:8443
base_domain=example.com
cert_file=/etc/taromesh/certs/wildcard.crt
key_file=/etc/taromesh/certs/wildcard.key

[Turn]
enabled=1
udp_listen=0.0.0.0:3478
tcp_listen=0.0.0.0:3478
internal_tcp_listen=127.0.0.1:53490
external_ip=<公网 IP>
realm=taromesh
username=<TURN 用户名>
password=<TURN 密码>
relay_port_begin=49152
relay_port_end=65535

[Web]
listen=0.0.0.0:7081
```

说明：

- 8080/8443/3478/7081 都是非特权端口，普通用户即可绑定，**不需要 sudo**；
- `cert_file` / `key_file` 必须对运行用户可读（通常 `chmod 640` + 同组即可）；
- `[Wireguard]`、`[Rdp]`、`[Publish]` 至少启用一项（当前配置启用内网穿透）；
- `client-web` 用同一个 `--config` 启动，实例 ID 由配置路径派生，自动连上
  `clientd` 的 IPC（Unix socket / 127.0.0.1 回环）；
- 管理页面默认 `http://<服务器IP>:7081/`，首次打开会要求设置登录密码。

systemd 示例（两个 unit，客户端管理界面可以单独停止）：

```ini
# /etc/systemd/system/taromesh-clientd.service
[Unit]
Description=TaroMesh clientd
After=network-online.target
Wants=network-online.target
[Service]
Type=simple
User=taromesh
Group=taromesh
ExecStart=/opt/taromesh/clientd --config /etc/taromesh/config.ini --home /var/lib/taromesh
Restart=always
RestartSec=3
[Install]
WantedBy=multi-user.target
```

```ini
# /etc/systemd/system/taromesh-clientweb.service
[Unit]
Description=TaroMesh client-web (management UI)
After=taromesh-clientd.service
[Service]
Type=simple
User=taromesh
Group=taromesh
ExecStart=/opt/taromesh/client-web --config /etc/taromesh/config.ini
Restart=always
RestartSec=3
[Install]
WantedBy=multi-user.target
```

> `clientd` 与 `client-web` 必须用**同一个用户**运行，否则 Unix socket 的
> 权限会阻止管理进程连接 IPC（也可给两者相同的 `--home` 与用户组）。
>
> 两者都会回写 `config.ini`：`clientd` 写入分配的 node_id / 用户 Token，
> `client-web` 写入管理界面的登录凭据。因此 `config.ini` 必须对运行用户
> **可写**（例如 `chown -R taromesh:taromesh /etc/taromesh`）。`/var/lib/taromesh`
> 只放 SQLite 与运行时文件，可以用更严格的权限。

## 原有 glibc 构建流程

统一入口见 [`scripts/build.ps1`](../scripts/build.ps1) 与 [`README.md`](../README.md)。在 Linux 本机可直接运行：

```bash
pwsh -File scripts/build.ps1 -Platform linux -Components all -Package
```

Windows 通过 SSH 构建 Linux 仍使用本文件下面介绍的远程脚本。

Windows 侧远程脚本：`scripts/build-linux.ps1`

```powershell
# 默认：同步到 user@build-host，release 构建 + workspace 测试，
# 复制产物回 dist/linux，并部署到 user@build-host
.\scripts\build-linux.ps1

# 复用 rustdevhost 上已有依赖缓存（推荐）
.\scripts\build-linux.ps1 -CargoTargetDir "~/taromesh-linux/target"

# 只构建、不测试
.\scripts\build-linux.ps1 -SkipTests

# 只验证 RDP host/client + rdp-probe（不构建 GUI/静态 Web）
.\scripts\build-linux.ps1 -RdpOnly

# 跳过 Tauri GUI（构建机没有 WebKitGTK/pnpm 时使用）
.\scripts\build-linux.ps1 -SkipGui

# 不复制回本机 / 不部署到测试机
.\scripts\build-linux.ps1 -NoCopyBack -SkipDeploy
```

脚本做四件事：

1. 用 `git ls-files -co --exclude-standard` 打包 tracked + 未忽略的新文件，
   并额外带上被 `.gitignore` 排除、但 `rust-embed` 编译需要的 `web/dist/`；
2. 上传到 `rustdevhost:~/taromesh-linux`，保留 `target` 做增量编译；
3. 在远端执行 `scripts/linux-build-test.sh`：
   - `cargo build --release --workspace`
   - `cargo test --workspace --no-fail-fast -- --test-threads=4`（无 DISPLAY 时
     自动套 `xvfb-run`，RDP display 测试也能跑）
   - `cargo build --release -p client --bin rdp-probe`
   - `cargo build --release -p client --features server --bin clientd`
   - `cargo build --release -p client --features update --bin taromesh-updater`
   `-RdpOnly` 时改为执行 `scripts/rdp-linux-test.sh`，只检查 `rdp` host 和
   `rdp-probe`，不要求 Web/GUI 依赖。
4. 在构建机原生执行 `pnpm tauri build --no-bundle` 生成 Linux 桌面端；
   `-SkipGui` 或 `-RdpOnly` 可跳过。
5. 默认把 `client` / `client-gui` / `service-installer` / `taromesh-tray` /
   `taromesh-updater` / `ipc-probe` / `web-server` / `signal` / `rdp-probe`
   复制到本机 `dist/linux`，再部署到 `devserver:~/taromesh-linux-bin`。

前提：

- Windows 有 OpenSSH（`ssh`/`scp`）和 `tar`（Windows 10+ 自带）；
- 两台 Linux 已配置好 SSH 免密登录；
- 构建机 `rustdevhost` 的 `cargo` 在 `~/.cargo/bin`，脚本会自动加入 PATH；
- 本机已有 `web/dist/`（`cd web/app && pnpm build` 生成）；`-RdpOnly` 不需要。
- Linux RDP host 需要 FFmpeg、X11/XCB、ALSA 开发包：
  ```bash
  sudo bash scripts/linux-rdp-deps.sh
  ```
  该脚本支持 Debian/Ubuntu，会安装 `ffmpeg`、`xvfb`、`libasound2-dev`、
  `libxcb-*dev`、`libxkbcommon-dev` 等。
- 无桌面的构建机用 `xvfb-run` 跑 RDP display 测试；`scripts/rdp-linux-test.sh`
  会自动处理。

单元测试不需要 sudo；后续若要跑需要 TUN / systemd 的 E2E，使用
`TAROMESH_SUDO_PW` 环境变量或脚本内网测试默认密码。

## 直接 RDP 互通性探针

`rdp-probe` 绕过 SaaS 信令/转发，直接启动真实 `_rdp` host 协议或连接真实
controller 通道，用于 Windows/Linux 间排查：

```bash
# Linux host（无桌面时套 Xvfb）
xvfb-run -a -s "-screen 0 1280x720x24" \
  ./target/release/rdp-probe host --bind 0.0.0.0:47123 \
  --password probe123 --codec h264

# 另一台机器（Windows/Linux 均可）
./rdp-probe client --addr <host-ip>:47123 --password probe123 \
  --expect-codec h264 --verify-whiteboard
```

它会检查视频帧、文件 RPC、白板笔迹恢复；host 加 `--audio` 或
`--source camera:0` 可验证音频/摄像头通道。

## Linux 系统服务：TUN 权限与日志

绿色包在 Linux 上以普通用户身份安装 systemd 服务，`backend=system` 时
创建 TUN/写路由需要 `CAP_NET_ADMIN`。安装器生成的 unit 会包含：

```ini
User=taromesh
Environment=HOME="/home/taromesh"
Environment=TAROMESH_LOG_FILE="/path/to/service/service-daemon.log"
AmbientCapabilities=CAP_NET_ADMIN CAP_NET_RAW
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW
```

没有这些 capability 时，日志会出现：

```text
WireGuard 真实 TUN 设备不可用
TUN device error: Failed to open TUN device: Operation not permitted (os error 1)
```

GUI 首页因此显示“虚拟 IP 未就绪”。重新安装/启动服务后 `ip -br addr`
应出现 `taromeshwg`，IPC 的 `wireguard.running=true`，并且
`service/service-daemon.log` 会生成（systemd 的 journal 里仍有同样的
完整日志，但不再要求用户去翻 journal）。

## 安装程序（推荐给服务器部署）

静态构建产物可以直接打成带安装/卸载程序的发布包：

```bash
# Linux 本机
pwsh -File scripts/build.ps1 -Platform linux -Static -Package

# Windows 开发机（SSH 到 Linux 构建机）
pwsh -File scripts/build-linux.ps1 -Static
```

产物：

```text
dist/linux-static/taromesh-<版本>-linux-x86_64.tar.gz
dist/linux-static/taromesh-<版本>-linux-x86_64.run
```

安装/卸载：

```bash
sudo sh taromesh-<版本>-linux-x86_64.run          # 或解压后 sudo sh install.sh
sudo sh taromesh-<版本>-linux-x86_64.run --lang=en
sudo /opt/taromesh/uninstall.sh                   # 保留配置/数据
sudo /opt/taromesh/uninstall.sh --purge           # 全删
```

安装脚本会自动识别 apt/dnf/yum/zypper/pacman/apk/opkg 安装依赖，并按
systemd / OpenRC / SysV 注册服务；升级时先卸载旧程序、保留配置与数据。
详见 [`docs/installers.md`](installers.md)。

## Linux 桌面版（client + 远程桌面）

非静态构建（需要图形会话与 GTK/WebKitGTK 运行环境）：

```powershell
# Windows 开发机 -> Linux 构建机
pwsh -File scripts/build-linux.ps1 -BuildHost <linux-host>

# Linux 本机
pwsh -File scripts/build.ps1 -Platform linux -Package
```

产物：

```text
dist/linux/taromesh-desktop-<版本>-linux-x86_64.tar.gz
dist/linux/taromesh-desktop-<版本>-linux-x86_64.run
```

安装器会检测 x86_64/glibc/systemd/目标用户的图形会话，并按发行版自动安装
GTK3/WebKitGTK 4.1/XCB/ALSA/FFmpeg 等依赖；服务以桌面登录用户运行并授予
TUN 所需 capability。详见 [`docs/installers.md`](installers.md)。
