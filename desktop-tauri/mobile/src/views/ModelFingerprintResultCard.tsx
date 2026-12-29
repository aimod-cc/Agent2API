import { useMemo } from 'react'
import { copyText } from '../core/format'
import { t } from '../core/i18n'
import {
  fingerprintErrorHint,
  fingerprintVerdictMeta,
  formatFingerprintMs,
  MAX_FINGERPRINT_ATTEMPTS,
  type FingerprintAnalysis,
  type FingerprintRoundRecord,
} from '../core/model-fingerprint'
import { store } from '../core/store'
import { CommonCard, TonalChip } from '../ui/components'
import { GlyphIcon } from '../ui/icons'

function normModelId(value?: string | null): string {
  return String(value || '').trim().toLowerCase().replace(/[_\s]+/g, '-')
}

export function ModelFingerprintRunningCard({
  startedAt,
  now,
  completedRounds,
  totalRounds,
  phaseText,
}: {
  startedAt: number
  now: number
  completedRounds: number
  totalRounds: number
  phaseText: string
}) {
  const progressPct = Math.min(95, Math.round(((completedRounds + 0.3) / (totalRounds + 0.5)) * 100))
  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <span className='fc-inline-spinner' aria-hidden='true' />
          <span style={{ fontSize: 13.5, fontWeight: 700 }}>{t('正在检测模型指纹…')}</span>
        </div>
        <span className='fc-mono' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {t('已等待 {seconds}s', { seconds: ((now - startedAt) / 1000).toFixed(1) })}
        </span>
      </div>
      <div className='fc-fp-meter'>
        <div className='fc-fp-meter-fill tone-primary' style={{ width: `${progressPct}%` }} />
      </div>
      <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8, fontSize: 12, color: 'var(--fc-text-secondary)' }}>
        <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {phaseText}
        </span>
        <span className='fc-mono' style={{ flexShrink: 0 }}>
          {t('{done}/{total} 轮', { done: completedRounds, total: totalRounds })}
        </span>
      </div>
    </CommonCard>
  )
}

export function ModelFingerprintErrorCard({
  error,
  errorStatus,
  totalDurationMs,
}: {
  error: string
  errorStatus?: number
  totalDurationMs: number
}) {
  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <TonalChip tone='danger'>{errorStatus || t('失败')}</TonalChip>
        <span className='fc-mono' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {t('用时 {time}', { time: formatFingerprintMs(totalDurationMs) })}
        </span>
      </div>
      <div className='fc-inner-block' style={{ color: 'var(--fc-danger)', fontSize: 13, wordBreak: 'break-word' }}>
        {t('检测未完成')}：{error}
      </div>
      <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
        {fingerprintErrorHint(errorStatus)}
      </div>
    </CommonCard>
  )
}

export function ModelFingerprintResultCard({
  provider,
  modelId,
  protocol,
  accountLabel,
  analysis,
  rounds,
  supplementing,
  detailExpanded,
  onToggleDetail,
  onSupplement,
}: {
  provider: string
  modelId: string
  protocol: string
  accountLabel: string
  analysis: FingerprintAnalysis
  rounds: FingerprintRoundRecord[]
  supplementing: boolean
  detailExpanded: boolean
  onToggleDetail: () => void
  onSupplement: () => void
}) {
  const topCandidates = useMemo(() => {
    const list = analysis.results.slice(0, 3)
    if (analysis.reference_model) {
      const refNorm = normModelId(analysis.reference_model)
      if (!list.some(c => normModelId(c.model) === refNorm)) {
        const extra = analysis.results.find(c => normModelId(c.model) === refNorm)
        if (extra) list.push(extra)
      }
    }
    return list
  }, [analysis])

  const totalDurationMs = rounds.reduce((sum, item) => sum + (item.durationMs || 0), 0)
  const totalTokens = rounds.reduce((sum, item) => sum + (item.tokens || 0), 0)
  const meta = fingerprintVerdictMeta(analysis.verdict)
  const hasProb = analysis.probability !== null && Number.isFinite(analysis.probability)
  const invalidCount = Math.max(0, analysis.total_outputs - analysis.used_outputs)
  const topTone =
    analysis.verdict === 'match'
      ? 'success'
      : analysis.verdict === 'mismatch'
        ? 'danger'
        : analysis.verdict === 'drift'
          ? 'warning'
          : 'primary'

  const handleCopyJson = async () => {
    const payload = {
      provider,
      model: modelId,
      protocol,
      account: accountLabel,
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
      rounds: rounds.map(r => ({
        round: r.round,
        lang: r.challenge.lang,
        expected_count: r.challenge.expected_count,
        duration_ms: r.durationMs,
        ttfb_ms: r.ttfbMs ?? null,
        tokens: r.tokens,
        error: r.error || null,
      })),
    }
    const ok = await copyText(JSON.stringify(payload, null, 2))
    store.toast(ok ? t('已复制 JSON') : t('复制失败'), ok ? 'success' : 'danger')
  }

  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
        <TonalChip tone={meta.tone}>{meta.label}</TonalChip>
        <span className='fc-mono' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {t('{rounds} 轮 · {time}', { rounds: rounds.length, time: formatFingerprintMs(totalDurationMs) })}
          {totalTokens > 0 ? ` · ${totalTokens.toLocaleString()} tok` : ''}
        </span>
      </div>

      <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
        {analysis.prediction ? (
          <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('最接近指纹')}</span>
            <span className='fc-mono' style={{ fontSize: 14, fontWeight: 700 }}>
              {analysis.prediction_name || analysis.prediction}
            </span>
            {analysis.family_prediction_name ? (
              <TonalChip>{analysis.family_prediction_name}</TonalChip>
            ) : null}
            {hasProb ? (
              <span className='fc-mono' style={{ fontSize: 13.5, fontWeight: 700 }}>
                {(analysis.probability! * 100).toFixed(1)}%
              </span>
            ) : invalidCount > 0 ? (
              <TonalChip tone='warning'>
                {t('仅排序 · {invalid} 轮无效（有效 {used}/3）', {
                  invalid: invalidCount,
                  used: analysis.used_outputs,
                })}
              </TonalChip>
            ) : (
              <TonalChip>{t('仅排序 · 补齐 3 轮算置信度')}</TonalChip>
            )}
          </div>
        ) : (
          <div style={{ fontSize: 13.5, fontWeight: 700 }}>{analysis.evidence.label}</div>
        )}
        <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>
          {analysis.summary || analysis.evidence.reason}
        </div>
      </div>

      {analysis.can_supplement && rounds.length < MAX_FINGERPRINT_ATTEMPTS ? (
        <button
          type='button'
          className='fc-btn is-tonal is-sm'
          disabled={supplementing}
          onClick={onSupplement}
        >
          {supplementing
            ? t('补测第 {n} 轮…', { n: rounds.length + 1 })
            : t('补测 1 轮')}
        </button>
      ) : null}

      {topCandidates.length > 0 ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          {topCandidates.map((cand, idx) => {
            const isTop = idx === 0
            const isRef = Boolean(
              analysis.reference_model && normModelId(cand.model) === normModelId(analysis.reference_model),
            )
            const pct =
              cand.probability !== null && Number.isFinite(cand.probability)
                ? cand.probability * 100
                : Math.max(0, Math.min(100, cand.relative_share * 100))
            const scoreText =
              cand.probability !== null && Number.isFinite(cand.probability)
                ? `${(cand.probability * 100).toFixed(1)}%`
                : t('分值 {score}', { score: `${cand.score >= 0 ? '+' : ''}${cand.score.toFixed(2)}` })
            const rank = analysis.results.findIndex(r => r.model === cand.model) + 1
            return (
              <div
                key={cand.model}
                className={`fc-fp-candidate ${isTop ? `is-top-${topTone}` : ''}`}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: 6, fontSize: 12.5 }}>
                  <span className='fc-mono' style={{ color: 'var(--fc-text-tertiary)', width: 22, flexShrink: 0 }}>
                    #{rank}
                  </span>
                  <span
                    className='fc-mono'
                    style={{
                      fontWeight: 600,
                      minWidth: 0,
                      flex: 1,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {cand.display_name || cand.model}
                  </span>
                  {isRef ? <TonalChip tone='primary'>{t('对照模型')}</TonalChip> : null}
                  <span className='fc-mono' style={{ fontWeight: 700, flexShrink: 0 }}>
                    {scoreText}
                  </span>
                </div>
                <div className='fc-fp-meter'>
                  <div
                    className={`fc-fp-meter-fill tone-${isTop ? topTone : 'muted'}`}
                    style={{ width: `${Math.max(2, pct)}%` }}
                  />
                </div>
              </div>
            )
          })}
        </div>
      ) : null}

      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <button
          type='button'
          className='fc-btn is-sm is-pill'
          style={{ flex: 1, justifyContent: 'space-between' }}
          onClick={onToggleDetail}
        >
          <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
            {t('探针明细（有效 {used}/{total} 轮 · 对照：{ref}）', {
              used: analysis.used_outputs,
              total: analysis.total_outputs,
              ref: analysis.reference_model || t('未指定'),
            })}
          </span>
          <GlyphIcon name={detailExpanded ? 'chevron-down' : 'chevron-right'} size={14} />
        </button>
        <button
          type='button'
          className='fc-btn is-sm is-pill'
          onClick={() => void handleCopyJson()}
        >
          {t('复制 JSON')}
        </button>
      </div>

      {detailExpanded ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          {rounds.map((r, idx) => {
            const diag = analysis.diagnostics[idx]
            return (
              <div key={r.challenge.id || idx} className='fc-inner-block' style={{ fontSize: 12 }}>
                <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                  <strong>{t('探针 {n}', { n: r.round })} · {r.challenge.lang}</strong>
                  <span className='fc-mono' style={{ color: 'var(--fc-text-secondary)' }}>
                    {formatFingerprintMs(r.durationMs)}
                    {r.ttfbMs ? ` / ${t('首字 {ttfb}', { ttfb: formatFingerprintMs(r.ttfbMs) })}` : ''}
                  </span>
                </div>
                {r.error ? (
                  <div style={{ color: 'var(--fc-danger)', marginTop: 4 }}>{r.error}</div>
                ) : (
                  <div style={{ color: 'var(--fc-text-secondary)', marginTop: 4 }}>
                    <span style={{ color: diag?.accepted ? undefined : 'var(--fc-warning)' }}>
                      {t('提取 {got}/{req} 整数', {
                        got: diag?.parsed_numbers ?? 0,
                        req: r.challenge.expected_count,
                      })}
                    </span>
                    {diag && !diag.accepted ? (
                      <span style={{ color: 'var(--fc-warning)' }}>
                        {' · '}
                        {t('有效数字不足（需至少 {min} 个，未计入）', { min: diag.minimum_numbers })}
                      </span>
                    ) : null}
                    {diag?.round_top_name ? (
                      <div>{t('单轮 Top1：{model}', { model: diag.round_top_name })}</div>
                    ) : null}
                  </div>
                )}
              </div>
            )
          })}
        </div>
      ) : null}
    </CommonCard>
  )
}
