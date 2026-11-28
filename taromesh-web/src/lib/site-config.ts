import type { IconName } from "@/components/icons";

export const SITE = {
  name: "TaroMesh",
  tagline: "自有设备互联 · 远程桌面 · 文件传输",
  repo: process.env.TAROMESH_GITHUB_REPO ?? "taromesh/taromesh",
  year: new Date().getFullYear(),
};

export const NAV = [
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

export type Platform = {
  key: string;
  name: string;
  icon: IconName;
  arch: string;
  format: string;
  kind: "release" | "store";
};

export const PLATFORMS: Platform[] = [
  { key: "windows", name: "Windows", icon: "desktop", arch: "x64 · arm64", format: ".zip / .exe", kind: "release" },
  { key: "linux", name: "Linux", icon: "opensource", arch: "x64 · arm64 · mips", format: ".tar.gz", kind: "release" },
  { key: "macos", name: "macOS", icon: "desktop", arch: "Apple Silicon · Intel", format: ".dmg / .zip", kind: "release" },
  { key: "ios", name: "iOS", icon: "devices", arch: "arm64", format: "App Store", kind: "store" },
  { key: "android", name: "Android", icon: "devices", arch: "arm64 · armv7", format: ".apk", kind: "release" },
  { key: "openwrt", name: "OpenWrt", icon: "network", arch: "aarch64 · mips", format: ".ipk", kind: "release" },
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
