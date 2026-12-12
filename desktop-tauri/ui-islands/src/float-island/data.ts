export type RangeKey = 'today' | 'yesterday' | '7' | '30' | 'month' | 'all'
export type FloatTab = 'overview' | 'dist' | 'requests' | 'accounts'
export type DistDimension = 'accounts' | 'models' | 'providers' | 'clients' | 'apiKeys'

export const DEFAULT_DIST_ORDER: DistDimension[] = ['accounts', 'models', 'providers', 'clients', 'apiKeys']
export const DIST_ORDER_STORAGE_KEY = 'agent2api.floatIsland.distOrder'
export const UNITS_STORAGE_KEY = 'workbuddy-desktop-chinese-units'

export const RANGE_LABELS: Record<RangeKey, string> = {
  today: '今日',
  yesterday: '昨日',
  '7': '近 7 天',
  '30': '近 30 天',
  month: '本月',
  all: '全部',
}

export const DIST_LABELS: Record<DistDimension, string> = {
  accounts: '账号',
  models: '模型',
  providers: '提供商',
  clients: '客户端',
  apiKeys: 'API Key',
}

export interface QuotaWindow {
  key: string
  label: string
  remainingPct: number | null
  unlimited: boolean
  resetText: string
}

export interface QuotaPoolGroup {
  poolName: string
  windows: QuotaWindow[]
}

export interface BigThreeAccount {
  id: string
  name: string
  rawProvider: string
  provider: 'chatgpt' | 'claude' | 'antigravity'
  providerLabel: string
  status: 'healthy' | 'cooldown' | 'error'
  requestsToday: number
  tokensToday: number
  windows: QuotaWindow[]
  pools?: QuotaPoolGroup[]
  headlineView?: string
  usageError?: string
}

export interface AccountSorting {
  providerOrder?: string[]
  accountOrder?: Record<string, string[]>
}

export function isBigThreeProvider(provider: string): 'chatgpt' | 'claude' | 'antigravity' | null {
  const p = provider.toLowerCase()
  if (p.includes('codex') || p.includes('chatgpt') || p === 'openai') return 'chatgpt'
  if (p.includes('claude') || p === 'anthropic') return 'claude'
  if (p.includes('antigravity') || p.includes('agy')) return 'antigravity'
  return null
}

export function providerDisplayLabel(rawProvider: string, category: 'chatgpt' | 'claude' | 'antigravity'): string {
  const p = rawProvider.toLowerCase()
  if (category === 'antigravity') return 'Antigravity'
  if (category === 'claude') return 'Claude'
  if (p.includes('codex') && !p.includes('chatgpt')) return 'Codex'
  if (p.includes('chatgpt') && !p.includes('codex')) return 'ChatGPT'
  return 'ChatGPT / Codex'
}

const NUMBER_LOCALES: Record<string, string> = {
  'zh-Hans': 'zh-CN',
  'zh-Hant': 'zh-CN',
  ja: 'ja-JP',
  ko: 'ko-KR',
  en: 'en-US',
  'pt-BR': 'pt-BR',
}

const UNIT_WORDS: Record<string, { wan: string; yi: string }> = {
  'zh-Hans': { wan: '万', yi: '亿' },
  'zh-Hant': { wan: '萬', yi: '億' },
  ja: { wan: '万', yi: '億' },
  ko: { wan: '만', yi: '억' },
}

export function currentUiLocale(): string {
  try {
    const saved = localStorage.getItem('agent2api.locale') || localStorage.getItem('workbuddy-desktop-locale')
    if (saved && saved.trim()) return saved.trim()
  } catch { /* ignore */ }
  return 'zh-Hans'
}

/** 与主程序 ui/units.js 完全一致的中文/英文单位偏好读取 */
export function useChineseUnitsPref(): boolean {
  let stored: string | null = null
  try {
    stored = localStorage.getItem(UNITS_STORAGE_KEY)
  } catch {
    stored = null
  }
  if (stored === 'off') return false
  if (stored === 'on') return true
  return currentUiLocale().startsWith('zh')
}

function fixTrim(value: number, digits: number): number {
  return Number(value.toFixed(digits))
}

/** 与主程序 ui/units.js 完全一致的 Token 数量格式化（支持中文万/亿与英文 k/M/B 切换） */
export function fmtTokens(n: number, chineseUnits = useChineseUnitsPref()): string {
  const num = Number(n) || 0
  const locale = currentUiLocale()
  const intText = num.toLocaleString(NUMBER_LOCALES[locale] || 'zh-CN')

  if (chineseUnits) {
    const words = UNIT_WORDS[locale]
    if (words) {
      if (num < 10_000) return intText
      if (num < 100_000_000) {
        const wan = fixTrim(num / 10_000, 1)
        return wan >= 10_000 ? `${fixTrim(num / 100_000_000, 1)}${words.yi}` : `${wan}${words.wan}`
      }
      return `${fixTrim(num / 100_000_000, 1)}${words.yi}`
    }
  }

  if (num < 10_000) return intText
  if (num < 1_000_000) {
    const k = fixTrim(num / 1000, 1)
    return k >= 1000 ? `${fixTrim(num / 1_000_000, 2)}M` : `${k}k`
  }
  if (num < 1_000_000_000) {
    const m = fixTrim(num / 1_000_000, 2)
    return m >= 1000 ? `${fixTrim(num / 1_000_000_000, 2)}B` : `${m}M`
  }
  return `${fixTrim(num / 1_000_000_000, 2)}B`
}

export function fmtCost(usd: number, currency: 'cny' | 'usd' = 'cny', rate = 7.22): string {
  const raw = Number(usd) || 0
  const val = currency === 'usd' ? raw : raw * (rate || 7.22)
  const symbol = currency === 'usd' ? '$' : '¥'
  if (!val) return `${symbol}0.00`
  if (val < 0.01) return `${symbol}${val.toFixed(4)}`
  if (val < 100) return `${symbol}${val.toFixed(2)}`
  return `${symbol}${val.toFixed(0)}`
}

export function fmtReset(resetAt: unknown, now = Date.now()): string {
  const ts = Number(resetAt)
  if (!Number.isFinite(ts) || ts <= 0) return '待更新'
  const diff = ts - now
  if (diff <= 0) return '已重置'
  const mins = Math.max(1, Math.floor(diff / 60000))
  if (mins < 60) return `${mins}m 后重置`
  const hours = Math.floor(mins / 60)
  if (hours < 24) return `${hours}h ${mins % 60}m 后重置`
  return `${Math.floor(hours / 24)} 天后重置`
}

export function isRunningRequest(req: any): boolean {
  if (!req || typeof req !== 'object') return false
  if (req.status === 0 || req.status === 'running') return true
  return req.status == null && Boolean(req.phase)
}

export function isErrorRequest(req: any): boolean {
  if (!req || typeof req !== 'object') return false
  if (typeof req.status === 'number' && req.status >= 400) return true
  if (req.status === 'error') return true
  return Boolean(req.error) && req.status !== 0 && req.status !== 200
}

export function isAccountInCooldown(acc: any, now = Date.now()): boolean {
  if (!acc || typeof acc !== 'object') return false
  if (Number(acc.breakerUntil || 0) > now) return true
  if (Number(acc.upstreamCooldownUntil || 0) > now) return true
  if (Number(acc.cooldownUntil || 0) > now) return true
  if (Number(acc.providerCooldown?.resetAt || 0) > now) return true
  for (const map of [acc.rateLimits, acc.routingCooldowns]) {
    if (!map || typeof map !== 'object') continue
    for (const item of Object.values(map) as any[]) {
      if (Number(item?.resetAt || 0) > now) return true
    }
  }
  return false
}

function byPriorityOrder(a: any, b: any): number {
  const diff = Number(a?.priority ?? 100) - Number(b?.priority ?? 100)
  if (diff !== 0) return diff
  return (Number(a?.addedAt) || 0) - (Number(b?.addedAt) || 0)
}

/**
 * 与主程序账号页（accounts-domain.ts 的 accountGroups）保持完全一致的排序口径：
 * 1) 先按全局 priority / addedAt 归组；
 * 2) 按 sorting.providerOrder 排列提供商分组；
 * 3) 每组内按 sorting.accountOrder[provider] 排列账号。
 */
export function sortAccountsLikeMainApp(rawAccounts: any[], sorting?: AccountSorting | null): any[] {
  const ordered = rawAccounts.slice().sort(byPriorityOrder)
  const providers: string[] = []
  const members = new Map<string, any[]>()
  for (const account of ordered) {
    const provider = String(account?.provider || 'workbuddy')
    if (!members.has(provider)) {
      members.set(provider, [])
      providers.push(provider)
    }
    members.get(provider)!.push(account)
  }

  if (Array.isArray(sorting?.providerOrder) && sorting.providerOrder.length > 0) {
    const ranks = new Map(sorting.providerOrder.map((p, idx) => [p, idx]))
    providers.sort((left, right) => (ranks.get(left) ?? Infinity) - (ranks.get(right) ?? Infinity))
  }

  const flattened: any[] = []
  for (const provider of providers) {
    const list = members.get(provider) || []
    const ids = sorting?.accountOrder?.[provider]
    if (Array.isArray(ids) && ids.length > 0) {
      const positions = new Map(ids.map((id, idx) => [id, idx]))
      list.sort((left, right) => (positions.get(String(left.id)) ?? Infinity) - (positions.get(String(right.id)) ?? Infinity))
    }
    flattened.push(...list)
  }
  return flattened
}

function windowCodeRank(code: string): number {
  switch (code) {
    case '5h': return 0
    case 'daily': return 1
    case 'weekly': return 2
    case 'monthly': return 3
    default: return 4
  }
}

function windowDisplayLabel(row: any): string {
  const code = String(row?.window || '').trim().toLowerCase()
  if (code === '5h') return '5小时'
  if (code === 'weekly') return '每周'
  if (code === 'daily') return '每日'
  if (code === 'monthly') return '每月'
  const label = String(row?.label || '').trim()
  return label || code || '额度'
}

function parseQuotaWindow(row: any, idx: number, now: number): QuotaWindow {
  const rawPct = typeof row?.remainingPercent === 'number'
    ? row.remainingPercent
    : typeof row?.percent === 'number'
      ? row.percent
      : null
  const remainingPct = rawPct !== null && Number.isFinite(rawPct)
    ? Math.round(Math.max(0, Math.min(100, rawPct)))
    : null
  return {
    key: String(row?.key || `${row?.group || ''}-${row?.window || ''}-${idx}`),
    label: windowDisplayLabel(row),
    remainingPct,
    unlimited: row?.unlimited === true,
    resetText: fmtReset(row?.resetsAt ?? row?.resetAt, now),
  }
}

/**
 * 解析真实余额快照中的额度窗口。
 * - 带 `group` 的提供商（如 Antigravity 的模型池）按真实分组展示；
 * - 不带分组的提供商（如 ChatGPT/Codex、Claude）按窗口周期排序展示。
 */
export function parseAccountQuotas(
  usage: any,
  now = Date.now(),
): { windows: QuotaWindow[]; pools?: QuotaPoolGroup[]; headlineView?: string } {
  const rawList: any[] = Array.isArray(usage?.windows)
    ? usage.windows
    : Array.isArray(usage?.quotaWindows)
      ? usage.quotaWindows
      : []
  const primary = rawList.filter(row => row && typeof row === 'object' && row.aside !== true)
  const hasGroup = primary.some(row => typeof row.group === 'string' && row.group.trim().length > 0)

  if (hasGroup) {
    const groups = new Map<string, Array<{ rank: number; win: QuotaWindow }>>()
    primary.forEach((row, idx) => {
      const groupName = String(row.group || '').trim() || '默认池'
      const code = String(row.window || '').trim().toLowerCase()
      const list = groups.get(groupName) ?? []
      list.push({ rank: windowCodeRank(code), win: parseQuotaWindow(row, idx, now) })
      groups.set(groupName, list)
    })
    const pools: QuotaPoolGroup[] = Array.from(groups.entries()).map(([poolName, items]) => ({
      poolName,
      windows: items.sort((a, b) => a.rank - b.rank).map(item => item.win),
    }))
    return { windows: [], pools }
  }

  const sorted = primary
    .map((row, idx) => ({
      rank: windowCodeRank(String(row.window || '').trim().toLowerCase()),
      win: parseQuotaWindow(row, idx, now),
    }))
    .sort((a, b) => a.rank - b.rank)
    .map(item => item.win)

  let headlineView: string | undefined
  if (sorted.length === 0 && usage && typeof usage === 'object') {
    if (typeof usage.availableView === 'string' && usage.availableView.trim()) {
      headlineView = usage.availableView.trim()
    } else if (usage.unlimited === true) {
      headlineView = '不限额度'
    } else if (typeof usage.available === 'number' && Number.isFinite(usage.available)) {
      const unit = typeof usage.unit === 'string' ? usage.unit.trim() : ''
      headlineView = unit ? `剩余 ${usage.available} ${unit}` : `剩余 ${usage.available}`
    }
  }

  return { windows: sorted, headlineView }
}
