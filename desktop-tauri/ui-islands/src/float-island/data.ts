export type RangeKey = 'today' | 'yesterday' | '7' | '30' | 'month' | 'all'
export type FloatTab = 'overview' | 'dist' | 'requests' | 'accounts'
export type DistDimension = 'accounts' | 'models' | 'providers' | 'clients' | 'apiKeys'

export const DEFAULT_DIST_ORDER: DistDimension[] = ['accounts', 'models', 'providers', 'clients', 'apiKeys']
export const DIST_ORDER_STORAGE_KEY = 'agent2api.floatIsland.distOrder'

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
  label: string
  remainingPct: number | null
  resetText: string
}

export interface AntigravityPool {
  poolName: string
  fiveHour: QuotaWindow
  weekly: QuotaWindow
}

export interface BigThreeAccount {
  id: string
  name: string
  provider: 'chatgpt' | 'claude' | 'antigravity'
  providerLabel: string
  status: 'healthy' | 'cooldown' | 'error'
  requestsToday: number
  tokensToday: number
  windows: QuotaWindow[]
  antigravityPools?: AntigravityPool[]
}

export function isBigThreeProvider(provider: string): 'chatgpt' | 'claude' | 'antigravity' | null {
  const p = provider.toLowerCase()
  if (p.includes('codex') || p.includes('chatgpt') || p === 'openai') return 'chatgpt'
  if (p.includes('claude') || p === 'anthropic') return 'claude'
  if (p.includes('antigravity') || p.includes('agy')) return 'antigravity'
  return null
}

export function fmtTokens(n: number): string {
  const v = Number(n) || 0
  if (v >= 1e9) return `${(v / 1e9).toFixed(2)}B`
  if (v >= 1e6) return `${(v / 1e6).toFixed(1)}M`
  if (v >= 1e3) return `${(v / 1e3).toFixed(1)}k`
  return String(Math.round(v))
}

export function fmtCostCny(usd: number, rate = 7.22): string {
  const cny = (Number(usd) || 0) * (rate || 7.22)
  if (!cny) return '¥0.00'
  if (cny < 0.01) return `¥${cny.toFixed(4)}`
  if (cny < 100) return `¥${cny.toFixed(2)}`
  return `¥${cny.toFixed(0)}`
}

export function fmtReset(resetAt: unknown): string {
  const ts = Number(resetAt)
  if (!Number.isFinite(ts) || ts <= 0) return '待更新'
  const diff = ts - Date.now()
  if (diff <= 0) return '已重置'
  const mins = Math.floor(diff / 60000)
  if (mins < 60) return `${mins}m 后重置`
  const hours = Math.floor(mins / 60)
  if (hours < 24) return `${hours}h ${mins % 60}m 后重置`
  return `${Math.floor(hours / 24)} 天后重置`
}

/**
 * 将 Antigravity 的额度窗口归类为 4 个模型池，每个池包含「5 小时」与「每周」两个窗口。
 */
export function buildAntigravityPools(rawWindows: any[]): AntigravityPool[] {
  const defaultPools = [
    { key: 'gemini-pro', name: 'Gemini Pro 池' },
    { key: 'gemini-flash', name: 'Gemini Flash 池' },
    { key: 'claude', name: 'Claude 池' },
    { key: 'gpt', name: 'GPT / 其他池' },
  ]
  return defaultPools.map(pool => {
    const matched = rawWindows.filter(w => {
      const label = String(w?.label || w?.name || w?.group || w?.model || '').toLowerCase()
      if (pool.key === 'gemini-pro') return label.includes('pro') || (label.includes('gemini') && !label.includes('flash'))
      if (pool.key === 'gemini-flash') return label.includes('flash')
      if (pool.key === 'claude') return label.includes('claude') || label.includes('sonnet') || label.includes('opus')
      return label.includes('gpt') || label.includes('other') || label.includes('o3') || label.includes('o4')
    })
    const fiveH = matched.find(w => /5\s*h|5\s*小时|short|hour/i.test(String(w?.label || w?.window || ''))) ?? matched[0]
    const week = matched.find(w => /week|7\s*d|周|7天/i.test(String(w?.label || w?.window || ''))) ?? matched[1]
    const pctOf = (w: any) => (typeof w?.remainingPercent === 'number'
      ? Math.round(w.remainingPercent)
      : typeof w?.percent === 'number'
        ? Math.round(w.percent)
        : null)
    return {
      poolName: pool.name,
      fiveHour: { label: '5小时', remainingPct: pctOf(fiveH), resetText: fmtReset(fiveH?.resetAt ?? fiveH?.resetsAt) },
      weekly: { label: '每周', remainingPct: pctOf(week), resetText: fmtReset(week?.resetAt ?? week?.resetsAt) },
    }
  })
}
