import * as React from 'react'
import { t } from '../../i18n'
import { measureRequestSpeed, resolveStreamState, type SpeedInput } from './request-speed'

type WaterfallInput = SpeedInput & {
  ts?: number | string | null
  status?: number | string | null
  error?: unknown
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

export function RequestTimingWaterfall({ row }: { row: WaterfallInput }) {
  const running = isRunningRow(row)
  const ok = isOkRow(row)
  const failed = !running && !ok
  const streamState = resolveStreamState(row)
  const elapsedMs = running && row.ts ? Math.max(0, Date.now() - (Number(row.ts) || 0)) : 0
  const totalMs = Math.max(0, Number(running ? elapsedMs : row.durationMs) || 0)
  const firstMs = Math.max(0, Number(row.firstResponseMs) || 0)
  const speed = ok ? measureRequestSpeed(row) : null

  const hasSplit = !failed && totalMs > 0 && firstMs > 0 && firstMs <= totalMs && streamState !== 'non_stream'
  const ttftPct = hasSplit ? Math.min(96, Math.max(4, Math.round((firstMs / totalMs) * 100))) : 0
  const genMs = hasSplit ? Math.max(0, totalMs - firstMs) : 0
  const genPct = hasSplit ? Math.max(0, 100 - ttftPct) : 0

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
            <div className='req-detail-wf-seg is-fail' style={{ width: '100%' }} />
          </div>
          <div className='req-detail-wf-legend'>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-fail' />
              <span>{t('请求中止于 {time}', { time: formatDurationExact(totalMs) })}</span>
            </span>
          </div>
        </>
      ) : streamState === 'non_stream' ? (
        <>
          <div className='req-detail-wf-track'>
            <div className='req-detail-wf-seg is-sync' style={{ width: '100%' }} />
          </div>
          <div className='req-detail-wf-legend'>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-sync' />
              <span>{t('整包等待与一次返回（非流式，无首字与吐字速度）')}</span>
            </span>
          </div>
        </>
      ) : hasSplit ? (
        <>
          <div className='req-detail-wf-track'>
            <div className='req-detail-wf-seg is-ttft' style={{ width: `${ttftPct}%` }} />
            {genPct > 0 ? (
              <div className='req-detail-wf-seg is-gen' style={{ width: `${genPct}%` }} />
            ) : null}
          </div>
          <div className='req-detail-wf-legend'>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-ttft' />
              <span>{t('首字等待 {time}（{pct}%）', { time: formatDurationExact(firstMs), pct: ttftPct })}</span>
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
      ) : running ? (
        <>
          <div className='req-detail-wf-track'>
            <div className='req-detail-wf-seg is-sync' style={{ width: '100%' }} />
          </div>
          <div className='req-detail-wf-legend'>
            <span className='req-detail-wf-item'>
              <span className='req-detail-wf-dot is-sync' />
              <span>{t('等待上游响应中')}</span>
            </span>
          </div>
        </>
      ) : (
        <>
          <div className='req-detail-wf-track'>
            <div className='req-detail-wf-seg is-muted' style={{ width: '100%' }} />
          </div>
          <div className='req-detail-wf-legend'>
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
