/**
 * 站点多语言：中文 / 英文。
 *
 * 选择规则（与需求一致）：
 * 1. 用户手动切换过 → `taromesh_lang` Cookie；
 * 2. 否则按浏览器 `Accept-Language` 的 q 权重，命中 zh* → 中文、en* → 英文；
 * 3. 都没有匹配 → 英文（兜底）。
 */
export type Locale = "zh" | "en";

export const LOCALE_COOKIE = "taromesh_lang";

export function normalizeLocale(value: string | null | undefined): Locale | null {
  const v = (value ?? "").trim().toLowerCase();
  if (!v) return null;
  if (v.startsWith("zh")) return "zh";
  if (v.startsWith("en")) return "en";
  return null;
}

/** 解析 `Accept-Language`，按 q 值从高到低取第一个可识别的语言。 */
export function pickLocale(acceptLanguage: string | null | undefined): Locale {
  const raw = (acceptLanguage ?? "").trim();
  if (!raw) return "en";
  const entries = raw
    .split(",")
    .map((part, index) => {
      const [tag, ...params] = part.trim().split(";");
      let q = 1;
      for (const param of params) {
        const [key, value] = param.trim().split("=");
        if (key === "q") {
          const parsed = Number(value);
          if (Number.isFinite(parsed)) q = parsed;
        }
      }
      return { tag: tag.trim().toLowerCase(), q, index };
    })
    .filter((entry) => entry.tag.length > 0)
    .sort((a, b) => (b.q === a.q ? a.index - b.index : b.q - a.q));
  for (const entry of entries) {
    const locale = normalizeLocale(entry.tag);
    if (locale) return locale;
  }
  return "en";
}

export const HTML_LANG: Record<Locale, string> = {
  zh: "zh-CN",
  en: "en",
};

const zh = {
  meta: {
    title: "TaroMesh · 远程访问 · 远程桌面 · 文件传输",
    description:
      "TaroMesh 是开源、安全的远程访问工具：帮助用户安全访问自有设备与内网资源，提供跨平台远程桌面、文件传输与端到端加密；支持自行部署，也可在离线环境中运行。",
  },
  nav: {
    features: "功能",
    download: "下载",
    selfHost: "独立部署",
    vip: "VIP",
    support: "技术支持",
    pricing: "软件授权",
    donate: "捐赠",
    login: "登录",
    start: "免费开始",
    dashboard: "控制台",
    menu: "打开菜单",
    language: "语言",
    themeLight: "切换到蓝白主题",
    themeDark: "切换到深色主题",
  },
  common: {
    free: "免费",
    openSource: "开源",
    download: "立即下载",
    learnMore: "了解更多",
    backHome: "返回首页",
  },
  footer: {
    desc: "开源、安全的远程访问工具：自有设备互联、远程桌面与文件传输，端到端加密，支持自行部署与离线运行。",
    product: "产品",
    account: "账号",
    resources: "资源",
    docs: "文档",
    status: "服务状态",
    donate: "捐赠",
    register: "注册",
    console: "控制台",
    rights: "保留所有权利。",
    open: "开源 · 端到端加密 · 可自托管 / 离线部署",
  },
  home: {
    badge: "全开源 · 端到端加密 · 开箱即用",
    title1: "安全访问你的",
    title2: "自有设备与内网资源",
    desc: "TaroMesh 帮助你在任意网络下安全访问自己的电脑与内网服务：自有设备互联、低延迟远程桌面、双向文件传输。端到端加密、传输速度快、开箱即用；全部代码开源，可自行部署，也可在离线环境中运行。",
    ctaDownload: "下载客户端",
    ctaSelfHost: "独立部署指南",
    stats: [
      { value: "E2EE", label: "端到端加密" },
      { value: "6", label: "全平台覆盖" },
      { value: "9 位", label: "设备互联 ID" },
      { value: "0 配置", label: "开箱即用" },
    ],
    highlightsEyebrow: "技术特色",
    highlightsTitle: "安全、快速、开箱即用",
    highlightsDesc: "协议与实现都围绕「安全访问自有设备」设计，在安全与传输效率之间取得平衡。",
    highlights: [
      {
        title: "端到端加密",
        desc: "WireGuard 加密通道，控制通道与控制面独立鉴权；设备之间优先直连，直连不可用时才走加密中继，数据不落第三方。",
      },
      {
        title: "传输速度快",
        desc: "数据面按包 / 帧处理，不做同步磁盘 I/O；设备互联与远程桌面通道相互独立，P2P 直连优先并自动选择最优路径。",
      },
      {
        title: "开箱即用",
        desc: "一个 9 位 ID 加密码即可连接设备；Windows / Linux / macOS / iOS / Android / OpenWrt 全平台，无需公网 IP 与端口映射。",
      },
      {
        title: "全开源 · 可离线部署",
        desc: "控制面、HTTP / TURN 服务与客户端全部开源。可部署到你自己的服务器，甚至完全离线运行，自行配置、自主可控。",
      },
    ],
    featuresEyebrow: "核心能力",
    featuresTitle: "自有设备互联、远程桌面与文件传输",
    featuresDesc: "所有能力都围绕「安全访问你自己的设备」设计，收进同一个客户端。",
    stepsEyebrow: "三步上手",
    stepsTitle: "几分钟，连上你的设备",
    stepsDesc: "无需公网 IP、无需端口映射，注册后即可开始。",
    downloadEyebrow: "下载",
    downloadTitle: "所有平台，一个账号打通",
    downloadDesc: "选择你的设备，下载对应安装包。",
    finalTitle: "现在就连上你的设备",
    finalDesc: "免费注册，几分钟完成第一次安全远程访问。",
    finalRegister: "免费注册",
    finalDownload: "先下载体验",
  },
  featuresPage: {
    title: "功能",
    description:
      "TaroMesh 是开源远程访问工具：自有设备互联、远程桌面、文件传输与剪贴板互通、端到端加密、全平台覆盖，可自托管与离线部署。",
    eyebrow: "功能总览",
    heading: "为安全访问自有设备而设计",
    desc: "无论设备在 NAT 后、在异地机房，还是在移动网络，都能安全、稳定地访问。",
    highlights: [
      {
        title: "低延迟数据面",
        desc: "设备互联与远程桌面通道相互独立，底层复用 QUIC / WebSocket 隧道，逐包路径不做同步磁盘 I/O。",
      },
      {
        title: "默认加密",
        desc: "WireGuard 端到端加密，控制通道与控制面走独立鉴权通道，peer 用 HMAC 签名证明来源。",
      },
      {
        title: "自动择优路径",
        desc: "P2P 直连优先，直连不可用时自动回退到 TURN 中继，并自动选择就近接入节点。",
      },
    ],
    cta: "下载体验",
  },
  downloadPage: {
    title: "下载",
    description:
      "下载 TaroMesh 桌面端、移动端与路由器端安装包：Windows / Linux / macOS / iOS / Android / OpenWrt。",
    eyebrow: "下载",
    heading: "选择你的平台",
    desc: "所有平台共享同一个账号与设备互联体系。社区版可免费下载使用。",
    notes: [
      "桌面端（Windows / Linux / macOS）内置更新通道，升级时保留你的配置；离线部署可关闭自动更新。",
      "安装包由 CI 构建并通过 SHA-256 完整性校验。",
      "iOS 版通过 App Store 分发；Android 版支持 APK 侧载安装。",
    ],
    format: "安装包格式",
    go: "前往下载",
    store: "App Store",
    selfHost: "独立部署：下载 web-server 与服务端（HTTP / TURN）→",
  },
  featureItems: [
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
  ],
  steps: [
    { title: "注册并创建设备", desc: "注册账号后在控制台创建设备，拿到一个 9 位设备互联 ID。" },
    { title: "在各设备登录", desc: "在每台设备的 config.ini 填入账号 token，重启服务即完成绑定。" },
    { title: "开始安全访问", desc: "设备自动建立加密连接，输入 ID 与密码即可远程桌面、传输文件、访问内网服务。" },
  ],
  selfHost: {
    title: "独立部署",
    description:
      "把整套控制面部署到你自己的服务器或内网环境：web-server、服务端（HTTP / TURN）与客户端全部开源。独立部署版客户端直接连接 web-server，不需要单独的 Signal 服务（Signal 仅社区版分布式部署使用），支持离线运行，数据完全掌握在自己手里。",
    eyebrow: "独立部署",
    heading: "自行部署、自行配置",
    desc: "适合对数据主权、网络可达性和品牌有要求的团队。只需 web-server、一个服务端节点和客户端；支持公网 VPS，也支持完全内网 / 离线环境。按下面的步骤，一台服务器就能跑起来。",
    steps: [
      {
        title: "准备服务器与域名",
        desc: "1 核 2G 起步的 Linux 服务器（Debian / Ubuntu 均可），准备一个域名并解析到这台机器。",
      },
      {
        title: "配置防火墙与端口",
        desc: "放行 7080（web-server，含 /ws 控制通道）、80 / 443（HTTP / HTTPS 发布入口）、3478/tcp+udp（TURN）以及你计划使用的发布端口范围。",
      },
      {
        title: "下载并启动 web-server",
        desc: "从发布页下载对应架构的 web-server，按 config.ini 模板填写域名、TLS 与数据库路径后启动。Web Server 自带 /ws 控制通道，无需另外部署 Signal。",
      },
      {
        title: "部署服务端（HTTP / TURN）",
        desc: "下载 client-gui 服务器版，把 [Service] mode 设为 server，按需开启 [Http] 泛域名发布与 [Turn] 中继，填入账号 Token 完成注册。",
      },
      {
        title: "安装客户端",
        desc: "普通设备下载客户端，把 [Service] control_server_url 填成 https://你的域名:7080，填入账号 Token，即可接入你的控制面。",
      },
      {
        title: "完成接入",
        desc: "客户端直连你的 Web Server（API + /ws），设备间自动建立加密连接；全程不需要独立 Signal 服务。",
      },
    ],
    notesTitle: "部署要点",
    notes: [
      "Signal 服务仅社区版进行分布式部署时才需要。独立部署版客户端直接连接 web-server，只需把 [Service] control_server_url 配置为你部署的 web-server 地址；API 与 WebSocket 都直连该地址。",
      "自动更新入口默认指向官方 taromesh-web（https://www.taromesh.com），由它转发到你的 web-server；也可在 config.ini 覆盖。",
      "完全内网 / 离线环境可关闭自动更新，只需保证客户端能访问你的控制面与中继。",
      "建议用 Caddy / Nginx 前置 HTTPS 并自动签发证书，暴露 7080。",
      "生产环境请修改默认管理员口令，并定期备份 web-server 的 SQLite 数据库。",
    ],
    supportTitle: "技术支持（可选）",
    supportDesc: "希望更快上线，或需要生产环境保障？可购买独立部署技术支持，一次交付。",
    supportPrice: "¥1999 / 次",
    supportItems: [
      "web-server + 服务端（HTTP / TURN）部署与联调",
      "域名与自动 TLS 证书配置",
      "客户端参数配置与远程验收",
      "部署文档与售后支持",
    ],
    supportCta: "查看技术支持",
    ctaSupport: "需要协助？购买技术支持",
    ctaDownload: "下载 web-server、服务端与客户端",
  },
  vipPage: {
    title: "VIP 增值服务",
    description: "VIP 是社区增值服务：品牌定制、自定义中继、审计日志与更高配额；核心远程访问功能永久免费开源。",
    eyebrow: "软件授权 · 社区增值服务",
    heading: "为团队与品牌提供的增值能力",
    desc: "自有设备互联、远程桌面与文件传输等核心功能开源免费；VIP 面向需要自定义品牌、专属中继与更高配额的团队。",
    price: "¥199",
    unit: "/ 年",
    features: [
      "自定义软件名称与 Logo（PNG/JPEG，≤2MB）",
      "自定义支持邮箱 / 电话 / 介绍文案",
      "自定义 STUN / TURN 中继服务器",
      "审计日志与保留策略",
      "更高配额：设备 / 连接 / 发布端口",
      "优先技术支持",
    ],
    cta: "申请 VIP",
    ctaLogin: "登录后申请 VIP",
    faqTitle: "常见问题",
    faq: [
      { q: "免费版够用吗？", a: "自有设备互联、远程桌面、文件传输等核心功能在免费版即可使用，适合个人日常。" },
      { q: "VIP 是必须购买的吗？", a: "不是。VIP 是可选的软件增值服务，只影响品牌定制、中继、审计与配额，不影响基础远程访问。" },
      { q: "VIP 到期后会怎样？", a: "到期后自动回到社区版，自定义品牌与中继恢复为系统默认；续费即恢复。" },
      { q: "支持哪些支付方式？", a: "国内支持支付宝 / 微信（ZPay 聚合），海外支持 PayPal。" },
    ],
  },
  supportPage: {
    title: "技术支持与独立部署服务",
    description: "独立部署交付、迁移协助与优先技术支持，按次或按年提供。",
    eyebrow: "技术支持",
    heading: "把部署与运维交给我们",
    desc: "如果你希望更快上线，或需要生产环境的稳定性保障，可以选择下面的服务。软件授权与增值服务见定价页。",
    packages: [
      {
        name: "独立部署支持",
        price: "¥1999 / 次",
        desc: "一次交付，把完整控制面部署到你的 VPS / 机房。",
        features: [
          "web-server + 服务端（HTTP / TURN）部署与联调",
          "域名与自动 TLS 证书配置",
          "客户端服务器版参数配置与验证",
          "部署文档与一次远程验收",
        ],
      },
      {
        name: "优先技术支持",
        price: "随 VIP 提供",
        desc: "生产环境问题的优先响应与升级协助。",
        features: [
          "工单优先响应",
          "升级/迁移方案评审",
          "故障排查与日志分析",
          "新版本兼容性提示",
        ],
      },
    ],
    contactTitle: "联系我们",
    contactDesc: "购买前可以先沟通需求；也可以直接创建订单并在备注里说明场景。",
    ctaBuy: "购买部署支持",
    ctaContact: "邮件咨询",
    viewLicense: "查看软件授权与增值服务 →",
  },
  pricingPage: {
    title: "软件授权与增值服务",
    description: "核心功能开源免费；付费项仅为软件授权（VIP 增值服务）与可选的技术支持 / 独立部署服务。",
    eyebrow: "软件授权",
    heading: "为增值服务付费，而不是为基础访问付费",
    desc: "基础远程访问功能永久免费开源。可按需选择 VIP 增值服务，或购买独立部署技术支持。所有价格均为人民币含税价。",
    freeTitle: "社区版 · 永久免费开源",
    freeDesc: "自有设备互联、远程桌面、文件传输与端到端加密全部免费，代码公开可审计，支持自行部署与离线运行。",
    freeCta: "下载社区版",
    licenseLabel: "软件授权 / 社区增值服务",
    supportLabel: "技术支持 / 独立部署",
    faqTitle: "常见问题",
    faq: [
      { q: "免费版够用吗？", a: "自有设备互联、远程桌面、文件传输等核心功能在免费版即可使用，适合个人日常。" },
      { q: "付费项具体是什么？", a: "付费项只有两类：可选的 VIP 软件授权（品牌定制、专属中继、审计与更高配额）和可选的独立部署技术支持。" },
      { q: "VIP 到期后自定义会失效吗？", a: "到期后账号自动回到社区版，自定义品牌与中继恢复为系统默认；续费即恢复。" },
      { q: "独立部署支持包含什么？", a: "包含把完整控制面部署到你自有基础设施、域名与自动 TLS、专属品牌化、专属中继，以及交付与售后。" },
      { q: "支持哪些支付方式？", a: "国内支付宝 / 微信（ZPay 聚合），海外 PayPal。" },
    ],
  },
  auth: {
    loginTitle: "登录控制台",
    loginSubtitle: "使用 Web Server 账号管理设备、增值服务与品牌设置。",
    registerTitle: "创建账号",
    registerSubtitle: "注册后即可下载客户端并开始安全远程访问。",
    account: "账号",
    accountPlaceholder: "你的账号",
    password: "口令",
    passwordPlaceholder: "至少 6 位",
    email: "邮箱",
    emailPlaceholder: "you@example.com",
    phone: "电话（可选）",
    phonePlaceholder: "手机号",
    login: "登录",
    loggingIn: "登录中…",
    register: "注册",
    registering: "注册中…",
    noAccount: "还没有账号？",
    hasAccount: "已有账号？",
    goRegister: "免费注册",
    goLogin: "去登录",
    loginFailed: "登录失败",
    registerFailed: "注册失败",
    networkError: "网络错误，请重试",
    brandTitle1: "安全访问你的",
    brandTitle2: "自有设备与内网资源",
    brandDesc: "登录后管理你的设备、增值服务与品牌定制。控制台与客户端共用同一个 Web Server 账号体系。",
    points: [
      { title: "9 位 ID 设备互联", text: "输入设备 ID 与密码即可建立加密连接。" },
      { title: "低延迟远程桌面", text: "Windows / Linux / macOS 互控，文件与剪贴板一并带走。" },
      { title: "端到端加密", text: "P2P 直连优先，TURN 中继兜底，数据不落第三方。" },
    ],
    terms: "继续即表示你同意 TaroMesh 的服务条款与隐私政策。",
  },
  dashboard: {
    nav: [
      { href: "/dashboard", label: "我的设备", hint: "设备与在线状态" },
      { href: "/dashboard/network", label: "网络设置", hint: "中继 / STUN" },
      { href: "/dashboard/billing", label: "增值服务 / 账单", hint: "授权与订单" },
      { href: "/dashboard/branding", label: "品牌定制", hint: "名称与图标" },
      { href: "/dashboard/audit", label: "审计日志", hint: "操作记录" },
    ],
    logout: "退出",
    logoutFull: "退出登录",
    backSite: "返回官网",
    vipBannerTitle: "申请 VIP 增值服务",
    vipBannerDesc: "解锁自定义品牌、专属中继、审计日志与更高配额；核心远程访问功能始终免费开源。",
    vipBannerCta: "申请 VIP",
    networkTitle: "网络设置",
    networkDesc: "自定义 STUN / TURN 中继服务器。",
    brandingTitle: "品牌定制",
    brandingDesc: "自定义软件名称、Logo 与联系方式，「关于」页会展示这些信息。",
    auditTitle: "审计日志",
    auditDesc: "查看你名下设备的安全事件与操作记录。",
    auditVipTitle: "审计日志（VIP 增值服务）",
    auditVipDesc: "审计日志会记录你名下设备的上线、下线、配置变更与异常事件，并支持保留策略。该能力依赖控制面开启审计存储；接口启用后，这里将展示可筛选的事件列表。",
    auditNote: "当前版本尚未开放账号维度的审计查询接口，管理员仍可在管理后台查看全量审计日志。",
    unknown: "未知错误",
    upgradeTitle: "{feature} 属于 VIP 增值服务",
    upgradeDesc: "申请 VIP 即可解锁品牌定制、STUN / TURN 中继与更高配额。核心远程访问功能不受影响。",
    upgradeCta: "申请 VIP",
    nodesTitle: "我的设备",
    nodesDesc: "管理账号下的设备，查看在线状态与最近在线时间。",
    readFailed: "读取失败",
  },
  donate: {
    title: "捐赠",
    description: "TaroMesh 是开源项目。如果它帮到了你，欢迎请开发者喝杯咖啡。",
    alipayTitle: "支付宝（国内）",
    alipayAccount: "billing@example.com",
    paypalTitle: "PayPal（海外）",
    paypalAccount: "billing@example.com",
    paypalLink: "打开 PayPal 捐赠页",
    note: "捐赠完全自愿，不影响任何功能的使用。",
  },
  billing: {
    title: "增值服务 / 账单",
    desc: "选择软件授权或技术支持服务并完成支付。国内支持支付宝 / 微信，海外支持 PayPal。",
    vipPlan: "VIP 增值服务（1 年）",
    vipDesc: "自定义品牌、STUN / TURN、审计与更高配额；核心远程访问功能保持免费。",
    deployPlan: "独立部署技术支持",
    deployDesc: "把完整控制面部署到你自己的基础设施，含交付与售后。",
    payMethod: "支付方式",
    alipay: "支付宝",
    wxpay: "微信支付",
    paypal: "PayPal",
    create: "生成支付链接",
    creating: "正在下单…",
    orderId: "订单号",
    status: "状态",
    paid: "已支付",
    pending: "等待支付",
    reopen: "重新打开支付页",
    pollHint: "支付完成后本页会自动刷新订单状态。",
    paypalHint: "PayPal 为人工核对订单：支付后请把订单号发到支持邮箱。",
  },
};

const en: typeof zh = {
  meta: {
    title: "TaroMesh · Remote access · Remote desktop · File transfer",
    description:
      "TaroMesh is an open-source, secure remote access tool: access your own devices and intranet resources safely, with cross-platform remote desktop, file transfer and end-to-end encryption. Self-host it, or run it fully offline.",
  },
  nav: {
    features: "Features",
    download: "Download",
    selfHost: "Self-host",
    vip: "VIP",
    support: "Support",
    pricing: "Licensing",
    donate: "Donate",
    login: "Log in",
    start: "Get started",
    dashboard: "Dashboard",
    menu: "Open menu",
    language: "Language",
    themeLight: "Switch to blue-white theme",
    themeDark: "Switch to dark theme",
  },
  common: {
    free: "Free",
    openSource: "Open source",
    download: "Download",
    learnMore: "Learn more",
    backHome: "Back home",
  },
  footer: {
    desc: "Open-source, secure remote access: connect your own devices, control desktops and transfer files over end-to-end encryption — self-hosted or fully offline.",
    product: "Product",
    account: "Account",
    resources: "Resources",
    docs: "Docs",
    status: "Status",
    donate: "Donate",
    register: "Register",
    console: "Dashboard",
    rights: "All rights reserved.",
    open: "Open source · End-to-end encrypted · Self-hosted / offline ready",
  },
  home: {
    badge: "Fully open source · End-to-end encrypted · Ready to use",
    title1: "Secure access to your",
    title2: "own devices and intranet",
    desc: "TaroMesh helps you securely reach your own computers and intranet services from any network: device interconnection, low-latency remote desktop and two-way file transfer. End-to-end encrypted, fast and ready to use — fully open source, self-hostable, and able to run fully offline.",
    ctaDownload: "Download client",
    ctaSelfHost: "Self-host guide",
    stats: [
      { value: "E2EE", label: "End-to-end encrypted" },
      { value: "6", label: "Platforms" },
      { value: "9-digit", label: "Device ID" },
      { value: "0 config", label: "Ready to use" },
    ],
    highlightsEyebrow: "Technical highlights",
    highlightsTitle: "Secure, fast, ready to use",
    highlightsDesc: "The protocol and implementation are built around secure access to your own devices, balancing security with transfer efficiency.",
    highlights: [
      {
        title: "End-to-end encryption",
        desc: "WireGuard-encrypted channels with separately authenticated control channels and control planes. Devices connect directly whenever possible, falling back to an encrypted relay only when needed.",
      },
      {
        title: "Fast transfer",
        desc: "The data plane handles packets and frames without synchronous disk I/O. Device interconnection and remote desktop use independent channels, prefer direct P2P and pick the best path automatically.",
      },
      {
        title: "Ready to use",
        desc: "Connect a device with a 9-digit ID and password. Available for Windows / Linux / macOS / iOS / Android / OpenWrt — no public IP or port forwarding required.",
      },
      {
        title: "Open source · Offline ready",
        desc: "Control plane, HTTP / TURN service and clients are fully open source. Deploy on your own server or run completely offline, configured by you and under your control.",
      },
    ],
    featuresEyebrow: "Core capabilities",
    featuresTitle: "Device interconnection, remote desktop and file transfer",
    featuresDesc: "Everything is designed around securely accessing your own devices, all in one client.",
    stepsEyebrow: "Three steps",
    stepsTitle: "Connect your devices in minutes",
    stepsDesc: "No public IP, no port forwarding. Register and go.",
    downloadEyebrow: "Download",
    downloadTitle: "Every platform, one account",
    downloadDesc: "Pick your device and download the package.",
    finalTitle: "Connect to your devices now",
    finalDesc: "Register for free and complete your first secure remote access session in minutes.",
    finalRegister: "Create free account",
    finalDownload: "Try it first",
  },
  featuresPage: {
    title: "Features",
    description:
      "TaroMesh is an open-source remote access tool: device interconnection, remote desktop, file and clipboard transfer, end-to-end encryption and cross-platform clients — self-hostable and offline ready.",
    eyebrow: "Features",
    heading: "Built for secure access to your own devices",
    desc: "Whether devices sit behind NAT, in a remote data center or on mobile networks, you can access them securely.",
    highlights: [
      {
        title: "Low-latency data plane",
        desc: "Device interconnection and remote desktop use independent channels over QUIC / WebSocket tunnels; the per-packet path does no synchronous disk I/O.",
      },
      {
        title: "Encrypted by default",
        desc: "WireGuard end-to-end encryption, separate authenticated control channels, and HMAC-signed peer identities.",
      },
      {
        title: "Automatic best path",
        desc: "Prefers direct P2P, falls back to TURN relay automatically when direct connection fails, and picks a nearby entry point automatically.",
      },
    ],
    cta: "Try it now",
  },
  downloadPage: {
    title: "Download",
    description:
      "Download TaroMesh for desktop, mobile and routers: Windows / Linux / macOS / iOS / Android / OpenWrt.",
    eyebrow: "Download",
    heading: "Choose your platform",
    desc: "Every platform shares the same account and device interconnection. The community edition is free to download.",
    notes: [
      "Desktop builds (Windows / Linux / macOS) ship with an updater that keeps your configuration; offline deployments can disable it.",
      "Packages are built by CI and verified with SHA-256 checksums.",
      "iOS is distributed via the App Store; Android supports APK sideloading.",
    ],
    format: "Format",
    go: "Download",
    store: "App Store",
    selfHost: "Self-hosting: download web-server and the server node (HTTP / TURN) →",
  },
  featureItems: [
    {
      icon: "network",
      title: "Device interconnection",
      desc: "WireGuard-based encrypted interconnection with automatic virtual IPs. Share a 9-digit ID and password and your own devices connect instantly.",
      tags: ["WireGuard", "Mesh", "Virtual IP"],
    },
    {
      icon: "desktop",
      title: "Remote desktop",
      desc: "Low-latency remote desktop channel with clarity/smoothness presets and H.264 hardware codecs.",
      tags: ["RDP", "H.264", "Hardware"],
    },
    {
      icon: "tunnel",
      title: "Access internal services",
      desc: "Securely reach intranet services on your own devices without a public IP: direct P2P first, TURN relay as automatic fallback.",
      tags: ["P2P", "TURN", "NAT"],
    },
    {
      icon: "files",
      title: "File transfer & clipboard",
      desc: "Bidirectional file transfer and clipboard sync inside a remote session, on separate channels.",
      tags: ["File transfer", "Clipboard", "Isolated"],
    },
    {
      icon: "devices",
      title: "Every platform",
      desc: "One account for Windows / Linux / macOS / iOS / Android / OpenWrt.",
      tags: ["6 platforms", "One account"],
    },
    {
      icon: "shield",
      title: "Open source · Offline ready",
      desc: "Control plane, HTTP / TURN service and clients are open source and can be deployed on your own server or a fully offline environment.",
      tags: ["Open source", "Self-host", "Offline"],
    },
  ],
  steps: [
    { title: "Register and create a device", desc: "Create a device in the dashboard and get a 9-digit device ID." },
    { title: "Sign in on each device", desc: "Put the account token into config.ini and restart the service." },
    { title: "Start secure access", desc: "Devices build encrypted links automatically; use the ID and password for remote desktop, file transfer and intranet services." },
  ],
  selfHost: {
    title: "Self-host",
    description:
      "Deploy the whole control plane on your own server or intranet: web-server, server node (HTTP / TURN) and clients are all open source. Standalone clients connect directly to web-server, so no separate Signal service is required (Signal is only used by distributed community deployments). Offline operation is supported and your data stays under your control.",
    eyebrow: "Self-host",
    heading: "Deploy and configure it yourself",
    desc: "For teams that need data sovereignty, network reachability or custom branding. You only need web-server, one server node and clients; works on a public VPS or in a fully offline intranet.",
    steps: [
      {
        title: "Prepare a server and domain",
        desc: "A 1 vCPU / 2 GB Linux server (Debian or Ubuntu) and a domain pointing at it.",
      },
      {
        title: "Configure firewall and ports",
        desc: "Open 7080 (web-server, including the /ws control channel), 80 / 443 (HTTP / HTTPS publish entry), 3478/tcp+udp (TURN) and the publish port range you plan to use.",
      },
      {
        title: "Download and start web-server",
        desc: "Download the matching web-server build, fill in domain, TLS and database paths in config.ini, then start it. Web Server hosts the /ws control channel itself, so no separate Signal deployment is needed.",
      },
      {
        title: "Deploy the server node (HTTP / TURN)",
        desc: "Download the client-gui server edition, set [Service] mode=server, enable [Http] wildcard publishing and [Turn] relay as needed, and register with the account token.",
      },
      {
        title: "Install clients",
        desc: "Install the normal client, set [Service] control_server_url to https://your-domain:7080 and add the account token to join your control plane.",
      },
      {
        title: "Start using it",
        desc: "Clients connect directly to your Web Server (API + /ws) and devices build encrypted links automatically — no standalone Signal service involved.",
      },
    ],
    notesTitle: "Deployment notes",
    notes: [
      "The Signal service is only required for distributed community deployments. A standalone deployment connects clients directly to web-server: set [Service] control_server_url to your web-server address and both API and WebSocket go straight there.",
      "Auto-update points at the official taromesh-web (https://www.taromesh.com) by default, which forwards to your web-server; override it in config.ini if needed.",
      "Fully offline / intranet deployments can disable auto-update; clients only need to reach your control plane and relay.",
      "Put Caddy / Nginx in front for automatic HTTPS with signed certificates on port 7080.",
      "Change the default admin password and back up the web-server SQLite database regularly.",
    ],
    supportTitle: "Technical support (optional)",
    supportDesc: "Need to go live faster or want production guarantees? Purchase one-time self-host deployment support.",
    supportPrice: "$299 / once",
    supportItems: [
      "web-server + server node (HTTP / TURN) deployment and verification",
      "Domain and automatic TLS configuration",
      "Client parameter configuration and remote acceptance",
      "Deployment docs and after-sales support",
    ],
    supportCta: "View technical support",
    ctaSupport: "Need help? Get technical support",
    ctaDownload: "Download web-server, server node and clients",
  },
  vipPage: {
    title: "VIP add-on service",
    description: "VIP is a community add-on: branding, custom relays, audit logs and higher quotas. Core remote access stays free and open source.",
    eyebrow: "Software licensing · Community add-on",
    heading: "Add-on capabilities for teams and brands",
    desc: "Device interconnection, remote desktop and file transfer are free and open source. VIP is for teams that need custom branding, dedicated relays and higher quotas.",
    price: "$29",
    unit: "/ year",
    features: [
      "Custom product name and logo (PNG/JPEG, ≤2 MB)",
      "Custom support email / phone / description",
      "Custom STUN / TURN relay servers",
      "Audit logs and retention policy",
      "Higher quotas: devices / connections / publish ports",
      "Priority technical support",
    ],
    cta: "Apply for VIP",
    ctaLogin: "Log in to apply for VIP",
    faqTitle: "FAQ",
    faq: [
      { q: "Is the free edition enough?", a: "Device interconnection, remote desktop and file transfer are available for free and fit daily personal use." },
      { q: "Do I have to buy VIP?", a: "No. VIP is an optional software add-on that only affects branding, relays, audit logs and quotas — not basic remote access." },
      { q: "What happens when VIP expires?", a: "The account returns to the community edition and custom branding/relays revert to defaults; renewing restores them." },
      { q: "Which payment methods are supported?", a: "Alipay/WeChat Pay via ZPay in China, PayPal internationally." },
    ],
  },
  supportPage: {
    title: "Technical support & deployment services",
    description: "Self-host delivery, migration assistance and priority support, per engagement or per year.",
    eyebrow: "Support",
    heading: "Hand deployment and operations to us",
    desc: "If you need to go live faster or want production stability guarantees, choose one of the services below. See the licensing page for software licenses and add-ons.",
    packages: [
      {
        name: "Self-host deployment",
        price: "$299 / once",
        desc: "One-time delivery of the full control plane on your VPS or data center.",
        features: [
          "web-server + server node (HTTP / TURN) deployment and verification",
          "Domain and automatic TLS configuration",
          "Server client parameters and validation",
          "Deployment docs and one remote acceptance session",
        ],
      },
      {
        name: "Priority support",
        price: "Included with VIP",
        desc: "Priority responses and upgrade assistance for production issues.",
        features: [
          "Priority ticket handling",
          "Upgrade/migration review",
          "Troubleshooting and log analysis",
          "New-version compatibility notices",
        ],
      },
    ],
    contactTitle: "Contact us",
    contactDesc: "Talk to us before purchasing, or create an order and describe your scenario in the note.",
    ctaBuy: "Buy deployment support",
    ctaContact: "Email us",
    viewLicense: "View licensing and add-ons →",
  },
  pricingPage: {
    title: "Software licensing & add-ons",
    description: "Core features are open source and free; paid items are limited to the optional VIP add-on and optional technical support / self-host services.",
    eyebrow: "Software licensing",
    heading: "Pay for add-ons, not for basic access",
    desc: "Basic remote access is free and open source forever. Choose the optional VIP add-on, or purchase self-host deployment support. All prices are tax-inclusive.",
    freeTitle: "Community edition · Free and open source forever",
    freeDesc: "Device interconnection, remote desktop, file transfer and end-to-end encryption are all free. The code is public and auditable, and you can self-host or run it offline.",
    freeCta: "Download community edition",
    licenseLabel: "Software license / Community add-on",
    supportLabel: "Technical support / Self-host",
    faqTitle: "FAQ",
    faq: [
      { q: "Is the free edition enough?", a: "Device interconnection, remote desktop and file transfer are free and fit daily personal use." },
      { q: "What exactly is paid?", a: "There are only two paid items: the optional VIP software license (branding, dedicated relays, audit logs and higher quotas) and optional self-host technical support." },
      { q: "Do customizations expire with VIP?", a: "The account returns to the community edition and branding/relays revert to defaults; renewing restores them." },
      { q: "What does self-host support include?", a: "Deploying the full control plane on your infrastructure, domain and TLS, branding, dedicated relays, delivery and support." },
      { q: "Which payment methods are supported?", a: "Alipay/WeChat Pay (ZPay) in China, PayPal internationally." },
    ],
  },
  auth: {
    loginTitle: "Log in to the dashboard",
    loginSubtitle: "Manage devices, add-on services and branding with your Web Server account.",
    registerTitle: "Create an account",
    registerSubtitle: "Register to download the client and start secure remote access.",
    account: "Account",
    accountPlaceholder: "Your account",
    password: "Password",
    passwordPlaceholder: "At least 6 characters",
    email: "Email",
    emailPlaceholder: "you@example.com",
    phone: "Phone (optional)",
    phonePlaceholder: "Phone number",
    login: "Log in",
    loggingIn: "Logging in…",
    register: "Register",
    registering: "Registering…",
    noAccount: "No account yet?",
    hasAccount: "Already have an account?",
    goRegister: "Register for free",
    goLogin: "Log in",
    loginFailed: "Login failed",
    registerFailed: "Registration failed",
    networkError: "Network error, please retry",
    brandTitle1: "Secure access to your",
    brandTitle2: "own devices and intranet",
    brandDesc: "Manage devices, add-on services and branding after signing in. The dashboard and clients share one Web Server account.",
    points: [
      { title: "9-digit device ID", text: "Enter a device ID and password to establish an encrypted connection." },
      { title: "Low-latency desktop", text: "Control Windows / Linux / macOS with file and clipboard transfer." },
      { title: "End-to-end encryption", text: "P2P first, TURN as fallback; data never touches a third party." },
    ],
    terms: "By continuing you agree to TaroMesh's Terms of Service and Privacy Policy.",
  },
  dashboard: {
    nav: [
      { href: "/dashboard", label: "My devices", hint: "Devices and status" },
      { href: "/dashboard/network", label: "Network", hint: "Relay / STUN" },
      { href: "/dashboard/billing", label: "Add-ons / Billing", hint: "Licenses and orders" },
      { href: "/dashboard/branding", label: "Branding", hint: "Name and logo" },
      { href: "/dashboard/audit", label: "Audit logs", hint: "Activity" },
    ],
    logout: "Log out",
    logoutFull: "Log out",
    backSite: "Back to site",
    vipBannerTitle: "Apply for the VIP add-on service",
    vipBannerDesc: "Unlock custom branding, dedicated relays, audit logs and higher quotas. Core remote access stays free and open source.",
    vipBannerCta: "Apply for VIP",
    networkTitle: "Network",
    networkDesc: "Customize STUN / TURN relay servers.",
    brandingTitle: "Branding",
    brandingDesc: "Customize the product name, logo and contact info shown on the About page.",
    auditTitle: "Audit logs",
    auditDesc: "Security events and activity for devices under your account.",
    auditVipTitle: "Audit logs (VIP add-on)",
    auditVipDesc: "Audit logs record online/offline events, configuration changes and anomalies for your devices, with retention policies. The control plane must enable audit storage; once enabled, filterable events appear here.",
    auditNote: "Account-scoped audit queries are not exposed yet; administrators can still see the full audit log in the admin console.",
    unknown: "Unknown error",
    upgradeTitle: "{feature} is part of the VIP add-on",
    upgradeDesc: "Apply for VIP to unlock branding, STUN/TURN relays and higher quotas. Core remote access is unaffected.",
    upgradeCta: "Apply for VIP",
    nodesTitle: "My devices",
    nodesDesc: "Manage devices under your account and check online status.",
    readFailed: "Failed to load",
  },
  donate: {
    title: "Donate",
    description: "TaroMesh is an open-source project. If it helps you, buy the developer a coffee.",
    alipayTitle: "Alipay (China)",
    alipayAccount: "billing@example.com",
    paypalTitle: "PayPal (international)",
    paypalAccount: "billing@example.com",
    paypalLink: "Open PayPal donation page",
    note: "Donations are entirely optional and never affect any feature.",
  },
  billing: {
    title: "Add-ons / Billing",
    desc: "Choose a software license or support service and pay. Alipay/WeChat Pay in China, PayPal internationally.",
    vipPlan: "VIP add-on service (1 year)",
    vipDesc: "Branding, STUN/TURN, audit logs and higher quotas; core remote access stays free.",
    deployPlan: "Self-host technical support",
    deployDesc: "Deploy the full control plane on your infrastructure, with delivery and support.",
    payMethod: "Payment method",
    alipay: "Alipay",
    wxpay: "WeChat Pay",
    paypal: "PayPal",
    create: "Create payment link",
    creating: "Creating order…",
    orderId: "Order ID",
    status: "Status",
    paid: "Paid",
    pending: "Awaiting payment",
    reopen: "Reopen payment page",
    pollHint: "This page refreshes the order status automatically.",
    paypalHint: "PayPal orders are reconciled manually: email the order ID to support after paying.",
  },
};

export const messages: Record<Locale, typeof zh> = { zh, en };

export function t(locale: Locale): typeof zh {
  return messages[locale];
}

export type Messages = typeof zh;
