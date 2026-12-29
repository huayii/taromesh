/** 大小写不敏感的子串/通配符匹配：`*` 匹配任意长度片段。 */
export function wildcardMatch(value: string | null | undefined, pattern: string): boolean {
  const p = (pattern ?? '').trim().toLowerCase()
  if (!p) return true
  const v = (value ?? '').toLowerCase()
  if (!p.includes('*')) return v.includes(p)
  const parts = p.split('*')
  let rest = v
  const anchoredStart = !p.startsWith('*')
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]
    if (!part) continue
    if (i === 0 && anchoredStart) {
      if (!rest.startsWith(part)) return false
      rest = rest.slice(part.length)
    } else {
      const pos = rest.indexOf(part)
      if (pos === -1) return false
      rest = rest.slice(pos + part.length)
    }
  }
  if (!p.endsWith('*')) {
    const tail = parts[parts.length - 1] ?? ''
    if (tail && !v.endsWith(tail)) return false
  }
  return true
}
