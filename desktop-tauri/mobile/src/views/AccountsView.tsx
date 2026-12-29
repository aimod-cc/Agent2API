import { useEffect, useMemo, useRef, useState } from 'react'
import {
  fetchAccounts,
  fetchCustomProviders,
  queryAccounts,
  refreshExpiringAccounts,
  setAccountEnabled,
  type Account,
  type AccountQueryCounts,
  type AccountQueryGroup,
  type AccountStatusFilter,
} from '../core/api'
import { formatRelativeTime, providerDisplayName, syncProviderLabels } from '../core/format'
import { t } from '../core/i18n'
import { invalidateCheckinCache, invalidateRoutingQueueCache } from '../core/page-cache'
import { serverIdentity } from '../core/servers'
import { parseMobileQuota, supportsAccountUsage } from '../core/usage-model'
import {
  cancelAllUsageQueries,
  queryBatchUsage,
  setUsageSettledHandler,
  syncUsageSnapshot,
  useUsageClock,
  useUsageStore,
} from '../core/usage-controller'
import { store, useStore } from '../core/store'
import {
  CommonScaffold,
  CommonSwitch,
  EmptyBlock,
  RecordCard,
  SearchField,
  TonalChip,
  TonalIconButton,
} from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { usageTaskPending } from '../../../ui-shared/usage-query-task'
import {
  AccountsFilterSheet,
  activeAdvancedFilterCount,
  DEFAULT_ACCOUNT_FILTERS,
  type AccountFilters,
} from './AccountsFilterSheet'
import {
  AccountQuotaSection,
  BatchQuotaBanner,
  GroupQuotaHeader,
} from './MobileQuotaCard'

const PAGE_SIZE = 50
const COLLAPSED_PROVIDERS_KEY = 'agent2api.mobile.accounts.collapsed'

function loadCollapsedProviders(): Set<string> {
  try {
    const raw = localStorage.getItem(COLLAPSED_PROVIDERS_KEY)
    if (!raw) return new Set()
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(
      parsed
        .filter((item): item is string => typeof item === 'string')
        .map(item => item.trim())
        .filter(Boolean),
    )
  } catch {
    return new Set()
  }
}

function persistCollapsedProviders(next: ReadonlySet<string>): void {
  try {
    localStorage.setItem(COLLAPSED_PROVIDERS_KEY, JSON.stringify([...next]))
  } catch {
    /* ignore storage failures in private browsing */
  }
}

const QUICK_FILTERS: ReadonlyArray<{ id: AccountStatusFilter; label: string }> = [
  { id: 'all', label: '全部' },
  { id: 'enabled', label: '已启用' },
  { id: 'limited', label: '限流中' },
  { id: 'relogin', label: '需重登' },
]

export function isAccountBalancePaused(acc: Account): boolean {
  const entry = acc.routingCooldowns?.['@account']
  return entry?.kind === 'balance' && Boolean(entry.resetAt && entry.resetAt > Date.now())
}

export function isAccountRateLimited(acc: Account): boolean {
  const now = Date.now()
  if (acc.upstreamCooldownUntil && acc.upstreamCooldownUntil > now) return true
  if (acc.providerCooldown?.resetAt && acc.providerCooldown.resetAt > now) return true
  const checks = [acc.rateLimits, acc.routingCooldowns]
  for (const map of checks) {
    if (!map) continue
    for (const info of Object.values(map)) {
      if (info?.resetAt && info.resetAt > now) return true
    }
  }
  return false
}

export function accountTitle(acc: Account): string {
  return (
    acc.name?.trim() ||
    acc.displayName?.trim() ||
    acc.nickname?.trim() ||
    acc.email?.trim() ||
    acc.id
  )
}

export function AccountsView({ active = true }: { active?: boolean }) {
  const { server, session, refreshSeq, navTabs } = useStore()
  const [accounts, setAccounts] = useState<Account[]>(() => session?.accounts?.accounts || [])
  const [counts, setCounts] = useState<AccountQueryCounts | null>(null)
  const [groups, setGroups] = useState<AccountQueryGroup[]>([])
  const [currentId, setCurrentId] = useState<string | null>(
    () => session?.accounts?.currentAccountId || null,
  )
  const [currentByProvider, setCurrentByProvider] = useState<Record<string, string | null>>(
    () => session?.accounts?.currentAccountIds || {},
  )
  const usageState = useUsageStore()
  const [keyword, setKeyword] = useState('')
  const [filters, setFilters] = useState<AccountFilters>(DEFAULT_ACCOUNT_FILTERS)
  const [filterOpen, setFilterOpen] = useState(false)
  const [collapsed, setCollapsed] = useState<Set<string>>(() => loadCollapsedProviders())
  const [expandingProviders, setExpandingProviders] = useState<Set<string>>(() => new Set())
  const customLabelsRef = useRef<Map<string, string>>(new Map())
  const querySeqRef = useRef(0)
  const lastMetaRefreshSeqRef = useRef(-1)
  const lastQuerySigRef = useRef('')
  const lastQueryAtRef = useRef(0)
  const activeRef = useRef(active)
  activeRef.current = active
  const [busyId, setBusyId] = useState<string | null>(null)
  const [refreshingTokens, setRefreshingTokens] = useState(false)
  const [matchedTotal, setMatchedTotal] = useState<number | null>(null)
  const [loadingMore, setLoadingMore] = useState(false)

  const collapsedLower = useMemo(
    () => new Set([...collapsed].map(item => item.toLowerCase())),
    [collapsed],
  )
  const collapsedList = useMemo(() => [...collapsed].sort(), [collapsed])
  const collapsedKey = collapsedList.join(',')

  const queryPayload = (offset: number) => ({
    q: keyword.trim() || undefined,
    status: filters.status,
    providers: filters.providers.length ? filters.providers : undefined,
    collapsed: collapsedList.length ? collapsedList : undefined,
    expiry: filters.expiry,
    usage: filters.usage,
    offset,
    pageSize: PAGE_SIZE,
  })

  const loadAccounts = async (signal?: AbortSignal, clearedExpanding?: ReadonlySet<string>) => {
    const id = serverIdentity()
    if (!server?.base) return
    const seq = ++querySeqRef.current
    try {
      const qRes = await queryAccounts(queryPayload(0), signal).catch(() => null)
      const baseRes = qRes?.accounts ? null : await fetchAccounts(signal).catch(() => null)
      if (serverIdentity() !== id || seq !== querySeqRef.current) return
      if (qRes?.providers) syncProviderLabels(qRes.providers)
      if (baseRes?.providers) syncProviderLabels(baseRes.providers)
      if (session?.accounts?.providers) syncProviderLabels(session.accounts.providers)
      if (qRes?.accounts) {
        setAccounts(qRes.accounts)
        setMatchedTotal(
          typeof qRes.displayTotal === 'number'
            ? qRes.displayTotal
            : typeof qRes.total === 'number'
              ? qRes.total
              : qRes.accounts.length,
        )
        if (qRes.currentAccountId !== undefined) setCurrentId(qRes.currentAccountId)
        if (qRes.currentAccountIds) setCurrentByProvider(qRes.currentAccountIds)
        if (qRes.counts) {
          const st = { ...qRes.counts.status }
          if (!st.enabled && !keyword.trim() && typeof qRes.summary?.enabled === 'number') {
            st.enabled = qRes.summary.enabled
          }
          if (!st.disabled && !keyword.trim() && typeof qRes.summary?.disabled === 'number') {
            st.disabled = qRes.summary.disabled
          }
          setCounts({ ...qRes.counts, status: st })
        } else {
          setCounts(null)
        }
        const labelById = new Map<string, string>(customLabelsRef.current)
        for (const p of session?.accounts?.providers || []) {
          if (p.id && p.label) labelById.set(p.id.toLowerCase(), p.label)
        }
        for (const p of qRes.providers || []) {
          if (p.id && p.label) labelById.set(p.id.toLowerCase(), p.label)
        }
        setGroups(
          (qRes.groups || []).map(g => {
            const rawId = (g.id || g.provider || '').trim()
            const gid = rawId.toLowerCase()
            return {
              ...g,
              label: g.label || labelById.get(gid) || providerDisplayName(rawId),
            }
          }),
        )
      } else if (baseRes?.accounts) {
        setAccounts(baseRes.accounts)
        setCounts(null)
        setMatchedTotal(null)
      }
      if (baseRes) {
        if (baseRes.currentAccountId !== undefined) setCurrentId(baseRes.currentAccountId)
        if (baseRes.currentAccountIds) setCurrentByProvider(baseRes.currentAccountIds)
      }
    } catch {
      /* handled by store or fallback to session */
    } finally {
      if (!signal?.aborted && seq === querySeqRef.current) {
        setExpandingProviders(prev => {
          if (prev.size === 0) return prev
          if (!clearedExpanding) return new Set()
          const next = new Set(prev)
          for (const key of clearedExpanding) next.delete(key)
          return next.size === prev.size ? prev : next
        })
      }
    }
  }

  const handleLoadMore = async () => {
    if (loadingMore || matchedTotal === null || accounts.length >= matchedTotal) return
    const id = serverIdentity()
    setLoadingMore(true)
    try {
      const nextRes = await queryAccounts(queryPayload(accounts.length))
      if (serverIdentity() !== id) return
      if (nextRes?.accounts?.length) {
        setAccounts(prev => {
          const seen = new Set(prev.map(item => item.id))
          const appended = nextRes.accounts.filter(item => !seen.has(item.id))
          return appended.length ? [...prev, ...appended] : prev
        })
      }
      if (typeof nextRes?.displayTotal === 'number') setMatchedTotal(nextRes.displayTotal)
      else if (typeof nextRes?.total === 'number') setMatchedTotal(nextRes.total)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('加载更多失败'), 'danger')
    } finally {
      setLoadingMore(false)
    }
  }

  useEffect(() => {
    if (session?.accounts?.accounts?.length && accounts.length === 0 && !counts) {
      setAccounts(session.accounts.accounts)
    }
  }, [session, accounts.length, counts])

  // 余额快照与自定义提供商标签仅在页面可见且数据过期/全局刷新时拉取
  useEffect(() => {
    if (!active || !server?.base) return
    if (lastMetaRefreshSeqRef.current === refreshSeq) return
    lastMetaRefreshSeqRef.current = refreshSeq
    const controller = new AbortController()
    const id = serverIdentity()
    void syncUsageSnapshot({ signal: controller.signal, forceFull: true })
    fetchCustomProviders(controller.signal)
      .then(customRes => {
        if (serverIdentity() !== id) return
        if (!customRes?.providers) return
        syncProviderLabels(customRes.providers)
        const nextLabels = new Map<string, string>()
        for (const p of customRes.providers) {
          const pname = p.label || p.name
          if (p.id && pname) nextLabels.set(p.id.toLowerCase(), pname)
        }
        customLabelsRef.current = nextLabels
        if (nextLabels.size > 0) {
          setGroups(prev => prev.map(g => {
            const rawId = (g.id || g.provider || '').trim()
            const customLabel = nextLabels.get(rawId.toLowerCase())
            return customLabel && !g.label ? { ...g, label: customLabel } : g
          }))
        }
      })
      .catch(() => {})
    return () => controller.abort()
  }, [active, refreshSeq, server?.base])

  const querySignature = JSON.stringify({
    refreshSeq,
    base: server?.base || '',
    keyword,
    filters,
    collapsedKey,
  })

  useEffect(() => {
    if (!active || !server?.base) return
    const now = Date.now()
    if (
      lastQuerySigRef.current === querySignature
      && lastQueryAtRef.current > 0
      && now - lastQueryAtRef.current < 45_000
    ) {
      return
    }
    lastQuerySigRef.current = querySignature
    lastQueryAtRef.current = now
    const controller = new AbortController()
    void loadAccounts(controller.signal, new Set(expandingProviders))
    return () => controller.abort()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, querySignature])

  // 额度查询任务完成后自动刷新分组汇总与筛选计数；后台时先标脏，切回时再刷新
  const loadAccountsRef = useRef(loadAccounts)
  loadAccountsRef.current = loadAccounts
  useEffect(() => {
    setUsageSettledHandler(() => {
      if (activeRef.current) {
        lastQueryAtRef.current = Date.now()
        void loadAccountsRef.current()
      } else {
        lastQueryAtRef.current = 0
      }
    })
    return () => setUsageSettledHandler(null)
  }, [])

  const accountFeatures = session?.accountFeatures
  const hasPendingUsage = useMemo(
    () => Object.values(usageState.tasks).some(usageTaskPending),
    [usageState.tasks],
  )
  const startingAllUsage = usageState.startingKeys.includes('batch:*')
  const hasVisibleCountdowns = useMemo(
    () => accounts.some(acc => {
      const row = usageState.rows[acc.id]
      if (!row) return false
      return parseMobileQuota(row, usageState.dailyBurn[acc.id]).hasLiveCountdown
    }),
    [accounts, usageState.rows, usageState.dailyBurn],
  )
  const quotaNow = useUsageClock(
    active && (hasPendingUsage || hasVisibleCountdowns),
    hasPendingUsage ? 1_000 : 30_000,
  )

  const queryableIdsByProvider = useMemo(() => {
    const byId = new Map<string, Account>()
    for (const acc of session?.accounts?.accounts || []) {
      if (acc.id) byId.set(acc.id, acc)
    }
    for (const acc of accounts) {
      if (acc.id) byId.set(acc.id, acc)
    }
    const map = new Map<string, string[]>()
    for (const acc of byId.values()) {
      if (acc.available === false || !supportsAccountUsage(acc, accountFeatures)) continue
      const key = (acc.provider || 'other').trim().toLowerCase()
      const list = map.get(key)
      if (list) list.push(acc.id)
      else map.set(key, [acc.id])
    }
    return map
  }, [session?.accounts?.accounts, accounts, accountFeatures])

  const totalQueryableCount = useMemo(() => {
    let n = 0
    for (const ids of queryableIdsByProvider.values()) n += ids.length
    return n
  }, [queryableIdsByProvider])

  const [breakerNow, setBreakerNow] = useState(() => Date.now())
  const hasActiveBreaker = useMemo(
    () => accounts.some(acc => (Number(acc.breakerUntil) || 0) > breakerNow),
    [accounts, breakerNow],
  )
  useEffect(() => {
    if (!active || !hasActiveBreaker) return
    const timer = window.setInterval(() => setBreakerNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [active, hasActiveBreaker])

  const filtered = useMemo(() => {
    if (counts) return accounts
    const q = keyword.trim().toLowerCase()
    return accounts.filter(acc => {
      if (filters.status === 'enabled' && acc.enabled === false) return false
      if (filters.status === 'disabled' && acc.enabled !== false) return false
      if (filters.status === 'limited' && !isAccountRateLimited(acc)) return false
      if (filters.status === 'relogin' && !acc.needsRelogin) return false
      if (filters.providers.length > 0 && !filters.providers.includes((acc.provider || '').toLowerCase())) {
        return false
      }
      if (!q) return true
      const title = accountTitle(acc).toLowerCase()
      const email = (acc.email || '').toLowerCase()
      const prov = (acc.provider || '').toLowerCase()
      const provLabel = providerDisplayName(acc.provider).toLowerCase()
      return (
        title.includes(q) ||
        email.includes(q) ||
        prov.includes(q) ||
        provLabel.includes(q) ||
        acc.id.toLowerCase().includes(q)
      )
    })
  }, [accounts, counts, keyword, filters])

  const visibleGroups = useMemo<Array<{
    provider: string
    label?: string
    group?: AccountQueryGroup
    list: Account[]
    matchedCount: number
    isCollapsed: boolean
  }>>(() => {
    const byProvider = new Map<string, Account[]>()
    for (const acc of filtered) {
      const key = (acc.provider || 'other').toLowerCase()
      const list = byProvider.get(key) || []
      list.push(acc)
      byProvider.set(key, list)
    }

    if (groups.length > 0) {
      const result: Array<{
        provider: string
        label?: string
        group?: AccountQueryGroup
        list: Account[]
        matchedCount: number
        isCollapsed: boolean
      }> = []
      const seen = new Set<string>()
      for (const g of groups) {
        const rawProvider = (g.provider || g.id || '').trim()
        const providerKey = rawProvider.toLowerCase()
        if (!providerKey || seen.has(providerKey)) continue
        const list = byProvider.get(providerKey) || []
        const matchedCount = typeof g.matched === 'number' ? g.matched : list.length
        const isCollapsed = collapsedLower.has(providerKey)
        const isExpanding = expandingProviders.has(providerKey)
        if (matchedCount === 0 && list.length === 0) continue
        if (list.length === 0 && !isCollapsed && !isExpanding) continue
        seen.add(providerKey)
        result.push({
          provider: rawProvider,
          label: g.label,
          group: g,
          list,
          matchedCount: Math.max(matchedCount, list.length),
          isCollapsed,
        })
      }
      for (const [providerKey, list] of byProvider.entries()) {
        if (seen.has(providerKey)) continue
        const rawProvider = (list[0]?.provider || providerKey).trim() || providerKey
        result.push({
          provider: rawProvider,
          list,
          matchedCount: list.length,
          isCollapsed: collapsedLower.has(providerKey),
        })
      }
      return result
    }

    return Array.from(byProvider.entries()).map(([providerKey, list]) => ({
      provider: (list[0]?.provider || providerKey).trim() || providerKey,
      list,
      matchedCount: list.length,
      isCollapsed: collapsedLower.has(providerKey),
    }))
  }, [filtered, groups, collapsedLower, expandingProviders])

  const allGroupProviders = useMemo(() => {
    if (groups.length > 0) {
      const seen = new Set<string>()
      const list: string[] = []
      for (const g of groups) {
        const rawProvider = (g.provider || g.id || '').trim()
        const providerKey = rawProvider.toLowerCase()
        const count = g.total ?? g.count ?? g.matched ?? 0
        if (!providerKey || count <= 0 || seen.has(providerKey)) continue
        seen.add(providerKey)
        list.push(rawProvider)
      }
      return list
    }
    const seen = new Set<string>()
    const list: string[] = []
    for (const acc of accounts) {
      const rawProvider = (acc.provider || 'other').trim() || 'other'
      const providerKey = rawProvider.toLowerCase()
      if (seen.has(providerKey)) continue
      seen.add(providerKey)
      list.push(rawProvider)
    }
    return list
  }, [groups, accounts])

  const allCollapsed =
    allGroupProviders.length > 0 && allGroupProviders.every(provider => collapsedLower.has(provider.toLowerCase()))

  const handleToggleGroup = (provider: string) => {
    const raw = provider.trim()
    const key = raw.toLowerCase()
    const wasCollapsed = collapsedLower.has(key)
    const next = new Set([...collapsed].filter(item => item.toLowerCase() !== key))
    if (!wasCollapsed) next.add(raw)
    persistCollapsedProviders(next)
    if (wasCollapsed) {
      setExpandingProviders(prev => {
        const updated = new Set(prev)
        updated.add(key)
        return updated
      })
    }
    setCollapsed(next)
  }

  const handleToggleAllCollapsed = () => {
    if (allGroupProviders.length === 0) return
    const targetKeys = new Set(allGroupProviders.map(item => item.toLowerCase()))
    const next = new Set([...collapsed].filter(item => !targetKeys.has(item.toLowerCase())))
    if (allCollapsed) {
      setExpandingProviders(new Set(targetKeys))
    } else {
      for (const provider of allGroupProviders) next.add(provider)
      setExpandingProviders(new Set())
    }
    persistCollapsedProviders(next)
    setCollapsed(next)
  }

  const handleToggle = async (acc: Account, next: boolean) => {
    setBusyId(acc.id)
    setAccounts(prev => prev.map(item => (item.id === acc.id ? { ...item, enabled: next } : item)))
    try {
      await setAccountEnabled(acc.id, next)
      store.toast(next ? '已启用账号' : '已停用账号', 'success')
      invalidateRoutingQueueCache()
      invalidateCheckinCache()
      void store.refresh(true)
    } catch (err) {
      setAccounts(prev =>
        prev.map(item => (item.id === acc.id ? { ...item, enabled: !next } : item)),
      )
      store.toast(err instanceof Error ? err.message : '操作失败', 'danger')
    } finally {
      setBusyId(null)
    }
  }

  const handleRefreshExpiring = async () => {
    if (refreshingTokens) return
    setRefreshingTokens(true)
    try {
      await refreshExpiringAccounts()
      store.toast('已触发临期令牌刷新', 'success')
      lastQueryAtRef.current = Date.now()
      invalidateRoutingQueueCache()
      invalidateCheckinCache()
      await loadAccounts()
      void store.refresh(true)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '刷新令牌失败', 'danger')
    } finally {
      setRefreshingTokens(false)
    }
  }

  const advCount = activeAdvancedFilterCount(filters)
  const totalCount = counts?.status?.all ?? accounts.length
  const hasMore = matchedTotal !== null && accounts.length < matchedTotal

  const stickyHeader = (
    <>
      <SearchField
        value={keyword}
        onChange={setKeyword}
        placeholder={t('搜索账号名称、邮箱或提供商…')}
      />
      <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
        <div className='fc-filter-bar' style={{ flex: 1, minWidth: 0 }}>
          {QUICK_FILTERS.map(opt => {
            const active = filters.status === opt.id
            const c = counts?.status?.[opt.id]
            return (
              <button
                key={opt.id}
                type='button'
                className={`fc-filter-pill ${active ? 'is-active' : ''}`}
                onClick={() => setFilters(prev => ({ ...prev, status: opt.id }))}
              >
                <span>{t(opt.label)}</span>
                {typeof c === 'number' ? <span style={{ opacity: 0.72 }}>{c}</span> : null}
              </button>
            )
          })}
        </div>
        {allGroupProviders.length > 0 ? (
          <button
            type='button'
            className={`fc-filter-pill ${allCollapsed ? 'is-active' : ''}`}
            style={{ flex: 'none' }}
            title={allCollapsed ? t('展开全部分组') : t('折叠全部分组（只留组头）')}
            onClick={handleToggleAllCollapsed}
          >
            <GlyphIcon name={allCollapsed ? 'chevron-down' : 'chevron-right'} size={14} />
            <span>{allCollapsed ? t('展开') : t('折叠')}</span>
          </button>
        ) : null}
        <button
          type='button'
          className={`fc-filter-pill ${advCount > 0 ? 'is-active' : ''}`}
          style={{ flex: 'none' }}
          onClick={() => setFilterOpen(true)}
        >
          <GlyphIcon name='filter' size={14} />
          <span>{t('筛选')}</span>
          {advCount > 0 ? <span className='fc-filter-badge'>{advCount}</span> : null}
        </button>
      </div>
      <BatchQuotaBanner
        batch={usageState.batch}
        tasks={usageState.tasks}
        rows={usageState.rows}
        onlyFailedActive={filters.usage === 'failed'}
        onToggleOnlyFailed={() =>
          setFilters(prev => ({
            ...prev,
            usage: prev.usage === 'failed' ? 'all' : 'failed',
          }))
        }
      />
    </>
  )

  return (
    <CommonScaffold
      title={t('账号')}
      badge={<TonalChip tone='primary'>{totalCount}</TonalChip>}
      onBack={navTabs.includes('accounts') ? undefined : () => store.returnFromSubPage()}
      stickyHeader={stickyHeader}
      actions={
        <>
          <TonalIconButton
            icon={hasPendingUsage ? 'stop' : 'gauge'}
            primary={hasPendingUsage}
            spinning={startingAllUsage}
            disabled={startingAllUsage || (!hasPendingUsage && totalQueryableCount === 0)}
            onClick={() => {
              if (hasPendingUsage) void cancelAllUsageQueries()
              else void queryBatchUsage(undefined, t('全部'))
            }}
            title={hasPendingUsage ? t('取消额度查询') : t('查询全部账号额度')}
          />
          <TonalIconButton
            icon='calendar'
            onClick={() => store.setTab('checkin')}
            title={t('签到中心')}
          />
          <TonalIconButton
            icon='refresh'
            disabled={refreshingTokens}
            onClick={handleRefreshExpiring}
            title={t('刷新临期令牌')}
          />
          <TonalIconButton
            icon='plus'
            label={t('添加')}
            primary
            onClick={() => store.openSheet({ kind: 'add-account' })}
          />
        </>
      }
    >
      {visibleGroups.length === 0 ? (
        <EmptyBlock
          icon='accounts'
          title={totalCount === 0 ? t('还没有添加任何账号') : t('没有匹配的账号')}
          description={
            totalCount === 0
              ? t('添加上游 Agent 或网页端账号后，即可通过网关统一路由与调用')
              : t('尝试更换筛选条件或搜索关键词')
          }
          action={
            totalCount === 0 ? (
              <button
                type='button'
                className='fc-btn is-primary is-pill'
                onClick={() => store.openSheet({ kind: 'add-account' })}
              >
                <GlyphIcon name='plus' size={16} />
                <span>{t('添加第一个账号')}</span>
              </button>
            ) : (
              <button
                type='button'
                className='fc-btn is-sm'
                onClick={() => {
                  setKeyword('')
                  setFilters(DEFAULT_ACCOUNT_FILTERS)
                }}
              >
                {t('重置筛选')}
              </button>
            )
          }
        />
      ) : (
        visibleGroups.map(({ provider, label, group, list, matchedCount, isCollapsed }) => {
          const providerKey = provider.toLowerCase()
          const groupQueryableIds = queryableIdsByProvider.get(providerKey) || []
          let groupBusyCount = 0
          for (const id of groupQueryableIds) {
            if (usageTaskPending(usageState.tasks[id])) groupBusyCount++
          }

          return (
          <div
            key={provider}
            style={{ display: 'flex', flexDirection: 'column', gap: 10 }}
          >
            <GroupQuotaHeader
              provider={provider}
              label={label}
              group={group}
              shownCount={list.length}
              matchedCount={matchedCount}
              hasMore={hasMore}
              isCollapsed={isCollapsed}
              queryableIds={groupQueryableIds}
              busyCount={groupBusyCount}
              onToggle={() => handleToggleGroup(provider)}
            />
            {!isCollapsed
              ? list.map(acc => {
                  const title = accountTitle(acc)
                  const enabled = acc.enabled !== false
                  const limited = isAccountRateLimited(acc)
                  const isPrimary =
                    currentId === acc.id ||
                    (acc.provider ? currentByProvider[acc.provider] === acc.id : false)
                  const usageRow = usageState.rows[acc.id]
                  const usageTask = usageState.tasks[acc.id]
                  const usageStarting = usageState.startingKeys.includes(`single:${acc.id}`)
                  const accSupportsUsage = supportsAccountUsage(acc, accountFeatures)
                  const expiresAt = acc.accessTokenExpiresAt || acc.tokenExpiresAt || acc.expiresAt

                  return (
                    <RecordCard
                      key={acc.id}
                      onClick={() => store.openSheet({ kind: 'account-detail', account: acc })}
                    >
                      <div
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          gap: 12,
                        }}
                      >
                        <div
                          style={{
                            display: 'flex',
                            alignItems: 'center',
                            gap: 12,
                            minWidth: 0,
                            flex: 1,
                          }}
                        >
                          <ProviderAvatar provider={acc.provider} size={40} />
                          <div style={{ minWidth: 0, flex: 1 }}>
                            <div
                              style={{
                                fontSize: 15,
                                fontWeight: 700,
                                color: 'var(--fc-text)',
                                overflow: 'hidden',
                                textOverflow: 'ellipsis',
                                whiteSpace: 'nowrap',
                              }}
                            >
                              {title}
                            </div>
                            <div
                              style={{
                                fontSize: 12,
                                color: 'var(--fc-text-secondary)',
                                overflow: 'hidden',
                                textOverflow: 'ellipsis',
                                whiteSpace: 'nowrap',
                                marginTop: 2,
                              }}
                            >
                              {acc.email && acc.email !== title
                                ? acc.email
                                : providerDisplayName(acc.provider)}
                              {acc.editionLabel ? ` · ${acc.editionLabel}` : ''}
                            </div>
                          </div>
                        </div>

                        <CommonSwitch
                          checked={enabled}
                          disabled={busyId === acc.id}
                          onChange={next => void handleToggle(acc, next)}
                        />
                      </div>

                      <div
                        style={{
                          display: 'flex',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                          gap: 6,
                        }}
                      >
                        {isPrimary ? <TonalChip tone='primary'>首选</TonalChip> : null}
                        {(() => {
                          const breakerUntil = Number(acc.breakerUntil) || 0
                          const breakerRemaining = breakerUntil > breakerNow
                            ? Math.max(1, Math.ceil((breakerUntil - breakerNow) / 1000))
                            : 0
                          if (acc.needsRelogin) return <TonalChip tone='danger'>需重新登录</TonalChip>
                          if (breakerRemaining > 0) {
                            return <TonalChip tone='warning'>{t('熔断中 · 剩余 {seconds} 秒', { seconds: breakerRemaining })}</TonalChip>
                          }
                          if (isAccountBalancePaused(acc)) return <TonalChip tone='warning'>{t('余额不足暂停')}</TonalChip>
                          if (limited) return <TonalChip tone='warning'>限流冷却中</TonalChip>
                          if (enabled) return <TonalChip tone='success'>就绪</TonalChip>
                          return <TonalChip>已停用</TonalChip>
                        })()}
                        {expiresAt ? (
                          <TonalChip>令牌 {formatRelativeTime(expiresAt)}</TonalChip>
                        ) : null}
                      </div>

                      <AccountQuotaSection
                        account={acc}
                        row={usageRow}
                        task={usageTask}
                        allTasks={usageState.tasks}
                        starting={usageStarting}
                        dailyBurn={usageState.dailyBurn[acc.id]}
                        supportsUsage={accSupportsUsage}
                        now={quotaNow}
                      />
                    </RecordCard>
                  )
                })
              : null}
          </div>
          )
        })
      )}

      {hasMore ? (
        <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 6, padding: '4px 0 8px' }}>
          <button
            type='button'
            className='fc-btn is-sm'
            style={{ width: '100%' }}
            disabled={loadingMore}
            onClick={() => void handleLoadMore()}
          >
            {loadingMore
              ? t('正在加载…')
              : t('加载更多（已显示 {shown} / {total}）', { shown: accounts.length, total: matchedTotal ?? accounts.length })}
          </button>
        </div>
      ) : null}

      <AccountsFilterSheet
        open={filterOpen}
        filters={filters}
        counts={counts}
        groups={groups}
        onChange={setFilters}
        onReset={() => setFilters(DEFAULT_ACCOUNT_FILTERS)}
        onClose={() => setFilterOpen(false)}
      />
    </CommonScaffold>
  )
}
