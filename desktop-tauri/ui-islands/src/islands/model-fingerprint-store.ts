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

export type LastFingerprintBadge = {
  verdict: FingerprintVerdict
  topModel: string
  probability: number | null
  summary: string
  at: string
}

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
let revision = 0

function makeKey(provider: string, modelId: string): string {
  return `${provider}\u0001${modelId}`
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function setLastFingerprint(
  provider: string,
  modelId: string,
  badge: Omit<LastFingerprintBadge, 'at'>,
): void {
  const now = new Date()
  const hh = String(now.getHours()).padStart(2, '0')
  const mm = String(now.getMinutes()).padStart(2, '0')
  store.set(makeKey(provider, modelId), { ...badge, at: `${hh}:${mm}` })
  revision += 1
  for (const listener of listeners) listener()
}

export function useLastFingerprint(provider: string, modelId: string): LastFingerprintBadge | undefined {
  const key = makeKey(provider, modelId)
  React.useSyncExternalStore(subscribe, () => revision)
  return store.get(key)
}
