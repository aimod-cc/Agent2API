import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import {
  DEFAULT_PROVIDER_ID,
  accountGroups,
  balanceBlockedOf,
  byPriorityOrder,
  filterCounts,
  formatIntervalSeconds,
  formatTokenCount,
  isEnabled,
  isLimitedNow,
  isRateLimited,
  kindWindowStart,
  positionMap,
  providerOf,
  ruleKindOf,
  tokenBlockedOf,
  tokenCountdownText,
  visibleAccounts,
  type AccountFilter,
} from './accounts-domain'
import {
  clearFilter,
  clearSelection,
  filterActive,
  getStore,
  groupCollapsed,
  isPicked,
  maskName,
  setAllGroupsCollapsed,
  setAllPicked,
  setGroupFilter,
  setGroupTotalFiltered,
  setNamesHidden,
  setProviderFilter,
  setSearchFilter,
  setSegmentFilter,
  subscribe,
  syncGroupTotalPreference,
  toggleGroupCollapsed,
  toggleNamesHidden,
  togglePick,
} from './accounts-store'
import type { AccountRecord, AccountSorting, LimiterRule, TokenReading, UsageEntry } from './accounts-shared'

function makeAccount(overrides: Partial<AccountRecord> & { id: string }): AccountRecord {
  return {
    name: overrides.id,
    provider: 'workbuddy',
    enabled: true,
    priority: 10,
    addedAt: 1_700_000_000_000,
    ...overrides,
  }
}

const ALL_FILTER: AccountFilter = {
  group: 'all',
  provider: 'all',
  enabled: 'all',
  limit: 'all',
  q: '',
}

describe('账号管理：域模型、排序与多维筛选', () => {
  beforeEach(() => {
    window.wbI18n = {
      t(key: string, params?: Record<string, string | number>) {
        if (!params) return key
        return key.replace(/\{(\w+)\}/g, (_, k: string) =>
          Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
        )
      },
      locale: () => 'zh-CN',
      rawLocale: () => 'zh-CN',
      setLocale: () => {},
      sweep: () => {},
      LOCALES: [],
    }
  })

  afterEach(() => {
    delete window.wbI18n
    delete (window as unknown as { wbUnits?: unknown }).wbUnits
  })

  it('providerOf 缺省回落默认提供商，isEnabled 默认启用仅显式 false 禁用', () => {
    expect(providerOf({ id: 'a1' })).toBe(DEFAULT_PROVIDER_ID)
    expect(providerOf({ id: 'a2', provider: 'codex' })).toBe('codex')
    expect(isEnabled({ id: 'a1' })).toBe(true)
    expect(isEnabled({ id: 'a2', enabled: false })).toBe(false)
  })

  it('byPriorityOrder 与 positionMap 正确计算全局队列顺位（含服务端 sorting 覆写）', () => {
    const accounts: AccountRecord[] = [
      makeAccount({ id: 'wb-2', provider: 'workbuddy', priority: 20, addedAt: 200 }),
      makeAccount({ id: 'wb-1', provider: 'workbuddy', priority: 10, addedAt: 300 }),
      makeAccount({ id: 'cdx-1', provider: 'codex', priority: 20, addedAt: 100 }),
    ]

    const sorted = accounts.slice().sort(byPriorityOrder)
    expect(sorted.map(a => a.id)).toEqual(['wb-1', 'cdx-1', 'wb-2'])

    const defaultSeats = positionMap(accounts)
    expect(defaultSeats.get('wb-1')).toEqual({ position: 1, total: 3 })
    expect(defaultSeats.get('cdx-1')).toEqual({ position: 2, total: 3 })
    expect(defaultSeats.get('wb-2')).toEqual({ position: 3, total: 3 })

    const sorting: AccountSorting = {
      updatedAt: 1000,
      rules: {},
      configured: {},
      creditExpiresAt: {},
      providerOrder: ['codex', 'workbuddy'],
      accountOrder: {
        codex: ['cdx-1'],
        workbuddy: ['wb-2', 'wb-1'],
      },
    }
    const serverSeats = positionMap(accounts, sorting)
    expect(serverSeats.get('cdx-1')?.position).toBe(1)
    expect(serverSeats.get('wb-2')?.position).toBe(2)
    expect(serverSeats.get('wb-1')?.position).toBe(3)
  })

  it('isRateLimited / balanceBlockedOf / tokenBlockedOf / isLimitedNow 准确判定限流态', () => {
    const future = Date.now() + 60_000
    const past = Date.now() - 60_000

    const rateLimited = makeAccount({
      id: 'rl-1',
      rateLimits: { 'gpt-5': { resetAt: future } },
    })
    const expiredLimit = makeAccount({
      id: 'rl-2',
      rateLimits: { 'gpt-5': { resetAt: past } },
    })
    expect(isRateLimited(rateLimited)).toBe(true)
    expect(isRateLimited(rateLimited, 'gpt-5')).toBe(true)
    expect(isRateLimited(rateLimited, 'claude')).toBe(false)
    expect(isRateLimited(expiredLimit)).toBe(false)

    const balanceRule: LimiterRule = { type: 'balance', action: 'skip', enabled: true, threshold: 5 }
    const lowBalanceAcc = makeAccount({
      id: 'bal-1',
      limiters: [balanceRule],
    })
    const lowUsage: UsageEntry = { totalLeft: 2 }
    const okUsage: UsageEntry = { totalLeft: 10 }
    expect(balanceBlockedOf(lowBalanceAcc, lowUsage)).toBe(true)
    expect(balanceBlockedOf(lowBalanceAcc, okUsage)).toBe(false)
    expect(isLimitedNow(lowBalanceAcc, lowUsage)).toBe(true)

    const tokenRule: LimiterRule = {
      type: 'token',
      action: 'skip',
      enabled: true,
      period: 3600,
      threshold: 1000,
    }
    const tokenAcc = makeAccount({
      id: 'tok-1',
      limiters: [tokenRule],
    })
    const kind = ruleKindOf(tokenRule)
    const winStart = kindWindowStart(kind)
    const hitReading: TokenReading[] = [{ kind, used: 1200, windowStart: winStart }]
    const okReading: TokenReading[] = [{ kind, used: 500, windowStart: winStart }]
    expect(tokenBlockedOf(tokenAcc, hitReading)).toBe(true)
    expect(tokenBlockedOf(tokenAcc, okReading)).toBe(false)
    expect(isLimitedNow(tokenAcc, undefined, hitReading)).toBe(true)
  })

  it('visibleAccounts 与 filterCounts 正确执行多维组合筛选及两级计数口径', () => {
    const future = Date.now() + 120_000
    const accounts: AccountRecord[] = [
      makeAccount({ id: 'a1', name: 'Alpha Main', email: 'alpha@corp.io', provider: 'workbuddy', enabled: true }),
      makeAccount({
        id: 'a2',
        name: 'Beta Limited',
        provider: 'workbuddy',
        enabled: true,
        rateLimits: { 'claude-4': { resetAt: future } },
      }),
      makeAccount({ id: 'a3', name: 'Gamma Off', provider: 'codex', enabled: false }),
      makeAccount({ id: 'a4', name: 'Delta Active', provider: 'codex', enabled: true }),
    ]
    const groupMap = (provider: string) => (provider === 'codex' ? 'g-code' : 'g-default')

    const byGroup = visibleAccounts(accounts, { ...ALL_FILTER, group: 'g-code' }, undefined, undefined, groupMap)
    expect(byGroup.map(a => a.id)).toEqual(['a3', 'a4'])

    const bySearch = visibleAccounts(accounts, { ...ALL_FILTER, q: 'alpha@corp' })
    expect(bySearch.map(a => a.id)).toEqual(['a1'])

    const limitedEnabled = visibleAccounts(accounts, { ...ALL_FILTER, enabled: 'enabled', limit: 'limited' })
    expect(limitedEnabled.map(a => a.id)).toEqual(['a2'])

    // 两级分段计数：选择 enabled=enabled 且 limit=limited 时，状态段仍统计全量 4 个，限流段只统计已启用的 3 个
    const counts = filterCounts(accounts, { ...ALL_FILTER, enabled: 'enabled', limit: 'limited' })
    expect(counts).toEqual({
      enabledAll: 4,
      enabled: 3,
      disabled: 1,
      limitAll: 3,
      normal: 2,
      limited: 1,
    })
  })

  it('accountGroups 按提供商归组并保持组顺位与过滤口径', () => {
    const accounts: AccountRecord[] = [
      makeAccount({ id: 'c1', provider: 'codex', priority: 1 }),
      makeAccount({ id: 'w1', provider: 'workbuddy', priority: 2 }),
      makeAccount({ id: 'c2', provider: 'codex', priority: 3, enabled: false }),
    ]

    const groups = accountGroups(accounts, acc => isEnabled(acc))
    expect(groups.map(g => g.provider)).toEqual(['codex', 'workbuddy'])
    expect(groups[0].accounts.map(a => a.id)).toEqual(['c1'])
    expect(groups[0].members.map(a => a.id)).toEqual(['c1', 'c2'])
    expect(groups[0].enabled).toBe(1)
    expect(groups[0].disabled).toBe(1)
    expect(groups[1].accounts.map(a => a.id)).toEqual(['w1'])
  })

  it('限流展示格式化工具支持默认回退与单位桥接', () => {
    expect(formatTokenCount('bad')).toBe('—')
    expect(formatTokenCount(500.4)).toBe('500')
    ;(window as unknown as { wbUnits?: { formatTokens(n: number): string } }).wbUnits = {
      formatTokens: n => `${(n / 1000).toFixed(0)}K`,
    }
    expect(formatTokenCount(25_000)).toBe('25K')

    expect(formatIntervalSeconds(1800)).toBe('30 分钟')
    expect(formatIntervalSeconds(7200)).toBe('2 小时')
    expect(formatIntervalSeconds(45)).toBe('45 秒')
    expect(tokenCountdownText(90_000, false)).toBeTruthy()
  })
})

describe('账号管理：accounts-store 状态与持久化', () => {
  beforeEach(() => {
    localStorage.clear()
    clearFilter()
    clearSelection()
    setNamesHidden(false)
    setGroupTotalFiltered(false)
    setAllGroupsCollapsed(['workbuddy', 'codex'], false)
  })

  afterEach(() => {
    clearFilter()
    clearSelection()
    localStorage.clear()
  })

  it('筛选条件更新、激活检测与一键重置正常工作并触发订阅通知', () => {
    let ticks = 0
    const unsub = subscribe(() => {
      ticks += 1
    })
    try {
      expect(filterActive()).toBe(false)

      setSearchFilter('alpha')
      setProviderFilter('codex')
      setSegmentFilter('enabled', 'enabled')
      setSegmentFilter('limit', 'limited')

      expect(filterActive()).toBe(true)
      expect(getStore().filter).toEqual({
        group: 'all',
        provider: 'codex',
        enabled: 'enabled',
        limit: 'limited',
        q: 'alpha',
      })
      expect(ticks).toBeGreaterThanOrEqual(4)

      // 切换分组时重置提供商筛选到 all
      setGroupFilter('g-team')
      expect(getStore().filter.group).toBe('g-team')
      expect(getStore().filter.provider).toBe('all')

      clearFilter()
      expect(filterActive()).toBe(false)
      expect(getStore().filter).toEqual(ALL_FILTER)
    } finally {
      unsub()
    }
  })

  it('分组折叠与展开全部同步持久化最新集合，避免写入旧状态', () => {
    toggleGroupCollapsed('workbuddy')
    expect(groupCollapsed('workbuddy')).toBe(true)
    expect(JSON.parse(localStorage.getItem('workbuddy-desktop-accounts-collapsed') || '[]')).toEqual(['workbuddy'])

    setAllGroupsCollapsed(['workbuddy', 'codex'], true)
    expect(groupCollapsed('codex')).toBe(true)
    expect(new Set(JSON.parse(localStorage.getItem('workbuddy-desktop-accounts-collapsed') || '[]'))).toEqual(
      new Set(['workbuddy', 'codex']),
    )

    setAllGroupsCollapsed(['workbuddy', 'codex'], false)
    expect(groupCollapsed('workbuddy')).toBe(false)
    expect(groupCollapsed('codex')).toBe(false)
    expect(JSON.parse(localStorage.getItem('workbuddy-desktop-accounts-collapsed') || '[]')).toEqual([])
  })

  it('批量勾选、清空选择与账号名星号掩码、跨窗口合计口径同步正常', () => {
    togglePick('acc-1', true)
    expect(isPicked('acc-1')).toBe(true)
    setAllPicked(['acc-2', 'acc-3'], true)
    expect(getStore().selected.size).toBe(3)
    setAllPicked(['acc-1', 'acc-2'], false)
    expect([...getStore().selected]).toEqual(['acc-3'])
    clearSelection()
    expect(getStore().selected.size).toBe(0)

    expect(maskName('ab')).toBe('****')
    expect(maskName('alice')).toBe('*****')
    expect(maskName('very-long-account-identifier-123456')).toBe('************')

    toggleNamesHidden()
    expect(getStore().namesHidden).toBe(true)
    expect(localStorage.getItem('workbuddy-desktop-accounts-names-hidden')).toBe('1')
    setNamesHidden(false)
    expect(getStore().namesHidden).toBe(false)

    localStorage.setItem('workbuddy-desktop-accounts-group-total-filtered', '1')
    syncGroupTotalPreference()
    expect(getStore().groupTotalFiltered).toBe(true)
  })
})
