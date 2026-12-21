import * as React from 'react'
import { BadgeDot, Meter, Tooltip, TooltipContent, TooltipTrigger, cn } from '@ui'
import { t } from '../i18n'
import { numberText } from './accounts-shared'
import { exactResetLabel, formatResetCountdown, hasActiveWindowCountdown, type UsageWindowReading } from './accounts-usage-windows-data'
import {
  amountLabel, earliestExpiryOf, foldTitleText, grantExpiryTs, grantTimelineOf, shortDateLabel,
  type SupplementFold, type UsageRowSplit,
} from './accounts-usage-folds-data'
import '../styles/accounts-usage-folds.css'

/**
 * 余额格的折叠件：同名多笔附加读数折成一行「临时积分 · 9 笔 · 最早 303 · 12-08 到期」，
 * 悬停给到期时间轴；「额度详情」弹层里则是总额块 + 同一条时间轴。
 * 规则与判据都在 accounts-usage-folds-data.ts，这里只管长什么样。
 */

function ResetIcon({ size = 9.5 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.75'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='usage-window-reset-ico'
    >
      <path d='M13.5 8a5.5 5.5 0 1 1-1.4-3.65' />
      <path d='M13.5 2.75v2.9h-2.9' />
    </svg>
  )
}

function ClockIcon() {
  return (
    <svg
      width='11'
      height='11'
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.6'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='usage-fold-ico'
    >
      <circle cx='8' cy='8' r='5.6' />
      <path d='M8 4.6V8l2.3 1.6' />
    </svg>
  )
}

function CaretIcon() {
  return (
    <svg
      width='10'
      height='10'
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.8'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='usage-fold-caret'
    >
      <path d='m4 6 4 4 4-4' />
    </svg>
  )
}

function isFullRow(row: UsageWindowReading): boolean {
  return row.unlimited || (row.percent !== null && row.percent >= 100)
}

/** 「最早 N · MM-DD 到期」这段文字；没有额度数字就只说日期 */
function earliestText(hint: { at: number; amount: number | null }, now: number): string {
  const date = shortDateLabel(hint.at, now)
  return hint.amount !== null
    ? t('最早 {amount} · {date} 到期', { amount: amountLabel(hint.amount), date })
    : t('最早 {date} 到期', { date })
}

/**
 * 到期时间轴：每个到期日一行，同一天到期的几笔并排写在右侧；
 * 插件给的顺序本身就是从早到晚时，第一行标「最早」、最后一行标「最晚」。
 * 展示串拆不出金额 / 日期时退回整句列表。
 */
export function UsageGrantTimeline({ rows, compact, now }: { rows: UsageWindowReading[]; compact?: boolean; now: number }) {
  const timeline = grantTimelineOf(rows)
  if (!timeline) {
    return (
      <ul className={cn('usage-tl-fallback', compact && 'is-compact')}>
        {rows.map(row => <li key={row.id} title={row.view}>{row.view}</li>)}
      </ul>
    )
  }
  const soonTs = timeline.ordered ? grantExpiryTs(timeline.groups[0].date, now) : null
  const soon = soonTs !== null && soonTs - now <= 3 * 86_400_000
  return (
    <ol className={cn('usage-timeline', compact && 'is-compact')}>
      {timeline.groups.map((group, index) => {
        const isFirst = timeline.ordered && index === 0
        const isLast = timeline.ordered && index === timeline.groups.length - 1
        return (
          <li key={`${group.date}-${index}`} className={cn('usage-tl-item', isFirst && 'is-earliest', isFirst && soon && 'is-soon', isLast && 'is-latest')}>
            <span className='usage-tl-dot' aria-hidden='true' />
            <span className='usage-tl-date'>
              {t('到期 {date}', { date: group.date })}
              {isFirst ? <span className='usage-tl-tag'>{t('最早')}</span> : null}
              {isLast && !isFirst ? <span className='usage-tl-tag'>{t('最晚')}</span> : null}
            </span>
            <span className='usage-tl-amounts' title={group.rows.map(row => row.view).join(' / ')}>
              <span className='usage-tl-values'>{group.values.join(' · ')}</span>
              {group.unit ? <span className='usage-tl-unit'>{` ${group.unit}`}</span> : null}
              {group.values.length > 1 ? <span className='usage-tl-count'>{t('{count} 笔', { count: group.values.length })}</span> : null}
            </span>
          </li>
        )
      })}
    </ol>
  )
}

/**
 * 标题行右侧的小提示：有到期字段就说「最早 MM-DD 到期」；没有、但能排成时间轴就说「按到期先后」；
 * 展示串拆不出日期（只能整句列出来）时不提示 —— 那时顺序只是插件给的顺序，说「按到期先后」就是编的。
 */
function FoldHeadHint({ fold, split, now, className }: { fold: SupplementFold; split: UsageRowSplit; now: number; className: string }) {
  const hint = earliestExpiryOf(fold, split, now)
  const text = hint
    ? t('最早 {date} 到期', { date: shortDateLabel(hint.at, now) })
    : grantTimelineOf(fold.rows) ? t('按到期先后') : ''
  if (!text) return null
  return <span className={cn(className, hint?.soon && 'warn')}>{text}</span>
}

function FoldBoard({ fold, split, now }: { fold: SupplementFold; split: UsageRowSplit; now: number }) {
  return (
    <div className='usage-fold-board'>
      <div className='usage-fold-board-title'>
        <span>{foldTitleText(fold)}</span>
        <FoldHeadHint fold={fold} split={split} now={now} className='usage-fold-board-hint' />
      </div>
      <UsageGrantTimeline rows={fold.rows} compact now={now} />
      <div className='usage-fold-board-note'>{t('已计入总额')}</div>
    </div>
  )
}

/** 主读数下方的那一行：同名多笔折成一句，悬停看时间轴 */
export function UsageFoldLine({ fold, split, now }: { fold: SupplementFold; split: UsageRowSplit; now: number }) {
  const hint = earliestExpiryOf(fold, split, now)
  return (
    <Tooltip>
      <TooltipTrigger render={<span className='usage-fold-line' />}>
        <ClockIcon />
        <span className='usage-fold-title'>
          {fold.name}
          <span className='usage-fold-sep' aria-hidden='true'>·</span>
          <b>{t('{count} 笔', { count: fold.rows.length })}</b>
        </span>
        {hint ? (
          <>
            <span className='usage-fold-sep' aria-hidden='true'>·</span>
            <span className={cn('usage-fold-earliest', hint.soon && 'warn')}>{earliestText(hint, now)}</span>
          </>
        ) : null}
        <CaretIcon />
      </TooltipTrigger>
      <TooltipContent variant='plain' side='top' sideOffset={6} className='p-2.5'>
        <FoldBoard fold={fold} split={split} now={now} />
      </TooltipContent>
    </Tooltip>
  )
}

/** 被封顶收起的主读数：「+N 个窗口」，悬停列出 */
export function UsageMoreWindows({ rows, now, referenceNow }: { rows: UsageWindowReading[]; now: number; referenceNow?: number }) {
  if (!rows.length) return null
  const observedAt = referenceNow ?? now
  return (
    <Tooltip>
      <TooltipTrigger render={<span className='usage-more' />}>
        <span>{t('+{count} 个窗口', { count: rows.length })}</span>
        <CaretIcon />
      </TooltipTrigger>
      <TooltipContent variant='plain' side='top' sideOffset={6} className='p-2.5'>
        <div className='usage-fold-board'>
          <div className='usage-fold-board-title'>{t('另有 {count} 个窗口', { count: rows.length })}</div>
          <div className='usage-fold-board-rows'>
            {rows.map(row => {
              const reset = hasActiveWindowCountdown(row, observedAt) && row.resetsAt !== null ? formatResetCountdown(row.resetsAt, now) : null
              const exact = row.resetsAt !== null && reset ? exactResetLabel(row.resetsAt) : ''
              return (
                <div key={row.id} className='usage-fold-board-row'>
                  <span className='usage-fold-board-text'>{row.window}</span>
                  <span className={`usage-fold-board-val ${row.tone}`}>{row.percentText || row.view}</span>
                  <span className='usage-fold-board-at'>{reset ? `${reset.short} · ${exact}` : isFullRow(row) ? t('满额') : '—'}</span>
                </div>
              )
            })}
          </div>
        </div>
      </TooltipContent>
    </Tooltip>
  )
}

/** 弹层里的一条读数：名字 / 读数，下面补恢复倒计时或到期时刻 */
export function UsagePopRow({ row, now, referenceNow }: { row: UsageWindowReading; now: number; referenceNow?: number }) {
  const isFull = isFullRow(row)
  const resetAt = hasActiveWindowCountdown(row, referenceNow ?? now) ? row.resetsAt : null
  const value = row.percentText || row.view
  return (
    <div className='usage-window-reset'>
      <div className='usage-window-reset-head'>
        <span title={row.label}>{row.window || t('额度')}</span>
        <span className='usage-window-reset-cluster'>
          <span className={`usage-window-reset-value ${row.tone}`}>{value}</span>
        </span>
      </div>
      {resetAt !== null ? (
        <div className='usage-window-pop-win-time'>
          <span className={`usage-window-pop-cd ${resetAt <= now ? 'muted' : row.tone}`}>
            <ResetIcon size={10} />
            <span>{formatResetCountdown(resetAt, now).verbose}</span>
          </span>
          <time dateTime={new Date(resetAt).toISOString()} className='usage-window-pop-at'>
            {t('预计 {time}', { time: exactResetLabel(resetAt) })}
          </time>
        </div>
      ) : row.expiresAt !== null ? (
        <span className='usage-window-reset-unknown'>
          {row.expiresAmount !== null
            ? t('到 {date} 到期 · 届时减少 {amount}', { date: shortDateLabel(row.expiresAt, now), amount: amountLabel(row.expiresAmount) })
            : t('到 {date} 到期', { date: shortDateLabel(row.expiresAt, now) })}
        </span>
      ) : isFull ? (
        <span className='usage-window-reset-unknown'>{t('当前满额，无需等待恢复')}</span>
      ) : row.aside ? null : (
        <span className='usage-window-reset-unknown'>{t('未返回重置时间')}</span>
      )}
    </div>
  )
}

/** 只有一条主读数时的「总额」块：读数大字 + 进度条 + 到期提示 */
export function UsageHeroReading({ row, statusLabel, statusTone, now }: {
  row: UsageWindowReading
  statusLabel: string
  statusTone: 'ok' | 'warn' | 'muted'
  now: number
}) {
  const soon = row.expiresAt !== null && row.expiresAt - now <= 3 * 86_400_000
  const showMeter = row.percent !== null && !row.unlimited
  const remaining = row.percent === null ? row.view : t('剩余 {percent}%', { percent: numberText(row.percent) })
  return (
    <div className='usage-hero'>
      <div className='usage-hero-head'>
        <span className='usage-hero-label'>{row.window || t('额度')}</span>
        <span className={`usage-window-status ${statusTone}`}>
          <BadgeDot />
          <span>{statusLabel}</span>
        </span>
      </div>
      <div className={`usage-hero-value ${row.tone}`}>{row.percentText || row.view}</div>
      {showMeter ? (
        <Meter
          value={row.percent}
          variant={row.tone === 'warn' ? 'warning' : row.tone === 'muted' ? 'muted' : 'success'}
          className='mt-2'
          trackClassName='h-[5px]'
          indicatorClassName={row.tone === 'ok' ? 'opacity-85' : undefined}
          aria-label={`${row.label} · ${remaining}`}
        />
      ) : null}
      {row.expiresAt !== null ? (
        <div className={cn('usage-hero-note', soon && 'warn')}>
          <ClockIcon />
          <span>
            {row.expiresAmount !== null
              ? t('其中 {amount} 将于 {date} 到期', { amount: amountLabel(row.expiresAmount), date: shortDateLabel(row.expiresAt, now) })
              : t('将于 {date} 到期', { date: shortDateLabel(row.expiresAt, now) })}
          </span>
        </div>
      ) : null}
    </div>
  )
}

/** 弹层里折叠组的那一段：标题 + 到期时间轴 */
export function UsageFoldSection({ fold, split, now }: { fold: SupplementFold; split: UsageRowSplit; now: number }) {
  return (
    <div className='usage-pop-section'>
      <div className='usage-pop-section-head'>
        <span>{foldTitleText(fold)}</span>
        <FoldHeadHint fold={fold} split={split} now={now} className='usage-pop-section-hint' />
      </div>
      <UsageGrantTimeline rows={fold.rows} now={now} />
      <div className='usage-pop-note'>{t('已计入总额')}</div>
    </div>
  )
}
