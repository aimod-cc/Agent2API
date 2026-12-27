import { formatNumber, formatUsageNumber } from './format'
import { t } from './i18n'
import {
  usageModelQuotasOf,
  usageNumberOrNull,
  usageWindowLabel,
  usageWindowView,
} from '../../../ui-shared/usage-readings'

export type UsageObject = Record<string, unknown>

export type QuotaTone = 'ok' | 'warning' | 'danger' | 'muted'

export type MobileWindowItem = {
  id: string
  group: string
  label: string
  window: string
  windowCode: string
  value: string
  percent: number | null
  remaining: number | null
  tone: QuotaTone
  unlimited: boolean
  windowSeconds: number | null
  countdownActive: boolean
  resetsAt: number | null
  effectiveResetAt: number | null
  resetInline: string
  resetVerbose: string
  resetExact: string
  resetOverdue: boolean
  expiresAt: number | null
  expiresAmount: number | null
  aside: boolean
  constrainedByModel: boolean
  modelResetsAt: number | null
}

export type MobileWindowGroup = {
  id: string
  name: string
  rows: MobileWindowItem[]
}

export type MobileGrantGroup = {
  date: string
  values: string[]
  unit: string
  count: number
}

export type MobileWindowFold = {
  name: string
  count: number
  earliestText: string
  soon: boolean
  timeline: MobileGrantGroup[] | null
  fallbackLines: string[]
}

export type MobileModelQuotaItem = {
  id: string
  name: string
  group: string
  window: string
  value: string
  percent: number | null
  tone: QuotaTone
  resetsAt: number | null
  resetInline: string
  resetExact: string
  resetOverdue: boolean
}

const SHORT_WINDOW_MAX_MS = 6 * 3_600_000
const SLIDING_RESET_TOLERANCE_MS = 120_000
const MODEL_RECONCILE_EPS = 0.01
const FOLD_THRESHOLD = 2
const INLINE_WINDOW_CAP = 4
const SOON_MS = 3 * 86_400_000
const GRANT_VIEW_RE = /^([\d,]+(?:\.\d+)?)\s*(\S+?)\s*·\s*((?:\d{4}-)?\d{1,2}-\d{1,2}(?:\s+\d{1,2}:\d{2})?)\s*到期$/

export function objectOf(value: unknown): UsageObject | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as UsageObject
    : null
}

export function stringOf(value: unknown): string {
  return typeof value === 'string' ? value.trim() : ''
}

export function validTs(value: unknown): number | null {
  const num = usageNumberOrNull(value)
  return num !== null && num > 0 && num <= 8.64e15 ? num : null
}

export function isCountUnit(unit: string): boolean {
  const n = unit.trim().toLowerCase()
  return n === '次' || n === 'request' || n === 'requests' || n === 'call' || n === 'calls'
}

export function isPercentUnit(unit: string): boolean {
  const n = unit.trim().toLowerCase()
  return n === '%' || n === 'percent' || n === 'percentage'
}

export function formatNumForUnit(value: number, unit: string): string {
  return isCountUnit(unit) ? formatNumber(value) : formatUsageNumber(value)
}

function pad2(n: number): string {
  return String(n).padStart(2, '0')
}

export function shortDateLabel(ts: number, now: number): string {
  const target = new Date(ts)
  const today = new Date(now)
  const sameYear = target.getFullYear() === today.getFullYear()
  return `${sameYear ? '' : `${target.getFullYear()}-`}${pad2(target.getMonth() + 1)}-${pad2(target.getDate())}`
}

export function shortDateTime(ts: number, now: number): string {
  const date = new Date(ts)
  if (Number.isNaN(date.getTime())) return ''
  const nowDate = new Date(now)
  const hm = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
  const md = `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
  return date.getFullYear() === nowDate.getFullYear()
    ? `${md} ${hm}`
    : `${date.getFullYear()}-${md} ${hm}`
}

function windowOrderRank(code: string): number {
  switch (code.trim().toLowerCase()) {
    case '5h': return 0
    case 'daily': return 1
    case 'weekly': return 2
    case 'monthly': return 3
    case 'mcp_daily': return 4
    case 'mcp_weekly': return 5
    case 'mcp_monthly': return 6
    case 'mcp': return 7
    default: return 8
  }
}

export function windowCodeLabel(code: string): string {
  switch (code.trim().toLowerCase()) {
    case '5h': return t('{n} 小时', { n: 5 })
    case 'weekly': return t('每周')
    case 'monthly': return t('每月')
    case 'daily': return t('每日')
    case 'mcp_monthly': return t('MCP 每月')
    case 'mcp_weekly': return t('MCP 每周')
    case 'mcp_daily': return t('MCP 每日')
    case 'mcp': return t('MCP 工具')
    default: return code.trim()
  }
}

function isShortCode(code: string): boolean {
  return code === '5h' || code === 'daily'
}

function isLongCode(code: string): boolean {
  return code === 'weekly' || code === 'monthly'
}

export function compactDuration(ms: number): string {
  const mins = Math.max(1, Math.round(ms / 60_000))
  if (mins < 60) return t('{n}分', { n: mins })
  const hours = Math.floor(mins / 60)
  const restMins = mins % 60
  if (hours < 24) {
    return restMins ? t('{h}时{m}分', { h: hours, m: restMins }) : t('{h}小时', { h: hours })
  }
  const days = Math.floor(hours / 24)
  const restHours = hours % 24
  return restHours ? t('{d}天{h}时', { d: days, h: restHours }) : t('{d}天', { d: days })
}

function formatResetAt(ts: number, now: number): string {
  const date = new Date(ts)
  if (Number.isNaN(date.getTime())) return ''
  const today = new Date(now)
  const hm = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
  if (
    date.getFullYear() === today.getFullYear()
    && date.getMonth() === today.getMonth()
    && date.getDate() === today.getDate()
  ) {
    return hm
  }
  const tomorrow = new Date(today.getFullYear(), today.getMonth(), today.getDate() + 1)
  if (
    date.getFullYear() === tomorrow.getFullYear()
    && date.getMonth() === tomorrow.getMonth()
    && date.getDate() === tomorrow.getDate()
  ) {
    return t('明天 {time}', { time: hm })
  }
  return `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${hm}`
}

function formatCountdown(resetsAt: number, now: number): {
  inline: string
  verbose: string
  overdue: boolean
} {
  const diff = resetsAt - now
  if (diff <= 0) {
    return { inline: t('应已恢复'), verbose: t('已过预计恢复时刻'), overdue: true }
  }
  if (diff < 60_000) {
    return { inline: t('即将恢复'), verbose: t('不到 1 分钟后恢复'), overdue: false }
  }
  const d = compactDuration(diff)
  return { inline: d, verbose: t('{time}后恢复', { time: d }), overdue: false }
}

function hasActiveCountdown(
  row: {
    unlimited: boolean
    resetsAt: number | null
    percent: number | null
    countdownActive: boolean
    windowSeconds: number | null
    windowCode: string
  },
  referenceNow: number,
): boolean {
  if (row.unlimited || row.resetsAt === null) return false
  const isFull = row.percent !== null && row.percent >= 100
  if (!isFull) return true
  if (row.countdownActive) return true
  if (referenceNow <= 0) return false
  const durMs = row.windowSeconds && row.windowSeconds > 0
    ? row.windowSeconds * 1000
    : row.windowCode === '5h'
      ? 5 * 3_600_000
      : row.windowCode === 'weekly'
        ? 7 * 86_400_000
        : null
  if (durMs === null) return false
  const rem = row.resetsAt - referenceNow
  return rem > 0 && rem <= durMs - SLIDING_RESET_TOLERANCE_MS
}

export function parseWindowsAndModels(
  data: UsageObject,
  now: number,
  referenceNow: number,
): { windows: MobileWindowItem[]; models: MobileModelQuotaItem[] } {
  const normalizedModels = usageModelQuotasOf(data)
  const models: MobileModelQuotaItem[] = normalizedModels.map(item => {
    const pct = item.remainingPercent
    const isFull = pct !== null && pct >= 100
    const resetAt = item.resetsAt !== null && !isFull ? item.resetsAt : null
    const cd = resetAt !== null ? formatCountdown(resetAt, now) : null
    const tone: QuotaTone = pct === null ? 'muted' : pct <= 0 ? 'danger' : pct < 20 ? 'warning' : 'ok'
    return {
      id: item.id,
      name: item.name,
      group: item.group,
      window: windowCodeLabel(item.window),
      value: pct !== null ? `${formatUsageNumber(pct)}%` : usageWindowView(item.row, t, formatUsageNumber),
      percent: pct,
      tone,
      resetsAt: resetAt,
      resetInline: cd ? cd.inline : '',
      resetExact: resetAt !== null ? formatResetAt(resetAt, now) : '',
      resetOverdue: Boolean(cd?.overdue),
    }
  })

  const rawWindows = Array.isArray(data.windows) ? data.windows : []
  const items: MobileWindowItem[] = []
  rawWindows.forEach((raw, index) => {
    const row = objectOf(raw)
    if (!row) return
    const label = usageWindowLabel(row.label, t)
    const group = stringOf(row.group)
    const windowCode = stringOf(row.window).toLowerCase()
    const winLabel = windowCodeLabel(stringOf(row.window)) || label
    if (!group && !winLabel) return
    const read = usageNumberOrNull(row.remainingPercent)
    const percent = read === null ? null : Math.max(0, Math.min(100, read))
    const unlimited = row.unlimited === true
    const windowUnit = stringOf(row.unit)
    const onlyPercent = usageNumberOrNull(row.remaining) === null
      && usageNumberOrNull(row.limit) === null && !unlimited
    const constrainedByModel = row.constrainedByModel === true
    const tone: QuotaTone = constrainedByModel && isLongCode(windowCode)
      ? 'muted'
      : unlimited
        ? 'ok'
        : percent === null
          ? 'muted'
          : percent <= 0
            ? 'danger'
            : percent < 20
              ? 'warning'
              : 'ok'
    const value = onlyPercent && percent !== null
      ? `${formatUsageNumber(percent)}%`
      : usageWindowView(row, t, v => formatNumForUnit(v, windowUnit))

    items.push({
      id: `${stringOf(row.key) || [group, winLabel].join('-')}-${index}`,
      group,
      label: label || [group, winLabel].filter(Boolean).join(' · '),
      window: winLabel,
      windowCode,
      value,
      percent,
      remaining: usageNumberOrNull(row.remaining),
      tone,
      unlimited,
      windowSeconds: usageNumberOrNull(row.windowSeconds),
      countdownActive: row.countdownActive === true,
      resetsAt: validTs(row.resetsAt),
      effectiveResetAt: null,
      resetInline: '',
      resetVerbose: '',
      resetExact: '',
      resetOverdue: false,
      expiresAt: validTs(row.expiresAt),
      expiresAmount: usageNumberOrNull(row.expiresAmount),
      aside: row.aside === true,
      constrainedByModel,
      modelResetsAt: validTs(row.modelResetsAt),
    })
  })

  if (items.length && normalizedModels.length) {
    const byGroup = new Map<string, MobileWindowItem[]>()
    for (const row of items) {
      if (row.aside || !row.group) continue
      const list = byGroup.get(row.group)
      if (list) list.push(row)
      else byGroup.set(row.group, [row])
    }
    for (const [groupName, groupRows] of byGroup) {
      if (groupRows.some(r => r.constrainedByModel)) continue
      const gKey = groupName.trim().toLowerCase()
      const gModels = normalizedModels.filter(m => m.group.trim().toLowerCase() === gKey)
      const explicit = gModels.filter(m => m.modelPercent !== null)
      const matched = explicit.length
        ? explicit.map(m => ({ percent: m.modelPercent!, resetsAt: m.modelResetsAt ?? m.resetsAt }))
        : gModels.filter(m => m.remainingPercent !== null).map(m => ({ percent: m.remainingPercent!, resetsAt: m.resetsAt }))
      if (!matched.length) continue
      const maxModelPct = Math.max(...matched.map(m => m.percent))
      const minWinPct = Math.min(...groupRows.map(r => (r.unlimited ? 100 : r.percent ?? Infinity)))
      if (!(maxModelPct + MODEL_RECONCILE_EPS < minWinPct)) continue

      const resets = matched.filter(m => m.percent < 100 && m.resetsAt !== null).map(m => m.resetsAt!)
      const future = resets.filter(at => at > now)
      const modelReset = future.length ? Math.min(...future) : resets.length ? Math.min(...resets) : null
      const isLongReset = modelReset !== null && modelReset - now > SHORT_WINDOW_MAX_MS
      const shortRows = groupRows.filter(r => isShortCode(r.windowCode))
      const pctText = `${formatUsageNumber(maxModelPct)}%`
      const nextTone: QuotaTone = maxModelPct <= 0 ? 'danger' : maxModelPct < 20 ? 'warning' : 'ok'

      if (shortRows.length && !isLongReset) {
        const target = shortRows[0]
        target.percent = maxModelPct
        target.unlimited = false
        target.value = pctText
        target.tone = nextTone
        if (maxModelPct < 100 && modelReset !== null) target.resetsAt = modelReset
      } else if (shortRows.length) {
        const target = shortRows[0]
        target.percent = maxModelPct
        target.unlimited = false
        target.value = pctText
        target.tone = nextTone
        target.resetsAt = null
        target.constrainedByModel = true
        target.modelResetsAt = modelReset
        for (const r of groupRows) {
          if (isLongCode(r.windowCode) && (r.unlimited || (r.percent !== null && r.percent > maxModelPct + MODEL_RECONCILE_EPS))) {
            r.constrainedByModel = true
            r.modelResetsAt = modelReset
            r.tone = 'muted'
          }
        }
      } else {
        const target = groupRows.find(r => isLongCode(r.windowCode)) ?? groupRows[0]
        target.percent = maxModelPct
        target.unlimited = false
        target.value = pctText
        target.tone = nextTone
        if (maxModelPct < 100 && modelReset !== null) target.resetsAt = modelReset
      }
    }
  }

  for (const row of items) {
    let eff: number | null = null
    if (row.constrainedByModel && isLongCode(row.windowCode)) {
      eff = null
    } else if (row.constrainedByModel && isShortCode(row.windowCode)) {
      eff = row.modelResetsAt
    } else if (hasActiveCountdown(row, referenceNow)) {
      eff = row.resetsAt
    }
    row.effectiveResetAt = eff
    if (eff !== null) {
      const cd = formatCountdown(eff, now)
      row.resetInline = cd.inline
      row.resetVerbose = cd.verbose
      row.resetExact = formatResetAt(eff, now)
      row.resetOverdue = cd.overdue
    }
  }

  return { windows: items, models }
}

export function buildWindowGroups(rows: MobileWindowItem[]): MobileWindowGroup[] {
  const map = new Map<string, MobileWindowGroup>()
  for (const row of rows) {
    const key = row.group || '__ungrouped__'
    let grp = map.get(key)
    if (!grp) {
      grp = { id: key, name: row.group, rows: [] }
      map.set(key, grp)
    }
    grp.rows.push(row)
  }
  for (const grp of map.values()) {
    grp.rows.sort((a, b) => windowOrderRank(a.windowCode) - windowOrderRank(b.windowCode))
  }
  return [...map.values()]
}

export function buildFolds(rows: MobileWindowItem[], now: number): {
  visible: MobileWindowItem[]
  folds: MobileWindowFold[]
  hiddenPrimaryCount: number
} {
  const primary = rows.filter(r => !r.aside)
  const supplement = rows.filter(r => r.aside)
  const grouped = primary.some(r => Boolean(r.group))

  const byName = new Map<string, MobileWindowItem[]>()
  for (const row of supplement) {
    const list = byName.get(row.window)
    if (list) list.push(row)
    else byName.set(row.window, [row])
  }

  const foldedIds = new Set<string>()
  const folds: MobileWindowFold[] = []
  for (const [name, list] of byName) {
    if (list.length < FOLD_THRESHOLD) continue
    for (const r of list) foldedIds.add(r.id)

    const candidates: Array<{ at: number; amount: number | null }> = []
    for (const r of list) {
      if (r.expiresAt !== null && r.expiresAt > now) {
        candidates.push({ at: r.expiresAt, amount: r.expiresAmount ?? r.remaining })
      }
    }
    if (!candidates.length && byName.size === 1) {
      for (const r of primary) {
        if (r.expiresAt !== null && r.expiresAt > now) {
          candidates.push({ at: r.expiresAt, amount: r.expiresAmount })
        }
      }
    }
    let earliestText = ''
    let soon = false
    if (candidates.length) {
      const soonest = candidates.reduce((a, b) => (b.at < a.at ? b : a))
      soon = soonest.at - now <= SOON_MS
      const date = shortDateLabel(soonest.at, now)
      earliestText = soonest.amount !== null
        ? t('最早 {amount} · {date} 到期', { amount: formatUsageNumber(soonest.amount), date })
        : t('最早 {date} 到期', { date })
    }

    const parsed = list.map(r => {
      const m = GRANT_VIEW_RE.exec(r.value.trim())
      return m ? { value: m[1], unit: m[2], date: m[3] } : null
    })
    let timeline: MobileGrantGroup[] | null = null
    if (parsed.every(Boolean)) {
      const groups: MobileGrantGroup[] = []
      for (const item of parsed) {
        if (!item) continue
        const last = groups[groups.length - 1]
        if (last && last.date === item.date && last.unit === item.unit) {
          last.values.push(item.value)
          last.count++
        } else {
          groups.push({ date: item.date, values: [item.value], unit: item.unit, count: 1 })
        }
      }
      timeline = groups
    }

    folds.push({
      name,
      count: list.length,
      earliestText,
      soon,
      timeline,
      fallbackLines: list.map(r => r.value),
    })
  }

  const hiddenPrimary = grouped ? [] : primary.slice(INLINE_WINDOW_CAP)
  const hiddenIds = new Set<string>(foldedIds)
  for (const r of hiddenPrimary) hiddenIds.add(r.id)
  const visible = rows.filter(r => !hiddenIds.has(r.id))
  return { visible, folds, hiddenPrimaryCount: hiddenPrimary.length }
}

export function pickTopResetText(
  rows: MobileWindowItem[],
  models: MobileModelQuotaItem[],
  now: number,
): string {
  const exhaustedLongByGroup = new Map<string, number>()
  for (const r of rows) {
    if (r.aside || !isLongCode(r.windowCode) || r.unlimited) continue
    const exhausted = (r.percent !== null && r.percent <= 0) || (r.remaining !== null && r.remaining <= 0)
    if (!exhausted || r.resetsAt === null || r.resetsAt <= now) continue
    const prev = exhaustedLongByGroup.get(r.group)
    if (prev === undefined || r.resetsAt > prev) exhaustedLongByGroup.set(r.group, r.resetsAt)
  }

  const effective: number[] = []
  let lowCount = 0
  for (const r of rows) {
    if (r.aside || r.unlimited) continue
    const low = r.percent !== null ? r.percent < 20 : r.remaining !== null && r.remaining <= 0
    if (!low) continue
    lowCount++
    const blocked = isShortCode(r.windowCode) ? exhaustedLongByGroup.get(r.group) : undefined
    const modelReset = r.constrainedByModel && r.modelResetsAt !== null && r.modelResetsAt > now ? r.modelResetsAt : null
    const candidate = blocked !== undefined ? blocked : (r.resetsAt !== null && r.resetsAt > now ? r.resetsAt : modelReset)
    if (candidate !== null) effective.push(candidate)
  }

  if (!effective.length) {
    for (const m of models) {
      if (m.percent !== null && m.percent < 20 && m.resetsAt !== null && m.resetsAt > now) {
        effective.push(m.resetsAt)
      }
    }
  }
  if (!effective.length) return ''
  const soonest = Math.min(...effective)
  const diff = soonest - now
  if (diff < 60_000) return t('即将恢复')
  const distinct = new Set(effective.map(ts => Math.round(ts / 60_000)))
  const dur = compactDuration(diff)
  return (lowCount > 1 && distinct.size > 1) || distinct.size > 1
    ? t('最快 {time}后恢复', { time: dur })
    : t('{time}后恢复', { time: dur })
}
