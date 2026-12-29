import { useEffect, useMemo, useState } from 'react'
import {
  activeGroupSortRules,
  moveIdToTop,
  partitionRoutingSections,
  reorderIds,
  workspaceAccountName,
  workspaceAccountProvider,
  type RouteAccountOrderMode,
  type RouteProfile,
  type RoutingSectionKey,
  type RoutingWorkspace,
  type RoutingWorkspaceAccount,
} from '../core/api'
import { formatRelativeTime, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import { CommonSwitch, EmptyBlock, SearchField, SectionHeader, TonalChip } from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { RoutingConfirmSheet } from './RoutingScopeSheet'

const ACCOUNT_PAGE_SIZE = 30

const COLLAPSED_SECTIONS: ReadonlyArray<{ key: Exclude<RoutingSectionKey, 'active'>; label: string }> = [
  { key: 'excluded', label: '未参与本路由' },
  { key: 'disabled', label: '账号全部禁用' },
  { key: 'empty', label: '还没有账号' },
]

export function routingAccountStatusText(
  acc: RoutingWorkspaceAccount,
  workspace: RoutingWorkspace | null,
  now: number,
): string {
  if (acc.enabled === false) return t('已禁用')
  if (acc.hasCredentials === false) return t('缺少凭据')
  if (acc.breakerUntil && acc.breakerUntil > now) {
    return `${t('熔断隔离')} · ${formatRelativeTime(acc.breakerUntil)}`
  }
  if (acc.upstreamCooldownUntil && acc.upstreamCooldownUntil > now) {
    return `${t('上游冷却')} · ${formatRelativeTime(acc.upstreamCooldownUntil)}`
  }
  const state = workspace?.accountStates?.[acc.id]
  if (state?.resetAt && state.resetAt > now) {
    return `${t('限流中')} · ${formatRelativeTime(state.resetAt)}`
  }
  if (state?.limitedModels && state.limitedModels > 0) {
    return t('{n} 个模型限流', { n: state.limitedModels })
  }
  const conns = workspace?.metrics?.accountConnections?.[acc.id]
  if (conns && conns > 0) {
    return t('在途 {n} / {limit}', { n: conns, limit: Number(acc.maxConcurrent) || '∞' })
  }
  return ''
}

function sortRulesLabel(provider: string, workspace: RoutingWorkspace): string {
  const rules = activeGroupSortRules(provider, workspace.sorting)
  const names = rules.map(rule =>
    rule.key === 'credit'
      ? t('积分到期时间')
      : rule.key === 'balance'
        ? t('可用余额')
        : t('账号添加时间'),
  )
  return names.join('、')
}

export function RoutingProviderSection({
  workspace,
  profile,
  globalAccounts,
  independent,
  locked,
  busy,
  onMutate,
  onToggleGlobalAccounts,
}: {
  workspace: RoutingWorkspace
  profile: RouteProfile
  globalAccounts: boolean
  independent: boolean
  locked: boolean
  busy: boolean
  onMutate: (fn: (draft: RouteProfile) => void) => void
  onToggleGlobalAccounts: (ids: string[], enabled: boolean) => Promise<void>
}) {
  const [search, setSearch] = useState('')
  const [opened, setOpened] = useState<Record<string, boolean>>({})
  const [sectionOpen, setSectionOpen] = useState<Partial<Record<RoutingSectionKey, boolean>>>({})
  const [shownByKey, setShownByKey] = useState<Record<string, number>>({})
  const [confirmAction, setConfirmAction] = useState<
    | { kind: 'remove-all' }
    | { kind: 'disable-group'; provider: string; label: string; ids: string[] }
    | null
  >(null)

  const query = search.trim().toLowerCase()
  const now = Date.now()

  useEffect(() => {
    setShownByKey({})
  }, [query, workspace.model])

  const providerLabel = (id: string) => {
    const found = workspace.providers.find(item => item.id === id)
    return providerDisplayName(id, found?.label)
  }

  const allProviders = useMemo(
    () => [...new Set([...profile.providers, ...workspace.providers.map(p => p.id)])],
    [profile.providers, workspace.providers],
  )

  const enabledProviders = useMemo(
    () =>
      new Set(
        workspace.accounts.filter(acc => acc.enabled !== false).map(workspaceAccountProvider),
      ),
    [workspace.accounts],
  )

  const included = (id: string) =>
    globalAccounts
      ? enabledProviders.has(id)
      : (profile.providerScope === 'all' || profile.providers.includes(id)) &&
        !profile.disabledProviders.includes(id)

  const accountProviders = useMemo(
    () => new Set(workspace.accounts.map(workspaceAccountProvider)),
    [workspace.accounts],
  )

  const displayedProviders = useMemo(
    () => allProviders.filter(id => accountProviders.has(id) || workspace.providers.some(p => p.id === id)),
    [allProviders, accountProviders, workspace.providers],
  )

  const participating = useMemo(() => allProviders.filter(included), [allProviders, profile, enabledProviders, globalAccounts])

  const sections = useMemo(
    () => partitionRoutingSections(displayedProviders, workspace.accounts, id => id, included),
    [displayedProviders, workspace.accounts, profile, enabledProviders, globalAccounts],
  )

  const matches = (id: string) => {
    if (!query) return true
    if (providerLabel(id).toLowerCase().includes(query) || id.toLowerCase().includes(query)) return true
    return workspace.accounts.some(
      acc => workspaceAccountProvider(acc) === id && workspaceAccountName(acc).toLowerCase().includes(query),
    )
  }

  const expandable = [
    ...sections.active,
    ...COLLAPSED_SECTIONS.flatMap(({ key }) => (sectionOpen[key] ? sections[key] : [])),
  ].filter(matches)

  const isOpen = (id: string) => Boolean(query) || Boolean(opened[id])
  const allOpen = expandable.length > 0 && expandable.every(isOpen)

  const ensureProviderInProfile = (next: RouteProfile, id: string) => {
    if (!next.providers.includes(id)) next.providers.push(id)
    const providerAccountIds = workspace.accounts
      .filter(acc => workspaceAccountProvider(acc) === id)
      .map(acc => acc.id)
    next.accountOrder[id] = [...new Set([...(next.accountOrder[id] || []), ...providerAccountIds])]
  }

  const orderingPeers = (id: string) =>
    (Object.values(sections).find(list => list.includes(id)) || []).filter(included)

  const moveProvider = (id: string, action: -1 | 1 | 'top') => {
    if (locked || query) return
    onMutate(next => {
      for (const p of participating) ensureProviderInProfile(next, p)
      if (action === 'top') {
        const peers = orderingPeers(id)
        const firstPeer = peers[0]
        if (firstPeer && firstPeer !== id) {
          const orderedPeers = [id, ...peers.filter(p => p !== id)]
          const peerSet = new Set(peers)
          let idx = 0
          next.providers = next.providers.map(p => (peerSet.has(p) ? orderedPeers[idx++] : p))
        }
        return
      }
      const peers = orderingPeers(id)
      const currentIdx = peers.indexOf(id)
      const target = peers[currentIdx + action]
      if (!target) return
      const copy = [...next.providers]
      const from = copy.indexOf(id)
      if (from < 0) return
      copy.splice(from, 1)
      copy.splice(copy.indexOf(target) + (action > 0 ? 1 : 0), 0, id)
      next.providers = copy
    })
  }

  const setOrderMode = (provider: string, mode: RouteAccountOrderMode) => {
    if (locked) return
    onMutate(next => {
      ensureProviderInProfile(next, provider)
      next.accountOrderMode = { ...(next.accountOrderMode || {}), [provider]: mode }
      if (mode === 'manual') {
        const liveOrder = workspace.sorting?.accountOrder?.[provider] || []
        const providerIds = workspace.accounts
          .filter(acc => workspaceAccountProvider(acc) === provider)
          .map(acc => acc.id)
        next.accountOrder[provider] = [
          ...new Set([...liveOrder, ...(next.accountOrder[provider] || []), ...providerIds]),
        ]
      }
    })
  }

  const moveAccount = (provider: string, accountId: string, action: -1 | 1 | 'top') => {
    if (locked || query) return
    onMutate(next => {
      ensureProviderInProfile(next, provider)
      const list = next.accountOrder[provider] || []
      const excludedSet = new Set(next.excludedAccounts)
      const targetAcc = workspace.accounts.find(acc => acc.id === accountId)
      const isJoined = (key: string) =>
        globalAccounts
          ? workspace.accounts.find(acc => acc.id === key)?.enabled !== false
          : !excludedSet.has(key)
      const targetJoined = targetAcc ? isJoined(targetAcc.id) : true
      const groupKeys = list.filter(key => isJoined(key) === targetJoined)
      const reordered = action === 'top' ? moveIdToTop(groupKeys, accountId) : reorderIds(groupKeys, accountId, action)
      const keySet = new Set(groupKeys)
      let i = 0
      next.accountOrder[provider] = list.map(key => (keySet.has(key) ? reordered[i++] : key))
    })
  }

  const toggleGroupSwitch = (id: string, nextOn: boolean) => {
    if (locked) return
    if (globalAccounts) {
      const ids = workspace.accounts
        .filter(acc => workspaceAccountProvider(acc) === id && (acc.enabled !== false) !== nextOn)
        .map(acc => acc.id)
      if (!ids.length) return
      if (!nextOn) {
        setConfirmAction({ kind: 'disable-group', provider: id, label: providerLabel(id), ids })
        return
      }
      void onToggleGlobalAccounts(ids, true)
      return
    }
    onMutate(next => {
      ensureProviderInProfile(next, id)
      next.disabledProviders = nextOn
        ? next.disabledProviders.filter(item => item !== id)
        : [...new Set([...next.disabledProviders, id])]
    })
  }

  const renderProviderCard = (id: string) => {
    const label = providerLabel(id)
    const providerRow = workspace.providers.find(p => p.id === id)
    const accounts = workspace.accounts.filter(acc => workspaceAccountProvider(acc) === id)
    const accountsById = new Map(accounts.map(acc => [acc.id, acc]))
    const excludedSet = new Set(profile.excludedAccounts)
    const isIncluded = included(id)
    const open = isOpen(id)
    const orderMode: RouteAccountOrderMode = independent
      ? (profile.accountOrderMode?.[id] ?? (profile.accountOrder?.[id] ? 'manual' : 'followGroup'))
      : 'followGroup'
    const followGroup = !independent || orderMode === 'followGroup'
    const baseOrder =
      followGroup && workspace.sorting?.accountOrder?.[id]?.length
        ? workspace.sorting.accountOrder[id]
        : profile.accountOrder[id] || []
    const order = [
      ...new Set([...baseOrder, ...(profile.accountOrder[id] || []), ...accounts.map(a => a.id)]),
    ].filter(key => accountsById.has(key))

    const isAccountJoined = (key: string) =>
      globalAccounts ? accountsById.get(key)?.enabled !== false : !excludedSet.has(key)

    const joinedIds = order.filter(isAccountJoined)
    const inactiveIds = order.filter(key => !isAccountJoined(key))
    const autoRules = followGroup ? activeGroupSortRules(id, workspace.sorting) : []
    const accountOrderLocked = locked || Boolean(query) || !isIncluded || (independent ? followGroup : autoRules.length > 0)

    const peers = orderingPeers(id)
    const peerIdx = peers.indexOf(id)
    const isFirst = peerIdx === 0
    const isLast = peerIdx === peers.length - 1
    const rankNum = participating.indexOf(id) + 1
    const labelMatches = Boolean(query) && (label.toLowerCase().includes(query) || id.toLowerCase().includes(query))

    const renderAccountBucket = (ids: string[], active: boolean) => {
      const matched = ids.filter(
        key => !query || labelMatches || workspaceAccountName(accountsById.get(key)!).toLowerCase().includes(query),
      )
      if (!matched.length) return null
      const pageKey = `${id}:${active ? 'on' : 'off'}`
      const limit = shownByKey[pageKey] || ACCOUNT_PAGE_SIZE
      const visibleIds = matched.slice(0, limit)
      const remaining = matched.length - visibleIds.length
      return (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          {!active ? (
            <div className='fc-routing-hint-inline' style={{ marginTop: 4 }}>
              {globalAccounts ? t('已禁用账号') : t('未参与本路由')}
            </div>
          ) : null}
          {visibleIds.map(key => {
            const acc = accountsById.get(key)!
            const idx = joinedIds.indexOf(key)
            const statusText = routingAccountStatusText(acc, workspace, now)
            return (
              <div key={key} className={`fc-routing-account-row ${active ? '' : 'is-off'}`}>
                <div className='fc-routing-account-main'>
                  <span className={`fc-routing-rank ${active ? '' : 'is-muted'}`}>
                    {active ? `#${idx + 1}` : '—'}
                  </span>
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div className='fc-routing-account-title'>{workspaceAccountName(acc)}</div>
                    {statusText ? (
                      <div className='fc-routing-account-meta'>{statusText}</div>
                    ) : null}
                  </div>
                </div>
                <div className='fc-routing-account-controls'>
                  {active && joinedIds.length > 1 ? (
                    <>
                      <button
                        type='button'
                        className='fc-routing-order-btn is-icon'
                        disabled={accountOrderLocked || idx <= 0}
                        aria-label={t('提高优先级')}
                        onClick={() => moveAccount(id, key, -1)}
                      >
                        <GlyphIcon name='arrow-up' size={14} />
                      </button>
                      <button
                        type='button'
                        className='fc-routing-order-btn is-icon'
                        disabled={accountOrderLocked || idx >= joinedIds.length - 1}
                        aria-label={t('降低优先级')}
                        onClick={() => moveAccount(id, key, 1)}
                      >
                        <GlyphIcon name='arrow-down' size={14} />
                      </button>
                    </>
                  ) : null}
                  <CommonSwitch
                    checked={active}
                    disabled={locked || busy || (!globalAccounts && !isIncluded)}
                    onChange={nextOn => {
                      if (globalAccounts) {
                        void onToggleGlobalAccounts([key], nextOn)
                        return
                      }
                      onMutate(next => {
                        next.excludedAccounts = nextOn
                          ? next.excludedAccounts.filter(item => item !== key)
                          : [...new Set([...next.excludedAccounts, key])]
                      })
                    }}
                  />
                </div>
              </div>
            )
          })}
          {remaining > 0 ? (
            <div style={{ display: 'flex', gap: 8 }}>
              <button
                type='button'
                className='fc-btn is-tonal is-sm'
                style={{ flex: 1 }}
                onClick={() => setShownByKey(prev => ({ ...prev, [pageKey]: (prev[pageKey] || ACCOUNT_PAGE_SIZE) + ACCOUNT_PAGE_SIZE }))}
              >
                {t('加载更多（已显示 {shown} / {total}）', { shown: visibleIds.length, total: matched.length })}
              </button>
              {remaining > ACCOUNT_PAGE_SIZE ? (
                <button
                  type='button'
                  className='fc-btn is-sm'
                  style={{ flex: 'none' }}
                  onClick={() => setShownByKey(prev => ({ ...prev, [pageKey]: matched.length }))}
                >
                  {t('显示全部')}
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      )
    }

    return (
      <div
        key={id}
        className='fc-group-card'
        style={{
          border: '1px solid var(--fc-divider)',
          opacity: isIncluded ? 1 : 0.78,
        }}
      >
        <div className='fc-group-main-row'>
          <button
            type='button'
            className='fc-group-toggle-btn'
            aria-expanded={open}
            onClick={() => setOpened(prev => ({ ...prev, [id]: !open }))}
          >
            <GlyphIcon name={open ? 'chevron-down' : 'chevron-right'} size={15} />
            <span className={`fc-routing-rank ${isIncluded && rankNum > 0 ? '' : 'is-muted'}`}>
              {isIncluded && rankNum > 0 ? String(rankNum).padStart(2, '0') : '—'}
            </span>
            <ProviderAvatar provider={id} label={providerRow?.label} size={24} />
            <div style={{ minWidth: 0, flex: 1 }}>
              <div className='fc-group-name'>{label}</div>
              <div className='fc-routing-account-meta'>
                {globalAccounts
                  ? t('{selected} / {total} 个账号启用', { selected: joinedIds.length, total: accounts.length })
                  : t('{selected} / {total} 个账号参与', { selected: joinedIds.length, total: accounts.length })}
                {providerRow?.available === false ? ` · ${t('模型绑定不可用')}` : ''}
              </div>
            </div>
          </button>
          <CommonSwitch
            checked={globalAccounts ? joinedIds.length > 0 : isIncluded}
            disabled={locked || busy || (globalAccounts && accounts.length === 0)}
            onChange={nextOn => toggleGroupSwitch(id, nextOn)}
          />
        </div>

        {isIncluded && (!locked || independent) ? (
          <div className='fc-routing-order-bar'>
            <div className='fc-routing-order-actions'>
              <button
                type='button'
                className='fc-routing-order-btn is-icon'
                disabled={locked || Boolean(query) || isFirst}
                aria-label={t('提高优先级')}
                onClick={() => moveProvider(id, -1)}
              >
                <GlyphIcon name='arrow-up' size={14} />
              </button>
              <button
                type='button'
                className='fc-routing-order-btn is-icon'
                disabled={locked || Boolean(query) || isLast}
                aria-label={t('降低优先级')}
                onClick={() => moveProvider(id, 1)}
              >
                <GlyphIcon name='arrow-down' size={14} />
              </button>
              {!isFirst ? (
                <button
                  type='button'
                  className='fc-routing-order-btn'
                  disabled={locked || Boolean(query)}
                  onClick={() => moveProvider(id, 'top')}
                >
                  {t('置顶')}
                </button>
              ) : null}
            </div>
            {independent ? (
              <div className='fc-routing-mode-pill'>
                <button
                  type='button'
                  className={`fc-routing-mode-btn ${followGroup ? 'is-active' : ''}`}
                  disabled={locked}
                  onClick={() => setOrderMode(id, 'followGroup')}
                >
                  {t('跟随提供商组')}
                </button>
                <button
                  type='button'
                  className={`fc-routing-mode-btn ${!followGroup ? 'is-active' : ''}`}
                  disabled={locked}
                  onClick={() => setOrderMode(id, 'manual')}
                >
                  {t('本路由手动')}
                </button>
              </div>
            ) : null}
          </div>
        ) : null}

        {open ? (
          <div className='fc-routing-accounts-wrap'>
            {independent && followGroup && isIncluded ? (
              <div className='fc-routing-section-note'>
                {t('当前跟随提供商组顺序，切为「本路由手动」后可单独调整')}
              </div>
            ) : !independent && autoRules.length > 0 && isIncluded ? (
              <div className='fc-routing-section-note'>
                {t('自动消耗规则已启用：{rules}', { rules: sortRulesLabel(id, workspace) })}
              </div>
            ) : null}
            {accounts.length === 0 ? (
              <div className='fc-routing-section-note'>{t('该提供商没有账号，请先到账号页添加。')}</div>
            ) : (
              <>
                {renderAccountBucket(joinedIds, true)}
                {renderAccountBucket(inactiveIds, false)}
              </>
            )}
          </div>
        ) : null}
      </div>
    )
  }

  const enabledAccountCount = workspace.accounts.filter(acc => acc.enabled !== false).length
  const activeProviders = sections.active.filter(matches)

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <SectionHeader
        title={t('提供商与账号')}
        trailing={
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <TonalChip tone='primary'>
              {globalAccounts
                ? t('{n} 个账号启用', { n: enabledAccountCount })
                : t('{n} 项参与', { n: participating.length })}
            </TonalChip>
            {expandable.length > 0 && !query ? (
              <button
                type='button'
                className='fc-routing-order-btn'
                onClick={() =>
                  setOpened(prev => ({
                    ...prev,
                    ...Object.fromEntries(expandable.map(id => [id, !allOpen])),
                  }))
                }
              >
                {allOpen ? t('折叠全部') : t('展开全部')}
              </button>
            ) : null}
            {!globalAccounts && participating.length > 0 && !locked ? (
              <button
                type='button'
                className='fc-routing-order-btn'
                onClick={() => setConfirmAction({ kind: 'remove-all' })}
              >
                {t('全部移出')}
              </button>
            ) : null}
          </div>
        }
      />

      <SearchField
        value={search}
        onChange={setSearch}
        placeholder={t('搜索提供商或账号')}
      />
      {query ? (
        <div className='fc-routing-hint-inline'>{t('清空搜索后可调整顺序')}</div>
      ) : null}

      {activeProviders.map(renderProviderCard)}

      {!globalAccounts && !participating.length && displayedProviders.length > 0 ? (
        <EmptyBlock
          icon='route'
          title={t('此入口没有参与路由的提供商')}
          description={t('保存后请求将明确失败，不会回退全局。')}
        />
      ) : null}

      {COLLAPSED_SECTIONS.map(({ key, label }) => {
        const ids = sections[key].filter(matches)
        if (!ids.length) return null
        const expanded = Boolean(sectionOpen[key]) || Boolean(query)
        return (
          <div key={key} style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <button
              type='button'
              className='fc-routing-subhead'
              aria-expanded={expanded}
              onClick={() => setSectionOpen(prev => ({ ...prev, [key]: !prev[key] }))}
            >
              <span>{`${t(label)} · ${ids.length}`}</span>
              <GlyphIcon name={expanded ? 'chevron-down' : 'chevron-right'} size={15} />
            </button>
            {expanded ? ids.map(renderProviderCard) : null}
          </div>
        )
      })}

      {query && displayedProviders.length > 0 && !displayedProviders.some(matches) ? (
        <EmptyBlock icon='accounts' title={t('没有匹配的提供商或账号')} />
      ) : null}

      {!displayedProviders.length ? (
        <EmptyBlock icon='accounts' title={t('还没有添加任何账号')} />
      ) : null}

      <RoutingConfirmSheet
        open={confirmAction !== null}
        title={
          confirmAction?.kind === 'remove-all'
            ? t('全部移出本路由')
            : t('批量禁用账号')
        }
        description={
          confirmAction?.kind === 'remove-all'
            ? t('只移出本路由，账号状态和其他路由不变；保存后此入口将没有可用路由。')
            : confirmAction?.kind === 'disable-group'
              ? t('将禁用「{name}」当前启用的 {n} 个账号，所有路由都不能再选用它们。此操作立即保存，不会删除账号。', {
                  name: confirmAction.label,
                  n: confirmAction.ids.length,
                })
              : ''
        }
        confirmLabel={confirmAction?.kind === 'remove-all' ? t('全部移出') : t('禁用账号')}
        destructive
        busy={busy}
        onClose={() => setConfirmAction(null)}
        onConfirm={() => {
          if (!confirmAction) return
          const current = confirmAction
          setConfirmAction(null)
          if (current.kind === 'remove-all') {
            onMutate(next => {
              next.providerScope = 'selected'
              next.providers = allProviders
              next.disabledProviders = [...allProviders]
            })
          } else {
            void onToggleGlobalAccounts(current.ids, false)
          }
        }}
      />
    </div>
  )
}
