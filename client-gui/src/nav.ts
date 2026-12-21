/**
 * 左侧导航定义与可见性计算（与 App.tsx 分离，便于单测）。
 *
 * 可见性规则：
 * - 桌面版才有「远程桌面」（浏览器版没有 host 捕获能力）；
 * - 「路由功能」只在 OpenWrt Web 构建（`capabilities.router`）出现；
 * - config.ini 里禁用的核心功能（`[Wireguard]/[Rdp]/[Publish] enabled=0`）
 *   对应入口一并隐藏——后台模块本身也没启动，留着入口只会点进去报错。
 */
import type { Capabilities } from "./api";
import type { AppConfig } from "./types";
import type { IconName } from "./components/icons";
import { isTauri } from "./platform.ts";

export type Tab =
  | "mesh"
  | "rdp"
  | "publish"
  | "traffic"
  | "blacklist"
  | "account"
  | "audit"
  | "router"
  | "settings"
  | "about";

export interface NavItem {
  key: Tab;
  label: string;
  hint: string;
  icon: IconName;
}

// 英文既作 msgid 又作内部 key；显示时在渲染期调用 `t()`，切语言即时生效。
export const NAV: NavItem[] = [
  {
    key: "mesh",
    label: "Mesh",
    hint: "Local ID and access password; join and manage peers",
    icon: "mesh",
  },
  {
    key: "rdp",
    label: "Remote Desktop",
    hint: "Start or accept remote control with file and clipboard sharing",
    icon: "monitor",
  },
  {
    key: "publish",
    label: "Tunneling",
    hint: "Publish intranet services securely to other peers",
    icon: "tunnel",
  },
  {
    key: "traffic",
    label: "Traffic Control",
    hint: "Quotas and rate limits for services forwarded by this node",
    icon: "audit",
  },
  {
    key: "blacklist",
    label: "Access Control",
    hint: "Blacklist, allowlist and connection audit",
    icon: "shield",
  },
  {
    key: "account",
    label: "Account",
    hint: "Sign in, manage nodes and devices",
    icon: "users",
  },
  {
    key: "audit",
    label: "Audit Log",
    hint: "Complete record of connections, publishing and security events",
    icon: "audit",
  },
  {
    key: "router",
    label: "Router",
    hint: "WAN/LAN/WiFi, port forwarding, diagnostics and software management",
    icon: "server",
  },
  {
    key: "settings",
    label: "Settings",
    hint: "Interface, remote desktop, server and relay settings",
    icon: "settings",
  },
  {
    key: "about",
    label: "About",
    hint: "Product name, version and contact",
    icon: "info",
  },
];

export function visibleNav(
  caps: Capabilities | null,
  config: AppConfig | null,
): NavItem[] {
  return NAV.filter((item) => {
    if (item.key === "mesh") {
      return config?.wireguard.enabled !== false;
    }
    if (item.key === "rdp") {
      return isTauri() && config?.rdp.enabled !== false;
    }
    if (item.key === "publish") {
      return config?.publish.enabled !== false;
    }
    if (item.key === "traffic") {
      // 生效值来自后端：显式 [Traffic] enabled 优先，否则 mode=server 默认开、
      // mode=normal 默认关（界面入口一并隐藏）。
      return config?.traffic?.enabled ?? config?.mode === "server";
    }
    if (item.key === "router") return !isTauri() && caps?.router === true;
    return true;
  });
}
