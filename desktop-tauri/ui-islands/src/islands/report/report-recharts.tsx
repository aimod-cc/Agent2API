import * as React from 'react'
import { Empty } from '@ui'
import {
  Bar, CartesianGrid, Cell, ComposedChart, LabelList, Line, LineChart, Pie, PieChart,
  ReferenceLine, ResponsiveContainer, Tooltip as RechartsTooltip, XAxis, YAxis,
} from 'recharts'
import { axisText, formatInt, formatPercent, formatSpeedRate, formatTokens, formatUsagePercent, hourText, type DonutDatum, type DonutView, type StatsDay, type StatsHour } from '../report-charts'
import { t } from '../../i18n'
import { cacheTrendData, chartAxis, dailyModelLegend, dailyTrendData, dateTick } from './chart-data'
import { LINE_LABEL_GAP, renderDonutLabel, renderPointLabel } from './chart-labels'
import { useWidth } from './use-width'
import { CacheTooltip, DailyTooltip, DonutTooltip } from './chart-tooltips'
import { CompactValue } from './compact-value'

const tickStyle = { fill: 'var(--text-3)', fontSize: 11, fontFamily: 'var(--font-sans)' }
const rateColor = 'var(--chart-cache-trend)'
const tokenColor = 'var(--chart-tokens)'
const speedColor = 'var(--chart-speed)'
const gridColor = 'var(--hairline)'

export type CacheTrendVisibility = { rate: boolean; tokens: boolean; speed: boolean }
const DEFAULT_CACHE_VISIBILITY: CacheTrendVisibility = { rate: true, tokens: true, speed: true }

function formatSpeedTick(value: number, max: number): string {
  if (value === 0) return '0'
  const numberText = max < 4 ? String(Number(value.toFixed(1))) : String(Math.round(value))
  return `${numberText} tok/s`
}

export const UsageDonut = React.memo(function UsageDonut({ view, ariaLabel, itemLabel }: { view: DonutView; ariaLabel: string; itemLabel?: string }) {
  const container = React.useRef<HTMLDivElement>(null)
  const [highlighted, setHighlighted] = React.useState<DonutDatum | null>(null)
  const selected = highlighted && view.rows.concat(view.data).find(row => row.key === highlighted.key)
  const highlightKey = selected ? view.data.find(row => row.key === selected.key || row.members?.some(item => item.key === selected.key))?.key : null
  const other = view.data.find(row => row.members)
  return <div className='donut-layout'>
    <div className='donut-column'>
      <div className='donut-wrap' ref={container}>
        <ResponsiveContainer width='100%' height='100%' minWidth={0}>
          <PieChart aria-label={ariaLabel}>
            <Pie data={view.data} dataKey='tokens' nameKey='name' innerRadius='66%' outerRadius='92%'
              paddingAngle={0} stroke='var(--ui-card)' strokeWidth={1.5}
              label={renderDonutLabel} labelLine={false} isAnimationActive={false}
              onMouseEnter={(_, index) => setHighlighted(view.data[index])} onMouseLeave={() => setHighlighted(null)}>
              {view.data.map(row => <Cell key={row.key} fill={row.fill} fillOpacity={!highlightKey || row.key === highlightKey ? 1 : 0.28} />)}
            </Pie>
            <RechartsTooltip isAnimationActive={false} content={props => <DonutTooltip {...props} container={container} />} />
          </PieChart>
        </ResponsiveContainer>
        <div className='donut-center'>
          <div className='donut-center-label' title={selected?.name}>{selected?.name || t('总 Token')}</div>
          <div className='donut-center-value'><CompactValue value={selected ? selected.tokens : view.total} /></div>
          <div className='donut-center-label'>{selected ? formatUsagePercent(selected.percentage) : t('全部用量')}</div>
        </div>
      </div>
      {other ? <p className='donut-caption'>{t('其他 {pct} · {n} 项，仅在饼图合并', { pct: formatUsagePercent(other.percentage), n: formatInt(other.members?.length || 0) })}</p> : null}
    </div>
    <div className='donut-legend'>
      <div className='donut-legend-head'><span>{itemLabel || t('名称')}</span><span>{t('Token')}</span><span>{t('占比')}</span></div>
      <div className='donut-legend-scroll' role='list' aria-label={ariaLabel}>
        {view.rows.map(row => <div className='donut-legend-row' key={row.key} role='listitem' tabIndex={0}
          data-highlighted={selected?.key === row.key ? '' : undefined} data-tip={row.tip}
          onMouseEnter={() => setHighlighted(row)} onMouseLeave={() => setHighlighted(null)}
          onFocus={() => setHighlighted(row)} onBlur={() => setHighlighted(null)}>
          <span className='donut-legend-name' title={row.name}>
            <span className='donut-dot' style={{ background: row.fill }} />
            <span className='donut-legend-label'>{row.name}</span>
            {row.mergedSources ? <span className='report-merged-count'>+{row.mergedSources.length - 1}</span> : null}
          </span>
          <span className='donut-legend-tokens' title={formatInt(row.tokens)}>{formatTokens(row.tokens)}</span>
          <span className='donut-legend-percent'>{formatUsagePercent(row.percentage)}</span>
        </div>)}
      </div>
    </div>
  </div>
})

export const CacheTrendChart = React.memo(function CacheTrendChart({ series, colors, visible = DEFAULT_CACHE_VISIBILITY }: {
  series: StatsHour[]; colors: Map<string, string>; visible?: CacheTrendVisibility
}) {
  const { ref: container, width } = useWidth()
  const rows = React.useMemo(() => cacheTrendData(series, colors), [series, colors])
  const rateAxis = chartAxis(rows.reduce((peak, row) => Math.max(peak, row.rate ?? 0), 0), 1)
  const tokenAxis = chartAxis(rows.reduce((peak, row) => Math.max(peak, row.totalTokens ?? 0), 0))
  const speedPeak = rows.reduce((peak, row) => Math.max(peak, row.tokensPerSec ?? 0), 0)
  const hasSpeedData = speedPeak > 0
  const speedAxis = chartAxis(speedPeak)

  const showRate = visible.rate
  const showTokens = visible.tokens
  const showSpeedLine = visible.speed && hasSpeedData
  const showSpeedAxis = visible.speed && (hasSpeedData || (!showRate && !showTokens))
  const axisWidth = (showRate ? 52 : 0) + (showTokens ? 68 : 0) + (showSpeedAxis ? 72 : 0) + 12

  // 三条折线共用抽稀步长：绘图区宽度扣掉当前显示的纵轴刻度带，再按每 46px 一个标签定步长。
  // 当速度线与命中率 / Token 同屏显示时，速度标签按半步长错峰摆放，减少同列数字重叠。
  const { labels, speedLabels } = React.useMemo(() => {
    const used = rows.flatMap((row, index) => (row.used ? [index] : []))
    const speedUsed = rows.flatMap((row, index) => (row.tokensPerSec !== null ? [index] : []))
    const plot = Math.max(width - axisWidth, 120)
    const stride = Math.max(1, Math.ceil(((rows.length - 1) * LINE_LABEL_GAP) / plot))
    const speedStride = Math.max(stride, Math.ceil(((rows.length - 1) * (LINE_LABEL_GAP + 14)) / plot))
    const stagger = (showRate || showTokens) && speedStride >= 2 ? Math.floor(speedStride / 2) : 0
    return {
      labels: {
        first: used[0] ?? -1,
        last: used[used.length - 1] ?? -1,
        stride,
      },
      speedLabels: {
        first: speedUsed[0] ?? -1,
        last: speedUsed[speedUsed.length - 1] ?? -1,
        stride: speedStride,
        offset: stagger,
      },
    }
  }, [rows, width, axisWidth, showRate, showTokens])

  if (!rows.some(row => row.used || row.tokensPerSec !== null)) {
    return <div className='report-chart-empty'><Empty>{t('暂无缓存趋势数据')}</Empty></div>
  }
  return <div className='report-chart-area' ref={container}>
    <ResponsiveContainer width='100%' height='100%' minWidth={0}>
      <LineChart data={rows} margin={{ top: 28, right: 0, left: 0, bottom: 0 }} aria-label={t('近 24 小时缓存命中率、总 Token 与输出速度趋势')}>
        <CartesianGrid stroke={gridColor} vertical={false} />
        <XAxis dataKey='hour' tickFormatter={hourText} tick={tickStyle} tickLine={false} axisLine={false}
          minTickGap={32} interval='preserveStartEnd' height={32} tickMargin={12} />
        {showRate ? (
          <YAxis yAxisId='rate' domain={[0, rateAxis.max]} ticks={rateAxis.ticks} allowDataOverflow
            tickFormatter={value => `${Math.round(value * 100)}%`} tick={{ ...tickStyle, fill: rateColor }} tickLine={false}
            axisLine={false} width={52} tickMargin={8} />
        ) : null}
        {showTokens ? (
          <YAxis yAxisId='tokens' orientation='right' domain={[0, tokenAxis.max]} ticks={tokenAxis.ticks}
            allowDataOverflow tickFormatter={value => axisText(value, tokenAxis.max)}
            tick={showSpeedAxis ? { ...tickStyle, fill: tokenColor } : tickStyle}
            tickLine={false} axisLine={false} width={68} tickMargin={8} />
        ) : null}
        {showSpeedAxis ? (
          <YAxis yAxisId='speed' orientation='right' domain={[0, speedAxis.max]} ticks={speedAxis.ticks}
            allowDataOverflow tickFormatter={value => formatSpeedTick(value, speedAxis.max)}
            tick={{ ...tickStyle, fill: speedColor }} tickLine={false}
            axisLine={false} width={72} tickMargin={8} />
        ) : null}
        <RechartsTooltip cursor={{ stroke: 'var(--ui-border-strong)' }} isAnimationActive={false} filterNull={false}
          wrapperStyle={{ pointerEvents: 'none' }} content={props => <CacheTooltip {...props} container={container} />} />
        {showRate ? (
          <Line yAxisId='rate' type='monotone' dataKey='rate' name={t('缓存命中率')} stroke={rateColor} strokeWidth={2}
            connectNulls={false} dot={{ r: 2, fill: rateColor, strokeWidth: 0 }}
            activeDot={{ r: 4, strokeWidth: 3, stroke: 'var(--ui-card)' }} isAnimationActive={false}>
            <LabelList dataKey='rate' content={props => renderPointLabel(props, {
              ...labels, fill: rateColor, place: 'below', flipUnder: rateAxis.max / 12, format: formatPercent,
            })} />
          </Line>
        ) : null}
        {showTokens ? (
          <Line yAxisId='tokens' type='monotone' dataKey='totalTokens' name={t('总 Token')} stroke={tokenColor} strokeWidth={2}
            connectNulls={false} dot={{ r: 2, fill: tokenColor, strokeWidth: 0 }}
            activeDot={{ r: 4, strokeWidth: 3, stroke: 'var(--ui-card)' }} isAnimationActive={false}>
            <LabelList dataKey='totalTokens' content={props => renderPointLabel(props, {
              ...labels, fill: tokenColor, place: 'above', format: formatTokens,
            })} />
          </Line>
        ) : null}
        {showSpeedLine ? (
          <Line yAxisId='speed' type='monotone' dataKey='tokensPerSec' name={t('输出速度')} stroke={speedColor} strokeWidth={2}
            connectNulls={false} dot={{ r: 2, fill: speedColor, strokeWidth: 0 }}
            activeDot={{ r: 4, strokeWidth: 3, stroke: 'var(--ui-card)' }} isAnimationActive={false}>
            <LabelList dataKey='tokensPerSec' content={props => renderPointLabel(props, {
              ...speedLabels, fill: speedColor, place: 'above', format: formatSpeedRate,
            })} />
          </Line>
        ) : null}
      </LineChart>
    </ResponsiveContainer>
  </div>
})

export const DailyTrendChart = React.memo(function DailyTrendChart({ series, colors, metric = 'tokens', type = 'bar', unknownLabel = t('未知模型'), breakdownLabel = t('模型分布') }: {
  series: StatsDay[]; colors: Map<string, string>; metric?: 'tokens' | 'requests'; type?: 'bar' | 'line'; unknownLabel?: string; breakdownLabel?: string
}) {
  const container = React.useRef<HTMLDivElement>(null)
  const rows = React.useMemo(() => dailyTrendData(series, colors, unknownLabel, metric), [series, colors, unknownLabel, metric])
  const legend = React.useMemo(() => dailyModelLegend(rows, colors), [rows, colors])
  const maxSegments = rows.reduce((max, row) => Math.max(max, row.segments.length), 0)
  const axis = chartAxis(rows.reduce((peak, row) => Math.max(peak, row.total), 0))
  const average = rows.reduce((sum, row) => sum + row.total, 0) / Math.max(rows.length, 1)
  if (!rows.length) return <Empty>{t('暂无趋势数据')}</Empty>
  if (!rows.some(row => row.total > 0)) return <div className='report-chart-empty'><Empty>{t('所选范围内暂无请求')}</Empty></div>
  return <>
    <div className='report-chart-area' ref={container}>
      <ResponsiveContainer width='100%' height='100%' minWidth={0}>
        <ComposedChart data={rows} margin={{ top: 16, right: 12, left: 0, bottom: 0 }}
          aria-label={metric === 'requests' ? t('按天请求趋势') : t('按天 Token 趋势')}>
          <CartesianGrid stroke={gridColor} vertical={false} />
          <XAxis dataKey='date' tickFormatter={dateTick} tick={tickStyle} tickLine={false} axisLine={false}
            minTickGap={40} interval='preserveStartEnd' height={32} tickMargin={12} />
          <YAxis domain={[0, axis.max]} ticks={axis.ticks} allowDataOverflow
            tickFormatter={value => metric === 'requests' ? formatInt(value) : axisText(value, axis.max)} tick={tickStyle}
            tickLine={false} axisLine={false} width={64} tickMargin={8} />
          <ReferenceLine y={average} stroke='var(--report-average)' strokeDasharray='4 4' />
          <RechartsTooltip cursor={type === 'bar' ? { fill: 'var(--ui-surface-2)', opacity: 0.65 } : { stroke: 'var(--ui-border-strong)' }}
            isAnimationActive={false} filterNull={false} wrapperStyle={{ pointerEvents: 'none' }}
            content={props => <DailyTooltip {...props} container={container} metric={metric} breakdownLabel={breakdownLabel} />} />
          {type === 'bar' ? Array.from({ length: maxSegments }, (_, index) => (
            <Bar key={`slot${index}`} dataKey={`slot${index}`} stackId='tokens' maxBarSize={30} isAnimationActive={false}>
              {rows.map((row, dayIndex) => <Cell key={`${dayIndex}-${row.date}`} fill={row.segments[index]?.fill || 'transparent'} />)}
            </Bar>
          )) : <Line dataKey='total' type='monotone' stroke='var(--primary)' strokeWidth={2.5}
            dot={rows.length === 1 ? { r: 4 } : false} activeDot={{ r: 4, strokeWidth: 3, stroke: 'var(--ui-card)' }} isAnimationActive={false} />}
        </ComposedChart>
      </ResponsiveContainer>
    </div>
    <div className='report-chart-footer'>
      <div className='report-model-legend'>
        {type === 'bar' ? legend.slice(0, 5).map(row => <span className='report-model-legend-item' title={row.name} key={row.name}>
          <span className='report-model-legend-dot' style={{ background: row.fill }} /><span className='report-model-legend-name'>{row.name}</span>
        </span>) : <span className='report-model-legend-item'><span className='report-model-legend-dot' style={{ background: 'var(--primary)' }} />{t('合计')}</span>}
        {type === 'bar' && legend.length > 5 ? <span>{t('另 {n} 项', { n: formatInt(legend.length - 5) })}</span> : null}
        <span className='report-model-legend-item'><i className='report-average-swatch' />{t('日均')}</span>
      </div>
      <span>{t('悬停查看完整读数与分项')}</span>
    </div>
  </>
})
