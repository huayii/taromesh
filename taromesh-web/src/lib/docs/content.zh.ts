// 中文文档内容。结构与英文版 content.en.ts 保持一致（section id 必须一致，便于锚点互通）。
// 下载链接由 site-config 的默认仓库（huayii/taromesh）与 RELEASE_VERSION 生成。
import { SITE, RELEASE_VERSION, githubDownloadUrl, githubReleaseUrl, githubBase } from "@/lib/site-config";
import type { DocPage } from "./types";

const v = RELEASE_VERSION;
const dl = (asset: string) => githubDownloadUrl(SITE.repo, asset);
const releases = githubReleaseUrl(SITE.repo);
const gh = (path: string) => `${githubBase(SITE.repo)}${path}`;

export const zhDocs: DocPage[] = [
  {
    slug: "mesh",
    group: "guides",
    icon: "network",
    title: "组网（Mesh）",
    summary: "用 9 位组网 ID 和访问密码，把不同网络里的设备接入同一个加密虚拟网络，并访问对端网段。",
    sections: [
      {
        id: "overview",
        title: "组网能做什么",
        blocks: [
          {
            type: "p",
            text: "TaroMesh 组网基于 WireGuard：客户端自动从 `100.64.0.0/10` 网段分配虚拟 IP，你在「组网」页输入对端的 9 位组网 ID 和访问密码即可加入，不需要公网 IP，也不需要配置端口映射或路由器。"
          },
          {
            type: "ul",
            items: [
              "**设备互联**：用对端虚拟 IP 直接访问其上的服务，例如远程登录、文件共享、数据库调试。",
              "**访问对端网段**：在组网条目里填写「允许的 IP 网段」（如 `198.18.10.0/24`），把对端所在的局域网路由过来。",
              "**访问控制**：在「访问控制」页维护白名单 / 黑名单，决定哪些 Peer 可以与本机建立组网和发布关系。",
              "**历史与一键重连**：最近加入过的组网会保存在「组网历史」，可以重命名、一键重连或删除记录。"
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "三个核心模块相互独立",
            text: "组网、远程桌面、内网穿透至少启用一项。本文只涉及组网；只想远程控制桌面请看[远程桌面](/docs/remote-desktop)，只想暴露本机 Web / TCP 服务请看[内网穿透](/docs/publish)。"
          }
        ]
      },
      {
        id: "prerequisites",
        title: "开始之前",
        blocks: [
          {
            type: "ul",
            items: [
              "两台（或多台）设备都安装并启动了 TaroMesh 客户端，各平台下载与安装见[客户端安装说明](/docs/clients)。",
              "桌面端安装程序会自动注册后台服务；绿色包首次打开需要在首页点「安装并启动后台服务」。Android 端在「组网」页点「启动后台服务」，并按系统提示允许 VPN 授权。",
              "`config.ini` 中 `[Wireguard] enabled=1`（默认开启）。如果关闭了，需要到「设置 → 核心功能模块」重新启用并重启后台服务。",
              "被加入的一方能在「组网」页看到自己的 9 位组网 ID，并已设置访问密码。"
            ]
          }
        ]
      },
      {
        id: "host",
        title: "第一步：被加入方准备组网 ID 和访问密码",
        blocks: [
          {
            type: "p",
            text: "在要被连接的那台设备上操作："
          },
          {
            type: "steps",
            items: [
              {
                title: "打开「组网」页",
                text: "在 TaroMesh 客户端左侧选择「组网」（Mesh）。"
              },
              {
                title: "确认后台服务运行、9 位组网 ID 已分配",
                text: "ID 由服务端分配，通常几秒内出现；期间页面每 3 秒自动刷新。首页卡片会同时显示虚拟 IP 与 Peer ID。"
              },
              {
                title: "复制 ID 并设置访问密码",
                text: "在「Mesh ID」旁点「复制 ID」；在「Access password」输入框设置访问密码并点「保存」。密码未设置时请先设置一个。"
              },
              {
                title: "把 ID 和密码发给对方",
                text: "通过可信渠道把 **9 位组网 ID** 和 **访问密码** 发给要加入的设备。"
              }
            ]
          },
          {
            type: "image",
            src: "/docs/mesh-android.png",
            alt: "Android 客户端组网页面截图",
            caption: "Android 客户端 · 组网页面（实机截图）：后台服务状态、虚拟 IP、Peer ID 与加入组网表单。"
          },
          {
            type: "note",
            tone: "warn",
            title: "ID 不是密码",
            text: "9 位 ID 只是设备标识。访问密码才是访问控制的关键，请不要发给无关人员；怀疑泄露时在「组网」页修改密码。"
          }
        ]
      },
      {
        id: "join",
        title: "第二步：另一方加入组网",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "找到「加入组网」卡片",
                text: "在另一台设备的「组网」页，找到「加入组网」（Join Mesh）卡片。"
              },
              {
                title: "填写名称",
                text: "填一个便于识别的名字（默认 `wireguard1`，不能为空）。"
              },
              {
                title: "填写 Mesh ID 与访问密码",
                text: "「Mesh ID」填对方的 9 位组网 ID；「访问密码」填对方设置的访问密码。"
              },
              {
                title: "点击「一键加入」",
                text: "状态变为已加入后，在下方的组网列表中可以看到对端、虚拟 IP、链路角色（主动 / 被动）与实时速率。"
              },
              {
                title: "验证连通性",
                text: "直接访问对端虚拟 IP，例如 `ping 100.64.x.x` 或打开 `http://<虚拟IP>:端口`。"
              }
            ]
          }
        ]
      },
      {
        id: "subnets",
        title: "访问对端局域网网段",
        blocks: [
          {
            type: "p",
            text: "加入后如果还想访问对端所在局域网的其他机器，例如对端内网里的 NAS（`198.18.10.20`）："
          },
          {
            type: "steps",
            items: [
              {
                title: "找到对应组网条目",
                text: "在组网列表中定位到要访问的对端 Peer。"
              },
              {
                title: "编辑「允许的 IP 网段」",
                text: "点开「允许的 IP 网段」（Allowed IP ranges），填写要路由的网段，例如 `198.18.10.0/24`。多个网段用逗号或空格分隔。"
              },
              {
                title: "保存并立即生效",
                text: "保存后配置立即生效；留空表示清空，只保留虚拟 IP 路由。"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "只在本机生效",
            text: "「允许的 IP 网段」不会同步给对端。如果希望对方访问你所在局域网，需要由对方在其组网条目里自行添加。多个网段不能互相重叠；目标虚拟 IP 没有直连时流量会自动经当前对端转发，有直连时始终优先直连。"
          }
        ]
      },
      {
        id: "history",
        title: "组网历史与访问控制",
        blocks: [
          {
            type: "ul",
            items: [
              "加入过的组网会进入「组网历史」，可以重命名、重连、删除记录，也可按名称、Mesh ID 或 Peer ID 过滤。",
              "被加入方可在「默认允许的网段」中设置新节点首次连接时自动应用的网段（对方之后仍可自行修改）。",
              "在「访问控制」页可以把某个 Peer 加入黑名单或从白名单移除，拒绝其后续组网请求。",
              "「断开」只断开当前会话、不写入黑名单；「加入黑名单」会写入永久黑名单，直到手动移除。"
            ]
          }
        ]
      },
      {
        id: "config",
        title: "config.ini 里的组网相关项",
        blocks: [
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              ["`[Wireguard] enabled`", "`1` 开启（默认），`0` 关闭。"],
              ["`[Wireguard] backend`", "`system` 使用系统 TUN；`memory` / `fd` 用于内存或移动端接管，桌面端一般保持默认。"],
              ["`[Wireguard] mtu`", "TUN 的 MTU，默认 `1400`。"],
              ["`[Service] control_server_url`", "独立部署时填写你的 Web Server 地址；留空使用社区信令。"],
              ["`[Service] relay_servers`", "自定义 TURN 中继，格式 `url|用户名|密码`，多条用 `;` 分隔。"],
              ["`[Service] user_token`", "账号绑定令牌；在客户端「账号」页登录会自动写入，也可以手工填写。"]
            ]
          }
        ]
      },
      {
        id: "limits",
        title: "常见问题与限制",
        blocks: [
          {
            type: "ul",
            items: [
              "**无法加入**：确认 ID 是 9 位数字、密码正确，且对方后台服务在线；开启白名单时确认你已被列入白名单。",
              "**虚拟 IP 未就绪（Linux）**：多为服务缺少 TUN 权限。安装程序生成的 systemd 服务已授予 `CAP_NET_ADMIN` / `CAP_NET_RAW`；手动运行守护进程时请用 root 或补充 capability。",
              "**Android 后台服务起不来**：首次连接必须允许系统的 VPN 授权弹窗，并保持通知栏常驻的前台服务。",
              "**独立部署的节点看不到社区节点**：独立部署的客户端只能与同一 Web Server 下的节点互联。"
            ]
          }
        ]
      },
      {
        id: "related",
        title: "相关文档",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "远程桌面",
                desc: "用 9 位 ID + 密码控制另一台电脑。",
                href: "/docs/remote-desktop",
                icon: "desktop"
              },
              {
                title: "内网穿透",
                desc: "把本机服务发布到 Server 节点。",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "客户端安装",
                desc: "Windows / Linux / OpenWrt / Android / iOS 下载与安装。",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "服务端节点",
                desc: "自建 Server 节点，提供发布入口与 TURN 中继。",
                href: "/docs/server",
                icon: "network"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "remote-desktop",
    group: "guides",
    icon: "desktop",
    title: "远程桌面",
    summary: "用 9 位远程桌面 ID 和密码发起低延迟远程控制，支持画面、键鼠、文件、剪贴板、音频与白板。",
    sections: [
      {
        id: "overview",
        title: "远程桌面能做什么",
        blocks: [
          {
            type: "p",
            text: "远程桌面由客户端内置的 `_rdp` 服务提供：被控端开启后，本机会以 9 位远程桌面 ID 和独立密码对外提供控制；控制端输入 ID 和密码即可看到画面并操作键鼠。控制、视频、音频、文件走相互独立的通道，互不阻塞。"
          },
          {
            type: "ul",
            items: [
              "**画面**：JPEG 软件编码默认跨平台可用；也支持 H.264 / H.265 / VP8 / VP9 / AV1（需要本机有 FFmpeg，自动优先硬件编码、失败回退软件）。",
              "**画面偏好**：清晰优先（默认，文字更锐利）与流畅优先（节省带宽，适合慢链路）。",
              "**键鼠与剪贴板**：鼠标、键盘、滚轮、文本输入；剪贴板支持文本和文件 / 文件夹复制（Linux 需要 `xclip` 或 `wl-clipboard`）。",
              "**文件传输**：会话内通过文件窗口，在共享目录（`shared_dir`）与本地之间双向传输。",
              "**音视频与白板**：可选传输被控端麦克风、只读查看摄像头（需要 FFmpeg）；白板是视频流上的标注层，所有控制端共享，不修改被控端桌面真实像素。"
            ]
          }
        ]
      },
      {
        id: "host",
        title: "被控端：开启并获取 9 位 ID 与密码",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "安装并启动桌面客户端",
                text: "在被控电脑上安装 TaroMesh 桌面客户端（Windows / Linux，macOS 也可作为主机）。Android / iOS 目前只做控制端，OpenWrt 没有远程桌面。"
              },
              {
                title: "确认远程桌面模块开启",
                text: "打开「设置 → 核心功能模块」，确认「远程桌面」已开启（`[Rdp] enabled=1`，新版本默认开启；旧配置没有 `[Rdp]` 段时默认关闭）。"
              },
              {
                title: "查看 9 位 ID 与访问密码",
                text: "进入「远程桌面」页，在「My Remote Desktop」（我的远程桌面）区域可以看到本机 9 位远程桌面 ID 与访问密码；密码留空时首次启动会随机生成 8 位密码并持久化。点「保存」可以修改密码。"
              },
              {
                title: "把 ID 和密码发给控制端",
                text: "通过可信渠道把 9 位 ID 与密码发给要连接的人。"
              },
              {
                title: "检查系统权限与依赖",
                text: "Linux 主机需要有图形会话（X11 或 GNOME Wayland）以及 FFmpeg、`libxcb-shm`、`libasound2` 等运行库（桌面安装器会自动处理）；macOS 主机首次需在「系统设置 → 隐私与安全性 → 屏幕录制 / 辅助功能」中授权。"
              }
            ]
          },
          {
            type: "note",
            tone: "tip",
            title: "三个核心模块至少启用一项",
            text: "如果关闭了远程桌面，`_rdp` 服务行会被移除，需要重新启用并重启后台服务。"
          }
        ]
      },
      {
        id: "connect",
        title: "控制端：连接远程桌面",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "打开「远程桌面」页",
                text: "在 TaroMesh 客户端进入「远程桌面」页；Android 端是底部导航的「远程桌面」标签。"
              },
              {
                title: "填写连接信息",
                text: "在「连接远程桌面」区域填写名称（如 `Office-PC`）、对方的 9 位远程桌面 ID 和远程桌面密码。"
              },
              {
                title: "点击「连接」",
                text: "首次连接会先建立隧道并等待被控端送出第一帧画面。"
              },
              {
                title: "开始控制",
                text: "连接成功后进入会话：工具栏可断开、全屏、发送 `Esc` 等按键、切换清晰 / 流畅、打开文件传输、剪贴板、白板、摄像头与声音。"
              },
              {
                title: "从「最近连接」快速重连",
                text: "连接记录会保存在本机，下次可直接点选；密码只保存在本机并自动回填，不随信令发送。"
              }
            ]
          },
          {
            type: "image",
            src: "/docs/remote-desktop-session-zh.png",
            alt: "TaroMesh 桌面客户端远程桌面会话界面示意图",
            caption: "远程桌面会话（界面示意图，按真实工具栏与品牌程序化绘制）：顶部显示会话状态、编码与延迟，工具栏可切换清晰 / 流畅、文件、剪贴板、白板、摄像头与声音。"
          },
          {
            type: "image",
            src: "/docs/remote-desktop-android.png",
            alt: "Android 客户端远程桌面连接页截图",
            caption: "Android 客户端 · 远程桌面连接页（实机截图）：填写名称、9 位 ID 与密码后连接。"
          },
          {
            type: "note",
            tone: "tip",
            title: "手机端只做控制端",
            text: "Android 与 iOS 客户端目前只能控制别人，不能作为被控桌面。需要在手机上被控请等待后续版本。"
          }
        ]
      },
      {
        id: "session",
        title: "会话中的常用操作",
        blocks: [
          {
            type: "ul",
            items: [
              "**文件**：点工具栏「Files / 文件」打开文件传输窗口，在共享目录中浏览、上传、下载；共享目录之外的路径会被拒绝。",
              "**剪贴板**：复制文本后可直接在另一端粘贴；文件与文件夹自动经文件通道传输。",
              "**多显示器 / 窗口 / 摄像头**：被控端支持多显示器、顶层窗口与摄像头切换；摄像头模式是只读预览，不会注入键鼠。",
              "**音频**：设置 `[Rdp] audio_enabled=1` 后传输主机麦克风，可静音与调节音量；目前不采集系统回放（loopback）。",
              "**白板**：在「白板」模式下拖动书写，笔迹经控制通道追加到被控端并合成进每一帧视频，所有控制端看到相同标注。"
            ]
          }
        ]
      },
      {
        id: "config",
        title: "被控端配置 [Rdp]",
        blocks: [
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              ["`enabled`", "`1` 开启本机远程桌面（新模板默认开启；旧配置没有 `[Rdp]` 段时默认关闭）。"],
              ["`password`", "访问密码；留空时首次启动随机生成 8 位密码并写入 `_rdp` 被动服务。"],
              ["`port`", "本地监听端口，`0` 由系统分配（推荐）。"],
              ["`shared_dir`", "文件传输的共享根目录，默认 `rdp-shared`；拒绝绝对路径、`..` 和越界符号链接。"],
              ["`fps` / `quality` / `max_width`", "帧率（默认 `12`）、JPEG 质量（默认 `70`）、编码前最大宽度（默认 `1920`，超出会缩放）。"],
              ["`codec`", "`auto` / `jpeg` / `vp8` / `vp9` / `av1` / `h264` / `h265`；非 JPEG 需要 FFmpeg。"],
              ["`ffmpeg_path` / `ffmpeg_encoder` / `vaapi_device`", "FFmpeg 路径（留空查找 PATH）、强制编码器、Linux VAAPI 设备。"],
              ["`audio_enabled` / `audio_device`", "是否传输主机麦克风（默认 `0`）及输入设备名。"],
              ["`video_mode`", "画面偏好：`clear`（默认，清晰优先）/ `smooth`（流畅优先）。"],
              ["`allow_multiple`", "是否允许多个控制端同时控制（默认 `0` 独占）；多个控制端会同时注入键鼠，仅建议联调演示时开启。"],
              ["`disable_hardware_rendering`", "控制端禁用硬件渲染 / 解码，强制软件 JPEG。"]
            ]
          },
          {
            type: "code",
            title: "[Rdp] 示例",
            lang: "ini",
            code: `[Rdp]
enabled=1
password=your-strong-password
port=0
shared_dir=rdp-shared
fps=12
quality=70
max_width=1920
codec=auto
audio_enabled=0
video_mode=clear`
          }
        ]
      },
      {
        id: "limits",
        title: "已知限制与排查",
        blocks: [
          {
            type: "ul",
            items: [
              "**连不上**：确认被控端在线、`[Rdp] enabled=1`、远程桌面页显示了 9 位 ID 且密码正确，同时本机没有被对方列入黑名单 / 白名单拒绝。",
              "**黑屏或没有画面**：Linux Wayland 目前覆盖 GNOME Mutter，纯 wlroots（Sway 等）尚未接线；Wayland 下原生窗口不可见，XWayland 窗口可捕获；macOS 请检查屏幕录制授权。",
              "**没有 H.264 / 高清编码**：安装 FFmpeg（Windows 可用 `winget install Gyan.FFmpeg`）并确认 `ffmpeg` 在 PATH 中，或在 `ffmpeg_path` 指定路径；找不到时自动回退 JPEG。H.265 解码还取决于浏览器 / WebView 与系统 HEVC 解码器。",
              "**没有声音**：`audio_enabled=1` 只传输主机麦克风，不采集系统播放声音。",
              "**多控制端互相干扰**：`allow_multiple=1` 时多个控制端会同时注入键鼠，仅建议联调演示时使用。"
            ]
          }
        ]
      },
      {
        id: "related",
        title: "相关文档",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "组网",
                desc: "先把设备接入同一个加密虚拟网络。",
                href: "/docs/mesh",
                icon: "network"
              },
              {
                title: "客户端安装",
                desc: "Windows / Linux / Android / iOS 客户端下载。",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "内网穿透",
                desc: "把内网 Web / TCP / UDP 服务发布出去。",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "账号与绑定",
                desc: "登录账号后在控制台管理设备。",
                href: "/docs/account",
                icon: "shield"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "publish",
    group: "guides",
    icon: "tunnel",
    title: "内网穿透与端口发布",
    summary: "把本机的 Web、TCP 或 UDP 服务通过在线 Server 节点发布出去，获得可访问的域名或端口；P2P 直连优先，TURN 中继兜底。",
    sections: [
      {
        id: "overview",
        title: "内网穿透如何工作",
        blocks: [
          {
            type: "p",
            text: "没有公网 IP 时，可以用「内网穿透」（发布服务）把本机的某个服务发布到一台在线的 **Server 节点**上：Server 节点为你的服务开一个对外入口，其他人通过这个入口访问，流量经加密隧道转发到你的本机。"
          },
          {
            type: "ul",
            items: [
              "**HTTP / HTTPS / WS / WSS**：由 Server 节点分配一个 `<随机 5 位>.<base_domain>` 泛域名，不需要额外端口；需要 Server 端开启 `[Http]` 并配置 `base_domain` 与证书。",
              "**TCP / UDP**：由 Server 节点分配入口端口（发布客户端界面不可手动修改；编辑既有服务会保留原端口），访问地址为 `<Server 节点地址>:<入口端口>`。",
              "**自定义域名**：HTTP / HTTPS 可以选择填写自定义域名（逗号分隔），需要把域名解析到 Server 节点并保证证书覆盖。",
              "**发布目标**：你可以把服务发布到任意在线且允许你发布的 Server 节点；Server 模式下客户端还提供「经我发布」视图，管理别人发布到本节点的入口。",
              "**链路**：设备之间 P2P 直连优先，直连不通时自动回退到加密的 TURN 中继。"
            ]
          },
          {
            type: "image",
            src: "/docs/publish-zh.png",
            alt: "桌面客户端内网穿透页面示意图",
            caption: "桌面客户端 ·「穿透」页面（界面示意图，按真实布局与品牌程序化绘制，实际界面以当前版本为准）。"
          },
          {
            type: "note",
            tone: "info",
            title: "关于 WS / WSS",
            text: "WS / WSS 默认不在协议列表中显示，需要 Server 端配置 `[Publish] show_advanced_protocols=1`；它们与 HTTP / HTTPS 走相同的泛域名入口，只是握手带 HTTP Upgrade 头。普通用户使用 TCP / UDP / HTTP / HTTPS 即可。"
          }
        ]
      },
      {
        id: "prepare",
        title: "准备一个 Server 节点",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "准备可公网访问的 Linux 服务器",
                text: "按[服务端节点文档](/docs/server)安装 `taromesh-server`（含 `clientd` + `client-web`），并配好 `[Service] mode=server`、`control_server_url` 与 `user_token`。"
              },
              {
                title: "开启 HTTP / HTTPS 入口（可选）",
                text: "在 Server 端 `config.ini` 的 `[Http]` 开启 `enabled=1`，设置 `base_domain`（例如 `example.com`，发布后得到 `abcde.example.com`）、监听地址与泛域名证书（`cert_mode=manual` 配 `cert_file` / `key_file`，或 `cert_mode=auto` 走 ACME）。"
              },
              {
                title: "开放 TCP / UDP 入口端口",
                text: "确认 `[Publish] enabled=1`，按需用 `[Server] port_begin` / `port_end` 限制入口端口范围，并在防火墙 / 安全组放行对应端口。"
              },
              {
                title: "准备中继（推荐）",
                text: "服务端节点内置 `[Turn]` 中继，也可以使用自建 coturn；客户端在 `[Service] relay_servers` 或控制台「网络设置」中配置中继。直连可用时不会走中继。"
              },
              {
                title: "确认发布目标在线",
                text: "在客户端「穿透」页的「发布目标」中确认能看到该 Server 节点；看不到时点「刷新」，并检查双方是否在同一控制面。"
              }
            ]
          }
        ]
      },
      {
        id: "desktop",
        title: "发布一个服务（以桌面客户端为例）",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "打开「穿透」页",
                text: "在 TaroMesh 客户端左侧选择「穿透」（Tunneling），找到「发布新服务」（Publish a New Service）表单。"
              },
              {
                title: "填写服务名称",
                text: "填一个对方能看到的名字，例如 `Home NAS`。"
              },
              {
                title: "选择协议",
                text: "可选 TCP、UDP、HTTP、HTTPS（开启高级协议后还有 WS / WSS）。"
              },
              {
                title: "填写本地地址与端口",
                text: "「本地地址」默认 `127.0.0.1`；「本地端口」填本机服务端口，例如 HTTP 服务的 `8080`。"
              },
              {
                title: "选择发布目标",
                text: "在「发布目标」中选择一个在线的 Server 节点，也可以粘贴其 Peer ID；点列表中的「用此发布」可一键填入。"
              },
              {
                title: "入口端口或域名",
                text: "TCP / UDP 的「入口端口」由 Server 节点自动分配，发布/编辑界面不可手动修改（编辑旧服务时保留原入口端口）；HTTP / HTTPS 不需要公网端口，Server 节点会自动生成 `<5 位>.<base_domain>` 访问域名；自定义域名可选。"
              },
              {
                title: "点击「开始发布」",
                text: "提交后会显示「等待服务器分配入口」等中间状态，入口就绪后自动显示访问地址。"
              },
              {
                title: "分享访问地址",
                text: "发布成功后，「我的发布服务」列表会显示状态与公网地址：HTTP / HTTPS 显示域名（可点「在系统浏览器打开」），TCP / UDP 显示 `<Server 地址>:<端口>`。把地址发给需要访问的人即可。"
              }
            ]
          }
        ]
      },
      {
        id: "server-view",
        title: "在 Server 节点上管理入口",
        blocks: [
          {
            type: "ul",
            items: [
              "以 `mode=server` 运行的客户端在「穿透」页提供「经我发布」（Served）视图，列出通过本节点发布的远端服务：发布方 Peer ID、服务、协议、地址、速率与最近活跃时间。",
              "可以在该视图里修改入口端口或访问码、断开某个发布，或把发布方加入黑名单。",
              "设置 `[Publish] enabled=0` 后，本机不再发布，也拒绝其它 Peer 发布到本节点。",
              "发布方离线时入口不可用；发布方重新上线后会自动恢复发布。"
            ]
          }
        ]
      },
      {
        id: "config",
        title: "关键配置",
        blocks: [
          {
            type: "p",
            text: "发布方（普通客户端）的 `config.ini` 相关项："
          },
          {
            type: "code",
            title: "发布方 [Publish] / [Service]",
            lang: "ini",
            code: `[Publish]
enabled=1
# 是否在协议列表显示 WS/WSS（默认 0）
show_advanced_protocols=0

[Service]
# 自定义 TURN 中继，多条用 ; 分隔，格式 url|用户名|密码
#relay_servers=turn:relay.example.com:3478?transport=udp|user|pass
#control_server_url=https://web.example.com:7080`
          },
          {
            type: "p",
            text: "Server 节点的 `config.ini` 关键项："
          },
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              ["`[Service] mode=server`", "让节点以 Server 模式运行，成为可选的发布目标。"],
              ["`[Publish] enabled`", "`1` 允许发布本机服务，并接受其它 Peer 发布到本节点。"],
              ["`[Http] enabled`", "`1` 开启泛域名 HTTP / HTTPS 发布入口（普通客户端忽略）。"],
              ["`[Http] http_listen` / `https_listen`", "明文与 TLS 监听地址，默认 `0.0.0.0:80` / `0.0.0.0:443`。"],
              ["`[Http] base_domain`", "泛域名根；发布服务获得 `<随机 5 位>.<base_domain>`。"],
              ["`[Http] cert_mode`", "`manual`（手动证书，默认）或 `auto`（certmagic 自动申请续期，当前 DNS-01 支持 `dnspod`）。"],
              ["`[Http] cert_file` / `key_file`", "泛域名证书与私钥，需覆盖 `*.<base_domain>`；TURN/TLS 共用同一套。"],
              ["`[Server] ipv4` / `ipv6` / `domain`", "对外公布的地址；留空由控制面按注册来源回填，`domain` 用于展示 域名:端口。"],
              ["`[Server] port_begin` / `port_end`", "允许分配的入口端口范围，留空不限制。"],
              ["`[Turn] enabled` / `username` / `password`", "内嵌 TURN 中继开关与凭据；`static_auth_secret` 填写时优先于用户名密码。"],
              ["`[Turn] external_ip`", "对外公布 IP；留空使用 `[Server]` 地址。"]
            ]
          }
        ]
      },
      {
        id: "security",
        title: "安全建议与排查",
        blocks: [
          {
            type: "ul",
            items: [
              "只发布你拥有或获授权发布的服务；不要把未加固的后台、数据库或远程管理端口直接暴露到公网。",
              "优先使用 HTTPS，避免明文 HTTP 传输敏感信息；为泛域名配置有效证书。",
              "用 Server 节点的访问控制（「访问控制」页的白名单 / 黑名单）限制哪些 Peer 可以发布到你的节点；不使用时设 `[Publish] enabled=0`。",
              "在 Server 节点防火墙 / 云安全组中只放行必要的入口端口与 TURN 端口（见[服务端节点文档](/docs/server)）。",
              "**发布失败**：按提示检查——目标不是 Server 节点、目标离线、被对方白名单 / 黑名单拒绝、认证失败或本机访问策略拒绝。",
              "**HTTP 域名打不开**：确认 Server 端 `[Http] enabled=1`、`base_domain` 已解析到 Server 节点、证书覆盖该泛域名且 80 / 443 已放行。"
            ]
          }
        ]
      },
      {
        id: "related",
        title: "相关文档",
        blocks: [
          {
            type: "cards",
            items: [
              {
                title: "服务端节点安装与配置",
                desc: "部署 taromesh-server，配置 HTTP 发布与 TURN 中继。",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "Web Server 安装与配置",
                desc: "自建控制面，管理账号、策略与更新。",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "组网",
                desc: "用 9 位 ID 加入对端虚拟网络。",
                href: "/docs/mesh",
                icon: "network"
              },
              {
                title: "远程桌面",
                desc: "用 9 位 ID 与密码远程控制桌面。",
                href: "/docs/remote-desktop",
                icon: "desktop"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "account",
    group: "guides",
    icon: "shield",
    title: "账号注册、登录与设备绑定",
    summary: "在官网注册登录，在控制台管理设备，并在客户端用同一个账号完成绑定。",
    sections: [
      {
        id: "overview",
        title: "账号体系",
        blocks: [
          {
            type: "p",
            text: "TaroMesh 的账号保存在 **Web Server** 中，官网（本站）、客户端「账号」页与控制台共用同一套账号："
          },
          {
            type: "ul",
            items: [
              "**官网账号**用于下载客户端、登录控制台管理设备、查看增值服务与订单。",
              "**客户端绑定账号**后，本机节点会出现在控制台的「我的设备」中，并可使用账号对应的策略、中继与品牌配置。",
              "**独立部署**时账号由你自己的 Web Server 管理；在客户端「账号」页登录或注册即可，是否开放注册取决于你的服务端配置。"
            ]
          }
        ]
      },
      {
        id: "register",
        title: "注册账号",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "进入注册页",
                text: "点击页面右上角「免费开始」（或直接打开 [`/auth/register`](/auth/register)）。"
              },
              {
                title: "填写账号",
                text: "3–32 位，只能包含字母、数字、下划线 `_` 或连字符 `-`。"
              },
              {
                title: "设置口令",
                text: "至少 6 位，建议使用更长的高强度密码。"
              },
              {
                title: "填写邮箱与电话",
                text: "邮箱必填（用于找回密码）；电话可选。"
              },
              {
                title: "提交注册",
                text: "点击「注册」，成功后会自动登录并进入控制台。"
              }
            ]
          },
          {
            type: "image",
            src: "/docs/register-zh.png",
            alt: "TaroMesh 官网注册页面",
            caption: "官网注册页（实际页面截图）。"
          },
          {
            type: "note",
            tone: "info",
            title: "提交到 Web Server",
            text: "注册与登录由官网后端转发到 Web Server 完成；如果页面提示失败，请检查网络或稍后重试。"
          }
        ]
      },
      {
        id: "login",
        title: "登录控制台",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "打开登录页",
                text: "点击右上角「登录」（[`/auth/login`](/auth/login)）。"
              },
              {
                title: "输入账号与口令",
                text: "填写注册时的账号和密码。"
              },
              {
                title: "进入控制台",
                text: "登录成功后进入控制台「我的设备」页；右上角可退出登录或返回官网。"
              },
              {
                title: "忘记密码",
                text: "连续输错 5 次后账号会被临时锁定 5 分钟；可在客户端登录区使用「忘记密码」通过注册邮箱验证码重置（需要客户端所连的 Web Server 配置好 SMTP 发信）。"
              }
            ]
          },
          {
            type: "image",
            src: "/docs/login-zh.png",
            alt: "TaroMesh 官网登录页面",
            caption: "官网登录页（实际页面截图）。"
          }
        ]
      },
      {
        id: "dashboard",
        title: "控制台能做什么",
        blocks: [
          {
            type: "table",
            head: ["页面", "用途"],
            rows: [
              ["我的设备", "查看账号名下节点、在线状态与最近在线时间；可添加 / 移除设备（受套餐节点上限限制）。"],
              ["网络设置", "自定义 STUN / TURN 中继服务器（VIP 增值能力）。"],
              ["增值服务 / 账单", "选择 VIP 增值服务或独立部署技术支持并生成支付订单；国内支持支付宝 / 微信支付，海外支持 PayPal。"],
              ["品牌定制", "自定义软件名称、Logo 与联系方式（VIP 增值能力，Logo 需 PNG / JPEG 且不超过 2MB）。"],
              ["审计日志", "账号维度的安全事件与操作记录（VIP 增值能力，依赖控制面开启审计存储；当前版本账号维度查询接口尚未开放）。"]
            ]
          }
        ]
      },
      {
        id: "client",
        title: "在客户端登录并绑定设备",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "打开客户端登录区域",
                text: "在任意平台的 TaroMesh 客户端首页或「账号」页找到登录区域（未绑定时会提示「登录 / 注册用户」）。"
              },
              {
                title: "使用账号 + 密码登录",
                text: "填写账号与口令，点「登录并重启服务」。"
              },
              {
                title: "自动写入令牌并绑定",
                text: "登录成功后服务端返回绑定令牌，客户端自动写入 `config.ini` 的 `[Service] user_token` 并重启后台服务；随后「账号」页会列出该账号名下的节点。"
              },
              {
                title: "也可以自助注册",
                text: "在客户端切换到「注册新用户」，填写账号、密码、邮箱（必填）与电话（可选）即可完成注册并自动绑定本机。"
              },
              {
                title: "独立部署先配服务器地址",
                text: "如果客户端要连接你自己的 Web Server，请先把 `control_server_url` 配成该地址（见[客户端安装说明](/docs/clients)）。"
              }
            ]
          },
          {
            type: "code",
            title: "config.ini 绑定后的样子",
            lang: "ini",
            code: `[Service]
control_server_url=https://web.example.com:7080
user_token=<登录后自动写入的令牌>`
          },
          {
            type: "note",
            tone: "tip",
            title: "user_token 可以留空",
            text: "不绑定账号时节点仍可正常组网、远程桌面与发布，只是不出现在任何账号的「我的设备」中，也拿不到账号策略。请勿把 token 分享给他人；在控制台删除在线设备会触发 `reset_token`，客户端会自动清空本地 token 并恢复默认配置。"
          }
        ]
      },
      {
        id: "selfhost",
        title: "独立部署与 Server 节点账号",
        blocks: [
          {
            type: "p",
            text: "独立部署时，账号数据保存在你自己 Web Server 的数据库里，与官方站点账号互不相通。"
          },
          {
            type: "ul",
            items: [
              "普通客户端在「账号」页登录或注册自己的账号，用于设备管理。",
              "Server 节点以 `[Service] user_token` 决定归属账号；独立部署时可在 Web Server 的 `config.ini` 设置 `[WebServer] system_server_token`，或从首次启动日志中取得自动生成的 `system_server` 令牌，填到 Server 节点的 `user_token`。",
              "Web Server 管理后台使用 `admin` 账号，初始密码随机生成并只在首次启动日志中打印一次，请登录后立即修改。",
              "账号连续登录失败会被节流：同一账号连续失败 5 次后锁定 5 分钟（HTTP 429）。"
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "服务端节点安装与配置",
                desc: "了解 user_token 与服务端节点配置。",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "Web Server 安装与配置",
                desc: "system_server 令牌、管理员口令与数据库。",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "VIP 增值服务",
                desc: "自定义品牌、专属中继、审计日志与更高配额。",
                href: "/vip",
                icon: "bolt"
              },
              {
                title: "技术支持",
                desc: "独立部署交付与优先技术支持。",
                href: "/support",
                icon: "shield"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "clients",
    group: "deploy",
    icon: "download",
    title: "客户端安装（Windows / Linux / OpenWrt / Android / iOS）",
    summary: "各平台客户端的下载链接、安装步骤、系统要求与 config.ini 位置。",
    sections: [
      {
        id: "overview",
        title: "选择平台与版本",
        blocks: [
          {
            type: "p",
            text: "当前官网对应版本 **0.2.2**。客户端安装包统一发布在 GitHub Releases；下面的按钮直接指向最新 Release 的制品文件，如果某个版本尚未发布对应制品，请到[发布页](releases-link) 选择。"
          },
          {
            type: "note",
            tone: "info",
            title: "先确认系统和架构",
            text: "Windows 分 x64 / arm64；Linux 桌面分 x86_64 / aarch64；OpenWrt 按路由器 `uname -m` 选 `.ipk`；Android 是 universal APK；iOS 尚未上架。带远程桌面的客户端都是动态链接版本，不能用服务端静态包替代。"
          },
          {
            type: "table",
            head: ["平台", "角色", "系统要求", "包格式"],
            rows: [
              ["Windows", "控制端 + 被控端", "Windows 10 / 11（x64 / arm64）", "`.exe` 安装程序 / `.zip` 便携版"],
              ["Linux 桌面", "控制端 + 被控端", "glibc 发行版、systemd、图形会话（x86_64 / aarch64）", "`.run` 安装脚本 / `.zip`"],
              ["OpenWrt", "组网节点 / 发布节点", "支持对应架构并带 `kmod-tun` 的路由器", "`.ipk`"],
              ["Android", "仅控制端", "Android 8+（universal APK）", "`.apk`"],
              ["iOS", "仅控制端", "iOS 15+", "App Store（暂未上架）"],
              ["macOS", "控制端 + 被控端", "macOS 13+", "发布页 `.dmg` / `.zip`"]
            ]
          }
        ]
      },
      {
        id: "windows",
        title: "Windows 10 / 11",
        blocks: [
          {
            type: "p",
            text: "先确认架构：x64 适用于绝大多数 Intel / AMD 电脑，arm64 适用于 Windows on Arm 设备。点击对应链接直接下载："
          },
          {
            type: "cards",
            items: [
              {
                title: "安装程序 · x64",
                desc: "TaroMesh-Setup-0.2.2-x64.exe",
                href: dl("TaroMesh-Setup-" + v + "-x64.exe"),
                icon: "download"
              },
              {
                title: "安装程序 · arm64",
                desc: "TaroMesh-Setup-0.2.2-arm64.exe",
                href: dl("TaroMesh-Setup-" + v + "-arm64.exe"),
                icon: "download"
              },
              {
                title: "便携版 · x64",
                desc: "TaroMesh-0.2.2-x64.zip",
                href: dl("TaroMesh-" + v + "-x64.zip"),
                icon: "files"
              },
              {
                title: "便携版 · arm64",
                desc: "TaroMesh-0.2.2-arm64.zip",
                href: dl("TaroMesh-" + v + "-arm64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "运行安装程序",
                text: "双击 `TaroMesh-Setup-0.2.2-x64.exe`（或 arm64 版本），按提示选择语言并完成安装；安装程序会请求管理员权限（UAC）。"
              },
              {
                title: "安装程序做了什么",
                text: "把程序文件装到 `C:\\Program Files\\TaroMesh\\`，配置与数据放在 `C:\\ProgramData\\TaroMesh\\`，并注册名为 TaroMesh 的 Windows 服务（LocalSystem）随系统启动。"
              },
              {
                title: "启动界面",
                text: "完成页默认勾选「运行 TaroMesh 界面」；以后可从开始菜单或桌面快捷方式打开。"
              },
              {
                title: "使用便携版",
                text: "解压 `TaroMesh-0.2.2-x64.zip` 到任意目录，运行其中的 `client-gui.exe`；首次使用在首页点「安装并启动后台服务」（需要 UAC）。绿色目录不会被安装程序当作已安装实例，也不会被其删改。"
              },
              {
                title: "升级与卸载",
                text: "升级安装包不会覆盖已有的 `config.ini` 与数据；卸载运行 `uninstall.exe`，加 `/PURGE` 会连同配置与数据一并删除。"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "运行环境与 SmartScreen",
            text: "系统需要 WebView2 运行时（Windows 11 与较新的 Windows 10 已内置；缺失时安装 Microsoft Edge WebView2 Runtime）。`wintun.dll` 随包提供。"
          },
          {
            type: "note",
            tone: "warn",
            title: "安装时出现 Microsoft Defender SmartScreen 提示怎么办",
            text: "双击 `TaroMesh-Setup-*.exe` 时如果弹出「Windows 已保护你的电脑 / Microsoft Defender SmartScreen」，这是因为安装包暂时还没有积累足够的下载信誉，并不代表文件损坏。请先到发布页核对 `SHA256SUMS` 中对应文件的 SHA-256；确认一致后，点击提示框中的「更多信息」→「仍要运行」，再按安装向导完成安装。开发自签名证书不能消除该提示。如果不想绕过 SmartScreen（或者只需要绿色版），请直接下载 `TaroMesh-<版本>-x64.zip`（或 arm64 版），右键压缩包「属性」→ 勾选「解除锁定」后解压，运行其中的 `client-gui.exe`；首次在首页点「安装并启动后台服务」时需要 UAC 授权。"
          }
        ]
      },
      {
        id: "linux",
        title: "Linux 桌面版",
        blocks: [
          {
            type: "p",
            text: "Linux 桌面版提供 glibc 动态链接的 `x86_64` 与 `aarch64` 安装包，包含桌面界面、远程桌面与托盘，需要图形会话和 systemd；Alpine 等 musl 系统请改用[服务端节点](/docs/server)静态包或从源码构建。"
          },
          {
            type: "cards",
            items: [
              {
                title: "安装脚本 · x86_64",
                desc: "taromesh-desktop-0.2.2-linux-x86_64.run",
                href: dl("taromesh-desktop-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "压缩包 · x86_64",
                desc: "taromesh-desktop-0.2.2-linux-x86_64.zip",
                href: dl("taromesh-desktop-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "安装脚本 · aarch64",
                desc: "taromesh-desktop-0.2.2-linux-aarch64.run",
                href: dl("taromesh-desktop-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "压缩包 · aarch64",
                desc: "taromesh-desktop-0.2.2-linux-aarch64.zip",
                href: dl("taromesh-desktop-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "给安装脚本执行权限",
                text: "`chmod +x taromesh-desktop-0.2.2-linux-x86_64.run`（aarch64 换对应文件名）。"
              },
              {
                title: "以 root 运行安装",
                text: "`sudo ./taromesh-desktop-0.2.2-linux-x86_64.run`；可加 `--lang=en` 指定英文界面，或 `--user <桌面用户>` 指定服务运行用户。"
              },
              {
                title: "自动检查环境并安装依赖",
                text: "安装脚本检查 x86_64 / glibc、systemd、`/dev/net/tun` 与已登录的图形会话，并按发行版（Debian/Ubuntu、Fedora/RHEL、openSUSE、Arch）自动安装 GTK3、WebKitGTK 4.1、XCB、ALSA、FFmpeg 等依赖；`--skip-deps` 跳过依赖安装，`--no-service` 只安装文件与菜单项。"
              },
              {
                title: "从应用菜单启动",
                text: "后台服务以桌面登录用户运行并带有 `CAP_NET_ADMIN` / `CAP_NET_RAW`；退出图形会话后远程桌面不可用。"
              },
              {
                title: "使用 .zip 或卸载",
                text: "`.zip` 解压后执行 `sudo sh install.sh` 等价。卸载：`sudo /opt/taromesh/uninstall.sh`（保留配置与数据），加 `--purge` 一并删除。安装布局：程序在 `/opt/taromesh/`，配置在 `/etc/taromesh/config.ini`，数据在 `/var/lib/taromesh/`。"
              }
            ]
          },
          {
            type: "note",
            tone: "warn",
            title: "glibc 基线",
            text: "桌面版是 glibc 动态链接包，基线取决于构建机（例如 Ubuntu 24.04 上构建需要目标机 glibc ≥ 2.39）；安装器会用 `ldd` 检查并提示版本过旧。无桌面的纯服务器请勿安装桌面版，改用服务端节点。"
          }
        ]
      },
      {
        id: "openwrt",
        title: "OpenWrt 路由器",
        blocks: [
          {
            type: "p",
            text: "OpenWrt 客户端是组网节点 / 发布节点，**没有远程桌面**；管理通过内置 Web 界面完成。发布页提供覆盖 23.05、19.07、18.06 等运行时基线的 `.ipk`（含 plain 与 compressed 变体），文件名带 OpenWrt 主次版本与精确的 opkg 架构。请先在路由器上执行 `opkg print-architecture` 与 `cat /etc/openwrt_release` 确认架构和版本，再下载匹配的包。"
          },
          {
            type: "cards",
            items: [
              {
                title: "在发布页选择 OpenWrt .ipk",
                desc: "按 OpenWrt 版本与 opkg 架构选择 taromesh-openwrt-<主>.<次>-<opkg架构>-<variant>-<版本>.ipk",
                href: releases,
                icon: "download",
                external: true
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "更新软件包索引",
                text: "在路由器上（或通过 `scp` 把 .ipk 传到 `/tmp` 后）执行 `opkg update`。"
              },
              {
                title: "安装匹配的包",
                text: "`opkg install /tmp/<下载的 .ipk 文件>`，例如 `opkg install /tmp/taromesh-openwrt-19.07-aarch64_cortex-a53-plain-0.2.2.ipk`。包依赖 `kmod-tun`、`libpthread`、`ip-full`，opkg 会自动处理；若提示内核模块版本不匹配，请先安装与当前固件匹配的 `kmod-tun`。"
              },
              {
                title: "从旧版自动更新切换",
                text: "旧版内置更新脚本不认识 runtime 字段，不会自动拿到新命名的包。请先按上面的方式手动安装一次与设备 OpenWrt 版本、opkg 架构匹配的 IPK（或重刷 ROM）；之后内置自动更新只会接受 runtime 完全匹配的包。"
              },
              {
                title: "编辑配置",
                text: "编辑 `/etc/taromesh/config.ini`：独立部署填写 `[Service] control_server_url` 与 `user_token`；社区版保持默认信令即可。确认 `[Wireguard] enabled=1`、`[Rdp] enabled=0`。"
              },
              {
                title: "重启服务",
                text: "`/etc/init.d/taromesh restart`。"
              },
              {
                title: "打开 Web 管理界面",
                text: "浏览器访问 `http://<路由器IP>:7081/`，首次打开会要求设置管理员用户名和密码并生成恢复码（请妥善保存恢复码，忘记密码时用它重置）。"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "配置与数据位置",
            text: "OpenWrt 以 root 运行，配置文件与 SQLite 数据库都在 `/etc/taromesh/`（overlayfs 可写）。缺少 `kmod-tun` 或 `ip-full` 时组网无法创建 TUN 设备，可先在 OpenWrt 的软件包管理中安装。"
          }
        ]
      },
      {
        id: "android",
        title: "Android 8+",
        blocks: [
          {
            type: "p",
            text: "Android 客户端是**控制端**，支持远程桌面、组网、穿透与文件传输；目前不支持被控。"
          },
          {
            type: "cards",
            items: [
              {
                title: "Android 安装包（release）",
                desc: "taromesh-android-release-universal-0.2.2.apk",
                href: dl("taromesh-android-release-universal-" + v + "-.apk"),
                icon: "download"
              },
              {
                title: "debug 构建（备用）",
                desc: "仅当发布页未提供 release 包时使用：taromesh-android-debug-universal-0.2.2.apk",
                href: dl("taromesh-android-debug-universal-" + v + "-.apk"),
                icon: "devices"
              }
            ]
          },
          {
            type: "steps",
            items: [
              {
                title: "下载 APK",
                text: "用手机浏览器打开发布页下载 `taromesh-android-release-universal-0.2.2.apk`（或从[下载页](/download) 点击 Android 安装包）。"
              },
              {
                title: "允许安装未知应用",
                text: "在系统设置中允许浏览器 / 文件管理器「安装未知应用」，然后点击 APK 完成安装。"
              },
              {
                title: "首次启动并授权 VPN",
                text: "打开应用进入「组网」页，点击「启动后台服务」，在系统弹出的 VPN 授权对话框中允许连接。后台服务基于 `VpnService`，负责组网、远程桌面与穿透。"
              },
              {
                title: "开始使用",
                text: "等待虚拟 IP 与 Peer ID 出现后，即可加入组网、在「穿透」页发布 / 使用服务，或在「远程桌面」页连接其他设备。"
              },
              {
                title: "设置与账号",
                text: "在「设置」页可切换简体中文 / English、是否跟随系统语言与启动时自动连接；「我的」页可登录账号。"
              }
            ]
          },
          {
            type: "note",
            tone: "tip",
            title: "使用提示",
            text: "后台服务需要保持通知栏常驻，部分厂商系统需在电池优化中放行 TaroMesh。如果某个版本只发布了 debug 构建，请在同一发布页选择 `taromesh-android-debug-universal-0.2.2.apk`，但 debug 包不适合日常使用。"
          }
        ]
      },
      {
        id: "ios",
        title: "iOS 15+",
        blocks: [
          {
            type: "p",
            text: "TaroMesh iOS 客户端目前**尚未在 App Store 上架**，App Store 链接暂为占位："
          },
          {
            type: "cards",
            items: [
              {
                title: "App Store（即将上架）",
                desc: "https://apps.apple.com/app/taromesh（占位链接，上架后生效）",
                href: "https://apps.apple.com/app/taromesh",
                external: true,
                icon: "download",
                badge: "占位"
              }
            ]
          },
          {
            type: "ul",
            items: [
              "iOS 版是控制端：加入组网、连接远程桌面、文件与音频，不支持作为被控主机。",
              "首次连接需要允许系统添加 VPN 配置（Network Extension）。",
              "上架进度以官方发布为准；在 iOS 上架前，可以先使用 Android 或桌面客户端访问你的设备。"
            ]
          }
        ]
      },
      {
        id: "macos",
        title: "macOS 与其他说明",
        blocks: [
          {
            type: "p",
            text: "macOS 13+ 客户端同样在 GitHub Releases 发布（`.dmg` / `.zip`），首次使用需在系统设置中授权屏幕录制与辅助功能。本页不展开其安装步骤，请以[发布页](releases-link) 的说明为准。"
          }
        ]
      },
      {
        id: "config",
        title: "配置文件在哪里",
        blocks: [
          {
            type: "table",
            head: ["平台", "配置文件位置", "说明"],
            rows: [
              ["Windows", "`C:\\ProgramData\\TaroMesh\\config.ini`", "安装程序创建；便携版在解压目录（或 `--config` 指定）。"],
              ["Linux 桌面", "`/etc/taromesh/config.ini`", "安装程序创建，已存在不覆盖；数据与日志在 `/var/lib/taromesh/`。"],
              ["OpenWrt", "`/etc/taromesh/config.ini`", "配置与 SQLite 数据都在此目录。"],
              ["Android / iOS", "应用内置 / App Group", "移动端通过应用界面配置，无需手工编辑。"]
            ]
          },
          {
            type: "p",
            text: "最常用的客户端配置项（完整示例见发布包里的 `config.ini` 模板）："
          },
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              [
                "`[Service] control_server_url`",
                "独立部署的 Web Server 地址，例如 `https://web.example.com:7080`。留空 = 使用社区信令；设置后只能与同一 Web Server 下的节点互通。"
              ],
              ["`[Service] signal`", "三级 / 社区分布式模式的信令地址（`wss://.../ws`）。独立部署保持留空即可。"],
              ["`[Service] mode`", "`normal` 为普通客户端；`server` 让节点成为可发布的 Server 节点（见[服务端节点](/docs/server)）。"],
              ["`[Service] user_token`", "账号绑定令牌；在客户端「账号」页登录后自动写入。"],
              ["`[Service] auto_update_url`", "自动更新入口，默认 `https://update.taromesh.com`；离线部署可改到内网地址或关闭自动更新。"],
              ["`[Service] relay_servers`", "自定义 TURN 中继，格式 `url|用户名|密码`，多条用 `;` 分隔；留空使用控制面下发的策略。"],
              [
                "`[Wireguard] enabled` / `[Rdp] enabled` / `[Publish] enabled`",
                "组网 / 远程桌面 / 内网穿透三个核心模块的开关，至少启用一项；在 GUI「设置 → 核心功能模块」切换后需重启后台服务。"
              ]
            ]
          }
        ]
      },
      {
        id: "verify",
        title: "校验与离线部署",
        blocks: [
          {
            type: "ul",
            items: [
              "发布页附有 `SHA256SUMS`，下载后核对校验和可以确认安装包完整。",
              "升级安装包不会覆盖已有配置与数据；离线 / 内网环境可在 `config.ini` 把自动更新指向内网入口或关闭自动更新。",
              "独立部署的客户端与服务端节点必须连接同一个 Web Server；客户端不能与官方社区节点互通。",
              "Android / iOS 是控制端，OpenWrt 没有远程桌面；需要被控时请使用 Windows / Linux / macOS 桌面端。"
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "server",
    group: "deploy",
    icon: "network",
    title: "服务端节点安装与配置（clientd + client-web）",
    summary: "在 Linux 服务器上安装 musl 静态的服务端节点，用于内网穿透发布、内嵌 TURN 中继与组网转发；支持 amd64 与 arm64。",
    sections: [
      {
        id: "overview",
        title: "服务端节点是什么",
        blocks: [
          {
            type: "p",
            text: "服务端节点就是以内置「服务器模式」运行的 TaroMesh 守护进程。安装包 `taromesh-server` 内含两个 musl 静态二进制："
          },
          {
            type: "ul",
            items: [
              "`clientd`：守护进程，负责组网、内网穿透 / 端口发布、内嵌 TURN 中继与泛域名 HTTP / HTTPS 入口。",
              "`client-web`：独立的管理界面，默认监听 `7081` 端口；只通过本机 IPC 读写控制面，停掉它不影响 `clientd` 的数据面。"
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "仅 Linux · musl 静态",
            text: "服务端节点仅提供 **Linux** 版本，架构为 **amd64（x86_64）** 与 **arm64（aarch64）**；使用 musl 全静态链接，不依赖目标机 GLIBC，不编译 RDP，不需要桌面、X11 或 FFmpeg。带远程桌面的完整客户端不能用静态包替代。"
          }
        ]
      },
      {
        id: "download",
        title: "下载（Linux amd64 / arm64）",
        blocks: [
          {
            type: "p",
            text: "文件名里的架构：**amd64 对应 x86_64**，**arm64 对应 aarch64**。在服务器上执行 `uname -m` 确认架构后再下载。"
          },
          {
            type: "cards",
            items: [
              {
                title: "x86_64 (amd64) · 安装脚本",
                desc: "taromesh-server-0.2.2-linux-x86_64.run",
                href: dl("taromesh-server-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "x86_64 (amd64) · 解压即用",
                desc: "taromesh-server-0.2.2-linux-x86_64.zip",
                href: dl("taromesh-server-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "aarch64 (arm64) · 安装脚本",
                desc: "taromesh-server-0.2.2-linux-aarch64.run",
                href: dl("taromesh-server-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "aarch64 (arm64) · 解压即用",
                desc: "taromesh-server-0.2.2-linux-aarch64.zip",
                href: dl("taromesh-server-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "安装包内容",
            text: "`.run` 是自解压安装器（`sudo sh xxx.run`）；`.zip` 解压后得到同名目录，里面是 `bin/`、`install.sh`、`uninstall.sh`、`share/config.ini.example`。全部制品在[发布页](releases-link) 可查，并附 `SHA256SUMS`。"
          }
        ]
      },
      {
        id: "install",
        title: "安装与升级",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "上传安装包",
                text: "把对应架构的安装包上传到服务器，例如 `/tmp`。"
              },
              {
                title: "运行安装脚本",
                text: "`sudo sh taromesh-server-0.2.2-linux-x86_64.run`；可加 `--lang=en` 强制英文界面。使用 zip 包时解压后执行 `sudo sh install.sh`。"
              },
              {
                title: "安装脚本完成的事情",
                text: "按需通过 apt / dnf / yum / zypper / pacman / apk / opkg 安装 `ca-certificates` 等依赖（`--skip-deps` 跳过），创建系统用户 `taromesh`，并注册服务：systemd 下是 `taromesh-clientd` 与 `taromesh-clientweb` 两个 unit；OpenRC / SysV 使用同名 init 脚本。"
              },
              {
                title: "确认目录与配置",
                text: "配置在 `/etc/taromesh/config.ini`（已存在不覆盖，首次安装默认 `mode=server`）；程序在 `/opt/taromesh/`；数据、日志与 SQLite 在 `/var/lib/taromesh/`。`config.ini` 必须对运行用户可写：`clientd` 会写回分配的 `node_id` 与 token，`client-web` 会写回管理界面登录凭据。"
              },
              {
                title: "验证静态链接",
                text: "`file /opt/taromesh/bin/clientd` 应显示 `statically linked`；`ldd /opt/taromesh/bin/clientd` 应提示不是动态可执行文件。"
              },
              {
                title: "升级",
                text: "运行新版本安装包即可：先停旧服务、卸载旧程序并保留配置与数据，再安装新版本。"
              }
            ]
          },
          {
            type: "note",
            tone: "warn",
            title: "两个进程要用同一用户",
            text: "`clientd` 与 `client-web` 必须使用同一个系统用户运行，否则 Unix socket 权限会阻止管理界面连接 IPC；两者还需要相同的 `--config` 与 `--home` 参数（安装器生成的 unit 已配好）。"
          }
        ]
      },
      {
        id: "config",
        title: "config.ini 配置说明",
        blocks: [
          {
            type: "p",
            text: "安装后的配置文件位于 `/etc/taromesh/config.ini`。下面是一份独立部署（二级模式）的示例，把 `web.example.com` 换成你的 Web Server 域名，把令牌换成你的值："
          },
          {
            type: "code",
            title: "/etc/taromesh/config.ini（独立部署示例）",
            lang: "ini",
            code: `[Service]
# 独立部署：API 与 WebSocket 统一直连你的 Web Server
control_server_url=https://web.example.com:7080
# 三级 / 社区分布式模式的信令地址；独立部署留空
signal=
# 服务器模式；user_token 决定节点归属账号
mode=server
user_token=<Web Server 的 system_server_token 或普通账号令牌>
auto_update_url=https://update.taromesh.com
database=taromesh.db
ipc_port=7420
loglevel=info
log_max_size=20m
log_max_backups=10

[Server]
# 对外公布地址（留空由控制面回填）；domain 用于展示 域名:端口
ipv4=
ipv6=
domain=
# 允许分配的入口端口范围；留空不限制
port_begin=
port_end=

[Wireguard]
enabled=1
backend=system
mtu=1400

[Rdp]
enabled=0

[Publish]
enabled=1
show_advanced_protocols=0

[Http]
enabled=1
http_listen=0.0.0.0:80
https_listen=0.0.0.0:443
base_domain=example.com
cert_mode=manual
cert_file=/etc/taromesh/certs/wildcard.crt
key_file=/etc/taromesh/certs/wildcard.key

[Turn]
enabled=1
udp_listen=0.0.0.0:3478
tcp_listen=0.0.0.0:3478
internal_tcp_listen=127.0.0.1:53490
external_ip=
realm=taromesh
username=taromesh_user
password=change-me
relay_port_begin=49152
relay_port_end=65535

[Web]
listen=0.0.0.0:7081`
          },
          {
            type: "p",
            text: "主要配置项说明："
          },
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              ["`[Service] mode`", "`server` 表示服务器模式；普通客户端保持 `normal`。"],
              ["`[Service] control_server_url`", "独立部署的 Web Server 地址；设置后只能与同一控制面下的节点互通。"],
              ["`[Service] signal`", "仅三级 / 社区分布式模式使用；独立部署留空并把控制面交给 `control_server_url`。"],
              [
                "`[Service] user_token`",
                "Server 节点注册用的账号令牌。独立部署可用 Web Server 的 `system_server_token`（在 `[WebServer]` 中配置，或首次启动日志中打印的随机值）。"
              ],
              ["`[Service] relay_servers`", "自定义 TURN 中继列表，`url|用户名|密码`，多条用 `;` 分隔；会优先于控制面下发的策略。"],
              [
                "`[Wireguard] enabled` / `backend` / `mtu`",
                "组网开关、TUN 后端（`system`）与 MTU（默认 `1400`）。纯发布 / 中继服务器也可以关闭组网，但 `[Wireguard]`、`[Rdp]`、`[Publish]` 至少启用一项。"
              ],
              ["`[Publish] enabled`", "发布功能总开关；关闭后不接受其它 Peer 发布到本节点。"],
              ["`[Publish] show_advanced_protocols`", "是否在协议列表中显示 WS / WSS（默认 `0`）。"],
              ["`[Http] enabled`", "泛域名 HTTP / HTTPS 发布入口开关（普通客户端忽略）。"],
              ["`[Http] http_listen` / `https_listen`", "监听地址，默认 `0.0.0.0:80` / `0.0.0.0:443`。"],
              ["`[Http] base_domain`", "泛域名根；每个发布服务分到 `<随机 5 位>.<base_domain>`。"],
              ["`[Http] cert_mode`", "`manual` 使用 `cert_file` / `key_file`；`auto` 使用 certmagic 自动申请并续期。"],
              [
                "`[Http] acme_email` / `acme_ca` / `dns_provider` / `dnspod_secret_id` / `dnspod_secret_key` / `acme_cert_dir`",
                "`cert_mode=auto` 时的 ACME 选项；当前 DNS-01 支持 `dnspod`，`acme_ca` 留空为 Let's Encrypt 生产环境。"
              ],
              ["`[Http] turn_sni`", "TURN/TLS 的 SNI 前缀，默认 `turn.<base_domain>` 走 TURN。"],
              ["`[Turn] enabled`", "内嵌 TURN 中继开关（默认 `0`）。"],
              ["`[Turn] udp_listen` / `tcp_listen`", "TURN 监听地址，默认 `0.0.0.0:3478`。"],
              ["`[Turn] internal_tcp_listen`", "443 TLS 复用器转发到的内部明文 TURN/TCP 监听，默认 `127.0.0.1:53490`。"],
              ["`[Turn] external_ip` / `realm`", "对外公布 IP（留空使用 `[Server]` 地址）与 realm（默认 `taromesh`）。"],
              [
                "`[Turn] username` / `password` / `static_auth_secret`",
                "TURN 凭据；填写 `static_auth_secret` 时优先生效（TURN REST API 共享密钥）。"
              ],
              ["`[Turn] relay_port_begin` / `relay_port_end`", "中继端口范围，默认 `49152`–`65535`。"],
              ["`[Web] listen`", "内嵌管理界面监听地址，默认 `0.0.0.0:7081`；修改后需重启服务。"],
              ["`[Service] loglevel` / `log_max_size` / `log_max_backups`", "日志级别与滚动策略（默认上限 `20m`、保留 10 个备份，`0` 不保留）。"]
            ]
          }
        ]
      },
      {
        id: "systemd",
        title: "启动、日志与 systemd",
        blocks: [
          {
            type: "p",
            text: "使用 `.run` / `install.sh` 安装后服务已自动启用。常用命令："
          },
          {
            type: "code",
            lang: "bash",
            code: `# 查看状态
systemctl status taromesh-clientd taromesh-clientweb
# 查看实时日志
journalctl -u taromesh-clientd -f
journalctl -u taromesh-clientweb -f
# 修改配置后重启
sudo systemctl restart taromesh-clientd taromesh-clientweb`
          },
          {
            type: "p",
            text: "手动部署（解压 zip 或 `--no-service`）时，可以自行编写 unit，例如："
          },
          {
            type: "code",
            title: "/etc/systemd/system/taromesh-clientd.service",
            lang: "ini",
            code: `[Unit]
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
WantedBy=multi-user.target`
          },
          {
            type: "p",
            text: "`client-web` 使用同样的 unit，只需把 `Description` 与 `ExecStart` 换成 `client-web`，并设置 `After=taromesh-clientd.service`。手动运行时可参考："
          },
          {
            type: "code",
            lang: "bash",
            code: `sudo mkdir -p /etc/taromesh /var/lib/taromesh
sudo chown taromesh:taromesh /etc/taromesh /var/lib/taromesh
./clientd    --config /etc/taromesh/config.ini --home /var/lib/taromesh
./client-web --config /etc/taromesh/config.ini`
          },
          {
            type: "p",
            text: "管理界面默认地址是 `http://<服务器IP>:7081/`，首次打开会要求设置登录密码；登录后可以查看运行状态、组网 / 发布 / 中继配置。安装器的 unit 已为 `clientd` 授予 `CAP_NET_ADMIN` / `CAP_NET_RAW`，以便创建 TUN 设备。"
          }
        ]
      },
      {
        id: "ports",
        title: "端口与防火墙",
        blocks: [
          {
            type: "table",
            head: ["端口", "协议", "用途", "建议"],
            rows: [
              ["7081", "TCP", "client-web 管理界面", "仅对管理员 IP 开放，或经反向代理 + HTTPS 暴露"],
              ["80 / 443", "TCP", "`[Http]` 泛域名 HTTP / HTTPS 发布入口（启用时）", "对公网开放"],
              ["3478", "UDP + TCP", "内嵌 TURN 中继（启用时）", "对公网开放"],
              ["443", "TCP", "TURN/TLS 复用入口 `turn.<base_domain>`（启用时）", "对公网开放"],
              ["49152–65535", "UDP", "TURN 中继端口范围（启用时）", "按 `relay_port_begin`–`relay_port_end` 放行"],
              ["7080 或 443", "TCP", "出站访问 Web Server（`control_server_url`）", "只需出站可达"],
              ["7420（IPC 回环兜底）", "TCP（loopback）", "本机 IPC", "不要对公网开放"]
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "云服务器安全组",
            text: "云服务器还需要在安全组里放行同样的端口。TURN 中继若使用外部 coturn，请参考仓库 `docs/turn-relay.md` 的部署注意事项（不要配置 `external-ip`、证书需包含 `CA:FALSE` 与 SAN、私钥对容器内用户可读）。"
          },
          {
            type: "image",
            src: "/docs/publish-zh.png",
            alt: "桌面客户端穿透页面示意图",
            caption: "发布能力在客户端的入口是「穿透」页（界面示意图，详见[内网穿透说明](/docs/publish)）。"
          }
        ]
      },
      {
        id: "ops",
        title: "卸载、备份与排查",
        blocks: [
          {
            type: "ul",
            items: [
              "**卸载**：`sudo /opt/taromesh/uninstall.sh`（停服务并删除程序，保留 `/etc/taromesh` 与 `/var/lib/taromesh`）；加 `--purge` 一并删除配置与数据。",
              "**备份**：定期备份 `/etc/taromesh/config.ini`、`/var/lib/taromesh/` 下的数据库、证书与 `rdp-shared`（如启用）。",
              "**节点不出现在控制面**：确认 `control_server_url` 可达、`user_token` 有效，并查看 `journalctl -u taromesh-clientd -n 100 --no-pager`。",
              "**发布后域名或端口不可用**：检查 `[Http]` / `[Publish]` 是否开启、`base_domain` 与证书是否匹配、防火墙 / 安全组是否放行，以及 Server 节点是否在线。",
              "**出现 `GLIBC_2.xx not found`**：说明用了动态链接的旧包或错误架构，请使用本页的 musl 静态包并确认 `uname -m` 与包架构一致。"
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "Web Server 安装与配置",
                desc: "先部署控制面，再让服务端节点通过 control_server_url 接入。",
                href: "/docs/web-server",
                icon: "globe"
              },
              {
                title: "内网穿透使用说明",
                desc: "在客户端发布服务、选择 Server 节点与自定义域名。",
                href: "/docs/publish",
                icon: "tunnel"
              },
              {
                title: "客户端安装",
                desc: "Windows / Linux / OpenWrt / Android / iOS 的下载与安装。",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "独立部署概览",
                desc: "六步完成整套控制面部署。",
                href: "/self-host",
                icon: "network"
              }
            ]
          }
        ]
      }
    ]
  },
  {
    slug: "web-server",
    group: "deploy",
    icon: "globe",
    title: "Web Server 安装与配置（控制面）",
    summary: "在 Linux 上安装 musl 静态的 Web Server 控制面：HTTP API、内置 /ws 控制通道与 Web 管理后台；支持 amd64 与 arm64。",
    sections: [
      {
        id: "overview",
        title: "Web Server 是什么",
        blocks: [
          {
            type: "p",
            text: "Web Server 是 TaroMesh 的控制面：提供 HTTP API、内置 `/ws` 控制通道、静态 Web 管理后台，以及账号 / 设备 / 策略 / 订单等数据存储；默认用 SQLite，也可以改用 PostgreSQL。独立部署（二级模式）只需要 Web Server + 一个或多个服务端节点 + 客户端，**不需要单独部署 Signal**；Signal 仅社区版多节点分布式部署使用。"
          },
          {
            type: "ul",
            items: [
              "**账号与设备**：保存官网 / 客户端共用的账号、节点绑定、策略与品牌设置。",
              "**内置 /ws 控制通道**：客户端与服务端节点只连接你的 Web Server，不再需要独立信令。",
              "**自动更新制品库**：`[Update]` 段用于托管 / 外链自动更新制品与更新清单。",
              "**Web 管理后台**：与 API 同端口提供，用 `admin` 账号登录。"
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "对象说明",
            text: "本页的 Web Server 是自托管控制面程序 `web-server`；官网营销与账号门户（taromesh-web，Next.js）是另一个独立项目。Web Server 仅提供 **Linux** 版本（amd64 / arm64），musl 全静态。"
          }
        ]
      },
      {
        id: "download",
        title: "下载（Linux amd64 / arm64）",
        blocks: [
          {
            type: "p",
            text: "文件名里 **amd64 → x86_64**，**arm64 → aarch64**。执行 `uname -m` 确认架构后再下载。"
          },
          {
            type: "cards",
            items: [
              {
                title: "x86_64 (amd64) · 安装脚本",
                desc: "taromesh-web-server-0.2.2-linux-x86_64.run",
                href: dl("taromesh-web-server-" + v + "-linux-x86_64.run"),
                icon: "download"
              },
              {
                title: "x86_64 (amd64) · 解压即用",
                desc: "taromesh-web-server-0.2.2-linux-x86_64.zip",
                href: dl("taromesh-web-server-" + v + "-linux-x86_64.zip"),
                icon: "files"
              },
              {
                title: "aarch64 (arm64) · 安装脚本",
                desc: "taromesh-web-server-0.2.2-linux-aarch64.run",
                href: dl("taromesh-web-server-" + v + "-linux-aarch64.run"),
                icon: "download"
              },
              {
                title: "aarch64 (arm64) · 解压即用",
                desc: "taromesh-web-server-0.2.2-linux-aarch64.zip",
                href: dl("taromesh-web-server-" + v + "-linux-aarch64.zip"),
                icon: "files"
              }
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "全部制品",
            text: "`.run` 是自解压安装器（`sudo sh xxx.run`），`.zip` 解压后得到同名目录（含 `bin/web-server`、`install.sh`、`uninstall.sh`、`share/config.ini.example`）。全部版本与 `SHA256SUMS` 见[发布页](releases-link)。"
          }
        ]
      },
      {
        id: "install",
        title: "安装、升级与卸载",
        blocks: [
          {
            type: "steps",
            items: [
              {
                title: "运行安装脚本",
                text: "`sudo sh taromesh-web-server-0.2.2-linux-x86_64.run`（可加 `--lang=en` / `--lang=zh`）；zip 包解压后执行 `sudo sh install.sh`。`--no-service` 只安装文件，不注册 systemd。"
              },
              {
                title: "了解安装布局",
                text: "程序在 `/opt/taromesh-web-server/`，配置在 `/etc/taromesh-web-server/config.ini`（已存在不覆盖），工作目录与数据在 `/var/lib/taromesh-web-server/`；配置里的相对路径（如 `./taromesh-web.db`、`./artifacts/update`）都以该工作目录为基准。"
              },
              {
                title: "服务已自动启动",
                text: "安装器注册并启动 systemd 服务 `taromesh-web-server`（专用系统用户 `taromesh`）。"
              },
              {
                title: "查看首次启动日志，取得管理员口令",
                text: "执行下面命令，在日志里找到随机生成的 `admin` 管理员口令。"
              },
              {
                title: "登录管理后台并修改口令",
                text: "浏览器打开 `http://<服务器IP>:7080`，用 `admin` 与日志中的口令登录，并立即修改密码。"
              },
              {
                title: "升级与卸载",
                text: "升级时重新运行新版本安装包即可：旧程序被替换，`/etc/taromesh-web-server/config.ini` 与 `/var/lib/taromesh-web-server/` 数据保留。卸载：`sudo /opt/taromesh-web-server/uninstall.sh`（保留配置与数据），加 `--purge` 一并删除。"
              }
            ]
          },
          {
            type: "code",
            lang: "bash",
            code: `# 查看首次启动随机管理员口令
sudo journalctl -u taromesh-web-server -n 80 --no-pager`
          },
          {
            type: "note",
            tone: "warn",
            title: "管理员初始口令没有默认值",
            text: "`admin_password` 不配置时首次启动随机生成并只在启动日志里打印一次；配置了则用配置值播种，已有 admin 账号时不会覆盖已改过的密码。不存在 `admin/admin` 这类公开口令。"
          }
        ]
      },
      {
        id: "config",
        title: "config.ini 配置说明",
        blocks: [
          {
            type: "p",
            text: "配置文件位于 `/etc/taromesh-web-server/config.ini`，安装包内置了一份带注释的模板。修改后执行 `sudo systemctl restart taromesh-web-server`。独立部署示例："
          },
          {
            type: "code",
            title: "/etc/taromesh-web-server/config.ini",
            lang: "ini",
            code: `[WebServer]
# HTTP/HTTPS 监听端口；HTTPS 需同时配置下面的证书
port=7080
loglevel=info
# 默认 SQLite（相对工作目录）；改用 PostgreSQL 填连接串
database=./taromesh-web.db
# database=postgres://user:password@127.0.0.1:5432/taromesh

# 首次启动随机生成并只打印一次；也可在这里指定初始口令
#admin_password=
# 会话签名密钥；留空则每次重启随机生成（重启后需重新登录）
#jwt_secret=

# Server 节点注册的内置账号凭据；留空自动生成并只打印一次
#system_server_token=
#system_server_password=

# 下发给客户端的 STUN 列表
stun_servers=stun:stun.cloudflare.com:3478,stun:stun.l.google.com:19302
# 支持联系方式（随注册回执下发给客户端）
#support_email=support@taromesh.com
#support_phone=

# 可选：直接让 Web Server 监听 HTTPS（两项都配置才启用）
#tls_cert_file=/etc/taromesh-web-server/certs/server.crt
#tls_key_file=/etc/taromesh-web-server/certs/server.key

[Update]
artifact_dir=./artifacts/update
#external_base_url=https://cdn.example.com/taromesh
channel=stable

[Smtp]
host=smtp.example.com
port=25
from=noreply@example.com
user=noreply@example.com
#password=
domain=example.com
timeout_ms=5000
dry_run=1`
          },
          {
            type: "p",
            text: "主要配置项："
          },
          {
            type: "table",
            head: ["配置项", "说明"],
            rows: [
              ["`[WebServer] port`", "HTTP/HTTPS 监听端口，默认 `7080`。"],
              ["`[WebServer] loglevel`", "日志级别 / 过滤，例如 `info` 或 `web_server=debug`。"],
              [
                "`[WebServer] database`",
                "默认 SQLite 文件路径（相对路径按服务工作目录）；以 `postgres://` 或 `postgresql://` 开头即使用 PostgreSQL（库和表需事先建好 / 自动建表）。"
              ],
              ["`[WebServer] admin_password`", "初始管理员口令；不配置则首次启动随机生成并只在日志打印一次；已有 admin 账号时不会覆盖已改过的口令。"],
              ["`[WebServer] jwt_secret`", "会话签名密钥；留空则每次重启随机生成（重启后需重新登录）。生产环境请配置固定值。"],
              [
                "`[WebServer] system_server_token` / `system_server_password`",
                "内置 `system_server` 账号的令牌与口令，Server 节点注册（`user_token`）使用这里的令牌；不配置时首次启动生成随机值并打印一次。"
              ],
              ["`[WebServer] tls_cert_file` / `tls_key_file`", "两者都配置才让 Web Server 直接启用 HTTPS；不配置为明文 HTTP，建议前置 Caddy / Nginx。"],
              ["`[WebServer] stun_servers`", "下发给客户端的 STUN 列表（逗号分隔）。"],
              ["`[WebServer] support_email` / `support_phone`", "随注册回执下发给客户端的支持联系方式。"],
              ["`[WebServer] internal_token`", "内部 API（`/api/v1/internal/*`）共享密钥；仅接入独立 Signal 时需要，Web Server 与 Signal 两侧必须一致。"],
              ["`[WebServer] signal_nodes` / `signal_ca_file`", "仅三级 / 社区分布式 Signal 部署使用；独立部署保持注释即可，不需要 Signal。"],
              ["`[Update] artifact_dir`", "自动更新制品存放目录（本地托管），默认 `./artifacts/update`。"],
              ["`[Update] external_base_url`", "可选 CDN / 反代前缀；非空时本地下载 URL 会加上该前缀。"],
              ["`[Update] channel`", "默认发布通道（如 `stable` / `beta`），客户端未指定时使用。"],
              ["`[Update] signing_public_key`", "预留的清单 / 制品签名公钥（Ed25519），当前仅透传。"],
              [
                "`[Smtp] host` / `port` / `from` / `user` / `password` / `domain` / `timeout_ms` / `dry_run`",
                "邮件发送配置（如找回密码验证码）；`dry_run=1` 为调试模式，不真正发信。"
              ]
            ]
          }
        ]
      },
      {
        id: "tls",
        title: "HTTPS、反向代理与 TLS",
        blocks: [
          {
            type: "p",
            text: "生产环境不要直接使用明文 HTTP，有两种做法："
          },
          {
            type: "ul",
            items: [
              "**反向代理（推荐）**：让 Web Server 监听 `127.0.0.1:7080` 或保持 7080 仅内网可达，用 Caddy / Nginx 终止 TLS，并把 `443` 转发到 7080。API、管理后台与 `/ws` 走同一个上游端口；代理需转发 WebSocket Upgrade 头（Caddy 默认支持，Nginx 需 `proxy_http_version 1.1` 与 `Upgrade` / `Connection` 头）。",
              "**Web Server 直接启用 HTTPS**：在 `config.ini` 同时配置 `tls_cert_file` 与 `tls_key_file`（证书需覆盖你使用的域名 / IP），重启服务后通过 `https://<域名>:7080` 访问。客户端 `control_server_url` 也相应改为 `https://`。"
            ]
          },
          {
            type: "code",
            title: "Nginx 反向代理示例",
            lang: "nginx",
            code: `server {
    listen 443 ssl http2;
    server_name web.example.com;
    ssl_certificate     /etc/letsencrypt/live/web.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/web.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:7080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
    }
}`
          },
          {
            type: "p",
            text: "使用 Caddy 时只需 `web.example.com { reverse_proxy 127.0.0.1:7080 }`，Caddy 会自动申请证书并转发 WebSocket。生产环境请使用正式 CA 签发的证书，自签证书仅用于开发或内网测试。"
          }
        ]
      },
      {
        id: "database",
        title: "数据库：SQLite 与 PostgreSQL",
        blocks: [
          {
            type: "ul",
            items: [
              "默认 `database=./taromesh-web.db`（SQLite，位于服务工作目录 `/var/lib/taromesh-web-server/` 下），零配置、单文件，定期备份该文件即可。",
              "改用 PostgreSQL：把 `database` 写成 `postgres://user:password@127.0.0.1:5432/taromesh`（或 `postgresql://`）。数据库需要提前创建，表会由服务自动创建 / 升级。",
              "迁移后请确认 `web-server` 服务用户对数据库和备份目录有读写权限，并在升级前备份。"
            ]
          }
        ]
      },
      {
        id: "ports",
        title: "端口、防火墙与域名",
        blocks: [
          {
            type: "table",
            head: ["端口", "协议", "用途", "建议"],
            rows: [
              ["7080", "TCP", "Web Server HTTP/HTTPS（API、管理后台、`/ws`）", "对客户端与服务端节点开放；或只监听回环并前置反向代理"],
              ["443", "TCP", "反向代理 HTTPS（可选）", "若使用反向代理则对公网开放"],
              ["80", "TCP", "Caddy 自动签发 / HTTP 跳转（可选）", "若使用 Caddy / Let's Encrypt 则对公网开放"],
              ["5432", "TCP", "PostgreSQL（若使用外部数据库）", "仅对 Web Server 所在主机开放"],
              ["25 / 465 / 587", "TCP", "SMTP 发信（若启用邮件功能）", "按邮件服务商要求开放出站"]
            ]
          },
          {
            type: "note",
            tone: "info",
            title: "不要忘记节点侧",
            text: "服务端节点需要能出站访问 Web Server 的 7080（或 443）；客户端需要能访问 Web Server，以及服务端节点的发布 / TURN 端口。HTTPS 下请确保证书链完整，客户端会校验证书。"
          },
          {
            type: "p",
            text: "部署顺序建议：[安装 Web Server](/docs/web-server) → [安装服务端节点](/docs/server) 并把 `control_server_url` 指向这里 → [安装客户端](/docs/clients) 并登录绑定。也可以查看[独立部署概览](/self-host)。"
          }
        ]
      },
      {
        id: "ops",
        title: "日志、备份与升级",
        blocks: [
          {
            type: "code",
            lang: "bash",
            code: `# 服务状态与日志
sudo systemctl status taromesh-web-server
sudo journalctl -u taromesh-web-server -f

# 备份 SQLite（示例）
sudo systemctl stop taromesh-web-server
sudo cp /var/lib/taromesh-web-server/taromesh-web.db /var/backups/taromesh-web-$(date +%F).db
sudo systemctl start taromesh-web-server`
          },
          {
            type: "ul",
            items: [
              "日志里会打印 Server 节点令牌、管理员初始口令等敏感信息，请勿公开贴出日志。",
              "升级：运行新版本的安装包 / 解压后的 `install.sh`，配置与数据目录保持不变；升级前备份数据库与 `/etc/taromesh-web-server/`。",
              "健康检查：`curl -fsS http://127.0.0.1:7080/` 能返回页面即表示服务已启动；排查节点注册时确认服务端节点的 `control_server_url` 与 `user_token`。"
            ]
          },
          {
            type: "cards",
            items: [
              {
                title: "服务端节点安装与配置",
                desc: "clientd + client-web 静态包、HTTP 发布与 TURN 中继。",
                href: "/docs/server",
                icon: "network"
              },
              {
                title: "客户端安装",
                desc: "各平台客户端的下载、安装与 config.ini 位置。",
                href: "/docs/clients",
                icon: "download"
              },
              {
                title: "账号与设备绑定",
                desc: "system_server 令牌、客户端绑定与账号安全。",
                href: "/docs/account",
                icon: "shield"
              },
              {
                title: "独立部署概览",
                desc: "六步完成整套控制面部署。",
                href: "/self-host",
                icon: "globe"
              }
            ]
          }
        ]
      }
    ]
  }
];
