import * as React from 'react'
import { t } from '../i18n'

export type FingerprintVerdict =
  | 'match'
  | 'mismatch'
  | 'drift'
  | 'blind'
  | 'not_model'
  | 'unscorable'
  | 'error'

export type FingerprintBankModel = {
  id: string
  display_name: string
  family: string
  family_name: string
}

export type FingerprintBankStatus = {
  ready: boolean
  built_at?: string | null
  model_count: number
  models: FingerprintBankModel[]
  sha256?: string | null
  source?: string | null
  checked_at_ms?: number | null
  error?: string | null
}

export type FingerprintStatusResponse = {
  status: FingerprintBankStatus
  sample_probe?: string
}

export type FingerprintRefreshResponse = {
  updated: boolean
  message: string
  status: FingerprintBankStatus
  sample_probe?: string
}

export type FingerprintChallenge = {
  id: string
  expected_count: number
  lang: string
  prompt: string
}

export type FingerprintProbeDiagnostic = {
  index: number
  parsed_numbers: number
  minimum_numbers: number
  accepted: boolean
  raw_out_of_range_count: number
  round_top_model?: string | null
  round_top_name?: string | null
}

export type FingerprintCandidate = {
  model: string
  display_name: string
  family: string
  family_name: string
  score: number
  probability: number | null
  relative_share: number
}

export type FingerprintAnalysis = {
  decision: 'scored' | 'partial' | 'not_model' | 'unscorable'
  verdict: FingerprintVerdict
  prediction: string
  prediction_name: string
  family_prediction: string
  family_prediction_name: string
  reference_model?: string | null
  ranking_score?: number | null
  probability: number | null
  probability_status: string
  can_supplement: boolean
  used_outputs: number
  total_outputs: number
  diagnostics: FingerprintProbeDiagnostic[]
  results: FingerprintCandidate[]
  evidence: {
    label: string
    reason: string
    method: string
  }
  summary: string
  bank_built_at: string
  bank_model_count: number
}

export type SavedFingerprintRecord = {
  provider: string
  model: string
  verdict: FingerprintVerdict
  top_model?: string
  probability?: number | null
  summary?: string
  reference_model?: string | null
  bank_built_at?: string
  updated_at_ms?: number
}

export type LastFingerprintBadge = {
  verdict: FingerprintVerdict
  topModel: string
  probability: number | null
  summary: string
  referenceModel?: string | null
  bankBuiltAt?: string
  updatedAtMs?: number
  at: string
}

type FingerprintPersistenceBridge = {
  workbuddyDesktop?: {
    getFingerprintRecords?(): Promise<{ records?: SavedFingerprintRecord[]; bank_built_at?: string | null } | null | undefined>
    saveFingerprintRecord?(payload: SavedFingerprintRecord): Promise<{ ok?: boolean; record?: SavedFingerprintRecord } | null | undefined>
    deleteFingerprintRecord?(payload: { provider: string; model: string }): Promise<{ ok?: boolean; deleted?: boolean } | null | undefined>
  }
}

const PERSISTABLE_VERDICTS = new Set<FingerprintVerdict>([
  'match',
  'mismatch',
  'drift',
  'blind',
  'not_model',
  'unscorable',
])

export function fingerprintVerdictMeta(verdict: FingerprintVerdict): {
  label: string
  variant: 'success' | 'destructive' | 'warning' | 'brand' | 'outline'
} {
  switch (verdict) {
    case 'match':
      return { label: t('指纹一致'), variant: 'success' }
    case 'mismatch':
      return { label: t('疑似替换'), variant: 'destructive' }
    case 'drift':
      return { label: t('存在漂移'), variant: 'warning' }
    case 'blind':
      return { label: t('盲测完成'), variant: 'brand' }
    case 'not_model':
      return { label: t('疑似非模型'), variant: 'warning' }
    case 'unscorable':
      return { label: t('暂不可评分'), variant: 'outline' }
    default:
      return { label: t('检测失败'), variant: 'destructive' }
  }
}

const store = new Map<string, LastFingerprintBadge>()
const listeners = new Set<() => void>()
const mutationVersions = new Map<string, number>()
let mutationSeq = 0
let loadSeq = 0
let revision = 0
let currentBankBuiltAt: string | null = null
let hasLoaded = false
let inflightLoad: Promise<void> | null = null

function makeKey(provider: string, modelId: string): string {
  return `${provider}\u0001${modelId}`
}

function notify(): void {
  revision += 1
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function persistenceBridge(): FingerprintPersistenceBridge['workbuddyDesktop'] {
  if (typeof window === 'undefined') return undefined
  return (window as unknown as FingerprintPersistenceBridge).workbuddyDesktop
}

export function formatFingerprintTime(ms?: number): string {
  const date = typeof ms === 'number' && Number.isFinite(ms) && ms > 0 ? new Date(ms) : new Date()
  const now = new Date()
  const hh = String(date.getHours()).padStart(2, '0')
  const mm = String(date.getMinutes()).padStart(2, '0')
  const sameDay = date.getFullYear() === now.getFullYear()
    && date.getMonth() === now.getMonth()
    && date.getDate() === now.getDate()
  if (sameDay) return `${hh}:${mm}`
  const mon = String(date.getMonth() + 1).padStart(2, '0')
  const day = String(date.getDate()).padStart(2, '0')
  return `${mon}-${day} ${hh}:${mm}`
}

function toBadge(record: SavedFingerprintRecord): LastFingerprintBadge | null {
  if (!PERSISTABLE_VERDICTS.has(record.verdict)) return null
  const updatedAtMs = typeof record.updated_at_ms === 'number' && record.updated_at_ms > 0
    ? record.updated_at_ms
    : undefined
  return {
    verdict: record.verdict,
    topModel: String(record.top_model || ''),
    probability: typeof record.probability === 'number' && Number.isFinite(record.probability)
      ? record.probability
      : null,
    summary: String(record.summary || ''),
    referenceModel: record.reference_model ?? null,
    bankBuiltAt: String(record.bank_built_at || ''),
    updatedAtMs,
    at: formatFingerprintTime(updatedAtMs),
  }
}

/** 从本地持久化存储加载全部已固化的指纹标记（页面挂载或刷新时调用） */
export async function loadPersistedFingerprints(force = false): Promise<void> {
  if (hasLoaded && !force) return
  if (inflightLoad && !force) return inflightLoad
  const api = persistenceBridge()
  if (!api?.getFingerprintRecords) {
    hasLoaded = true
    return
  }
  const ticket = ++loadSeq
  const startMutationSeq = mutationSeq
  const run = (async () => {
    try {
      const res = await api.getFingerprintRecords!()
      if (ticket !== loadSeq) return
      if (typeof res?.bank_built_at === 'string' && res.bank_built_at.trim()) {
        currentBankBuiltAt = res.bank_built_at.trim()
      }
      const records = Array.isArray(res?.records) ? res.records : []
      const seenKeys = new Set<string>()
      for (const record of records) {
        if (!record?.provider || !record?.model) continue
        const badge = toBadge(record)
        if (!badge) continue
        const key = makeKey(record.provider, record.model)
        seenKeys.add(key)
        // 请求期间发生过本地写入或删除的条目，不被旧快照覆盖或复活
        if ((mutationVersions.get(key) ?? 0) > startMutationSeq) continue
        const existing = store.get(key)
        if (!force && existing?.updatedAtMs && badge.updatedAtMs && existing.updatedAtMs > badge.updatedAtMs) {
          continue
        }
        store.set(key, badge)
      }
      if (force) {
        for (const key of Array.from(store.keys())) {
          if (seenKeys.has(key)) continue
          if ((mutationVersions.get(key) ?? 0) > startMutationSeq) continue
          store.delete(key)
        }
      }
      hasLoaded = true
      notify()
    } catch {
      // 读取失败时静默降级，不阻塞模型列表渲染
    }
  })()
  inflightLoad = run.finally(() => {
    if (inflightLoad === run) inflightLoad = null
  })
  return inflightLoad
}

/**
 * 写入并持久化单条指纹探测结论。
 * 失败态（verdict === 'error'）会被忽略，确保探测失败/超时/取消不会覆盖或清除已有标记。
 */
export function setLastFingerprint(
  provider: string,
  modelId: string,
  badge: Omit<LastFingerprintBadge, 'at'>,
): void {
  if (!provider || !modelId) return
  if (!PERSISTABLE_VERDICTS.has(badge.verdict)) return

  const updatedAtMs = typeof badge.updatedAtMs === 'number' && badge.updatedAtMs > 0
    ? badge.updatedAtMs
    : Date.now()
  const bankBuiltAt = (badge.bankBuiltAt ?? currentBankBuiltAt ?? '').trim()
  const next: LastFingerprintBadge = {
    ...badge,
    bankBuiltAt,
    updatedAtMs,
    at: formatFingerprintTime(updatedAtMs),
  }
  const key = makeKey(provider, modelId)
  mutationVersions.set(key, ++mutationSeq)
  store.set(key, next)
  notify()

  const api = persistenceBridge()
  if (api?.saveFingerprintRecord) {
    void api.saveFingerprintRecord({
      provider,
      model: modelId,
      verdict: next.verdict,
      top_model: next.topModel,
      probability: next.probability,
      summary: next.summary,
      reference_model: next.referenceModel ?? null,
      bank_built_at: bankBuiltAt,
      updated_at_ms: updatedAtMs,
    }).catch(() => {
      // 后端落盘失败不回滚当前会话内存态，避免界面闪烁
    })
  }
}

/** 主动清除单条已固化的指纹标记 */
export async function clearLastFingerprint(provider: string, modelId: string): Promise<boolean> {
  if (!provider || !modelId) return false
  const key = makeKey(provider, modelId)
  const prev = store.get(key)
  const api = persistenceBridge()
  if (api?.deleteFingerprintRecord) {
    try {
      const res = await api.deleteFingerprintRecord({ provider, model: modelId })
      if (!res || res.ok === false) return false
      mutationVersions.set(key, ++mutationSeq)
      const deleted = Boolean(res.deleted ?? prev)
      if (store.delete(key)) notify()
      return deleted || Boolean(prev)
    } catch {
      return false
    }
  }
  mutationVersions.set(key, ++mutationSeq)
  const existed = store.delete(key)
  if (existed) notify()
  return existed
}

export function setFingerprintBankBuiltAt(builtAt?: string | null): void {
  const normalized = typeof builtAt === 'string' && builtAt.trim() ? builtAt.trim() : null
  if (normalized === currentBankBuiltAt) return
  currentBankBuiltAt = normalized
  notify()
}

export function useFingerprintBankBuiltAt(): string | null {
  React.useSyncExternalStore(subscribe, () => revision, () => revision)
  return currentBankBuiltAt
}

/** 判断某条已固化标记是否基于旧版指纹参考库生成 */
export function isFingerprintStale(
  badge: LastFingerprintBadge | undefined,
  bankBuiltAt?: string | null,
): boolean {
  const recordBuilt = badge?.bankBuiltAt?.trim()
  const latestBuilt = (bankBuiltAt ?? currentBankBuiltAt ?? '').trim()
  if (!recordBuilt || !latestBuilt) return false
  return recordBuilt !== latestBuilt
}

export function useLastFingerprint(provider: string, modelId: string): LastFingerprintBadge | undefined {
  const key = makeKey(provider, modelId)
  React.useSyncExternalStore(subscribe, () => revision, () => revision)
  return store.get(key)
}

/** 仅用于单元测试重置模块状态 */
export function __resetFingerprintStoreForTest(): void {
  store.clear()
  mutationVersions.clear()
  mutationSeq = 0
  loadSeq = 0
  currentBankBuiltAt = null
  hasLoaded = false
  inflightLoad = null
  notify()
}
