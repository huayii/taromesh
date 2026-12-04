# 内置远程桌面（`_rdp`）

`_rdp` 是与 `_wireguard` 同一层的系统内置被动服务：

```
controller GUI
   │  rdp_connect(9 位 ID + 密码)
   ▼
controller daemon ── AccessService ── QUIC/WebRTC ── host daemon
   │                                                   │
   │  loopback WebSocket (视频/音频/输入/文件)           ├─ _rdp TCP listener
   ▼                                                   ├─ scrap 屏幕捕获
React 远程桌面页  ◀──── 帧/事件 ────  gateway ─────────┤─ enigo 输入注入
                                                       ├─ cpal 麦克风采集
                                                       └─ 共享目录文件 RPC
```

## 与 RustDesk 的关系

本项目没有把 RustDesk 的完整 AGPL 代码树嵌进来，而是复用了它依赖的
**MIT/Apache-2.0 组件与架构边界**，避免引入 `hbb_common`、libyuv/libvpx/aom、
vcpkg 和 Flutter 这一整套构建链：

- 屏幕捕获：`vendor/scrap`，RustDesk `libs/scrap` 的上游实现（MIT）。
  仅做了打包适配（目标平台依赖拆分、`cfg` 检查、Rust 2015 隔离），
  捕获算法和平台 API 未重写。
- 输入注入：`enigo` 0.6（与 RustDesk 同源的跨平台输入库）。
- 流分离：控制 / 视频 / 音频 / 文件各占一条 AccessService TCP 隧道；底层由
  TaroMesh 既有的 QUIC 流承载，音频、视频或文件不会阻塞输入。
- 编码协商：协议显式携带 JPEG/VP8/VP9/AV1/H264/H265 codec id。JPEG 由内置
  编码器产生；其余编码通过外部 FFmpeg 子进程完成（硬件编码优先、软件回退），
  不需要重新链接 libavcodec，也不改传输和 GUI。
- 平台窗口：Linux/X11 使用 `x11rb`，macOS 使用 `xcap`/CoreGraphics；二者都是
  独立平台依赖，不参与 Windows 构建。

RustDesk 主体是 AGPL-3.0；如果后续直接搬运其 `libs/scrap` 或
`src/server/video_service.rs` 等 AGPL 代码，需要按 AGPL 发布整个衍生作品。
当前实现只引入了 MIT/Apache-2.0 的上游组件，并保持 TaroMesh 自己的业务协议。

## 传输

1. 控制端创建临时 AccessService，目标是被控端注册的 `_rdp` 服务。
2. 隧道建立后，控制端连接本地 `127.0.0.1:<access_port>`：
   `control`、`video`、`file`，主机开启音频时再打开 `audio`；每个连接先发
   `Hello { password, channel }`。
3. 被控端 `_rdp` 监听器校验密码后：
   - `control`：`enigo` 注入鼠标/键盘/滚轮/文本，支持剪贴板 set/get 与共享
     白板笔迹事件；
   - `video`：`scrap` 抓屏，支持多显示器、顶层窗口与摄像头选择；
   - `audio`：`cpal` 采集麦克风，20 ms 一包 s16le PCM（`RDA1` 帧头）；
   - `file`：沙箱化文件 RPC（list/stat/mkdir/rename/read/write）。
4. Windows 服务在 Session 0 时，守护进程只保留代理监听；真正的
   capture/input host 由服务动态投递到当前活动用户会话的
   `client.exe --rdp-worker`，并每 5 秒检查、必要时重启 Worker。
5. 控制端守护进程把 `video`/`audio` 包、控制事件和文件 RPC 桥接到一个仅
   监听回环地址、带随机会话 token 的 WebSocket；React 页面只连这个本地网关。

因为每个连接在 AccessService 里是独立 TCP 流，QUIC 可用时就是独立 QUIC
流；TaroMesh 的 TCP 代理会自动优先走 QUIC（可用时）。

## 配置

```ini
[Rdp]
enabled=1
password=
port=0
shared_dir=rdp-shared
fps=12
quality=70
max_width=1280
codec=auto
audio_enabled=0
audio_device=
video_mode=clear
```

- 旧配置没有 `[Rdp]` 段时默认关闭（避免升级后突然暴露桌面）；新模板
  `client-gui/config.default.ini` 里是 `enabled=1`。
- 远程桌面是三个核心功能模块之一（组网 / 远程桌面 / 内网穿透），三者
  至少启用一项。可在 GUI「设置 → 核心功能模块」或 `[Rdp] enabled` /
  `TAROMESH_RDP` 控制；切换后需重启后台服务，关闭时 `_rdp` 服务行会被移除。
- `password` 留空时首次启动生成 8 位随机密码，写入 `_rdp` 被动服务。
- `port=0` 由系统分配；重启会重新分配并同步到服务行。
- `shared_dir` 是文件传输的唯一根目录；拒绝绝对路径、`..` 和越界符号链接。
- `max_width` 在编码前做最近邻缩放，默认把 2560×1440 缩到 1280×720。
- `codec=jpeg` 是默认的跨平台软件回退。`vp8`/`vp9`/`av1`/`h264`/`h265`
  使用外部 FFmpeg 子进程编码：
  - 优先探测 `h264_nvenc`/`hevc_nvenc`、QSV、AMF、Media Foundation、
    VAAPI 等硬件编码器，失败后回退 `libx264`/`libx265`/`libvpx`/`libaom`；
  - H.264/H.265 输出 Annex-B（插入 AUD 分帧），VP8/VP9/AV1 输出 IVF；
  - GUI 用 WebCodecs `VideoDecoder` 解码，JPEG 仍用 ImageBitmap。
- `ffmpeg_path` 空 = 从 PATH 查找。Windows 可用 `winget install Gyan.FFmpeg`
  安装，或填 Scoop shim 路径（例如
  `C:\Users\<用户>\scoop\shims\ffmpeg.exe`）；`ffmpeg_encoder` 可强制
  编码器；`vaapi_device` 指定 Linux VAAPI 设备。FFmpeg 不存在时自动回退 JPEG。
- `audio_enabled=1` 开启主机麦克风音频；GUI 用 WebAudio 按包调度播放，可
  静音/调音量。`audio_device` 留空用系统默认输入设备，填部分名称即可匹配。
  音频通道独立于视频，丢包只影响声音，不会阻塞画面或输入。
- 摄像头同样走 `video` 通道：被控端用外部 FFmpeg 枚举/采集摄像头，统一
  缩放到 640×480 后进入现有 JPEG/WebCodecs 编码管线。摄像头模式是只读
  预览，控制端键鼠不会注入被控端桌面。`ffmpeg_path` 为空时使用 PATH。
- 共享白板是画面标注层：控制端在「白板」模式下拖动书写，笔迹经 control
  通道追加到被控端状态，被控端在编码前把笔迹合成到每一帧视频里，因此所有
  观看该会话的人看到同一组标注；新接入的控制端会从 `HelloAck` 恢复笔迹。
  白板不会修改被控端本机桌面的真实像素，也不会影响摄像头/显示器切换。

## 已知边界

- 多显示器与顶层窗口捕获已接线：Windows 用 GDI，Linux/X11 用 `x11rb`，
  macOS 用 CoreGraphics（`xcap`）。macOS 首次使用需在「系统设置 → 隐私与
  安全性 → 屏幕录制」授权；Wayland 原生窗口不可见，XWayland 窗口可捕获。
- 剪贴板支持文本与文件/文件夹：Ctrl+C/Ctrl+V 自动在本地与被控端之间暂存、
  传输并设置对方剪贴板，文件走现有 file 通道，文件夹递归复制。Windows 使用
  CF_HDROP；Linux 需要安装 `wl-clipboard`（Wayland）或 `xclip`（X11）。
- FFmpeg 编码依赖本机可用的 `ffmpeg` 可执行文件；`ffmpeg_path` 为空时会
  自动查找 PATH、WinGet/Scoop/Chocolatey 及常见安装目录。H.265 WebCodecs
  支持取决于 WebView/浏览器和系统 HEVC 解码器。
- Wayland 显示捕获需要 RustDesk 的 PipeWire/DRM 后端；当前 vendored `scrap`
  走 X11，窗口捕获也只覆盖 X11/XWayland。
- Windows Session 0 由用户会话 Worker 处理；Worker 需要 SYSTEM 服务权限才能
  通过 WTSQueryUserToken 投递。
- 音频目前只传输主机麦克风，尚未采集系统回放（loopback）。
- 摄像头依赖本机 FFmpeg 的 DirectShow/V4L2/AVFoundation 输入。
- 共享白板目前是视频流内的标注层，不会在被控端本机屏幕上弹出窗口；被控端
  本地用户看不到笔迹，除非正在观看该远程视频流。多个控制端之间会通过
  control 通道实时广播笔迹，新控制端从 `HelloAck` 恢复快照。
- Linux Wayland 的抓屏依赖 `gst-launch-1.0`、`pipewiresrc` 插件和
  GNOME Mutter 的私有 D-Bus 接口；纯 wlroots（Sway 等）需要额外的
  wlr-screencopy 后端，当前未接线。
- 远程桌面主界面的“已经连接”列表会展示主动/被动、服务 ID、Peer ID、
  外网 IP、P2P/TURN 与上下行速度；速度来自网关/Worker 的原子字节计数，
  不进入数据面。被动连接可一键加入黑名单。
- “最近连接”保存在本地 SQLite（`rdp_recent`），最多回填 10 条；密码只
  用于本机回填，不随信令发送。
- Linux Wayland 目前覆盖 GNOME Mutter；纯 wlroots（Sway 等）需要额外的 wlr-screencopy 后端，当前未接线。
- Wayland 多显示器切换目前复用首个 ScreenCast 流；单显示器测试正常。
- 共享白板仍是视频流内的标注层，会同步给所有控制端并合成进视频；不会在被控端物理桌面上弹出透明覆盖窗口。若需要被控端本地用户直接在白板上书写，需要再单独实现 host 端原生覆盖窗口。