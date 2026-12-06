import { getStore } from './accounts-store'
import { t } from '../i18n'
import { formatTime, type AccountRecord, type UsageEntry } from './accounts-shared'
import {
  isUsageVerificationRequiredCode, mergeUsageQueryRow, usageFailureMessage, usageQueryFailureStatus,
  usageQueryNoticeOf, usageQueryNoticeToneOf, USAGE_NOT_CONFIGURED_CODE,
  type UsageQueryDiagnostics, type UsageQueryRow,
} from '../../../ui-shared/usage-query-state'
import { usageHeadlineAmountOf } from '../../../ui-shared/usage-readings'

export const NOT_CONFIGURED_CODE = USAGE_NOT_CONFIGURED_CODE

export type UsageSettlementOutcome = 'updated' | 'unchanged' | 'failed' | 'timeout' | 'cancelled'

/** 本次查询刚落地的瞬时反馈（用于 4.5s 内显示绿闪 / 差额 / 手动核对结果 / 新失败高亮） */
export type UsageSettlement = {
  requestId?: string
  outcome: UsageSettlementOutcome
  delta: number | null
  settledAt: number
  manual?: boolean
}

const usageMap = new Map<string, UsageEntry>()
const queryRows = new Map<string, UsageQueryRow>()
const settlements = new Map<string, UsageSettlement>()

export const usageEntries = (): ReadonlyMap<string, UsageEntry> => usageMap
export const usageRowOf = (id: string): UsageQueryRow | undefined => queryRows.get(id)
export const usageSettlementOf = (id: string): UsageSettlement | undefined => settlements.get(id)

export function markUsageStale(id: string): void {
  const row = queryRows.get(id)
  if (row) saveUsageRow({ ...row, stale: true })
}

export function recordUsageCancelled(id: string, requestId?: string): void {
  settlements.set(id, { requestId, outcome: 'cancelled', delta: null, settledAt: Date.now() })
}

export function usageFailureOf(entry: UsageEntry): {
  message: string
  notConfigured: boolean
  notice: string | null
  noticeTone: 'warn' | 'muted'
  verificationRequired: boolean
} | null {
  if (entry === undefined || entry === null) return null
  if (typeof entry === 'string') {
    return { message: entry, notConfigured: false, notice: null, noticeTone: 'muted', verificationRequired: false }
  }
  if (!entry.error) return null
  return {
    message: usageFailureMessage({ error: String(entry.error), code: entry.code as UsageQueryRow['code'],
      diagnostics: entry.diagnostics as UsageQueryDiagnostics | undefined }, t),
    notConfigured: entry.code === NOT_CONFIGURED_CODE,
    notice: usageQueryNoticeOf(entry.code, t),
    noticeTone: usageQueryNoticeToneOf(entry.code),
    verificationRequired: isUsageVerificationRequiredCode(entry.code),
  }
}

function object(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null
}

function extractNumericAmount(usage: Record<string, unknown> | null | undefined): { value: number; unit: string } | null {
  const headline = usageHeadlineAmountOf(usage)
  if (!headline || headline.unlimited || headline.value === null) return null
  return { value: headline.value, unit: headline.unit }
}

function usageContentEqual(
  prev: Record<string, unknown> | null | undefined,
  next: Record<string, unknown> | null | undefined,
): boolean {
  if (!prev || !next) return false
  try {
    return JSON.stringify(prev) === JSON.stringify(next)
  } catch {
    return false
  }
}

function saveUsageRow(row: UsageQueryRow): void {
  queryRows.set(row.id!, row)
  usageMap.set(row.id!, row.error ? {
    error: row.error, code: row.code, diagnostics: row.diagnostics, lastUsage: row.lastUsage,
    lastSuccessAt: row.lastSuccessAt, stale: row.stale, requestId: row.requestId,
  } : row.usage ? { ...row.usage, stale: row.stale } : undefined)
}

/** 开始重试不代表查询成功，已有失败提示和历史读数必须保留。 */
export function putUsage(id: string, entry: UsageEntry, at: number): void {
  if (entry === null || entry === undefined) return
  const failure = usageFailureOf(entry)
  const row: UsageQueryRow = failure ? {
    id, error: failure.message, diagnostics: typeof entry === 'object' ? entry.diagnostics as UsageQueryDiagnostics | undefined : undefined,
    code: typeof entry === 'object'
      && (typeof entry.code === 'string' || typeof entry.code === 'number') ? entry.code : null, at,
  } : { id, usage: object(entry), error: null, at, lastSuccessAt: at }
  saveUsageRow(mergeUsageQueryRow(row, queryRows.get(id)))
}

export function putUsageRow(value: Record<string, unknown>, at: number): boolean {
  const id = String(value.id || '')
  if (!id) return false
  const task = getStore().usageTasks.get(id)
  if (task && value.requestId === task.requestId && task.status === 'config_changed') return false
  const row: UsageQueryRow = {
    id,
    usage: object(value.usage),
    error: value.error ? String(value.error) : value.usage ? null : t('余额响应为空'),
    code: typeof value.code === 'string' || typeof value.code === 'number' ? value.code : null,
    diagnostics: object(value.diagnostics) as UsageQueryDiagnostics | null,
    at: Number(value.at) || at,
    stale: value.stale === true,
    requestId: typeof value.requestId === 'string' ? value.requestId : undefined,
  }
  if (Object.prototype.hasOwnProperty.call(value, 'lastSuccessAt')) row.lastSuccessAt = Number(value.lastSuccessAt) || 0
  if (Object.prototype.hasOwnProperty.call(value, 'lastUsage')) row.lastUsage = object(value.lastUsage)
  const previous = queryRows.get(id)
  if (previous && Number(previous.at) > Number(row.at)) return false
  const settled = mergeUsageQueryRow(row, previous)
  if (previous && JSON.stringify(previous) === JSON.stringify(settled)) return false

  // 只对「本次会话中确实刚完成的查询」记录瞬时落地反馈，避免首次进入页面加载历史缓存时误闪
  const now = Date.now()
  const isFreshAttempt = Boolean(
    (task && row.requestId && task.requestId === row.requestId)
    || (previous && Number(row.at) > Number(previous.at || 0) && now - Number(row.at) < 12_000),
  )
  if (isFreshAttempt) {
    const isManual = Boolean(task && row.requestId && task.requestId === row.requestId && task.manual === true)
    const isTimeout = row.code === 'usage_timeout' || row.code === 'usage_queue_timeout'
    if (row.error) {
      settlements.set(id, {
        requestId: row.requestId,
        outcome: isTimeout ? 'timeout' : 'failed',
        delta: null,
        settledAt: now,
        manual: isManual,
      })
    } else if (row.usage) {
      const prevWasOk = Boolean(previous && !previous.error && previous.usage)
      const unchanged = prevWasOk && usageContentEqual(previous?.usage, row.usage)
      if (unchanged && !isManual) {
        // 后台自动巡检且余额无变化：完全静默，不触发视觉闪烁。
        settlements.delete(id)
      } else {
        let delta: number | null = null
        if (prevWasOk && !unchanged) {
          const beforeNum = extractNumericAmount(previous?.usage)
          const afterNum = extractNumericAmount(row.usage)
          if (beforeNum && afterNum && beforeNum.unit === afterNum.unit) {
            const diff = Number((afterNum.value - beforeNum.value).toFixed(2))
            if (diff !== 0) delta = diff
          }
        }
        settlements.set(id, {
          requestId: row.requestId,
          outcome: unchanged ? 'unchanged' : 'updated',
          delta,
          settledAt: now,
          manual: isManual,
        })
      }
    }
  }

  saveUsageRow(settled)
  return true
}

export function usageEntryOf(account: AccountRecord): UsageEntry {
  if (account.isGuest === true) return undefined
  return usageMap.get(account.id)
}

export function usageUpdatedAtOf(account: AccountRecord): number {
  const row = queryRows.get(account.id)
  const at = row?.lastSuccessAt ?? 0
  return Number.isFinite(at) && at > 0 && at <= 8.64e15 ? at : 0
}

export function usageAttemptAtOf(account: AccountRecord): number {
  const row = queryRows.get(account.id)
  const at = row?.at ?? 0
  return Number.isFinite(at) && at > 0 && at <= 8.64e15 ? at : 0
}

export function usageFailureStatusOf(account: AccountRecord): { text: string; detail: string } | null {
  const failure = usageFailureOf(usageEntryOf(account))
  if (!failure || failure.notice) return null
  const row = queryRows.get(account.id)
  return row ? usageQueryFailureStatus(row, t, formatTime) : null
}

export function pruneUsageCache(validIds: Set<string>): boolean {
  let touched = false
  for (const id of usageMap.keys()) {
    if (validIds.has(id)) continue
    usageMap.delete(id)
    queryRows.delete(id)
    settlements.delete(id)
    touched = true
  }
  return touched
}
