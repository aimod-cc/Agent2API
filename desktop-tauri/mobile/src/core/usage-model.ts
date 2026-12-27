import type {
  Account,
  AccountFeatureFlags,
  AccountQueryGroup,
  DailyBurnSummary,
  UsageRow,
} from './api'
import { formatDateTime, formatUsageNumber } from './format'
import { t } from './i18n'
import {
  buildFolds,
  buildWindowGroups,
  formatNumForUnit,
  isPercentUnit,
  objectOf,
  parseWindowsAndModels,
  pickTopResetText,
  shortDateLabel,
  shortDateTime,
  stringOf,
  validTs,
  windowCodeLabel,
  type MobileGrantGroup,
  type MobileModelQuotaItem,
  type MobileWindowFold,
  type MobileWindowGroup,
  type MobileWindowItem,
  type QuotaTone,
  type UsageObject,
} from './usage-windows-model'
import {
  creditExpiryLabel,
  creditExpirySummaryOf,
  creditExpiryText,
  creditExpiryUnitOf,
  expiringCreditOf,
  expiringCreditsOf,
  isCreditExpiringToday,
} from '../../../ui-shared/credit-expiry'
import {
  balanceWalletOf,
  creditPacksOf,
  creditStatisticsWalletsOf,
  isSingleScalarBalanceWindows,
  isSnapshotWallet,
  isUsageNoQuota,
  snapshotReadingOf,
  snapshotReadingsOf,
  usageAggregateOf,
  usageAvailableViewOf,
  usageEmptyStateOf,
  usageHeadlineAmountOf,
  usageNumberOrNull,
  usageSupplementReadingsOf,
  usageUnitLabel,
  usageWarningsOf,
} from '../../../ui-shared/usage-readings'
import {
  usageAgeText,
  usageCompactAgeText,
  usageFailureDetail,
  usageFailureMessage,
  usageQueryNoticeOf,
  usageQueryNoticeToneOf,
} from '../../../ui-shared/usage-query-state'

export {
  shortDateLabel,
  windowCodeLabel,
  type MobileGrantGroup,
  type MobileModelQuotaItem,
  type MobileWindowFold,
  type MobileWindowGroup,
  type MobileWindowItem,
  type QuotaTone,
}

export type MobileCreditPackItem = {
  key: string
  title: string
  category?: string
  view: string
  tone: QuotaTone
  percent: number | null
  spent: boolean
  isLedger: boolean
  amount: number | null
  shortTime?: string
  shortExpire?: string
  expiryTag?: string
  expiringToday?: boolean
  expired: boolean
  note?: string
}

export type MobileQuotaRow = {
  label: string
  value: string
  key?: string
}

export type MobileQuotaView = {
  kind: 'windows' | 'balance' | 'notice' | 'error' | 'empty' | 'unqueried'
  tone: QuotaTone
  hasReading: boolean
  summary: string
  planBadge: string
  planIsFree: boolean
  resetDate: string
  headline: {
    value: string
    unit: string
    total: string
    percent: number | null
    unlimited: boolean
    sub: string
  } | null
  windowGroups: MobileWindowGroup[]
  allWindows: MobileWindowItem[]
  hiddenPrimaryCount: number
  folds: MobileWindowFold[]
  topResetText: string
  models: MobileModelQuotaItem[]
  credits: {
    active: MobileCreditPackItem[]
    spent: MobileCreditPackItem[]
    isPureLedger: boolean
    incomeSum: number
    outSum: number
    expiryBadge: string
    expirySummary: string
    expiryToday: string
  } | null
  rows: MobileQuotaRow[]
  messages: string[]
  warnings: string[]
  failure: {
    summary: string
    detail: string
    notice: boolean
    code?: string | number | null
  } | null
  stale: boolean
  updatedAt: number
  freshnessCompact: string
  freshnessFull: string
  dailyBurn: {
    compact: string
    detail: string
    sampling: boolean
    lowEstimate: boolean
  } | null
  hasLiveCountdown: boolean
}

export type GroupQuotaDisplay = {
  tone: QuotaTone
  primaryLabel: string
  primaryValue: string
  ratioItems: Array<{ label: string; value: string; tone: QuotaTone }>
  note: string
  expiryBadge: string
  burnText: string
  failedCount: number
  verificationCount: number
}

function amountText(value: unknown, unit: string): string {
  const num = usageNumberOrNull(value)
  if (num === null) return ''
  const label = unit ? usageUnitLabel(unit, t) : ''
  return [formatNumForUnit(num, unit), label].filter(Boolean).join(' ')
}

function isFreePlan(name: string): boolean {
  return /^(?:free|免费|个人免费版|free\s+tier|hobby|starter)$/i.test(name.trim())
}

function compactPlanLabel(name: string): string {
  const trimmed = name.trim()
  if (!trimmed) return ''
  return trimmed.length > 18 ? `${trimmed.slice(0, 17)}…` : trimmed
}

function unitOf(data: UsageObject): string {
  const direct = stringOf(data.unit)
  if (direct) return direct
  const sources = Array.isArray(data.quotaSources) ? data.quotaSources : []
  const account = sources.map(objectOf).find(s => s?.id === 'account')
  const fromSource = stringOf(account?.unit)
  if (fromSource) return fromSource
  const fromHeadline = stringOf(usageHeadlineAmountOf(data)?.unit)
  if (fromHeadline) return fromHeadline
  return Object.prototype.hasOwnProperty.call(data, 'totalLeft') ? '积分' : ''
}

function parseCredits(data: UsageObject, now: number): MobileQuotaView['credits'] {
  const packs = creditPacksOf(data)
  if (!packs.length) return null
  const defaultUnit = creditExpiryUnitOf(data)
  const active: MobileCreditPackItem[] = []
  const spent: MobileCreditPackItem[] = []
  const expiringList = expiringCreditsOf(data, now)

  packs.forEach((pack, index) => {
    const snap = snapshotReadingOf(pack, t, formatUsageNumber)
    if (snap) {
      active.push({
        key: `snap-${index}`,
        title: snap.name,
        category: snap.daily ? t('每日重置') : undefined,
        view: snap.view,
        tone: snap.tone === 'ok' ? 'ok' : 'muted',
        percent: null,
        spent: false,
        isLedger: false,
        amount: null,
        shortExpire: snap.daily ? t('每日重置') : undefined,
        expired: false,
      })
      return
    }

    const rawName = stringOf(pack.name || pack.displayName) || t('积分包')
    const unit = stringOf(pack.unit) || defaultUnit
    const unitDisplay = unit ? usageUnitLabel(unit, t) : ''

    if (pack.record === true) {
      const amount = usageNumberOrNull(pack.amount)
      const at = validTs(pack.at)
      const expireAt = validTs(pack.expireAt)
      const expired = expireAt !== null && expireAt <= now
      const signVal = amount === null ? '—' : `${amount > 0 ? '+' : '-'}${formatUsageNumber(Math.abs(amount))}`
      const view = unitDisplay && signVal !== '—' ? `${signVal} ${unitDisplay}` : signVal
      const matched = rawName.match(/^[【\[]([^】\]]+)[】\]]\s*(.+)$/)
      const category = matched ? matched[1].trim() : amount !== null && amount < 0 ? t('扣减') : undefined
      const title = matched ? matched[2].trim() || rawName : rawName
      active.push({
        key: `rec-${index}`,
        title,
        category,
        view,
        tone: amount !== null && amount < 0 ? 'muted' : 'ok',
        percent: null,
        spent: false,
        isLedger: true,
        amount,
        shortTime: at ? shortDateTime(at, now) : undefined,
        shortExpire: expireAt ? (expired ? t('已过期') : t('{date} 到期', { date: shortDateLabel(expireAt, now) })) : undefined,
        expired,
        note: stringOf(pack.remark) || undefined,
      })
      return
    }

    const remain = usageNumberOrNull(pack.remain ?? pack.remaining ?? pack.balance ?? pack.available)
    const total = usageNumberOrNull(pack.total ?? pack.limit)
    const used = usageNumberOrNull(pack.used)
    const unlimited = pack.unlimited === true || total === -1
    const expireAt = validTs(pack.expireAt ?? pack.expiresAt)
    const expired = expireAt !== null && expireAt <= now
    const explicitPct = usageNumberOrNull(pack.remainingPercent)
    const computedPct = unlimited
      ? null
      : explicitPct !== null
        ? Math.max(0, Math.min(100, explicitPct))
        : remain !== null && total !== null && total > 0
          ? Math.max(0, Math.min(100, (remain / total) * 100))
          : null
    const isSpent = expired
      || (!unlimited && remain !== null && remain <= 0)
      || (!unlimited && remain === null && total !== null && total > 0 && used !== null && used >= total)
      || (!unlimited && computedPct !== null && computedPct <= 0)

    let view = stringOf(pack.balanceView)
    if (view) {
      view = t(view)
    } else if (unlimited) {
      view = t('不限')
    } else if (remain !== null) {
      const rText = formatNumForUnit(remain, unit)
      const tText = total !== null && total > 0 ? ` / ${formatNumForUnit(total, unit)}` : ''
      view = [rText + tText, unitDisplay].filter(Boolean).join(' ')
    } else if (computedPct !== null) {
      view = t('剩余 {percent}%', { percent: Math.round(computedPct) })
    } else {
      view = '—'
    }

    const expiry = expiringCreditOf(pack, defaultUnit, now)
    const expiryTag = expiry ? creditExpiryLabel(expiry.expireAt, t, now) : undefined
    const expiringToday = expiry ? isCreditExpiringToday(expiry.expireAt, now) : false
    const tone: QuotaTone = isSpent
      ? 'muted'
      : expiringToday || (computedPct !== null && computedPct < 20)
        ? 'warning'
        : 'ok'

    const item: MobileCreditPackItem = {
      key: `pack-${stringOf(pack.key) || index}`,
      title: t(rawName),
      view,
      tone,
      percent: computedPct,
      spent: isSpent,
      isLedger: false,
      amount: null,
      shortExpire: pack.daily === true
        ? t('每日重置')
        : expireAt
          ? (expired ? t('已过期') : t('{date} 到期', { date: shortDateLabel(expireAt, now) }))
          : undefined,
      expiryTag,
      expiringToday,
      expired,
      note: stringOf(pack.grantReason || pack.remark) || undefined,
    }
    if (isSpent) spent.push(item)
    else active.push(item)
  })

  if (!active.length && !spent.length) return null
  const ledgerRows = active.filter(item => item.isLedger && item.amount !== null)
  const isPureLedger = active.length > 0 && ledgerRows.length === active.length
  const incomeSum = ledgerRows.filter(r => r.amount! > 0).reduce((s, r) => s + r.amount!, 0)
  const outSum = ledgerRows.filter(r => r.amount! < 0).reduce((s, r) => s + Math.abs(r.amount!), 0)
  const expirySummaryObj = creditExpirySummaryOf(expiringList, now)
  const expiryText = creditExpiryText(expirySummaryObj, t, formatUsageNumber, defaultUnit)

  return {
    active,
    spent,
    isPureLedger,
    incomeSum,
    outSum,
    expiryBadge: expiryText.badge,
    expirySummary: expiryText.summary,
    expiryToday: expiryText.today,
  }
}

function parseExtraRows(data: UsageObject, hasCredits: boolean, hasWindows: boolean): MobileQuotaRow[] {
  const rows: MobileQuotaRow[] = []
  const unit = unitOf(data)

  const wallets = Array.isArray(data.wallets) ? data.wallets.map(objectOf).filter(Boolean) as UsageObject[] : []
  for (const w of wallets) {
    if (isSnapshotWallet(w) || (hasWindows && w.type === 'quota_window')) continue
    const supplied = stringOf(w.balanceView)
    const wUnit = stringOf(w.unit) || unit
    const rem = w.balance ?? w.creditRemaining ?? w.remaining ?? w.remain
    const tot = w.creditTotal ?? w.total ?? w.limit
    const val = supplied
      ? t(supplied)
      : (() => {
          const r = amountText(rem, wUnit)
          if (!r) return ''
          const tv = amountText(tot, wUnit)
          return tv ? `${r} / ${tv}` : r
        })()
    if (!val) continue
    rows.push({
      label: t(stringOf(w.displayName || w.name) || '明细'),
      value: val,
      key: stringOf(w.type || w.displayName || w.name),
    })
  }

  if (!hasCredits) {
    for (const snap of snapshotReadingsOf(data, t, formatUsageNumber)) {
      rows.push({ label: snap.name, value: snap.view })
    }
  }

  const plans = Array.isArray(data.plans) ? data.plans.map(objectOf).filter(Boolean) as UsageObject[] : []
  for (const plan of plans) {
    const state = stringOf(plan.state).toLowerCase()
    const status = state === 'active' ? t('生效中')
      : state === 'pending' ? t('待生效')
        : state === 'expired' ? t('已过期')
          : state ? t('状态未知') : ''
    const endsAt = validTs(plan.endsAt)
    const expiry = endsAt ? t('到期 {time}', { time: formatDateTime(endsAt) }) : ''
    const val = [status, expiry].filter(Boolean).join(' · ')
    if (!val) continue
    rows.push({
      label: t(stringOf(plan.name || plan.planName) || '套餐'),
      value: val,
      key: stringOf(plan.userPlanId || plan.planId),
    })
  }

  const sources = Array.isArray(data.quotaSources) ? data.quotaSources.map(objectOf).filter(Boolean) as UsageObject[] : []
  for (const source of sources) {
    if (source.id === 'account' || source.localOnly === true || source.localEstimate === true) continue
    const sUnit = stringOf(source.unit)
    let val = ''
    if (source.unlimited === true) val = t('不限')
    else if (source.remaining != null) {
      const r = amountText(source.remaining, sUnit)
      const tv = amountText(source.total, sUnit)
      val = r ? (tv ? `${r} / ${tv}` : r) : ''
    } else if (usageNumberOrNull(source.remainingPercent) !== null) {
      val = t('剩余 {percent}%', { percent: Math.round(Math.max(0, Math.min(100, usageNumberOrNull(source.remainingPercent)!))) })
    } else {
      val = stringOf(source.view)
    }
    if (!val) continue
    rows.push({
      label: t(stringOf(source.label || source.planName) || '明细'),
      value: val,
      key: stringOf(source.id),
    })
  }

  const seen = new Set<string>()
  return rows.filter(r => {
    if (!r.value) return false
    const k = `${r.key || r.label}\u0000${r.label}\u0000${r.value}`
    if (seen.has(k)) return false
    seen.add(k)
    return true
  })
}

function parseHeadline(data: UsageObject): MobileQuotaView['headline'] {
  const unit = unitOf(data)
  const unitLabel = unit && !isPercentUnit(unit) ? usageUnitLabel(unit, t) : ''

  if (Object.prototype.hasOwnProperty.call(data, 'totalLeft')) {
    const totalLeft = usageNumberOrNull(data.totalLeft)
    const planLeft = usageNumberOrNull(data.planLeft)
    const bonusLeft = usageNumberOrNull(data.bonusLeft)
    const totalCap = usageNumberOrNull(data.total ?? data.planTotal)
    const subParts: string[] = []
    if (planLeft !== null) subParts.push(t('套餐 {v}', { v: formatUsageNumber(planLeft) }))
    if (bonusLeft !== null && bonusLeft > 0) subParts.push(t('奖励 {v}', { v: formatUsageNumber(bonusLeft) }))
    if (data.unlimited === true) {
      return { value: '∞', unit: t('不限额'), total: '', percent: null, unlimited: true, sub: subParts.join(' · ') }
    }
    if (totalLeft !== null) {
      const pct = totalCap !== null && totalCap > 0 ? Math.max(0, Math.min(100, (totalLeft / totalCap) * 100)) : null
      return {
        value: formatNumForUnit(totalLeft, unit),
        unit: unitLabel,
        total: totalCap !== null && totalCap > 0 ? formatNumForUnit(totalCap, unit) : '',
        percent: pct,
        unlimited: false,
        sub: subParts.join(' · '),
      }
    }
  }

  const headlineAmt = usageHeadlineAmountOf(data)
  const suppliedView = usageAvailableViewOf(data, t)

  if (headlineAmt) {
    const hUnit = headlineAmt.unit || unit
    const hUnitLabel = hUnit && !isPercentUnit(hUnit) ? usageUnitLabel(hUnit, t) : ''
    if (headlineAmt.unlimited) {
      return { value: '∞', unit: t('不限额'), total: '', percent: null, unlimited: true, sub: '' }
    }
    if (headlineAmt.value !== null) {
      const sources = Array.isArray(data.quotaSources) ? data.quotaSources.map(objectOf).filter(Boolean) as UsageObject[] : []
      const accountSource = sources.find(s => s.id === 'account') ?? (sources.length === 1 ? sources[0] : null)
      const cap = usageNumberOrNull(data.total ?? data.limit ?? accountSource?.total)
      const pct = cap !== null && cap > 0
        ? Math.max(0, Math.min(100, (headlineAmt.value / cap) * 100))
        : null
      return {
        value: formatNumForUnit(headlineAmt.value, hUnit),
        unit: hUnitLabel,
        total: cap !== null && cap > 0 ? formatNumForUnit(cap, hUnit) : '',
        percent: pct,
        unlimited: false,
        sub: '',
      }
    }
  }

  const wallets = Array.isArray(data.wallets) ? data.wallets : []
  const fallbackWallet = balanceWalletOf(wallets)
  if (fallbackWallet) {
    const val = usageNumberOrNull(fallbackWallet.balance)
    const cap = usageNumberOrNull(fallbackWallet.total ?? fallbackWallet.limit)
    const wUnit = stringOf(fallbackWallet.unit) || unit
    if (val !== null) {
      return {
        value: formatNumForUnit(val, wUnit),
        unit: wUnit ? usageUnitLabel(wUnit, t) : '',
        total: cap !== null && cap > 0 ? formatNumForUnit(cap, wUnit) : '',
        percent: cap !== null && cap > 0 ? Math.max(0, Math.min(100, (val / cap) * 100)) : null,
        unlimited: false,
        sub: '',
      }
    }
  }

  const fallbackStat = creditStatisticsWalletsOf(data)?.find(w => usageNumberOrNull(w.creditRemaining) !== null) || null
  if (fallbackStat) {
    const val = usageNumberOrNull(fallbackStat.creditRemaining)!
    const cap = usageNumberOrNull(fallbackStat.creditTotal)
    const sUnit = stringOf(fallbackStat.unit) || unit
    return {
      value: formatNumForUnit(val, sUnit),
      unit: sUnit ? usageUnitLabel(sUnit, t) : '',
      total: cap !== null && cap > 0 ? formatNumForUnit(cap, sUnit) : '',
      percent: cap !== null && cap > 0 ? Math.max(0, Math.min(100, (val / cap) * 100)) : null,
      unlimited: false,
      sub: '',
    }
  }

  const agg = usageAggregateOf(data, t)
  if (agg) {
    return {
      value: agg.unlimited ? '∞' : formatUsageNumber(agg.remaining ?? 0),
      unit: agg.unlimited ? t('不限额') : agg.unit,
      total: '',
      percent: null,
      unlimited: agg.unlimited,
      sub: '',
    }
  }

  const legacyRemaining = usageNumberOrNull(data.remaining ?? data.balance)
  if (legacyRemaining !== null) {
    const cap = usageNumberOrNull(data.total)
    return {
      value: formatNumForUnit(legacyRemaining, unit),
      unit: unitLabel,
      total: cap !== null && cap > 0 ? formatNumForUnit(cap, unit) : '',
      percent: cap !== null && cap > 0 ? Math.max(0, Math.min(100, (legacyRemaining / cap) * 100)) : null,
      unlimited: false,
      sub: '',
    }
  }

  if (suppliedView) {
    return { value: suppliedView, unit: '', total: '', percent: null, unlimited: false, sub: '' }
  }

  return null
}

function parseDailyBurn(burn: DailyBurnSummary | undefined): MobileQuotaView['dailyBurn'] {
  if (!burn) return null
  const u = burn.unit ? usageUnitLabel(burn.unit, t) : ''
  if (burn.status === 'sampling') {
    return {
      compact: t('今日采样中'),
      detail: t('今日仅采样 1 次，下次查额度后统计今日消耗'),
      sampling: true,
      lowEstimate: false,
    }
  }
  const usedText = `${formatUsageNumber(burn.used)}${u ? ` ${u}` : ''}`
  const compact = burn.used > 0
    ? t('今日 -{v}', { v: usedText })
    : t('今日 0{u}', { u: u ? ` ${u}` : '' })
  const parts = [t('今日消耗 {v}', { v: usedText })]
  if (burn.added > 0) parts.push(t('新增 +{v}', { v: formatUsageNumber(burn.added) }))
  if (burn.resets > 0) parts.push(t('含周期重置（可能偏低）'))
  return { compact, detail: parts.join(' · '), sampling: false, lowEstimate: burn.resets > 0 }
}

/** 判断该账号是否具备余额 / 额度查询能力（口径与后端 `usage_query::supports_usage` 一致）。 */
export function supportsAccountUsage(
  account: Account | null | undefined,
  accountFeatures?: Record<string, AccountFeatureFlags> | null,
): boolean {
  if (!account || account.isGuest === true) return false
  const provider = (account.provider || '').trim()
  if (!provider) return false
  if (provider.startsWith('custom-')) return Boolean(account.balanceQuery?.scheme)
  if (!accountFeatures || Object.keys(accountFeatures).length === 0) return true
  const feat = accountFeatures[provider] || accountFeatures[provider.toLowerCase()]
  if (!feat) return true
  return feat.usage !== false
}

function emptyQuotaView(
  kind: MobileQuotaView['kind'],
  tone: QuotaTone,
  summary: string,
  extra: Partial<MobileQuotaView> = {},
): MobileQuotaView {
  return {
    kind,
    tone,
    hasReading: false,
    summary,
    planBadge: '',
    planIsFree: false,
    resetDate: '',
    headline: null,
    windowGroups: [],
    allWindows: [],
    hiddenPrimaryCount: 0,
    folds: [],
    topResetText: '',
    models: [],
    credits: null,
    rows: [],
    messages: [],
    warnings: [],
    failure: null,
    stale: false,
    updatedAt: 0,
    freshnessCompact: '',
    freshnessFull: '',
    dailyBurn: null,
    hasLiveCountdown: false,
    ...extra,
  }
}

export function parseMobileQuota(
  row: UsageRow | null | undefined,
  dailyBurn: DailyBurnSummary | undefined,
  now = Date.now(),
): MobileQuotaView {
  const burnView = parseDailyBurn(dailyBurn)
  if (!row) return emptyQuotaView('unqueried', 'muted', t('未查询'), { dailyBurn: burnView })

  const stale = row.stale === true
  const updatedAt = Number(row.lastSuccessAt) || (!row.error ? Number(row.at) || 0 : 0)
  const freshnessCompact = updatedAt > 0 ? usageCompactAgeText(updatedAt, t, now) : ''
  const freshnessFull = updatedAt > 0 ? usageAgeText(updatedAt, t, now) : ''

  let failure: MobileQuotaView['failure'] = null
  let noticeTone: QuotaTone = 'muted'
  if (row.error) {
    const notice = usageQueryNoticeOf(row.code, t)
    noticeTone = usageQueryNoticeToneOf(row.code) === 'warn' ? 'warning' : 'muted'
    failure = {
      summary: notice || t('查询失败'),
      detail: notice ? usageFailureMessage(row, t) : (usageFailureDetail(row, t) || usageFailureMessage(row, t)),
      notice: Boolean(notice),
      code: row.code,
    }
  }

  const rawData = row.error ? objectOf(row.lastUsage) : (objectOf(row.usage) || objectOf(row))
  const commonMeta = { failure, stale, updatedAt, freshnessCompact, freshnessFull, dailyBurn: burnView }

  if (!rawData) {
    if (failure) {
      return emptyQuotaView(
        failure.notice ? 'notice' : 'error',
        stale ? 'warning' : (failure.notice ? noticeTone : 'danger'),
        failure.summary,
        { ...commonMeta, messages: stale ? [t('配置已变更，请重新查询')] : [] },
      )
    }
    return emptyQuotaView('unqueried', 'muted', t('无数据'), {
      ...commonMeta,
      messages: [t('未返回可识别的余额数据')],
    })
  }

  const empty = usageEmptyStateOf(rawData, t)
  if (empty) {
    return emptyQuotaView('empty', stale ? 'warning' : 'muted', empty.text, {
      ...commonMeta,
      hasReading: true,
      messages: [empty.detail, ...(stale ? [t('配置已变更，请重新查询')] : [])],
    })
  }

  const referenceNow = updatedAt > 0 ? updatedAt : now
  const subscription = objectOf(rawData.subscription)
  const rawPlanName = stringOf(subscription?.planName || rawData.planName)
  const planBadge = compactPlanLabel(rawPlanName)
  const planIsFree = isFreePlan(rawPlanName)
  const resetDate = stringOf(subscription?.resetDate || rawData.resetDate)

  const { windows, models } = parseWindowsAndModels(rawData, now, referenceNow)
  const useWindowLayout = windows.length > 0 && !isSingleScalarBalanceWindows(rawData, windows)
  const { visible, folds, hiddenPrimaryCount } = useWindowLayout
    ? buildFolds(windows, now)
    : { visible: [], folds: [], hiddenPrimaryCount: 0 }
  const windowGroups = useWindowLayout ? buildWindowGroups(visible) : []
  const topResetText = useWindowLayout ? pickTopResetText(windows, models, now) : ''

  const credits = parseCredits(rawData, now)
  const headline = parseHeadline(rawData)
  const extraRows = parseExtraRows(rawData, Boolean(credits), useWindowLayout)
  const warnings = usageWarningsOf(rawData).map(w => t(w))
  const supplement = usageSupplementReadingsOf({ ...rawData, subscription: null }, t, formatUsageNumber)
    .filter(line => {
      if (headline && (line === headline.value || line === `${headline.value} ${headline.unit}`.trim())) return false
      return !extraRows.some(r => line === r.label || line.startsWith(`${r.label} `))
    })
  const messages = [...new Set([...supplement, ...(stale ? [t('配置已变更，请重新查询')] : [])])]

  const lowWindow = useWindowLayout && (
    windows.some(r => !r.aside && !r.unlimited && (r.percent !== null ? r.percent < 20 : r.remaining !== null && r.remaining <= 0))
    || models.some(m => m.percent !== null && m.percent < 20)
  )
  const exhaustedWindow = useWindowLayout && (
    windows.some(r => !r.aside && !r.unlimited && (r.percent !== null ? r.percent <= 0 : r.remaining !== null && r.remaining <= 0))
  )
  const lowHeadline = !useWindowLayout && headline !== null && !headline.unlimited
    && (headline.percent !== null ? headline.percent < 20 : usageNumberOrNull(headline.value.replace(/,/g, '')) === 0)

  let tone: QuotaTone = 'ok'
  if (stale || warnings.length > 0 || lowWindow || lowHeadline || Boolean(credits?.expiryBadge)) tone = 'warning'
  if (exhaustedWindow && !topResetText) tone = 'danger'
  if (isUsageNoQuota(rawData) && !useWindowLayout) tone = 'muted'

  const summary = useWindowLayout
    ? (headline && !isPercentUnit(unitOf(rawData))
      ? `${headline.value}${headline.unit ? ` ${headline.unit}` : ''}`
      : t('分窗口额度'))
    : headline
      ? `${headline.value}${headline.unit ? ` ${headline.unit}` : ''}`
      : extraRows[0]?.value || t('额度详情')

  const hasLiveCountdown = windows.some(w => w.effectiveResetAt !== null && w.effectiveResetAt > now)
    || models.some(m => m.resetsAt !== null && m.resetsAt > now)

  return {
    ...commonMeta,
    kind: useWindowLayout ? 'windows' : 'balance',
    tone,
    hasReading: true,
    summary,
    planBadge,
    planIsFree,
    resetDate,
    headline,
    windowGroups,
    allWindows: windows,
    hiddenPrimaryCount,
    folds,
    topResetText,
    models,
    credits,
    rows: extraRows,
    messages,
    warnings,
    hasLiveCountdown,
  }
}

/** 把后端返回的提供商分组额度汇总格式化为手机端分组头摘要条。 */
export function formatGroupQuota(group: AccountQueryGroup): GroupQuotaDisplay | null {
  const balance = group.balance
  const burn = group.dailyBurn
  if (!balance) return null

  const hasData = balance.unlimited > 0
    || (balance.additive ? balance.sum !== null : balance.ratio !== null)
    || balance.failed > 0
    || (balance.verificationRequired ?? 0) > 0
  if (!hasData) return null

  const ratioItems: GroupQuotaDisplay['ratioItems'] = []
  let primaryLabel = balance.additive ? t('可用合计') : t('最低余量')
  let primaryValue = ''

  if (balance.unlimited > 0) {
    primaryValue = '∞'
  } else if (balance.additive) {
    if (balance.sum !== null) {
      const unit = balance.unit ? usageUnitLabel(balance.unit, t) : ''
      primaryValue = [formatUsageNumber(balance.sum), unit].filter(Boolean).join(' ')
    } else {
      primaryValue = '—'
    }
  } else if (balance.ratio) {
    primaryLabel = t('最低')
    for (const w of balance.ratio.windows.slice(0, 4)) {
      const label = w.label
        .split(' · ')
        .map(part => windowCodeLabel(part))
        .join('·')
      const val = w.unlimited ? '∞' : w.percent === null ? '—' : `${formatUsageNumber(w.percent)}%`
      const wTone: QuotaTone = w.unlimited
        ? 'ok'
        : w.percent === null
          ? 'muted'
          : w.percent <= 0
            ? 'danger'
            : w.percent < 20
              ? 'warning'
              : 'ok'
      ratioItems.push({ label, value: val, tone: wTone })
    }
  } else {
    primaryValue = '—'
  }

  const expiryText = balance.expiring
    ? creditExpiryText(balance.expiring, t, formatUsageNumber, balance.unit)
    : { badge: '', group: '', summary: '', today: '', detail: '' }

  let burnText = ''
  if (burn && (burn.counted > 0 || burn.sampling > 0)) {
    const u = burn.unit ? usageUnitLabel(burn.unit, t) : ''
    if (burn.counted > 0 && burn.used > 0) {
      burnText = t('今日 -{v}', { v: [formatUsageNumber(burn.used), u].filter(Boolean).join(' ') })
    }
  }

  const lowRatio = !balance.additive && ratioItems.some(r => r.tone === 'warning' || r.tone === 'danger')
  const warned = balance.failed > 0 || balance.partial > 0 || lowRatio || Boolean(expiryText.group)
  const empty = balance.unlimited === 0 && (balance.additive ? balance.sum === null : ratioItems.length === 0)
  const tone: QuotaTone = warned ? 'warning' : empty ? 'muted' : 'ok'
  const note = balance.unlimited === 0 && balance.counted > 0 && balance.counted < balance.total
    ? `${balance.counted}/${balance.total}`
    : ''

  return {
    tone,
    primaryLabel,
    primaryValue,
    ratioItems,
    note,
    expiryBadge: expiryText.group || expiryText.badge,
    burnText,
    failedCount: balance.failed,
    verificationCount: balance.verificationRequired ?? 0,
  }
}
