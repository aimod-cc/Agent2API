import { t } from '../i18n'
import { formatTime, type UsageEntry } from './accounts-shared'
import { creditPacksOf, snapshotReadingOf, usageUnitLabel, type UsageAggregate } from '../../../ui-shared/usage-readings'
import {
  creditExpiryUnitOf, expiringCreditOf, type ExpiringCredit,
} from '../../../ui-shared/credit-expiry'

export type CreditRow = {
  name: string
  rawName: string
  displayTitle: string
  category?: string
  reasonNote?: string
  /** 右侧读数：『剩 x / y [单位]』；一个数都读不到时给「—」 */
  view: string
  tone: 'ok' | 'warn' | 'bad' | 'muted'
  /** **剩余**百分比（条画的是剩余，与其余几处同向）；null = 不画条 */
  percent: number | null
  /** 「领取 … · 到期 …」那一行（两边都没有就 null） */
  window: string | null
  /** 悬停全文（完整时刻、来源、为什么没条 —— 界面上不放长句的原因） */
  title: string
  spent: boolean
  snapshot?: boolean
  /** 流水一笔的带符号金额（仅 record: true 时有值） */
  amount: number | null
  remainValue: number | null
  unitLabel: string
  expiry: ExpiringCredit | null
  atMs: number | null
  expireAtMs: number | null
  expired: boolean
  shortTime: string | null
  shortClock: string | null
  shortExpire: string | null
  dateGroupKey: string
  dateGroupLabel: string
}

export function creditNumber(value: number): string {
  const rounded = Number(value.toFixed(2))
  return rounded.toLocaleString('en-US', { maximumFractionDigits: 2 })
}

function numberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '') return null
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : null
}

function pad2(part: number): string {
  return String(part).padStart(2, '0')
}

function detailTime(value: number): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${pad2(date.getHours())}:${pad2(date.getMinutes())}`
}

export function shortDateTime(value: number, now = Date.now()): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  const nowDate = new Date(now)
  const hm = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
  const md = `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
  return date.getFullYear() === nowDate.getFullYear()
    ? `${md} ${hm}`
    : `${date.getFullYear()}-${md} ${hm}`
}

function shortClock(value: number): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
}

function dayDiffFromNow(targetMs: number, now: number): number {
  const target = new Date(targetMs)
  const base = new Date(now)
  const targetDay = Date.UTC(target.getFullYear(), target.getMonth(), target.getDate())
  const baseDay = Date.UTC(base.getFullYear(), base.getMonth(), base.getDate())
  return Math.round((targetDay - baseDay) / 86_400_000)
}

function dateGroupInfo(atMs: number | null, now: number): { key: string; label: string } {
  if (atMs === null || atMs <= 0) {
    return { key: 'undated', label: t('其他记录') }
  }
  const date = new Date(atMs)
  if (Number.isNaN(date.getTime())) {
    return { key: 'undated', label: t('其他记录') }
  }
  const md = `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
  const key = `${date.getFullYear()}-${md}`
  const diff = dayDiffFromNow(atMs, now)
  if (diff === 0) return { key, label: t('今天 · {date}', { date: md }) }
  if (diff === -1) return { key, label: t('昨天 · {date}', { date: md }) }
  const nowYear = new Date(now).getFullYear()
  return { key, label: date.getFullYear() === nowYear ? md : key }
}

function shortExpireLabel(options: {
  daily: boolean
  rolling: boolean
  resetAt: number | null
  expireAt: number | null
  expired: boolean
  now: number
}): string | null {
  const { daily, rolling, resetAt, expireAt, expired, now } = options
  if (daily) return t('每日重置')
  if (rolling && resetAt !== null && resetAt > 0) {
    return t('重置 {date}', { date: shortDateTime(resetAt, now) })
  }
  if (expireAt === null || expireAt <= 0) return null
  if (expired) return t('已过期')
  const date = new Date(expireAt)
  if (Number.isNaN(date.getTime())) return null
  const diff = dayDiffFromNow(expireAt, now)
  const hm = `${pad2(date.getHours())}:${pad2(date.getMinutes())}`
  if (diff === 0) return t('今天 {time} 到期', { time: hm })
  if (diff === 1) return t('明天 {time} 到期', { time: hm })
  const md = `${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
  const datePart = date.getFullYear() === new Date(now).getFullYear() ? md : `${date.getFullYear()}-${md}`
  return t('{date} 到期', { date: datePart })
}

function parseTitleParts(rawName: string, isRecord: boolean, amount: number | null): {
  category?: string
  displayTitle: string
} {
  const matched = rawName.match(/^[【\[]([^】\]]+)[】\]]\s*(.+)$/)
  if (matched) {
    return {
      category: matched[1].trim(),
      displayTitle: matched[2].trim() || rawName,
    }
  }
  if (isRecord) {
    if (rawName.includes('过期')) return { category: t('过期'), displayTitle: rawName }
    if (rawName.includes('登录')) return { category: t('登录'), displayTitle: rawName }
    if (amount !== null && amount < 0) return { category: t('扣减'), displayTitle: rawName }
  }
  return { displayTitle: rawName }
}

function unitLabel(unit: string): string {
  return usageUnitLabel(unit, t)
}

export function creditRowsOf(entry: UsageEntry, now = Date.now()): CreditRow[] {
  const packs = creditPacksOf(entry)
  const defaultUnit = creditExpiryUnitOf(entry)
  return packs.map(pack => {
    const snapshot = snapshotReadingOf(pack, t, creditNumber)
    if (snapshot) {
      const window = snapshot.daily ? t('每日重置') : null
      return {
        name: snapshot.name,
        rawName: snapshot.name,
        displayTitle: snapshot.name,
        category: snapshot.daily ? t('每日重置') : undefined,
        view: snapshot.view,
        tone: snapshot.tone,
        percent: null,
        window,
        title: [snapshot.name, snapshot.view, window].filter(Boolean).join(' · '),
        spent: false,
        snapshot: true,
        amount: null,
        remainValue: null,
        unitLabel: unitLabel(String(pack?.unit || '').trim()),
        expiry: null,
        atMs: null,
        expireAtMs: null,
        expired: false,
        shortTime: null,
        shortClock: null,
        shortExpire: window,
        dateGroupKey: 'undated',
        dateGroupLabel: t('其他记录'),
      }
    }

    const rawName = String(pack?.name || '').trim() || t('积分包')

    if (pack?.record === true) {
      const amount = numberOrNull(pack?.amount)
      const unit = String(pack?.unit || '').trim()
      const displayUnit = unit ? unitLabel(unit) : ''
      const at = numberOrNull(pack?.at)
      const expireAt = numberOrNull(pack?.expireAt)
      const expired = expireAt !== null && expireAt > 0 && expireAt <= now
      const value = amount === null ? '—' : `${amount > 0 ? '+' : '-'}${creditNumber(Math.abs(amount))}`
      const view = displayUnit && value !== '—' ? `${value} ${displayUnit}` : value
      const parts: string[] = []
      if (at !== null && at > 0) parts.push(detailTime(at))
      if (expireAt !== null && expireAt > 0) {
        parts.push(expired ? t('已过期') : t('{time} 到期', { time: detailTime(expireAt) }))
      }
      const remark = String(pack?.remark || '').trim()
      const parsed = parseTitleParts(rawName, true, amount)
      const atMs = at !== null && at > 0 ? at : null
      const group = dateGroupInfo(atMs, now)

      return {
        name: rawName,
        rawName,
        displayTitle: parsed.displayTitle,
        category: parsed.category,
        reasonNote: remark || undefined,
        view,
        tone: amount !== null && amount < 0 ? 'muted' : 'ok',
        percent: null,
        window: parts.length ? parts.join(' · ') : null,
        title: [
          rawName,
          view,
          atMs ? formatTime(atMs) : '',
          expireAt !== null && expireAt > 0
            ? (expired ? t('已过期（{time}）', { time: formatTime(expireAt) }) : t('到期 {time}', { time: formatTime(expireAt) }))
            : '',
          remark,
        ].filter(Boolean).join(' · '),
        spent: false,
        amount,
        remainValue: null,
        unitLabel: displayUnit,
        expiry: null,
        atMs,
        expireAtMs: expireAt !== null && expireAt > 0 ? expireAt : null,
        expired,
        shortTime: atMs ? shortDateTime(atMs, now) : null,
        shortClock: atMs ? shortClock(atMs) : null,
        shortExpire: shortExpireLabel({
          daily: false,
          rolling: false,
          resetAt: null,
          expireAt: expireAt !== null && expireAt > 0 ? expireAt : null,
          expired,
          now,
        }),
        dateGroupKey: group.key,
        dateGroupLabel: group.label,
      }
    }

    const unit = String(pack?.unit || '').trim()
    const displayUnit = unit ? unitLabel(unit) : ''
    const total = numberOrNull(pack?.total)
    const used = numberOrNull(pack?.used)
    const remain = numberOrNull(pack?.remain)
    const unlimited = pack?.unlimited === true
    const grantAt = numberOrNull(pack?.grantAt)
    const startAt = numberOrNull(pack?.startAt)
    const expireAt = numberOrNull(pack?.expireAt)
    const daily = pack?.daily === true
    const rolling = pack?.rolling === true
    const resetAt = numberOrNull(pack?.resetAt)
    const declaredPercent = numberOrNull(pack?.remainingPercent)
    const reason = String(pack?.grantReason || '').trim()
    const expired = expireAt !== null && expireAt > 0 && expireAt <= now

    const hasTotal = total !== null && total > 0
    const amount = unlimited
      ? t('不限')
      : remain !== null
        ? hasTotal
          ? t('剩 {remaining} / {total}', { remaining: creditNumber(remain), total: creditNumber(total) })
          : t('剩 {remaining}', { remaining: creditNumber(remain) })
        : used !== null
          ? t('已用 {used}', { used: creditNumber(used) })
          : declaredPercent !== null
            ? t('剩余 {percent}%', { percent: Math.round(declaredPercent) })
            : '—'
    const view = !unlimited && displayUnit && amount !== '—' ? `${amount} ${displayUnit}` : amount
    const percent = hasTotal && remain !== null
      ? Math.max(0, Math.min(100, (remain / total) * 100))
      : declaredPercent === null ? null : Math.max(0, Math.min(100, declaredPercent))

    const exhausted = (remain !== null && remain <= 0)
      || (remain === null && used !== null && hasTotal && used >= total)
    const spent = !unlimited && !daily && !rolling && (exhausted || expired)

    const parts: string[] = []
    if (grantAt !== null && grantAt > 0) {
      parts.push(t('{time} 领取', { time: detailTime(grantAt) }))
    } else if (startAt !== null && startAt > 0) {
      parts.push(t('{time} 生效', { time: detailTime(startAt) }))
    }
    if (daily) {
      parts.push(t('每日重置'))
    } else if (rolling && resetAt !== null && resetAt > 0) {
      parts.push(t('重置 {date}', { date: detailTime(resetAt) }))
    } else if (expireAt !== null && expireAt > 0) {
      parts.push(expired ? t('已过期') : t('{time} 到期', { time: detailTime(expireAt) }))
    }
    if (reason) parts.push(reason)

    const tone: CreditRow['tone'] = expired || remain === 0
      ? 'muted'
      : percent !== null && percent < 20
        ? 'warn'
        : remain === null && used === null && !unlimited
          ? 'muted'
          : 'ok'

    const atMs = grantAt !== null && grantAt > 0
      ? grantAt
      : startAt !== null && startAt > 0
        ? startAt
        : null
    const parsed = parseTitleParts(rawName, false, null)
    const category = parsed.category || (daily ? t('每日重置') : rolling ? t('周期重置') : undefined)
    const group = dateGroupInfo(atMs, now)

    const title = [
      rawName,
      view,
      grantAt !== null && grantAt > 0
        ? t('领取 {time}', { time: formatTime(grantAt) })
        : startAt !== null && startAt > 0
          ? t('生效 {time}', { time: formatTime(startAt) })
          : '',
      expireAt !== null && expireAt > 0
        ? (expired
          ? t('已过期（{time}）', { time: formatTime(expireAt) })
          : t('到期 {time}', { time: formatTime(expireAt) }))
        : '',
      daily ? t('每日重置（额度按周期回满，不是作废）') : '',
      reason,
      percent === null && remain !== null ? t('上游未给总量，画不出剩余比例') : '',
      used !== null && total !== null ? t('已用 {used} / 共 {total}', { used: creditNumber(used), total: creditNumber(total) }) : '',
    ].filter(Boolean).join(' · ')

    return {
      name: rawName,
      rawName,
      displayTitle: parsed.displayTitle,
      category,
      reasonNote: reason && reason !== rawName ? reason : undefined,
      view,
      tone,
      percent,
      window: parts.length ? parts.join(' · ') : null,
      title,
      spent,
      amount: null,
      remainValue: remain,
      unitLabel: displayUnit || (defaultUnit ? unitLabel(defaultUnit) : ''),
      expiry: expiringCreditOf(pack, defaultUnit, now),
      atMs,
      expireAtMs: expireAt !== null && expireAt > 0 ? expireAt : null,
      expired,
      shortTime: atMs
        ? (grantAt !== null && grantAt > 0
          ? t('{time} 领取', { time: shortDateTime(atMs, now) })
          : t('{time} 生效', { time: shortDateTime(atMs, now) }))
        : null,
      shortClock: atMs ? shortClock(atMs) : null,
      shortExpire: shortExpireLabel({
        daily,
        rolling,
        resetAt: resetAt !== null && resetAt > 0 ? resetAt : null,
        expireAt: expireAt !== null && expireAt > 0 ? expireAt : null,
        expired,
        now,
      }),
      dateGroupKey: group.key,
      dateGroupLabel: group.label,
    }
  })
}

/** 去掉与顶部总积分完全重复的裸快照行（如智谱清言第一行「积分 剩 71145.01」），保留有独立信息量的数据。 */
export function filterRedundantAggregateRows(
  rows: CreditRow[],
  aggregate: UsageAggregate | null,
): CreditRow[] {
  if (!aggregate || aggregate.unlimited || aggregate.remaining === null || rows.length <= 1) {
    return rows
  }
  const aggRemaining = aggregate.remaining
  const filtered = rows.filter(row => {
    const isBareSummary = !row.snapshot
      && row.amount === null
      && row.percent === null
      && !row.window
      && !row.expiry
      && row.remainValue !== null
      && Math.abs(row.remainValue - aggRemaining) < 0.01
      && (row.rawName === '积分' || row.rawName === t('积分'))
    return !isBareSummary
  })
  return filtered.length > 0 ? filtered : rows
}

export type CreditDateGroup = {
  key: string
  label: string
  rows: CreditRow[]
  summaryText: string | null
}

/** 按领取 / 发生日期归档（最近日期在前，无日期排在最后）；同日内保留后端原始顺序。 */
export function groupCreditRowsByDate(rows: CreditRow[]): CreditDateGroup[] {
  const byKey = new Map<string, { label: string; rows: CreditRow[] }>()
  for (const row of rows) {
    const existing = byKey.get(row.dateGroupKey)
    if (existing) {
      existing.rows.push(row)
    } else {
      byKey.set(row.dateGroupKey, { label: row.dateGroupLabel, rows: [row] })
    }
  }
  const sortedKeys = [...byKey.keys()].sort((a, b) => {
    if (a === 'undated') return 1
    if (b === 'undated') return -1
    return b.localeCompare(a)
  })
  return sortedKeys.map(key => {
    const entry = byKey.get(key)!
    const units = new Set(entry.rows.map(r => r.unitLabel).filter(Boolean))
    const canSumRemain = units.size === 1 && entry.rows.every(r => r.amount === null && r.remainValue !== null)
    const summaryText = canSumRemain
      ? t('余 {value} {unit}', {
          value: creditNumber(entry.rows.reduce((sum, r) => sum + (r.remainValue ?? 0), 0)),
          unit: [...units][0],
        }).trim()
      : t('{count} 份', { count: entry.rows.length })
    return {
      key,
      label: entry.label,
      rows: entry.rows,
      summaryText,
    }
  })
}
