import * as React from 'react'
import { Button } from '@ui'
import { Bar, BarChart, CartesianGrid, ResponsiveContainer, Tooltip, XAxis, YAxis } from 'recharts'
import { t } from '../../i18n'
import { dateTick } from './chart-data'
import { CreditTooltip } from './chart-tooltips'
import { creditDayWindow, formatCredit, type CreditFilterMode, type CreditPoint } from './credit-data'

const tick = { fill: 'var(--text-3)', fontSize: 11, fontFamily: 'var(--font-sans)' }

export function CreditDailyChart({ points, start, end, mode = 'usage', accountLabel, onClear }: {
  points: Map<string, CreditPoint>; start: string; end: string; mode?: CreditFilterMode; accountLabel?: string; onClear: () => void
}) {
  const container = React.useRef<HTMLDivElement>(null)
  const [offset, setOffset] = React.useState(0)
  const { rows, page, pages } = React.useMemo(() => creditDayWindow(start, end, offset, points), [start, end, offset, points])
  const scope = accountLabel ?? t('全部账号')
  const isExpired = mode === 'expired'
  const heading = isExpired ? t('每日过期') : t('每日消耗')
  const barFill = isExpired ? 'var(--chart-tokens)' : 'var(--report-slice-1)'
  const note = accountLabel === undefined
    ? (isExpired ? t('点选账号可查看该账号每天的过期') : t('点选账号可查看该账号每天的消耗'))
    : (isExpired ? t('空白表示未测得过期积分') : t('空白表示未测得消耗，不等于没有使用'))
  return <section className='report-credit-daily' id='report-credit-daily' aria-label={heading}>
    <div className='report-credit-daily-head'>
      <strong>{heading}</strong><span title={scope}>{scope}</span>
      {accountLabel !== undefined && <Button type='button' variant='ghost' size='xs' onClick={onClear}>{t('显示全部')}</Button>}
    </div>
    <div className='report-chart-area' ref={container}>
      <ResponsiveContainer width='100%' height='100%' minWidth={0}>
        <BarChart data={rows} margin={{ top: 12, right: 12, left: 0, bottom: 0 }} aria-label={t('{name}的每日积分消耗', { name: scope })}>
          <CartesianGrid stroke='var(--hairline)' strokeDasharray='3 3' vertical={false} />
          <XAxis dataKey='date' tickFormatter={dateTick} tick={tick} tickLine={false} axisLine={false} minTickGap={20} interval='preserveStartEnd' />
          <YAxis tickFormatter={formatCredit} tick={tick} tickLine={false} axisLine={false} width='auto' tickMargin={8} />
          <Tooltip cursor={{ fill: 'var(--surface-2)' }} isAnimationActive={false} filterNull={false}
            wrapperStyle={{ pointerEvents: 'none' }} content={props => <CreditTooltip {...props} container={container} row={rows.find(row => row.date === props.label)} mode={mode} />} />
          <Bar dataKey='value' name={t('积分')} fill={barFill} fillOpacity={0.85} radius={[3, 3, 0, 0]} maxBarSize={36} isAnimationActive={false} />
        </BarChart>
      </ResponsiveContainer>
    </div>
    {pages > 1 && <div className='report-credit-pager'>
      <Button type='button' variant='outline' size='xs' disabled={page + 1 >= pages} onClick={() => setOffset(page + 1)}>{t('上一页')}</Button>
      <span>{rows[0].date} — {rows[rows.length - 1].date}</span>
      <Button type='button' variant='outline' size='xs' disabled={page === 0} onClick={() => setOffset(page - 1)}>{t('下一页')}</Button>
    </div>}
    <p className='report-credit-note'>{note}</p>
  </section>
}
