/**
 * 自助注册的账号名规则。
 *
 * 与 Rust 侧 `common::account::RESERVED_ACCOUNT_FRAGMENTS` 保持一致：
 * 含管理员/系统身份片段的账号名容易引起混淆，客户端先本地拦一次；
 * 服务端（`/api/v1/users/register`）仍会兜底校验。
 * 管理员在 Web 控制台手动添加用户不受此限制。
 */
export const RESERVED_ACCOUNT_FRAGMENTS = [
  "admin",
  "administrator",
  "root",
  "system",
  "sysadmin",
  "superuser",
];

/** 命中的第一个保留词（大小写不敏感的子串匹配）；没有命中返回 null。 */
export function reservedAccountWord(account: string): string | null {
  const lower = account.trim().toLowerCase();
  return RESERVED_ACCOUNT_FRAGMENTS.find((word) => lower.includes(word)) ?? null;
}
