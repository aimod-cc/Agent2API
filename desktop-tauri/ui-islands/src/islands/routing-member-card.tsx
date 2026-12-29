import * as React from 'react'
import { Button, Collapsible, CollapsibleContent, CollapsibleTrigger, Switch, cn } from '@ui'
import { t } from '../i18n'
import { displayNameOf, providerOf } from './accounts-domain'
import type { AccountRecord, AccountSorting } from './accounts-shared'
import { RoutingConsumptionOrder } from './routing-account-order'
import type { RoutingCanvasActivity } from './routing-canvas-activity'
import type { RouteAccountOrderMode, RouteMember } from './routing-types'
import { effectiveMemberAccountIds, memberAccountScope } from './routing-group-form'
import type { useRoutingDrag } from './routing-drag'
import { RoutingAccountRow, RoutingActions, RoutingProviderMark, routingOrderKey } from './routing-canvas-controls'
import { RouteIcon } from './routing-ui'

const MEMBER_ACCOUNT_PAGE_SIZE = 50

export function RoutingMemberCard({ member, accounts, label, name, targetModel, reasoning, statusText, index, first, last, open, locked, canRemove, query, drag, sorting, now, activity,
  onOpen, onJoin, onMove, onAccounts, onToggleAccount, onMoveAccount, onOrderMode, onAccount, onSort, onRemove }: {
  member: RouteMember; accounts: AccountRecord[]; label: string; name: string; targetModel?: string; reasoning?: string; statusText?: string; index: number; first: boolean; last: boolean; open: boolean; locked: boolean; canRemove: boolean; query: string
  drag: ReturnType<typeof useRoutingDrag>; onOpen(open: boolean): void; onJoin(on: boolean): void; onMove(direction: number): void
  onAccounts(): void; onToggleAccount(id: string): void; onMoveAccount(id: string, direction: number): void; onOrderMode(mode: RouteAccountOrderMode): void
  onAccount(id: string): void; sorting?: AccountSorting | null; now: number; activity: RoutingCanvasActivity; onSort(): void; onRemove(): void
}) {
  const [shown, setShown] = React.useState<{ joined: number; excluded: number }>({
    joined: MEMBER_ACCOUNT_PAGE_SIZE,
    excluded: MEMBER_ACCOUNT_PAGE_SIZE,
  })
  React.useEffect(() => {
    if (!open) setShown({ joined: MEMBER_ACCOUNT_PAGE_SIZE, excluded: MEMBER_ACCOUNT_PAGE_SIZE })
  }, [open])
  React.useEffect(() => {
    setShown({ joined: MEMBER_ACCOUNT_PAGE_SIZE, excluded: MEMBER_ACCOUNT_PAGE_SIZE })
  }, [query])

  const available = React.useMemo(
    () => accounts.filter(account => providerOf(account) === member.provider),
    [accounts, member.provider],
  )
  const availableById = React.useMemo(
    () => new Map(available.map(account => [account.id, account])),
    [available],
  )
  const isAllScope = memberAccountScope(member) === 'all'
  const runningAccounts = activity.members[member.id] || {}
  const orderMode: RouteAccountOrderMode = member.accountOrderMode === 'manual' ? 'manual' : 'followGroup'
  const followGroup = orderMode === 'followGroup'
  const liveOrder = followGroup ? sorting?.accountOrder?.[member.provider] : undefined
  const joinedOrder = React.useMemo(
    () => effectiveMemberAccountIds(member, available, liveOrder),
    [member, available, liveOrder],
  )
  const memberAccountSet = React.useMemo(() => new Set(joinedOrder), [joinedOrder])
  const joinedRank = React.useMemo(() => new Map(joinedOrder.map((id, idx) => [id, idx])), [joinedOrder])
  const order = React.useMemo(
    () => [...new Set([...joinedOrder, ...(liveOrder || []), ...available.map(account => account.id), ...Object.keys(runningAccounts)])],
    [joinedOrder, liveOrder, available, runningAccounts],
  )
  const detailModel = targetModel ? `→ ${targetModel}${reasoning ? ` · ${reasoning}` : ''}` : member.model
  const searchingMember = `${label} ${name} ${member.model} ${targetModel || ''}`.toLowerCase().includes(query)
  const orderLocked = locked || Boolean(query)
  const accountDrag = drag.state?.kind === 'account' && drag.state.provider === member.id ? drag.state : null
  const orderHint = followGroup ? t('当前跟随提供商组顺序，切为「本路由手动」后可单独调整') : undefined
  return <Collapsible render={<section />} open={open} onOpenChange={onOpen} data-route-sort={member.included ? member.id : undefined}
    data-route-node={member.id} data-route-connected={member.included ? '' : undefined} data-route-expanded={open ? '' : undefined}
    data-route-running={Object.values(runningAccounts).some(count => count > 0) ? '' : undefined} className={cn('routing-config-provider', !member.included && 'is-off',
      drag.state?.id === member.id && 'is-dragging', drag.state?.target === member.id && (drag.state.after ? 'drop-after' : 'drop-before'))}>
    <header>
      <Button variant='ghost' size='icon-sm' className='routing-grip' disabled={orderLocked || !member.included}
        title={t('拖动或按 Alt + 方向键调整顺序')} aria-label={t('调整模型顺序')}
        onPointerDown={event => drag.start(event, 'member', member.id, member.id)} onKeyDown={event => routingOrderKey(event, onMove)}><RouteIcon name='gripVertical' size={15} /></Button>
      <span className='routing-config-rank'>{member.included ? String(index + 1).padStart(2, '0') : '—'}</span>
      <RoutingProviderMark id={member.provider} label={label} />
      <CollapsibleTrigger className='routing-provider-toggle'><span className='routing-provider-name'><b title={name}>{name}</b>
        <small title={`${label} · ${detailModel}${statusText ? ` · ${statusText}` : ''}`}>
          {label} · {detailModel}{statusText ? <span className='routing-member-status-warn'> · {statusText}</span> : null}
        </small></span><RouteIcon name='chevronDown' size={13} /></CollapsibleTrigger>
      <Switch checked={member.included} disabled={locked} onCheckedChange={onJoin} aria-label={t('{model} 参与本路由', { model: name })}
        title={member.included ? t('移出本路由') : t('加入路由')} />
      <Button variant='ghost' size='icon-sm' className='routing-settings-button' disabled={locked}
        title={t('分组设置')} aria-label={t('{name} · 分组设置', { name: label })} onClick={onSort}><RouteIcon name='settings' size={14} /></Button>
      <Button variant='ghost' size='icon-sm' className='routing-settings-button hover:text-destructive' disabled={locked || !canRemove}
        title={canRemove ? t('从路由组移除') : t('路由组至少保留 1 个成员模型')}
        aria-label={canRemove ? t('移除 {model}', { model: name }) : t('路由组至少保留 1 个成员模型')}
        onClick={onRemove}><RouteIcon name='trash' size={14} /></Button>
      <RoutingActions label={t('路由成员操作')} actions={[
        { label: t('提高优先级'), icon: 'arrowUp', disabled: orderLocked || !member.included || first, onClick: () => onMove(-1) },
        { label: t('降低优先级'), icon: 'arrowDown', disabled: orderLocked || !member.included || last, onClick: () => onMove(1) },
        { label: t('参与账号'), icon: 'accounts', disabled: locked, onClick: onAccounts },
        { label: t('从路由组移除'), icon: 'trash', destructive: true, disabled: locked || !canRemove, onClick: onRemove },
      ]} />
    </header>
    <RoutingConsumptionOrder provider={member.provider} sorting={sorting} independent disabled={locked}
      orderMode={orderMode} onOrderModeChange={onOrderMode} onSettings={onSort} />
    <CollapsibleContent className='routing-config-accounts'>
      <div className='routing-member-summary'><span>{t('{selected} / {total} 个账号参与', { selected: joinedOrder.length, total: available.length })}{isAllScope ? ` · ${t('自动跟随新增')}` : ''}</span>
        <Button variant='link' size='sm' disabled={locked} onClick={onAccounts}>{t('选择账号')}</Button></div>
      {open ? [true, false].map(joined => {
        const bucket = joined ? 'joined' : 'excluded'
        const allInSection = order.filter(id => memberAccountSet.has(id) === joined)
        const matched = allInSection.filter(id => !query || searchingMember
          || displayNameOf(availableById.get(id)).toLowerCase().includes(query))
        const limit = shown[bucket]
        const visibleIds = matched.slice(0, limit)
        const remaining = matched.length - visibleIds.length
        return <div key={String(joined)} data-route-list>
          {!joined && allInSection.length > 0 ? <p className='routing-account-section'>{t('未参与本路由')}</p> : null}
          {visibleIds.map(id => {
            const account = availableById.get(id)
            const rank = joinedRank.get(id) ?? -1
            const state = !account ? 'missing' : account.enabled === false ? 'disabled' : account.hasCredentials === false ? 'no-credentials' : 'enabled'
            return <RoutingAccountRow key={id} id={id} account={account} rank={rank + 1} joined={joined} state={state}
              sorting={sorting} now={now} settingsDisabled={locked} running={(runningAccounts[id] || 0) > 0}
              note={[(runningAccounts[id] || 0) > 0 ? t('{n} 在途', { n: runningAccounts[id] }) : '', joined ? t('参与本路由') : t('未参与本路由')].filter(Boolean).join(' · ')}
              locked={locked || !member.included} orderLocked={orderLocked || followGroup || !member.included} orderHint={orderHint}
              first={rank === 0} last={rank === joinedOrder.length - 1} dragging={accountDrag?.id === id}
              drop={accountDrag?.target === id ? accountDrag.after ? 'after' : 'before' : undefined}
              onDrag={event => drag.start(event, 'account', member.id, id)} onMove={direction => onMoveAccount(id, direction)}
              onToggle={() => onToggleAccount(id)} onAccount={account ? () => onAccount(id) : undefined} />
          })}
          {remaining > 0 ? <div className='flex items-center justify-center gap-2 py-1.5'>
            <Button variant='ghost' size='sm' onClick={() => setShown(current => ({ ...current, [bucket]: current[bucket] + MEMBER_ACCOUNT_PAGE_SIZE }))}>
              {t('加载更多（已显示 {shown} / {total}）', { shown: visibleIds.length, total: matched.length })}
            </Button>
            {remaining > MEMBER_ACCOUNT_PAGE_SIZE ? <Button variant='link' size='sm' onClick={() => setShown(current => ({ ...current, [bucket]: matched.length }))}>
              {t('显示全部')}
            </Button> : null}
          </div> : null}
        </div>
      }) : null}
      {!order.length ? <p className='routing-config-note'>{t('该提供商没有账号，请先到账号页添加。')}</p> : null}
    </CollapsibleContent>
  </Collapsible>
}
