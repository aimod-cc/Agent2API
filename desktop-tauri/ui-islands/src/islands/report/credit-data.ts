/** /api/stats/credits：按账号列出实测使用与过期积分。daily 没返回的自然日不能当作 0。 */
export type CreditFilterMode = 'usage' | 'expired' | 'all'
export type CreditDay = { date: string; creditUsed: number; creditExpired?: number; resets: number; partial: boolean }
export type CreditAccount = {
  id: string; label: string; provider?: string; providerLabel?: string
  creditUsed: number; creditExpired?: number; resets: number; partial: boolean; daily?: CreditDay[]
}
export type CreditReport = {
  range: string; startDate: string; endDate: string; currency: string
  totalCreditUsed: number; totalCreditExpired?: number
  firstSnapshotAt: number | null; accounts: CreditAccount[]
}
export type CreditPoint = {
  date: string; value: number | null; used: number; expired: number; resets: number; partial: boolean
}
export type ProjectedCreditAccount = CreditAccount & { amount: number }

const creditFormat = new Intl.NumberFormat(typeof window === 'undefined' ? 'zh-CN' : window.wbI18n?.locale() || 'zh-CN', { maximumFractionDigits: 2 })
export function formatCredit(value: number): string { return creditFormat.format(value) }

export function creditAccountShortLabel(label: string, id: string): string {
  const trimmed = label.trim()
  return trimmed || id
}

function finiteAmount(value: number | undefined): number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0
}

export function creditValueForMode(used: number, expired: number | undefined, mode: CreditFilterMode): number {
  const u = finiteAmount(used)
  const e = finiteAmount(expired)
  if (mode === 'expired') return e
  if (mode === 'all') return u + e
  return u
}

export function projectCreditAccounts(accounts: CreditAccount[], mode: CreditFilterMode): {
  accounts: ProjectedCreditAccount[]; total: number
} {
  const out: ProjectedCreditAccount[] = []
  let total = 0
  for (const row of accounts) {
    const amount = creditValueForMode(row.creditUsed, row.creditExpired, mode)
    const resets = mode === 'expired' ? 0 : row.resets
    if (amount <= 0 && resets === 0) continue
    total += amount
    out.push({ ...row, amount, resets })
  }
  out.sort((left, right) => right.amount - left.amount || left.id.localeCompare(right.id))
  return { accounts: out, total }
}

function emptyPoint(date: string): CreditPoint {
  return { date, value: null, used: 0, expired: 0, resets: 0, partial: false }
}

export function creditByDay(accounts: CreditAccount[], mode: CreditFilterMode = 'usage'): Map<string, CreditPoint> {
  const points = new Map<string, CreditPoint>()
  for (const account of accounts) {
    for (const day of account.daily ?? []) {
      const used = finiteAmount(day.creditUsed)
      const expired = finiteAmount(day.creditExpired)
      const value = creditValueForMode(used, expired, mode)
      const resets = mode === 'expired' ? 0 : day.resets
      if (value <= 0 && resets === 0 && !day.partial) continue
      const point = points.get(day.date) ?? emptyPoint(day.date)
      // 单条快照无法差分。其它账号有可测增量时仍计入总量，并保留当天不完整的标记。
      if (!day.partial || value > 0) point.value = (point.value ?? 0) + value
      point.used += used
      point.expired += expired
      point.partial ||= day.partial
      point.resets += resets
      points.set(day.date, point)
    }
  }
  return points
}

export function creditDayStats(points: Map<string, CreditPoint>) {
  let measured = 0
  let sum = 0
  let peak: { date: string; value: number } | null = null
  for (const { date, value } of points.values()) {
    if (value === null) continue
    measured++
    sum += value
    if (!peak || value > peak.value || (value === peak.value && date < peak.date)) peak = { date, value }
  }
  return { measured, average: measured ? sum / measured : null, peak }
}

const DAY_MS = 86_400_000
const DAYS_PER_PAGE = 30

/** 按服务端的自然日标签运算，不用本机时区重新切日。只补当前一页的空位，
 *  即使自定义跨度很大或账号很久没有活动，也不会造一整段空数组。第 0 页是最近一段。 */
export function creditDayWindow(start: string, end: string, offset: number, points: Map<string, CreditPoint>) {
  const first = Date.parse(`${start}T00:00:00Z`)
  const last = Date.parse(`${end}T00:00:00Z`)
  const count = (last - first) / DAY_MS + 1
  const pages = Number.isFinite(count) && count > 0 ? Math.ceil(count / DAYS_PER_PAGE) : 0
  const page = Math.max(0, Math.min(offset, pages - 1))
  const rows: CreditPoint[] = []
  if (pages) {
    const right = last - page * DAYS_PER_PAGE * DAY_MS
    for (let ts = Math.max(first, right - (DAYS_PER_PAGE - 1) * DAY_MS); ts <= right; ts += DAY_MS) {
      const date = new Date(ts).toISOString().slice(0, 10)
      rows.push(points.get(date) ?? emptyPoint(date))
    }
  }
  return { rows, page, pages }
}
