import * as React from 'react'
import { t } from '../../i18n'
import { measureRequestSpeed, resolveStreamState, type SpeedInput } from './request-speed'

type WaterfallInput = SpeedInput & {
  ts?: number | string | null
  status?: number | string | null
  error?: unknown
  phase?: string
  queueKind?: string
  queuePosition?: number | null
  queueTotal?: number | null
  queueWaitMs?: number | null
  route?: unknown
}

function isRunningRow(row: WaterfallInput): boolean {
  return (Number(row.status) || 0) === 0 && !row.error
}

function isOkRow(row: WaterfallInput): boolean {
  const status = Number(row.status) || 0
  return status >= 200 && status < 300 && !row.error
}

function formatDurationExact(ms: number): string {
  const rounded = Math.max(0, Math.round(ms))
  if (rounded < 1000) return `${rounded}ms`
  const seconds = Math.floor(rounded / 1000)
  if (seconds >= 60) return t('{m}分{s}秒', { m: Math.floor(seconds / 60), s: seconds % 60 })
  const millis = rounded % 1000
  return millis > 0 ? t('{s}秒{ms}ms', { s: seconds, ms: millis }) : t('{n}秒', { n: seconds })
}

function extractQueueWaitMs(row: WaterfallInput): number {
  const direct = Number(row.queueWaitMs)
  if (Number.isFinite(direct) && direct > 0) return direct
  const route = row.route as { localQueueWaitMs?: unknown } | null | undefined
  const fromRoute = Number(route?.localQueueWaitMs)
  return Number.isFinite(fromRoute) && fromRoute > 0 ? fromRoute : 0
}

export function RequestTimingWaterfall({ row }: { row: WaterfallInput }) {
  const running = isRunningRow(row)
  const ok = isOkRow(row)
  const failed = !running && !ok
  const streamState = resolveStreamState(row)
  const elapsedMs = running && row.ts ? Math.max(0, Date.now() - (Number(row.ts) || 0)) : 0
  const totalMs = Math.max(0, Number(running ? elapsedMs : row.durationMs) || 0)
  const rawQueueMs = extractQueueWaitMs(row)
  const queueMs = totalMs > 0 ? Math.min(rawQueueMs, totalMs) : rawQueueMs
  const hasQueue = queueMs > 0
  const firstMs = Math.max(0, Number(row.firstResponseMs) || 0)
  const speed = ok ? measureRequestSpeed(row) : null

  const hasSplit = !failed && totalMs > 0 && firstMs > 0 && firstMs <= totalMs && streamState !== 'non_stream'
  const queuePct = hasQueue && totalMs > 0
    ? (queueMs >= totalMs ? 100 : Math.min(92, Math.max(4, Math.round((queueMs / totalMs) * 100))))
    : 0
  const upstreamTtftMs = hasSplit ? Math.max(0, firstMs - queueMs) : 0
  const genMs = hasSplit ? Math.max(0, totalMs - Math.max(firstMs, queueMs)) : 0
  const remainingAfterQueue = Math.max(0, 100 - queuePct)
  const ttftPct = hasSplit
    ? (hasQueue
        ? (upstreamTtftMs > 0 && remainingAfterQueue > 0
            ? Math.min(remainingAfterQueue - (genMs > 0 && remainingAfterQueue > 4 ? 4 : 0), Math.max(4, Math.round((upstreamTtftMs / totalMs) * 100)))
            : 0)
        : Math.min(96, Math.max(4, Math.round((firstMs / totalMs) * 100))))
    : 0
  const genPct = hasSplit ? Math.max(0, 100 - queuePct - ttftPct) : 0
  const failAfterQueuePct = failed && hasQueue ? Math.max(0, 100 - queuePct) : 100
  const syncAfterQueuePct = streamState === 'non_stream' && hasQueue ? Math.max(0, 100 - queuePct) : 100
  const runningInLocalQueue = running && row.phase === 'queued' && row.queueKind === 'local'
  const queuePos = Number(row.queuePosition) || 0
  const queueTotal = Number(row.queueTotal) || 0

  return (
    <div className='req-detail-waterfall'>
      <div className='req-detail-wf-head'>
        <span className='req-detail-wf-title'>{t('请求耗时阶段拆解')}</span>
        <span className='req-detail-wf-total'>
          {running
            ? t('已用时 {time}', { time: formatDurationExact(totalMs) })
            : t('总计 {time}', { time: formatDurationExact(totalMs) })}
        </span>
      </div>

      {failed ? (
        <>
          <div className='req-detail-wf-track'>
            {hasQueue && queuePct > 0 ? (
              <div className='req-detail-wf-seg is-queue' style={{ width: `${queuePct}%` }} />
            ) : null}
            {failAfterQueuePct > 0 ? (
              <div className='req-detail-wf-seg is-fail' style={{ width: `${failAfterQueuePct}%` }} />
            ) : null}
          </div>
          <div className='req-detail-wf-legend'>
            {hasQueue ? (
              <span className='req-detail-wf-item'>
                <span className='req-detail-wf-dot is-queue' />
                <span>{t('本地排队 {time}', { time: formatDurationExact(queueMs) })}</span>
              </span>
            ) : null}
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-fail' />
              <span>{t('请求中止于 {time}', { time: formatDurationExact(totalMs) })}</span>
            </span>
          </div>
        </>
      ) : streamState === 'non_stream' ? (
        <>
          <div className='req-detail-wf-track'>
            {hasQueue && queuePct > 0 ? (
              <div className='req-detail-wf-seg is-queue' style={{ width: `${queuePct}%` }} />
            ) : null}
            {syncAfterQueuePct > 0 ? (
              <div className='req-detail-wf-seg is-sync' style={{ width: `${syncAfterQueuePct}%` }} />
            ) : null}
          </div>
          <div className='req-detail-wf-legend'>
            {hasQueue ? (
              <span className='req-detail-wf-item'>
                <span className='req-detail-wf-dot is-queue' />
                <span>{t('本地排队 {time}（{pct}%）', { time: formatDurationExact(queueMs), pct: queuePct })}</span>
              </span>
            ) : null}
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-sync' />
              <span>
                {hasQueue
                  ? t('上游处理与返回 {time}（{pct}%）', {
                      time: formatDurationExact(Math.max(0, totalMs - queueMs)),
                      pct: syncAfterQueuePct,
                    })
                  : t('整包等待与一次返回（非流式，无首字与吐字速度）')}
              </span>
            </span>
          </div>
        </>
      ) : hasSplit ? (
        <>
          <div className='req-detail-wf-track'>
            {hasQueue && queuePct > 0 ? (
              <div className='req-detail-wf-seg is-queue' style={{ width: `${queuePct}%` }} />
            ) : null}
            {ttftPct > 0 ? (
              <div className='req-detail-wf-seg is-ttft' style={{ width: `${ttftPct}%` }} />
            ) : null}
            {genPct > 0 ? (
              <div className='req-detail-wf-seg is-gen' style={{ width: `${genPct}%` }} />
            ) : null}
          </div>
          <div className='req-detail-wf-legend'>
            {hasQueue ? (
              <span className='req-detail-wf-item'>
                <span className='req-detail-wf-dot is-queue' />
                <span>{t('本地排队 {time}（{pct}%）', { time: formatDurationExact(queueMs), pct: queuePct })}</span>
              </span>
            ) : null}
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-ttft' />
              <span>
                {hasQueue
                  ? t('上游首字等待 {time}（{pct}%）', { time: formatDurationExact(upstreamTtftMs), pct: ttftPct })
                  : t('首字等待 {time}（{pct}%）', { time: formatDurationExact(firstMs), pct: ttftPct })}
              </span>
            </span>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-gen' />
              <span>
                {running
                  ? t('持续输出 {time}（{pct}%）', { time: formatDurationExact(genMs), pct: genPct })
                  : t('吐字生成 {time}（{pct}%）', { time: formatDurationExact(genMs), pct: genPct })}
                {speed?.text ? ` · ${speed.text}` : ''}
              </span>
            </span>
          </div>
        </>
      ) : runningInLocalQueue ? (
        <>
          <div className='req-detail-wf-track'>
            <div className='req-detail-wf-seg is-queue' style={{ width: '100%' }} />
          </div>
          <div className='req-detail-wf-legend'>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-queue' />
              <span>
                {queuePos > 0 && queueTotal > 0
                  ? t('本地账号排队中（第 {pos}/{total} 位 · 已等待 {time}）', {
                      pos: Math.floor(queuePos),
                      total: Math.floor(queueTotal),
                      time: formatDurationExact(queueMs || totalMs),
                    })
                  : t('本地账号排队等待中（已等待 {time}）', {
                      time: formatDurationExact(queueMs || totalMs),
                    })}
              </span>
            </span>
          </div>
        </>
      ) : running ? (
        <>
          <div className='req-detail-wf-track'>
            {hasQueue && queuePct > 0 ? (
              <div className='req-detail-wf-seg is-queue' style={{ width: `${queuePct}%` }} />
            ) : null}
            <div className='req-detail-wf-seg is-sync' style={{ width: `${Math.max(0, 100 - queuePct)}%` }} />
          </div>
          <div className='req-detail-wf-legend'>
            {hasQueue ? (
              <span className='req-detail-wf-item'>
                <span className='req-detail-wf-dot is-queue' />
                <span>{t('本地排队 {time}', { time: formatDurationExact(queueMs) })}</span>
              </span>
            ) : null}
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-sync' />
              <span>{t('等待上游响应中')}</span>
            </span>
          </div>
        </>
      ) : (
        <>
          <div className='req-detail-wf-track'>
            {hasQueue && queuePct > 0 ? (
              <div className='req-detail-wf-seg is-queue' style={{ width: `${queuePct}%` }} />
            ) : null}
            <div className='req-detail-wf-seg is-muted' style={{ width: `${Math.max(0, 100 - queuePct)}%` }} />
          </div>
          <div className='req-detail-wf-legend'>
            {hasQueue ? (
              <span className='req-detail-wf-item'>
                <span className='req-detail-wf-dot is-queue' />
                <span>{t('本地排队 {time}', { time: formatDurationExact(queueMs) })}</span>
              </span>
            ) : null}
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-muted' />
              <span>{t('未记录首字拆分，仅统计总耗时')}</span>
            </span>
          </div>
        </>
      )}
    </div>
  )
}
