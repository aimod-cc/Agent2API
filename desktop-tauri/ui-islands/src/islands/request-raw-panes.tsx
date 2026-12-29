import * as React from 'react'
import { Badge, Button, Empty, SegmentedControl, Spinner, Tooltip, TooltipContent, TooltipTrigger, type SegmentedControlOption } from '@ui'
import { t } from '../i18n'
import { DEBUG_MODE_OPTIONS, NOTES, type DebugModeLevel } from './settings-model'
import { loadDebug, saveDebug, useSettings } from './settings-state'
import {
  MemoryCopyButton,
  PagedTextViewer,
  formatByteSize,
  utf8ByteLength,
} from './requests/request-detail-guard'
import type { RequestRow } from './requests/request-detail-pane'
import {
  buildRawTrafficExport,
  buildRawTrafficExportFilename,
  downloadRawTrafficJson,
} from './requests/request-raw-export'

export { PreviewPane } from './requests/request-preview-pane'

const SINGLE_COLLAPSE_BYTES = 512 * 1024
const TOTAL_COLLAPSE_BYTES = 1024 * 1024
const LARGE_TOTAL_SEG_BYTES = 64 * 1024

function toast(message: string, kind?: 'ok' | 'err'): void {
  const wbApp = (window as unknown as { wbApp?: { toast?: (msg: string, tone?: 'ok' | 'err') => void } }).wbApp
  wbApp?.toast?.(message, kind)
}

function DebugInfoIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.5' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='8' cy='8' r='6' />
      <path d='M8 7.2v3.6M8 4.8h.01' />
    </svg>
  )
}

function DownloadIcon() {
  return (
    <svg width='12' height='12' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.5' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M8 2.5v7.5' />
      <path d='m5 7.5 3 3 3-3' />
      <path d='M3 13h10' />
    </svg>
  )
}

export function RequestDebugSwitch() {
  const { debug, busy } = useSettings()
  const [loading, setLoading] = React.useState(() => debug.status !== 'ready')
  const alive = React.useRef(false)
  const loadingRef = React.useRef(false)
  const readyRef = React.useRef(debug.status === 'ready')
  readyRef.current = debug.status === 'ready'

  const refresh = React.useCallback(async (forceSpinner = false) => {
    if (loadingRef.current) return
    loadingRef.current = true
    if (forceSpinner || !readyRef.current) setLoading(true)
    try { await loadDebug({ lightweight: true }) }
    finally {
      loadingRef.current = false
      if (alive.current) setLoading(false)
    }
  }, [])

  React.useEffect(() => {
    alive.current = true
    void refresh(false)
    return () => { alive.current = false }
  }, [refresh])

  const saving = busy === 'debug'
  const showLoading = loading && debug.status !== 'ready'
  const unavailable = !showLoading && debug.status === 'unavailable'
  return (
    <div className='ml-auto flex min-h-[30px] flex-wrap items-center justify-end gap-2'>
      <Tooltip>
        <TooltipTrigger
          render={
            <button
              type='button'
              className='inline-flex size-5 items-center justify-center rounded-full border-0 bg-transparent p-0 text-muted-foreground hover:bg-control-hover hover:text-foreground'
              aria-label={t('调试模式说明')}
            >
              <DebugInfoIcon />
            </button>
          }
        />
        <TooltipContent variant='plain' side='bottom'>{NOTES.debug}</TooltipContent>
      </Tooltip>
      <div className='inline-flex items-center gap-2 whitespace-nowrap text-[12px] text-subtle'>
        <span>{t('调试模式')}</span>
        <SegmentedControl<DebugModeLevel>
          options={DEBUG_MODE_OPTIONS}
          value={debug.mode}
          disabled={showLoading || debug.status !== 'ready' || busy !== null}
          aria-label={t('调试模式')}
          aria-busy={showLoading || saving}
          onValueChange={next => void saveDebug(next)}
        />
      </div>
      {showLoading || saving ? <Spinner className='size-3.5 text-muted-foreground'
        aria-label={showLoading ? t('正在读取…') : t('保存中…')} /> : null}
      {unavailable ? <>
        <span className='text-[11.5px] text-destructive' role='status'
          title={t('未能读取调试模式设置，请稍后重试')}>{t('读取失败')}</span>
        <Button variant='ghost' size='xs' disabled={busy !== null} onClick={() => void refresh(true)}>{t('重试')}</Button>
      </> : null}
    </div>
  )
}

export type ErrorAttemptTraffic = {
  attempt?: number
  ts?: number
  lastTs?: number
  occurrences?: number
  category?: string
  reason?: string
  provider?: string
  account?: string
  url?: string
  requestHeaders?: unknown
  requestBody?: unknown
  status?: number | null
  responseHeaders?: unknown
  responseBody?: string | null
}

export type RawBody = Record<string, unknown>
export type DebugTraffic = Record<string, unknown> & {
  captureMode?: string
  errorAttempts?: ErrorAttemptTraffic[]
}
export type RawState =
  | 'idle'
  | 'loading'
  | 'gone'
  | { error: string; retryable?: boolean }
  | { body: RawBody; truncated: boolean }
export type DebugState =
  | 'idle'
  | 'loading'
  | 'gone'
  | { error: string; retryable?: boolean }
  | { data: DebugTraffic }

function jsonText(value: unknown): string {
  if (value === null || value === undefined) return ''
  if (typeof value === 'string') return value
  try { return JSON.stringify(value, null, 2) } catch { return '' }
}

const DEBUG_SEGS = [
  { key: 'requestHeaders', label: t('请求头'), pick: (data: Record<string, unknown>) => jsonText(data.requestHeaders) },
  { key: 'requestBody', label: t('请求体'), pick: (data: Record<string, unknown>) => jsonText(data.requestBody) },
  { key: 'responseHeaders', label: t('响应头'), pick: (data: Record<string, unknown>) => jsonText(data.responseHeaders) },
  { key: 'responseBody', label: t('响应体'), pick: (data: Record<string, unknown>) => data.responseBody ? String(data.responseBody) : '' },
] as const

function errorCategoryLabel(category: unknown): string {
  switch (String(category ?? '').trim()) {
    case 'upstream_4xx':
      return t('4xx 协议/参数错误')
    case 'stream_error':
      return t('200 流内错误帧')
    case 'empty_stream':
      return t('空流/无有效输出')
    case 'sse_parse_error':
      return t('SSE/响应解析失败')
    case 'business_error':
      return t('上游业务错误')
    case 'unclassified_after_retries':
      return t('重试后仍未归类错误')
    case 'non_retryable_error':
      return t('非重试类错误')
    default:
      return t('真实错误')
  }
}

function readErrorAttempts(data: DebugTraffic | null): ErrorAttemptTraffic[] {
  if (!data || !Array.isArray(data.errorAttempts)) return []
  return data.errorAttempts.filter(
    (item): item is ErrorAttemptTraffic => Boolean(item && typeof item === 'object' && !Array.isArray(item)),
  )
}

export function hasDebugTraffic(data: DebugTraffic): boolean {
  if (readErrorAttempts(data).length > 0) return true
  return [data.requestHeaders, data.requestBody, data.responseHeaders, data.responseBody]
    .some(value => typeof value === 'string' ? value.trim() !== '' : value != null)
}

export function extractFallbackPayloadText(raw: RawState, debug: DebugState): string {
  const sections: string[] = []
  if (typeof debug === 'object' && debug !== null && 'data' in debug) {
    for (const seg of DEBUG_SEGS) {
      const text = seg.pick(debug.data)
      if (text) sections.push(`=== ${seg.label} ===\n${text}`)
    }
  }
  if (sections.length === 0 && typeof raw === 'object' && raw !== null && 'body' in raw) {
    const req = String(raw.body.requestBody ?? '')
    const res = String(raw.body.responseBody ?? '')
    if (req) sections.push(`=== ${t('请求体')} ===\n${req}`)
    if (res) sections.push(`=== ${t('响应体')} ===\n${res}`)
  }
  return sections.join('\n\n')
}

export function RequestEmpty({ text, loading = false }: { text: string; loading?: boolean }) {
  return (
    <Empty className='flex-row py-6'>
      {loading ? <Spinner className='size-3.5' /> : null}
      {text}
    </Empty>
  )
}

export function RawExportButton({
  data,
  row = null,
  raw,
}: {
  data: DebugTraffic
  row?: RequestRow | null
  raw?: RawState
}) {
  const handleExportJson = React.useCallback(() => {
    try {
      const payload = buildRawTrafficExport({ traffic: data, row, raw })
      const filename = buildRawTrafficExportFilename(payload.request_id, data.ts ?? row?.ts)
      downloadRawTrafficJson(payload, filename)
      toast(t('已导出 {filename}（外发前请核查下游正文）', { filename }), 'ok')
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      toast(t('导出失败：{error}', { error: message }), 'err')
    }
  }, [data, row, raw])

  return (
    <Button
      type='button'
      variant='outline'
      className='shrink-0 gap-1.5'
      onClick={handleExportJson}
      title={t('合并导出上游报文与下游正文为 JSON；外发前请核查下游正文')}
    >
      <DownloadIcon />
      <span>{t('导出 JSON')}</span>
    </Button>
  )
}

export function RawPane({
  state,
  running = false,
  debugOn = null,
  debugMode = null,
  onRetry,
}: {
  state: DebugState
  running?: boolean
  debugOn?: boolean | null
  debugMode?: DebugModeLevel | null
  onRetry?: () => void
}) {
  const data = typeof state === 'object' && state !== null && 'data' in state ? state.data : null
  const errorAttempts = React.useMemo(() => readErrorAttempts(data), [data])
  const isErrorsOnlyRecord = data?.captureMode === 'errors_only'
  const effectiveMode: DebugModeLevel | null = debugMode ?? (debugOn === null ? null : (debugOn ? 'all' : 'off'))

  const viewOptions = React.useMemo<SegmentedControlOption<string>[]>(() => {
    if (!data || errorAttempts.length === 0) return []
    const options: SegmentedControlOption<string>[] = []
    if (!isErrorsOnlyRecord) {
      const finalStatus = data.status === null || data.status === undefined ? '-' : String(data.status)
      options.push({
        value: 'final',
        label: t('最终尝试 ({status})', { status: finalStatus }),
      })
    }
    errorAttempts.forEach((item, idx) => {
      const statusText = item.status !== null && item.status !== undefined ? `HTTP ${item.status}` : errorCategoryLabel(item.category)
      const count = Number(item.occurrences) || 1
      options.push({
        value: `err:${idx}`,
        label: count > 1
          ? t('错误尝试 #{n} ({status} ×{count})', { n: item.attempt || idx + 1, status: statusText, count })
          : t('错误尝试 #{n} ({status})', { n: item.attempt || idx + 1, status: statusText }),
      })
    })
    return options
  }, [data, errorAttempts, isErrorsOnlyRecord])

  const defaultView = isErrorsOnlyRecord && errorAttempts.length > 0 ? 'err:0' : 'final'
  const [selectedView, setSelectedView] = React.useState<string>(defaultView)
  React.useEffect(() => {
    setSelectedView(defaultView)
  }, [defaultView, data?.id])

  const activeErrorAttempt = React.useMemo<ErrorAttemptTraffic | null>(() => {
    if (selectedView.startsWith('err:')) {
      const idx = Number(selectedView.slice(4))
      if (Number.isInteger(idx) && idx >= 0 && idx < errorAttempts.length) {
        return errorAttempts[idx]
      }
    }
    return isErrorsOnlyRecord ? (errorAttempts[0] ?? null) : null
  }, [selectedView, errorAttempts, isErrorsOnlyRecord])

  const activeSource: Record<string, unknown> | null = activeErrorAttempt ?? data

  const computed = React.useMemo(() => {
    if (!activeSource) return { segments: [] as Array<{ key: string; label: string; text: string; bytes: number }>, totalBytes: 0 }
    let totalBytes = 0
    const segments = DEBUG_SEGS.map(seg => {
      const text = seg.pick(activeSource)
      const bytes = text ? utf8ByteLength(text) : 0
      totalBytes += bytes
      return { key: seg.key, label: seg.label, text, bytes }
    })
    return { segments, totalBytes }
  }, [activeSource])

  if (state === 'idle' || state === 'loading') {
    return <RequestEmpty text={t('正在读取…')} loading />
  }
  if (state === 'gone') {
    if (running) {
      const text = effectiveMode === 'off'
        ? t('请求仍在处理中，且当前未开启「调试模式」，完成后不会保存原始报文')
        : effectiveMode === 'errors_only'
          ? t('请求仍在处理中，「仅错误」模式下仅在出现真实错误尝试时保存原始报文')
          : t('请求仍在处理中，原始报文将在完成后保存')
      return (
        <div className='flex flex-col items-center gap-2.5 py-6 text-center'>
          <div className='text-xs text-muted-foreground'>{text}</div>
          {effectiveMode !== 'off' && onRetry ? (
            <Button type='button' variant='outline' size='xs' onClick={onRetry}>{t('刷新')}</Button>
          ) : null}
        </div>
      )
    }
    return (
      <RequestEmpty
        text={effectiveMode === 'errors_only'
          ? t('该请求未触发真实错误尝试，「仅错误」模式下不保存正常请求原文（或记录已超出保留条数）')
          : t('该请求没有保存原始报文（未开启「调试模式」，或记录已超出保留条数）')}
      />
    )
  }
  if ('error' in state) {
    return (
      <div className='flex flex-col items-center gap-2.5 py-6 text-center'>
        <div className='text-xs text-muted-foreground'>{state.error}</div>
        {state.retryable !== false && onRetry ? (
          <Button type='button' variant='outline' size='xs' onClick={onRetry}>{t('重试')}</Button>
        ) : null}
      </div>
    )
  }

  const traffic = activeSource as Record<string, unknown>
  const status = traffic.status === null || traffic.status === undefined ? '-' : String(traffic.status)
  const meta = [
    traffic.url ? `URL: ${traffic.url}` : '',
    traffic.provider ? t('提供商: {provider}', { provider: String(traffic.provider) }) : '',
    activeErrorAttempt?.account ? t('账号: {account}', { account: activeErrorAttempt.account }) : '',
    t('上游状态码: {status}', { status }),
  ].filter(Boolean)

  return (
    <div className='flex flex-col gap-4'>
      {viewOptions.length > 1 ? (
        <div className='flex flex-wrap items-center gap-2'>
          <SegmentedControl
            options={viewOptions}
            value={viewOptions.some(opt => opt.value === selectedView) ? selectedView : viewOptions[0].value}
            onValueChange={setSelectedView}
            aria-label={t('尝试原文切换')}
          />
        </div>
      ) : null}
      {activeErrorAttempt ? (
        <div className='flex flex-wrap items-center gap-2 rounded-md border border-border bg-surface-2 px-3 py-2 text-xs'>
          <Badge variant='warning' shape='tag'>
            {isErrorsOnlyRecord ? t('仅错误捕获') : t('失败尝试')}
          </Badge>
          <Badge variant='outline' shape='tag'>
            {errorCategoryLabel(activeErrorAttempt.category)}
          </Badge>
          {(Number(activeErrorAttempt.occurrences) || 1) > 1 ? (
            <Badge variant='outline' shape='tag'>
              {t('同类错误 ×{count}', { count: Number(activeErrorAttempt.occurrences) })}
            </Badge>
          ) : null}
          {activeErrorAttempt.reason ? (
            <span className='min-w-0 break-all text-foreground'>{activeErrorAttempt.reason}</span>
          ) : null}
        </div>
      ) : null}
      {meta.length > 0 ? (
        <div className='border-b border-hairline pb-2.5 text-xs leading-[1.7] break-all text-subtle'>
          {meta.map((line, index) => <div key={index}>{line}</div>)}
        </div>
      ) : null}
      {computed.segments.map(seg => {
        const defaultCollapsed = seg.bytes > SINGLE_COLLAPSE_BYTES
          || (computed.totalBytes > TOTAL_COLLAPSE_BYTES && seg.bytes > LARGE_TOTAL_SEG_BYTES)
        return (
          <div key={seg.key} className='flex min-w-0 flex-col gap-1.5'>
            <div className='flex items-center gap-2'>
              <h3 className='text-[11.5px] font-semibold tracking-[.02em] text-muted-foreground'>{seg.label}</h3>
              {seg.bytes >= 1024 ? (
                <span className='font-mono text-[11px] text-muted-foreground tabular-nums'>
                  {formatByteSize(seg.bytes)}
                </span>
              ) : null}
              {seg.text ? <MemoryCopyButton text={seg.text} className='ml-auto' /> : null}
            </div>
            {seg.text ? (
              <PagedTextViewer
                text={seg.text}
                label={seg.label}
                defaultCollapsed={defaultCollapsed}
              />
            ) : (
              <RequestEmpty text={t('这条请求没有保存这一段报文')} />
            )}
          </div>
        )
      })}
    </div>
  )
}
