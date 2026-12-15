import * as React from 'react'
import { Badge, BadgeDot, Button, Meter, Progress, Spinner, cn } from '@ui'
import { t } from '../i18n'
import {
  fingerprintVerdictMeta,
  type FingerprintAnalysis,
  type FingerprintChallenge,
} from './model-fingerprint-store'

export type FingerprintRoundRecord = {
  round: number
  challenge: FingerprintChallenge
  text: string
  durationMs: number
  ttfbMs?: number | null
  tokens: number
  status?: number
  error?: string
}

export type ModelFingerprintSlot = {
  accountId: string
  label: string
  position: number
  startedAt: number
  totalRounds: number
  completedRounds: number
  phaseText: string
  activeTestId: string
  state: 'running' | 'done'
  supplementing?: boolean
  rounds: FingerprintRoundRecord[]
  analysis?: FingerprintAnalysis
  error?: string
  errorStatus?: number
}

function formatMs(value: unknown): string {
  const time = Number(value)
  if (!Number.isFinite(time) || time <= 0) return '—'
  return time < 1000 ? `${Math.round(time)} ms` : `${(time / 1000).toFixed(time < 10000 ? 2 : 1)} s`
}

const STATUS_HINT: Array<{ test: (status: number) => boolean; hint: string }> = [
  { test: status => status === 429, hint: t('该账号对这个模型正在限额冷却，等一会儿自己会好；也可以先测别的账号。') },
  { test: status => status === 401 || status === 403, hint: t('上游拒绝了这条登录态：重新登录一次，或把这条账号删掉。') },
  { test: status => status === 404, hint: t('上游不认识这个模型名：先点「获取模型」刷新清单，或核对默认绑定指向的上游模型。') },
  { test: status => status === 504, hint: t('上游没在预算内给完回答。可以只勾一个账号或减少探测轮数再试。') },
  { test: status => status >= 500, hint: t('多半是上游自己的问题，过一会儿再试。') },
]

export function ModelFingerprintResult({
  slot,
  provider,
  model,
  protocol,
  now,
  expanded,
  onToggle,
  onSupplement,
  onCopyJson,
}: {
  slot: ModelFingerprintSlot
  provider: string
  model: string
  protocol: string
  now: number
  expanded: boolean
  onToggle: () => void
  onSupplement: (accountId: string) => void
  onCopyJson: (jsonText: string) => void
}) {
  if (slot.state === 'running') {
    const pct = Math.min(
      95,
      Math.round(((slot.completedRounds + 0.3) / (slot.totalRounds + 0.5)) * 100),
    )
    return (
      <div className='flex flex-col gap-2 rounded-md border border-border bg-surface-2 px-3 py-2.5'>
        <div className='flex items-center gap-2.5 text-xs'>
          <Spinner className='flex-none' />
          <b className='min-w-0 truncate text-foreground' title={slot.label}>{slot.label}</b>
          {slot.position ? <span className='flex-none text-subtle'>#{slot.position}</span> : null}
          <span className='ml-auto flex-none font-mono tabular-nums text-subtle'>
            {t('已等待 {seconds}s', { seconds: ((now - slot.startedAt) / 1000).toFixed(1) })}
          </span>
        </div>
        <Progress value={pct} />
        <div className='flex items-center justify-between gap-2 text-[11.5px] text-subtle'>
          <span className='min-w-0 truncate'>{slot.phaseText}</span>
          <span className='flex-none font-mono tabular-nums'>
            {t('{done}/{total} 轮', { done: slot.completedRounds, total: slot.totalRounds })}
          </span>
        </div>
      </div>
    )
  }

  const totalDurationMs = slot.rounds.reduce((sum, item) => sum + (item.durationMs || 0), 0)
  const totalTokens = slot.rounds.reduce((sum, item) => sum + (item.tokens || 0), 0)

  if (slot.error || !slot.analysis) {
    const status = Number(slot.errorStatus) || 0
    const hint = STATUS_HINT.find(item => item.test(status))?.hint
      ?? t('未能完成指纹采样；可先切回「连通性测试」确认链路状态。')
    return (
      <div className='rounded-md border border-border bg-surface-2'>
        <div className='flex items-center gap-2 border-b border-hairline px-3 py-2'>
          <Badge shape='tag' variant='destructive' className='flex-none'>
            <BadgeDot />
            {status || t('失败')}
          </Badge>
          <b className='min-w-0 truncate text-[12.5px] text-foreground' title={slot.label}>{slot.label}</b>
          {slot.position ? <span className='flex-none text-xs text-subtle'>#{slot.position}</span> : null}
          <span className='ml-auto flex-none font-mono text-[11.5px] tabular-nums text-subtle'>
            {t('用时 {time}', { time: formatMs(totalDurationMs) })}
          </span>
        </div>
        <div className='flex flex-col gap-1.5 px-3 py-2.5'>
          <div className='text-[12.5px] leading-[1.7]'>
            <b className='text-destructive'>{t('检测未完成')}</b>{t('：')}{slot.error || t('上游没有返回有效回复')}
          </div>
          <p className='text-xs leading-[1.65] text-subtle'>{hint}</p>
        </div>
      </div>
    )
  }

  const analysis = slot.analysis
  const meta = fingerprintVerdictMeta(analysis.verdict)
  const hasCalibrated = analysis.probability !== null && Number.isFinite(analysis.probability)
  const invalidCount = Math.max(0, analysis.total_outputs - analysis.used_outputs)

  // 仅展示 Top 3；若指定了对照模型且不在 Top 3 中，把对照模型附在下方一行方便对比
  const topCandidates = analysis.results.slice(0, 3)
  if (analysis.reference_model) {
    const refNorm = analysis.reference_model.trim().toLowerCase().replace(/[_\s]+/g, '-')
    const alreadyShown = topCandidates.some(
      c => c.model.trim().toLowerCase().replace(/[_\s]+/g, '-') === refNorm,
    )
    if (!alreadyShown) {
      const extra = analysis.results.find(
        c => c.model.trim().toLowerCase().replace(/[_\s]+/g, '-') === refNorm,
      )
      if (extra) topCandidates.push(extra)
    }
  }

  const topMeterVariant = analysis.verdict === 'match'
    ? 'success'
    : analysis.verdict === 'mismatch'
      ? 'destructive'
      : analysis.verdict === 'drift'
        ? 'warning'
        : 'default'

  const topHighlightClass = analysis.verdict === 'match'
    ? 'border-[var(--ok-bd)] bg-[var(--ok-soft)]'
    : analysis.verdict === 'mismatch'
      ? 'border-[var(--danger-bd)] bg-[var(--danger-soft)]'
      : analysis.verdict === 'drift'
        ? 'border-[var(--warn-bd)] bg-[var(--warn-soft)]'
        : 'border-[var(--primary-bd)] bg-[var(--primary-soft)]'

  function handleCopyJson() {
    const payload = {
      provider,
      model,
      protocol,
      account: slot.label,
      reference_model: analysis.reference_model || null,
      decision: analysis.decision,
      verdict: analysis.verdict,
      prediction: analysis.prediction,
      prediction_name: analysis.prediction_name,
      probability: analysis.probability,
      used_outputs: analysis.used_outputs,
      total_outputs: analysis.total_outputs,
      candidates: analysis.results,
      diagnostics: analysis.diagnostics,
      rounds: slot.rounds.map(r => ({
        round: r.round,
        lang: r.challenge.lang,
        expected_count: r.challenge.expected_count,
        duration_ms: r.durationMs,
        ttfb_ms: r.ttfbMs ?? null,
        tokens: r.tokens,
        error: r.error || null,
      })),
    }
    onCopyJson(JSON.stringify(payload, null, 2))
  }

  return (
    <div className='rounded-md border border-border bg-surface-2'>
      <div className='flex items-center gap-2 border-b border-hairline px-3 py-2'>
        <Badge shape='tag' variant={meta.variant} className='flex-none'>
          <BadgeDot />
          {meta.label}
        </Badge>
        <b className='min-w-0 truncate text-[12.5px] text-foreground' title={slot.label}>{slot.label}</b>
        {slot.position ? <span className='flex-none text-xs text-subtle'>#{slot.position}</span> : null}
        <span className='ml-auto flex-none font-mono text-[11.5px] tabular-nums text-subtle'>
          {t('{rounds} 轮 · {time}', { rounds: slot.rounds.length, time: formatMs(totalDurationMs) })}
          {totalTokens > 0 ? ` · ${totalTokens.toLocaleString()} tok` : ''}
        </span>
      </div>

      <div className='flex flex-col gap-2.5 px-3 py-2.5'>
        {/* 核心判定区 */}
        <div className='flex flex-wrap items-start justify-between gap-2'>
          <div className='min-w-0 flex-1'>
            {analysis.prediction ? (
              <div className='flex flex-wrap items-center gap-2'>
                <span className='text-[11.5px] text-subtle'>{t('最接近指纹')}</span>
                <span className='font-mono text-[13.5px] font-semibold text-foreground'>
                  {analysis.prediction_name || analysis.prediction}
                </span>
                {analysis.family_prediction_name ? (
                  <Badge shape='tag' variant='outline'>{analysis.family_prediction_name}</Badge>
                ) : null}
                {hasCalibrated ? (
                  <span className='font-mono text-[13px] font-semibold tabular-nums text-foreground'>
                    {(analysis.probability! * 100).toFixed(1)}%
                  </span>
                ) : invalidCount > 0 ? (
                  <Badge shape='tag' variant='warning' className='text-[10.5px]'>
                    {t('仅排序 · {invalid} 轮无效（有效 {used}/3）', {
                      invalid: invalidCount,
                      used: analysis.used_outputs,
                    })}
                  </Badge>
                ) : (
                  <Badge shape='tag' variant='outline' className='text-[10.5px]'>
                    {t('仅排序 · 补齐 3 轮算置信度')}
                  </Badge>
                )}
              </div>
            ) : (
              <div className='text-[13px] font-semibold text-foreground'>{analysis.evidence.label}</div>
            )}
            <p className='mt-1 text-xs leading-[1.6] text-subtle'>
              {analysis.summary || analysis.evidence.reason}
            </p>
          </div>

          {analysis.can_supplement ? (
            <Button
              variant='outline'
              size='xs'
              className='flex-none'
              disabled={Boolean(slot.supplementing)}
              onClick={() => onSupplement(slot.accountId)}
            >
              {slot.supplementing ? (
                <>
                  <Spinner className='size-3' />
                  {t('补测第 {n} 轮…', { n: slot.rounds.length + 1 })}
                </>
              ) : (
                t('补测 1 轮')
              )}
            </Button>
          ) : null}
        </div>

        {/* 候选模型相似度条 */}
        {topCandidates.length > 0 ? (
          <div className='flex flex-col gap-1.5'>
            {topCandidates.map((cand, idx) => {
              const isTop = idx === 0
              const isRef = Boolean(
                analysis.reference_model
                && cand.model.trim().toLowerCase().replace(/[_\s]+/g, '-')
                  === analysis.reference_model.trim().toLowerCase().replace(/[_\s]+/g, '-'),
              )
              const pct = cand.probability !== null && Number.isFinite(cand.probability)
                ? cand.probability * 100
                : Math.max(0, Math.min(100, cand.relative_share * 100))
              const scoreText = cand.probability !== null && Number.isFinite(cand.probability)
                ? `${(cand.probability * 100).toFixed(1)}%`
                : t('分值 {score}', { score: `${cand.score >= 0 ? '+' : ''}${cand.score.toFixed(2)}` })
              return (
                <div
                  key={cand.model}
                  className={cn(
                    'flex flex-col gap-1 rounded-sm border border-hairline bg-surface px-2.5 py-1.5',
                    isTop && topHighlightClass,
                  )}
                >
                  <div className='flex items-center gap-2 text-[12px]'>
                    <span className='w-5 flex-none font-mono text-[11px] text-subtle'>
                      #{analysis.results.findIndex(r => r.model === cand.model) + 1}
                    </span>
                    <span className='min-w-0 truncate font-mono font-medium text-foreground'>
                      {cand.display_name || cand.model}
                    </span>
                    {cand.family_name ? (
                      <span className='flex-none text-[11px] text-subtle'>{cand.family_name}</span>
                    ) : null}
                    {isRef ? (
                      <Badge shape='tag' variant='outline' className='px-1.5 py-0 text-[10px]'>
                        {t('对照模型')}
                      </Badge>
                    ) : null}
                    <span className='ml-auto flex-none font-mono text-[11.5px] font-semibold tabular-nums text-foreground'>
                      {scoreText}
                    </span>
                  </div>
                  <Meter
                    value={pct}
                    variant={isTop ? topMeterVariant : 'muted'}
                    trackClassName='h-1.5'
                  />
                </div>
              )
            })}
          </div>
        ) : null}

        {/* 可折叠探针明细 + 复制 JSON */}
        <div className='overflow-hidden rounded-sm border border-border'>
          <div className='flex items-center bg-surface-2'>
            <Button
              variant='ghost'
              size='xs'
              className='flex-1 justify-start rounded-none'
              aria-expanded={expanded}
              onClick={onToggle}
            >
              <span className='truncate'>
                {t('探针明细（有效 {used}/{total} 轮 · 对照：{ref}）', {
                  used: analysis.used_outputs,
                  total: analysis.total_outputs,
                  ref: analysis.reference_model || t('未指定'),
                })}
              </span>
              <span aria-hidden='true' className='ml-auto text-[10px]'>{expanded ? '▴' : '▾'}</span>
            </Button>
            <Button variant='ghost' size='2xs' className='mr-1.5 flex-none' onClick={handleCopyJson}>
              {t('复制 JSON')}
            </Button>
          </div>
          {expanded ? (
            <div className='flex flex-col gap-1.5 border-t border-hairline bg-surface px-2.5 py-2'>
              {slot.rounds.map((r, idx) => {
                const diag = analysis.diagnostics[idx]
                return (
                  <div
                    key={r.challenge.id || idx}
                    className='flex flex-wrap items-center gap-2 rounded-sm border border-hairline bg-surface-2 px-2.5 py-1.5 text-[11.5px]'
                  >
                    <Badge shape='tag' variant='outline' className='px-1.5 py-0 font-mono text-[10.5px]'>
                      {t('探针 {n}', { n: r.round })} · {r.challenge.lang}
                    </Badge>
                    {r.error ? (
                      <span className='text-destructive'>{r.error}</span>
                    ) : (
                      <>
                        <span className={cn('font-mono', diag?.accepted ? 'text-subtle' : 'text-warning')}>
                          {t('提取 {got}/{req} 整数', {
                            got: diag?.parsed_numbers ?? 0,
                            req: r.challenge.expected_count,
                          })}
                        </span>
                        {diag && !diag.accepted ? (
                          <span className='text-warning'>
                            · {t('有效数字不足（需至少 {min} 个，未计入）', { min: diag.minimum_numbers })}
                          </span>
                        ) : null}
                        {diag?.round_top_name ? (
                          <>
                            <span className='text-subtle'>·</span>
                            <span className='font-mono text-foreground'>
                              {t('单轮 Top1：{model}', { model: diag.round_top_name })}
                            </span>
                          </>
                        ) : null}
                      </>
                    )}
                    <span className='ml-auto font-mono tabular-nums text-subtle'>
                      {formatMs(r.durationMs)}
                      {r.ttfbMs ? ` / ${t('首字 {ttfb}', { ttfb: formatMs(r.ttfbMs) })}` : ''}
                    </span>
                  </div>
                )
              })}
            </div>
          ) : null}
        </div>
      </div>
    </div>
  )
}
