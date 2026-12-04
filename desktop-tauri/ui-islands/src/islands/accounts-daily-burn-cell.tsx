import * as React from 'react'
import { Badge, Popover, PopoverContent, PopoverTrigger, cn } from '@ui'
import { t } from '../i18n'
import { numberText, type AccountRecord } from './accounts-shared'
import { supportsUsage } from './accounts-domain'
import { usageEntryOf, usageSettlementOf } from './accounts-usage-cache'
import { USAGE_SETTLED_FLASH_MS } from './accounts-usage-feedback'
import {
  dailyBurnOf,
  type DailyBurnSample,
  type DailyBurnSummary,
  type GroupDailyBurnSummary,
} from './accounts-daily-burn'
import { usageUnitLabel } from '../../../ui-shared/usage-readings'
import '../styles/accounts-daily-burn.css'

type UnitsBridge = {
  formatTokens?: (value: unknown) => string
}

function compactBurnText(value: number): string {
  const rounded = Number(value.toFixed(2))
  if (Math.abs(rounded) >= 100_000) {
    const api = (window as unknown as { wbUnits?: UnitsBridge }).wbUnits
    if (api?.formatTokens) return api.formatTokens(rounded)
  }
  return numberText(rounded)
}

function clockText(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) return '--:--'
  const date = new Date(ts)
  if (Number.isNaN(date.getTime())) return '--:--'
  const hh = String(date.getHours()).padStart(2, '0')
  const mm = String(date.getMinutes()).padStart(2, '0')
  return `${hh}:${mm}`
}

function unitTextOf(rawUnit: string, account?: AccountRecord): string {
  const direct = String(rawUnit || '').trim()
  if (direct) return usageUnitLabel(direct, t)
  if (account) {
    const entry = usageEntryOf(account)
    if (entry && typeof entry === 'object' && !Array.isArray(entry)) {
      const fromEntry = String((entry as Record<string, unknown>).unit || '').trim()
      if (fromEntry) return usageUnitLabel(fromEntry, t)
    }
  }
  return ''
}

function sampleLabel(sample: DailyBurnSample): string {
  switch (sample.kind) {
    case 'first': return t('今日首次采样')
    case 'burn': return t('余额下降')
    case 'gain': return t('余额入账')
    case 'reset': return t('套餐到期或重置')
    case 'unchanged': return t('最近一次核对')
  }
}

function sampleDeltaText(sample: DailyBurnSample): { text: string; tone: string } | null {
  if (sample.kind === 'first') return null
  if (sample.kind === 'reset') return { text: t('已跳过该段'), tone: 'is-reset' }
  if (sample.kind === 'unchanged') return { text: t('未变化'), tone: 'is-neutral' }
  if (sample.delta === undefined || !Number.isFinite(sample.delta) || sample.delta === 0) return null
  if (sample.kind === 'gain' || sample.delta > 0) {
    return { text: `+${numberText(Math.abs(sample.delta))}`, tone: 'is-gain' }
  }
  return { text: `-${numberText(Math.abs(sample.delta))}`, tone: 'is-burn' }
}

function DailyBurnPopoverBody({ summary, unit }: { summary: DailyBurnSummary; unit: string }) {
  if (summary.status === 'sampling') {
    const unitSuffix = unit ? ` ${unit}` : ''
    return (
      <div className='dcb-pop'>
        <div className='dcb-pop-head'>
          <div>
            <div className='dcb-pop-k'>{t('今日消耗')}</div>
            <div className='dcb-pop-v is-muted'>{t('采样中')}</div>
          </div>
          <Badge variant='outline' shape='tag'>{t('仅 1 条基准')}</Badge>
        </div>
        <div className='dcb-pop-note'>
          {t('已在 {time} 记录今日首查余额 {value}{unit}，下次刷新余额后即可算出今日消耗。', {
            time: clockText(summary.firstAt),
            value: numberText(summary.firstBalance),
            unit: unitSuffix,
          })}
        </div>
      </div>
    )
  }

  const lowEstimate = summary.resets > 0
  const hasAdded = summary.added > 0
  const hasBurn = summary.used > 0

  return (
    <div className='dcb-pop'>
      <div className='dcb-pop-head'>
        <div>
          <div className='dcb-pop-k'>{t('今日实测消耗')}</div>
          <div className={cn('dcb-pop-v', hasBurn ? 'is-burn' : 'is-zero')}>
            {hasBurn ? `-${numberText(summary.used)}` : '0'}
            {unit ? <small>{unit}</small> : null}
          </div>
        </div>
        {lowEstimate ? (
          <Badge variant='warning' shape='tag'>{t('略偏低')}</Badge>
        ) : hasAdded ? (
          <Badge variant='success' shape='tag'>
            {t('已剔除入账 +{value}', { value: numberText(summary.added) })}
          </Badge>
        ) : null}
      </div>

      <div className='dcb-pop-compare'>
        <div className='dcb-pop-stat'>
          <span className='dcb-pop-stat-k'>{t('今日首查 · {time}', { time: clockText(summary.firstAt) })}</span>
          <span className='dcb-pop-stat-v'>{numberText(summary.firstBalance)}</span>
        </div>
        <span className='dcb-pop-arrow' aria-hidden='true'>→</span>
        <div className='dcb-pop-stat'>
          <span className='dcb-pop-stat-k'>{t('当前剩余 · {time}', { time: clockText(summary.currentAt) })}</span>
          <span className='dcb-pop-stat-v'>{numberText(summary.currentBalance)}</span>
        </div>
      </div>

      {lowEstimate ? (
        <div className='dcb-pop-warn'>
          {t('今日期间发生 {n} 次已用额度回落（套餐到期或重置），该时段消耗无法精算，当前数值略低于实际。', {
            n: summary.resets,
          })}
        </div>
      ) : null}

      {summary.samples.length > 0 ? (
        <>
          <div className='dcb-pop-section-title'>{t('今日余额快照')}</div>
          <div className='dcb-pop-timeline'>
            {summary.samples.map((sample, index) => {
              const delta = sampleDeltaText(sample)
              return (
                <div key={`${sample.at}-${index}`} className='dcb-pop-step'>
                  <span className={cn('dcb-pop-dot', sample.kind !== 'first' && sample.kind !== 'unchanged' && `is-${sample.kind}`)} aria-hidden='true' />
                  <span className='dcb-pop-time'>{clockText(sample.at)}</span>
                  <span className='dcb-pop-label'>{sampleLabel(sample)}</span>
                  {delta ? <span className={cn('dcb-pop-delta', delta.tone)}>{delta.text}</span> : null}
                  <span className='dcb-pop-bal'>{compactBurnText(sample.balance)}</span>
                </div>
              )
            })}
          </div>
        </>
      ) : null}
    </div>
  )
}

export function DailyBurnCell({ account }: { account: AccountRecord }) {
  const [open, setOpen] = React.useState(false)
  const summary = dailyBurnOf(account.id)
  const settlement = usageSettlementOf(account.id)
  const flash = Boolean(
    settlement && settlement.outcome === 'updated'
    && Date.now() - settlement.settledAt < USAGE_SETTLED_FLASH_MS,
  )

  if (!supportsUsage(account) || !summary) {
    return (
      <span className='muted' title={supportsUsage(account) ? t('今日暂无可统计的积分余额采样') : t('该提供商不支持积分消耗统计')}>
        —
      </span>
    )
  }

  const unit = unitTextOf(summary.unit, account)
  const isSampling = summary.status === 'sampling'
  const hasBurn = summary.status === 'normal' && summary.used > 0
  const lowEstimate = summary.resets > 0
  const text = isSampling
    ? t('采样中')
    : hasBurn
      ? `${lowEstimate ? '~' : '-'}${compactBurnText(summary.used)}`
      : '0'

  const title = isSampling
    ? t('今日仅采集 1 次余额，下次刷新后显示消耗（点击查看基准）')
    : lowEstimate
      ? t('今日发生套餐到期或重置，当前数值略偏低（点击查看分段明细）')
      : t('点击查看今日消耗明细')

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <button
            type='button'
            className={cn(
              'dcb-burn-btn',
              hasBurn && 'is-burn',
              !hasBurn && !isSampling && 'is-zero',
              isSampling && 'is-sampling',
              flash && 'is-flash',
            )}
            title={title}
            aria-label={t('今日消耗明细')}
          />
        }
      >
        <span>{text}</span>
        {lowEstimate ? <span className='dcb-low-dot' aria-label={t('略偏低')} /> : null}
      </PopoverTrigger>
      <PopoverContent align='center' sideOffset={6} className='w-[316px]'>
        <DailyBurnPopoverBody summary={summary} unit={unit} />
      </PopoverContent>
    </Popover>
  )
}

export function GroupDailyBurnBadge({ summary }: { summary: GroupDailyBurnSummary }) {
  if (summary.counted <= 0) return null
  const unit = summary.unit && summary.unit !== '积分' && summary.unit !== t('积分')
    ? usageUnitLabel(summary.unit, t)
    : summary.unit ? usageUnitLabel(summary.unit, t) : ''
  const hasBurn = summary.used > 0
  const valueText = hasBurn
    ? `${summary.lowEstimate ? '~' : '-'}${compactBurnText(summary.used)}`
    : '0'
  const titleParts = [
    t('本组今日累计实测消耗（已计入 {counted}/{total} 个账号）', {
      counted: summary.counted,
      total: summary.total,
    }),
  ]
  if (summary.sampling > 0) {
    titleParts.push(t('另有 {n} 个账号正在采样中', { n: summary.sampling }))
  }
  if (summary.lowEstimate) {
    titleParts.push(t('部分账号今日有套餐到期或重置，合计数值略偏低'))
  }
  return (
    <span className={cn('dcb-grp-burn', !hasBurn && 'is-zero')} title={titleParts.join('；')}>
      <span>{unit ? t('今日 {value} {unit}', { value: valueText, unit }) : t('今日 {value}', { value: valueText })}</span>
    </span>
  )
}
