import * as React from 'react'
import { Card, CardContent, CardHeader, CardTitle, Meter, MetricCard, MetricGrid, MetricLabel, MetricValue } from '@ui'
import { cacheRateCells, formatInt, formatPercent, formatSpeedRate, formatTokens, type StatsHour, type StatsSummary } from '../report-charts'
import { CacheTrendChart, type CacheTrendVisibility } from './report-recharts'
import { amount, sumUsage } from './usage-data'
import { t } from '../../i18n'

const TIP_CACHE = t('命中率 = 缓存读取 Token / 输入 Token（promptTokens）。窗口越短越贴近「此刻」：上游把缓存读取与输入分开上报时，该比值合法地可能超过 100%，此处不夹取值、如实展示。')
const TIP_CACHE_TREND = `${TIP_CACHE} ${t('输出速度（tok/s）仅统计成功的流式请求，按累计有效输出 Token ÷ 生成时长计算，不含非流式、过短输出与缓冲突发。')}`

function cacheMeterVariant(rate: number | null): 'success' | 'warning' | 'destructive' | 'muted' {
  if (rate === null) return 'muted'
  if (rate >= 0.8) return 'success'
  if (rate >= 0.4) return 'warning'
  return 'destructive'
}

export const CacheWindows = React.memo(function CacheWindows({ summary, loading }: { summary: StatsSummary | null; loading: React.ReactNode }) {
  return <Card render={<section />} className='report-card report-cache-windows'>
    <CardHeader className='report-card-header'><CardTitle>{t('缓存命中率')}</CardTitle><span className='tip-q' data-tip={TIP_CACHE} /></CardHeader>
    <CardContent className='report-cache-window-content'>
      <MetricGrid className='report-cache-window-grid' id='report-cache-rates'>
        {summary ? cacheRateCells(summary.cacheRates).map(cell => {
          const meterValue = cell.rate === null ? null : Math.min(100, Math.max(0, cell.rate * 100))
          return <MetricCard className='report-cache-window' key={cell.key}>
            <MetricLabel>{cell.label}</MetricLabel>
            <MetricValue data-empty={!cell.hasInput || undefined}>{cell.value.endsWith('%') ? <>{cell.value.slice(0, -1)}<small>%</small></> : cell.value}</MetricValue>
            <div className='report-cache-meter-wrap'>
              <Meter value={meterValue} variant={cacheMeterVariant(cell.rate)} aria-label={`${cell.label} ${cell.value}`} />
            </div>
            <div className='report-cache-window-reading'>{cell.sub}</div>
          </MetricCard>
        }) : loading}
      </MetricGrid>
    </CardContent>
  </Card>
})

export const CacheTrendPanel = React.memo(function CacheTrendPanel({ summary, loading, colors }: { summary: StatsSummary | null; loading: React.ReactNode; colors: Map<string, string> }) {
  const [visible, setVisible] = React.useState<CacheTrendVisibility>({ rate: true, tokens: true, speed: true })
  const toggleLine = React.useCallback((key: keyof CacheTrendVisibility) => {
    setVisible(current => {
      const next = { ...current, [key]: !current[key] }
      // 至少保留一条折线可见，避免误点成空白图
      if (!next.rate && !next.tokens && !next.speed) return current
      return next
    })
  }, [])
  const hours: StatsHour[] = summary?.cacheTrend24h || []
  const latest = hours[hours.length - 1]
  const totals = sumUsage(hours.map(hour => ({ ...hour, promptTokens: hour.inputTokens, cacheReadTokens: hour.hitTokens })))
  const input = amount(totals.promptTokens)
  const cached = amount(totals.cacheReadTokens)
  const hasRequests = hours.every(hour => typeof hour.requests === 'number')
  const totalSpeedTokens = hours.reduce((sum, hour) => sum + amount(hour.speedDecodeTokens), 0)
  const totalSpeedMs = hours.reduce((sum, hour) => sum + amount(hour.speedDecodeMs), 0)
  const avgSpeed = totalSpeedTokens > 0 && totalSpeedMs > 0 ? (totalSpeedTokens * 1000) / totalSpeedMs : null
  const cells = [
    { label: t('最近整点命中率'), value: latest?.inputTokens ? formatPercent(latest.rate) : '—' },
    { label: t('24 小时整体命中率'), value: input ? formatPercent(cached / input) : '—' },
    { label: t('24 小时总用量'), value: `${formatTokens(totals.totalTokens)} Token` },
    { label: t('24 小时请求数'), value: hasRequests ? formatInt(totals.requests) : '—' },
    { label: t('24 小时平均速度'), value: formatSpeedRate(avgSpeed) },
  ]
  return <Card render={<section />} className='report-card report-cache-card'>
    <CardHeader className='report-card-header'><CardTitle>{t('近 24 小时缓存命中率趋势')}</CardTitle>
      <span className='tip-q' data-tip={TIP_CACHE_TREND} /><span className='report-card-meta ml-auto'>{t('按本地整点统计')}</span>
    </CardHeader>
    <CardContent className='report-card-content'>
      {summary ? <div className='report-cache-inline-stats'>{cells.map(cell => <div key={cell.label}><span>{cell.label}</span><strong>{cell.value}</strong></div>)}</div> : null}
      <div className='chart-wrap' id='report-cache-trend'>{summary ? <CacheTrendChart series={hours} colors={colors} visible={visible} /> : loading}</div>
      <div className='report-chart-footer'>
        <div className='report-cache-legend'>
          <button type='button' className='report-cache-legend-btn' aria-pressed={visible.rate}
            title={t('点击切换显示或隐藏')} onClick={() => toggleLine('rate')}>
            <i className='report-rate-swatch' />{t('缓存命中率')} · {t('左轴')}
          </button>
          <button type='button' className='report-cache-legend-btn' aria-pressed={visible.tokens}
            title={t('点击切换显示或隐藏')} onClick={() => toggleLine('tokens')}>
            <i className='report-token-swatch' />{t('总 Token')} · {t('右轴')}
          </button>
          <button type='button' className='report-cache-legend-btn' aria-pressed={visible.speed}
            title={t('点击切换显示或隐藏')} onClick={() => toggleLine('speed')}>
            <i className='report-speed-swatch' />{t('输出速度')} · {t('右轴')}
          </button>
        </div>
        <span>{t('悬停查看完整读数与分项')}</span>
      </div>
    </CardContent>
  </Card>
})
