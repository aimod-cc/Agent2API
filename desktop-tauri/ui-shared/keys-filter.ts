export const KEY_EXPIRING_SOON_MS = 7 * 24 * 60 * 60 * 1000
export const KEY_NEAR_LIMIT_RATIO = 0.85

export type KeyFilterStatus = 'all' | 'enabled' | 'disabled'
export type KeyUsageFilter = 'all' | 'exceeded' | 'near_limit' | 'limited' | 'unlimited'
export type KeyExpiryFilter = 'all' | 'expired' | 'expiring_soon' | 'permanent'
export type KeyConcurrencyFilter = 'all' | 'active' | 'capped'

export type KeyListFilters = {
  status: KeyFilterStatus
  usage: KeyUsageFilter
  expiry: KeyExpiryFilter
  concurrency: KeyConcurrencyFilter
  restrictedOnly: boolean
}

export const DEFAULT_KEY_LIST_FILTERS: KeyListFilters = {
  status: 'all',
  usage: 'all',
  expiry: 'all',
  concurrency: 'all',
  restrictedOnly: false,
}

type KeyUsageLimitLike = {
  metric: 'tokens' | 'requests'
  daily?: number | null
  weekly?: number | null
  monthly?: number | null
  total?: number | null
}

type KeyUsageWindowLike = {
  tokens: number
  requests: number
}

type KeyUsageSnapshotLike = {
  daily: KeyUsageWindowLike
  weekly: KeyUsageWindowLike
  monthly: KeyUsageWindowLike
  total: KeyUsageWindowLike
  exceeded?: boolean
}

export type KeyFilterItem = {
  enabled?: boolean
  expiresAt?: number | null
  expired?: boolean
  allowedProviders?: string[]
  allowedAccounts?: string[]
  allowedRoutingGroups?: string[]
  allowedModels?: string[]
  maxConcurrent?: number | null
  inFlight?: number
  usageLimit?: KeyUsageLimitLike | null
  usage?: KeyUsageSnapshotLike | null
}

export type KeyFilterCounts = {
  status: Record<KeyFilterStatus, number>
  usage: Record<KeyUsageFilter, number>
  expiry: Record<KeyExpiryFilter, number>
  concurrency: Record<KeyConcurrencyFilter, number>
  restrictedOnly: number
}

const USAGE_PERIODS = ['daily', 'weekly', 'monthly', 'total'] as const

export function isKeyEnabled(item: KeyFilterItem): boolean {
  return item.enabled !== false
}

export function isKeyExpiredAt(item: KeyFilterItem, now = Date.now()): boolean {
  if (item.expired === true) return true
  return (
    typeof item.expiresAt === 'number'
    && Number.isFinite(item.expiresAt)
    && item.expiresAt > 0
    && item.expiresAt <= now
  )
}

export function isKeyExpiringSoonAt(item: KeyFilterItem, now = Date.now()): boolean {
  if (isKeyExpiredAt(item, now)) return false
  return (
    typeof item.expiresAt === 'number'
    && Number.isFinite(item.expiresAt)
    && item.expiresAt > now
    && item.expiresAt - now <= KEY_EXPIRING_SOON_MS
  )
}

export function isKeyPermanent(item: KeyFilterItem): boolean {
  if (item.expired === true) return false
  return !(
    typeof item.expiresAt === 'number'
    && Number.isFinite(item.expiresAt)
    && item.expiresAt > 0
  )
}

export function hasKeyUsageLimit(item: KeyFilterItem): boolean {
  const limit = item.usageLimit
  if (!limit) return false
  return USAGE_PERIODS.some(period => {
    const cap = limit[period]
    return typeof cap === 'number' && Number.isFinite(cap) && cap > 0
  })
}

export function maxKeyUsageRatio(item: KeyFilterItem): number {
  const limit = item.usageLimit
  if (!limit) return 0
  const usage = item.usage
  let maxRatio = 0
  for (const period of USAGE_PERIODS) {
    const cap = limit[period]
    if (typeof cap !== 'number' || !Number.isFinite(cap) || cap <= 0) continue
    const used = usage
      ? limit.metric === 'tokens'
        ? usage[period]?.tokens ?? 0
        : usage[period]?.requests ?? 0
      : 0
    const ratio = used / cap
    if (Number.isFinite(ratio) && ratio > maxRatio) {
      maxRatio = ratio
    }
  }
  return maxRatio
}

export function isKeyUsageExceeded(item: KeyFilterItem): boolean {
  if (item.usage?.exceeded === true) return true
  return maxKeyUsageRatio(item) >= 1
}

export function isKeyUsageNearLimit(item: KeyFilterItem): boolean {
  if (!hasKeyUsageLimit(item) || isKeyUsageExceeded(item)) return false
  return maxKeyUsageRatio(item) >= KEY_NEAR_LIMIT_RATIO
}

export function isKeyActiveConcurrent(item: KeyFilterItem): boolean {
  return (
    isKeyEnabled(item)
    && typeof item.inFlight === 'number'
    && Number.isFinite(item.inFlight)
    && item.inFlight > 0
  )
}

export function isKeyConcurrencyCapped(item: KeyFilterItem): boolean {
  return (
    typeof item.maxConcurrent === 'number'
    && Number.isFinite(item.maxConcurrent)
    && item.maxConcurrent > 0
  )
}

export function isKeyRestrictedItem(item: KeyFilterItem): boolean {
  const hasProviders = Array.isArray(item.allowedProviders) && item.allowedProviders.length > 0
  const hasAccounts = Array.isArray(item.allowedAccounts) && item.allowedAccounts.length > 0
  const hasGroups = Array.isArray(item.allowedRoutingGroups) && item.allowedRoutingGroups.length > 0
  const hasModels = Array.isArray(item.allowedModels) && item.allowedModels.length > 0
  return (
    hasProviders
    || hasAccounts
    || hasGroups
    || hasModels
    || isKeyConcurrencyCapped(item)
    || hasKeyUsageLimit(item)
  )
}

export function matchesStatusFilter(item: KeyFilterItem, status: KeyFilterStatus): boolean {
  if (status === 'all') return true
  const enabled = isKeyEnabled(item)
  return status === 'enabled' ? enabled : !enabled
}

export function matchesUsageFilter(item: KeyFilterItem, usage: KeyUsageFilter): boolean {
  switch (usage) {
    case 'all': return true
    case 'exceeded': return isKeyUsageExceeded(item)
    case 'near_limit': return isKeyUsageNearLimit(item)
    case 'limited': return hasKeyUsageLimit(item)
    case 'unlimited': return !hasKeyUsageLimit(item)
  }
}

export function matchesExpiryFilter(
  item: KeyFilterItem,
  expiry: KeyExpiryFilter,
  now = Date.now(),
): boolean {
  switch (expiry) {
    case 'all': return true
    case 'expired': return isKeyExpiredAt(item, now)
    case 'expiring_soon': return isKeyExpiringSoonAt(item, now)
    case 'permanent': return isKeyPermanent(item)
  }
}

export function matchesConcurrencyFilter(
  item: KeyFilterItem,
  concurrency: KeyConcurrencyFilter,
): boolean {
  switch (concurrency) {
    case 'all': return true
    case 'active': return isKeyActiveConcurrent(item)
    case 'capped': return isKeyConcurrencyCapped(item)
  }
}

export function matchesKeyFilters(
  item: KeyFilterItem,
  filters: KeyListFilters,
  now = Date.now(),
): boolean {
  if (!matchesStatusFilter(item, filters.status)) return false
  if (!matchesUsageFilter(item, filters.usage)) return false
  if (!matchesExpiryFilter(item, filters.expiry, now)) return false
  if (!matchesConcurrencyFilter(item, filters.concurrency)) return false
  if (filters.restrictedOnly && !isKeyRestrictedItem(item)) return false
  return true
}

export function hasActiveKeyFilters(filters: KeyListFilters): boolean {
  return (
    filters.status !== 'all'
    || filters.usage !== 'all'
    || filters.expiry !== 'all'
    || filters.concurrency !== 'all'
    || filters.restrictedOnly
  )
}

/** 统计未展示在快捷条上、位于「更多筛选 / 筛选抽屉」中的生效条件数量 */
export function countExtraKeyFilters(filters: KeyListFilters): number {
  let count = 0
  if (
    filters.usage === 'near_limit'
    || filters.usage === 'limited'
    || filters.usage === 'unlimited'
  ) {
    count += 1
  }
  if (filters.expiry === 'permanent') {
    count += 1
  }
  if (filters.concurrency === 'capped') {
    count += 1
  }
  return count
}

/** 统计除启用状态之外的已生效筛选条件数量 */
export function countActiveConditionFilters(filters: KeyListFilters): number {
  let count = 0
  if (filters.usage !== 'all') count += 1
  if (filters.expiry !== 'all') count += 1
  if (filters.concurrency !== 'all') count += 1
  if (filters.restrictedOnly) count += 1
  return count
}

/**
 * 分面计数：每个筛选维度都在「满足其余已选维度」的集合上统计数量，
 * 让用户在组合筛选时能直观看到每个可选条件的实时命中数，避免盲点出空列表。
 */
export function computeKeyFilterCounts(
  items: readonly KeyFilterItem[],
  filters: KeyListFilters,
  now = Date.now(),
): KeyFilterCounts {
  const status: Record<KeyFilterStatus, number> = { all: 0, enabled: 0, disabled: 0 }
  const usage: Record<KeyUsageFilter, number> = {
    all: 0,
    exceeded: 0,
    near_limit: 0,
    limited: 0,
    unlimited: 0,
  }
  const expiry: Record<KeyExpiryFilter, number> = {
    all: 0,
    expired: 0,
    expiring_soon: 0,
    permanent: 0,
  }
  const concurrency: Record<KeyConcurrencyFilter, number> = {
    all: 0,
    active: 0,
    capped: 0,
  }
  let restrictedOnly = 0

  for (const item of items) {
    const okStatus = matchesStatusFilter(item, filters.status)
    const okUsage = matchesUsageFilter(item, filters.usage)
    const okExpiry = matchesExpiryFilter(item, filters.expiry, now)
    const okConc = matchesConcurrencyFilter(item, filters.concurrency)
    const okRestricted = !filters.restrictedOnly || isKeyRestrictedItem(item)

    if (okUsage && okExpiry && okConc && okRestricted) {
      status.all += 1
      if (isKeyEnabled(item)) status.enabled += 1
      else status.disabled += 1
    }

    if (okStatus && okExpiry && okConc && okRestricted) {
      usage.all += 1
      if (isKeyUsageExceeded(item)) usage.exceeded += 1
      if (isKeyUsageNearLimit(item)) usage.near_limit += 1
      if (hasKeyUsageLimit(item)) usage.limited += 1
      else usage.unlimited += 1
    }

    if (okStatus && okUsage && okConc && okRestricted) {
      expiry.all += 1
      if (isKeyExpiredAt(item, now)) expiry.expired += 1
      else if (isKeyExpiringSoonAt(item, now)) expiry.expiring_soon += 1
      if (isKeyPermanent(item)) expiry.permanent += 1
    }

    if (okStatus && okUsage && okExpiry && okRestricted) {
      concurrency.all += 1
      if (isKeyActiveConcurrent(item)) concurrency.active += 1
      if (isKeyConcurrencyCapped(item)) concurrency.capped += 1
    }

    if (okStatus && okUsage && okExpiry && okConc && isKeyRestrictedItem(item)) {
      restrictedOnly += 1
    }
  }

  return { status, usage, expiry, concurrency, restrictedOnly }
}
