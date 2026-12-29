import type { DebugTraffic, ErrorAttemptTraffic, RawState } from '../request-raw-panes'
import type { RequestRow } from './request-detail-pane'

export const PRETTY_JSON_LIMIT_BYTES = 1024 * 1024
export const REVOKE_OBJECT_URL_DELAY_MS = 5_000

const REDACTED_MARKER = '[redacted]'

const SENSITIVE_HEADER_KEYS = new Set([
  'authorization',
  'proxyauthorization',
  'xauthorization',
  'cookie',
  'cookie2',
  'cookies',
  'setcookie',
  'xapikey',
  'apikey',
  'xgoogapikey',
  'xapisecret',
  'xauthtoken',
  'xaccesstoken',
  'xrefreshtoken',
  'xsessiontoken',
  'xsecuritytoken',
  'xacssecuritytoken',
  'xsignature',
  'xcloudidetoken',
  'dpop',
])

const HEADER_FIELD_KEYS = [
  'headers',
  'requestHeaders',
  'request_headers',
  'responseHeaders',
  'response_headers',
] as const

export type RawTrafficRedaction = {
  upstream: 'host_redacted'
  upstream_redacted: true
  downstream: 'not_forced' | 'not_loaded'
  downstream_headers_redacted: boolean
  downstream_body_redacted: false
  gateway_error_redacted: false
  note: string
}

export type RawTrafficExportErrorAttempt = {
  attempt: number
  ts: number | null
  last_ts: number | null
  occurrences: number
  category: string
  reason: string
  provider: string | null
  account: string | null
  request: {
    url: string | null
    headers: unknown
    body: unknown
  }
  response: {
    status: number | null
    headers: unknown
    body: unknown
    stream_raw: string | null
  }
}

export type RawTrafficExportPayload = {
  schema_version: 1
  request_id: string
  exported_at: string
  capture_mode?: string
  redaction: RawTrafficRedaction
  downstream_loaded: boolean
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
  error_attempts?: RawTrafficExportErrorAttempt[]
  gateway_error: {
    status: number | string | null
    error: unknown
    attempts?: unknown
    attempt_details?: unknown
  } | null
  downstream?: {
    request_headers?: unknown
    response_headers?: unknown
    headers?: unknown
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
    .replace(/[\x00-\x1f\x7f\\/:*?"<>|\s]+/g, '_')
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

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function normalizeHeaderKey(name: string): string {
  return name.toLowerCase().replace(/[^a-z0-9]/g, '')
}

function redactHeaderMap(value: Record<string, unknown>): Record<string, unknown> {
  const next: Record<string, unknown> = {}
  for (const [key, val] of Object.entries(value)) {
    next[key] = SENSITIVE_HEADER_KEYS.has(normalizeHeaderKey(key)) ? REDACTED_MARKER : val
  }
  return next
}

function redactSensitiveHeaders(value: unknown): unknown {
  const parsed = tryParseJson(value)
  if (!isRecord(parsed)) return parsed
  return redactHeaderMap(parsed)
}

function redactTopLevelHeaderFields(value: unknown): unknown {
  if (!isRecord(value)) return value
  let copied: Record<string, unknown> | null = null
  for (const key of HEADER_FIELD_KEYS) {
    if (Object.prototype.hasOwnProperty.call(value, key) && isRecord(value[key])) {
      copied ??= { ...value }
      copied[key] = redactHeaderMap(value[key])
    }
  }
  return copied ?? value
}

function findHeaderValue(headers: unknown, name: string): string {
  if (!isRecord(headers)) return ''
  const target = name.toLowerCase()
  for (const [key, val] of Object.entries(headers)) {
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

function stringByteEstimate(text: string, remaining: number): number {
  const len = text.length
  if (len + 2 > remaining) return remaining + 1
  if (len * 3 + 2 <= remaining) return len + 2
  let total = 2
  for (let i = 0; i < len; i += 1) {
    const code = text.charCodeAt(i)
    total += code > 0x7f ? (code > 0x7ff ? 3 : 2) : 1
    if (total > remaining) return total
  }
  return total
}

function exceedsJsonByteLimit(root: unknown, limit: number): boolean {
  const seen = new WeakSet<object>()
  const stack: unknown[] = [root]
  let total = 0

  while (stack.length > 0) {
    const current = stack.pop()
    if (typeof current === 'string') {
      total += stringByteEstimate(current, limit - total)
    } else if (current === null || current === undefined) {
      total += 4
    } else if (typeof current === 'boolean') {
      total += current ? 4 : 5
    } else if (typeof current === 'number') {
      total += String(current).length
    } else if (typeof current === 'object') {
      if (seen.has(current)) continue
      seen.add(current)
      if (Array.isArray(current)) {
        total += current.length + 2
        for (let i = current.length - 1; i >= 0; i -= 1) {
          stack.push(current[i])
        }
      } else {
        const entries = Object.entries(current as Record<string, unknown>)
        total += entries.length * 2 + 2
        for (let i = entries.length - 1; i >= 0; i -= 1) {
          const [key, value] = entries[i]
          total += stringByteEstimate(key, limit - total)
          if (total > limit) return true
          stack.push(value)
        }
      }
    }
    if (total > limit) return true
  }

  return false
}

export function serializeRawTrafficJson(payload: RawTrafficExportPayload): string {
  const body = exceedsJsonByteLimit(payload, PRETTY_JSON_LIMIT_BYTES)
    ? JSON.stringify(payload)
    : JSON.stringify(payload, null, 2)
  return `${body}\n`
}

function formatErrorAttemptForExport(item: ErrorAttemptTraffic, index: number): RawTrafficExportErrorAttempt {
  const reqHeaders = tryParseJson(item.requestHeaders)
  const reqBody = tryParseJson(item.requestBody)
  const resHeaders = tryParseJson(item.responseHeaders)
  let resBody: unknown = null
  let streamRaw: string | null = null
  if (typeof item.responseBody === 'string') {
    if (item.responseBody.trim() !== '') {
      if (isSsePayload(item.responseBody, resHeaders)) {
        streamRaw = item.responseBody
      } else {
        resBody = tryParseJson(item.responseBody)
      }
    }
  } else if (item.responseBody !== null && item.responseBody !== undefined) {
    resBody = item.responseBody
  }
  const ts = normalizeStatus(item.ts)
  const lastTs = normalizeStatus(item.lastTs)
  return {
    attempt: normalizeStatus(item.attempt) ?? (index + 1),
    ts,
    last_ts: lastTs ?? ts,
    occurrences: Math.max(1, normalizeStatus(item.occurrences) ?? 1),
    category: String(item.category ?? '').trim() || 'non_retryable_error',
    reason: String(item.reason ?? '').trim(),
    provider: item.provider ? String(item.provider) : null,
    account: item.account ? String(item.account) : null,
    request: {
      url: item.url ? String(item.url) : null,
      headers: reqHeaders,
      body: reqBody,
    },
    response: {
      status: normalizeStatus(item.status),
      headers: resHeaders,
      body: resBody,
      stream_raw: streamRaw,
    },
  }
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
  const captureMode = typeof traffic.captureMode === 'string' && traffic.captureMode.trim() !== ''
    ? traffic.captureMode.trim()
    : undefined
  const errorAttempts = Array.isArray(traffic.errorAttempts)
    ? traffic.errorAttempts
      .filter((item): item is ErrorAttemptTraffic => isRecord(item))
      .map((item, idx) => formatErrorAttemptForExport(item, idx))
    : []

  let responseBody: unknown = null
  let streamRaw: string | null = null
  if (typeof traffic.responseBody === 'string') {
    if (traffic.responseBody.trim() !== '') {
      if (isSsePayload(traffic.responseBody, responseHeaders)) {
        streamRaw = traffic.responseBody
      } else {
        responseBody = tryParseJson(traffic.responseBody)
      }
    }
  } else if (traffic.responseBody !== null && traffic.responseBody !== undefined) {
    responseBody = traffic.responseBody
  }

  const downstreamLoaded = typeof raw === 'object' && raw !== null && 'body' in raw ? raw : null
  const hasDownstream = Boolean(downstreamLoaded)
  const upstreamTruncated = Boolean(traffic.truncated)
  const downstreamTruncated = Boolean(downstreamLoaded?.truncated || downstreamLoaded?.body?.truncated)
  const truncatedSources: string[] = []
  if (upstreamTruncated) truncatedSources.push('upstream')
  if (downstreamTruncated) truncatedSources.push('downstream')

  const hasGatewayError = Boolean(
    row && (
      (typeof row.error === 'string' ? row.error.trim() !== '' : row.error !== undefined && row.error !== null)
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

  const redaction: RawTrafficRedaction = {
    upstream: 'host_redacted',
    upstream_redacted: true,
    downstream: hasDownstream ? 'not_forced' : 'not_loaded',
    downstream_headers_redacted: hasDownstream,
    downstream_body_redacted: false,
    gateway_error_redacted: false,
    note: hasDownstream
      ? '上游请求/响应已由网关按调试规则脱敏；导出时仅对下游常见敏感请求/响应头做兜底脱敏，下游正文与网关错误未强制脱敏，外发前请人工核查'
      : '上游请求/响应已由网关按调试规则脱敏；本次未加载下游报文，网关错误未强制脱敏，外发前请人工核查',
  }

  const payload: RawTrafficExportPayload = {
    schema_version: 1,
    request_id: requestId,
    exported_at: formatLocalIso(now),
    ...(captureMode ? { capture_mode: captureMode } : {}),
    redaction,
    downstream_loaded: hasDownstream,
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
    ...(errorAttempts.length > 0 ? { error_attempts: errorAttempts } : {}),
    gateway_error: gatewayError,
  }

  if (downstreamLoaded) {
    const body = downstreamLoaded.body
    const rawReqHeaders = body.requestHeaders !== undefined ? body.requestHeaders : body.request_headers
    const rawResHeaders = body.responseHeaders !== undefined ? body.responseHeaders : body.response_headers
    const rawHeaders = body.headers
    payload.downstream = {
      ...(rawReqHeaders !== undefined && rawReqHeaders !== null
        ? { request_headers: redactSensitiveHeaders(rawReqHeaders) }
        : {}),
      ...(rawResHeaders !== undefined && rawResHeaders !== null
        ? { response_headers: redactSensitiveHeaders(rawResHeaders) }
        : {}),
      ...(rawHeaders !== undefined && rawHeaders !== null
        ? { headers: redactSensitiveHeaders(rawHeaders) }
        : {}),
      request_body: redactTopLevelHeaderFields(tryParseJson(body.requestBody)),
      response_body: redactTopLevelHeaderFields(tryParseJson(body.responseBody)),
      truncated: downstreamTruncated,
    }
  }

  return payload
}

export function downloadRawTrafficJson(
  payload: RawTrafficExportPayload,
  filename: string,
): void {
  const json = serializeRawTrafficJson(payload)
  const blob = new Blob([json], { type: 'application/json;charset=utf-8' })
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = filename
  link.style.display = 'none'
  document.body.append(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), REVOKE_OBJECT_URL_DELAY_MS)
}
