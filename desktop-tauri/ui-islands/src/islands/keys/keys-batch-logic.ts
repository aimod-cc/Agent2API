import { t } from '../../i18n'
import {
  normalizeListMode,
  parseDateTimeLocalInput,
  parseMaxConcurrentDraft,
  parseUsageDraft,
  type KeyEntry,
  type KeyUsageLimit,
  type LimitPeriodKey,
  type ListMode,
  type PeriodFieldDraft,
  type UsageLimitMode,
} from './keys-types'

export type ScopeDimension = 'providers' | 'accounts' | 'routingGroups' | 'models'
export type ScopeBatchOp = 'keep' | 'overwrite' | 'add' | 'remove'
export type ExpiryBatchOp = 'keep' | 'overwrite' | 'extend'
export type ExtendUnit = 'days' | 'hours'
export type BatchUsageMode = 'keep' | UsageLimitMode

export type BatchFieldKey =
  | 'expiry'
  | ScopeDimension
  | 'maxConcurrent'
  | 'usageLimit'

export type ScopeDraft = {
  op: ScopeBatchOp
  listMode: ListMode
  values: string[]
}

export type ExpiryDraft = {
  op: ExpiryBatchOp
  overwriteInput: string
  extendAmount: string
  extendUnit: ExtendUnit
}

export type BatchUsageDraft = {
  mode: BatchUsageMode
  fields: Record<LimitPeriodKey, PeriodFieldDraft>
}

export type BatchDraft = {
  expiry: ExpiryDraft
  scopes: Record<ScopeDimension, ScopeDraft>
  maxConcurrent: {
    dirty: boolean
    input: string
  }
  usageLimit: BatchUsageDraft
}

export type BatchPatch = {
  expiresAt?: number | null
  allowedProviders?: string[]
  providerListMode?: ListMode
  allowedAccounts?: string[]
  accountListMode?: ListMode
  allowedRoutingGroups?: string[]
  routingGroupListMode?: ListMode
  allowedModels?: string[]
  modelListMode?: ListMode
  maxConcurrent?: number | null
  usageLimit?: KeyUsageLimit | null
}

export const EXTEND_PRESETS: readonly { amount: number; unit: ExtendUnit }[] = [
  { amount: 1, unit: 'days' },
  { amount: 7, unit: 'days' },
  { amount: 30, unit: 'days' },
]

export const MAX_EXTEND_DAYS = 3650
export const MAX_EXTEND_HOURS = 87600

const MS_PER_HOUR = 60 * 60 * 1000
const MS_PER_DAY = 24 * MS_PER_HOUR

export function parseExtendDurationMs(
  amountRaw: string,
  unit: ExtendUnit,
): { ok: true; ms: number; amount: number; unit: ExtendUnit } | { ok: false; error: string } {
  const trimmed = amountRaw.trim()
  if (!trimmed) {
    return { ok: false, error: t('请输入顺延时间') }
  }
  const num = Number(trimmed)
  if (!Number.isFinite(num) || !Number.isInteger(num) || num <= 0) {
    return { ok: false, error: t('顺延时间须为正整数') }
  }
  const max = unit === 'days' ? MAX_EXTEND_DAYS : MAX_EXTEND_HOURS
  if (num > max) {
    return {
      ok: false,
      error:
        unit === 'days'
          ? t('顺延天数不能超过 {max} 天', { max: MAX_EXTEND_DAYS })
          : t('顺延小时数不能超过 {max} 小时', { max: MAX_EXTEND_HOURS }),
    }
  }
  const ms = num * (unit === 'days' ? MS_PER_DAY : MS_PER_HOUR)
  return { ok: true, ms, amount: num, unit }
}

function getEntryScope(
  entry: KeyEntry,
  dim: ScopeDimension,
): { list: string[]; mode: ListMode } {
  switch (dim) {
    case 'providers':
      return {
        list: Array.isArray(entry.allowedProviders) ? entry.allowedProviders : [],
        mode: normalizeListMode(entry.providerListMode),
      }
    case 'accounts':
      return {
        list: Array.isArray(entry.allowedAccounts) ? entry.allowedAccounts : [],
        mode: normalizeListMode(entry.accountListMode),
      }
    case 'routingGroups':
      return {
        list: Array.isArray(entry.allowedRoutingGroups) ? entry.allowedRoutingGroups : [],
        mode: normalizeListMode(entry.routingGroupListMode),
      }
    case 'models':
      return {
        list: Array.isArray(entry.allowedModels) ? entry.allowedModels : [],
        mode: normalizeListMode(entry.modelListMode),
      }
  }
}

function assignScopePatch(
  patch: BatchPatch,
  dim: ScopeDimension,
  list: string[],
  mode: ListMode,
): void {
  switch (dim) {
    case 'providers':
      patch.allowedProviders = list
      patch.providerListMode = mode
      break
    case 'accounts':
      patch.allowedAccounts = list
      patch.accountListMode = mode
      break
    case 'routingGroups':
      patch.allowedRoutingGroups = list
      patch.routingGroupListMode = mode
      break
    case 'models':
      patch.allowedModels = list
      patch.modelListMode = mode
      break
  }
}

export type ScopeSkipReason = 'unlimited' | 'deny' | 'would_empty' | 'no_change'

export type ScopeKeyOutcome =
  | { kind: 'unchanged' }
  | { kind: 'apply'; list: string[]; listMode: ListMode }
  | { kind: 'skip'; reason: ScopeSkipReason }

export function computeScopeUpdateForKey(
  entry: KeyEntry,
  dim: ScopeDimension,
  draft: ScopeDraft,
): ScopeKeyOutcome {
  if (draft.op === 'keep') {
    return { kind: 'unchanged' }
  }
  if (draft.op === 'overwrite') {
    return { kind: 'apply', list: [...draft.values], listMode: draft.listMode }
  }

  // Incremental modes ('add' | 'remove') require at least one selected item
  if (draft.values.length === 0) {
    return { kind: 'unchanged' }
  }

  const { list: existing, mode: existingMode } = getEntryScope(entry, dim)
  if (existing.length === 0) {
    return { kind: 'skip', reason: 'unlimited' }
  }
  if (existingMode === 'deny') {
    return { kind: 'skip', reason: 'deny' }
  }

  if (draft.op === 'add') {
    const existingSet = new Set(existing)
    const toAdd: string[] = []
    for (const item of draft.values) {
      if (!existingSet.has(item)) {
        existingSet.add(item)
        toAdd.push(item)
      }
    }
    if (toAdd.length === 0) {
      return { kind: 'skip', reason: 'no_change' }
    }
    return { kind: 'apply', list: [...existing, ...toAdd], listMode: 'allow' }
  }

  // draft.op === 'remove'
  const removeSet = new Set(draft.values)
  const nextList = existing.filter(item => !removeSet.has(item))
  if (nextList.length === existing.length) {
    return { kind: 'skip', reason: 'no_change' }
  }
  // Safety guard: never allow incremental removal to empty a whitelist (which would turn it into unlimited)
  if (nextList.length === 0) {
    return { kind: 'skip', reason: 'would_empty' }
  }
  return { kind: 'apply', list: nextList, listMode: 'allow' }
}

export type ScopePreviewStats = {
  applicable: number
  skippedUnlimited: number
  skippedDeny: number
  skippedWouldEmpty: number
  skippedNoChange: number
}

export function previewScopeDimension(
  targets: readonly KeyEntry[],
  dim: ScopeDimension,
  draft: ScopeDraft,
): ScopePreviewStats {
  const stats: ScopePreviewStats = {
    applicable: 0,
    skippedUnlimited: 0,
    skippedDeny: 0,
    skippedWouldEmpty: 0,
    skippedNoChange: 0,
  }
  if (draft.op === 'keep') return stats
  for (const entry of targets) {
    const res = computeScopeUpdateForKey(entry, dim, draft)
    if (res.kind === 'apply') stats.applicable += 1
    else if (res.kind === 'skip') {
      if (res.reason === 'unlimited') stats.skippedUnlimited += 1
      else if (res.reason === 'deny') stats.skippedDeny += 1
      else if (res.reason === 'would_empty') stats.skippedWouldEmpty += 1
      else stats.skippedNoChange += 1
    }
  }
  return stats
}

export type ExpiryKeyOutcome =
  | { kind: 'unchanged' }
  | { kind: 'apply'; expiresAt: number | null; extendedFromNow?: boolean }
  | { kind: 'skip'; reason: 'permanent' }

export function computeExpiryUpdateForKey(
  entry: KeyEntry,
  draft: ExpiryDraft,
  nowMs: number,
  parsedExtendMs?: number,
): ExpiryKeyOutcome {
  if (draft.op === 'keep') {
    return { kind: 'unchanged' }
  }
  if (draft.op === 'overwrite') {
    const parsed = parseDateTimeLocalInput(draft.overwriteInput)
    if (!parsed.ok) return { kind: 'unchanged' }
    return { kind: 'apply', expiresAt: parsed.value }
  }
  // draft.op === 'extend'
  let deltaMs = parsedExtendMs
  if (deltaMs === undefined) {
    const parsed = parseExtendDurationMs(draft.extendAmount, draft.extendUnit)
    if (!parsed.ok) return { kind: 'unchanged' }
    deltaMs = parsed.ms
  }
  if (!entry.expiresAt) {
    return { kind: 'skip', reason: 'permanent' }
  }
  const expired = entry.expiresAt <= nowMs
  const base = expired ? nowMs : entry.expiresAt
  return { kind: 'apply', expiresAt: base + deltaMs, extendedFromNow: expired }
}

export type ExpiryPreviewStats = {
  applicable: number
  skippedPermanent: number
  expiredFromNow: number
}

export function previewExpiry(
  targets: readonly KeyEntry[],
  draft: ExpiryDraft,
  nowMs: number,
): ExpiryPreviewStats {
  const stats: ExpiryPreviewStats = {
    applicable: 0,
    skippedPermanent: 0,
    expiredFromNow: 0,
  }
  if (draft.op === 'keep') return stats
  let parsedExtendMs: number | undefined
  if (draft.op === 'extend') {
    const parsed = parseExtendDurationMs(draft.extendAmount, draft.extendUnit)
    if (!parsed.ok) return stats
    parsedExtendMs = parsed.ms
  }
  for (const entry of targets) {
    const res = computeExpiryUpdateForKey(entry, draft, nowMs, parsedExtendMs)
    if (res.kind === 'apply') {
      stats.applicable += 1
      if (res.extendedFromNow) stats.expiredFromNow += 1
    } else if (res.kind === 'skip') {
      stats.skippedPermanent += 1
    }
  }
  return stats
}

export type KeyBatchOperation = {
  entry: KeyEntry
  patch: BatchPatch
}

export type BatchExecutionPlan =
  | { ok: false; error: string }
  | {
      ok: true
      activeFields: BatchFieldKey[]
      operations: KeyBatchOperation[]
      skippedKeysCount: number
    }

const SCOPE_DIMS: readonly ScopeDimension[] = ['providers', 'accounts', 'routingGroups', 'models']

function scopeDimName(dim: ScopeDimension): string {
  switch (dim) {
    case 'providers': return t('提供商')
    case 'accounts': return t('账号')
    case 'routingGroups': return t('路由组')
    case 'models': return t('模型')
  }
}

export function getActiveFields(draft: BatchDraft): BatchFieldKey[] {
  const out: BatchFieldKey[] = []
  if (draft.expiry.op !== 'keep') out.push('expiry')
  for (const dim of SCOPE_DIMS) {
    if (draft.scopes[dim].op !== 'keep') out.push(dim)
  }
  if (draft.maxConcurrent.dirty) out.push('maxConcurrent')
  if (draft.usageLimit.mode !== 'keep') out.push('usageLimit')
  return out
}

export function buildBatchExecutionPlan(
  targets: readonly KeyEntry[],
  draft: BatchDraft,
  nowMs: number = Date.now(),
): BatchExecutionPlan {
  const activeFields = getActiveFields(draft)
  if (activeFields.length === 0) {
    return { ok: false, error: t('请至少修改一项配置再保存') }
  }

  let parsedExtendMs: number | undefined
  let overwriteExpiryValue: number | null | undefined
  if (draft.expiry.op === 'overwrite') {
    const parsed = parseDateTimeLocalInput(draft.expiry.overwriteInput)
    if (!parsed.ok) return { ok: false, error: parsed.error }
    overwriteExpiryValue = parsed.value
  } else if (draft.expiry.op === 'extend') {
    const parsed = parseExtendDurationMs(draft.expiry.extendAmount, draft.expiry.extendUnit)
    if (!parsed.ok) return { ok: false, error: parsed.error }
    parsedExtendMs = parsed.ms
  }

  for (const dim of SCOPE_DIMS) {
    const sd = draft.scopes[dim]
    if ((sd.op === 'add' || sd.op === 'remove') && sd.values.length === 0) {
      const label = scopeDimName(dim)
      return {
        ok: false,
        error:
          sd.op === 'add'
            ? t('请先选择要追加的{label}', { label })
            : t('请先选择要移除的{label}', { label }),
      }
    }
  }

  let parsedConcValue: number | null | undefined
  if (draft.maxConcurrent.dirty) {
    const parsed = parseMaxConcurrentDraft(draft.maxConcurrent.input)
    if (!parsed.ok) return { ok: false, error: parsed.error }
    parsedConcValue = parsed.value
  }

  let parsedUsageValue: KeyUsageLimit | null | undefined
  if (draft.usageLimit.mode !== 'keep') {
    const parsed = parseUsageDraft({
      mode: draft.usageLimit.mode,
      fields: draft.usageLimit.fields,
    })
    if (!parsed.ok) return { ok: false, error: parsed.error }
    parsedUsageValue = parsed.value
  }

  const operations: KeyBatchOperation[] = []
  let skippedKeysCount = 0

  for (const entry of targets) {
    const patch: BatchPatch = {}
    let hasAny = false

    if (draft.expiry.op === 'overwrite') {
      patch.expiresAt = overwriteExpiryValue
      hasAny = true
    } else if (draft.expiry.op === 'extend') {
      const outcome = computeExpiryUpdateForKey(entry, draft.expiry, nowMs, parsedExtendMs)
      if (outcome.kind === 'apply') {
        patch.expiresAt = outcome.expiresAt
        hasAny = true
      }
    }

    for (const dim of SCOPE_DIMS) {
      const sd = draft.scopes[dim]
      if (sd.op === 'keep') continue
      const outcome = computeScopeUpdateForKey(entry, dim, sd)
      if (outcome.kind === 'apply') {
        assignScopePatch(patch, dim, outcome.list, outcome.listMode)
        hasAny = true
      }
    }

    if (draft.maxConcurrent.dirty) {
      patch.maxConcurrent = parsedConcValue
      hasAny = true
    }

    if (draft.usageLimit.mode !== 'keep') {
      patch.usageLimit = parsedUsageValue
      hasAny = true
    }

    if (hasAny) {
      operations.push({ entry, patch })
    } else {
      skippedKeysCount += 1
    }
  }

  return {
    ok: true,
    activeFields,
    operations,
    skippedKeysCount,
  }
}
