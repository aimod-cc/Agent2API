import { t } from '../i18n'

export type SourceDiffLine = {
  kind: 'context' | 'added' | 'removed'
  oldLine: number | null
  newLine: number | null
  text: string
}

export type SourceDiffRow = SourceDiffLine | { kind: 'fold'; skipped: number }

const MAX_LCS_CELLS = 1_500_000

/** 逐行实时计算增删差异，供「源文件」编辑器右侧即时高亮绿增红删 */
export function computeSourceLineDiff(beforeText: string, afterText: string): {
  lines: SourceDiffLine[]
  added: number
  removed: number
} {
  const a = beforeText === '' ? [] : beforeText.replace(/\r\n/g, '\n').split('\n')
  const b = afterText === '' ? [] : afterText.replace(/\r\n/g, '\n').split('\n')
  const m = a.length
  const n = b.length

  if (m === 0 && n === 0) return { lines: [], added: 0, removed: 0 }

  // 裁剪首尾完全相同的行，既能加速又能处理更大配置文件
  let prefix = 0
  while (prefix < m && prefix < n && a[prefix] === b[prefix]) prefix += 1
  let suffix = 0
  while (suffix < m - prefix && suffix < n - prefix && a[m - 1 - suffix] === b[n - 1 - suffix]) {
    suffix += 1
  }

  const midA = a.slice(prefix, m - suffix)
  const midB = b.slice(prefix, n - suffix)
  const lines: SourceDiffLine[] = []
  let added = 0
  let removed = 0

  for (let idx = 0; idx < prefix; idx += 1) {
    lines.push({ kind: 'context', oldLine: idx + 1, newLine: idx + 1, text: a[idx] })
  }

  const mm = midA.length
  const nn = midB.length
  if (mm * nn > MAX_LCS_CELLS) {
    for (let i = 0; i < mm; i += 1) {
      lines.push({ kind: 'removed', oldLine: prefix + i + 1, newLine: null, text: midA[i] })
      removed += 1
    }
    for (let j = 0; j < nn; j += 1) {
      lines.push({ kind: 'added', oldLine: null, newLine: prefix + j + 1, text: midB[j] })
      added += 1
    }
  } else if (mm > 0 || nn > 0) {
    const width = nn + 1
    const dp = new Uint32Array((mm + 1) * width)
    for (let i = mm - 1; i >= 0; i -= 1) {
      for (let j = nn - 1; j >= 0; j -= 1) {
        dp[i * width + j] = midA[i] === midB[j]
          ? dp[(i + 1) * width + (j + 1)] + 1
          : Math.max(dp[(i + 1) * width + j], dp[i * width + (j + 1)])
      }
    }
    let i = 0
    let j = 0
    while (i < mm && j < nn) {
      if (midA[i] === midB[j]) {
        lines.push({ kind: 'context', oldLine: prefix + i + 1, newLine: prefix + j + 1, text: midA[i] })
        i += 1
        j += 1
      } else if (dp[(i + 1) * width + j] >= dp[i * width + (j + 1)]) {
        lines.push({ kind: 'removed', oldLine: prefix + i + 1, newLine: null, text: midA[i] })
        removed += 1
        i += 1
      } else {
        lines.push({ kind: 'added', oldLine: null, newLine: prefix + j + 1, text: midB[j] })
        added += 1
        j += 1
      }
    }
    while (i < mm) {
      lines.push({ kind: 'removed', oldLine: prefix + i + 1, newLine: null, text: midA[i] })
      removed += 1
      i += 1
    }
    while (j < nn) {
      lines.push({ kind: 'added', oldLine: null, newLine: prefix + j + 1, text: midB[j] })
      added += 1
      j += 1
    }
  }

  for (let k = 0; k < suffix; k += 1) {
    const oldIdx = m - suffix + k
    const newIdx = n - suffix + k
    lines.push({ kind: 'context', oldLine: oldIdx + 1, newLine: newIdx + 1, text: a[oldIdx] })
  }

  return { lines, added, removed }
}

/** 仅保留改动行及其上下若干行上下文 */
export function filterDiffChanges(lines: SourceDiffLine[], radius = 2): SourceDiffRow[] {
  const changedIndices: number[] = []
  for (let idx = 0; idx < lines.length; idx += 1) {
    if (lines[idx].kind !== 'context') changedIndices.push(idx)
  }
  if (!changedIndices.length) return []

  const keep = new Set<number>()
  for (const idx of changedIndices) {
    for (let k = Math.max(0, idx - radius); k <= Math.min(lines.length - 1, idx + radius); k += 1) {
      keep.add(k)
    }
  }

  const out: SourceDiffRow[] = []
  let skipped = 0
  for (let i = 0; i < lines.length; i += 1) {
    if (keep.has(i)) {
      if (skipped > 0) {
        out.push({ kind: 'fold', skipped })
        skipped = 0
      }
      out.push(lines[i])
    } else {
      skipped += 1
    }
  }
  if (skipped > 0) out.push({ kind: 'fold', skipped })
  return out
}

export function basenameOf(path: string): string {
  return path.split(/[\\/]/).pop() || path
}

/** 前端即时语法预检（快速反馈，最终以服务端全格式校验为准） */
export function quickSyntaxCheck(path: string, text: string, clientFormat?: string): string | null {
  const name = basenameOf(path)
  const lower = name.toLowerCase()
  if (lower === '.env' || lower.endsWith('.yml') || lower.endsWith('.yaml')) return null

  if (lower.endsWith('.json') && clientFormat !== 'jsonc') {
    if (!text.trim()) return t('{name} 内容不能为空', { name })
    try {
      JSON.parse(text)
      return null
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err)
      return t('{name} JSON 语法有误：{detail}', { name, detail })
    }
  }

  if (lower.endsWith('.toml')) {
    const lines = text.replace(/\r\n/g, '\n').split('\n')
    let inMultiline = false
    for (let idx = 0; idx < lines.length; idx += 1) {
      const raw = lines[idx].trim()
      if (raw.includes('"""') || raw.includes("'''")) {
        const triple = (raw.match(/"""|'''/g) || []).length
        if (triple % 2 === 1) inMultiline = !inMultiline
        continue
      }
      if (inMultiline || !raw || raw.startsWith('#')) continue
      if (raw.startsWith('[')) {
        const clean = raw.replace(/#.*$/, '').trim()
        if (!clean.endsWith(']')) {
          return t('{name} 第 {line} 行：分组标题缺少闭合括号 ]', { name, line: idx + 1 })
        }
      }
    }
  }
  return null
}
