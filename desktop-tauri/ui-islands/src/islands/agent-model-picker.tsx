import * as React from 'react'
import {
  Button,
  Checkbox,
  Empty,
  SearchInput,
  SegmentedControl,
  Toggle,
  cn,
} from '@ui'
import { t } from '../i18n'
import { AgentIcon } from './agent-actions'
import type { CatalogModel } from './agent-catalog'

export type CatalogTab = 'group' | 'model'
export type CapabilityFilterKey = 'tools' | 'reasoning' | 'images'
export type CapabilityFilters = Record<CapabilityFilterKey, boolean>

export const EMPTY_CAPABILITY_FILTERS: CapabilityFilters = {
  tools: false,
  reasoning: false,
  images: false,
}

export type ProviderModelGroup = {
  id: string
  label: string
  items: CatalogModel[]
}

const OTHER_PROVIDER_GROUP_ID = '__other__'

export function catalogSearchTokens(keyword: string): string[] {
  return keyword.trim().toLowerCase().split(/\s+/).filter(Boolean)
}

export function matchesCatalogTokens(haystack: string, tokens: string[]): boolean {
  if (!tokens.length) return true
  const text = haystack.toLowerCase()
  return tokens.every(token => text.includes(token))
}

export function catalogProviderHaystack(item: CatalogModel): string {
  return (item.providers || []).map(p => `${p.label} ${p.id}`).join(' ')
}

export function hasAnyCapabilityFilter(filters: CapabilityFilters): boolean {
  return filters.tools || filters.reasoning || filters.images
}

export function matchesCapabilityFilters(item: CatalogModel, filters: CapabilityFilters): boolean {
  if (filters.tools && item.supportsTools !== true) return false
  if (filters.reasoning && item.supportsReasoning !== true) return false
  if (filters.images && item.supportsImages !== true) return false
  return true
}

export function filterCatalogItems(
  catalog: CatalogModel[],
  tab: CatalogTab,
  keyword: string,
  filters: CapabilityFilters = EMPTY_CAPABILITY_FILTERS,
): CatalogModel[] {
  const tokens = catalogSearchTokens(keyword)
  return catalog.filter(item => {
    const isGroup = Boolean(item.routingGroup)
    if (tab === 'group' ? !isGroup : isGroup) return false
    if (tab === 'model' && !matchesCapabilityFilters(item, filters)) return false
    if (!tokens.length) return true
    const haystack = isGroup
      ? `${item.name} ${item.id} ${item.groupSummary || ''}`
      : `${item.name} ${item.id} ${catalogProviderHaystack(item)}`
    return matchesCatalogTokens(haystack, tokens)
  })
}

export function groupCatalogByProvider(
  items: CatalogModel[],
  keyword: string,
): ProviderModelGroup[] {
  const tokens = catalogSearchTokens(keyword)
  const map = new Map<string, ProviderModelGroup>()
  const fallback: CatalogModel[] = []

  for (const item of items) {
    const providers = item.providers || []
    if (!providers.length) {
      fallback.push(item)
      continue
    }
    const matchedProviders = tokens.length
      ? providers.filter(provider =>
        matchesCatalogTokens(`${item.name} ${item.id} ${provider.label} ${provider.id}`, tokens))
      : providers
    const targets = matchedProviders.length ? matchedProviders : providers
    for (const provider of targets) {
      const key = provider.id.toLowerCase()
      const existing = map.get(key)
      if (existing) {
        existing.items.push(item)
      } else {
        map.set(key, {
          id: provider.id,
          label: provider.label || provider.id,
          items: [item],
        })
      }
    }
  }

  const groups = [...map.values()].sort((a, b) =>
    a.label.localeCompare(b.label, 'zh-Hans-CN') || a.id.localeCompare(b.id),
  )
  if (fallback.length) {
    groups.push({
      id: OTHER_PROVIDER_GROUP_ID,
      label: t('其他来源'),
      items: fallback,
    })
  }
  return groups
}

export function CatalogEntryText({ id, name, idClass }: { id: string; name?: string; idClass?: string }) {
  return (
    <span className='grid min-w-0 flex-1 grid-cols-[minmax(0,max-content)_minmax(0,1fr)] items-center gap-2 text-left'>
      <code className={cn('truncate text-[12.5px] font-medium text-foreground', idClass)}>{id}</code>
      {name && name !== id ? <span className='min-w-0 truncate text-[11.5px] text-muted-foreground'>{name}</span> : null}
    </span>
  )
}

export function CatalogGroupText({ item }: { item: CatalogModel }) {
  return (
    <div className='flex min-w-0 flex-1 items-center gap-2 text-left'>
      <div className='min-w-0 flex-1'>
        <div className='flex min-w-0 items-center gap-1.5'>
          <code className='truncate text-[12.5px] font-medium text-foreground'>{item.id}</code>
          {item.memberCount != null ? (
            <span className='shrink-0 text-[11px] text-muted-foreground'>· {t('{n} 个模型', { n: item.memberCount })}</span>
          ) : null}
        </div>
        {item.groupSummary ? <div className='truncate text-[11px] text-muted-foreground'>{item.groupSummary}</div> : null}
      </div>
      {item.name !== item.id ? (
        <span className='max-w-[34%] shrink-0 truncate text-[11px] text-muted-foreground'>{item.name}</span>
      ) : null}
    </div>
  )
}

export function GatewayCatalogPicker({
  catalog,
  tab,
  onTabChange,
  search,
  onSearchChange,
  selectedIds,
  remaining,
  disabled,
  onToggleItem,
  onBatchAdd,
  onBatchRemove,
}: {
  catalog: CatalogModel[]
  tab: CatalogTab
  onTabChange: (next: CatalogTab) => void
  search: string
  onSearchChange: (next: string) => void
  selectedIds: Set<string>
  remaining: number
  disabled: boolean
  onToggleItem: (item: CatalogModel, checked: boolean) => void
  onBatchAdd: (items: CatalogModel[]) => void
  onBatchRemove: (ids: string[]) => void
}) {
  const [capFilters, setCapFilters] = React.useState<CapabilityFilters>(EMPTY_CAPABILITY_FILTERS)
  const [expandedMap, setExpandedMap] = React.useState<Record<string, boolean>>({})
  const [filterExpandedMap, setFilterExpandedMap] = React.useState<Record<string, boolean>>({})

  const groupCount = React.useMemo(() => catalog.filter(item => item.routingGroup).length, [catalog])
  const modelCount = catalog.length - groupCount
  const hasProviderMeta = React.useMemo(
    () => catalog.some(item => !item.routingGroup && (item.providers?.length ?? 0) > 0),
    [catalog],
  )
  const isFiltering = Boolean(search.trim()) || (tab === 'model' && hasAnyCapabilityFilter(capFilters))
  const matches = React.useMemo(
    () => filterCatalogItems(catalog, tab, search, tab === 'model' ? capFilters : EMPTY_CAPABILITY_FILTERS),
    [catalog, tab, search, capFilters],
  )
  const providerGroups = React.useMemo(
    () => (tab === 'model' && hasProviderMeta ? groupCatalogByProvider(matches, search) : []),
    [tab, hasProviderMeta, matches, search],
  )

  React.useEffect(() => {
    setFilterExpandedMap({})
  }, [search, capFilters.tools, capFilters.reasoning, capFilters.images])

  const allMatchesSelected = matches.length > 0 && matches.every(item => selectedIds.has(item.id))
  const someMatchesSelected = matches.some(item => selectedIds.has(item.id))

  const toggleCap = (key: CapabilityFilterKey) => {
    setCapFilters(prev => ({ ...prev, [key]: !prev[key] }))
  }

  const resetFilters = () => {
    onSearchChange('')
    setCapFilters(EMPTY_CAPABILITY_FILTERS)
  }

  const isGroupExpanded = (groupId: string): boolean => {
    if (isFiltering) return filterExpandedMap[groupId] ?? true
    return expandedMap[groupId] ?? providerGroups.length <= 2
  }

  const toggleGroupExpanded = (groupId: string) => {
    const next = !isGroupExpanded(groupId)
    if (isFiltering) {
      setFilterExpandedMap(prev => ({ ...prev, [groupId]: next }))
    } else {
      setExpandedMap(prev => ({ ...prev, [groupId]: next }))
    }
  }

  const allGroupsExpanded = providerGroups.length > 0 && providerGroups.every(group => isGroupExpanded(group.id))

  const toggleAllGroupsExpanded = () => {
    const nextValue = !allGroupsExpanded
    const patch: Record<string, boolean> = {}
    for (const group of providerGroups) patch[group.id] = nextValue
    if (isFiltering) {
      setFilterExpandedMap(prev => ({ ...prev, ...patch }))
    } else {
      setExpandedMap(prev => ({ ...prev, ...patch }))
    }
  }

  const handleToggleAllVisible = () => {
    if (allMatchesSelected || (remaining <= 0 && someMatchesSelected)) {
      onBatchRemove(matches.map(item => item.id))
      return
    }
    onBatchAdd(matches)
  }

  return (
    <>
      <div className='agent-split-col-head'>
        <SegmentedControl<CatalogTab>
          value={tab}
          aria-label={t('选择类型')}
          options={[
            { value: 'group', label: t('路由组'), count: groupCount },
            { value: 'model', label: t('模型'), count: modelCount },
          ]}
          onValueChange={next => {
            onTabChange(next)
            onSearchChange('')
          }}
        />
        <Button
          type='button'
          variant='link'
          size='xs'
          className='ml-auto'
          disabled={disabled || !matches.length || (!allMatchesSelected && !someMatchesSelected && remaining <= 0)}
          onClick={handleToggleAllVisible}
        >
          {allMatchesSelected ? t('取消全选') : t('全选当前')}
        </Button>
      </div>

      <div className='agent-split-search'>
        <SearchInput
          value={search}
          disabled={disabled}
          placeholder={tab === 'group' ? t('搜索路由组名称或 ID…') : t('搜索模型名称、ID 或供应商…')}
          clearLabel={t('清空')}
          onValueChange={onSearchChange}
        />
        {tab === 'model' ? (
          <div className='agent-filter-bar'>
            <div className='flex flex-wrap items-center gap-1'>
              <Toggle
                size='xs'
                variant='outline'
                disabled={disabled}
                pressed={capFilters.tools}
                onPressedChange={() => toggleCap('tools')}
              >
                {t('工具')}
              </Toggle>
              <Toggle
                size='xs'
                variant='outline'
                disabled={disabled}
                pressed={capFilters.reasoning}
                onPressedChange={() => toggleCap('reasoning')}
              >
                {t('思考')}
              </Toggle>
              <Toggle
                size='xs'
                variant='outline'
                disabled={disabled}
                pressed={capFilters.images}
                onPressedChange={() => toggleCap('images')}
              >
                {t('图片')}
              </Toggle>
            </div>
            {hasProviderMeta && providerGroups.length > 1 ? (
              <Button
                type='button'
                variant='ghost'
                size='xs'
                className='ml-auto h-6 px-2 text-[11px] text-subtle'
                onClick={toggleAllGroupsExpanded}
              >
                {allGroupsExpanded ? t('全部折叠') : t('全部展开')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className='agent-split-list'>
        {tab === 'group' ? (
          matches.length > 0 ? (
            matches.map(item => {
              const checked = selectedIds.has(item.id)
              return (
                <label key={item.id} className='agent-picker-row' data-checked={checked ? '' : undefined} title={item.label}>
                  <Checkbox
                    checked={checked}
                    disabled={disabled || (!checked && remaining <= 0)}
                    onCheckedChange={v => onToggleItem(item, Boolean(v))}
                  />
                  <CatalogGroupText item={item} />
                </label>
              )
            })
          ) : (
            <Empty className='py-10'>{search ? t('没有匹配的路由组') : t('暂无可用路由组')}</Empty>
          )
        ) : matches.length === 0 ? (
          <Empty className='py-10'>
            <span>{t('没有匹配的模型')}</span>
            {isFiltering ? (
              <Button type='button' variant='outline' size='xs' onClick={resetFilters}>
                {t('重置筛选')}
              </Button>
            ) : null}
          </Empty>
        ) : hasProviderMeta ? (
          providerGroups.map(group => {
            const selectedCount = group.items.filter(item => selectedIds.has(item.id)).length
            const allInGroup = group.items.length > 0 && selectedCount === group.items.length
            const someInGroup = selectedCount > 0 && selectedCount < group.items.length
            const expanded = isGroupExpanded(group.id)
            return (
              <div key={group.id} className='agent-provider-group' data-expanded={expanded ? '' : undefined}>
                <div className='agent-provider-group-head' data-checked={allInGroup ? '' : undefined}>
                  <Checkbox
                    aria-label={t('选择供应商 {name} 全部模型', { name: group.label })}
                    checked={allInGroup}
                    indeterminate={someInGroup}
                    disabled={disabled || (!allInGroup && !someInGroup && remaining <= 0)}
                    onCheckedChange={() => {
                      if (allInGroup || (remaining <= 0 && someInGroup)) {
                        onBatchRemove(group.items.map(item => item.id))
                      } else {
                        onBatchAdd(group.items)
                      }
                    }}
                  />
                  <button
                    type='button'
                    className='agent-provider-group-toggle'
                    aria-expanded={expanded}
                    onClick={() => toggleGroupExpanded(group.id)}
                  >
                    <span className='truncate text-[12.5px] font-semibold text-foreground'>{group.label}</span>
                    <span className='ml-auto shrink-0 text-[11px] text-muted-foreground'>
                      {selectedCount > 0
                        ? t('已选 {selected}/{total}', { selected: selectedCount, total: group.items.length })
                        : group.items.length}
                    </span>
                    <span className={cn('agent-chevron shrink-0 text-subtle', expanded && 'is-open')}>
                      <AgentIcon name='chevron' size={13} />
                    </span>
                  </button>
                </div>

                {expanded ? (
                  <div className='agent-provider-group-body'>
                    {group.items.map(item => {
                      const checked = selectedIds.has(item.id)
                      return (
                        <label
                          key={`${group.id}:${item.id}`}
                          className='agent-picker-row is-grouped'
                          data-checked={checked ? '' : undefined}
                          title={item.label}
                        >
                          <Checkbox
                            checked={checked}
                            disabled={disabled || (!checked && remaining <= 0)}
                            onCheckedChange={v => onToggleItem(item, Boolean(v))}
                          />
                          <CatalogEntryText id={item.id} name={item.name} />
                        </label>
                      )
                    })}
                  </div>
                ) : null}
              </div>
            )
          })
        ) : (
          matches.map(item => {
            const checked = selectedIds.has(item.id)
            return (
              <label key={item.id} className='agent-picker-row' data-checked={checked ? '' : undefined} title={item.label}>
                <Checkbox
                  checked={checked}
                  disabled={disabled || (!checked && remaining <= 0)}
                  onCheckedChange={v => onToggleItem(item, Boolean(v))}
                />
                <CatalogEntryText id={item.id} name={item.name} />
              </label>
            )
          })
        )}
      </div>
    </>
  )
}
