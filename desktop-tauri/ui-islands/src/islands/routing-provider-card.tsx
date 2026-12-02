import * as React from 'react'
import { Button, Collapsible, CollapsibleContent, CollapsibleTrigger, Switch, cn } from '@ui'
import { t } from '../i18n'
import { displayNameOf, providerOf } from './accounts-domain'
import { activeGroupSortRules, manualOrderBlockedMessage } from './accounts-group-settings'
import { RoutingConsumptionOrder } from './routing-account-order'
import type { RoutingCanvasActivity } from './routing-canvas-activity'
import { accountFlowState } from './routing-flow-model'
import { RoutingAccountRow, RoutingActions, RoutingProviderMark, routingOrderKey } from './routing-canvas-controls'
import { formatDuration, RouteIcon } from './routing-ui'
import type { useRoutingDrag } from './routing-drag'
import type { RouteAccountOrderMode, RouteProfile, RoutingWorkspace } from './routing-types'

const ACCOUNT_PAGE_SIZE = 50

export function RoutingProviderCard({ id, profile, workspace, scope, now, index, first, last, included, open, locked, busy, query, drag, activity,
  onOpen, onJoin, onMove, onMoveAccount, onToggleAccount, onOrderMode, onAccount, onSort, onEnableGroup }: {
  id: string; profile: RouteProfile; workspace: RoutingWorkspace; scope: string; now: number; activity: RoutingCanvasActivity
  index: number; first: boolean; last: boolean; included: boolean; open: boolean; locked: boolean; busy: boolean; query: string
  drag: ReturnType<typeof useRoutingDrag>; onOpen(open: boolean): void; onJoin(on: boolean): void; onMove(direction: number): void
  onMoveAccount(id: string, direction: number): void; onToggleAccount(id: string): void; onOrderMode?(mode: RouteAccountOrderMode): void
  onAccount(id: string): void; onSort(): void; onEnableGroup?(enabled: boolean): void
}) {
  const [shown, setShown] = React.useState<{ active: number; inactive: number }>({
    active: ACCOUNT_PAGE_SIZE,
    inactive: ACCOUNT_PAGE_SIZE,
  })
  React.useEffect(() => {
    if (!open) setShown({ active: ACCOUNT_PAGE_SIZE, inactive: ACCOUNT_PAGE_SIZE })
  }, [open])
  React.useEffect(() => {
    setShown({ active: ACCOUNT_PAGE_SIZE, inactive: ACCOUNT_PAGE_SIZE })
  }, [query])

  const label = workspace.providers.find(provider => provider.id === id)?.label || id
  const accounts = React.useMemo(
    () => workspace.accounts.filter(account => providerOf(account) === id),
    [workspace.accounts, id],
  )
  const accountsById = React.useMemo(
    () => new Map(accounts.map(account => [account.id, account])),
    [accounts],
  )
  const excludedSet = React.useMemo(() => new Set(profile.excludedAccounts), [profile.excludedAccounts])
  const independent = Boolean(scope) && workspace.customized
  const orderMode: RouteAccountOrderMode = independent
    ? (profile.accountOrderMode?.[id] ?? (profile.accountOrder?.[id] ? 'manual' : 'followGroup'))
    : 'followGroup'
  const followGroup = !independent || orderMode === 'followGroup'
  const baseOrder = followGroup && workspace.sorting?.accountOrder?.[id]?.length
    ? workspace.sorting.accountOrder[id]
    : (profile.accountOrder[id] || [])
  const order = React.useMemo(
    () => [...new Set([...baseOrder, ...(profile.accountOrder[id] || []), ...accounts.map(account => account.id)])].filter(key => accountsById.has(key)),
    [baseOrder, profile.accountOrder, id, accounts, accountsById],
  )
  const globalAccounts = !scope
  const joined = (key: string) => globalAccounts ? accountsById.get(key)?.enabled !== false : !excludedSet.has(key)
  const participants = React.useMemo(() => order.filter(joined), [order, globalAccounts, accountsById, excludedSet])
  const participantRank = React.useMemo(() => new Map(participants.map((key, idx) => [key, idx])), [participants])
  const rules = followGroup ? activeGroupSortRules(id, workspace.sorting?.rules?.[id] || [], workspace.sorting) : []
  const sorted = independent ? followGroup : rules.length > 0
  const orderHint = independent && followGroup
    ? t('当前跟随提供商组顺序，切为「本路由手动」后可单独调整')
    : sorted ? manualOrderBlockedMessage(rules) : undefined
  const unavailable = workspace.providers.find(provider => provider.id === id)?.available === false
  const orderLocked = locked || Boolean(query)
  const summary = globalAccounts ? t('{selected} / {total} 个账号启用', { selected: participants.length, total: accounts.length })
    : t('{selected} / {total} 个账号参与', { selected: participants.length, total: accounts.length })
  const bodyId = React.useId()
  const running = accounts.some(account => (activity.accounts[account.id] || 0) > 0)
  const labelMatchesQuery = Boolean(query) && label.toLowerCase().includes(query)
  return <Collapsible render={<section />} open={open} onOpenChange={onOpen} data-route-sort={included ? id : undefined}
    data-route-node={id} data-route-connected={included ? '' : undefined} data-route-expanded={open ? '' : undefined}
    data-route-running={running ? '' : undefined} className={cn('routing-config-provider', !included && 'is-off',
      drag.state?.id === id && 'is-dragging', drag.state?.target === id && (drag.state.after ? 'drop-after' : 'drop-before'))}>
    <header>
      <Button variant='ghost' size='icon-sm' className='routing-grip' disabled={orderLocked || !included}
        title={t('拖动或按 Alt + 方向键调整顺序')} aria-label={t('拖动调整提供商顺序')}
        onPointerDown={event => drag.start(event, 'provider', id, id)} onKeyDown={event => routingOrderKey(event, onMove)}>
        <RouteIcon name='gripVertical' size={15} />
      </Button>
      <span className='routing-config-rank'>{included ? String(index + 1).padStart(2, '0') : '—'}</span>
      <RoutingProviderMark id={id} label={label} />
      <CollapsibleTrigger className='routing-provider-toggle' aria-controls={bodyId}>
        <span className='routing-provider-name'><b title={label}>{label}</b><small>{summary}{unavailable ? ` · ${t('模型绑定不可用')}` : ''}</small></span>
        <RouteIcon name='chevronDown' size={13} />
      </CollapsibleTrigger>
      <Switch checked={globalAccounts ? participants.length > 0 : included} disabled={locked} onCheckedChange={onJoin}
        aria-label={globalAccounts ? t('启用 {provider} 的账号', { provider: label }) : t('{provider} 参与本路由', { provider: label })}
        title={globalAccounts ? participants.length ? t('禁用全部账号') : t('启用全部账号') : included ? t('移出本路由') : t('加入路由')} />
      <Button variant='ghost' size='icon-sm' className='routing-settings-button' disabled={busy}
        title={t('分组设置')} aria-label={t('{name} · 分组设置', { name: label })} onClick={onSort}><RouteIcon name='settings' size={14} /></Button>
      <RoutingActions label={globalAccounts ? t('账号组操作') : t('提供商路由设置')} actions={[
        ...(globalAccounts && onEnableGroup ? [
          { label: t('启用全部账号'), disabled: locked || participants.length === accounts.length, onClick: () => onEnableGroup(true) },
          { label: t('禁用全部账号'), disabled: locked || !participants.length, onClick: () => onEnableGroup(false) },
        ] : []),
        { label: t('提高优先级'), icon: 'arrowUp', disabled: orderLocked || !included || first, onClick: () => onMove(-1) },
        { label: t('降低优先级'), icon: 'arrowDown', disabled: orderLocked || !included || last, onClick: () => onMove(1) },
      ]} />
    </header>
    <RoutingConsumptionOrder provider={id} sorting={workspace.sorting} independent={independent} disabled={busy || locked}
      orderMode={independent ? orderMode : undefined} onOrderModeChange={independent ? onOrderMode : undefined} onSettings={onSort} />
    <CollapsibleContent className='routing-config-accounts' id={bodyId}>
      {open ? [true, false].map(active => {
        const bucket = active ? 'active' : 'inactive'
        const allInSection = order.filter(key => joined(key) === active)
        const matched = allInSection.filter(key => !query || labelMatchesQuery
          || displayNameOf(accountsById.get(key)).toLowerCase().includes(query))
        const limit = shown[bucket]
        const visibleKeys = matched.slice(0, limit)
        const remaining = matched.length - visibleKeys.length
        return <div key={String(active)} data-route-list>
          {!active && allInSection.length > 0 ? <p className='routing-account-section'>{globalAccounts ? t('已禁用账号') : t('未参与本路由')}</p> : null}
          {visibleKeys.map(key => {
            const account = accountsById.get(key)!
            const status = accountFlowState(workspace, account, now)
            const accountIndex = participantRank.get(key) ?? -1
            const connections = workspace.metrics.accountConnections ? workspace.metrics.accountConnections[key] || 0 : undefined
            const note = [
              connections == null ? '' : t('在途 {n} / {limit}', { n: connections, limit: Number(account.maxConcurrent) || '∞' }),
              status.resetAt > now ? t('{time} 后恢复', { time: formatDuration(status.resetAt - now) }) : status.reason,
            ].filter(Boolean).join(' · ')
            return <RoutingAccountRow key={key} id={key} account={account} rank={accountIndex + 1} joined={active} globalAccounts={globalAccounts}
              sorting={workspace.sorting} now={now} settingsDisabled={busy} running={(activity.accounts[key] || 0) > 0}
              state={account.enabled === false ? 'disabled' : account.hasCredentials === false ? 'no-credentials' : status.state}
              stateText={account.enabled !== false && account.hasCredentials !== false && status.state === 'partial' ? status.label : undefined}
              note={note} locked={locked || !globalAccounts && !included} orderLocked={orderLocked || sorted || !included} orderHint={orderHint}
              first={accountIndex === 0} last={accountIndex === participants.length - 1} dragging={drag.state?.id === key}
              drop={drag.state?.target === key ? drag.state.after ? 'after' : 'before' : undefined}
              onDrag={event => drag.start(event, 'account', id, key)} onMove={direction => onMoveAccount(key, direction)}
              onToggle={() => onToggleAccount(key)} onAccount={() => onAccount(key)} />
          })}
          {remaining > 0 ? <div className='flex items-center justify-center gap-2 py-1.5'>
            <Button variant='ghost' size='sm' onClick={() => setShown(current => ({ ...current, [bucket]: current[bucket] + ACCOUNT_PAGE_SIZE }))}>
              {t('加载更多（已显示 {shown} / {total}）', { shown: visibleKeys.length, total: matched.length })}
            </Button>
            {remaining > ACCOUNT_PAGE_SIZE ? <Button variant='link' size='sm' onClick={() => setShown(current => ({ ...current, [bucket]: matched.length }))}>
              {t('显示全部')}
            </Button> : null}
          </div> : null}
        </div>
      }) : null}
      {!accounts.length ? <p className='routing-config-note'>{t('该提供商没有账号，请先到账号页添加。')}</p> : null}
    </CollapsibleContent>
  </Collapsible>
}
