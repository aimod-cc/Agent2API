import * as React from 'react'
import { Button, Input, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@ui'
import { t } from '../../i18n'
import { shared } from './requests-page-state'
import type { RequestEntry } from './request-cells'
import { creditSamples, remainingTokens } from './credit-estimate'

function EstimateRow({ sample }: { sample: ReturnType<typeof creditSamples>[number] }) {
  const [balance, setBalance] = React.useState('')
  const [expanded, setExpanded] = React.useState(false)
  const detailId = React.useId()
  const tokens = remainingTokens(sample, balance)
  const coverage = Math.min(sample.coverage, sample.tokenCoverage)
  const reason = sample.lowCoverage ? t('覆盖不足') : sample.sparse ? t('样本不足') : sample.unstable ? t('波动较大') : null
  const rate = sample.rate.toLocaleString(undefined, { maximumSignificantDigits: 5 })
  const locale = window.wbI18n?.locale() || 'zh-CN'
  const toggle = () => setExpanded(open => !open)
  return <>
    <TableRow>
      <TableCell>
        <button type='button' className='flex items-center gap-2 text-left' aria-expanded={expanded}
          aria-controls={expanded ? detailId : undefined} onClick={toggle}>
          <span aria-hidden='true'>{expanded ? '▾' : '▸'}</span>
          <span className='break-all'><strong>{sample.model}</strong>
            <small className='block text-muted-foreground'>{sample.provider} · {sample.account}</small>
          </span>
        </button>
      </TableCell>
      <TableCell className='text-right' title={t('每百万 Token 消耗 {rate} 积分', { rate })}>{rate}</TableCell>
      <TableCell className='text-right' title={t('取请求与已知 Token 覆盖率的较低值')}>
        {Math.floor(coverage * 1000) / 10}%
      </TableCell>
      <TableCell className='text-right whitespace-nowrap'>
        {reason ? <button type='button' className='text-muted-foreground underline underline-offset-2' onClick={toggle}
          aria-expanded={expanded}>{reason}</button> : tokens == null ?
          <Button size='sm' variant='outline' onClick={() => setExpanded(true)} disabled={expanded}>{t('填写积分')}</Button>
          : <span className='font-semibold' title={tokens.toLocaleString(locale)}>
            {t('约 {n} Token', { n: tokens.toLocaleString(locale, { notation: 'compact', maximumSignificantDigits: 3 }) })}
          </span>}
      </TableCell>
    </TableRow>
    {expanded && <TableRow id={detailId}>
      <TableCell colSpan={4} className='bg-surface-2'>
        <div className='flex flex-wrap items-center gap-x-4 gap-y-2 text-muted-foreground'>
          <span>{t('{n} 次实扣，共 {tokens} Token', { n: sample.count, tokens: sample.tokens.toLocaleString() })}</span>
          <span>{t('实扣覆盖：请求 {requests}，已知 Token {tokens}；缺失 {missing} 次，另有零扣费 {zero} 次', {
            requests: `${(sample.coverage * 100).toFixed(1)}%`, tokens: `${(sample.tokenCoverage * 100).toFixed(1)}%`,
            missing: sample.missing, zero: sample.zero,
          })}</span>
          {sample.complete && sample.prompt > 0 && <span>
            {t('缓存读取 / 输入 {cache}，输出 / 总量 {out}', {
              cache: `${(sample.cached / sample.prompt * 100).toFixed(1)}%`,
              out: `${(sample.output / sample.tokens * 100).toFixed(1)}%`,
            })}
          </span>}
          {sample.lowCoverage ? <span>{t('请求或已知 Token 覆盖不足 80%，暂不预测')}</span>
            : sample.sparse ? <span>{t('至少需要 3 次实扣且累计达到 1 万 Token')}</span>
            : sample.unstable ? <span>{t('单笔请求对均价影响过大，暂不预测')}</span> : <>
            <label className='flex items-center gap-2'>{t('该模型可用积分')}
              <Input className='w-28' type='number' min='0' step='any' value={balance}
                onChange={e => setBalance(e.target.value)} />
            </label>
            <output>{tokens == null ? '—' : t('约 {n} Token', { n: tokens.toLocaleString() })}</output>
          </>}
        </div>
      </TableCell>
    </TableRow>}
  </>
}

export function CreditEstimate({ filters }: { filters: string }) {
  const [snapshot, setSnapshot] = React.useState<{ entries: RequestEntry[]; matched: number } | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [failed, setFailed] = React.useState(false)
  const samples = React.useMemo(() => creditSamples(snapshot?.entries ?? []), [snapshot])

  async function refresh() {
    if (busy) return
    setBusy(true)
    setFailed(false)
    setSnapshot(null)
    try {
      const params = new URLSearchParams(filters)
      params.set('limit', '500')
      params.set('offset', '0')
      params.set('view', 'list')
      params.set('summary', 'none')
      const result = await shared().workbuddyDesktop?.getStatsRequests(params.toString())
      if (!Array.isArray(result?.entries) || result.requestLogEnabled === false) setFailed(true)
      else setSnapshot({ entries: result.entries, matched: result.matched ?? result.entries.length })
    } catch {
      setFailed(true)
    } finally {
      setBusy(false)
    }
  }

  return <details className='mb-2 min-w-0 text-sm' onToggle={e => {
    if (e.currentTarget.open && !snapshot) void refresh()
  }}>
    <summary className='cursor-pointer py-1 font-medium'>{t('积分消耗与 Token 估算')}</summary>
    <div className='flex items-center justify-between gap-2 py-1 text-xs text-muted-foreground' aria-busy={busy}>
      {snapshot && <span>{t('匹配 {total} 条，取最近 {n} 条。仅计成功实扣，排除测试与重试。共享余额不可相加。', {
        total: snapshot.matched, n: snapshot.entries.length,
      })}</span>}
      {failed && <span role='alert'>{t('请求记录读取失败')}</span>}
      <Button size='sm' variant='outline' disabled={busy} onClick={() => void refresh()}>{t('刷新')}</Button>
    </div>
    {snapshot && <>
      {!samples.length && <span>{t('没有可配对的实扣与 Token 数据')}</span>}
      {samples.length > 0 && <Table className='tabular-nums' containerClassName='max-h-[min(36vh,22rem)]'
        aria-label={t('积分消耗与 Token 估算')}>
        <TableHeader><TableRow>
          <TableHead scope='col' className='text-left'>{t('模型')}</TableHead>
          <TableHead scope='col' className='text-right'>{t('实扣积分/Mtok')}</TableHead>
          <TableHead scope='col' className='text-right' title={t('取请求与已知 Token 覆盖率的较低值')}>{t('样本覆盖率')}</TableHead>
          <TableHead scope='col' className='text-right'>{t('预计剩余 Token')}</TableHead>
        </TableRow></TableHeader>
        <TableBody>{samples.map(sample => <EstimateRow key={sample.key} sample={sample} />)}</TableBody>
      </Table>}
    </>}
  </details>
}
