import * as fs from 'node:fs'
import * as path from 'node:path'
import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { subscribePanelEvents, type PanelChanges, type PanelReadyPayload } from '../../../ui-shared/panel-events'
import { ensureAccountDetails } from './accounts-list-api'
import { useAccountsList } from './accounts-list-hook'
import type { AccountListView } from './accounts-list-view'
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

describe('Issue #930：实时通知、列表详情超时收敛与空闲零轮询', () => {
  let container: HTMLDivElement | null = null
  let root: Root | null = null

  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  function installBaseGlobals(accounts: AccountRecord[], queryImpl?: (query: unknown) => Promise<unknown>, getImpl?: (id: string) => Promise<unknown>) {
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
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      currentPage: 'accounts',
      getState: () => ({
        accounts: {
          accounts,
          summary: { total: accounts.length, enabled: accounts.length, disabled: 0, limited: 0 },
        },
        claimVerificationProviders: ['zcode', 'zcode-intl'],
        accountVerificationProviders: ['zcode', 'zcode-intl'],
      }),
      applyAccounts: () => {},
      subscribeRefresh: () => () => {},
      toast: () => {},
    }
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      platform: 'web',
      queryAccounts: queryImpl || (async () => ({ accounts: [], total: 0, displayTotal: 0, offset: 0, hasMore: false, nextOffset: 0 })),
      getAccount: getImpl || (async () => null),
      zcodeClaimVerification: vi.fn(async () => ({ supported: true, task: null })),
      zcodeCaptchaStats: vi.fn(async () => ({ required: false })),
    }
  }

  function makeView(accounts: AccountRecord[]): AccountListView {
    const counts = filterCounts(accounts, ALL_FILTER)
    const groups = accountGroups(accounts, acc => isEnabled(acc))
    return {
      snapshot: {
        accounts,
        summary: { total: accounts.length, enabled: accounts.length, disabled: 0, available: accounts.length, limited: 0 },
      },
      groups,
      counts,
      sorting: null,
    }
  }

  afterEach(() => {
    vi.useRealTimers()
    window.dispatchEvent(new Event('pagehide'))
    if (root) {
      act(() => { root?.unmount() })
      root = null
    }
    if (container) {
      container.remove()
      container = null
    }
    Object.defineProperty(document, 'hidden', { configurable: true, value: false })
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' })
    delete (window as unknown as { wbZcodeClaimVerification?: unknown }).wbZcodeClaimVerification
    delete (window as unknown as { wbZcodeCaptchaPool?: unknown }).wbZcodeCaptchaPool
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbApp?: unknown }).wbApp
    delete window.wbI18n
  })

  it('subscribePanelEvents 解析可选的 claimVerification 与 claimVerificationActive 字段并兼容旧后端', async () => {
    vi.useFakeTimers()
    const encoder = new TextEncoder()
    let controllerRef: ReadableStreamDefaultController<Uint8Array> | null = null
    const readyPayloads: PanelReadyPayload[] = []
    const changeEvents: PanelChanges[] = []

    const stop = subscribePanelEvents({
      open: async () => new Response(new ReadableStream<Uint8Array>({
        start(ctrl) { controllerRef = ctrl },
      }), { status: 200, headers: { 'content-type': 'text/event-stream' } }),
      changed: changes => { changeEvents.push(changes) },
      fallback: () => {},
      onInitialReady: payload => { readyPayloads.push(payload) },
    })

    await vi.advanceTimersByTimeAsync(10)
    controllerRef!.enqueue(encoder.encode(
      'event: ready\ndata: {"accounts":1,"balances":1,"usage":1,"connections":0,"proxies":1,"claimVerification":2,"claimVerificationActive":true}\n\n',
    ))
    await vi.advanceTimersByTimeAsync(150)

    expect(readyPayloads).toHaveLength(1)
    expect(readyPayloads[0]?.claimVerificationActive).toBe(true)
    expect(changeEvents).toHaveLength(0)

    controllerRef!.enqueue(encoder.encode(
      'event: change\ndata: {"accounts":1,"balances":1,"usage":1,"connections":0,"proxies":1,"claimVerification":3}\n\n',
    ))
    await vi.advanceTimersByTimeAsync(150)

    expect(changeEvents).toEqual([
      { accounts: false, balances: false, usage: false, connections: false, proxies: false, claimVerification: true },
    ])

    // 兼容未携带 claimVerification 字段的旧版服务端推送（与 0 比较不报错）
    controllerRef!.enqueue(encoder.encode(
      'event: change\ndata: {"accounts":2,"balances":1,"usage":1,"connections":0,"proxies":1}\n\n',
    ))
    await vi.advanceTimersByTimeAsync(150)
    expect(changeEvents[1]?.accounts).toBe(true)

    controllerRef!.enqueue(encoder.encode(
      'event: change\ndata: {"accounts":3,"balances":1,"usage":1,"connections":0,"proxies":1}\n\n',
    ))
    await vi.advanceTimersByTimeAsync(150)
    expect(changeEvents[2]?.accounts).toBe(true)
    expect(changeEvents[2]?.claimVerification).toBe(false)

    stop()
  })

  it('ensureAccountDetails 与 useAccountsList 遇到接口卡死/缺详情/后台挂起时能超时收敛并恢复', async () => {
    vi.useFakeTimers()
    const hangingGet = vi.fn(() => new Promise(() => {}))
    const accMissing = makeAccount({ id: 'a-missing', detailsLoaded: false })
    installBaseGlobals([accMissing], undefined, hangingGet)

    const timeoutPromise = ensureAccountDetails('a-missing').catch(err => err as Error)
    await vi.advanceTimersByTimeAsync(25_100)
    const err = await timeoutPromise
    expect(err).toBeInstanceOf(Error)
    expect((err as Error).message).toBe('详情读取超时')

    // useAccountsList：挂载时处于隐藏标签页不挂起 loading，切回前台后首次拉取不降级为 metadataOnly；增量更新出现缺详情行后，拉取失败会收敛到 detailErrorIds 且可重试恢复
    let allowDetailResolve = false
    const accReady = makeAccount({ id: 'a-ready', detailsLoaded: true })
    const queryCalls: Array<Record<string, unknown>> = []
    const queryImpl = vi.fn(async (raw: unknown) => {
      const payload = (raw || {}) as Record<string, unknown>
      queryCalls.push(payload)
      if (Array.isArray(payload.ids)) {
        if (!allowDetailResolve) {
          return {
            accounts: [],
            groups: [],
            total: 2,
            displayTotal: 2,
            offset: 0,
            hasMore: false,
            nextOffset: 0,
          }
        }
        return {
          accounts: [makeAccount({ id: 'a-missing', detailsLoaded: true, balance: '99' })],
          groups: [],
          total: 2,
          displayTotal: 2,
          offset: 0,
          hasMore: false,
          nextOffset: 0,
        }
      }
      if (payload.metadataOnly) {
        return {
          accounts: [],
          groups: [],
          total: 2,
          displayTotal: 2,
          displayIds: ['a-ready', 'a-missing'],
          offset: 0,
          hasMore: false,
          nextOffset: 0,
          summary: { total: 2, enabled: 2, disabled: 0, available: 2, limited: 0 },
        }
      }
      return {
        accounts: [accReady],
        groups: [],
        total: 1,
        displayTotal: 1,
        offset: 0,
        hasMore: false,
        nextOffset: 0,
        summary: { total: 1, enabled: 1, disabled: 0, available: 1, limited: 0 },
      }
    })
    installBaseGlobals([accReady], queryImpl)
    Object.defineProperty(document, 'hidden', { configurable: true, value: true })

    let latestHook: ReturnType<typeof useAccountsList> | null = null
    function Harness(props: { revision: number; view: AccountListView }) {
      latestHook = useAccountsList({
        q: '',
        providers: [],
        enabled: 'all',
        limit: 'all',
        collapsed: [],
        groupTotalFiltered: false,
        offset: 0,
        pageSize: 50,
      }, false, props.revision, props.view)
      return null
    }

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    const view1 = makeView([accReady])
    await act(async () => {
      root!.render(React.createElement(Harness, { revision: 1, view: view1 }))
    })
    expect(queryCalls).toHaveLength(0)

    Object.defineProperty(document, 'hidden', { configurable: true, value: false })
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'))
    })
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50)
    })

    expect(queryCalls).toHaveLength(1)
    expect(queryCalls[0]?.metadataOnly).toBe(false)
    expect(latestHook!.loading).toBe(false)

    // 后续索引刷新引入尚未拉取详情的账号 a-missing，但详情批查空回 -> 应立即收敛到 detailErrorIds
    const view2 = makeView([accReady, accMissing])
    await act(async () => {
      root!.render(React.createElement(Harness, { revision: 2, view: view2 }))
    })
    await act(async () => {
      await vi.advanceTimersByTimeAsync(200)
    })

    expect(queryCalls.some(call => Array.isArray(call.ids) && call.ids.includes('a-missing'))).toBe(true)
    expect(latestHook!.loading).toBe(false)
    expect(latestHook!.detailErrorIds.has('a-missing')).toBe(true)

    allowDetailResolve = true
    await act(async () => {
      latestHook!.retryDetails(['a-missing'])
    })
    await act(async () => {
      await vi.advanceTimersByTimeAsync(50)
    })
    expect(latestHook!.detailErrorIds.has('a-missing')).toBe(false)
  })

  it('空闲时 zcode-claim-verification 与 zcode-captcha-pool 保持 0 轮询，仅在 wake 时按需轮询一次', async () => {
    vi.useFakeTimers()
    const zcodeAccount = makeAccount({ id: 'z1', provider: 'zcode' })
    installBaseGlobals([zcodeAccount])
    const desktop = (window as unknown as {
      workbuddyDesktop: {
        zcodeClaimVerification: ReturnType<typeof vi.fn>
        zcodeCaptchaStats: ReturnType<typeof vi.fn>
      }
    }).workbuddyDesktop

    const claimSrc = fs.readFileSync(path.resolve(__dirname, '../../../ui/zcode-claim-verification.js'), 'utf8')
    const poolSrc = fs.readFileSync(path.resolve(__dirname, '../../../ui/zcode-captcha-pool.js'), 'utf8')
    new Function(claimSrc)()
    new Function(poolSrc)()

    await vi.advanceTimersByTimeAsync(60_000)
    expect(desktop.zcodeClaimVerification).toHaveBeenCalledTimes(0)
    expect(desktop.zcodeCaptchaStats).toHaveBeenCalledTimes(0)

    const api = (window as unknown as {
      wbZcodeClaimVerification?: { wake?: (targets?: Array<{ provider: string; accountId: string }>) => void }
    }).wbZcodeClaimVerification
    api?.wake?.([{ provider: 'zcode', accountId: 'z1' }])
    await vi.advanceTimersByTimeAsync(1_000)
    expect(desktop.zcodeClaimVerification).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(60_000)
    expect(desktop.zcodeClaimVerification).toHaveBeenCalledTimes(1)
    expect(desktop.zcodeCaptchaStats).toHaveBeenCalledTimes(0)
  })
})
