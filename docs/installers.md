# 安装程序（Windows / Linux）

安装程序由构建脚本自动产出，不依赖手工步骤：

| 平台 | 构建命令 | 产物 |
| --- | --- | --- |
| Windows x64/arm64 | `pwsh -File scripts/build.ps1 -Components all -Package` | `dist/windows/TaroMesh-Setup-<版本>-<x64\|arm64>.exe` + `TaroMesh-<版本>-<x64\|arm64>.zip` |
| Linux（Windows 开发机） | `pwsh -File scripts/build-linux.ps1 -Static` | `dist/linux-static/taromesh-server-<版本>-linux-x86_64.run` / `.zip`、`taromesh-web-server-...run` / `.zip` |
| Linux（Linux 本机，x64/arm64） | `pwsh -File scripts/build.ps1 -Platform linux -Static -Package` | 同上（架构取目标机架构） |

安装程序支持**中文 / English**：Windows 启动时弹出语言选择（卸载器复用上次选择）；
Linux 按 `$LANG` 自动选择，也可显式 `--lang=zh` / `--lang=en`。

## 通用行为

- **只认“安装程序装过”的实例**：Windows 用注册表 `Uninstall\TaroMesh`，
  Linux 用 `/var/lib/taromesh/install.ini`（以及旧的服务单元）。绿色解压目录
  没有这些标记，不会被当成已安装，也不会被安装程序删改。
- **升级 = 先卸载旧程序，再装新程序**：配置文件存在时**绝不覆盖**；
  旧版本卸载时也**不删除**配置与数据。
- **安装版自动更新保留安装器文件**：Windows 更新会保留/恢复 `uninstall.exe`，
  Linux 桌面版会保留 `/opt/taromesh/uninstall.sh` 与 `bin/` 等价安装布局；
  系统配置（ProgramData / `/etc`）不会被 zip 内模板配置遮蔽。
- **安装版自动更新优先运行安装器**：服务端为 `installed` 安装形态下发对应的
  NSIS / `.run` 安装器（`upgrade_mode=run-installer`）。更新器不再用绿色 zip
  替换安装目录，而是备份旧程序 + `install.ini` + 用户数据快照后静默运行安装器：
  Windows 为 `/S`；Linux 为 `sh <installer> --skip-deps --force`
  （有 `service_user` 时追加 `--user=<用户>`）。安装器失败、版本校验失败或
  服务未运行时恢复旧程序/清单/配置/SQLite（含 `-wal`/`-shm`）并重启旧服务。
  没有安装器行时服务端会回退到绿色 zip，仍按目录交换升级。
- **安装时自动注册服务**（Windows 由 UAC 提权；Linux 需要 root/sudo）。
- **自带卸载程序**：卸载会停止并删除服务、删除程序文件；配置与数据默认保留，
  `--purge` / `/PURGE` 才一并删除。

## Windows

安装布局：

```text
C:\Program Files\TaroMesh\
  client-gui.exe
  taromesh-updater.exe
  uninstall.exe
  service\
    client.exe
    service-installer.exe
    taromesh-tray.exe
    wintun.dll
C:\ProgramData\TaroMesh\
  config.ini          # 已存在时不覆盖
  certs\dev-ca.crt
  *.db / *-shared\    # 运行数据（服务的工作目录）
```

流程：

1. 安装器以管理员权限启动（UAC 即“要求授权”）。
2. 读 `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\TaroMesh`
   的 `InstallLocation`（也兼容旧 Tauri 每用户安装的 HKCU 项）；存在旧安装
   时先把它的配置/数据库迁移到 ProgramData（目标已存在则不覆盖），再静默
   运行旧 `uninstall.exe /S`，等它释放文件后沿用原安装目录（每用户安装
   不沿用，避免把系统服务装进用户目录）。
3. 复制程序文件；配置/CA 仅在缺失时写入 `C:\ProgramData\TaroMesh`。
4. 调用 `service\service-installer.exe install ... --config ... --data-dir ...`
   注册并启动 Windows 服务（LocalSystem）。
5. 完成页提供“运行 TaroMesh 界面”复选框（**默认勾选**）；勾选后以当前
   登录用户（非管理员）身份启动 `client-gui.exe`。
6. 写控制面板卸载项、开始菜单/桌面快捷方式与 `uninstall.exe`。

签名（构建时自动执行）：

```powershell
# 正式证书（推荐）
$env:TAROMESH_WIN_SIGN_PFX = "C:\path\codesign.pfx"
$env:TAROMESH_WIN_SIGN_PASSWORD = "..."
pwsh -File scripts/build.ps1 -Components all -Package

# 或使用证书存储里的指纹
$env:TAROMESH_WIN_SIGN_THUMBPRINT = "<sha1>"

# 跳过签名
pwsh -File scripts/package-windows-installer.ps1 ... -NoSign
```

没有配置证书时，构建脚本会生成/复用一张 `CN=TaroMesh Development Code
Signing` 的开发自签名证书并签名；它只能证明文件未被篡改，**不能消除
SmartScreen 提示**。正式对外发布请使用 CA 签发的代码签名证书。

卸载：

```text
uninstall.exe            # 删除服务 + 程序文件，保留 ProgramData\TaroMesh
uninstall.exe /S         # 静默卸载（升级时使用）
uninstall.exe /PURGE     # 连同配置和数据一起删除
```

## Linux 桌面版（client + 远程桌面）

构建：

```powershell
# Windows 开发机 -> Linux 构建机（非 -Static）
pwsh -File scripts/build-linux.ps1 -BuildHost <host>
# 或 Linux 本机
pwsh -File scripts/build.ps1 -Platform linux -Package
```

产物：

```text
dist/linux/taromesh-desktop-<版本>-linux-<x86_64|aarch64>.zip   # 绿色文件夹
dist/linux/taromesh-desktop-<版本>-linux-<x86_64|aarch64>.run   # 自解压安装器
```

Windows 每个架构只保留两份产物：`TaroMesh-Setup-<版本>-<x64|arm64>.exe`
安装程序与 `TaroMesh-<版本>-<x64|arm64>.zip` 绿色文件夹；不再附带 Tauri 的
`TaroMesh_x.x.x_x64-setup.exe` / `TaroMesh_x.x.x_x64_en-US.msi`。绿色 zip 与安装
目录同布局（根目录含 `client-gui.exe`、`taromesh-updater.exe`、`service/`），
可直接作为自动更新制品。

安装布局：

```text
/opt/taromesh/client-gui           桌面界面
/opt/taromesh/taromesh-updater -> bin/taromesh-updater  自动更新器
/opt/taromesh/bin/client           RDP/组网守护进程
/opt/taromesh/bin/taromesh-updater 自动更新器（check/download/apply/rollback）
/opt/taromesh/bin/service-installer
/opt/taromesh/bin/taromesh-tray
/opt/taromesh/service/client -> ../bin/client   （GUI 按此路径找守护进程）
/etc/taromesh/config.ini           配置（已存在不覆盖）
/var/lib/taromesh/                 数据/日志/install.ini
/usr/share/applications/taromesh.desktop
/usr/share/icons/hicolor/256x256/apps/taromesh.png
```

安装脚本会先做**环境检测**：

- 支持 x86_64 与 aarch64（包架构必须与目标机一致）；必须是 glibc（Alpine/OpenWrt 等 musl 系统直接拒绝，改用 server static 包）；
- 需要 systemd；需要目标桌面用户已登录 X11/Wayland 图形会话（否则拒绝，`--force` 可跳过）；
- 检查 `/dev/net/tun`；检查 `bin/client` 与 `bin/client-gui` 的 `ldd` 依赖和 glibc 版本。

检测通过后按发行版自动安装运行依赖（GTK3/WebKitGTK 4.1/XCB/ALSA/FFmpeg 等）：

- Debian/Ubuntu：apt（自动处理 24.04+ 的 `libgtk-3-0t64`/`libasound2t64`）
- Fedora/RHEL：dnf/yum（`webkit2gtk4.1` 等）
- openSUSE：zypper
- Arch：pacman

服务以**桌面登录用户**运行（`--user`/`SUDO_USER`，不是 root），并授予
`CAP_NET_ADMIN/CAP_NET_RAW`，这样远程桌面能访问该用户的图形会话。安装时
可加 `--no-service` 只装文件/菜单，或 `--skip-deps` 跳过依赖安装。

> glibc 基线取决于构建机：在 Ubuntu 24.04 构建需要目标机 glibc ≥ 2.39，
> 在更新的发行版构建基线更高。安装器会用 `ldd` 发现版本过旧并给出提示。

## Linux（服务器节点 static）

产物（x86_64 / aarch64）：

```text
taromesh-server-<版本>-linux-<架构>.zip   解压后 sudo sh install.sh
taromesh-server-<版本>-linux-<架构>.run   单文件安装器：sudo sh xxx.run
```

包内布局：

```text
install.sh / uninstall.sh
bin/clientd  bin/client-web          # musl 静态、无 RDP；不含 web-server / Signal
share/config.ini.example
certs/dev-ca.crt
VERSION / ARCH
```

安装布局：

```text
/opt/taromesh/bin/...       程序（musl 静态，GLIBC 无关）
/etc/taromesh/config.ini    配置（已存在时不覆盖）
/var/lib/taromesh/          数据、日志、install.ini
```

安装脚本会：

1. 按 `apt-get` / `dnf` / `yum` / `zypper` / `pacman` / `apk` / `opkg`
   自动安装运行依赖（静态版主要是 `ca-certificates`；如果包内带了动态链接
   的 `client`，再补 XCB/ALSA/FFmpeg）。`--skip-deps` 可跳过。
2. 检测旧安装（manifest / 旧服务单元）→ 运行旧 `uninstall.sh --keep-config`
   → 安装新文件。
3. 创建系统用户 `taromesh`（失败时回退 root），准备配置/数据目录；
   `config.ini` 只在缺失时创建并默认 `mode=server`。
4. 按 init 系统注册服务：
   - **systemd**：`taromesh-clientd`、`taromesh-clientweb`，
     普通用户运行并授予 `CAP_NET_ADMIN/CAP_NET_RAW`；
   - **OpenRC**（Alpine/Gentoo）：`/etc/init.d/taromesh-clientd`，
     root 运行以保证 TUN；
   - **SysV**（`update-rc.d`/`chkconfig`）：同名 init 脚本，root 运行。
   - 都没有时只安装文件并提示手动启动命令。

卸载：

```bash
sudo /opt/taromesh/uninstall.sh            # 停服务 + 删程序，保留配置/数据
sudo /opt/taromesh/uninstall.sh --purge    # 一并删除 /etc/taromesh 与 /var/lib/taromesh
sudo taromesh-uninstall                    # 等价入口（/usr/local/sbin 符号链接）
```

## Linux Web Server（独立控制面，musl 静态）

产物（x86_64 / aarch64）：

```text
taromesh-web-server-<版本>-linux-<架构>.zip   绿色文件夹
taromesh-web-server-<版本>-linux-<架构>.run   自解压安装器
```

包内只有 `bin/web-server`（musl 全静态，自带 `/ws` 控制通道与内嵌管理端），
不需要也不包含 Signal。安装脚本仅面向 systemd 发行版：

```bash
sudo sh taromesh-web-server-<版本>-linux-x86_64.run
# 可选参数：--skip-deps --no-service --prefix=DIR --config-dir=DIR --data-dir=DIR --lang=zh|en
```

默认目录：

```text
/opt/taromesh-web-server/bin/web-server       程序
/etc/taromesh-web-server/config.ini           配置（已存在不覆盖）
/var/lib/taromesh-web-server/                 工作目录：SQLite、日志、certs、artifacts/update
```

首次启动会随机生成管理员口令，只在日志打印一次：
`sudo journalctl -u taromesh-web-server -n 80 --no-pager`。
默认监听 `0.0.0.0:7080`（明文 HTTP；生产请配置 `tls_cert_file`/`tls_key_file`
或前置 Caddy/Nginx）。客户端统一填 `[Service] control_server_url=https://<域名>:7080`
（自签证书同时用 `signal_ca_file` 指向其 CA），不需要部署 Signal。
卸载：`sudo /opt/taromesh-web-server/uninstall.sh`（默认保留配置与数据；`--purge` 全删）。
升级、自动更新制品导入与 PostgreSQL 配置见 `docs/auto-update.md` 与官网文档。

## 相关代码改动

安装程序布局把“程序文件”和“可写运行数据”分开，因此：

- `appconfig::discover` 在程序目录及上一级都没有配置时，回退到
  `%ProgramData%\TaroMesh\config.ini`（Windows）或 `/etc/taromesh/config.ini`
  （Linux）；绿色包/显式 `--config` 永远优先。
- `service-installer` 新增 `--data-dir <目录>`：服务工作目录设为该目录，
  并给守护进程追加 `--home <目录>`（SQLite/日志/rdp-shared 不再写 Program Files）。
- GUI 以配置所在目录推导运行数据目录，并在安装服务时把 `--data-dir`
  传给安装器；`status` 也显式传 `--config`，保证按实例名查到正确的服务。
