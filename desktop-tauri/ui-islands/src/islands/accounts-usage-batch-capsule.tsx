import * as React from 'react'
import {
  Badge,
  BadgeDot,
  Button,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Progress,
  ProgressIndicator,
  ProgressTrack,
  Spinner,
  cn,
} from '@ui'
import { t } from '../i18n'
import { numberText } from './accounts-shared'
import { displayNameOf } from './accounts-domain'
import { findAccount, getStore, maskName, subscribe } from './accounts-store'
import { usageEntryOf, usageRowOf, usageSettlementOf } from './accounts-usage-cache'
import { usageHeadlineAmountOf } from '../../../ui-shared/usage-readings'
import { usageQueryNoticeOf } from '../../../ui-shared/usage-query-state'
import { usageTaskPending, type UsageQueryTask } from '../../../ui-shared/usage-query-task'
import {
  CheckMarkSmallIcon,
  CloseSmallIcon,
  WarnSmallIcon,
  computeBatchMetrics,
  useUsageLiveClock,
} from './accounts-usage-feedback'
import '../styles/accounts-usage-batch-capsule.css'

const AUTO_DISMISS_OK_MS = 2600
const AUTO_DISMISS_CANCEL_MS = 1400
const MAX_POPOVER_ITEMS = 60

type BatchItemStatus = 'failed' | 'running' | 'queued' | 'cancelled' | 'success'

type BatchEntrySummary = {
  id: string
  name: string
  status: BatchItemStatus
  errorText: string
  readingText: string
  deltaText: string
  deltaNeg: boolean
}

function ChevronDownSmallIcon() {
  return (
    <svg
      width='10'
      height='10'
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='shrink-0 opacity-75'
    >
      <path d='m4 6 4 4 4-4' />
    </svg>
  )
}

function StopSquareSmallIcon() {
  return (
    <svg
      width='10'
      height='10'
      viewBox='0 0 16 16'
      fill='currentColor'
      aria-hidden='true'
      className='shrink-0'
    >
      <rect x='3.5' y='3.5' width='9' height='9' rx='2' />
    </svg>
  )
}

function resolveBatchEntry(
  id: string,
  requestId: string,
  tasks: ReadonlyMap<string, UsageQueryTask>,
  namesHidden: boolean,
): BatchEntrySummary {
  const account = findAccount(id)
  const rawName = account ? displayNameOf(account) : id
  const name = namesHidden ? maskName(rawName) : rawName
  const task = tasks.get(id)
  const row = usageRowOf(id)
  const isNotice = Boolean(row?.requestId === requestId && row.error && usageQueryNoticeOf(row.code, t))

  let status: BatchItemStatus = 'cancelled'
  if (task && task.requestId === requestId) {
    if (task.status === 'running') status = 'running'
    else if (task.status === 'queued') status = 'queued'
    else if (task.status === 'success' || (task.status === 'failed' && isNotice)) status = 'success'
    else if (task.status === 'failed' || task.status === 'timeout') status = 'failed'
    else status = 'cancelled'
  } else if (row?.requestId === requestId) {
    status = row.error && !isNotice ? 'failed' : 'success'
  } else if (task && usageTaskPending(task)) {
    status = task.status === 'running' ? 'running' : 'queued'
  }

  let readingText = ''
  let deltaText = ''
  let deltaNeg = false
  if (status === 'success' && account) {
    const headline = usageHeadlineAmountOf(usageEntryOf(account))
    if (headline?.unlimited) {
      readingText = t('不限额')
    } else if (headline && headline.value !== null) {
      const unit = headline.unit ? ` ${t(headline.unit)}` : ''
      readingText = `${numberText(headline.value)}${unit}`
    } else {
      readingText = t('已更新')
    }
    const settlement = usageSettlementOf(id)
    if (
      settlement?.requestId === requestId
      && settlement.outcome === 'updated'
      && settlement.delta !== null
      && Number.isFinite(settlement.delta)
      && settlement.delta !== 0
    ) {
      deltaText = settlement.delta > 0 ? `+${numberText(settlement.delta)}` : numberText(settlement.delta)
      deltaNeg = settlement.delta < 0
    }
  }

  const errorText = status === 'failed'
    ? String(row?.error || task?.error || t('查询失败'))
    : ''

  return { id, name, status, errorText, readingText, deltaText, deltaNeg }
}

const STATUS_PRIORITY: Record<BatchItemStatus, number> = {
  failed: 0,
  running: 1,
  queued: 2,
  cancelled: 3,
  success: 4,
}

export function ToolbarUsageCapsule({
  disabled,
  startingAll,
  anyInflight,
  onlyFailed,
  onQueryAll,
  onCancelAll,
  onRetryFailed,
  onToggleOnlyFailed,
  onDismiss,
}: {
  disabled: boolean
  startingAll: boolean
  anyInflight: boolean
  onlyFailed: boolean
  onQueryAll: () => void
  onCancelAll: () => void
  onRetryFailed: () => void
  onToggleOnlyFailed: () => void
  onDismiss: () => void
}) {
  const batch = React.useSyncExternalStore(subscribe, () => getStore().usageBatch)
  const tasks = React.useSyncExternalStore(subscribe, () => getStore().usageTasks)
  const namesHidden = React.useSyncExternalStore(subscribe, () => getStore().namesHidden)

  const metrics = batch && !batch.dismissed ? computeBatchMetrics(batch, tasks) : null
  const hasBatchView = Boolean(batch && !batch.dismissed && metrics && metrics.total > 0)
  const isDone = Boolean(metrics && !metrics.active)
  const now = useUsageLiveClock(Boolean(metrics?.active))
  const [popoverOpen, setPopoverOpen] = React.useState(false)
  const wrapRef = React.useRef<HTMLDivElement | null>(null)

  React.useEffect(() => {
    if (!hasBatchView && popoverOpen) setPopoverOpen(false)
  }, [hasBatchView, popoverOpen])

  /** 全部成功或全部取消且无失败项时，不常驻占据页面，短暂提示后自动复位 */
  React.useEffect(() => {
    if (!batch || batch.dismissed || !metrics || metrics.active || metrics.failed > 0 || anyInflight) return
    if (popoverOpen) return
    const delay = metrics.succeeded > 0 ? AUTO_DISMISS_OK_MS : AUTO_DISMISS_CANCEL_MS
    const timer = window.setTimeout(() => {
      onDismiss()
    }, delay)
    return () => window.clearTimeout(timer)
  }, [batch, metrics, anyInflight, popoverOpen, onDismiss])

  const entryList = React.useMemo(() => {
    if (!popoverOpen || !batch || batch.dismissed) return { items: [] as BatchEntrySummary[], overflow: 0 }
    const rows: BatchEntrySummary[] = []
    for (const [id, requestId] of batch.entries) {
      rows.push(resolveBatchEntry(id, requestId, tasks, namesHidden))
    }
    rows.sort((a, b) => STATUS_PRIORITY[a.status] - STATUS_PRIORITY[b.status])
    return {
      items: rows.slice(0, MAX_POPOVER_ITEMS),
      overflow: Math.max(0, rows.length - MAX_POPOVER_ITEMS),
    }
  }, [popoverOpen, batch, tasks, namesHidden])

  if (!hasBatchView || !batch || !metrics) {
    if (startingAll || anyInflight) {
      return (
        <Button
          id='btn-query-usage'
          variant='outline'
          data-active='true'
          className={cn(
            'uq-toolbar-usage',
            startingAll && 'is-starting',
            !startingAll && anyInflight && 'is-running is-cancellable',
          )}
          disabled={startingAll}
          title={startingAll ? t('正在启动余额查询…') : t('正在查询余额，点击可取消当前查询')}
          onClick={() => void onCancelAll()}
        >
          <span className='uq-btn-sizer' aria-hidden='true'>{t('查询余额')}</span>
          <span className='uq-btn-track' aria-hidden='true'>
            <span className='uq-btn-shimmer' />
          </span>
          {startingAll ? (
            <span className='uq-btn-face'>
              <Spinner className='size-3' />
              <span className='uq-toolbar-compact'>{t('启动中')}</span>
            </span>
          ) : (
            <>
              <span className='uq-btn-face uq-btn-idle'>
                <Spinner className='size-3' />
                <span className='uq-toolbar-compact'>{t('查询中')}</span>
              </span>
              <span className='uq-btn-face uq-btn-hover'>
                <span>{t('取消查询')}</span>
              </span>
            </>
          )}
        </Button>
      )
    }

    return (
      <Button
        id='btn-query-usage'
        variant='outline'
        className='uq-toolbar-usage'
        disabled={disabled}
        title={t('查询全部账号的余额（含已禁用账号 —— 禁用只表示不参与转发）')}
        onClick={onQueryAll}
      >
        <span>{t('查询余额')}</span>
      </Button>
    )
  }

  const pct = metrics.total > 0
    ? Math.max(6, Math.min(100, Math.round((metrics.done / metrics.total) * 100)))
    : 0
  const durationSec = Math.max(0.1, ((batch.finishedAt ?? now) - batch.startedAt) / 1000).toFixed(1)

  const stateClass = !isDone
    ? 'is-running'
    : metrics.failed > 0
      ? 'is-done-warn'
      : metrics.succeeded > 0
        ? 'is-done-ok'
        : ''

  const leadLabel = !isDone
    ? `${metrics.done}/${metrics.total}`
    : metrics.failed > 0
      ? t('失败 {n}', { n: metrics.failed })
      : metrics.succeeded > 0
        ? t('已更新')
        : t('已取消')

  return (
    <Popover open={popoverOpen} onOpenChange={setPopoverOpen}>
      <div
        ref={wrapRef}
        id='btn-query-usage'
        className={cn('uq-capsule-wrap', stateClass)}
        role='group'
        aria-label={t('批量余额查询状态')}
      >
        <PopoverTrigger
          render={
            <button
              type='button'
              className='uq-capsule-main'
              title={isDone ? t('点击查看查询明细或处理失败项') : t('点击查看实时进度与明细')}
            />
          }
        >
          {!isDone ? (
            <Spinner className='size-3 shrink-0' />
          ) : metrics.failed > 0 ? (
            <WarnSmallIcon size={12} />
          ) : metrics.succeeded > 0 ? (
            <CheckMarkSmallIcon size={12} />
          ) : null}
          <span className='truncate'>{leadLabel}</span>
          <ChevronDownSmallIcon />
        </PopoverTrigger>

        {!isDone ? (
          <button
            type='button'
            className='uq-capsule-stop'
            title={t('取消全部')}
            aria-label={t('取消查询')}
            onClick={onCancelAll}
          >
            <StopSquareSmallIcon />
          </button>
        ) : metrics.failed > 0 ? (
          <button
            type='button'
            className='uq-capsule-stop'
            title={t('收起汇总条')}
            aria-label={t('收起汇总条')}
            onClick={() => {
              setPopoverOpen(false)
              onDismiss()
            }}
          >
            <CloseSmallIcon size={11} />
          </button>
        ) : null}

        {!isDone ? (
          <span className='uq-capsule-track' aria-hidden='true'>
            <span className='uq-capsule-fill' style={{ width: `${pct}%` }} />
          </span>
        ) : null}
      </div>

      <PopoverContent anchor={wrapRef} align='end' sideOffset={6} className='uq-pop-panel'>
        <div className='uq-pop-head'>
          <div className='uq-pop-title'>
            {!isDone ? (
              <Spinner className='size-3.5 text-primary' />
            ) : metrics.failed > 0 ? (
              <WarnSmallIcon size={13.5} />
            ) : metrics.succeeded > 0 ? (
              <CheckMarkSmallIcon size={13.5} />
            ) : null}
            <span>
              {!isDone
                ? t('正在查询{scope}余额', { scope: batch.scopeLabel })
                : metrics.failed > 0
                  ? t('{scope}余额查询完成（有 {n} 个失败）', { scope: batch.scopeLabel, n: metrics.failed })
                  : metrics.succeeded > 0
                    ? t('{scope}余额已全部更新', { scope: batch.scopeLabel })
                    : t('{scope}余额查询已取消', { scope: batch.scopeLabel })}
            </span>
          </div>
          <Badge variant='outline' shape='tag' className='shrink-0'>
            {t('耗时 {sec}s', { sec: durationSec })}
          </Badge>
        </div>

        <div className='flex items-center gap-2'>
          <Progress value={pct} className='gap-0'>
            <ProgressTrack className='h-[5px]'>
              <ProgressIndicator
                className={cn(
                  isDone && metrics.failed === 0 && metrics.succeeded > 0 && 'bg-success',
                  isDone && metrics.failed > 0 && 'bg-warning',
                )}
              />
            </ProgressTrack>
          </Progress>
          <span className='uq-batch-fraction shrink-0'>{`${metrics.done}/${metrics.total}`}</span>
        </div>

        <div className='uq-batch-stats'>
          <span className='uq-stat-chip ok'>
            <BadgeDot />
            <span>{t('成功 {n}', { n: metrics.succeeded })}</span>
          </span>
          {metrics.failed > 0 ? (
            <span className='uq-stat-chip bad'>
              <BadgeDot />
              <span>{t('失败 {n}', { n: metrics.failed })}</span>
            </span>
          ) : null}
          {metrics.running > 0 ? (
            <span className='uq-stat-chip primary'>{t('查询中 {n}', { n: metrics.running })}</span>
          ) : null}
          {metrics.queued > 0 ? (
            <span className='uq-stat-chip muted'>{t('排队 {n}', { n: metrics.queued })}</span>
          ) : null}
          {metrics.cancelled > 0 ? (
            <span className='uq-stat-chip muted'>{t('已取消 {n}', { n: metrics.cancelled })}</span>
          ) : null}
        </div>

        <div className='uq-pop-list'>
          {entryList.items.map(item => (
            <div key={item.id} className='uq-pop-item'>
              <div className='min-w-0 flex-1'>
                <div className='uq-pop-item-name'>{item.name}</div>
                {item.errorText ? (
                  <div className='truncate text-[10.5px] text-destructive' title={item.errorText}>
                    {item.errorText}
                  </div>
                ) : null}
              </div>
              <div className='uq-pop-item-meta'>
                {item.status === 'running' ? (
                  <span className='inline-flex items-center gap-1 text-primary-fg'>
                    <Spinner className='size-2.5' />
                    <span>{t('查询中')}</span>
                  </span>
                ) : item.status === 'queued' ? (
                  <span className='text-subtle'>{t('排队中')}</span>
                ) : item.status === 'success' ? (
                  <span className='text-ok font-medium'>
                    {item.readingText}
                    {item.deltaText ? (
                      <span className={cn('ml-1 opacity-85', item.deltaNeg && 'text-warning')}>
                        ({item.deltaText})
                      </span>
                    ) : null}
                  </span>
                ) : item.status === 'failed' ? (
                  <span className='text-destructive font-medium'>{t('失败')}</span>
                ) : (
                  <span className='text-subtle'>{t('已取消')}</span>
                )}
              </div>
            </div>
          ))}
          {entryList.overflow > 0 ? (
            <div className='px-2.5 py-1.5 text-center text-[11px] text-subtle border-t border-hairline'>
              {t('另有 {n} 个账号未在明细中展开', { n: entryList.overflow })}
            </div>
          ) : null}
        </div>

        <div className='uq-pop-foot'>
          {!isDone ? (
            <>
              <span className='text-[11px] text-subtle'>{t('可随时关闭浮层，查询将在后台继续')}</span>
              <Button type='button' size='xs' variant='destructive' onClick={onCancelAll}>
                {t('取消全部')}
              </Button>
            </>
          ) : metrics.failed > 0 ? (
            <>
              <Button
                type='button'
                size='xs'
                variant='outline'
                className={cn(onlyFailed && 'uq-filter-pill-on')}
                onClick={onToggleOnlyFailed}
              >
                {onlyFailed
                  ? t('已仅看失败 ({n})', { n: metrics.failed })
                  : t('仅看失败 ({n})', { n: metrics.failed })}
              </Button>
              <div className='flex items-center gap-1.5'>
                <Button type='button' size='xs' variant='default' onClick={onRetryFailed}>
                  {t('重试失败 ({n})', { n: metrics.failed })}
                </Button>
                <Button
                  type='button'
                  size='xs'
                  variant='ghost'
                  onClick={() => {
                    setPopoverOpen(false)
                    onDismiss()
                  }}
                >
                  {t('忽略')}
                </Button>
              </div>
            </>
          ) : (
            <>
              <span className='text-[11px] text-ok'>{t('全部成功后会自动收起')}</span>
              <Button
                type='button'
                size='xs'
                variant='ghost'
                onClick={() => {
                  setPopoverOpen(false)
                  onDismiss()
                }}
              >
                {t('关闭')}
              </Button>
            </>
          )}
        </div>
      </PopoverContent>
    </Popover>
  )
}
