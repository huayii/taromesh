/**
 * 9 位组网 / 远程桌面 ID 的展示格式：每 3 位用空格分隔（ToDesk 风格）。
 *
 * 只影响**展示**：复制、IPC 参数、搜索匹配仍然使用不带空格的原始数字串。
 * 非 9 位数字的 ID（例如 6 位的 peer_id `a20001`）原样返回，调用方可以
 * 放心地对所有 ID 展示位统一套用。
 */
export function formatNineDigitId(value: string | null | undefined): string {
  const text = (value ?? "").trim();
  if (!/^\d{9}$/.test(text)) return text;
  return `${text.slice(0, 3)} ${text.slice(3, 6)} ${text.slice(6, 9)}`;
}

/** 去掉展示用空格，得到可以复制/提交的原始 ID。 */
export function compactNineDigitId(value: string): string {
  return value.replace(/\s+/g, "");
}
