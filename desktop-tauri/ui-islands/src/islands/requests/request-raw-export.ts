import type { DebugTraffic, RawState } from '../request-raw-panes'
import type { RequestRow } from './request-detail-pane'

export type RawTrafficExportPayload = {
  schema_version: 1
  request_id: string
  exported_at: string
  redacted: true
  truncated: boolean
  truncated_sources?: string[]
  meta: Record<string, unknown>
  request: {
    url: string | null
    provider: string | null
    headers: unknown
    body: unknown
  }
  response: {
    status: number | null
    headers: unknown
    body: unknown
    stream_raw: string | null
  }
  gateway_error: {
    status: number | string | null
    error: unknown
    attempts?: unknown
    attempt_details?: unknown
  } | null
  downstream?: {
    request_body: unknown
    response_body: unknown
    truncated: boolean
  }
}

function pad2(n: number): string {
  return String(n).padStart(2, '0')
}

export function formatLocalIso(date: Date): string {
  const year = date.getFullYear()
  const month = pad2(date.getMonth() + 1)
  const day = pad2(date.getDate())
  const hours = pad2(date.getHours())
  const minutes = pad2(date.getMinutes())
  const seconds = pad2(date.getSeconds())
  const offsetMinutes = -date.getTimezoneOffset()
  const sign = offsetMinutes >= 0 ? '+' : '-'
  const abs = Math.abs(offsetMinutes)
  const offH = pad2(Math.floor(abs / 60))
  const offM = pad2(abs % 60)
  return `${year}-${month}-${day}T${hours}:${minutes}:${seconds}${sign}${offH}:${offM}`
}

export function formatTimestampForFilename(date: Date): string {
  return [
    date.getFullYear(),
    pad2(date.getMonth() + 1),
    pad2(date.getDate()),
    '-',
    pad2(date.getHours()),
    pad2(date.getMinutes()),
    pad2(date.getSeconds()),
  ].join('')
}

function sanitizeFilenamePart(value: string): string {
  const cleaned = value
    .trim()
    .replace(/[\\/:*?"<>|\s]+/g, '_')
    .replace(/^_+|_+$/g, '')
  return (cleaned || 'request').slice(0, 80)
}

function resolveDate(ts: unknown, fallback: Date): Date {
  if (typeof ts === 'number' && Number.isFinite(ts) && ts > 0) {
    return new Date(ts)
  }
  if (typeof ts === 'string' && ts.trim() !== '') {
    const asNum = Number(ts)
    if (Number.isFinite(asNum) && asNum > 0) return new Date(asNum)
    const parsed = Date.parse(ts)
    if (Number.isFinite(parsed)) return new Date(parsed)
  }
  return fallback
}

export function buildRawTrafficExportFilename(
  requestId: string,
  ts?: unknown,
  now: Date = new Date(),
): string {
  const safeId = sanitizeFilenamePart(requestId)
  const stamp = formatTimestampForFilename(resolveDate(ts, now))
  return `${safeId}_${stamp}_raw.json`
}

function tryParseJson(value: unknown): unknown {
  if (value === null || value === undefined) return null
  if (typeof value !== 'string') return value
  const trimmed = value.trim()
  if (!trimmed) return null
  const first = trimmed[0]
  if (first !== '{' && first !== '[' && first !== '"') return value
  try {
    return JSON.parse(trimmed)
  } catch {
    return value
  }
}

function findHeaderValue(headers: unknown, name: string): string {
  if (!headers || typeof headers !== 'object' || Array.isArray(headers)) return ''
  const target = name.toLowerCase()
  for (const [key, val] of Object.entries(headers as Record<string, unknown>)) {
    if (key.toLowerCase() === target) {
      if (Array.isArray(val)) return val.map(v => String(v ?? '')).join(', ')
      return String(val ?? '')
    }
  }
  return ''
}

export function isSsePayload(text: string, responseHeaders: unknown): boolean {
  const contentType = findHeaderValue(responseHeaders, 'content-type').toLowerCase()
  if (contentType.includes('text/event-stream')) return true
  const trimmed = text.trimStart()
  if (!trimmed) return false
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) return false
  const lines = trimmed.split(/\r?\n/, 6)
  return lines.some(line => /^(?:data|event|id|retry):/.test(line))
}

function compactObject(entries: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {}
  for (const [key, value] of Object.entries(entries)) {
    if (value !== undefined && value !== null && value !== '') {
      out[key] = value
    }
  }
  return out
}

function normalizeStatus(value: unknown): number | null {
  if (typeof value === 'number' && Number.isFinite(value)) return value
  if (typeof value === 'string' && value.trim() !== '') {
    const num = Number(value)
    if (Number.isFinite(num)) return num
  }
  return null
}

export function buildRawTrafficExport({
  traffic,
  row,
  raw,
  now = new Date(),
}: {
  traffic: DebugTraffic
  row?: RequestRow | null
  raw?: RawState
  now?: Date
}): RawTrafficExportPayload {
  const requestId = String(traffic.id ?? row?.id ?? '').trim()
  const requestHeaders = tryParseJson(traffic.requestHeaders)
  const requestBody = tryParseJson(traffic.requestBody)
  const responseHeaders = tryParseJson(traffic.responseHeaders)

  const rawResponseText = traffic.responseBody === null || traffic.responseBody === undefined
    ? ''
    : String(traffic.responseBody)

  let responseBody: unknown = null
  let streamRaw: string | null = null
  if (rawResponseText.trim() !== '') {
    if (isSsePayload(rawResponseText, responseHeaders)) {
      streamRaw = rawResponseText
    } else {
      responseBody = tryParseJson(rawResponseText)
    }
  }

  const downstreamLoaded = typeof raw === 'object' && raw !== null && 'body' in raw ? raw : null
  const upstreamTruncated = Boolean(traffic.truncated)
  const downstreamTruncated = Boolean(downstreamLoaded?.truncated || downstreamLoaded?.body?.truncated)
  const truncatedSources: string[] = []
  if (upstreamTruncated) truncatedSources.push('upstream')
  if (downstreamTruncated) truncatedSources.push('downstream')

  const hasGatewayError = Boolean(
    row && (
      (row.error !== undefined && row.error !== null && String(row.error).trim() !== '')
      || (Array.isArray(row.attemptDetails) && row.attemptDetails.some(item => item?.error))
    ),
  )

  const gatewayError = hasGatewayError && row
    ? {
        status: row.status ?? null,
        error: row.error ?? null,
        ...(row.attempts !== undefined && row.attempts !== null ? { attempts: row.attempts } : {}),
        ...(Array.isArray(row.attemptDetails) && row.attemptDetails.length > 0
          ? { attempt_details: row.attemptDetails }
          : {}),
      }
    : null

  const meta = compactObject({
    ts: traffic.ts ?? row?.ts,
    model: row?.model,
    client_model: row?.clientModel,
    upstream_model: row?.upstreamModel,
    account_id: row?.accountId,
    account_name: row?.accountName,
    client_protocol: row?.clientProtocol,
    upstream_protocol: row?.upstreamProtocol,
    is_stream: row?.isStream,
    duration_ms: row?.durationMs,
    first_response_ms: row?.firstResponseMs,
    downstream_request_id: row?.downstreamRequestId,
    upstream_request_id: row?.upstreamRequestId,
  })

  const payload: RawTrafficExportPayload = {
    schema_version: 1,
    request_id: requestId,
    exported_at: formatLocalIso(now),
    redacted: true,
    truncated: truncatedSources.length > 0,
    ...(truncatedSources.length > 0 ? { truncated_sources: truncatedSources } : {}),
    meta,
    request: {
      url: traffic.url ? String(traffic.url) : null,
      provider: traffic.provider ? String(traffic.provider) : (row?.provider ? String(row.provider) : null),
      headers: requestHeaders,
      body: requestBody,
    },
    response: {
      status: normalizeStatus(traffic.status),
      headers: responseHeaders,
      body: responseBody,
      stream_raw: streamRaw,
    },
    gateway_error: gatewayError,
  }

  if (downstreamLoaded) {
    payload.downstream = {
      request_body: tryParseJson(downstreamLoaded.body.requestBody),
      response_body: tryParseJson(downstreamLoaded.body.responseBody),
      truncated: downstreamTruncated,
    }
  }

  return payload
}

export function downloadRawTrafficJson(
  payload: RawTrafficExportPayload,
  filename: string,
): void {
  const json = `${JSON.stringify(payload, null, 2)}\n`
  const blob = new Blob([json], { type: 'application/json;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  link.style.display = 'none'
  document.body.append(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 60_000)
}
