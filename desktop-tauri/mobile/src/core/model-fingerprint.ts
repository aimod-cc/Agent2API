import { useSyncExternalStore } from 'react'
import {
  modelApiKeyAllowsTest,
  modelApiKeyLabel,
  parseModelApiKeys,
  type ModelApiKey,
} from '../../../ui-shared/model-api-key'
import type { ManageModel } from './api'
import { apiCall } from './client'
import { t } from './i18n'
import { serverIdentity } from './servers'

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

export type FingerprintRoundRecord = {
  round: number
  challenge: FingerprintChallenge
  text: string
  durationMs: number
  ttfbMs?: number | null
  tokens: number
  status?: number
  error?: string
}

export { modelApiKeyAllowsTest, modelApiKeyLabel, type ModelApiKey }

export const DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS = 360
export const MIN_MOBILE_TIMEOUT_SECS = 10
export const MAX_MOBILE_TIMEOUT_SECS = 600
export const MAX_FINGERPRINT_ATTEMPTS = 6
export const REF_UNSET = '__unset__'

const PERSISTABLE_VERDICTS = new Set<FingerprintVerdict>([
  'match',
  'mismatch',
  'drift',
  'blind',
  'not_model',
  'unscorable',
])

const REMEMBERED_KEY_PREFIX = 'agent2api.mobile.modelTestKey:'

/* ─── API 封装 ────────────────────────────────────────────── */

export function fetchFingerprintStatus(signal?: AbortSignal): Promise<FingerprintStatusResponse> {
  return apiCall<FingerprintStatusResponse>('/api/models/fingerprint/status', { signal })
}

export function refreshFingerprintBank(): Promise<FingerprintRefreshResponse> {
  return apiCall<FingerprintRefreshResponse>('/api/models/fingerprint/refresh', { method: 'POST' })
}

export function generateFingerprintChallenges(payload: {
  count: number
  used_lengths?: number[]
}): Promise<{ challenges?: FingerprintChallenge[] }> {
  return apiCall<{ challenges?: FingerprintChallenge[] }>('/api/models/fingerprint/challenges', {
    method: 'POST',
    body: payload,
  })
}

export function analyzeFingerprint(payload: {
  outputs: Array<{ text: string; expected_count: number }>
  reference_model?: string | null
}): Promise<{ analysis?: FingerprintAnalysis; status?: FingerprintBankStatus }> {
  return apiCall<{ analysis?: FingerprintAnalysis; status?: FingerprintBankStatus }>(
    '/api/models/fingerprint/analyze',
    { method: 'POST', body: payload },
  )
}

export function fetchFingerprintRecords(
  signal?: AbortSignal,
): Promise<{ records?: SavedFingerprintRecord[]; bank_built_at?: string | null }> {
  return apiCall<{ records?: SavedFingerprintRecord[]; bank_built_at?: string | null }>(
    '/api/models/fingerprint/records',
    { signal },
  )
}

export function saveFingerprintRecord(
  payload: SavedFingerprintRecord,
): Promise<{ record?: SavedFingerprintRecord }> {
  return apiCall<{ record?: SavedFingerprintRecord }>('/api/models/fingerprint/records', {
    method: 'POST',
    body: payload,
  })
}

export function deleteFingerprintRecord(payload: {
  provider: string
  model: string
}): Promise<{ deleted?: boolean }> {
  return apiCall<{ deleted?: boolean }>('/api/models/fingerprint/records/delete', {
    method: 'POST',
    body: payload,
  })
}

export async function fetchModelAccessKeys(signal?: AbortSignal): Promise<ModelApiKey[]> {
  const raw = await apiCall<unknown>('/api/model-access/keys', { signal })
  return parseModelApiKeys(raw)
}

export function terminateModelTestRequest(id: string): Promise<unknown> {
  const trimmed = id.trim()
  if (!trimmed) return Promise.resolve(null)
  return apiCall(`/api/stats/requests/terminate?id=${encodeURIComponent(trimmed)}`, {
    method: 'POST',
    quiet: true,
    noAuthReplay: true,
  }).catch(() => null)
}

/* ─── 通用辅助 ────────────────────────────────────────────── */

export function isNonChatModel(model?: ManageModel | null): boolean {
  if (!model) return false
  return model.kind === 'image'
    || model.supports_image_generation === true
    || model.supports_image_editing === true
    || model.effectiveProtocol === 'images'
    || model.kind === 'embedding'
    || model.supports_embeddings === true
    || model.kind === 'rerank'
    || model.supports_rerank === true
    || model.kind === 'decision'
    || model.supports_decisions === true
    || model.kind === 'speech'
    || model.effectiveProtocol === 'tts'
    || model.effectiveProtocol === 'gemini_tts'
    || model.kind === 'transcription'
    || model.effectiveProtocol === 'transcription'
}

export function fingerprintVerdictMeta(verdict: FingerprintVerdict): {
  label: string
  tone: 'success' | 'danger' | 'warning' | 'primary' | 'neutral'
} {
  switch (verdict) {
    case 'match':
      return { label: t('指纹一致'), tone: 'success' }
    case 'mismatch':
      return { label: t('疑似替换'), tone: 'danger' }
    case 'drift':
      return { label: t('存在漂移'), tone: 'warning' }
    case 'blind':
      return { label: t('盲测完成'), tone: 'primary' }
    case 'not_model':
      return { label: t('疑似非模型'), tone: 'warning' }
    case 'unscorable':
      return { label: t('暂不可评分'), tone: 'neutral' }
    default:
      return { label: t('检测失败'), tone: 'danger' }
  }
}

export function fingerprintErrorHint(status?: number): string {
  const code = Number(status) || 0
  if (code === 429) return t('该账号对这个模型正在限额冷却，等一会儿自己会好；也可以先测别的账号。')
  if (code === 401 || code === 403) return t('上游拒绝了这条登录态：重新登录一次，或把这条账号删掉。')
  if (code === 404) return t('上游不认识这个模型名：先点「获取模型」刷新清单，或核对默认绑定指向的上游模型。')
  if (code === 504) return t('上游没在预算内给完回答。可以只勾一个账号或减少探测轮数再试。')
  if (code >= 500) return t('多半是上游自己的问题，过一会儿再试。')
  return t('未能完成指纹采样；可先切回「连通性测试」确认链路状态。')
}

export function formatBuiltDate(raw?: string | null): string {
  const text = String(raw || '').trim()
  if (!text) return ''
  return text.length >= 10 ? text.slice(0, 10) : text
}

export function formatFingerprintMs(value: unknown): string {
  const time = Number(value)
  if (!Number.isFinite(time) || time <= 0) return '—'
  return time < 1000 ? `${Math.round(time)} ms` : `${(time / 1000).toFixed(time < 10000 ? 2 : 1)} s`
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

export function newTestId(): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return uuid
  const hex = (count: number): string =>
    Array.from({ length: count }, () => Math.floor(Math.random() * 16).toString(16)).join('')
  return `${hex(8)}-${hex(4)}-4${hex(3)}-a${hex(3)}-${hex(12)}`
}

export function readRememberedModelTestKeyId(): string {
  try {
    return localStorage.getItem(`${REMEMBERED_KEY_PREFIX}${serverIdentity()}`) || ''
  } catch {
    return ''
  }
}

export function saveRememberedModelTestKeyId(keyId: string): void {
  try {
    const storageKey = `${REMEMBERED_KEY_PREFIX}${serverIdentity()}`
    if (keyId) localStorage.setItem(storageKey, keyId)
    else localStorage.removeItem(storageKey)
  } catch {
    /* ignore */
  }
}

/* ─── 响应式持久化 store（与桌面端共库） ─────────────────── */

const recordsStore = new Map<string, LastFingerprintBadge>()
const listeners = new Set<() => void>()
const mutationVersions = new Map<string, number>()
let mutationSeq = 0
let loadSeq = 0
let revision = 0
let currentBankBuiltAt: string | null = null
let hasLoaded = false
let loadedIdentity = ''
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
  return () => {
    listeners.delete(listener)
  }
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

export function resetMobileFingerprintStore(): void {
  recordsStore.clear()
  mutationVersions.clear()
  mutationSeq = 0
  loadSeq += 1
  currentBankBuiltAt = null
  hasLoaded = false
  loadedIdentity = ''
  inflightLoad = null
  notify()
}

export async function loadPersistedFingerprints(force = false): Promise<void> {
  const identity = serverIdentity()
  if (identity !== loadedIdentity) {
    resetMobileFingerprintStore()
    loadedIdentity = identity
  }
  if (hasLoaded && !force) return
  if (inflightLoad && !force) return inflightLoad

  const ticket = ++loadSeq
  const startMutationSeq = mutationSeq
  const run = (async () => {
    try {
      const res = await fetchFingerprintRecords()
      if (ticket !== loadSeq || serverIdentity() !== identity) return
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
        if ((mutationVersions.get(key) ?? 0) > startMutationSeq) continue
        const existing = recordsStore.get(key)
        if (!force && existing?.updatedAtMs && badge.updatedAtMs && existing.updatedAtMs > badge.updatedAtMs) {
          continue
        }
        recordsStore.set(key, badge)
      }
      if (force) {
        for (const key of Array.from(recordsStore.keys())) {
          if (seenKeys.has(key)) continue
          if ((mutationVersions.get(key) ?? 0) > startMutationSeq) continue
          recordsStore.delete(key)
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

export function setLastFingerprint(
  provider: string,
  modelId: string,
  badge: Omit<LastFingerprintBadge, 'at'>,
): void {
  if (!provider || !modelId) return
  if (!PERSISTABLE_VERDICTS.has(badge.verdict)) return
  const identity = serverIdentity()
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
  recordsStore.set(key, next)
  notify()

  void saveFingerprintRecord({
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
    // 后端落盘失败时不回滚当前会话内存态，避免界面闪烁
    if (serverIdentity() !== identity) return
  })
}

export async function clearLastFingerprint(provider: string, modelId: string): Promise<boolean> {
  if (!provider || !modelId) return false
  const identity = serverIdentity()
  const key = makeKey(provider, modelId)
  const prev = recordsStore.get(key)
  try {
    const res = await deleteFingerprintRecord({ provider, model: modelId })
    if (serverIdentity() !== identity) return false
    mutationVersions.set(key, ++mutationSeq)
    const deleted = Boolean(res?.deleted ?? prev)
    if (recordsStore.delete(key)) notify()
    return deleted || Boolean(prev)
  } catch {
    return false
  }
}

export function setFingerprintBankBuiltAt(builtAt?: string | null): void {
  const normalized = typeof builtAt === 'string' && builtAt.trim() ? builtAt.trim() : null
  if (normalized === currentBankBuiltAt) return
  currentBankBuiltAt = normalized
  notify()
}

export function useFingerprintBankBuiltAt(): string | null {
  useSyncExternalStore(subscribe, () => revision, () => revision)
  return currentBankBuiltAt
}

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
  useSyncExternalStore(subscribe, () => revision, () => revision)
  return recordsStore.get(key)
}
