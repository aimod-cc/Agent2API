import type { ManageModel } from './models-custom-source'
import { POSITIVE_REASONING_LEVELS, modelReasoning } from './models-reasoning'
import {
  accountGroups, displayNameOf, providerFeatures,
  type GroupSortRule, type UsageLookup,
} from './accounts-domain'
import type { AccountRecord, AccountSorting, PoolItem } from './accounts-shared'
import { getStore as getAccountsStore, groupSortRules } from './accounts-store'
import { usageEntryOf } from './accounts-usage-cache'
import type { TestModelResponse } from './model-test-result'
import type { ModelFingerprintSlot } from './model-fingerprint-result'
import type {
  FingerprintAnalysis,
  FingerprintBankStatus,
  FingerprintChallenge,
  FingerprintRefreshResponse,
  FingerprintStatusResponse,
} from './model-fingerprint-store'
import { t } from '../i18n'

export type ModelTestMode = 'connectivity' | 'fingerprint'

/** 被测试的那一行：带 `(provider, id)` 定位键，以及可选初始模式 */
export type ModelTestTarget = {
  provider: string
  id: string
  initialMode?: ModelTestMode
}

/** 一次测试的请求体（字段名与后端 `api::model_test` 逐字对齐，snake_case） */
export type TestModelRequest = {
  provider: string
  model: string
  account_id?: string
  prompt?: string
  system_prompt?: string
  reasoning?: string
  stream?: boolean
  protocol?: string
  proxy?: string
  size?: string
  images?: string[]
  timeout_secs?: number
  test_id?: string
}

export type ModelTestWindowBridge = {
  workbuddyDesktop?: {
    testModel(payload: TestModelRequest, apiKey: string): Promise<TestModelResponse | null | undefined>
    getModelApiKeys?(): Promise<unknown>
    terminateStatsRequest?(id: string): Promise<unknown>
    getProxyPool?(): Promise<{ items?: PoolItem[] } | null | undefined>
    getFingerprintStatus?(): Promise<FingerprintStatusResponse | null | undefined>
    refreshFingerprintBank?(): Promise<FingerprintRefreshResponse | null | undefined>
    generateFingerprintChallenges?(payload: { count: number; used_lengths?: number[] }): Promise<{ challenges?: FingerprintChallenge[] } | null | undefined>
    analyzeFingerprint?(payload: { outputs: Array<{ text: string; expected_count: number }>; reference_model?: string | null }): Promise<{ analysis?: FingerprintAnalysis; status?: FingerprintBankStatus } | null | undefined>
  }
  wbApp?: {
    getState?: () => { accounts?: { accounts?: AccountRecord[]; sorting?: AccountSorting | null } } | null | undefined
    showPage?: (page: string, options?: { persist?: boolean; checkUpdate?: boolean }) => void
    toast?: (message: string, kind?: string) => void
  }
  wbShell?: {
    toast?: (message: string, kind?: string) => void
  }
  wbProviders?: {
    PROTOCOL_OPTIONS?: Array<{ value: string; label: string }>
  }
}

export function modelTestBridge(): ModelTestWindowBridge {
  return window as unknown as ModelTestWindowBridge
}

export const DEFAULT_PROMPT = '你好'
export const DEFAULT_TTS_PROMPT = '你好，这是一次语音合成连通性测试。'
export const MAX_PROMPT_CHARS = 4000
export const DEFAULT_TIMEOUT_SECS = 360
export const DEFAULT_FINGERPRINT_TIMEOUT_SECS = 360
export const MIN_TIMEOUT_SECS = 10
export const MAX_TIMEOUT_SECS = 600
export const DEFAULT_FINGERPRINT_PROBE_ROUNDS = '3'
export const REF_UNSET = '__unset__'
export const PROXY_SYSTEM = 'system'
export const PROXY_DIRECT = 'direct'

export const FALLBACK_PROTOCOLS: Array<{ value: string; label: string }> = [
  { value: 'chat_completions', label: 'OpenAI - Chat Completions' },
  { value: 'responses', label: 'OpenAI - Responses' },
  { value: 'anthropic', label: 'Anthropic - Messages' },
  { value: 'gemini', label: 'Google - Gemini' },
  { value: 'tts', label: '语音合成 (/audio/speech)' },
  { value: 'transcription', label: '语音转写 (/audio/transcriptions)' },
  { value: 'embeddings', label: 'OpenAI - Embeddings' },
  { value: 'rerank', label: 'Rerank (/rerank)' },
  { value: 'decisions', label: 'OpenAI - Decisions (/decisions)' },
  { value: 'systemone', label: 'System One (/systemone)' },
]

export function sourceLabelOf(source?: string): string {
  if (source === 'remote') return t('远程目录')
  if (source === 'builtin') return t('内置清单')
  if (source === 'manual') return t('手动登记')
  return t('来源未知')
}

export function defaultTestTimeoutSecs(mode: ModelTestMode): number {
  return mode === 'fingerprint' ? DEFAULT_FINGERPRINT_TIMEOUT_SECS : DEFAULT_TIMEOUT_SECS
}

export type FingerprintRefOption = {
  value: string
  label: string
  searchText?: string
}

const COMPACT_SEPARATORS = /[\s\-_./:]+/g

export function matchesFingerprintRefModel(
  item: FingerprintRefOption,
  query: string,
): boolean {
  const trimmed = query.trim().toLowerCase()
  if (!trimmed) return true

  const haystack = `${item.label} ${item.value} ${item.searchText || ''}`.toLowerCase()
  if (haystack.includes(trimmed)) return true

  const compactHaystack = haystack.replace(COMPACT_SEPARATORS, '')
  const compactQuery = trimmed.replace(COMPACT_SEPARATORS, '')
  if (compactQuery && compactHaystack.includes(compactQuery)) return true

  const tokens = trimmed.split(/\s+/).filter(Boolean)
  return tokens.length > 1 && tokens.every(token => {
    if (haystack.includes(token)) return true
    const compactToken = token.replace(COMPACT_SEPARATORS, '')
    return Boolean(compactToken) && compactHaystack.includes(compactToken)
  })
}

/** 从可用思考档位中选出最高档；无可用档位时回落空串（跟随映射）。 */
export function highestReasoningLevel(levels: readonly string[]): string {
  if (!levels.length) return ''
  let best = ''
  let bestRank = -1
  for (const raw of levels) {
    const level = raw.trim()
    if (!level) continue
    const rank = POSITIVE_REASONING_LEVELS.indexOf(
      level.toLowerCase() as (typeof POSITIVE_REASONING_LEVELS)[number],
    )
    if (rank > bestRank) {
      bestRank = rank
      best = level
    }
  }
  if (best) return best
  return levels[levels.length - 1]?.trim() || ''
}

/**
 * 计算测试弹窗的默认思考等级（空串 = 跟随映射）：
 * - 非对话模型或指纹检测模式：保持跟随映射，避免高思考档导致探针慢/截断/得分漂移；
 * - 该行已启用且映射已绑定思考等级：保持跟随映射，避免界面显示与实际映射覆盖冲突；
 * - 仅当模型明确声明了支持的思考档位且未禁用绑定时，自动选中其支持的最高正向档位，
 *   未声明思考能力的模型不回落注入通用最高档（避免向不识别参数的自定义/普通上游发送 max）。
 */
export function defaultTestReasoning(options: {
  mode: ModelTestMode
  isNonChat: boolean
  model?: ManageModel | null
  hasActiveBoundLevel?: boolean
}): string {
  const { mode, isNonChat, model, hasActiveBoundLevel = false } = options
  if (isNonChat || mode !== 'connectivity' || !model || hasActiveBoundLevel) return ''
  const info = modelReasoning(model)
  if (!info.declared || info.bindingSupported === false) return ''
  const declaredPositive = info.levels.filter(level => !['off', 'none'].includes(level.toLowerCase()))
  return highestReasoningLevel(declaredPositive)
}

export function allAccounts(): AccountRecord[] {
  return modelTestBridge().wbApp?.getState?.()?.accounts?.accounts || []
}

function accountSorting(): AccountSorting | null | undefined {
  return getAccountsStore().sorting || modelTestBridge().wbApp?.getState?.()?.accounts?.sorting || null
}

/** 计算指定提供商组内的真实顺序与 1-based 序号（含禁用账号占位，与账号列表一致）。 */
export function providerAccountOrder(
  accounts: AccountRecord[],
  provider: string,
  sorting?: AccountSorting | null,
  sortOf?: ((provider: string) => GroupSortRule[] | null | undefined) | null,
  usageOf?: UsageLookup,
): { members: AccountRecord[]; ranks: Map<string, number> } {
  const group = accountGroups(accounts, null, usageOf, undefined, sortOf, sorting)
    .find(item => item.provider === provider)
  if (!group) return { members: [], ranks: new Map() }
  return {
    members: group.members,
    ranks: new Map(group.members.map((account, index) => [account.id, index + 1])),
  }
}

export function groupRankMap(provider: string): Map<string, number> {
  return providerAccountOrder(allAccounts(), provider, accountSorting(), groupSortRules, usageEntryOf).ranks
}

export function usableAccounts(provider: string): AccountRecord[] {
  return providerAccountOrder(allAccounts(), provider, accountSorting(), groupSortRules, usageEntryOf)
    .members
    .filter(account => account.available !== false && account.enabled !== false)
}

export function accountLabel(account: AccountRecord): string {
  const email = String(account.email || '').trim()
  if (email && providerFeatures(account.provider).emailAsName) return email
  return displayNameOf(account) || email || t('未命名账号')
}

export function newTestId(): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return uuid
  const hex = (count: number): string =>
    Array.from({ length: count }, () => Math.floor(Math.random() * 16).toString(16)).join('')
  return `${hex(8)}-${hex(4)}-4${hex(3)}-a${hex(3)}-${hex(12)}`
}

export function formatBuiltDate(raw?: string | null): string {
  const text = String(raw || '').trim()
  if (!text) return ''
  return text.length >= 10 ? text.slice(0, 10) : text
}

export function pickSummaryForTable(slots: ModelFingerprintSlot[]): FingerprintAnalysis | null {
  const analyses = slots
    .map(slot => slot.analysis)
    .filter((item): item is FingerprintAnalysis => Boolean(item && item.verdict !== 'error'))
  if (!analyses.length) return null
  return analyses.find(a => a.verdict === 'mismatch')
    || analyses.find(a => a.verdict === 'drift')
    || analyses.find(a => a.verdict === 'not_model')
    || analyses.find(a => a.verdict === 'match')
    || analyses.find(a => a.verdict === 'blind')
    || analyses[0]
}

export function imageCapabilitiesOf(model?: ManageModel | null): {
  isImage: boolean
  supportsGen: boolean
  supportsEdit: boolean
} {
  if (!model) return { isImage: false, supportsGen: false, supportsEdit: false }
  const isImage = model.kind === 'image'
    || model.supports_image_generation === true
    || model.supports_image_editing === true
    || model.effectiveProtocol === 'images'
  if (!isImage) return { isImage: false, supportsGen: false, supportsEdit: false }
  const supportsGen = model.supports_image_generation === true
    || (model.supports_image_generation !== false && model.supports_image_editing !== true)
  const supportsEdit = model.supports_image_editing === true
  return { isImage, supportsGen, supportsEdit }
}

export function testBlockReason(provider: string, model: ManageModel): string {
  const imageCaps = imageCapabilitiesOf(model)
  if (imageCaps.isImage && !imageCaps.supportsGen && !imageCaps.supportsEdit) {
    return t('该提供商当前未启用图片生成或图片编辑通道，请检查并更新提供商插件')
  }
  if (!usableAccounts(provider).length) {
    return t('该提供商没有可用账号（要在账号页启用一个、且凭证完整），一行都发不出去')
  }
  return ''
}
