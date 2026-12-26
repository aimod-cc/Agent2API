import * as React from 'react'
import { Badge, Card, CardContent, CardHeader, CardTitle, Empty, Meter, SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@ui'
import { t } from '../../i18n'
import { dateTick } from './chart-data'
import { CreditDailyChart } from './credit-daily-chart'
import {
  creditAccountShortLabel,
  creditByDay,
  creditDayStats,
  formatCredit,
  projectCreditAccounts,
  type CreditAccount,
  type CreditFilterMode,
  type CreditReport,
  type ProjectedCreditAccount,
} from './credit-data'

export type { CreditReport } from './credit-data'

const COUNTS = [5, 10, 20, 0] as const
const FILTERS = [
  { value: 'usage', label: t('仅看使用') },
  { value: 'expired', label: t('仅看过期') },
  { value: 'all', label: t('全部') },
] as const
const VIEWS = [{ value: 'daily', label: t('按天查看') }, { value: 'rank', label: t('账号排行') }] as const
const TIP = t('按账号统计的实测积分变化，来自定时记录的余额快照。支持按「仅看使用 / 仅看过期 / 全部」筛选：自动识别上游过期流水、到期礼包及无真实调用期间的余额清零，默认仅统计实际使用消耗。上游按批结算，读数是采样下限而非精确值，标「偏低」的账号期间有已用额度回落。')

function CreditRow({ row, index, max, total, selected, displayLabel, badge, onSelect }: {
  row: ProjectedCreditAccount; index: number; max: number; total: number; selected: boolean
  displayLabel: string; badge?: (row: CreditAccount) => React.ReactNode; onSelect?: () => void
}) {
  const Row = onSelect ? 'button' : 'div'
  return <Row className='report-rank-row report-credit-row' type={onSelect ? 'button' : undefined}
    aria-pressed={onSelect ? selected : undefined} aria-controls={onSelect ? 'report-credit-daily' : undefined} onClick={onSelect}>
    <span className='report-rank-order'>{String(index + 1).padStart(2, '0')}</span>
    <span className='report-rank-name'>
      <span title={displayLabel}>{displayLabel}</span>
      {badge?.(row)}
      {row.resets > 0 && <Badge variant='warning' shape='tag' className='report-credit-flag'
        title={t('期间有 {n} 次已用额度回落（套餐到期或额度被重置），读数比实际略低', { n: row.resets })}>{t('偏低')}</Badge>}
      {row.partial && <Badge variant='outline' shape='tag' className='report-credit-flag'
        title={t('有只有一条快照的日子，那几天的消耗算不出来')}>{t('不完整')}</Badge>}
    </span>
    <Meter value={max ? row.amount / max * 100 : 0} className='report-rank-meter' trackClassName='report-rank-track'
      indicatorClassName='report-rank-fill' aria-label={t('相对第一名')} />
    <strong className='report-rank-amount'>{formatCredit(row.amount)}</strong>
    <small className='report-rank-share'>{total > 0 ? `${(row.amount / total * 100).toFixed(1)}%` : '—'}</small>
  </Row>
}

function CreditReadings({ report, accounts, total, mode, count, daily, badge, resolveLabel }: {
  report: CreditReport; accounts: ProjectedCreditAccount[]; total: number; mode: CreditFilterMode
  count: string; daily: boolean
  badge?: (row: CreditAccount) => React.ReactNode
  resolveLabel?: (row: CreditAccount) => string
}) {
  const [selectedId, setSelectedId] = React.useState<string | null>(null)
  const shown = count === '0' ? accounts : accounts.slice(0, Number(count))
  const selected = shown.find(row => row.id === selectedId)
  const labelOf = (row: CreditAccount) => resolveLabel ? resolveLabel(row) : creditAccountShortLabel(row.label, row.id)
  const allDays = React.useMemo(() => creditByDay(daily ? accounts : [], mode), [accounts, daily, mode])
  const stats = React.useMemo(() => creditDayStats(allDays), [allDays])
  const points = React.useMemo(() => daily && selected ? creditByDay([selected], mode) : allDays, [daily, selected, allDays, mode])
  const share = total > 0 ? shown.reduce((sum, row) => sum + row.amount, 0) / total * 100 : 0
  // 条长相对全部账号的第一名，占比及顶部读数始终按全部账号算，不受显示几名或选中行影响。
  const max = accounts[0]?.amount ?? 0
  const totalLabel = mode === 'usage' ? t('全部账号使用合计') : mode === 'expired' ? t('全部账号过期合计') : t('全部账号实测合计')
  const amountCol = mode === 'usage' ? t('使用积分') : mode === 'expired' ? t('过期积分') : t('实测积分')
  const footerShare = mode === 'usage'
    ? t('前 {n} 名占全部使用 {pct}', { n: shown.length, pct: `${Math.min(100, share).toFixed(1)}%` })
    : mode === 'expired'
      ? t('前 {n} 名占全部过期 {pct}', { n: shown.length, pct: `${Math.min(100, share).toFixed(1)}%` })
      : t('前 {n} 名占全部消耗 {pct}', { n: shown.length, pct: `${Math.min(100, share).toFixed(1)}%` })
  const activeCount = accounts.filter(row => row.amount > 0).length
  const footerCount = mode === 'usage'
    ? t('{n} 个账号有使用', { n: activeCount })
    : mode === 'expired'
      ? t('{n} 个账号有过期', { n: activeCount })
      : t('{n} 个账号有消耗', { n: activeCount })
  return <>
    <div className='report-credit-summary'>
      <div className='report-credit-metric'><span>{totalLabel}</span><strong>{formatCredit(total)} <small>{t('积分')}</small></strong></div>
      {stats.average !== null && stats.peak && report.startDate !== report.endDate && <>
        <div className='report-credit-metric'><span>{t('日均')}</span><strong>{formatCredit(stats.average)} <small>{t('{n} 天有读数', { n: stats.measured })}</small></strong></div>
        <div className='report-credit-metric'><span>{t('单日最高')}</span><strong>{formatCredit(stats.peak.value)} <small>{dateTick(stats.peak.date)}</small></strong></div>
      </>}
      <div className='report-credit-dates'>
        <span>{report.startDate} — {report.endDate}</span>
        {report.firstSnapshotAt != null && <span>{t('自 {date} 起记录', { date: new Date(report.firstSnapshotAt).toLocaleDateString(window.wbI18n?.locale()) })}</span>}
      </div>
    </div>
    <div className={daily ? 'report-credit-body' : undefined}>
      <div className='report-rank-list report-credit-list' id='report-credits'>
        <div className='report-credit-columns'><span>{t('排名')}</span><span>{t('账号')}</span><span>{t('相对第一名')}</span><span>{amountCol}</span><span>{t('占比')}</span></div>
        {shown.map((row, index) => <CreditRow key={row.id} row={row} index={index} max={max} total={total} selected={selected?.id === row.id}
          displayLabel={labelOf(row)} badge={badge}
          onSelect={daily ? () => setSelectedId(selected?.id === row.id ? null : row.id) : undefined} />)}
      </div>
      {daily && <CreditDailyChart key={`${report.startDate}:${report.endDate}:${mode}`} start={report.startDate} end={report.endDate} points={points}
        mode={mode} accountLabel={selected ? labelOf(selected) : undefined} onClear={() => setSelectedId(null)} />}
    </div>
    <div className='report-rank-footer'>
      <span>{footerShare}</span>
      <span>{footerCount}</span>
    </div>
  </>
}

function emptyCreditText(report: CreditReport, mode: CreditFilterMode): string {
  if (report.firstSnapshotAt == null) return t('还没有积分快照：余额查询成功后开始记录')
  if (mode === 'usage') {
    const expired = typeof report.totalCreditExpired === 'number' && Number.isFinite(report.totalCreditExpired)
      ? report.totalCreditExpired
      : report.accounts.reduce((sum, row) => sum + (row.creditExpired ?? 0), 0)
    return expired > 0
      ? t('所选范围内未测得使用消耗，另有 {n} 积分已过期', { n: formatCredit(expired) })
      : t('所选范围内未测得使用消耗')
  }
  if (mode === 'expired') return t('所选范围内未测得过期积分')
  return t('所选范围内未测得积分消耗（快照不足时无法计算）')
}

export const CreditPanel = React.memo(function CreditPanel({ report, loading, error, badge, resolveLabel }: {
  report: CreditReport | null; loading: React.ReactNode; error: string | null
  badge?: (row: CreditAccount) => React.ReactNode
  resolveLabel?: (row: CreditAccount) => string
}) {
  const [filter, setFilter] = React.useState<CreditFilterMode>('usage')
  const [count, setCount] = React.useState('10')
  const [view, setView] = React.useState<'rank' | 'daily'>('daily')
  const hasDaily = report?.accounts.some(row => Array.isArray(row.daily)) ?? false
  const projected = React.useMemo(
    () => (report ? projectCreditAccounts(report.accounts, filter) : null),
    [report, filter],
  )
  const countLabel = count === '0' ? t('全部') : t('前 {n} 名', { n: count })
  return <Card render={<section />} className={`report-card report-credit-card${filter === 'expired' ? ' is-expired' : ''}`} id='report-credit-panel' aria-label={t('积分消耗')}>
    <CardHeader className='report-card-header'>
      <CardTitle>{t('积分消耗')}</CardTitle><span className='tip-q' data-tip={TIP} />
      <div className='report-header-actions'>
        <SegmentedControl value={filter} options={FILTERS} onValueChange={setFilter} aria-label={t('积分消耗筛选')} />
        {hasDaily && <SegmentedControl value={view} options={VIEWS} onValueChange={setView} aria-label={t('积分报表视图')} />}
        <Select value={count} onValueChange={value => setCount(value ?? '10')}>
          <SelectTrigger className='report-rank-select' aria-label={t('积分消耗显示数量')}><SelectValue>{countLabel}</SelectValue></SelectTrigger>
          <SelectContent>{COUNTS.map(value => <SelectItem key={value} value={String(value)}>{value ? t('前 {n} 名', { n: value }) : t('全部')}</SelectItem>)}</SelectContent>
        </Select>
      </div>
    </CardHeader>
    <CardContent className='report-card-content'>
      {error ? <Empty className='report-error'>{t('读取积分报表失败：{error}', { error })}</Empty> : loading || (report && projected && (
        projected.accounts.length
          ? <CreditReadings report={report} accounts={projected.accounts} total={projected.total} mode={filter}
            count={count} daily={view === 'daily' && hasDaily} badge={badge} resolveLabel={resolveLabel} />
          : <Empty>{emptyCreditText(report, filter)}</Empty>
      ))}
    </CardContent>
  </Card>
})
