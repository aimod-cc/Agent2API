/**
 * 余额格上的「积分明细」入口 —— 逐份积分包与积分收支流水。
 *
 * 样式按提供商是否具备按期过期语义分流：
 *   · 无按期过期积分（如智谱清言流水、Qoder / Loomy 积分池）→ 方案 B1：去重汇总头 + 标签化流水/明细；
 *   · 有按期过期积分包（`supportsCreditExpiry`：如 WorkBuddy / Trae / OfficeAce）→ 方案 B2：按领取/发生日期归档的时间轴，保留进度条、7 天内快到期提醒与底部已用完折叠栏。
 */

import * as React from 'react'
import { Button, Meter, Popover, PopoverContent, PopoverTrigger, cn } from '@ui'
import { t } from '../i18n'
import { formatTime, numberText, type UsageEntry } from './accounts-shared'
import { type UsageAggregate } from '../../../ui-shared/usage-readings'
import {
  creditExpiryLabel, creditExpiryRatioOf, creditExpirySummaryOf, creditExpiryText,
  isCreditExpiringToday,
} from '../../../ui-shared/credit-expiry'
import {
  UsageDeltaChip, UsageFailurePopover, UsageInlineRightStatus, type UsageFeedbackState,
} from './accounts-usage-feedback'
import {
  creditNumber, creditRowsOf, filterRedundantAggregateRows, groupCreditRowsByDate, shortDateTime,
  type CreditRow,
} from './accounts-credit-detail-data'
import '../styles/accounts-credit-detail.css'

export { creditRowsOf, type CreditRow } from './accounts-credit-detail-data'

function ClockExpireSmallIcon() {
  return (
    <svg width='10.5' height='10.5' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.65'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <circle cx='8' cy='8' r='5.8' />
      <path d='M8 4.8V8l2 1.2' />
    </svg>
  )
}

function SpentFooterSection({
  spentRows,
  spentOpen,
  now,
  onToggle,
}: {
  spentRows: CreditRow[]
  spentOpen: boolean
  now: number
  onToggle: () => void
}) {
  if (!spentRows.length) return null
  return (
    <div className='usage-pop-spent'>
      <Button
        size='default'
        variant='ghost'
        type='button'
        className='usage-pop-spent-head'
        aria-expanded={spentOpen}
        title={t('展开或收起（默认收起）')}
        onClick={onToggle}
      >
        <span className='caret' aria-hidden />
        <span>{t('已用完 / 已过期')}</span>
        <span className='n'>{t('{count} 份', { count: spentRows.length })}</span>
      </Button>
      {spentOpen
        ? spentRows.map((row, index) => (
          <B1RowView key={`spent-${row.rawName}-${index}`} row={row} now={now} />
        ))
        : null}
    </div>
  )
}

/** 方案 B1 行视图：分类标签 + 主标题 + 胶囊/数值读数 + 紧凑时间与到期芯片 */
function B1RowView({ row, now }: { row: CreditRow; now: number }) {
  const soonToday = row.expiry ? isCreditExpiringToday(row.expiry.expireAt, now) : false
  const isLedger = row.amount !== null
  const isNegative = (row.amount !== null && row.amount < 0) || row.expired
  const subLeft = row.shortTime || row.reasonNote || null
  const subRight = row.shortExpire || null

  return (
    <div className='cd-b1-row' title={row.title}>
      <div className='cd-b1-row-main'>
        <div className='cd-b1-title-wrap'>
          {row.category ? (
            <span className={cn('cd-cat-pill', isNegative ? 'is-out' : 'is-in')}>
              {row.category}
            </span>
          ) : null}
          <span className='cd-b1-title'>{row.displayTitle}</span>
          {row.expiry ? (
            <span className={cn('usage-pop-soon-tag', soonToday && 'is-today')}>
              {creditExpiryLabel(row.expiry.expireAt, t, now)}
            </span>
          ) : null}
        </div>
        {isLedger ? (
          <span className={cn('cd-amount-pill', row.amount! < 0 ? 'is-out' : 'is-in')}>
            {row.view}
          </span>
        ) : (
          <span className={cn('usage-pop-view', row.tone)}>{row.view}</span>
        )}
      </div>

      {subLeft || subRight ? (
        <div className='cd-b1-row-sub'>
          {subLeft ? <span>{subLeft}</span> : null}
          {subRight ? (
            <span className={cn('cd-expire-chip', row.expired && 'is-past')}>
              <ClockExpireSmallIcon />
              <span>{subRight}</span>
            </span>
          ) : null}
        </div>
      ) : null}

      {row.percent !== null ? (
        <Meter
          value={row.percent}
          variant={row.tone === 'ok' ? 'success' : row.tone === 'warn' ? 'warning' : 'muted'}
          className='mt-1.5'
          trackClassName='h-[3px]'
          aria-label={t('剩余 {percent}%', { percent: Math.round(row.percent) })}
        />
      ) : null}
    </div>
  )
}

/** 方案 B2 行视图：日期时间轴节点 + 时刻 + 名称 + 快到期标签 + 进度条 + 轻量到期副行 */
function B2TimelineItemView({ row, now }: { row: CreditRow; now: number }) {
  const soonToday = row.expiry ? isCreditExpiringToday(row.expiry.expireAt, now) : false
  const subParts = [row.shortExpire, row.reasonNote].filter(Boolean)

  return (
    <div className='cd-b2-item' title={row.title}>
      <span className={cn('cd-b2-dot', row.tone)} aria-hidden='true' />
      <div className='cd-b2-item-line'>
        {row.shortClock ? <span className='cd-b2-clock'>{row.shortClock}</span> : null}
        <span className='cd-b2-name'>{row.displayTitle}</span>
        {row.expiry ? (
          <span className={cn('usage-pop-soon-tag', soonToday && 'is-today')}>
            {creditExpiryLabel(row.expiry.expireAt, t, now)}
          </span>
        ) : null}
        <span className={cn('cd-b2-val', row.tone)}>{row.view}</span>
      </div>
      {subParts.length > 0 ? (
        <div className='cd-b2-sub'>{subParts.join(' · ')}</div>
      ) : null}
      {row.percent !== null ? (
        <Meter
          value={row.percent}
          variant={row.tone === 'ok' ? 'success' : row.tone === 'warn' ? 'warning' : 'muted'}
          className='mt-1.5'
          trackClassName='h-[3px]'
          aria-label={t('剩余 {percent}%', { percent: Math.round(row.percent) })}
        />
      ) : null}
    </div>
  )
}

/** 方案 B1 弹层主体（无按期过期积分的提供商：流水账单 / 桶明细） */
function CreditTagListBody({
  liveRows,
  spentRows,
  spentOpen,
  onToggleSpent,
  aggregate,
  subscriptionLine,
  detailLabel,
  expiring,
  expiryText,
  now,
  lastSuccessAt,
}: {
  liveRows: CreditRow[]
  spentRows: CreditRow[]
  spentOpen: boolean
  onToggleSpent: () => void
  aggregate: UsageAggregate | null
  subscriptionLine: string
  detailLabel: string
  expiring: ReturnType<typeof creditExpirySummaryOf>
  expiryText: ReturnType<typeof creditExpiryText>
  now: number
  lastSuccessAt?: number
}) {
  const recordRows = liveRows.filter(row => row.amount !== null)
  const isPureLedger = liveRows.length > 0 && recordRows.length === liveRows.length
  const incomeSum = recordRows.filter(row => row.amount! > 0).reduce((sum, row) => sum + row.amount!, 0)
  const outSum = recordRows.filter(row => row.amount! < 0).reduce((sum, row) => sum + Math.abs(row.amount!), 0)
  const groupTitle = isPureLedger ? t('收支流水') : detailLabel
  const groupCountText = isPureLedger
    ? t('近 {n} 条', { n: liveRows.length })
    : t('{n} 项', { n: liveRows.length })

  return (
    <>
      {subscriptionLine ? <div className='usage-pop-sub'>{subscriptionLine}</div> : null}
      {aggregate ? (
        <div className='cd-b1-hero'>
          <div className='cd-b1-hero-top'>
            <span className='cd-b1-label'>{aggregate.label}</span>
          </div>
          <div className='cd-b1-hero-val'>
            <span className='cd-b1-num'>
              {aggregate.unlimited ? t('不限') : creditNumber(aggregate.remaining ?? 0)}
            </span>
            {!aggregate.unlimited && aggregate.unit ? (
              <span className='cd-b1-unit'>{aggregate.unit}</span>
            ) : null}
            {recordRows.length > 0 && (incomeSum > 0 || outSum > 0) ? (
              <span className='cd-b1-net'>
                {incomeSum > 0 ? <span className='is-in'>+{creditNumber(incomeSum)}</span> : null}
                {incomeSum > 0 && outSum > 0 ? <span className='is-sep'>/</span> : null}
                {outSum > 0 ? <span className='is-out'>-{creditNumber(outSum)}</span> : null}
              </span>
            ) : null}
          </div>
        </div>
      ) : null}

      <div className='usage-pop-group'>
        <span>{groupTitle}</span>
        {liveRows.length > 0 ? <span className='cd-group-count'>{groupCountText}</span> : null}
      </div>

      <div className='cd-b1-list'>
        {expiring.count > 0 ? (
          <div className='usage-pop-soon'>
            <span>{expiryText.summary}</span>
            {expiryText.today ? <span>{expiryText.today}</span> : null}
          </div>
        ) : null}
        {liveRows.map((row, index) => (
          <B1RowView key={`${row.rawName}-${index}`} row={row} now={now} />
        ))}
        <SpentFooterSection spentRows={spentRows} spentOpen={spentOpen} now={now} onToggle={onToggleSpent} />
      </div>

      {lastSuccessAt ? (
        <div className='cd-pop-foot'>
          {t('上次成功查询：{time}', { time: shortDateTime(lastSuccessAt, now) || formatTime(lastSuccessAt) })}
        </div>
      ) : null}
    </>
  )
}

/** 方案 B2 弹层主体（按期过期的积分包提供商：按领取 / 发生日期归档的时间轴） */
function CreditTimelineBody({
  liveRows,
  spentRows,
  spentOpen,
  onToggleSpent,
  aggregate,
  subscriptionLine,
  detailLabel,
  expiring,
  expiryText,
  now,
  lastSuccessAt,
}: {
  liveRows: CreditRow[]
  spentRows: CreditRow[]
  spentOpen: boolean
  onToggleSpent: () => void
  aggregate: UsageAggregate | null
  subscriptionLine: string
  detailLabel: string
  expiring: ReturnType<typeof creditExpirySummaryOf>
  expiryText: ReturnType<typeof creditExpiryText>
  now: number
  lastSuccessAt?: number
}) {
  const dateGroups = React.useMemo(() => groupCreditRowsByDate(liveRows), [liveRows])
  const onlyUndated = dateGroups.length === 1 && dateGroups[0].key === 'undated'

  return (
    <>
      {subscriptionLine ? <div className='usage-pop-sub'>{subscriptionLine}</div> : null}
      <div className='cd-b2-header'>
        {aggregate ? (
          <div>
            <div className='cd-b2-label'>{aggregate.label}</div>
            <div className='cd-b2-total'>
              {aggregate.unlimited ? t('不限') : creditNumber(aggregate.remaining ?? 0)}
              {!aggregate.unlimited && aggregate.unit ? <small>{aggregate.unit}</small> : null}
            </div>
          </div>
        ) : (
          <div className='cd-b2-label'>{detailLabel}</div>
        )}
        <div className='cd-b2-meta'>
          {expiring.count > 0 ? (
            <>
              <span className='is-warn'>{expiryText.group || t('即将到期 {count} 份', { count: expiring.count })}</span>
              {expiryText.today ? <span className='is-today'>{expiryText.today}</span> : null}
            </>
          ) : liveRows.length > 0 ? (
            <span>{t('有效 {count} 份', { count: liveRows.length })}</span>
          ) : null}
        </div>
      </div>

      <div className='cd-b2-scroll'>
        {expiring.count > 0 ? (
          <div className='usage-pop-soon'>
            <span>{expiryText.summary}</span>
            {expiryText.today ? <span>{expiryText.today}</span> : null}
          </div>
        ) : null}

        {dateGroups.map(group => (
          <div key={group.key}>
            <div className='cd-b2-day-head'>
              <span className='cd-b2-day-title'>
                {onlyUndated ? detailLabel : group.label}
              </span>
              {group.summaryText ? <span className='cd-b2-day-sum'>{group.summaryText}</span> : null}
            </div>
            <div className='cd-b2-timeline'>
              {group.rows.map((row, index) => (
                <B2TimelineItemView key={`${group.key}-${row.rawName}-${index}`} row={row} now={now} />
              ))}
            </div>
          </div>
        ))}

        <SpentFooterSection spentRows={spentRows} spentOpen={spentOpen} now={now} onToggle={onToggleSpent} />
      </div>

      {lastSuccessAt ? (
        <div className='cd-pop-foot'>
          {t('上次成功查询：{time}', { time: shortDateTime(lastSuccessAt, now) || formatTime(lastSuccessAt) })}
        </div>
      ) : null}
    </>
  )
}

export function CreditDetailButton({
  rows,
  now,
  expiryUnit,
  creditExpirySupported = false,
  subscriptionLine,
  aggregate,
  variant,
  kind,
  title,
  feedback,
  children,
}: {
  rows: CreditRow[]
  now: number
  expiryUnit: string
  creditExpirySupported?: boolean
  subscriptionLine: string
  aggregate: UsageAggregate | null
  variant: 'sum' | 'pool'
  kind: string
  title: string
  feedback?: UsageFeedbackState
  children: React.ReactNode
}) {
  const [open, setOpen] = React.useState(false)
  const [spentOpen, setSpentOpen] = React.useState(false)

  const displayRows = React.useMemo(
    () => filterRedundantAggregateRows(rows, aggregate),
    [rows, aggregate],
  )
  const liveRows = displayRows.filter(row => !row.spent)
  const spentRows = displayRows.filter(row => row.spent)
  const detailLabel = displayRows.length > 0 && displayRows.every(row => row.snapshot)
    ? t('余额详情')
    : t('积分明细')
  const soonRows = liveRows.filter(row => row.expiry !== null)
  const expiring = creditExpirySummaryOf(soonRows.flatMap(row => row.expiry ? [row.expiry] : []), now)
  const expiryText = creditExpiryText(expiring, t, numberText, expiryUnit)
  const hasSumSoon = variant === 'sum' && Boolean(expiryText.badge)
  const soonRatio = hasSumSoon
    ? creditExpiryRatioOf(expiring, aggregate && !aggregate.unlimited ? aggregate.remaining : null, expiryUnit)
    : null
  const soonToday = expiring.todayCount > 0
  const visualSoonPercent = soonRatio === null ? null : Math.max(6, Math.min(100, soonRatio))
  const safePercent = visualSoonPercent === null ? null : Math.max(0, 100 - visualSoonPercent)
  const className = variant === 'pool'
    ? `usage-toggle usage-pool-line ${kind}`
    : hasSumSoon
      ? `usage-toggle usage-toggle-has-soon${visualSoonPercent !== null ? ' has-ratio' : ''} ${kind}`
      : `usage-toggle ${kind}`

  const boxRef = React.useRef<HTMLDivElement | null>(null)
  const attachBox = React.useCallback((node: HTMLDivElement | null) => {
    boxRef.current = node
    if (node) {
      const scroller = node.querySelector('.cd-b1-list, .cd-b2-scroll')
      if (scroller instanceof HTMLElement) scroller.scrollTop = 0
    }
  }, [])

  const initialFocus = React.useCallback(() => boxRef.current ?? null, [])

  React.useLayoutEffect(() => {
    if (!spentOpen) return
    const first = boxRef.current?.querySelector('.usage-pop-spent .cd-b1-row')
    if (first instanceof HTMLElement) first.scrollIntoView({ block: 'nearest' })
  }, [spentOpen])

  const popoverBody = (
    <PopoverContent
      align='center'
      sideOffset={6}
      className={creditExpirySupported ? 'w-[356px]' : 'w-[344px]'}
      initialFocus={initialFocus}
    >
      <div className='cd-pop-shell' ref={attachBox} tabIndex={-1}>
        {creditExpirySupported ? (
          <CreditTimelineBody
            liveRows={liveRows}
            spentRows={spentRows}
            spentOpen={spentOpen}
            onToggleSpent={() => setSpentOpen(value => !value)}
            aggregate={aggregate}
            subscriptionLine={subscriptionLine}
            detailLabel={detailLabel}
            expiring={expiring}
            expiryText={expiryText}
            now={now}
            lastSuccessAt={feedback?.lastSuccessAt}
          />
        ) : (
          <CreditTagListBody
            liveRows={liveRows}
            spentRows={spentRows}
            spentOpen={spentOpen}
            onToggleSpent={() => setSpentOpen(value => !value)}
            aggregate={aggregate}
            subscriptionLine={subscriptionLine}
            detailLabel={detailLabel}
            expiring={expiring}
            expiryText={expiryText}
            now={now}
            lastSuccessAt={feedback?.lastSuccessAt}
          />
        )}
      </div>
    </PopoverContent>
  )

  if (feedback && variant === 'sum') {
    const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
    const isQueued = feedback.phase === 'queued'
    const hasDelta = feedback.flashOk && feedback.settlement?.outcome === 'updated'
      && feedback.settlement.delta !== null && feedback.settlement.delta !== 0
    const fullTitle = feedback.lastSuccessAt
      ? [title, t('上次成功查询：{time}', { time: formatTime(feedback.lastSuccessAt) })].filter(Boolean).join('\n')
      : title
    return (
      <div
        className={cn(
          'uq-pill-shell',
          hasSumSoon && visualSoonPercent !== null && 'has-soon-bar',
          isRunning && 'is-running',
          isQueued && 'is-queued',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
      >
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            render={
              <button
                type='button'
                className='uq-pill-main'
                title={fullTitle}
                aria-label={detailLabel}
              />
            }
          >
            <span className='uq-pill-left'>
              <span className={cn('uq-pill-val', kind)}>{children}</span>
              <UsageDeltaChip feedback={feedback} />
            </span>
            <span className='uq-pill-right'>
              {hasSumSoon && !hasDelta ? (
                <span className={cn('uq-pill-soon', soonToday && 'is-today')}>{expiryText.badge}</span>
              ) : null}
              <UsageInlineRightStatus feedback={feedback} showCaret separator={false} />
            </span>
            {hasSumSoon && visualSoonPercent !== null ? (
              <span className='uq-pill-soon-bar' aria-hidden='true'>
                {safePercent !== null && safePercent > 0 ? (
                  <span className='usage-soon-safe' style={{ width: `${safePercent}%` }} />
                ) : null}
                <span
                  className={cn('usage-soon-risk', soonToday && 'is-today', safePercent === 0 && 'is-full')}
                  style={{ width: `${visualSoonPercent}%` }}
                />
              </span>
            ) : null}
          </PopoverTrigger>
          {popoverBody}
        </Popover>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  if (feedback && variant === 'pool') {
    const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
    return (
      <div
        className={cn(
          'uq-pool-shell',
          isRunning && 'is-running',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
      >
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            render={
              <button
                type='button'
                className='uq-pool-main'
                title={title}
                aria-label={detailLabel}
              />
            }
          >
            {children}
          </PopoverTrigger>
          {popoverBody}
        </Popover>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            size='default'
            variant='ghost'
            type='button'
            className={className}
            title={title}
            aria-label={detailLabel}
          />
        }
      >
        {variant === 'pool' ? children : hasSumSoon ? (
          <span className='usage-soon-body'>
            <span className='usage-soon-head'>
              <span className='val'>{children}</span>
              <span className={`usage-toggle-soon${soonToday ? ' is-today' : ''}`}>{expiryText.badge}</span>
            </span>
            {visualSoonPercent !== null ? (
              <span className='usage-soon-track' aria-hidden='true'>
                {safePercent !== null && safePercent > 0 ? (
                  <span className='usage-soon-safe' style={{ width: `${safePercent}%` }} />
                ) : null}
                <span
                  className={`usage-soon-risk${soonToday ? ' is-today' : ''}${safePercent === 0 ? ' is-full' : ''}`}
                  style={{ width: `${visualSoonPercent}%` }}
                />
              </span>
            ) : null}
          </span>
        ) : <span className='val'>{children}</span>}
        <span className='caret' aria-hidden>▾</span>
      </PopoverTrigger>
      {popoverBody}
    </Popover>
  )
}
