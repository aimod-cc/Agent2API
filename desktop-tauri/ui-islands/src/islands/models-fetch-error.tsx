import * as React from 'react'
import { Alert, AlertDescription, AlertTitle, Badge, Button } from '@ui'
import { t } from '../i18n'
import './models-fetch-error.css'

const RESPONSE_MARKER = '\n\n[AGENT2API_MODEL_UPSTREAM_RESPONSE_V1]:'
type UpstreamEvidence = { status: number; contentType?: string; body: string; bodyBytes?: number; truncated?: boolean; complete?: boolean }
export type ModelFetchErrorDetails = {
  title: string; message: string; status?: string; upstream?: UpstreamEvidence
  body: string; bodyKind: 'upstream' | 'request' | 'summary'
}

/** Separate diagnosis text from the literal, bounded, credential-redacted response envelope. */
export function parseModelFetchError(message: string): ModelFetchErrorDetails {
  const markerAt = message.lastIndexOf(RESPONSE_MARKER)
  let summary = message
  let upstream: UpstreamEvidence | undefined
  if (markerAt >= 0) {
    try {
      const parsed: unknown = JSON.parse(message.slice(markerAt + RESPONSE_MARKER.length))
      if (parsed && typeof parsed === 'object' && typeof (parsed as UpstreamEvidence).body === 'string') {
        const record = parsed as UpstreamEvidence
        upstream = {
          status: Number(record.status) || 0,
          contentType: typeof record.contentType === 'string' ? record.contentType : '',
          body: record.body,
          bodyBytes: Number(record.bodyBytes) || 0,
          truncated: record.truncated === true,
          complete: record.complete !== false,
        }
        summary = message.slice(0, markerAt).trimEnd()
      }
    } catch { /* A damaged or older error stays readable as text. */ }
  }
  const upstreamSummary = /^上游返回\s+([1-5]\d{2})[:：] ?/.exec(summary)
  const httpStatus = /HTTP\s+([1-5]\d{2})/i.exec(summary)?.[1]
  const status = upstream?.status ? String(upstream.status) : upstreamSummary?.[1] || httpStatus
  const bodyKind = upstream ? 'upstream' : /(?:请求失败|连接超时|timeout|timed out|network error|failed to fetch)/i.test(summary)
    ? 'request' : 'summary'
  const oldUpstream = upstreamSummary ? summary.slice(upstreamSummary[0].length).trim() : ''
  return {
    title: status ? t('{status}：模型获取失败', { status: `HTTP ${status}` }) : t('模型获取失败'),
    message: summary,
    ...(status ? { status } : {}),
    ...(upstream ? { upstream } : {}),
    body: upstream?.body ?? (oldUpstream || summary),
    bodyKind: upstream ? 'upstream' : bodyKind,
  }
}

function CopyIcon() {
  return <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
    <rect x='9' y='9' width='13' height='13' rx='2' /><path d='M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1' />
  </svg>
}

export function ModelsFetchError({ message }: { message: string }) {
  const details = React.useMemo(() => parseModelFetchError(message), [message])
  const bytes = new TextEncoder().encode(details.body).length
  const copiedTimeout = React.useRef<number | null>(null)
  const [copied, setCopied] = React.useState(false)
  React.useEffect(() => () => {
    if (copiedTimeout.current !== null) window.clearTimeout(copiedTimeout.current)
  }, [])

  async function copyOriginal(): Promise<void> {
    if (!details.body) return
    const bridge = window as unknown as { wbApp?: { toast?: (text: string, kind?: 'err' | 'ok') => void } }
    try {
      await navigator.clipboard.writeText(details.body)
      setCopied(true)
      if (copiedTimeout.current !== null) window.clearTimeout(copiedTimeout.current)
      copiedTimeout.current = window.setTimeout(() => { setCopied(false); copiedTimeout.current = null }, 1600)
    } catch {
      bridge.wbApp?.toast?.(t('无法访问剪贴板，请选中原文手动复制。'), 'err')
    }
  }

  const label = details.bodyKind === 'upstream' ? t('上游原始响应')
    : details.bodyKind === 'request' ? t('请求错误（未收到上游响应）') : t('错误详情')
  const noResponse = details.bodyKind === 'upstream' && !details.body && details.upstream?.complete !== false
  const body = details.body || (noResponse ? t('（上游返回空正文）') : t('（尚无可复制的上游响应正文）'))

  return (
    <div className='mf-error flex min-w-0 flex-col gap-3.5'>
      <Alert variant='destructive' className='mf-error-summary flex items-start gap-2.5 rounded-sm border px-3.5 py-3'>
        <span aria-hidden='true' className='mt-0.5 inline-flex size-4 shrink-0 items-center justify-center'>
          <svg width='16' height='16' viewBox='0 0 20 20' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' strokeLinejoin='round'><circle cx='10' cy='10' r='7.5' /><path d='M10 6v4.4m0 3.2v.1' /></svg>
        </span>
        <div className='min-w-0 flex-1'>
          <AlertTitle className='text-[12.5px] leading-[1.55]'>{details.title}</AlertTitle>
          <AlertDescription className='mt-1 text-[11.5px] leading-[1.6]'>{details.message}</AlertDescription>
        </div>
        {details.status ? <Badge variant={details.status.startsWith('2') ? 'warning' : 'destructive'} shape='tag'>HTTP {details.status}</Badge> : null}
      </Alert>
      <section className='mf-error-response flex min-h-0 flex-1 flex-col overflow-hidden rounded-md border border-border bg-surface-2' aria-label={label}>
        <header className='mf-error-response-head flex min-h-[40px] shrink-0 items-center gap-2 border-b border-hairline px-3'>
          <span className='min-w-0 truncate text-[11.5px] font-semibold text-foreground'>{label}</span>
          <span className='shrink-0 font-mono text-[10px] tabular-nums text-muted-foreground'>{t('{n} 字节', { n: details.upstream?.bodyBytes || bytes })}</span>
          {details.upstream?.contentType ? <Badge variant='outline' shape='tag' className='ml-1'>{details.upstream.contentType}</Badge> : null}
          {details.status && !details.upstream?.contentType ? <Badge variant='outline' shape='tag' className='ml-1'>HTTP {details.status}</Badge> : null}
          <Button variant='outline' size='xs' className='ml-auto h-6 gap-1.5 px-2' onClick={() => { void copyOriginal() }} disabled={!details.body}>
            <CopyIcon />{copied ? t('已复制') : t('复制原文')}
          </Button>
        </header>
        <pre role='region' aria-label={label} tabIndex={0} className='mf-error-response-code m-0 min-h-[92px] flex-1 overflow-auto whitespace-pre-wrap px-3.5 py-3 font-mono text-[11px] leading-[1.65] text-subtle [overflow-wrap:anywhere] focus-visible:outline-none focus-visible:shadow-focus'>{body}</pre>
        <footer className='flex min-h-[30px] shrink-0 items-center gap-2 border-t border-hairline bg-surface px-3 text-[10px] text-muted-foreground'>
          {details.upstream?.truncated ? <span>{t('响应过长，显示前 {n} 字节', { n: bytes })}</span>
            : details.upstream?.complete === false ? <span>{t('响应传输中断，以下是已收到的部分内容')}</span>
              : noResponse ? <span>{t('上游未返回响应正文')}</span>
                : details.bodyKind === 'request' ? <span>{t('请求未能到达上游服务')}</span>
                : <span>{t('上游实际返回，可直接复制排查')}</span>}
          {details.upstream?.contentType ? <span className='ml-auto'>{details.upstream.contentType}</span> : null}
          {details.status ? <span className={details.upstream?.contentType ? '' : 'ml-auto'}>HTTP {details.status}</span> : null}
        </footer>
      </section>
    </div>
  )
}
