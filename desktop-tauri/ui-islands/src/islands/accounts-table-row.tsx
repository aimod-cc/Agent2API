import * as React from 'react'
import { Checkbox, TableCell, TableRow, cn } from '@ui'
import { t } from '../i18n'
import type { AccountRecord } from './accounts-shared'
import { isDesktopAccount, isEnabled, providerOf } from './accounts-domain'
import { getStore, subscribe, togglePick, snapshot, groupSortRules } from './accounts-store'
import { usageRowOf, usageSettlementOf } from './accounts-usage-cache'
import { usageQueuePositionOf } from './accounts-usage-tasks'
import { tokenUsageOf } from './accounts-usage'
import { dailyBurnOf } from './accounts-daily-burn'
import { DailyBurnCell } from './accounts-daily-burn-cell'
import { statesOf } from './accounts-limiter-model'
import { clearLimits } from './accounts-data'
import { activeGroupSortRules } from './accounts-group-settings'
import { useDisplayClock } from '../../../ui-shared/use-display-clock'
import {
  AccountCell, ActionsCell, ConnectionsCell, ExpiryCell, LimitsCell, OrderCell,
  ProxyCell, StatusCell, UsageCell,
} from './accounts-panels'
import { AccountDetailErrorCell, AccountSkeletonCell } from './accounts-loading-skeleton'

export type AccountRowColumn = { key: string; align: 'left' | 'center' | 'right' }

export const AccountTableRow = React.memo(function AccountTableRow({ account, rank, position, columns, columnsKey,
  index, displayRank, measure, namesHidden, detailFailed = false, onRetryDetail }: {
  account: AccountRecord
  rank: number
  position: number
  columns: AccountRowColumn[]
  columnsKey: string
  index?: number
  displayRank?: number
  measure?: (element: HTMLTableRowElement | null) => void
  namesHidden: boolean
  detailFailed?: boolean
  onRetryDetail?: (id: string) => void
}) {
  useDisplayClock()
  const picked = React.useSyncExternalStore(subscribe, () => getStore().selected.has(account.id))
  React.useSyncExternalStore(subscribe, () => usageRowOf(account.id))
  React.useSyncExternalStore(subscribe, () => usageSettlementOf(account.id))
  React.useSyncExternalStore(subscribe, () => getStore().usageTasks.get(account.id))
  React.useSyncExternalStore(subscribe, () => usageQueuePositionOf(account.id))
  React.useSyncExternalStore(subscribe, () => getStore().usageStarting.has(account.id) || getStore().usageStarting.has('*'))
  React.useSyncExternalStore(subscribe, () => getStore().usageInflight.has(account.id))
  React.useSyncExternalStore(subscribe, () => JSON.stringify(statesOf(account)))
  React.useSyncExternalStore(subscribe, () => JSON.stringify(tokenUsageOf(account)))
  React.useSyncExternalStore(subscribe, () => dailyBurnOf(account.id))
  React.useSyncExternalStore(subscribe, () => JSON.stringify(groupSortRules(providerOf(account))))
  React.useSyncExternalStore(subscribe, () => JSON.stringify(snapshot()?.accountFeatures?.[providerOf(account)]))

  const detailsPending = account.detailsLoaded === false
  const wasPendingRef = React.useRef(detailsPending)
  const [settled, setSettled] = React.useState(false)
  React.useEffect(() => {
    if (wasPendingRef.current && !detailsPending) {
      setSettled(true)
      const timer = window.setTimeout(() => setSettled(false), 280)
      wasPendingRef.current = detailsPending
      return () => window.clearTimeout(timer)
    }
    wasPendingRef.current = detailsPending
  }, [detailsPending])

  const sortActive = activeGroupSortRules(providerOf(account), groupSortRules(providerOf(account))).length > 0
  const hasUsageCol = columns.some(col => col.key === 'usage')
  const hasActionsCol = columns.some(col => col.key === 'actions')

  const cell = (key: string) => {
    switch (key) {
      case 'pick': return <Checkbox checked={picked} data-pick={account.id} title={t('勾选后可批量操作')}
        aria-label={t('勾选后可批量操作')} onCheckedChange={next => togglePick(account.id, next)} />
      case 'order': return <OrderCell account={account} rank={rank} sortActive={sortActive} />
      case 'account': return <AccountCell account={account} namesHidden={namesHidden} />
      case 'proxy': return <ProxyCell account={account} />
      case 'connections': return <ConnectionsCell account={account} />
      case 'status': return <StatusCell account={account} />
      case 'limits': return <LimitsCell account={account} onClear={model => void clearLimits(account.id, model)} />
      case 'expiry': return <ExpiryCell account={account} />
      case 'usage': return <UsageCell account={account} />
      case 'dailyburn': return <DailyBurnCell account={account} />
      case 'actions': return <ActionsCell account={account} atFront={position <= 1} />
      default: return null
    }
  }

  const pendingCell = (key: string) => {
    if (key === 'account') {
      return (
        <>
          <AccountCell account={account} namesHidden={namesHidden} />
          {detailFailed && (!hasUsageCol || !hasActionsCol) ? (
            <AccountDetailErrorCell
              columnKey='account'
              showHintInAccount
              onRetry={() => onRetryDetail?.(account.id)}
            />
          ) : null}
        </>
      )
    }
    if (key === 'order') {
      return <div className='acct-known-dim'><OrderCell account={account} rank={rank} sortActive={sortActive} /></div>
    }
    if (detailFailed) {
      return (
        <AccountDetailErrorCell
          columnKey={key}
          showHintInAccount={false}
          onRetry={() => onRetryDetail?.(account.id)}
        />
      )
    }
    return <AccountSkeletonCell columnKey={key} seed={account.id} />
  }

  const waveStyle = detailsPending && !detailFailed
    ? ({ '--acct-wave-delay': `${(position % 8) * 45}ms` } as React.CSSProperties)
    : undefined

  return <TableRow ref={measure} data-index={index} aria-rowindex={displayRank} aria-busy={detailsPending && !detailFailed}
    style={waveStyle}
    className={cn(
      'acct-row',
      !isEnabled(account) && 'disabled',
      picked && 'selected',
      detailsPending && !detailFailed && 'acct-row-loading',
      settled && 'acct-row-settled',
    )}
    data-id={account.id} data-provider={providerOf(account)} data-desktop={isDesktopAccount(account) ? '1' : undefined}>
    {columns.map(column => <TableCell key={column.key} className={`cell-${column.key} ta-${column.align}`}>
      {detailsPending ? pendingCell(column.key) : cell(column.key)}
    </TableCell>)}
  </TableRow>
}, (previous, next) => previous.account === next.account && previous.rank === next.rank
  && previous.position === next.position && previous.columnsKey === next.columnsKey && previous.index === next.index
  && previous.displayRank === next.displayRank && previous.measure === next.measure && previous.namesHidden === next.namesHidden
  && previous.detailFailed === next.detailFailed)
