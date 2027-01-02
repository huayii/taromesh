# 统一自动更新

TAROMESH 全平台（Windows / Linux / macOS / iOS / Android / OpenWrt）的自动更新。

## 设计原则（传输效率红线）

更新是**旁路**能力，绝不进入数据面（逐包/逐帧路径）：

- 桌面端：网络检查/下载放在独立短命进程 **`taromesh-updater`**（由 GUI 拉起，
  类似 `service-installer`/`taromesh-tray`），**不进长驻守护进程** `client`/`clientd`。
- 移动端：网络请求在宿主层（Kotlin `UpdateManager` / Swift `UpdateManager`），
  Rust 只负责 URL 解析与 SHA-256 校验（经 FFI）。
- OpenWrt：独立 shell 脚本 `taromesh-update`；常规机型用 `opkg install`，
  16MB MIPS 机型用整机固件 `sysupgrade -c`。
- 今后若任何长驻进程要加后台检查，必须用「容量 1 的有界队列 + `try_send`
  丢弃 + 独立 worker」，同 `service_manager.rs` 的 `emit` 纪律。

## 平台差异（强制文档化）

| 平台 | 启动自动检查 | 强制更新（当前版本 < `min_version`）行为 |
|---|---|---|
| Windows / Linux / macOS | GUI 启动后异步调用 `taromesh-updater check` | 自动后台触发 `taromesh-updater download/apply`（下载→SHA-256→原子替换→重启服务；提权按平台弹 UAC/polkit/osascript） |
| OpenWrt | 管理界面启动后异步请求守护进程同源接口 `GET /api/update/check`（由设备上的 `taromesh-update check` 按实际机型查询） | 自动调用守护进程 `POST /api/update/apply` 在后台执行 `taromesh-update apply`：常规机型（含 NanoPi-R2S）下载 IPK → SHA-256 → `opkg install` → 重启服务；四个 16MB MIPS 机型下载整机 ROM → SHA-256 → `sysupgrade -c`（保留配置） |
| Android | App 启动后异步 `UpdateManager.check` | 醒目且不可忽略的更新对话框，引导「立即更新」（下载 APK → Rust 校验 SHA-256 → 系统安装器侧载）或打开官网下载页 |
| iOS | App 启动后异步 `UpdateManager.check` | 醒目更新提示，引导跳转清单链接（App Store/下载链接），缺失时回落官网下载页；**无法自更新** |

## 更新地址解析（唯一来源：Rust `client::config::resolve_update_base_url`）

客户端默认只访问官方更新入口：**`https://update.taromesh.com`**（DNS 指向与官网相同的站点；官网 `https://www.taromesh.com` 可能因备案/网络环境不可达）。该站点
通过 `/api/v1/update/*` 反向代理把请求转发到具体 web-server。这样：

- 独立部署的用户即使自建 web-server 长期不升级或改了配置，客户端仍然能
  拿到正确的更新清单；
- 官方与社区版共用同一个稳定入口，不需要用户理解 web-server 拓扑。

优先级（非空才生效）：

1. `$TAROMESH_AUTO_UPDATE` 环境变量（完整 base URL）。
2. `config.ini` `[Service] auto_update_url`（默认 `https://update.taromesh.com`）。
3. 官方默认地址（与 2 相同的常量 `DEFAULT_UPDATE_BASE_URL`）。
4. 不会由 `control_server_url` 或 `signal` 推导。

测试环境把 `auto_update_url` 改成可达的 taromesh-web 即可，例如
`http://192.0.2.5:3000`（taromesh-web 会代理到 `TAROMESH_API_BASE_URL`）。
对应配置模板里的 `signal` 留空时默认连接社区信令 `wss://ws.taromesh.com/ws`，测试时同样可覆盖。

## taromesh-web 更新代理

`taromesh-web/src/app/api/v1/update/[...path]/route.ts` 把
`GET /api/v1/update/*` 转发到 `TAROMESH_API_BASE_URL`，并透传
`content-type` / `content-length` / `content-range` / `accept-ranges` 等响应头，
支持下载的 Range 续传。管理端的 artifacts 接口不在此暴露。

## web-server 端点

制品存放在 web-server 的 `artifact_dir`（默认 `./artifacts/update`），或由
外部地址（`url_type=external`）托管。

公开（限流）：

- `GET /api/v1/update/check?platform=&arch=&channel=&current_version=&runtime=&install_kind=&variant=`
  → `{"update_available":true,"latest_version","min_version","version_code",
  "url_type","url","sha256","size","notes","runtime","install_kind","variant",
  "upgrade_mode","file_name","message"}`；无更新或没有兼容制品时
  `{"update_available":false}`（后者 `message` 说明原因）。`url` 为按制品 ID
  唯一定位的下载地址。桌面更新器会把这个 `message` 透出给 GUI，OpenWrt
  更新脚本会写进日志，不再误报“已是最新版本”。
- `GET /api/v1/update/download/id/:id` → 按制品 ID 唯一下载本地制品，支持
  `Range` 续传（206）。新检查响应返回的就是这个地址，同版本多形态不会串包。
- `GET /api/v1/update/download/:platform/:arch/:version` → 兼容旧客户端的
  下载入口，按旧规则（legacy 行或绿色端口包）选行。

### 安装形态与 runtime

`runtime` / `install_kind` / `variant` 是制品选择键，和 `platform`/`arch` 一起
参与唯一约束 `(platform, arch, runtime, install_kind, variant, channel, version)`。
服务端先选版本，再在同版本的兼容行里选优先级最高的：

| 客户端 | 上报 | 选行规则 |
|---|---|---|
| Windows/Linux 安装版 | `install_kind=installed`、`variant=nsis` / `run` | 优先安装器行（`upgrade_mode=run-installer`）；没有时回退到绿色 zip（`replace-dir`） |
| Windows/Linux 绿色包 | `install_kind=portable`、`variant=zip` | 只拿绿色 zip（`replace-dir`），不会拿到安装器 |
| macOS | `install_kind=app`、`variant=app` | 只拿 `replace-app` 的 app zip |
| Android | `install_kind=apk`、`variant=apk` | 只拿 APK（`upgrade_mode=apk`） |
| iOS | `install_kind=store`、`variant=link` | 只拿链接行（`store-link`），没有本地文件 |
| OpenWrt | 精确 opkg 架构 + `runtime=openwrt-<主>.<次>`、`install_kind=opkg`、`variant=ipk-plain` / `ipk-compressed` | 必须 runtime 完全匹配，优先同变体 IPK，否则任意 IPK；旧的无 runtime 行不会发给新脚本 |

旧客户端（不带新参数）只拿 legacy 行，或 Windows/Linux 的绿色 zip、macOS 的
app zip、Android APK；**不会被下发桌面安装器**。OpenWrt 旧脚本只拿旧行。
`upgrade_mode` 取值：`replace-dir`、`replace-app`、`run-installer`、`opkg`、
`apk`、`store-link`。

OpenWrt 旧更新脚本不认识 runtime/variant，只查询 legacy 行。

- 对四个 16MB MIPS 机型，更新源在 legacy `openwrt/mips` 和 18.06/19.07 的
  IPK 槽位登记一个极小的 `taromesh-firmware-upgrade-<版本>.ipk` 过渡包；旧
  更新器仍按原流程安装它，其 preinst 随即升级整机固件。
- NanoPi-R2S（aarch64，OpenWrt 19.07）仍走 IPK 更新，但它的 0.1.9 只查询
  legacy `openwrt/aarch64`，不发送 runtime。该槽位必须指向 19.07 的
  `aarch64_cortex-a53` plain IPK；若误指向 23.05 的通用 aarch64 包，包内
  runtime 守卫会中止安装。安装该 19.07 IPK 后，0.2.1 更新器会从
  `/etc/openwrt_release` 解析 `openwrt-19.07`，后续更新使用带 runtime 的
  精确槽位。发布清单生成器会把 legacy aarch64 行固定到 19.07 包。
- 其它旧设备首次升级到新协议仍需要按设备 opkg 架构与 OpenWrt 版本手动安装
  一次对应 IPK（如 `taromesh-openwrt-19.07-mipsel_24kc-compressed-<版本>.ipk`）
  或重刷 ROM；之后脚本会精确上报并只接受匹配 runtime 的包。

### 16MB MIPS 机型：整机固件更新

以下机型的 `/overlay` 只有约 5MB，装不下完整 taromesh IPK，不能走 opkg 自更新：

- `zbt-we826-16M`（ramips/mt7620，19.07）
- `zbt-wg3526-16M`（ramips/mt7621，19.07）
- `zbt-we1526`（ar71xx/generic，18.06）
- `minibox-v1`（ar71xx/generic，18.06）

本次修复后重新构建的 0.2.1 固件中的 `taromesh-update` 会按 `/tmp/sysinfo` 和
OpenWrt 目标识别这四款机型并跳过 IPK 检查，直接读取对应清单
`https://dl.taromesh.com/api/v1/update/download/openwrt/migration/firmware-<board>.json`。
清单包含最新版本、固件 URL、SHA-256、大小和 `upgrade_mode=sysupgrade`。`check`
返回与界面兼容的更新 JSON；`apply` 将整机固件下载到 `/tmp`、校验 SHA-256，
再执行 `sysupgrade -c` 保留配置。当前版本已不低于清单版本时不刷机，下载或校验
失败也不会调用 `sysupgrade`。NanoPi-R2S 等其它机型继续按上表选 IPK。

清单和固件固定走 `dl.taromesh.com` 源站，而不是带 CDN 的
`update.taromesh.com`：固件文件名不随版本变化，经 CDN 复制到设备可能拿到旧文件。

已安装 0.1.9 的设备只会安装 IPK，因此其 0.2.1 更新行是上述过渡包。过渡包的
preinst 识别同一组机型和已安装版本，读取固件清单、下载校验后调用
`sysupgrade -c`；非 16MB 机型、已是最新版本、下载失败或 SHA 不符都会中止而
不刷机。过渡包本身必须使用 OpenWrt opkg 接受的 gzip-tar IPK 外层格式。

管理（管理员票据）：

- `GET  /api/v1/update/artifacts` 列表
- `POST /api/v1/update/artifacts` 登记（external，或手动放置文件的 local 元数据）
- `POST /api/v1/update/upload` multipart 上传（服务端算 sha256/size）
- `PUT  /api/v1/update/artifacts/:id` 修改
- `DELETE /api/v1/update/artifacts/:id` 删除
- `POST /api/v1/update/artifacts/:id/publish?published=true|false` 发布/取消

## 配置

客户端 `config.ini`：

```ini
[Service]
# 社区信令（留空也使用该默认值）；测试环境可覆盖
signal=wss://ws.taromesh.com/ws
# 独立部署控制面（可选）
#control_server_url=https://web.example:7080
# 自动更新入口：默认官方更新入口；测试环境改成可达地址
auto_update_url=https://update.taromesh.com
# 官方网站地址：点击左上角/关于页图标、下载客户端链接跳转用
website_url=https://www.taromesh.com
# 更新结束后保留更新目录（下载暂存/回滚备份），便于调试；默认 0=删除
keep_update_files=0
```

web-server `config.ini`：

```ini
[Update]
artifact_dir=./artifacts/update
# external_base_url=https://cdn.example/taromesh
channel=stable
```

对应环境变量：`TAROMESH_UPDATE_ARTIFACT_DIR` / `TAROMESH_UPDATE_EXTERNAL_BASE_URL` /
`TAROMESH_UPDATE_CHANNEL` / `TAROMESH_UPDATE_SIGNING_PUBLIC_KEY`（预留）。
私有化自签证书可用 `TAROMESH_UPDATE_CA_FILE` 指定校验根证书。

官网地址解析优先级：`TAROMESH_WEBSITE_URL` 环境变量 > `[Service] website_url` >
`https://www.taromesh.com`。界面左上角/关于页图标与「下载客户端」链接均跳转到该地址
（下载页为 `<website_url>/download`）。

## 强制更新（服务端 `min_version`）

清单 `min_version` 大于客户端当前版本（`current_version < min_version`）时视为强制更新。
桌面端/OpenWrt 在后台自动完成更新，iOS/Android 以醒目提示引导用户更新。
手动「检查更新」在请求失败时各平台统一展示失败原因，不会误报“已是最新版本”。

## 版本号单一来源

根 `Cargo.toml` 的 `[workspace.package] version`（语义版本）与
`[workspace.metadata.taromesh] version_code`（单调构建号）是唯一真源；成员
crate 用 `version.workspace = true`。非 Rust 清单（Tauri / Android / iOS /
OpenWrt）由 `scripts/sync-version.mjs` 同步，CI 用 `--check` 拦截漂移。

## 桌面端应用/回滚

`taromesh-updater check/download/apply` 的 `--root` 指向当前安装根目录；`check`
上报 install_kind/variant，`download` 把清单里的 `upgrade_mode` 写入
stage 根目录的 `.taromesh-update.json`，`apply` 据此选择目录替换或运行安装器。

`replace-dir` / `replace-app` 的 `apply --root <目录> --stage <暂存目录>`：

1. 停服务（仅当确实在跑）→ 结束托盘 → 主动关闭旧 GUI 并等待退出；
2. 把旧目录的用户态（`config.ini`、`*.db*`、`certs/`、`rdp-shared/`）并入 stage；
   安装程序布局（Windows `Program Files` / Linux `/opt/taromesh`）还会保留
   安装器拥有的卸载器与安装布局（Linux 的 `bin/`、`service/` 符号链接、
   `uninstall.sh`、`install.ini`），不会用绿色 zip 的扁平布局覆盖安装版；
   安装版目录里残留的模板 `config.ini` 会被移走/忽略，GUI 始终优先使用
   `ProgramData\TaroMesh\config.ini` 或 `/etc/taromesh/config.ini`；
3. 原子交换：`root → root.update-backup-<ts>`，`stage → root`；
4. 重启服务；失败则自动换回旧版本并写 `service-update-failed.json`；
5. 成功后默认**删除**回滚备份与 `root/.taromesh-update-backup`（下载暂存目录
   在交换时已变成新目录）；`[Service] keep_update_files=1` 时保留，此时仍可
   用 `taromesh-updater rollback --root <dir>` 手动回滚。自动回滚/手动回滚后
   的失败目录同样默认删除。
6. 下载或提权失败时，GUI/更新器会清掉未完成的暂存目录（`keep_update_files=1`
   除外）。

`run-installer`（安装版自动更新）不交换程序目录，而是运行下载的安装器：

- Windows 更新器若位于安装目录内，会先把自身复制到系统临时目录并以
  `CREATE_NO_WINDOW` 重新拉起，避免安装器卸载旧程序时被运行中的 exe 锁住；
  安装器以 `/S` 静默执行。Linux 以 `sh <installer> --skip-deps --force` 执行，
  并从安装清单读取 `service_user` 追加 `--user=<用户>`。
- 执行前备份旧程序目录与 `install.ini`，并对用户数据做快照；执行后校验安装清单
  版本与服务是否运行。失败时恢复旧程序、安装清单和用户数据，重装/重启服务；
  成功时清理备份与 stage。

两种模式在停服务/关 GUI 之后、改动任何文件之前都会快照用户数据：`config.ini`
与 `[Service] database` 指向的 SQLite 主库及其 `-wal` / `-shm`。恢复时对升级前
不存在的伴随文件做删除，避免旧主库配上新 WAL；恢复不完整时保留快照目录便于
人工处理，成功时自动删除快照（`keep_update_files=1` 时保留）。

服务名在 `service-installer` / 托盘 / 更新器 / 守护进程之间共用同一套规则
（配置路径派生实例哈希，`[Service] name` 可覆盖）。自动更新不会改配置路径，
因此服务名保持不变；卸载时还会按同一 service 目录清理历史重复注册，并强制
结束卡住的守护进程后再删除服务。旧版更新器首次升级到修复版时会丢失 Windows
`uninstall.exe` 或 Linux `uninstall.sh`，修复版 zip 内带 `service/TaroMeshUninstall.*.template`，
由新托盘/更新器在启动后自动补回（Windows 同时移走遮挡系统配置的模板文件）。

平台检查：

- **Windows**：安装版 zip 更新曾删除 `uninstall.exe`，且模板 `config.ini` 会让
  GUI 误用安装目录实例名；已修复并保留卸载器。
- **Linux 桌面版**：同一目录交换逻辑曾删除 `/opt/taromesh/uninstall.sh` 并破坏
  `bin/` + 符号链接的安装布局；已修复并保留布局与卸载器。
- **OpenWrt**：常规机型使用 `opkg install` 替换文件，16MB MIPS 机型使用整机
  固件 `sysupgrade -c`；都不存在目录交换/绿色 zip 更新器，不受此问题影响。
- **macOS**：DMG 安装的 `/Applications/TaroMesh.app` 不在目录交换目标内，
  没有随包卸载器被删除；但 0.1.5 及更早版本的自动更新把完整 `TaroMesh.app`
  交换进了运行目录，导致 `/Applications/TaroMesh.app` 仍是旧版本。修复版
  updater 会用 `--app` 目标（GUI 当前所在 .app）安装新应用包并保留旧包回滚点，
  同时刷新运行目录中的更新器/服务资源，再用 `open -na` 重启新 App。

Windows 安装布局下，自动更新由**管理员权限的常驻托盘** `taromesh-tray.exe`
执行：GUI 经本地 IPC 发送 `apply_update`，托盘以管理员身份依次调用
`taromesh-updater.exe download` 与 `taromesh-updater.exe apply --relaunch-gui`，
成功后重启服务、GUI 与托盘本身，不再触发 UAC。仅在托盘不可用或为旧版
（不支持 `apply_update`）时，GUI 才回退到下面的普通用户下载/可写目录暂存流程。

Windows 命名管道监听器曾在接受第一个客户端后，用默认安全描述符创建下一个
管道实例，导致普通用户 GUI 只有第一次 IPC（如启动时 `show_tray`）成功，后续
`apply_update` 被拒绝访问并走回退流程；现在每个管道实例都复用同一份显式 DACL。
更新器 `apply`/`rollback` 也不再被动等待 GUI 退出，而是在目录交换前主动结束旧
GUI 进程，避免 Windows 回退流程因 `client-gui.exe` 锁住安装目录而 rename 失败，
以及 Linux/macOS 更新完成后旧窗口仍显示旧版本。Linux 新版 GUI 启动时还会
结束同安装路径的旧版本残留进程（兼容 `update-backup`/`(deleted)` 路径）。

0.1.6→0.1.7 实测补充：

- **Windows**：如果更新器（或拉起它的管理员托盘）当前目录仍在安装目录内，
  `rename(root, backup)` 会报 `拒绝访问 (os error 5)`；0.1.8 起 `apply`/`rollback`
  先把工作目录切到系统临时目录，并按完整路径结束安装目录里的 `client.exe`
  （覆盖孤儿 `--rdp-worker`）与旧托盘后再交换。新托盘/GUI 优先用 stage 中刚下载的
  新 `taromesh-updater.exe` 执行 apply，交换后运行中的 exe 属于新目录，旧目录备份
  不会再被自身锁住。
- **Linux**：pkexec 启动的更新器是 root 且环境被清空，旧版直接 spawn
  `/opt/taromesh/client-gui` 会因 GTK 初始化失败而无法自动重开。新版 updater
  通过 `PKEXEC_UID` 找到桌面用户，读取其图形会话环境并用 `setpriv` 以该用户启动
  GUI；新 GUI 启动时也会自检，若被旧版 updater 以 root 拉起则先切回桌面用户重新
  启动自己，因此 0.1.6/0.1.7 旧 updater 升级到修复版后也能自动打开新界面。

**旧版 0.1.4 的一次性限制**：Windows 已安装的 0.1.4 自带上述旧 IPC 与旧更新器
缺陷，旧二进制无法被新 zip 远程修复；从 Windows 0.1.4 升级请手动运行一次新
`TaroMesh-Setup-0.1.6-x64.exe`（或点击更新并在 UAC 提权后立即关闭旧界面，让旧
更新器在 20 秒等待结束后完成目录交换）。升级到修复版后，后续自动更新不再需要
手动关闭窗口。Linux 0.1.4 的更新由旧更新器完成目录交换并启动新版 GUI，新版
GUI 会自动关闭旧窗口。

**Windows 0.1.6 的一次性限制**：0.1.6 的托盘/更新器会把继承自安装器的安装目录
当前目录带入提权更新器，触发上述 `rename(root, backup)` 拒绝访问；该缺陷已固化在
已安装的 0.1.6 二进制中，无法由新 zip 远程修复。请手动运行一次
`TaroMesh-Setup-0.1.8-x64.exe`；升级到 0.1.8 后后续自动更新不再需要手动操作。

macOS 0.1.4 自带的旧 updater 同样不认识 `.app` 安装：为完成首次升级，bjserver
 的 macOS x86_64 0.1.6 更新 zip 是带根目录 `client-gui` 过渡启动器的版本。旧
 updater 交换运行目录后会执行该启动器，把同步落地的 `TaroMesh.app` 安装回原
 App 位置并 `open -na` 启动；新版 App 首次运行会从自身包内补齐新的运行资源。
已在 Mac 测试机实测旧 0.1.4 更新器下载并应用到 0.1.6，`/Applications/TaroMesh.app`
版本变为 0.1.6 并启动新进程；新版 updater 的 App 包安装/回滚/资源刷新有单元测试。

注意：stage 必须与 root **同卷**，否则 rename 跨卷会失败。GUI 优先使用
`<root>.update`（绿色目录同级）；安装到 `Program Files` / `/opt` 时普通用户
不可写程序目录，GUI 会自动回退到同卷的运行数据目录（Windows
`%ProgramData%\TaroMesh\update-stage`、Linux `/var/lib/taromesh/update-stage`）
完成非提权下载，再由 updater 提权应用。updater 由 GUI 复制到临时目录后提权
拉起，避免锁住自身所在的绿色目录。

## 验证

- 单元/集成：`cargo test -p client --features update --lib update::tests`、
  `cargo test -p client --features update --bin taromesh-updater`、
  `cargo test -p web-server update::tests`（含 check/download 端点与多形态选择）、
  `cargo test -p web-server init_migrates_update_artifacts`（旧库补列与唯一键重建）。
- 清单/上传脚本：`python scripts/ci/test_generate_update_manifest.py`、
  `python scripts/ci/test_upload_update_artifacts.py`。
- OpenWrt：`sh openwrt-rom/tests/test-taromesh-update.sh`（runtime/variant 校验、
  拒绝不匹配、SHA 与安装、16MB 机型 ROM/`sysupgrade` 路径）、
  `sh openwrt-rom/tests/test-firmware-transition.sh`（0.1.9 过渡包 preinst）、
  `sh openwrt-rom/tests/test-openwrt-preinst.sh`（包 preinst 的 runtime 守卫）。
- 端到端：维护者使用内部 `update_e2e` 套件（伪更新服务器 +
  check→download→apply→负例(错误 sha)→rollback 全链路）。
- 数据面回归（本特性不改数据面，仍应保持绿）：内部两节点 E2E、
  RDP 跨平台 E2E。

## GitHub Releases 与 CI

推送形如 `v0.1.1` 的 tag 会触发 `.github/workflows/release.yml`，产出：

- Windows 安装器与绿色 zip（`TaroMesh-Setup-<版本>-<x64|arm64>.exe`、`TaroMesh-<版本>-<x64|arm64>.zip`）；
- Linux 桌面版 `taromesh-desktop-<版本>-linux-<x86_64|aarch64>.run/.zip`；
- Linux 静态节点 `taromesh-server-<版本>-linux-<x86_64|aarch64>.run/.zip`（`clientd` + `client-web`）；
- Linux Web Server `taromesh-web-server-<版本>-linux-<x86_64|aarch64>.run/.zip`；
- Android APK（Android job 成功时）；
- OpenWrt `.ipk`，文件名带 runtime 与 opkg 架构：
  `taromesh-openwrt-<主>.<次>-<opkg架构>-<plain|compressed>-<版本>.ipk`；
  23.05（x86_64 / aarch64 / mipsel）直接构建，18.06（ar71xx/mips_24kc）与
  19.07（ramips/mipsel_24kc、rockchip/aarch64_cortex-a53）通过
  `openwrt-rom/build-rom.sh --ipk-only --release ... --targetdir ...` 构建；
- `SHA256SUMS` 与 `update-artifacts.json`。

安装器行（Windows `installed/nsis/run-installer`、Linux `installed/run/run-installer`）
在清单中默认 `published=false`；用 `workflow_dispatch` 的
`enable_installer_autoupdate=true` 或生成器 `--enable-installer-autoupdate`
显式开启。`ios_store_url`（或 `--ios-store-url`）会生成一条无本地文件的
iOS `store/link` 行。安装形态/runtime 选择与旧客户端兼容逻辑见上文“安装形态与
runtime”。

官方更新入口 `taromesh-web` 在 web-server 不可达时会回退到 GitHub Release
资产，回退路径也按同一规则选择安装形态与 runtime。部署时需用
`TAROMESH_ENABLE_INSTALLER_AUTOUPDATE` 与 `TAROMESH_IOS_STORE_URL` 与上述发布
开关保持同一口径（默认关闭安装器回退）。

`update-artifacts.json` 使用 GitHub Release 的 external URL，可直接导入自建
`web-server`：

```bash
python scripts/ci/import-update-artifacts.py \
  --manifest update-artifacts.json \
  --base-url https://web.example.com:7080 \
  --token <admin-session-token>
```

`taromesh-web` 的下载页指向 `https://github.com/huayii/taromesh/releases/latest`。
`.github/workflows/deploy-web.yml` 在 `main` 变更 `taromesh-web/` 时同时：
通过 Vercel CLI 发布到 Vercel（负责海外访问），以及通过 EdgeOne CLI 发布到
腾讯云 EdgeOne Pages（负责中国大陆访问，项目名 `taromesh-web`，需要仓库
Secret `EDGEONE_API_TOKEN`）。两端项目的 `TAROMESH_API_BASE_URL` 均指向官方
web-server；`www.taromesh.com` 等域名按线路解析到对应平台。
