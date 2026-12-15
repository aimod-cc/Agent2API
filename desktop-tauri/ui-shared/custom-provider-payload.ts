/**
 * 自定义提供商的「自定义请求头（headers）」与「自定义请求体（extraBody / extraBodyMode）」
 * 前端共享校验与归一化工具（桌面端与手机端共用，与后端 `core::custom_providers` 保持同一口径）。
 */

export type CustomHeaderRow = {
  key: string
  value: string
}

export type ExtraBodyMode = 'default' | 'override'
export type ImagesEditStyle = 'multipart' | 'json'

export type CustomHeadersRecord = Record<string, string>
export type CustomExtraBodyRecord = Record<string, unknown>

export type TranslateFn = (key: string, params?: Record<string, string | number>) => string

export const MAX_CUSTOM_HEADERS = 16
export const MAX_HEADER_NAME_CHARS = 64
export const MAX_HEADER_VALUE_CHARS = 512

export const MAX_EXTRA_BODY_ENTRIES = 32
export const MAX_EXTRA_BODY_KEY_CHARS = 64
export const MAX_EXTRA_BODY_JSON_BYTES = 16 * 1024
export const MAX_EXTRA_BODY_DEPTH = 8

const FORBIDDEN_HEADER_NAMES = new Set([
  'host',
  'content-length',
  'transfer-encoding',
  'connection',
])

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function hasHeaderControlChars(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if (code === 0 || code === 10 || code === 13 || (code < 32 && code !== 9) || code === 127) {
      return true
    }
  }
  return false
}

function hasControlChars(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i)
    if (code < 32 || code === 127) return true
  }
  return false
}

function isProtectedExtraBodyKey(key: string): boolean {
  return key === 'model' || key === 'stream' || key.startsWith('_wb_')
}

function jsonDepth(value: unknown): number {
  if (Array.isArray(value)) {
    let max = 0
    for (const item of value) {
      const depth = jsonDepth(item)
      if (depth > max) max = depth
    }
    return 1 + max
  }
  if (isPlainObject(value)) {
    let max = 0
    for (const item of Object.values(value)) {
      const depth = jsonDepth(item)
      if (depth > max) max = depth
    }
    return 1 + max
  }
  return 1
}

function utf8ByteLength(text: string): number {
  if (typeof TextEncoder !== 'undefined') {
    return new TextEncoder().encode(text).length
  }
  return text.length
}

function canonicalValue(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonicalValue)
  }
  if (isPlainObject(value)) {
    const sorted: Record<string, unknown> = {}
    for (const key of Object.keys(value).sort()) {
      sorted[key] = canonicalValue(value[key])
    }
    return sorted
  }
  return value
}

export function normalizeExtraBodyMode(raw: unknown): ExtraBodyMode {
  return typeof raw === 'string' && raw.trim().toLowerCase() === 'override'
    ? 'override'
    : 'default'
}

export function normalizeOptionalImagesEditStyle(raw: unknown): ImagesEditStyle | undefined {
  if (typeof raw !== 'string') return undefined
  const text = raw.trim().toLowerCase()
  if (text === 'json') return 'json'
  if (text === 'multipart') return 'multipart'
  return undefined
}

export function normalizeImagesEditStyle(raw: unknown): ImagesEditStyle {
  return normalizeOptionalImagesEditStyle(raw) ?? 'multipart'
}

export function normalizeHeadersRecord(raw: unknown): CustomHeadersRecord {
  if (!isPlainObject(raw)) return {}
  const out: CustomHeadersRecord = {}
  for (const [key, value] of Object.entries(raw)) {
    const cleanKey = key.trim()
    const cleanValue = typeof value === 'string' ? value.trim() : ''
    if (!cleanKey || !cleanValue) continue
    out[cleanKey] = cleanValue
  }
  return out
}

export function normalizeExtraBodyRecord(raw: unknown): CustomExtraBodyRecord {
  if (!isPlainObject(raw)) return {}
  return { ...raw }
}

export function headersRecordToRows(raw: unknown): CustomHeaderRow[] {
  const normalized = normalizeHeadersRecord(raw)
  return Object.entries(normalized).map(([key, value]) => ({ key, value }))
}

export function parseHeaderRows(
  rows: readonly CustomHeaderRow[],
  t: TranslateFn,
): { headers: CustomHeadersRecord } | { error: string } {
  const headers: CustomHeadersRecord = {}
  const seenLower = new Set<string>()
  let count = 0
  for (const row of rows) {
    const key = row.key.trim()
    const value = row.value.trim()
    if (!key && !value) continue
    if (!key || !value) {
      return { error: t('自定义请求头的名称与值都不能为空') }
    }
    if (count >= MAX_CUSTOM_HEADERS) {
      return { error: t('自定义请求头最多配置 {max} 条', { max: MAX_CUSTOM_HEADERS }) }
    }
    if (key.includes(':') || /\s/.test(key) || hasHeaderControlChars(key)) {
      return { error: t('请求头名「{name}」不合法（不能含空白、冒号或控制字符）', { name: key }) }
    }
    if (hasHeaderControlChars(value)) {
      return { error: t('请求头「{name}」的值不能包含换行或控制字符', { name: key }) }
    }
    const lower = key.toLowerCase()
    if (FORBIDDEN_HEADER_NAMES.has(lower)) {
      return { error: t('不允许覆盖传输请求头「{name}」', { name: key }) }
    }
    if ([...key].length > MAX_HEADER_NAME_CHARS) {
      return { error: t('请求头名最长 {max} 个字符', { max: MAX_HEADER_NAME_CHARS }) }
    }
    if ([...value].length > MAX_HEADER_VALUE_CHARS) {
      return { error: t('请求头值最长 {max} 个字符', { max: MAX_HEADER_VALUE_CHARS }) }
    }
    if (seenLower.has(lower)) {
      return { error: t('请求头名「{name}」重复（不区分大小写）', { name: key }) }
    }
    seenLower.add(lower)
    headers[key] = value
    count += 1
  }
  return { headers }
}

export function formatExtraBodyDraft(raw: unknown): string {
  const normalized = normalizeExtraBodyRecord(raw)
  if (!Object.keys(normalized).length) return ''
  return JSON.stringify(normalized, null, 2)
}

export function parseExtraBodyDraft(
  text: string,
  t: TranslateFn,
): { extraBody: CustomExtraBodyRecord } | { error: string } {
  const trimmed = text.trim()
  if (!trimmed) return { extraBody: {} }
  let parsed: unknown
  try {
    parsed = JSON.parse(trimmed)
  } catch {
    return { error: t('自定义请求体必须是合法的 JSON 对象（例如 {"safety_identifier": "usr_123"}）') }
  }
  if (!isPlainObject(parsed)) {
    return { error: t('自定义请求体必须是 JSON 对象（不能是数组或基础类型）') }
  }
  const entries = Object.entries(parsed)
  if (entries.length > MAX_EXTRA_BODY_ENTRIES) {
    return { error: t('自定义请求体最多包含 {max} 个顶层字段', { max: MAX_EXTRA_BODY_ENTRIES }) }
  }
  const out: CustomExtraBodyRecord = {}
  for (const [rawKey, value] of entries) {
    const key = rawKey.trim()
    if (!key) {
      return { error: t('自定义请求体的字段名不能为空') }
    }
    if (hasControlChars(key)) {
      return { error: t('自定义请求体字段名「{name}」不能包含控制字符', { name: key }) }
    }
    if ([...key].length > MAX_EXTRA_BODY_KEY_CHARS) {
      return { error: t('自定义请求体字段名最长 {max} 个字符', { max: MAX_EXTRA_BODY_KEY_CHARS }) }
    }
    if (isProtectedExtraBodyKey(key)) {
      return { error: t('自定义请求体不允许修改受保护字段「{name}」（model、stream 与 _wb_* 由网关统一管理）', { name: key }) }
    }
    if (Object.prototype.hasOwnProperty.call(out, key)) {
      return { error: t('自定义请求体包含重复字段名「{name}」', { name: key }) }
    }
    if (jsonDepth(value) > MAX_EXTRA_BODY_DEPTH) {
      return { error: t('自定义请求体字段「{name}」嵌套超过 {max} 层', { name: key, max: MAX_EXTRA_BODY_DEPTH }) }
    }
    out[key] = value
  }
  if (utf8ByteLength(JSON.stringify(out)) > MAX_EXTRA_BODY_JSON_BYTES) {
    return { error: t('自定义请求体序列化后不能超过 {kb} KB', { kb: MAX_EXTRA_BODY_JSON_BYTES / 1024 }) }
  }
  return { extraBody: out }
}

export function headersEqual(left: unknown, right: CustomHeadersRecord): boolean {
  const a = normalizeHeadersRecord(left)
  return JSON.stringify(canonicalValue(a)) === JSON.stringify(canonicalValue(right))
}

export function extraBodyEqual(left: unknown, right: CustomExtraBodyRecord): boolean {
  const a = normalizeExtraBodyRecord(left)
  return JSON.stringify(canonicalValue(a)) === JSON.stringify(canonicalValue(right))
}
