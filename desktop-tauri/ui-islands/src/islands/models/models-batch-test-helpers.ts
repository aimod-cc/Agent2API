import * as customSource from '../models-custom-source'
import type { ManageModel } from '../models-custom-source'
import { bindingsOf, levelOf, rowEnabled, rowKeyOf } from '../models-panel-state'
import {
  defaultTestReasoning,
  imageCapabilitiesOf,
  testBlockReason,
} from '../model-test-shared'
import type { FingerprintVerdict } from '../model-fingerprint-store'
import { modelApiKeyAllowsTest, type ModelApiKeyScope } from '../../../../ui-shared/model-api-key'
import { t } from '../../i18n'

export type BatchTestMode = 'connectivity' | 'fingerprint'

export type ConnItemState = {
  status: 'idle' | 'queued' | 'running' | 'ok' | 'fail' | 'skipped'
  ttftMs?: number | null
  totalMs?: number | null
  httpStatus?: number | null
  detail?: string
}

export type FpItemState = {
  status: 'idle' | 'queued' | 'running' | 'done' | 'skipped' | 'fail'
  round?: number
  totalRounds?: number
  verdict?: FingerprintVerdict
  topModel?: string
  probability?: number | null
  summary?: string
  candidates?: Array<{ model: string; share: number }>
  skipReason?: string
}

const NON_CHAT_PROTOCOLS = new Set([
  'images',
  'images_generations',
  'images_edits',
  'embeddings',
  'rerank',
  'decisions',
  'systemone',
  'tts',
  'gemini_tts',
  'transcription',
])

export function resolvedModelProtocol(model: ManageModel): string {
  if (customSource.isCustom(model.provider)) {
    const providerRecord = customSource.record(model.provider)
    const customProto = customSource.normalizeCustomProtocol(model.protocol)
      || (providerRecord ? customSource.inferPresetModelProtocol(providerRecord, model.id) : undefined)
      || customSource.normalizeCustomProtocol(model.effectiveProtocol)
      || customSource.normalizeCustomProtocol(providerRecord?.protocol)
      || customSource.normalizeCustomProtocol(model.providerProtocol)
      || 'chat_completions'
    if (customProto === 'images') {
      const caps = imageCapabilitiesOf(model)
      return caps.supportsEdit && !caps.supportsGen ? 'images_edits' : 'images_generations'
    }
    if (customProto === 'gemini_tts') return 'tts'
    return customProto
  }

  const caps = imageCapabilitiesOf(model)
  if (caps.isImage) {
    return caps.supportsEdit && !caps.supportsGen ? 'images_edits' : 'images_generations'
  }
  if (model.kind === 'embedding' || model.supports_embeddings === true || model.effectiveProtocol === 'embeddings') {
    return 'embeddings'
  }
  if (model.kind === 'rerank' || model.supports_rerank === true || model.effectiveProtocol === 'rerank') {
    return 'rerank'
  }
  if (model.kind === 'speech' || model.effectiveProtocol === 'tts' || model.effectiveProtocol === 'gemini_tts') {
    return 'tts'
  }
  if (model.kind === 'transcription' || model.effectiveProtocol === 'transcription') {
    return 'transcription'
  }
  if (model.effectiveProtocol === 'systemone') return 'systemone'
  if (model.kind === 'decision' || model.supports_decisions === true || model.effectiveProtocol === 'decisions') {
    return 'decisions'
  }
  return 'chat_completions'
}

export function isNonChatModel(model: ManageModel): boolean {
  if (
    model.kind === 'image'
    || model.supports_image_generation === true
    || model.supports_image_editing === true
    || model.kind === 'embedding'
    || model.supports_embeddings === true
    || model.kind === 'rerank'
    || model.supports_rerank === true
    || model.kind === 'decision'
    || model.supports_decisions === true
    || model.kind === 'speech'
    || model.kind === 'transcription'
  ) {
    return true
  }
  return NON_CHAT_PROTOCOLS.has(resolvedModelProtocol(model))
}

export function isImageEditOnlyModel(model: ManageModel): boolean {
  const caps = imageCapabilitiesOf(model)
  return caps.isImage && !caps.supportsGen && caps.supportsEdit
}

/** 批量连通性测试前置校验：返回空串表示可发送，非空则说明跳过/阻断原因。 */
export function batchConnectivityBlockReason(
  model: ManageModel,
  selectedKey?: ModelApiKeyScope | null,
): string {
  const provider = model.provider || ''
  const blocked = testBlockReason(provider, model)
  if (blocked) return blocked
  if (isImageEditOnlyModel(model)) {
    return t('仅支持图片编辑的模型需要参考图，请在单行「测试」中上传后测试')
  }
  if (selectedKey && !modelApiKeyAllowsTest(selectedKey, model.id, provider)) {
    return t('当前所选 API Key 无权访问该模型')
  }
  return ''
}

/** 按 PR #972 口径计算批量连通性测试思考等级：已声明模型未绑定时取支持的最高正向档位，其余留空跟随映射。 */
export function batchTestReasoningFor(model: ManageModel): string {
  const nonChat = isNonChatModel(model)
  if (nonChat) return ''
  const provider = model.provider || ''
  const defaultClosed = Boolean(bindingsOf(model).find(binding => binding.isDefault)?.enabled === false)
  const boundLevel = levelOf(model.id, model.id, provider)
  const hasActiveBoundLevel = !defaultClosed && Boolean(boundLevel)
  return defaultTestReasoning({
    mode: 'connectivity',
    isNonChat: nonChat,
    model,
    hasActiveBoundLevel,
  })
}

export function computeConnStats(
  models: readonly ManageModel[],
  connMap: Readonly<Record<string, ConnItemState>>,
) {
  let ok = 0
  let fail = 0
  let skipped = 0
  let active = 0
  let queued = 0
  for (const model of models) {
    const status = connMap[rowKeyOf(model)]?.status
    if (status === 'ok') ok += 1
    else if (status === 'fail') fail += 1
    else if (status === 'skipped') skipped += 1
    else if (status === 'running') active += 1
    else if (status === 'queued') queued += 1
  }
  const finished = ok + fail + skipped
  const pct = models.length ? Math.round((finished / models.length) * 100) : 0
  return { ok, fail, skipped, active, queued, finished, pct }
}

export function computeFpStats(
  models: readonly ManageModel[],
  fpMap: Readonly<Record<string, FpItemState>>,
) {
  let match = 0
  let mismatch = 0
  let drift = 0
  let blind = 0
  let notModel = 0
  let unscorable = 0
  let skipped = 0
  let fail = 0
  let finished = 0
  for (const model of models) {
    const state = fpMap[rowKeyOf(model)]
    if (!state) continue
    if (state.status === 'skipped') {
      skipped += 1
      finished += 1
    } else if (state.status === 'fail') {
      fail += 1
      finished += 1
    } else if (state.status === 'done') {
      finished += 1
      if (state.verdict === 'match') match += 1
      else if (state.verdict === 'mismatch') mismatch += 1
      else if (state.verdict === 'drift') drift += 1
      else if (state.verdict === 'blind') blind += 1
      else if (state.verdict === 'not_model') notModel += 1
      else if (state.verdict === 'unscorable') unscorable += 1
      else fail += 1
    }
  }
  const pct = models.length ? Math.round((finished / models.length) * 100) : 0
  return {
    match,
    mismatch,
    drift,
    blind,
    notModel,
    unscorable,
    skipped,
    fail,
    finished,
    pct,
  }
}

export function resetAbortedConnMap(
  prev: Readonly<Record<string, ConnItemState>>,
): Record<string, ConnItemState> {
  const next: Record<string, ConnItemState> = {}
  for (const [key, item] of Object.entries(prev)) {
    next[key] = item.status === 'running' || item.status === 'queued' ? { status: 'idle' } : item
  }
  return next
}

export function resetAbortedFpMap(
  prev: Readonly<Record<string, FpItemState>>,
): Record<string, FpItemState> {
  const next: Record<string, FpItemState> = {}
  for (const [key, item] of Object.entries(prev)) {
    next[key] = item.status === 'running' || item.status === 'queued' ? { status: 'idle' } : item
  }
  return next
}

/** 返回测试失败且当前仍处于启用状态的模型，供「禁用失败模型」按钮使用。 */
export function failedDisableTargets(
  models: readonly ManageModel[],
  mode: BatchTestMode,
  connMap: Readonly<Record<string, ConnItemState>>,
  fpMap: Readonly<Record<string, FpItemState>>,
): ManageModel[] {
  return models.filter(model => {
    const key = rowKeyOf(model)
    const isFailed = mode === 'connectivity'
      ? connMap[key]?.status === 'fail'
      : fpMap[key]?.status === 'fail'
    return isFailed && rowEnabled(model)
  })
}
