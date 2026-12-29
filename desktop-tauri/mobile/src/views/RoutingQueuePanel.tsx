import { useEffect, useMemo, useState } from 'react'
import type { RouteQueueEntry, RouteQueuePayload } from '../core/api'
import { formatRelativeTime, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import { DashboardCard, EmptyBlock, TonalChip } from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'

const GROUP_PAGE_SIZE = 30

type OrderedGroupItem = {
  entry: RouteQueueEntry
  rank: number
  isPicked: boolean
}

type OrderedProviderGroup = {
  key: string
  provider: string
  providerLabel?: string
  groupOrder: number
  bestRank: number
  items: OrderedGroupItem[]
}

type BlockedProviderGroup = {
  key: string
  provider: string
  providerLabel?: string
  items: RouteQueueEntry[]
}

function entryMatches(entry: RouteQueueEntry, query: string): boolean {
  if (!query) return true
  const pLabel = providerDisplayName(entry.provider, entry.providerLabel)
  return (
    (entry.name || '').toLowerCase().includes(query) ||
    entry.id.toLowerCase().includes(query) ||
    entry.provider.toLowerCase().includes(query) ||
    pLabel.toLowerCase().includes(query) ||
    (entry.reason || '').toLowerCase().includes(query)
  )
}

export function buildOrderedQueueProviders(queue: RouteQueuePayload | null): string[] {
  const seen = new Set<string>()
  const result: string[] = []
  for (const entry of queue?.ordered || []) {
    const k = `ordered:${(entry.provider || 'other').toLowerCase()}`
    if (!seen.has(k)) {
      seen.add(k)
      result.push(k)
    }
  }
  for (const entry of queue?.blocked || []) {
    const k = `blocked:${(entry.provider || 'other').toLowerCase()}`
    if (!seen.has(k)) {
      seen.add(k)
      result.push(k)
    }
  }
  return result
}

export function RoutingQueuePanel({
  queue,
  loading,
  search,
  collapsed,
  onToggleGroup,
}: {
  queue: RouteQueuePayload | null
  loading: boolean
  search: string
  collapsed: ReadonlySet<string>
  onToggleGroup: (groupKey: string) => void
}) {
  const [shownByGroup, setShownByGroup] = useState<Record<string, number>>({})
  const query = search.trim().toLowerCase()

  useEffect(() => {
    setShownByGroup({})
  }, [query, queue?.model])

  const orderedGroups = useMemo<OrderedProviderGroup[]>(() => {
    const list = queue?.ordered || []
    const byProvider = new Map<string, OrderedProviderGroup>()
    const groups: OrderedProviderGroup[] = []
    list.forEach((entry, idx) => {
      const provider = (entry.provider || 'other').trim() || 'other'
      const key = `ordered:${provider.toLowerCase()}`
      const rank = idx + 1
      const isPicked = queue?.pickedId ? queue.pickedId === entry.id && idx === 0 : idx === 0
      let group = byProvider.get(key)
      if (!group) {
        group = {
          key,
          provider,
          providerLabel: entry.providerLabel,
          groupOrder: groups.length + 1,
          bestRank: rank,
          items: [],
        }
        byProvider.set(key, group)
        groups.push(group)
      }
      group.items.push({ entry, rank, isPicked })
    })
    if (!query) return groups
    return groups
      .map(group => {
        const displayName = providerDisplayName(group.provider, group.providerLabel).toLowerCase()
        if (displayName.includes(query) || group.provider.toLowerCase().includes(query)) return group
        const matched = group.items.filter(item => entryMatches(item.entry, query))
        return matched.length ? { ...group, items: matched } : null
      })
      .filter((g): g is OrderedProviderGroup => Boolean(g))
  }, [queue, query])

  const blockedGroups = useMemo<BlockedProviderGroup[]>(() => {
    const list = queue?.blocked || []
    const byProvider = new Map<string, BlockedProviderGroup>()
    const groups: BlockedProviderGroup[] = []
    for (const entry of list) {
      const provider = (entry.provider || 'other').trim() || 'other'
      const key = `blocked:${provider.toLowerCase()}`
      let group = byProvider.get(key)
      if (!group) {
        group = { key, provider, providerLabel: entry.providerLabel, items: [] }
        byProvider.set(key, group)
        groups.push(group)
      }
      group.items.push(entry)
    }
    if (!query) return groups
    return groups
      .map(group => {
        const displayName = providerDisplayName(group.provider, group.providerLabel).toLowerCase()
        if (displayName.includes(query) || group.provider.toLowerCase().includes(query)) return group
        const matched = group.items.filter(item => entryMatches(item, query))
        return matched.length ? { ...group, items: matched } : null
      })
      .filter((g): g is BlockedProviderGroup => Boolean(g))
  }, [queue, query])

  const isExpanded = (key: string) => Boolean(query) || !collapsed.has(key)

  const expandMore = (key: string, total: number, showAll = false) => {
    setShownByGroup(prev => ({
      ...prev,
      [key]: showAll ? total : (prev[key] || GROUP_PAGE_SIZE) + GROUP_PAGE_SIZE,
    }))
  }

  if (loading && !queue) {
    return <EmptyBlock icon='route' title={t('正在加载候选队列…')} />
  }

  const totalOrdered = queue?.ordered?.length || 0
  const totalBlocked = queue?.blocked?.length || 0

  return (
    <>
      <DashboardCard
        icon='accounts'
        title={t('可用候选顺序')}
        subtitle={
          queue?.model
            ? t('按模型 {model} 预演', { model: queue.model })
            : t('当前下一次请求将按此顺序选号')
        }
        trailing={
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            {orderedGroups.length > 0 ? (
              <TonalChip>{t('{n} 家', { n: orderedGroups.length })}</TonalChip>
            ) : null}
            <TonalChip tone='primary'>{totalOrdered}</TonalChip>
          </div>
        }
      >
        {totalOrdered === 0 ? (
          <div
            className='fc-inner-block'
            style={{ fontSize: 13, color: 'var(--fc-text-secondary)', textAlign: 'center' }}
          >
            {t('当前暂无可用的就绪候选账号')}
          </div>
        ) : orderedGroups.length === 0 ? (
          <div
            className='fc-inner-block'
            style={{ fontSize: 13, color: 'var(--fc-text-secondary)', textAlign: 'center' }}
          >
            {t('没有匹配的提供商或账号')}
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            {orderedGroups.map(group => {
              const open = isExpanded(group.key)
              const displayName = providerDisplayName(group.provider, group.providerLabel)
              const limit = shownByGroup[group.key] || GROUP_PAGE_SIZE
              const visibleItems = open ? group.items.slice(0, limit) : []
              const remaining = group.items.length - visibleItems.length
              const isFirstGroup = group.bestRank === 1
              return (
                <div key={group.key} className='fc-group-card' style={{ border: '1px solid var(--fc-divider)' }}>
                  <div className='fc-group-main-row'>
                    <button
                      type='button'
                      className='fc-group-toggle-btn'
                      aria-expanded={open}
                      onClick={() => onToggleGroup(group.key)}
                    >
                      <GlyphIcon name={open ? 'chevron-down' : 'chevron-right'} size={15} />
                      <span className={`fc-routing-rank ${isFirstGroup ? '' : 'is-muted'}`}>
                        {isFirstGroup ? t('首选') : `#${group.groupOrder}`}
                      </span>
                      <ProviderAvatar provider={group.provider} label={group.providerLabel} size={24} />
                      <span className='fc-group-name'>{displayName}</span>
                      <span className='fc-group-count'>{t('{n} 个', { n: group.items.length })}</span>
                    </button>
                    {group.bestRank !== group.groupOrder ? (
                      <TonalChip>{`#${group.bestRank}`}</TonalChip>
                    ) : null}
                  </div>
                  {open ? (
                    <div className='fc-routing-accounts-wrap'>
                      {visibleItems.map(({ entry, rank, isPicked }) => (
                        <div key={`${entry.id}-${rank}`} className='fc-routing-account-row'>
                          <div className='fc-routing-account-main'>
                            <span className={`fc-routing-rank ${isPicked ? '' : 'is-muted'}`}>
                              {isPicked ? t('首选') : `#${rank}`}
                            </span>
                            <div style={{ minWidth: 0, flex: 1 }}>
                              <div className='fc-routing-account-title'>{entry.name || entry.id}</div>
                              {entry.reason ? (
                                <div className='fc-routing-account-meta'>{entry.reason}</div>
                              ) : null}
                            </div>
                          </div>
                        </div>
                      ))}
                      {remaining > 0 ? (
                        <div style={{ display: 'flex', gap: 8 }}>
                          <button
                            type='button'
                            className='fc-btn is-tonal is-sm'
                            style={{ flex: 1 }}
                            onClick={() => expandMore(group.key, group.items.length)}
                          >
                            {t('加载更多（已显示 {shown} / {total}）', {
                              shown: visibleItems.length,
                              total: group.items.length,
                            })}
                          </button>
                          {remaining > GROUP_PAGE_SIZE ? (
                            <button
                              type='button'
                              className='fc-btn is-sm'
                              style={{ flex: 'none' }}
                              onClick={() => expandMore(group.key, group.items.length, true)}
                            >
                              {t('显示全部')}
                            </button>
                          ) : null}
                        </div>
                      ) : null}
                    </div>
                  ) : null}
                </div>
              )
            })}
          </div>
        )}
      </DashboardCard>

      {totalBlocked > 0 && blockedGroups.length > 0 ? (
        <DashboardCard
          icon='alert'
          title={t('已跳过 / 暂不可用')}
          trailing={<TonalChip tone='warning'>{totalBlocked}</TonalChip>}
        >
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            {blockedGroups.map(group => {
              const open = isExpanded(group.key)
              const displayName = providerDisplayName(group.provider, group.providerLabel)
              const limit = shownByGroup[group.key] || GROUP_PAGE_SIZE
              const visibleItems = open ? group.items.slice(0, limit) : []
              const remaining = group.items.length - visibleItems.length
              return (
                <div key={group.key} className='fc-group-card' style={{ border: '1px solid var(--fc-divider)' }}>
                  <div className='fc-group-main-row'>
                    <button
                      type='button'
                      className='fc-group-toggle-btn'
                      aria-expanded={open}
                      onClick={() => onToggleGroup(group.key)}
                    >
                      <GlyphIcon name={open ? 'chevron-down' : 'chevron-right'} size={15} />
                      <ProviderAvatar provider={group.provider} label={group.providerLabel} size={24} />
                      <span className='fc-group-name'>{displayName}</span>
                    </button>
                    <TonalChip tone='warning'>{t('{n} 个', { n: group.items.length })}</TonalChip>
                  </div>
                  {open ? (
                    <div className='fc-routing-accounts-wrap'>
                      {visibleItems.map((entry, idx) => (
                        <div key={`${entry.id}-${idx}`} className='fc-routing-account-row is-off'>
                          <div style={{ minWidth: 0, flex: 1 }}>
                            <div className='fc-routing-account-title'>{entry.name || entry.id}</div>
                            <div className='fc-routing-account-meta' style={{ color: 'var(--fc-warning)' }}>
                              {entry.reason || t('冷却中')}
                              {entry.resetAt ? ` · ${formatRelativeTime(entry.resetAt)}` : ''}
                            </div>
                          </div>
                        </div>
                      ))}
                      {remaining > 0 ? (
                        <button
                          type='button'
                          className='fc-btn is-tonal is-sm'
                          style={{ width: '100%' }}
                          onClick={() => expandMore(group.key, group.items.length)}
                        >
                          {t('加载更多（已显示 {shown} / {total}）', {
                            shown: visibleItems.length,
                            total: group.items.length,
                          })}
                        </button>
                      ) : null}
                    </div>
                  ) : null}
                </div>
              )
            })}
          </div>
        </DashboardCard>
      ) : null}
    </>
  )
}
