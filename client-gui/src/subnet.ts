/**
 * 接口网段工具：「默认允许网段（pushRoutes）」的 LAN/WAN 快捷勾选项用。
 *
 * OpenWrt 版本的组网页要在默认允许网段旁边提供两个快捷项：勾上就把该接口
 * 的 IPv4 网段加进列表，取消就删掉。这里只放纯函数，便于 node --test 直接跑。
 *
 * 注意：uci/ubus 里的掩码既可能是前缀长度（24）也可能是点分（255.255.255.0），
 * 两种都要接受；服务端只接受 CIDR（前缀长度），所以这里统一输出前缀形式。
 */

/** 点分 IPv4 → 32 位无符号整数；非法返回 null。 */
function ipv4ToInt(value: string): number | null {
  const text = value.trim();
  if (text.length === 0) return null;
  const parts = text.split(".");
  if (parts.length !== 4) return null;
  let result = 0;
  for (const part of parts) {
    if (!/^\d{1,3}$/.test(part)) return null;
    const octet = Number(part);
    if (octet > 255) return null;
    result = result * 256 + octet;
  }
  return result >>> 0;
}

/** 32 位无符号整数 → 点分 IPv4。 */
function intToIpv4(value: number): string {
  const bits = value >>> 0;
  return [bits >>> 24, (bits >>> 16) & 0xff, (bits >>> 8) & 0xff, bits & 0xff].join(".");
}

/**
 * 掩码 → 前缀长度：支持点分掩码（255.255.255.0）与前缀长度（24）。
 * 只接受**连续**掩码，255.0.255.0 这类直接判非法。
 */
export function maskPrefix(netmask: string): number | null {
  const text = netmask.trim();
  if (text.length === 0) return null;
  if (/^\d{1,2}$/.test(text)) {
    const prefix = Number(text);
    return prefix <= 32 ? prefix : null;
  }
  const bits = ipv4ToInt(text);
  if (bits === null) return null;
  let prefix = 0;
  for (let index = 31; index >= 0; index -= 1) {
    if (((bits >>> index) & 1) === 1) prefix += 1;
    else break;
  }
  const expected = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
  return expected === bits ? prefix : null;
}

/**
 * 接口地址 + 掩码 → 网络地址 CIDR（198.18.10.251 + 255.255.255.0 = 198.18.10.0/24）。
 * 主机位一律抹掉；地址或掩码非法、地址为 0.0.0.0（接口还没起来）时返回 null。
 */
export function ifaceSubnet(ip: string, netmask: string): string | null {
  const address = ipv4ToInt(ip);
  const prefix = maskPrefix(netmask);
  if (address === null || prefix === null || address === 0) return null;
  const bits = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0;
  return `${intToIpv4((address & bits) >>> 0)}/${prefix}`;
}

/** 列表里的单个条目（CIDR 或裸 IP）→ 网络地址 CIDR；非法返回 null。 */
export function normalizeEntry(entry: string): string | null {
  const text = entry.trim();
  if (text.length === 0) return null;
  const slash = text.indexOf("/");
  if (slash < 0) return ifaceSubnet(text, "32");
  return ifaceSubnet(text.slice(0, slash), text.slice(slash + 1));
}

/** 按「逗号/空白」切分输入框文本（与服务端保存时的切分规则一致）。 */
export function splitEntries(text: string): string[] {
  return text
    .split(/[,\s]+/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

/** 文本里是否已经有该网段（按网络地址比较，198.18.10.5/24 也算 198.18.10.0/24）。 */
export function hasSubnet(text: string, cidr: string): boolean {
  const target = normalizeEntry(cidr);
  if (target === null) return false;
  return splitEntries(text).some((entry) => normalizeEntry(entry) === target);
}

/**
 * 勾选/取消勾选：加入或删除该网段，返回新的逗号分隔文本。
 * 其它条目原样保留（顺序不变），新增的条目追加在末尾。
 */
export function toggleSubnet(text: string, cidr: string, checked: boolean): string {
  const target = normalizeEntry(cidr);
  const entries = splitEntries(text);
  if (target === null) return entries.join(", ");
  const rest = entries.filter((entry) => normalizeEntry(entry) !== target);
  return (checked ? [...rest, target] : rest).join(", ");
}
