import { t } from '../i18n'
import { numberText } from './accounts-shared'
import type { UsageWindowReading } from './accounts-usage-windows-data'

/**
 * 余额格里「同名多笔附加读数」的折叠规则 —— 只看数据形状，不认插件是谁。
 *
 * Magpie 脚本插件普遍把每一笔赠送额度当成一条 aside（仅供展示、不参与路由）的窗口返回，
 * 同一个名字（如「临时积分」）能重复十来次；逐条内联会把整行撑到 300px。
 * 这里把附加读数里「同名 ≥ 2 条」的那一组挑出来折叠成一行，其余读数维持原样。
 */

/** 同名附加读数达到这个条数就折叠；只有 1 条、或名字各不相同（如「临时积分 / 永久积分」）照旧逐条内联 */
export const FOLD_THRESHOLD = 2
/** 无分组的主读数最多内联这么多条，多出的收进详情弹层（分组窗口按组两列排，不封顶） */
export const INLINE_WINDOW_CAP = 4
/** 最早一笔在这个时长内到期就按警示色标出来 */
const SOON_MS = 3 * 86_400_000

export type SupplementFold = { name: string; rows: UsageWindowReading[] }

export type UsageRowSplit = {
  /** 参与路由 / 限制的主读数 */
  primary: UsageWindowReading[]
  /** 插件标记 aside 的全部附加读数 */
  supplement: UsageWindowReading[]
  /** 同名重复、要折叠的组（每组折叠成一行） */
  folds: SupplementFold[]
  /** 不折叠、照旧内联的附加读数 */
  inlineSupplement: UsageWindowReading[]
  /** 分组窗口（反重力式）：按模型组两列排，不封顶 */
  grouped: boolean
  /** 被封顶收起的主读数 */
  hiddenPrimary: UsageWindowReading[]
  /** 折叠掉 + 收起的全部行 id：渲染主框时要剔掉它们 */
  hiddenIds: Set<string>
}

export function splitUsageRows(rows: UsageWindowReading[]): UsageRowSplit {
  const primary = rows.filter(row => !row.aside)
  const supplement = rows.filter(row => row.aside)
  const grouped = primary.some(row => Boolean(row.group))
  const byName = new Map<string, UsageWindowReading[]>()
  for (const row of supplement) {
    const list = byName.get(row.window)
    if (list) list.push(row)
    else byName.set(row.window, [row])
  }
  const folds: SupplementFold[] = []
  for (const [name, list] of byName) {
    if (list.length >= FOLD_THRESHOLD) folds.push({ name, rows: list })
  }
  const hiddenPrimary = grouped ? [] : primary.slice(INLINE_WINDOW_CAP)
  const hiddenIds = new Set<string>()
  for (const fold of folds) for (const row of fold.rows) hiddenIds.add(row.id)
  for (const row of hiddenPrimary) hiddenIds.add(row.id)
  const foldedIds = new Set(folds.flatMap(fold => fold.rows.map(row => row.id)))
  return {
    primary,
    supplement,
    folds,
    inlineSupplement: supplement.filter(row => !foldedIds.has(row.id)),
    grouped,
    hiddenPrimary,
    hiddenIds,
  }
}

// ─── 「最早到期」提示 ───

export type ExpiryHint = { at: number; amount: number | null; soon: boolean }

/**
 * 折叠行上的「最早 N · MM-DD 到期」：
 * 优先用这一组附加读数自带的失效字段（有些插件每笔都给 runsOutAt / runsOut）；
 * 都没有、且只折叠了一组时，退回主读数的 runsOutAt / runsOut（WPS 灵犀就是这种：
 * 主读数带最早一批的到期时刻与额度）。主读数的 remaining 是总额，不能当成「将失效的额度」。
 */
export function earliestExpiryOf(fold: SupplementFold, split: UsageRowSplit, now: number): ExpiryHint | null {
  const candidates: Array<{ at: number; amount: number | null }> = []
  for (const row of fold.rows) {
    if (row.expiresAt !== null && row.expiresAt > now) candidates.push({ at: row.expiresAt, amount: row.expiresAmount ?? row.remaining })
  }
  if (!candidates.length && split.folds.length === 1) {
    for (const row of split.primary) {
      if (row.expiresAt !== null && row.expiresAt > now) candidates.push({ at: row.expiresAt, amount: row.expiresAmount })
    }
  }
  if (!candidates.length) return null
  const soonest = candidates.reduce((left, right) => (right.at < left.at ? right : left))
  return { ...soonest, soon: soonest.at - now <= SOON_MS }
}

/** MM-DD；跨年时带上年份，免得分不清 */
export function shortDateLabel(ts: number, now: number): string {
  const target = new Date(ts)
  const today = new Date(now)
  const pad = (value: number) => String(value).padStart(2, '0')
  const sameYear = target.getFullYear() === today.getFullYear()
  return `${sameYear ? '' : `${target.getFullYear()}-`}${pad(target.getMonth() + 1)}-${pad(target.getDate())}`
}

type UnitsBridge = { formatInt?: (value: number) => string }

/** 额度数字：千分位交给 units.js（随界面语言），拿不到桥就退回裸数字 */
export function amountLabel(value: number): string {
  const api = (typeof window === 'undefined' ? undefined : (window as unknown as { wbUnits?: UnitsBridge }).wbUnits)
  return api?.formatInt ? api.formatInt(value) : numberText(value)
}

// ─── 到期时间轴 ───

export type GrantParts = { value: string; unit: string; date: string }

/**
 * Magpie 插件给赠送批次的展示串惯例：「303 智点 · 12-08 到期」。
 * **只用来把一笔拆成「金额 / 日期」两段展示**，拆不出就整句列出；绝不据此推算余额或参与路由。
 */
const GRANT_VIEW_RE = /^([\d,]+(?:\.\d+)?)\s*(\S+?)\s*·\s*((?:\d{4}-)?\d{1,2}-\d{1,2}(?:\s+\d{1,2}:\d{2})?)\s*到期$/

export function grantPartsOf(view: string): GrantParts | null {
  const match = GRANT_VIEW_RE.exec(view.trim())
  if (!match) return null
  return { value: match[1], unit: match[2], date: match[3] }
}

/** 同一个到期日的几笔并成一行 */
export type GrantGroup = { date: string; values: string[]; unit: string; rows: UsageWindowReading[] }

export type GrantTimeline = {
  groups: GrantGroup[]
  /** 插件给的顺序本身就是从早到晚时才为 true：只有这时才敢标「最早 / 最晚」 */
  ordered: boolean
}

function dateRank(date: string): number | null {
  const match = /^(?:(\d{4})-)?(\d{1,2})-(\d{1,2})/.exec(date)
  if (!match) return null
  return Number(match[2]) * 100 + Number(match[3])
}

/** 允许跨一次年（12 月的批次排在 1 月前面） */
function isOrderedByDate(dates: string[]): boolean {
  const ranks = dates.map(dateRank)
  if (!ranks.length || ranks.some(rank => rank === null)) return false
  const values = ranks as number[]
  let wraps = 0
  for (let index = 1; index < values.length; index++) {
    if (values[index] < values[index - 1]) wraps++
  }
  if (wraps === 0) return true
  if (wraps > 1) return false
  const minIndex = values.indexOf(Math.min(...values))
  return values.slice(minIndex).every((value, index, rest) => index === 0 || value >= rest[index - 1])
}

/** 任何一笔的展示串不是惯例格式就返回 null，调用方退回整句列表。相邻且同到期日的笔并成一组，不求和、不改顺序。 */
export function grantTimelineOf(rows: UsageWindowReading[]): GrantTimeline | null {
  if (!rows.length) return null
  const parts = rows.map(row => grantPartsOf(row.view))
  if (parts.some(part => part === null)) return null
  const groups: GrantGroup[] = []
  rows.forEach((row, index) => {
    const part = parts[index] as GrantParts
    const last = groups[groups.length - 1]
    if (last && last.date === part.date && last.unit === part.unit) {
      last.rows.push(row)
      last.values.push(part.value)
    } else {
      groups.push({ date: part.date, values: [part.value], unit: part.unit, rows: [row] })
    }
  })
  return { groups, ordered: isOrderedByDate(groups.map(group => group.date)) }
}

/** 展示串里的月日 → 今年的那个时刻；已经过去了就当明年 */
export function grantExpiryTs(date: string, now: number): number | null {
  const match = /^(?:(\d{4})-)?(\d{1,2})-(\d{1,2})(?:\s+(\d{1,2}):(\d{2}))?/.exec(date)
  if (!match) return null
  const base = new Date(now)
  const year = match[1] ? Number(match[1]) : base.getFullYear()
  const at = (y: number) => new Date(y, Number(match[2]) - 1, Number(match[3]),
    match[4] ? Number(match[4]) : 23, match[5] ? Number(match[5]) : 59, 59, 0).getTime()
  const ts = at(year)
  if (!match[1] && ts <= now) return at(year + 1)
  return ts
}

/** 折叠块标题：「临时积分 · 9 笔」 */
export function foldTitleText(fold: SupplementFold): string {
  return t('{name} · {count} 笔', { name: fold.name, count: fold.rows.length })
}
