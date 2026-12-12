import * as React from 'react'
import { Card, CardHeader, CardTitle, Empty, SegmentedControl, type SegmentedControlOption } from '@ui'
import { formatInt, formatTokens, type StatsSummary } from '../report-charts'
import { formatCost, usePricingDisplay } from '../model-pricing'
import { t } from '../../i18n'
import {
  buildMonthlyMatrix,
  buildPowertoolsGrid,
  buildWeeklyMatrix,
  formatMonthCellText,
  readHeatmapGranularity,
  readHeatmapMetric,
  saveHeatmapGranularity,
  saveHeatmapMetric,
  type HeatmapCell,
  type HeatmapGranularity,
  type HeatmapMetric,
} from './activity-heatmap-model'

const METRIC_OPTIONS: readonly SegmentedControlOption<HeatmapMetric>[] = [
  { value: 'tokens', label: 'Token' },
  { value: 'requests', label: t('请求') },
  { value: 'cost', label: t('费用') },
]

const GRANULARITY_OPTIONS: readonly SegmentedControlOption<HeatmapGranularity>[] = [
  { value: 'auto', label: t('跟随筛选') },
  { value: 'day', label: t('按天(1年)') },
  { value: 'week', label: t('按周') },
  { value: 'month', label: t('按月') },
]

const MONTH_LABELS = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].map(m => t('{m}月', { m }))

type HoveredTip = {
  cell: HeatmapCell
  x: number
  y: number
}

export const ActivityPanel = React.memo(function ActivityPanel({ summary, loading }: { summary: StatsSummary | null; loading: React.ReactNode }) {
  const pricing = usePricingDisplay()
  const [metric, setMetric] = React.useState<HeatmapMetric>(() => readHeatmapMetric())
  const [granularity, setGranularity] = React.useState<HeatmapGranularity>(() => readHeatmapGranularity())
  const [hovered, setHovered] = React.useState<HoveredTip | null>(null)

  const changeMetric = React.useCallback((next: HeatmapMetric) => {
    setMetric(next)
    saveHeatmapMetric(next)
  }, [])

  const changeGranularity = React.useCallback((next: HeatmapGranularity) => {
    setGranularity(next)
    saveHeatmapGranularity(next)
  }, [])

  const grid = React.useMemo(
    () => (granularity === 'auto' || granularity === 'day'
      ? buildPowertoolsGrid(summary, granularity, metric)
      : null),
    [summary, granularity, metric],
  )
  const weeklyRows = React.useMemo(
    () => (granularity === 'week' ? buildWeeklyMatrix(summary, metric) : []),
    [summary, granularity, metric],
  )
  const monthlyRows = React.useMemo(
    () => (granularity === 'month' ? buildMonthlyMatrix(summary, metric) : []),
    [summary, granularity, metric],
  )

  const streak = Number(summary?.overview?.streak) || 0
  const subtitle = React.useMemo(() => {
    if (granularity === 'week') {
      if (weeklyRows.length >= 2) {
        return t('按周聚合 · {from} – {to}', { from: weeklyRows[0].year, to: weeklyRows[weeklyRows.length - 1].year })
      }
      return weeklyRows.length === 1 ? t('按周聚合 · {year} 年', { year: weeklyRows[0].year }) : t('按周聚合')
    }
    if (granularity === 'month') {
      if (monthlyRows.length >= 2) {
        return t('按月聚合 · {from} – {to}', { from: monthlyRows[0].year, to: monthlyRows[monthlyRows.length - 1].year })
      }
      return monthlyRows.length === 1 ? t('按月聚合 · {year} 年', { year: monthlyRows[0].year }) : t('按月聚合')
    }
    return grid?.subtitle || t('近 1 年 · 按天')
  }, [granularity, weeklyRows, monthlyRows, grid?.subtitle])

  const bindHover = (cell: HeatmapCell) => ({
    onMouseEnter: (event: React.MouseEvent<HTMLButtonElement>) =>
      setHovered({ cell, x: event.clientX, y: event.clientY }),
    onMouseMove: (event: React.MouseEvent<HTMLButtonElement>) =>
      setHovered({ cell, x: event.clientX, y: event.clientY }),
    onMouseLeave: () => setHovered(null),
    onFocus: (event: React.FocusEvent<HTMLButtonElement>) => {
      const rect = event.currentTarget.getBoundingClientRect()
      setHovered({ cell, x: rect.left + rect.width / 2, y: rect.top })
    },
    onBlur: () => setHovered(null),
  })

  return (
    <Card render={<section />} className='report-card report-activity-card'>
      <CardHeader className='report-hm-header'>
        <div className='report-hm-title-wrap'>
          <CardTitle>{t('用量热力图')}</CardTitle>
          <span className='report-card-meta'>{subtitle}</span>
          {summary ? (
            <span className='report-hm-summary'>
              <span>{t('连续活跃')} <strong>{formatInt(streak)}</strong> {t('天')}</span>
            </span>
          ) : null}
        </div>

        <div className='report-hm-controls'>
          <SegmentedControl<HeatmapGranularity>
            options={GRANULARITY_OPTIONS}
            value={granularity}
            onValueChange={changeGranularity}
            aria-label={t('热力图统计口径')}
          />
          <SegmentedControl<HeatmapMetric>
            options={METRIC_OPTIONS}
            value={metric}
            onValueChange={changeMetric}
            aria-label={t('热力图指标')}
          />
        </div>
      </CardHeader>

      <div className='report-hm-body' id='report-heatmap'>
        {!summary ? loading : (
          <div className='report-hm-scroll'>
            {granularity === 'week' ? (
              weeklyRows.length ? (
                <div className='report-hm-week-board'>
                  {weeklyRows.map(row => (
                    <div className='report-hm-week-row' key={row.year}>
                      <span className='report-hm-week-year'>{row.year}</span>
                      <div className='report-hm-week-cells'>
                        {row.cells.map(cell => (
                          <button
                            key={cell.key}
                            type='button'
                            className='report-hm-week-cell'
                            data-level={cell.level}
                            data-future={cell.future ? 'true' : undefined}
                            aria-label={cell.label}
                            {...(cell.future ? {} : bindHover(cell))}
                          />
                        ))}
                      </div>
                    </div>
                  ))}
                  <div className='report-hm-week-axis' aria-hidden='true'>
                    <span />
                    <div className='report-hm-week-axis-labels'>
                      <span>{t('第 1 周（1月）')}</span>
                      <span>{t('第 13 周（4月）')}</span>
                      <span>{t('第 26 周（7月）')}</span>
                      <span>{t('第 39 周（10月）')}</span>
                      <span>{t('第 52 周（12月）')}</span>
                    </div>
                  </div>
                </div>
              ) : <Empty>{t('暂无热力图数据')}</Empty>
            ) : granularity === 'month' ? (
              monthlyRows.length ? (
                <div className='report-hm-month-board'>
                  <div className='report-hm-month-head' aria-hidden='true'>
                    <span />
                    {MONTH_LABELS.map(label => <span key={label}>{label}</span>)}
                  </div>
                  {monthlyRows.map(row => (
                    <div className='report-hm-month-row' key={row.year}>
                      <span className='report-hm-month-year'>{row.year}</span>
                      {row.cells.map(cell => (
                        <button
                          key={cell.key}
                          type='button'
                          className='report-hm-month-cell'
                          data-level={cell.level}
                          data-future={cell.future ? 'true' : undefined}
                          aria-label={cell.label}
                          {...(cell.future ? {} : bindHover(cell))}
                        >
                          {cell.future ? '' : formatMonthCellText(metric, cell, pricing.currency, pricing.exchangeRate)}
                        </button>
                      ))}
                    </div>
                  ))}
                </div>
              ) : <Empty>{t('暂无热力图数据')}</Empty>
            ) : grid ? (
              <div className='report-hm-pt-wrap'>
                <div
                  className='report-hm-pt-grid'
                  style={{ gridTemplateColumns: `repeat(${Math.max(1, Math.ceil(grid.cells.length / 7))}, minmax(0, 1fr))` }}
                  role='grid'
                  aria-label={t('用量热力图')}
                >
                  {grid.cells.map(cell => (
                    cell.pad ? (
                      <span key={cell.key} className='report-hm-pt-cell' data-empty='true' aria-hidden='true' />
                    ) : (
                      <button
                        key={cell.key}
                        type='button'
                        className='report-hm-pt-cell'
                        data-level={cell.level}
                        aria-label={cell.label}
                        {...bindHover(cell)}
                      />
                    )
                  ))}
                </div>
                <div className='report-hm-pt-axis' aria-hidden='true'>
                  {grid.ticks.map((tick, idx) => <span key={idx}>{tick}</span>)}
                </div>
              </div>
            ) : <Empty>{t('暂无热力图数据')}</Empty>}
          </div>
        )}

        {hovered ? (
          <div
            className='report-hm-tooltip'
            style={{
              left: `min(${Math.round(hovered.x + 14)}px, calc(100vw - 236px))`,
              top: `max(10px, ${Math.round(hovered.y - 78)}px)`,
            }}
          >
            <div className='report-hm-tooltip-title'>{hovered.cell.label}</div>
            {hovered.cell.requests > 0 ? (
              <div className='report-hm-tooltip-metrics'>
                <span data-active={metric === 'tokens' ? 'true' : undefined}>
                  {t('Token：{value}', { value: formatTokens(hovered.cell.tokens) })}
                </span>
                <span data-active={metric === 'requests' ? 'true' : undefined}>
                  {t('请求：{n} 次', { n: formatInt(hovered.cell.requests) })}
                </span>
                <span data-active={metric === 'cost' ? 'true' : undefined}>
                  {t('费用：{cost}', { cost: formatCost(hovered.cell.costUsd, pricing.currency, pricing.exchangeRate) })}
                </span>
              </div>
            ) : (
              <div className='report-hm-tooltip-metrics'>
                <span>{t('无请求')}</span>
              </div>
            )}
          </div>
        ) : null}
      </div>
    </Card>
  )
})
