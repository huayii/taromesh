import type { IconName } from "@/components/icons";

export const SITE = {
  name: "TaroMesh",
  tagline: "自有设备互联 · 远程桌面 · 文件传输",
  repo: process.env.TAROMESH_GITHUB_REPO ?? "huayii/taromesh",
  year: new Date().getFullYear(),
};

const DEFAULT_PSB_RECORD = "津公网安备12011202001333号";
const PSB_RECORD = (process.env.NEXT_PUBLIC_PSB_RECORD || DEFAULT_PSB_RECORD).trim();

/** 中国大陆 ICP / 公安联网备案信息（中文页面展示）。 */
export const FILING = {
  /** 网站备案号（taromesh.com）。 */
  websiteIcp: "津ICP备2026020180号-1",
  /** App 备案号（Android / iOS / 桌面客户端）。 */
  appIcp: "津ICP备2026020180号-2A",
  /** 工信部备案查询入口。 */
  miitUrl: "https://beian.miit.gov.cn/",
  /** 公安联网备案号（可用 NEXT_PUBLIC_PSB_RECORD 覆盖）。 */
  psbRecord: PSB_RECORD,
  /** 全国互联网安全管理服务平台备案查询入口。 */
  psbQueryUrl: "https://beian.mps.gov.cn/#/query/webSearch",
};

export function psbFilingUrl(record: string = PSB_RECORD): string {
  const code = record.replace(/\D/g, "");
  return code ? `${FILING.psbQueryUrl}?code=${code}` : FILING.psbQueryUrl;
}

export const NAV = [
  { href: "/docs", label: "文档" },
  { href: "/features", label: "功能" },
  { href: "/download", label: "下载" },
  { href: "/self-host", label: "独立部署" },
  { href: "/pricing", label: "软件授权" },
  { href: "/support", label: "技术支持" },
];

export function githubBase(repo: string): string {
  return `https://github.com/${repo}`;
}

export function githubReleaseUrl(repo: string): string {
  return `${githubBase(repo)}/releases/latest`;
}

export type Feature = {
  icon: IconName;
  title: string;
  desc: string;
  tags: string[];
};

export const FEATURES: Feature[] = [
  {
    icon: "network",
    title: "自有设备互联",
    desc: "基于 WireGuard 的加密设备互联，自动分配虚拟 IP，用一个 9 位 ID 加密码让自有设备即刻互通。",
    tags: ["WireGuard", "Mesh", "虚拟 IP"],
  },
  {
    icon: "desktop",
    title: "远程桌面",
    desc: "自研低延迟远程桌面通道，清晰优先 / 流畅优先自由切换，支持 H.264 硬件编解码。",
    tags: ["RDP", "H.264", "硬解"],
  },
  {
    icon: "tunnel",
    title: "远程访问内网服务",
    desc: "没有公网 IP 也能安全访问自有设备上的内网服务：P2P 直连优先，TURN 中继自动兜底。",
    tags: ["P2P", "TURN", "NAT"],
  },
  {
    icon: "files",
    title: "文件传输与剪贴板",
    desc: "远程会话内双向文件传输与剪贴板互通，独立通道，不抢设备互联与画面带宽。",
    tags: ["文件传输", "剪贴板", "独立通道"],
  },
  {
    icon: "devices",
    title: "全平台覆盖",
    desc: "一个账号打通 Windows / Linux / macOS / iOS / Android / OpenWrt。",
    tags: ["6 平台", "一个账号"],
  },
  {
    icon: "shield",
    title: "开源 · 可离线部署",
    desc: "控制面、HTTP / TURN 服务与客户端全部开源；可部署到你自己的服务器或完全离线环境，自行配置。",
    tags: ["开源", "自托管", "离线部署"],
  },
];

export const STEPS = [
  { title: "注册并创建设备", desc: "注册账号后在控制台创建设备，拿到一个 9 位设备互联 ID。" },
  { title: "在各设备登录", desc: "在每台设备的 config.ini 填入账号 token，重启服务即完成绑定。" },
  { title: "开始安全访问", desc: "设备自动建立加密连接，输入 ID 与密码即可远程桌面、传输文件、访问内网服务。" },
];

/** 当前官网展示的发布版本（与 GitHub Release 的制品文件名保持一致）。 */
export const RELEASE_VERSION = "0.2.0";

/** 某个 Release 制品的直链（跟随 latest release）。 */
export function githubDownloadUrl(repo: string, asset: string): string {
  return `${githubBase(repo)}/releases/latest/download/${asset}`;
}

/** 某个 Release 制品的固定版本直链（用于排查 / 历史版本引用）。 */
export function githubVersionedAssetUrl(repo: string, version: string, asset: string): string {
  return `${githubBase(repo)}/releases/download/v${version}/${asset}`;
}

export type DownloadVariant =
  | "installer"
  | "portable"
  | "run"
  | "zip"
  | "dmg"
  | "apk"
  | "releases"
  | "store";

export type PlatformDownload = {
  /** 显示用的版本 / 架构标签（如 x64、x86_64、universal）。 */
  arch?: string;
  /** 归一化架构键，用于从首页推荐时匹配当前浏览器平台。 */
  archKey?: "x86_64" | "aarch64" | "universal";
  variant: DownloadVariant;
  format: string;
  /** Release 制品文件名；与 href 二选一。 */
  asset?: string;
  href?: string;
  /** App Store 等尚未上架的占位链接。 */
  soon?: boolean;
  /**
   * 对应的自动更新制品（platform/arch）。只有命中的条目才可能在 EdgeOne
   * 国内节点走 web-server 本地下载；其它安装包仍走 GitHub Release。
   */
  update?: { platform: "windows" | "linux" | "macos" | "android"; arch: string };
};

export type Platform = {
  key: "windows" | "linux" | "macos" | "ios" | "android" | "openwrt";
  name: string;
  icon: IconName;
  arch: string;
  format: string;
  /** 对应的安装说明章节。 */
  docsHref: string;
  downloads: PlatformDownload[];
};

/**
 * 客户端下载清单。
 *
 * - 桌面客户端带远程桌面（glibc 动态链接），服务端请用 SERVER_PRODUCTS；
 * - 服务端节点 / Web Server 仅提供 Linux amd64(x86_64) / arm64(aarch64)；
 * - iOS 尚未上架，App Store 链接是占位。
 */
export const PLATFORMS: Platform[] = [
  {
    key: "windows",
    name: "Windows",
    icon: "desktop",
    arch: "x64 · arm64",
    format: ".exe / .zip",
    docsHref: "/docs/clients#windows",
    downloads: [
      { variant: "installer", arch: "x64", archKey: "x86_64", format: ".exe", asset: `TaroMesh-Setup-${RELEASE_VERSION}-x64.exe` },
      { variant: "installer", arch: "arm64", archKey: "aarch64", format: ".exe", asset: `TaroMesh-Setup-${RELEASE_VERSION}-arm64.exe` },
      { variant: "portable", arch: "x64", archKey: "x86_64", format: ".zip", asset: `TaroMesh-${RELEASE_VERSION}-x64.zip`, update: { platform: "windows", arch: "x86_64" } },
      { variant: "portable", arch: "arm64", archKey: "aarch64", format: ".zip", asset: `TaroMesh-${RELEASE_VERSION}-arm64.zip`, update: { platform: "windows", arch: "aarch64" } },
    ],
  },
  {
    key: "linux",
    name: "Linux",
    icon: "opensource",
    arch: "x86_64 · aarch64",
    format: ".run / .zip",
    docsHref: "/docs/clients#linux",
    downloads: [
      { variant: "run", arch: "x86_64", archKey: "x86_64", format: ".run", asset: `taromesh-desktop-${RELEASE_VERSION}-linux-x86_64.run` },
      { variant: "run", arch: "aarch64", archKey: "aarch64", format: ".run", asset: `taromesh-desktop-${RELEASE_VERSION}-linux-aarch64.run` },
      { variant: "zip", arch: "x86_64", archKey: "x86_64", format: ".zip", asset: `taromesh-desktop-${RELEASE_VERSION}-linux-x86_64.zip`, update: { platform: "linux", arch: "x86_64" } },
      { variant: "zip", arch: "aarch64", archKey: "aarch64", format: ".zip", asset: `taromesh-desktop-${RELEASE_VERSION}-linux-aarch64.zip`, update: { platform: "linux", arch: "aarch64" } },
    ],
  },
  {
    key: "openwrt",
    name: "OpenWrt",
    icon: "network",
    arch: "x86_64 · aarch64 · mipsel",
    format: ".ipk",
    docsHref: "/docs/clients#openwrt",
    downloads: [{ variant: "releases", format: ".ipk" }],
  },
  {
    key: "android",
    name: "Android",
    icon: "devices",
    arch: "universal · Android 8+",
    format: ".apk",
    docsHref: "/docs/clients#android",
    downloads: [
      { variant: "apk", arch: "universal", archKey: "universal", format: ".apk", asset: `taromesh-android-release-universal-${RELEASE_VERSION}.apk`, update: { platform: "android", arch: "" } },
    ],
  },
  {
    key: "ios",
    name: "iOS",
    icon: "devices",
    arch: "iOS 15+ · arm64",
    format: "App Store",
    docsHref: "/docs/clients#ios",
    downloads: [
      { variant: "store", format: "App Store", href: "https://apps.apple.com/app/taromesh", soon: true },
    ],
  },
  {
    key: "macos",
    name: "macOS",
    icon: "desktop",
    arch: "Apple Silicon · Intel x86_64",
    format: ".dmg / .zip",
    docsHref: "/docs/clients",
    downloads: [
      { variant: "dmg", arch: "Apple Silicon", archKey: "aarch64", format: ".dmg", asset: `taromesh-macos-${RELEASE_VERSION}.dmg` },
      { variant: "portable", arch: "Apple Silicon", archKey: "aarch64", format: ".zip", asset: `taromesh-macos-${RELEASE_VERSION}.zip`, update: { platform: "macos", arch: "aarch64" } },
      { variant: "dmg", arch: "Intel x86_64", archKey: "x86_64", format: ".dmg", asset: `taromesh-macos-${RELEASE_VERSION}-x86_64.dmg` },
      { variant: "portable", arch: "Intel x86_64", archKey: "x86_64", format: ".zip", asset: `taromesh-macos-${RELEASE_VERSION}-x86_64.zip`, update: { platform: "macos", arch: "x86_64" } },
    ],
  },
];

export type ServerProduct = {
  key: "webServer" | "serverNode";
  icon: IconName;
  docsHref: string;
  arch: { label: string; arch: "x86_64" | "aarch64"; runAsset: string; zipAsset: string }[];
};

/** 服务端（自托管）下载清单：仅 Linux，musl 静态，amd64 / arm64。 */
export const SERVER_PRODUCTS: ServerProduct[] = [
  {
    key: "webServer",
    icon: "globe",
    docsHref: "/docs/web-server",
    arch: [
      {
        label: "x86_64 (amd64)",
        arch: "x86_64",
        runAsset: `taromesh-web-server-${RELEASE_VERSION}-linux-x86_64.run`,
        zipAsset: `taromesh-web-server-${RELEASE_VERSION}-linux-x86_64.zip`,
      },
      {
        label: "aarch64 (arm64)",
        arch: "aarch64",
        runAsset: `taromesh-web-server-${RELEASE_VERSION}-linux-aarch64.run`,
        zipAsset: `taromesh-web-server-${RELEASE_VERSION}-linux-aarch64.zip`,
      },
    ],
  },
  {
    key: "serverNode",
    icon: "network",
    docsHref: "/docs/server",
    arch: [
      {
        label: "x86_64 (amd64)",
        arch: "x86_64",
        runAsset: `taromesh-server-${RELEASE_VERSION}-linux-x86_64.run`,
        zipAsset: `taromesh-server-${RELEASE_VERSION}-linux-x86_64.zip`,
      },
      {
        label: "aarch64 (arm64)",
        arch: "aarch64",
        runAsset: `taromesh-server-${RELEASE_VERSION}-linux-aarch64.run`,
        zipAsset: `taromesh-server-${RELEASE_VERSION}-linux-aarch64.zip`,
      },
    ],
  },
];

export type Plan = {
  key: string;
  name: string;
  blurb: string;
  price: string;
  unit: string;
  badge?: string;
  highlight?: boolean;
  features: string[];
  cta: string;
  ctaHref: string;
};

export const PLANS: Plan[] = [
  {
    key: "vip",
    name: "VIP 增值服务",
    blurb: "可选的软件授权与社区增值能力。",
    price: "¥199",
    unit: "/ 年",
    badge: "可选增值",
    highlight: true,
    features: [
      "自定义 STUN / TURN 中继服务器",
      "自定义软件名称与 Logo（PNG/JPEG，≤2MB）",
      "自定义支持邮箱 / 电话 / 介绍文案",
      "审计日志与保留策略",
      "更高配额：设备 / 连接 / 发布端口",
      "优先技术支持",
    ],
    cta: "申请 VIP",
    ctaHref: "/dashboard/billing?plan=vip",
  },
  {
    key: "deploy",
    name: "独立部署技术支持",
    blurb: "把整套控制面部署到你自己的基础设施。",
    price: "¥1999",
    unit: "/ 次",
    features: [
      "控制面一键私有化部署（web-server + 服务端 HTTP / TURN，无需 Signal）",
      "自定义域名 + 自动 TLS 证书",
      "专属品牌化（名称 / Logo / 联系方式）",
      "专属 STUN / TURN 中继",
      "管理后台账号交付",
      "部署文档与售后支持",
    ],
    cta: "咨询部署",
    ctaHref: "/dashboard/billing?plan=deploy",
  },
];
