/**
 * Agent2API · 「测试模型」两层弹窗 —— React 岛（支持「连通性测试」与「指纹检测」双模式）。
 *
 * 入口在**模型管理页操作列**那颗「测试」（models-cells.tsx 的 `case 'act'`），以及本次会话
 * 指纹检测完成后模型名旁挂出的轻量状态徽章（点开直接切到「指纹检测」模式）。
 *
 * ── 两层：参数在下、结果在上 ──────────────────────────────────
 *   1. **参数层**（外层 Dialog）：模式切换（非对话模型隐藏）+ 目标行 + API Key + 模式专属参数
 *      （连通性：系统/用户提示词；指纹检测：对照模型[默认不指定]/探测轮数/本地指纹库状态）+
 *      共用转发参数（对话协议 / 测试节点 / 思考等级 / 流式 / 测试账号）；
 *   2. **结果层**（内层 Dialog，按账号分块）：测试中 / 一成一败 / 全部失败 / 指纹多账号混流与
 *      单账号原地「补测 1 轮」都住在这一层。
 *
 * ── 口径：走真实转发链路，按账号钉住 ──────────────────────────
 * 两种模式共用同一套 `POST /api/models/test` 真实转发链路：
 *   · 连通性测试：每勾一个账号并发发 1 条最小请求；
 *   · 指纹检测：每勾一个账号并发启动 1 条探针循环，串行发 N（1..=3）轮跨语言随机整数探针，
 *     全部回包后交本机 `POST /api/models/fingerprint/analyze` 在本地比对参考指纹库（lmfpd）。
 * 均带「测试」来源标记记入请求日志、排除出报表统计，并通过前端生成的 `test_id` 对接
 * `terminateStatsRequest` 实现在途中止。
 */

import * as React from 'react'
import {
  Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList, ComboboxTrigger, ComboboxValue,
  Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Input, Label, MultiSelect, SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Switch, Textarea, Tooltip, TooltipContent, TooltipTrigger,
} from '@ui'
import {
  DEFAULT_PROVIDER_ID, byPriorityOrder, displayNameOf, isRateLimited, positionMap, providerFeatures,
} from './accounts-domain'
import {
  POOL_VALUE_PREFIX, poolItemLabel, type AccountRecord, type PoolItem,
} from './accounts-shared'
import * as customSource from './models-custom-source'
import type { ManageModel } from './models-custom-source'
import { POSITIVE_REASONING_LEVELS, levels as reasoningLevels, modelReasoning } from './models-reasoning'
import {
  bindingsOf, errorMessage, getSnapshot, levelOf, modelRowOf, providerLabelOf, toast,
} from './models-panel-state'
import { t } from '../i18n'
import { ModelApiKeyField } from '../../../ui-shared/model-api-key-field'
import { modelApiKeyAllowsTest } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'
import { gatewayBase } from './assistant-state'
import { ModelTestResult, modelTestOk as isOk, type ModelTestSlot as Slot, type TestModelResponse } from './model-test-result'
import {
  beginConnectivityTest,
  cancelConnectivityRun,
  finishConnectivityTest,
  updateConnectivityRunning,
} from './model-test-store'
import {
  DEFAULT_IMAGE_EDIT_PROMPT,
  DEFAULT_IMAGE_GENERATE_PROMPT,
  ModelTestImageControls,
} from './model-test-image-controls'
import {
  ModelFingerprintResult,
  type FingerprintRoundRecord,
  type ModelFingerprintSlot,
} from './model-fingerprint-result'
import {
  clearLastFingerprint,
  fingerprintVerdictMeta,
  isFingerprintStale,
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  useLastFingerprint,
  type FingerprintAnalysis,
  type FingerprintBankStatus,
  type FingerprintChallenge,
  type FingerprintRefreshResponse,
  type FingerprintStatusResponse,
} from './model-fingerprint-store'

/* ─── 类型 ─────────────────────────────────── */

export type ModelTestMode = 'connectivity' | 'fingerprint'

/** 被测试的那一行：带 `(provider, id)` 定位键，以及可选初始模式 */
export type ModelTestTarget = {
  provider: string
  id: string
  initialMode?: ModelTestMode
}

/** 一次测试的请求体（字段名与后端 `api::model_test` 逐字对齐，snake_case） */
type TestModelRequest = {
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

type WindowBridge = {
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
    getState?: () => { accounts?: { accounts?: AccountRecord[] } } | null | undefined
  }
  wbProviders?: {
    PROTOCOL_OPTIONS?: Array<{ value: string; label: string }>
  }
}

function bridge(): WindowBridge {
  return window as unknown as WindowBridge
}

/* ─── 常量 ─────────────────────────────────── */

export const DEFAULT_PROMPT = '你好'
const DEFAULT_TTS_PROMPT = '你好，这是一次语音合成连通性测试。'
const MAX_PROMPT_CHARS = 4000
export const DEFAULT_TIMEOUT_SECS = 180
export const DEFAULT_FINGERPRINT_TIMEOUT_SECS = 360
export const MIN_TIMEOUT_SECS = 10
export const MAX_TIMEOUT_SECS = 600

export function defaultTestTimeoutSecs(mode: ModelTestMode): number {
  return mode === 'fingerprint' ? DEFAULT_FINGERPRINT_TIMEOUT_SECS : DEFAULT_TIMEOUT_SECS
}
const REF_UNSET = '__unset__'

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
export const DEFAULT_FINGERPRINT_PROBE_ROUNDS = '3'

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

const FALLBACK_PROTOCOLS: Array<{ value: string; label: string }> = [
  { value: 'chat_completions', label: 'OpenAI - Chat Completions' },
  { value: 'responses', label: 'OpenAI - Responses' },
  { value: 'anthropic', label: 'Anthropic - Messages' },
  { value: 'gemini', label: 'Google - Gemini' },
  { value: 'tts', label: '语音合成 (/audio/speech)' },
  { value: 'embeddings', label: 'OpenAI - Embeddings' },
  { value: 'rerank', label: 'Rerank (/rerank)' },
  { value: 'decisions', label: 'OpenAI - Decisions (/decisions)' },
  { value: 'systemone', label: 'System One (/systemone)' },
]

const PROXY_SYSTEM = 'system'
const PROXY_DIRECT = 'direct'

const SOURCE_LABEL: Record<string, string> = {
  remote: t('远程目录'),
  builtin: t('内置清单'),
  manual: t('手动登记'),
}

/* ─── 纯函数工具 ─────────────────────────────── */

function allAccounts(): AccountRecord[] {
  return bridge().wbApp?.getState?.()?.accounts?.accounts || []
}

function usableAccounts(provider: string): AccountRecord[] {
  return allAccounts()
    .filter(account => (account.provider || DEFAULT_PROVIDER_ID) === provider
      && account.available !== false && account.enabled !== false)
    .sort(byPriorityOrder)
}

function accountLabel(account: AccountRecord): string {
  const email = String(account.email || '').trim()
  if (email && providerFeatures(account.provider).emailAsName) return email
  return displayNameOf(account) || email || t('未命名账号')
}

function newTestId(): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return uuid
  const hex = (count: number): string =>
    Array.from({ length: count }, () => Math.floor(Math.random() * 16).toString(16)).join('')
  return `${hex(8)}-${hex(4)}-4${hex(3)}-a${hex(3)}-${hex(12)}`
}

function formatBuiltDate(raw?: string | null): string {
  const text = String(raw || '').trim()
  if (!text) return ''
  return text.length >= 10 ? text.slice(0, 10) : text
}

function pickSummaryForTable(slots: ModelFingerprintSlot[]): FingerprintAnalysis | null {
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

/* ─── 小件 ─────────────────────────────────── */

function NoteBlock({ children, plain = false }: { children: React.ReactNode; plain?: boolean }) {
  return (
    <p className={plain
      ? 'flex items-center gap-2 text-xs leading-[1.6] text-subtle'
      : 'flex gap-2 rounded-md border border-border bg-surface-2 px-3 py-2.5 text-xs leading-[1.65] text-subtle'}>
      <span aria-hidden='true'
        className={plain
          ? 'size-4 flex-none rounded-full border border-border-strong text-center text-[10px] leading-[14px]'
          : 'mt-px size-4 flex-none rounded-full border border-border-strong text-center text-[10px] leading-[14px]'}>i</span>
      <span>{children}</span>
    </p>
  )
}

function useClock(active: boolean): number {
  const [now, setNow] = React.useState(() => Date.now())
  React.useEffect(() => {
    if (!active) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 400)
    return () => window.clearInterval(timer)
  }, [active])
  return now
}

/* ─── 弹窗本体 ───────────────────────────────── */

export function ModelTestDialog({ target, onClose }: { target: ModelTestTarget; onClose: () => void }) {
  const provider = target.provider
  const model = modelRowOf(provider, target.id)
  const savedFingerprint = useLastFingerprint(provider, target.id)
  const imageCaps = imageCapabilitiesOf(model)
  const isImage = imageCaps.isImage
  const isEmbedding = Boolean(model && (
    model.kind === 'embedding'
    || model.supports_embeddings === true
    || model.effectiveProtocol === 'embeddings'
  ))
  const isRerank = Boolean(model && (
    model.kind === 'rerank'
    || model.supports_rerank === true
    || model.effectiveProtocol === 'rerank'
  ))
  const isDecision = Boolean(model && (
    model.kind === 'decision'
    || model.supports_decisions === true
    || model.effectiveProtocol === 'decisions'
    || model.effectiveProtocol === 'systemone'
  ))
  const isTts = Boolean(model && (
    model.kind === 'speech'
    || model.effectiveProtocol === 'tts'
    || model.effectiveProtocol === 'gemini_tts'
  ))
  const isNonChat = isImage || isEmbedding || isRerank || isDecision || isTts
  const defaultProtocol = isImage
    ? (imageCaps.supportsGen ? 'images_generations' : 'images_edits')
    : isEmbedding
      ? 'embeddings'
      : isRerank
        ? 'rerank'
        : isDecision
          ? (model?.effectiveProtocol === 'systemone' ? 'systemone' : 'decisions')
          : isTts
            ? 'tts'
            : 'chat_completions'
  const defaultPromptFor = (proto: string): string => (
    proto === 'images_generations'
      ? DEFAULT_IMAGE_GENERATE_PROMPT
      : proto === 'images_edits'
        ? DEFAULT_IMAGE_EDIT_PROMPT
        : proto === 'tts'
          ? DEFAULT_TTS_PROMPT
          : DEFAULT_PROMPT
  )

  const usable = usableAccounts(provider)
  const positions = positionMap(allAccounts())

  const [mode, setMode] = React.useState<ModelTestMode>(() =>
    !isNonChat && target.initialMode === 'fingerprint' ? 'fingerprint' : 'connectivity',
  )
  const [systemPrompt, setSystemPrompt] = React.useState('')
  const [prompt, setPrompt] = React.useState(() => defaultPromptFor(defaultProtocol))
  const [protocol, setProtocol] = React.useState(() => defaultProtocol)
  const [imageSize, setImageSize] = React.useState('')
  const [refImages, setRefImages] = React.useState<string[]>([])
  const isImageEdit = isImage && protocol === 'images_edits'

  const levelOptions = model && !isNonChat
    ? reasoningLevels(getSnapshot().data, model)
        .filter(level => !['off', 'none'].includes(level.toLowerCase()))
    : []
  const defaultClosed = Boolean(model && bindingsOf(model).find(binding => binding.isDefault)?.enabled === false)
  const boundLevel = model ? levelOf(model.id, model.id, provider) : ''
  const hasActiveBoundLevel = !defaultClosed && Boolean(boundLevel)
  const defaultReasoningFor = (nextMode: ModelTestMode): string => defaultTestReasoning({
    mode: nextMode,
    isNonChat,
    model,
    hasActiveBoundLevel,
  })
  const initialReasoning = defaultReasoningFor(mode)

  // 指纹检测参数（对照模型默认不指定，探测轮数默认 3 轮）
  const [refModel, setRefModel] = React.useState<string>(REF_UNSET)
  const [refModelSearch, setRefModelSearch] = React.useState('')
  const [probeRoundsKey, setProbeRoundsKey] = React.useState<string>(DEFAULT_FINGERPRINT_PROBE_ROUNDS)
  const [bankStatus, setBankStatus] = React.useState<FingerprintBankStatus | null>(null)
  const [sampleProbe, setSampleProbe] = React.useState<string>('')
  const [probePreviewOpen, setProbePreviewOpen] = React.useState(false)
  const [bankBusy, setBankBusy] = React.useState(false)
  const bankAutoFetchedRef = React.useRef(false)

  const [proxy, setProxy] = React.useState('')
  const [pool, setPool] = React.useState<PoolItem[] | null>(null)
  const [poolError, setPoolError] = React.useState('')
  const [reasoning, setReasoning] = React.useState(() => initialReasoning)
  const reasoningTouchedRef = React.useRef(false)
  const defaultReasoningForRef = React.useRef(defaultReasoningFor)
  defaultReasoningForRef.current = defaultReasoningFor
  const [timeoutInput, setTimeoutInput] = React.useState(() => String(defaultTestTimeoutSecs(mode)))
  const timeoutTouchedRef = React.useRef(false)

  React.useEffect(() => {
    const nextMode: ModelTestMode = !isNonChat && target.initialMode === 'fingerprint' ? 'fingerprint' : 'connectivity'
    setMode(nextMode)
    setProtocol(defaultProtocol)
    setPrompt(defaultPromptFor(defaultProtocol))
    setImageSize('')
    setRefImages([])
    reasoningTouchedRef.current = false
    setReasoning(defaultReasoningForRef.current(nextMode))
    timeoutTouchedRef.current = false
    setTimeoutInput(String(defaultTestTimeoutSecs(nextMode)))
  }, [target.provider, target.id, target.initialMode, defaultProtocol, isNonChat])

  React.useEffect(() => {
    setRefModel(REF_UNSET)
    setRefModelSearch('')
  }, [target.provider, target.id])

  function handleModeChange(next: ModelTestMode): void {
    setMode(next)
    if (!reasoningTouchedRef.current) {
      setReasoning(defaultReasoningFor(next))
    }
    if (!timeoutTouchedRef.current) {
      setTimeoutInput(String(defaultTestTimeoutSecs(next)))
    }
  }

  function handleProtocolChange(next: string): void {
    const prevDefault = defaultPromptFor(protocol)
    setProtocol(next)
    if (!prompt.trim() || prompt.trim() === prevDefault) {
      setPrompt(defaultPromptFor(next))
    }
  }
  const [stream, setStream] = React.useState(true)
  const keyState = useModelApiKeys(async () => {
    const load = bridge().workbuddyDesktop?.getModelApiKeys
    if (!load) throw new Error(t('当前环境不支持读取 API Key'))
    return load()
  })
  const { value: apiKeyId, ready: keySelectionReady, select: setApiKeyId } = useRememberedModelApiKey('model-test', gatewayBase)
  const selectedKey = keyState.keys.find(key => key.id === apiKeyId)
  const keyAllowed = Boolean(selectedKey && modelApiKeyAllowsTest(selectedKey, target.id, provider))
  const selectedKeyRef = React.useRef(selectedKey)
  selectedKeyRef.current = selectedKey

  const [picked, setPicked] = React.useState<string[]>(() => {
    const first = usable.find(account => !isRateLimited(account, target.id)) || usable[0]
    return first ? [first.id] : []
  })
  const [slots, setSlots] = React.useState<Slot[]>([])
  const [fpSlots, setFpSlots] = React.useState<ModelFingerprintSlot[]>([])
  const [resultMode, setResultMode] = React.useState<ModelTestMode>('connectivity')
  const [folds, setFolds] = React.useState<ReadonlySet<string>>(() => new Set())

  const seq = React.useRef(0)
  const connRunTokenRef = React.useRef('')
  const slotsRef = React.useRef<Slot[]>([])
  slotsRef.current = slots
  const fpSlotsRef = React.useRef<ModelFingerprintSlot[]>([])
  fpSlotsRef.current = fpSlots

  const hasResults = resultMode === 'connectivity' ? slots.length > 0 : fpSlots.length > 0
  const running = resultMode === 'connectivity'
    ? slots.some(slot => slot.state === 'running')
    : fpSlots.some(slot => slot.state === 'running' || Boolean(slot.supplementing))
  const now = useClock(running)

  /** 打开弹窗时读取一次代理池列表 */
  React.useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const getPool = bridge().workbuddyDesktop?.getProxyPool
        if (typeof getPool !== 'function') throw new Error(t('当前环境不支持代理池'))
        const data = await getPool()
        if (!alive) return
        if (!data || typeof data !== 'object' || !Array.isArray(data.items)) {
          throw new Error(t('代理池响应异常'))
        }
        setPool(data.items)
        setPoolError('')
      } catch (error) {
        if (!alive) return
        setPool([])
        setPoolError(errorMessage(error))
      }
    })()
    return () => { alive = false }
  }, [])

  /** 切到「指纹检测」时加载本地指纹库状态；若尚未下载，首次自动拉取一次以便对照列表就绪 */
  React.useEffect(() => {
    if (mode !== 'fingerprint' || isNonChat) return
    let alive = true
    void (async () => {
      const api = bridge().workbuddyDesktop
      if (!api?.getFingerprintStatus) return
      try {
        const res = await api.getFingerprintStatus()
        if (!alive || !res) return
        if (res.status) {
          setBankStatus(res.status)
          setFingerprintBankBuiltAt(res.status.built_at)
        }
        if (res.sample_probe) setSampleProbe(res.sample_probe)
        if (res.status && !res.status.ready && !bankAutoFetchedRef.current && api.refreshFingerprintBank) {
          bankAutoFetchedRef.current = true
          setBankBusy(true)
          try {
            const refreshed = await api.refreshFingerprintBank()
            if (!alive || !refreshed) return
            if (refreshed.status) {
              setBankStatus(refreshed.status)
              setFingerprintBankBuiltAt(refreshed.status.built_at)
            }
            if (refreshed.sample_probe) setSampleProbe(refreshed.sample_probe)
          } finally {
            if (alive) setBankBusy(false)
          }
        }
      } catch {
        // 状态读取失败时留给用户手动重试
      }
    })()
    return () => { alive = false }
  }, [mode, isNonChat])

  const handleRefreshBank = React.useCallback(async () => {
    const api = bridge().workbuddyDesktop
    if (!api?.refreshFingerprintBank || bankBusy) return
    setBankBusy(true)
    try {
      const res = await api.refreshFingerprintBank()
      if (res?.status) {
        setBankStatus(res.status)
        setFingerprintBankBuiltAt(res.status.built_at)
      }
      if (res?.sample_probe) setSampleProbe(res.sample_probe)
      if (res?.status?.ready) {
        toast(res.message || t('本地指纹库已就绪'))
      } else {
        toast(res?.message || t('拉取指纹参考库失败'), 'err')
      }
    } catch (error) {
      toast(errorMessage(error), 'err')
    } finally {
      setBankBusy(false)
    }
  }, [bankBusy])

  /** 中止在途请求：seq 自增 + 逐个置位取消令牌 + 复位列表行测试胶囊 */
  const abort = React.useCallback((quiet = false) => {
    const inflightConn = slotsRef.current.filter(slot => slot.state === 'running')
    const inflightFp = fpSlotsRef.current.filter(slot => slot.state === 'running' || slot.supplementing)
    seq.current += 1
    if (connRunTokenRef.current) {
      cancelConnectivityRun(connRunTokenRef.current)
      connRunTokenRef.current = ''
    }
    for (const slot of inflightConn) {
      void bridge().workbuddyDesktop?.terminateStatsRequest?.(slot.testId)?.catch(() => {})
    }
    for (const slot of inflightFp) {
      if (slot.activeTestId) {
        void bridge().workbuddyDesktop?.terminateStatsRequest?.(slot.activeTestId)?.catch(() => {})
      }
    }
    setSlots([])
    setFpSlots([])
    const total = inflightConn.length + inflightFp.length
    if (total && !quiet) toast(t('已中止在途测试（{n} 个账号）', { n: total }))
  }, [])

  React.useEffect(() => () => { abort(true) }, [abort])

  function parseTimeoutSecs(): number | null {
    const trimmed = timeoutInput.trim()
    if (!trimmed) return defaultTestTimeoutSecs(mode)
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value < MIN_TIMEOUT_SECS || value > MAX_TIMEOUT_SECS) {
      return null
    }
    return value
  }

  function publishConnectivityOutcome(runToken: string, finalSlots: Slot[]): void {
    const okSlots = finalSlots.filter(isOk)
    if (okSlots.length > 0) {
      const best = [...okSlots].sort((a, b) => {
        const left = a.result?.ttfb_ms ?? a.result?.duration_ms ?? Number.MAX_SAFE_INTEGER
        const right = b.result?.ttfb_ms ?? b.result?.duration_ms ?? Number.MAX_SAFE_INTEGER
        return left - right
      })[0]
      const status = typeof best.result?.status === 'number' ? best.result.status : null
      finishConnectivityTest(provider, target.id, runToken, {
        status: 'ok',
        ttftMs: typeof best.result?.ttfb_ms === 'number' ? best.result.ttfb_ms : null,
        totalMs: typeof best.result?.duration_ms === 'number' ? best.result.duration_ms : null,
        httpStatus: status,
        summary: finalSlots.length > 1
          ? t('{ok}/{total} 个账号连通正常（HTTP {status}）', {
            ok: okSlots.length,
            total: finalSlots.length,
            status: status || 200,
          })
          : t('连通正常（HTTP {status}）', { status: status || 200 }),
      })
      return
    }
    const firstFail = finalSlots[0]
    const status = typeof firstFail?.result?.status === 'number' ? firstFail.result.status : null
    const summary = firstFail?.transport
      || String(firstFail?.result?.error || t('上游返回 HTTP {status}', { status: status || 0 }))
    finishConnectivityTest(provider, target.id, runToken, {
      status: 'fail',
      httpStatus: status,
      summary,
    })
  }

  /** 连通性测试：单账号发送 */
  async function sendConnectivity(slot: Slot, timeoutSecs: number, runId: number, runToken: string): Promise<void> {
    const effectiveProtocol = isImage
      ? (protocol === 'images_edits' && imageCaps.supportsEdit ? 'images_edits' : (imageCaps.supportsGen ? 'images_generations' : 'images_edits'))
      : isEmbedding
        ? 'embeddings'
        : isRerank
          ? 'rerank'
          : isDecision
            ? (protocol === 'systemone' ? 'systemone' : 'decisions')
            : protocol
    const body: TestModelRequest = {
      provider,
      model: target.id,
      account_id: slot.accountId,
      prompt: prompt.trim(),
      system_prompt: isNonChat ? '' : systemPrompt.trim(),
      reasoning: isNonChat ? '' : reasoning,
      stream: isNonChat ? false : stream,
      protocol: effectiveProtocol,
      ...(isImage && imageSize ? { size: imageSize } : {}),
      ...(effectiveProtocol === 'images_edits' ? { images: refImages } : {}),
      ...(proxy ? { proxy } : {}),
      timeout_secs: timeoutSecs,
      test_id: slot.testId,
    }
    const settle = (patch: Partial<Slot>): void => {
      if (seq.current !== runId) return
      setSlots(previous => {
        const next = previous.map(item => (item.testId === slot.testId ? { ...item, ...patch } : item))
        const doneCount = next.filter(item => item.state === 'done').length
        if (doneCount < next.length) {
          updateConnectivityRunning(
            provider,
            target.id,
            runToken,
            t('测试中（{done}/{total}）…', { done: doneCount, total: next.length }),
          )
        } else if (next.length > 0) {
          publishConnectivityOutcome(runToken, next)
          if (connRunTokenRef.current === runToken) connRunTokenRef.current = ''
        }
        return next
      })
    }
    try {
      const key = selectedKeyRef.current
      if (!key) throw new Error(t('请先选择一把 API Key'))
      const result = await bridge().workbuddyDesktop?.testModel(body, key.key)
      if (!result) {
        settle({ state: 'done', transport: t('桥接调用返回空（本机网关没有响应这次测试）') })
        return
      }
      settle({ state: 'done', result })
    } catch (error) {
      settle({ state: 'done', transport: errorMessage(error) })
    }
  }

  /** 执行单条指纹探针请求（复用 POST /api/models/test） */
  async function runSingleProbe(
    accountId: string,
    round: number,
    challenge: FingerprintChallenge,
    testId: string,
    apiKey: string,
    timeoutSecs: number,
  ): Promise<{ ok: boolean; record: FingerprintRoundRecord; status?: number; error?: string }> {
    const started = Date.now()
    const body: TestModelRequest = {
      provider,
      model: target.id,
      account_id: accountId,
      prompt: challenge.prompt,
      system_prompt: '',
      reasoning,
      stream,
      protocol,
      ...(proxy ? { proxy } : {}),
      timeout_secs: timeoutSecs,
      test_id: testId,
    }
    try {
      const result = await bridge().workbuddyDesktop?.testModel(body, apiKey)
      if (!result) {
        return {
          ok: false,
          error: t('桥接调用返回空（本机网关没有响应这次测试）'),
          record: {
            round,
            challenge,
            text: '',
            durationMs: Date.now() - started,
            tokens: 0,
            error: t('本机网关无响应'),
          },
        }
      }
      const status = Number(result.status) || 0
      const ok = !result.error && status >= 200 && status < 300
      const tokens = Number(result.total_tokens)
        || (Number(result.prompt_tokens) || 0) + (Number(result.completion_tokens) || 0)
      return {
        ok,
        status,
        error: ok ? undefined : (result.error || t('上游返回 HTTP {status}', { status })),
        record: {
          round,
          challenge,
          text: String(result.reply ?? ''),
          durationMs: Number(result.duration_ms) || (Date.now() - started),
          ttfbMs: result.ttfb_ms ?? null,
          tokens,
          status,
          error: ok ? undefined : (result.error || `HTTP ${status}`),
        },
      }
    } catch (error) {
      const msg = errorMessage(error)
      return {
        ok: false,
        error: msg,
        record: {
          round,
          challenge,
          text: '',
          durationMs: Date.now() - started,
          tokens: 0,
          error: msg,
        },
      }
    }
  }

  /** 指纹检测：单账号跑完 N 轮探针并本地比对 */
  async function sendFingerprintAccount(
    slot: ModelFingerprintSlot,
    totalRounds: number,
    referenceModel: string | null,
    timeoutSecs: number,
    runId: number,
  ): Promise<void> {
    const api = bridge().workbuddyDesktop
    const updateSlot = (patch: Partial<ModelFingerprintSlot>) => {
      if (seq.current !== runId) return
      setFpSlots(prev => prev.map(item => (item.accountId === slot.accountId ? { ...item, ...patch } : item)))
    }

    try {
      const key = selectedKeyRef.current
      if (!key) throw new Error(t('请先选择一把 API Key'))
      if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint) {
        throw new Error(t('当前网关版本不支持指纹检测接口，请更新并重启软件'))
      }

      const gen = await api.generateFingerprintChallenges({ count: totalRounds })
      if (seq.current !== runId) return
      const challenges = gen?.challenges || []
      if (!challenges.length) throw new Error(t('未能生成指纹探针'))

      const records: FingerprintRoundRecord[] = []
      let firstErr: string | undefined
      let firstErrStatus: number | undefined

      for (let i = 0; i < challenges.length; i += 1) {
        if (seq.current !== runId) return
        const challenge = challenges[i]
        const testId = newTestId()
        updateSlot({
          activeTestId: testId,
          phaseText: t('正在发送探针 {cur}/{total}（{lang} · {n} 整数）…', {
            cur: i + 1,
            total: challenges.length,
            lang: challenge.lang,
            n: challenge.expected_count,
          }),
        })
        const res = await runSingleProbe(slot.accountId, i + 1, challenge, testId, key.key, timeoutSecs)
        if (seq.current !== runId) return
        records.push(res.record)
        if (!res.ok && !firstErr) {
          firstErr = res.error
          firstErrStatus = res.status
        }
        updateSlot({
          completedRounds: i + 1,
          rounds: [...records],
          activeTestId: '',
        })
        // 首轮即因 429 / 401 / 403 / 404 失败时不再继续消耗剩余探针额度
        if (!res.ok && i === 0 && (res.status === 429 || res.status === 401 || res.status === 403 || res.status === 404)) {
          updateSlot({
            state: 'done',
            error: res.error,
            errorStatus: res.status,
            rounds: [...records],
          })
          return
        }
      }

      const succeeded = records.filter(r => !r.error && r.text.trim().length > 0)
      if (!succeeded.length) {
        updateSlot({
          state: 'done',
          error: firstErr || t('所有探针轮次均未返回有效正文'),
          errorStatus: firstErrStatus,
          rounds: [...records],
        })
        return
      }

      updateSlot({
        phaseText: t('探针全部返回，正在本地比对指纹库…'),
        activeTestId: '',
      })

      const analyzed = await api.analyzeFingerprint({
        outputs: records.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
        reference_model: referenceModel,
      })
      if (seq.current !== runId) return
      if (analyzed?.status) {
        setBankStatus(analyzed.status)
        setFingerprintBankBuiltAt(analyzed.status.built_at)
      }
      if (!analyzed?.analysis) throw new Error(t('指纹评分返回为空'))

      if (analyzed.analysis.used_outputs < analyzed.analysis.total_outputs) {
        setFolds(previous => {
          const foldKey = `fp-${slot.accountId}`
          if (previous.has(foldKey)) return previous
          const next = new Set(previous)
          next.add(foldKey)
          return next
        })
      }
      setFpSlots(prev => {
        const next = prev.map(item =>
          item.accountId === slot.accountId
            ? { ...item, state: 'done' as const, activeTestId: '', rounds: [...records], analysis: analyzed.analysis }
            : item,
        )
        const summary = pickSummaryForTable(next)
        if (summary && next.every(s => s.state === 'done')) {
          setLastFingerprint(provider, target.id, {
            verdict: summary.verdict,
            topModel: summary.prediction_name || summary.prediction,
            probability: summary.probability,
            summary: summary.summary,
            referenceModel: summary.reference_model ?? referenceModel,
            bankBuiltAt: summary.bank_built_at || analyzed.status?.built_at || bankStatus?.built_at || '',
          })
        }
        return next
      })
    } catch (error) {
      updateSlot({
        state: 'done',
        activeTestId: '',
        error: errorMessage(error),
      })
    }
  }

  /** 单账号原地补测 1 轮（补齐至 3 轮有效样本后解锁闭集校准置信度，含失效轮次上限保护） */
  async function supplementAccount(accountId: string): Promise<void> {
    const MAX_FINGERPRINT_ATTEMPTS = 6
    const targetSlot = fpSlotsRef.current.find(s => s.accountId === accountId)
    if (
      !targetSlot
      || !targetSlot.analysis?.can_supplement
      || targetSlot.rounds.length >= MAX_FINGERPRINT_ATTEMPTS
      || targetSlot.supplementing
    ) return
    const key = selectedKeyRef.current
    const api = bridge().workbuddyDesktop
    if (!key || !api?.generateFingerprintChallenges || !api?.analyzeFingerprint) {
      toast(t('请先选择一把有效的 API Key'), 'err')
      return
    }
    const timeoutSecs = parseTimeoutSecs() ?? DEFAULT_FINGERPRINT_TIMEOUT_SECS
    const runId = seq.current
    const testId = newTestId()
    setFpSlots(prev =>
      prev.map(item =>
        item.accountId === accountId ? { ...item, supplementing: true, activeTestId: testId } : item,
      ),
    )

    try {
      const usedLengths = targetSlot.rounds.map(r => r.challenge.expected_count)
      const gen = await api.generateFingerprintChallenges({ count: 1, used_lengths: usedLengths })
      if (seq.current !== runId) return
      const challenge = gen?.challenges?.[0]
      if (!challenge) throw new Error(t('未能生成补充探针'))

      const nextRoundNo = targetSlot.rounds.length + 1
      const probeRes = await runSingleProbe(accountId, nextRoundNo, challenge, testId, key.key, timeoutSecs)
      if (seq.current !== runId) return

      const mergedRounds = [...targetSlot.rounds, probeRes.record]
      const referenceModel = refModel === REF_UNSET ? null : refModel
      const analyzed = await api.analyzeFingerprint({
        outputs: mergedRounds.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
        reference_model: referenceModel,
      })
      if (seq.current !== runId) return
      if (analyzed?.status) {
        setBankStatus(analyzed.status)
        setFingerprintBankBuiltAt(analyzed.status.built_at)
      }
      if (!analyzed?.analysis) throw new Error(t('补测评分返回为空'))

      const newDiag = analyzed.analysis.diagnostics[mergedRounds.length - 1]
      const newRoundAccepted = !probeRes.record.error && Boolean(newDiag?.accepted)
      if (!newRoundAccepted) {
        setFolds(previous => {
          const foldKey = `fp-${accountId}`
          if (previous.has(foldKey)) return previous
          const next = new Set(previous)
          next.add(foldKey)
          return next
        })
      }
      setFpSlots(prev => {
        const next = prev.map(item =>
          item.accountId === accountId
            ? {
              ...item,
              totalRounds: mergedRounds.length,
              completedRounds: mergedRounds.length,
              supplementing: false,
              activeTestId: '',
              rounds: mergedRounds,
              analysis: analyzed.analysis,
            }
            : item,
        )
        const summary = pickSummaryForTable(next)
        if (summary) {
          setLastFingerprint(provider, target.id, {
            verdict: summary.verdict,
            topModel: summary.prediction_name || summary.prediction,
            probability: summary.probability,
            summary: summary.summary,
            referenceModel: summary.reference_model ?? referenceModel,
            bankBuiltAt: summary.bank_built_at || analyzed.status?.built_at || bankStatus?.built_at || '',
          })
        }
        return next
      })
      if (probeRes.record.error) {
        toast(
          t('第 {n} 轮补测失败：{error}', { n: nextRoundNo, error: probeRes.record.error }),
          'err',
        )
      } else if (!newDiag?.accepted) {
        toast(
          t('第 {n} 轮补测有效数字不足，未计入（当前有效 {used}/3 轮）', {
            n: nextRoundNo,
            used: analyzed.analysis.used_outputs,
          }),
          'err',
        )
      } else {
        toast(t('已完成第 {n} 轮补测，指纹结论已更新', { n: nextRoundNo }))
      }
    } catch (error) {
      if (seq.current !== runId) return
      setFpSlots(prev =>
        prev.map(item =>
          item.accountId === accountId ? { ...item, supplementing: false, activeTestId: '' } : item,
        ),
      )
      toast(errorMessage(error), 'err')
    }
  }

  /** 发起一轮（根据当前模式分派连通性或指纹检测） */
  function run(): void {
    if (!keySelectionReady || !keyState.ready || !selectedKey) {
      toast(t('请先选择一把 API Key'), 'err')
      return
    }
    if (!keyAllowed) {
      toast(t('所选 API Key 无权调用此模型或提供商'), 'err')
      return
    }
    if (isImageEdit && !refImages.length) {
      toast(t('图片编辑测试需要至少选择 1 张参考图'), 'err')
      return
    }
    const chosen = usable.filter(account => picked.includes(account.id))
    if (!chosen.length) {
      toast(t('至少选一个测试账号'), 'err')
      return
    }
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      toast(t('超时时间需填写 {min}～{max} 之间的整数（秒）', { min: MIN_TIMEOUT_SECS, max: MAX_TIMEOUT_SECS }), 'err')
      return
    }
    if (connRunTokenRef.current) {
      cancelConnectivityRun(connRunTokenRef.current)
      connRunTokenRef.current = ''
    }
    const runId = seq.current + 1
    seq.current = runId
    const startedAt = Date.now()
    setFolds(new Set())

    if (mode === 'connectivity' || isNonChat) {
      setResultMode('connectivity')
      setFpSlots([])
      const runToken = `single-${runId}-${newTestId()}`
      connRunTokenRef.current = runToken
      beginConnectivityTest(provider, target.id, runToken, t('测试中…'))
      const next: Slot[] = chosen.map(account => ({
        accountId: account.id,
        label: accountLabel(account),
        position: positions.get(account.id)?.position || 0,
        testId: newTestId(),
        startedAt,
        state: 'running',
      }))
      setSlots(next)
      for (const slot of next) void sendConnectivity(slot, timeoutSecs, runId, runToken)
      return
    }

    const totalRounds = Math.min(3, Math.max(1, Number(probeRoundsKey) || Number(DEFAULT_FINGERPRINT_PROBE_ROUNDS)))
    const referenceModel = refModel === REF_UNSET ? null : refModel
    setResultMode('fingerprint')
    setSlots([])
    const nextFp: ModelFingerprintSlot[] = chosen.map(account => ({
      accountId: account.id,
      label: accountLabel(account),
      position: positions.get(account.id)?.position || 0,
      startedAt,
      totalRounds,
      completedRounds: 0,
      phaseText: t('正在准备指纹探针…'),
      activeTestId: '',
      state: 'running',
      rounds: [],
    }))
    setFpSlots(nextFp)
    for (const slot of nextFp) {
      void sendFingerprintAccount(slot, totalRounds, referenceModel, timeoutSecs, runId)
    }
  }

  function closeResults(): void {
    if (running) abort()
    else {
      setSlots([])
      setFpSlots([])
    }
  }

  const modelTag = <span className='ml-2 font-mono text-[12px] font-normal text-subtle'>{target.id}</span>

  if (!model) {
    return (
      <Dialog open onOpenChange={next => { if (!next) onClose() }}>
        <DialogContent>
          <DialogHeader><DialogTitle>{t('测试模型')}</DialogTitle></DialogHeader>
          <DialogBody>
            <p className='text-sm leading-[1.7] text-subtle'>
              {t('这一行已不在当前清单里（模型被移除、或目录刷新后上游不再提供它）。关闭后刷新列表再试。')}
            </p>
          </DialogBody>
          <DialogFooter>
            <div className='mr-auto' />
            <Button variant='outline' onClick={onClose}>{t('关闭')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    )
  }

  const aliases = bindingsOf(model)
    .filter(binding => !binding.isDefault)
    .map(binding => binding.alias)
  const followLabel = defaultClosed
    ? t('跟随映射（该行未启用，本次不注入）')
    : boundLevel ? t('跟随映射（当前 {level}）', { level: boundLevel }) : t('跟随映射（未绑定等级）')
  const targetTip = mode === 'fingerprint' && !isNonChat
    ? t('以模型本名直发至该提供商，每轮开独立新会话发随机整数探针（不携带自定义系统提示词），全部在本机比对参考指纹库。')
    : [
      t('以模型本名直发'),
      aliases.length
        ? t('另有 {n} 条别名映射（{aliases}），别名不参与本次', { n: aliases.length, aliases: aliases.join(t('、')) })
        : '',
      defaultClosed
        ? t('该行当前未启用：测试照常按本名直发（「先测通、再决定要不要启用」正是这颗按钮的用法），但本行的思考等级绑定不参与本次，生产路由也要等绑定打开后才会放行')
        : boundLevel
          ? t('映射已绑定思考等级 {level}，可用时会优先覆盖本次指定的等级', { level: boundLevel })
          : t('映射上未绑定思考等级，「跟随映射」等于这次不注入'),
    ].filter(Boolean).join(t('；')) + t('。')

  const baseProtocols = bridge().wbProviders?.PROTOCOL_OPTIONS || FALLBACK_PROTOCOLS
  const protocols = isImage
    ? [
      ...(imageCaps.supportsGen ? [{ value: 'images_generations', label: t('图片生成 (/images/generations)') }] : []),
      ...(imageCaps.supportsEdit ? [{ value: 'images_edits', label: t('图片编辑 (/images/edits)') }] : []),
    ]
    : isEmbedding
      ? [{ value: 'embeddings', label: 'OpenAI - Embeddings' }]
      : isRerank
        ? [{ value: 'rerank', label: 'Rerank (/rerank)' }]
        : isDecision
          ? [
            { value: 'decisions', label: 'OpenAI - Decisions (/decisions)' },
            { value: 'systemone', label: 'System One (/systemone)' },
          ]
          : isTts
            ? [{ value: 'tts', label: t('语音合成 (/audio/speech)') }]
            : baseProtocols.filter(item =>
              item.value !== 'images'
              && item.value !== 'images_edits'
              && item.value !== 'embeddings'
              && item.value !== 'rerank'
              && item.value !== 'decisions'
              && item.value !== 'systemone'
              && item.value !== 'tts'
              && item.value !== 'gemini_tts',
            )
  const protocolLabel = protocols.find(item => item.value === protocol)?.label || protocol
  const proxyItems: Array<{ value: string; label: string; disabled?: boolean }> = [
    { value: '', label: t('跟随账号配置') },
    { value: PROXY_SYSTEM, label: t('系统代理') },
    { value: PROXY_DIRECT, label: t('直连') },
    ...(pool ?? []).map(item => ({
      value: `${POOL_VALUE_PREFIX}${item.id}`,
      label: poolItemLabel(item),
      disabled: item.enabled === false,
    })),
  ]
  if (pool === null) {
    proxyItems.push({ value: '__hint_pool__', label: t('正在读取代理列表…'), disabled: true })
  } else if (!pool.length) {
    proxyItems.push({
      value: '__hint_pool__',
      label: poolError ? t('代理列表读取失败') : t('还没有代理（去「网络代理」页添加）'),
      disabled: true,
    })
  }
  const proxyLabel = proxyItems.find(item => item.value === proxy)?.label || t('跟随账号配置')

  const probeRoundOptions = [
    { value: '3', label: t('精准（3 轮 · 推荐，计算闭集置信度，约 3k–4.5k Token）') },
    { value: '2', label: t('标准（2 轮 · 约 1.8k–3k Token）') },
    { value: '1', label: t('快速（1 轮 · 仅初筛排序，约 900 Token）') },
  ]
  const probeRoundLabel = probeRoundOptions.find(o => o.value === probeRoundsKey)?.label || probeRoundOptions[0].label

  const bankModels = bankStatus?.models ?? []
  const refModelLabel = refModel === REF_UNSET
    ? t('暂不指定（盲测）')
    : (bankModels.find(m => m.id === refModel)?.display_name || refModel)
  const refModelOptions: FingerprintRefOption[] = [
    { value: REF_UNSET, label: t('暂不指定（盲测）'), searchText: 'blind unset none' },
    ...bankModels.map(item => ({
      value: item.id,
      label: item.display_name || item.id,
      searchText: [item.id, item.display_name, item.family, item.family_name].filter(Boolean).join(' '),
    })),
  ]
  const selectedRefOption = refModelOptions.find(option => option.value === refModel) ?? null

  const accountOptions = usable.map(account => ({
    value: account.id,
    label: `#${positions.get(account.id)?.position || 0} ${accountLabel(account)}`
      + (isRateLimited(account, target.id) ? t(' · 限额中') : ''),
  }))

  function slotBlock(slot: Slot): React.ReactNode {
    const foldKey = `think-${slot.testId}`
    return <ModelTestResult key={slot.testId} slot={slot} model={target.id} now={now} expanded={folds.has(foldKey)} isImage={isImage}
      onToggle={() => setFolds(previous => {
        const next = new Set(previous)
        if (next.has(foldKey)) next.delete(foldKey)
        else next.add(foldKey)
        return next
      })} />
  }

  function fpSlotBlock(slot: ModelFingerprintSlot): React.ReactNode {
    const foldKey = `fp-${slot.accountId}`
    return (
      <ModelFingerprintResult
        key={slot.accountId}
        slot={slot}
        provider={provider}
        model={target.id}
        protocol={protocol}
        now={now}
        expanded={folds.has(foldKey)}
        onToggle={() => setFolds(previous => {
          const next = new Set(previous)
          if (next.has(foldKey)) next.delete(foldKey)
          else next.add(foldKey)
          return next
        })}
        onSupplement={id => { void supplementAccount(id) }}
        onCopyJson={text => {
          void navigator.clipboard?.writeText(text).catch(() => {})
          toast(t('已复制指纹诊断 JSON'))
        }}
      />
    )
  }

  function results(): React.ReactNode {
    if (resultMode === 'fingerprint') {
      const doneCount = fpSlots.filter(s => s.state === 'done').length
      const matchCount = fpSlots.filter(s => s.analysis?.verdict === 'match').length
      const mismatchCount = fpSlots.filter(s => s.analysis?.verdict === 'mismatch').length
      const driftCount = fpSlots.filter(s => s.analysis?.verdict === 'drift').length
      const blindCount = fpSlots.filter(s => s.analysis?.verdict === 'blind').length
      const failCount = fpSlots.filter(s => Boolean(s.error) || s.analysis?.verdict === 'unscorable' || s.analysis?.verdict === 'not_model').length
      const distinctTopModels = new Set(
        fpSlots.map(s => s.analysis?.prediction).filter((v): v is string => Boolean(v)),
      )
      return (
        <>
          {fpSlots.length > 1 ? (
            running ? (
              <p className='text-xs text-subtle'>
                {t('正在测 ')}<b className='text-foreground'>{fpSlots.length}</b>{t(' 个账号')}
                {doneCount ? <>{t('，已完成 ')}<b className='text-foreground'>{doneCount}</b></> : null}{t('。')}
              </p>
            ) : (
              <div className='flex flex-wrap items-center gap-1.5 text-xs text-subtle'>
                <span>{t('共 {n} 个账号：', { n: fpSlots.length })}</span>
                {matchCount ? <span><b className='text-success'>{matchCount}</b> {t('一致')}</span> : null}
                {mismatchCount ? <span><b className='text-destructive'>{mismatchCount}</b> {t('疑似替换')}</span> : null}
                {driftCount ? <span><b className='text-warning'>{driftCount}</b> {t('存在漂移')}</span> : null}
                {blindCount ? <span><b className='text-primary-fg'>{blindCount}</b> {t('盲测完成')}</span> : null}
                {failCount ? <span><b className='text-destructive'>{failCount}</b> {t('异常/失败')}</span> : null}
                {distinctTopModels.size > 1 ? (
                  <Badge variant='destructive' shape='tag' className='ml-1'>
                    {t('同渠道多账号指纹不一致')}
                  </Badge>
                ) : null}
              </div>
            )
          ) : null}
          {fpSlots.map(slot => fpSlotBlock(slot))}
          {!running ? (
            <NoteBlock>
              {t('行为指纹基于本地参考库统计学相似度，结果仅供参考；同系列邻近版本、不同思考档位或库外新模型可能出现接近得分。')}
            </NoteBlock>
          ) : null}
        </>
      )
    }

    if (running) {
      const done = slots.length - slots.filter(slot => slot.state === 'running').length
      return (
        <>
          {slots.length > 1 ? (
            <p className='text-xs text-subtle'>
              {t('正在测 ')}<b className='text-foreground'>{slots.length}</b>{t(' 个账号')}
              {done ? <>{t('，已完成 ')}<b className='text-foreground'>{done}</b></> : null}{t('。')}
            </p>
          ) : null}
          {slots.map(slot => slotBlock(slot))}
        </>
      )
    }
    const okCount = slots.filter(isOk).length
    return (
      <>
        {slots.length > 1 ? (
          <p className='text-xs text-subtle'>
            <b className={okCount ? 'text-success' : 'text-foreground'}>{okCount}</b>{t(' 成功 ·')}
            <b className={slots.length - okCount ? 'text-destructive' : 'text-foreground'}> {slots.length - okCount}</b>{t(' 失败')}
          </p>
        ) : null}
        {slots.map(slot => slotBlock(slot))}
        {okCount === 0 ? (
          <NoteBlock>
            {t('两边原因不一样时各自处理。如果')}<b className='text-foreground'>{t('同一条错误出现在所有账号上')}</b>{t('，通常就不是账号问题了：先确认这个模型还在上游目录里（「获取模型」刷一次），再看默认绑定指向的上游模型对不对。')}
          </NoteBlock>
        ) : null}
      </>
    )
  }

  return (
    <Dialog open onOpenChange={next => { if (!next) onClose() }}>
      <DialogContent className='w-[min(620px,calc(100vw-48px))]'>
        <DialogHeader>
          <DialogTitle>{t('测试模型')}{modelTag}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          {/* 模式切换：仅对对话模型展示 */}
          {!isNonChat ? (
            <div className='flex flex-wrap items-center justify-between gap-2'>
              <SegmentedControl
                aria-label={t('测试模式')}
                value={mode}
                onValueChange={val => handleModeChange(val as ModelTestMode)}
                options={[
                  { value: 'connectivity', label: t('连通性测试') },
                  { value: 'fingerprint', label: t('指纹检测') },
                ]}
              />
              <span className='text-[11.5px] text-subtle'>
                {mode === 'connectivity'
                  ? t('发最小请求验证通不通、首字延迟与报错')
                  : t('发随机整数探针，本地比对行为指纹库判断实际模型')}
              </span>
            </div>
          ) : null}

          {/* 目标行 */}
          <div className='flex items-center gap-2 rounded-md border border-border bg-surface-inset px-3 py-2.5'>
            <span className='min-w-0 flex-1 truncate font-mono text-[12.5px] font-semibold text-primary-fg'
              title={model.id}>{model.id}</span>
            <Badge shape='tag' variant='brand'>{providerLabelOf(provider)}</Badge>
            <Badge shape='tag' variant='outline'>
              {customSource.isCustom(provider) ? t('自定义家') : (SOURCE_LABEL[model.source] || t('来源未知'))}
            </Badge>
            <Tooltip>
              <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('本次测试的发送口径')} />}>?</TooltipTrigger>
              <TooltipContent>{targetTip}</TooltipContent>
            </Tooltip>
          </div>

          <ModelApiKeyField {...keyState} value={apiKeyId} onChange={setApiKeyId} id='model-test-api-key'
            disabled={!keySelectionReady} rememberSelection
            onRefresh={() => { void keyState.refresh().catch(() => {}) }} t={t} />
          {selectedKey && !keyAllowed ? <p role='status' className='text-xs text-destructive'>{t('所选 API Key 无权调用此模型或提供商')}</p> : null}

          {mode === 'fingerprint' && !isNonChat ? (
            <div className='flex flex-col gap-3'>
              {savedFingerprint ? (() => {
                const savedMeta = fingerprintVerdictMeta(savedFingerprint.verdict)
                const savedProb = typeof savedFingerprint.probability === 'number'
                  ? `${Math.round(savedFingerprint.probability * 100)}%`
                  : ''
                const stale = isFingerprintStale(savedFingerprint, bankStatus?.built_at)
                return (
                  <div className='flex flex-col gap-1.5 rounded-md border border-border bg-surface-2 px-3 py-2.5 text-xs'>
                    <div className='flex flex-wrap items-center gap-2'>
                      <span className='font-medium text-foreground'>{t('已固化指纹')}</span>
                      <Badge variant={savedMeta.variant} shape='tag'>{savedMeta.label}</Badge>
                      {savedProb ? <span className='font-mono text-[11px] text-subtle'>{savedProb}</span> : null}
                      {savedFingerprint.topModel ? (
                        <span className='min-w-0 truncate text-subtle'>{savedFingerprint.topModel}</span>
                      ) : null}
                      <span className='ml-auto font-mono text-[11px] text-subtle'>{savedFingerprint.at}</span>
                      <Button
                        variant='ghost'
                        size='2xs'
                        type='button'
                        onClick={() => {
                          void clearLastFingerprint(provider, target.id).then(ok => {
                            if (ok) toast(t('已清除该模型的指纹标记'))
                            else toast(t('清除指纹标记失败，请稍后重试'), 'err')
                          })
                        }}
                      >
                        {t('清除标记')}
                      </Button>
                    </div>
                    {savedFingerprint.summary ? (
                      <p className='text-[11.5px] leading-[1.55] text-subtle'>{savedFingerprint.summary}</p>
                    ) : null}
                    {stale ? (
                      <p className='text-[11.5px] leading-[1.55] text-warning'>
                        {t('指纹参考库已更新，当前仍保留旧标记，可按需重新探测以刷新。')}
                      </p>
                    ) : null}
                  </div>
                )
              })() : null}
              <div className='grid grid-cols-1 gap-4 sm:grid-cols-2'>
                <div className='flex flex-col gap-1.5'>
                  <div className='flex items-center gap-1.5'>
                    <Label htmlFor='model-test-fp-ref'>{t('对照模型')}</Label>
                    <Tooltip>
                      <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('对照模型说明')} />}>?</TooltipTrigger>
                      <TooltipContent>{t('默认不指定（盲测），仅用于核对最匹配结果是否与标称一致，不影响候选排名。')}</TooltipContent>
                    </Tooltip>
                  </div>
                  <Combobox items={refModelOptions} value={selectedRefOption}
                    inputValue={refModelSearch} onInputValueChange={setRefModelSearch}
                    onOpenChange={() => setRefModelSearch('')}
                    itemToStringLabel={item => item.label} itemToStringValue={item => item.value}
                    isItemEqualToValue={(item, current) => item.value === current.value}
                    filter={(item, query) => matchesFingerprintRefModel(item, query)}
                    onValueChange={item => { if (item) setRefModel(item.value) }}>
                    <ComboboxTrigger id='model-test-fp-ref' className='w-full' title={refModelLabel}>
                      <ComboboxValue>
                        <span className='min-w-0 truncate'>{refModelLabel}</span>
                      </ComboboxValue>
                    </ComboboxTrigger>
                    <ComboboxContent>
                      <ComboboxInput placeholder={t('搜索模型…')} aria-label={t('搜索模型…')} autoComplete='off' />
                      <ComboboxEmpty>{t('没有匹配的选项')}</ComboboxEmpty>
                      <ComboboxList>
                        {(item: FingerprintRefOption) => (
                          <ComboboxItem key={item.value} value={item} title={item.label}>
                            {item.label}
                          </ComboboxItem>
                        )}
                      </ComboboxList>
                    </ComboboxContent>
                  </Combobox>
                </div>

                <div className='flex flex-col gap-1.5'>
                  <div className='flex items-center gap-1.5'>
                    <Label htmlFor='model-test-fp-rounds'>{t('探测轮数')}</Label>
                    <Tooltip>
                      <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('探测轮数说明')} />}>?</TooltipTrigger>
                      <TooltipContent>{t('每轮开独立新会话发 1 条随机整数探针。默认 3 轮可直接计算闭集校准置信度；选 1～2 轮可加快速度，也可在结果页点「补测 1 轮」补齐至 3 轮。')}</TooltipContent>
                    </Tooltip>
                  </div>
                  <Select value={probeRoundsKey} onValueChange={next => setProbeRoundsKey(String(next))}>
                    <SelectTrigger id='model-test-fp-rounds' className='w-full'>
                      <SelectValue className='min-w-0 truncate'>{probeRoundLabel}</SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      {probeRoundOptions.map(opt => (
                        <SelectItem key={opt.value} value={opt.value}>{opt.label}</SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
              </div>

              {/* 本地指纹库状态条 + 可折叠探针示例 */}
              <Collapsible open={probePreviewOpen} onOpenChange={setProbePreviewOpen}>
                <div className='flex flex-wrap items-center gap-2 rounded-md border border-hairline bg-surface-2 px-3 py-2 text-[11.5px] text-subtle'>
                  <span className='min-w-0 truncate'>
                    {bankBusy ? (
                      t('正在准备本地指纹库（lmfpd）…')
                    ) : bankStatus?.ready ? (
                      <>
                        {t('本地指纹库：')}<b className='font-medium text-foreground'>lmfpd</b>
                        {t('（{n} 个基准模型{date}）', {
                          n: bankStatus.model_count,
                          date: formatBuiltDate(bankStatus.built_at) ? ` · ${formatBuiltDate(bankStatus.built_at)}` : '',
                        })}
                      </>
                    ) : (
                      t('本地指纹库尚未下载（首次检测时自动获取，也可立即下载）')
                    )}
                  </span>
                  <div className='ml-auto flex items-center gap-1'>
                    {sampleProbe ? (
                      <CollapsibleTrigger render={<Button variant='ghost' size='2xs' />}>
                        {probePreviewOpen ? t('收起探针示例') : t('查看探针示例')}
                      </CollapsibleTrigger>
                    ) : null}
                    <Button variant='ghost' size='2xs' disabled={bankBusy} onClick={() => { void handleRefreshBank() }}>
                      {bankBusy ? t('同步中…') : bankStatus?.ready ? t('检查更新') : t('下载指纹库')}
                    </Button>
                  </div>
                </div>
                {bankStatus?.error && !bankStatus.ready ? (
                  <p className='mt-1 text-xs text-destructive'>{bankStatus.error}</p>
                ) : null}
                {sampleProbe ? (
                  <CollapsibleContent>
                    <div className='mt-1.5 rounded-md border border-border bg-surface-inset px-3 py-2 text-[11.5px] leading-[1.6] text-subtle'>
                      <div className='mb-1 flex items-center justify-between gap-2 text-[11px]'>
                        <span className='font-medium text-foreground'>{t('随机整数探针示例（每轮从 5 种语言随机抽取）')}</span>
                        <span className='font-mono'>{t('无 System Prompt · 禁用工具')}</span>
                      </div>
                      <p className='font-mono text-[11px] text-foreground/90'>{sampleProbe}</p>
                    </div>
                  </CollapsibleContent>
                ) : null}
              </Collapsible>
            </div>
          ) : (
            <>
              {!isNonChat ? (
                <div className='flex flex-col gap-1.5'>
                  <Label htmlFor='model-test-system'>{t('系统提示词')}</Label>
                  <Textarea id='model-test-system' rows={2} maxLength={MAX_PROMPT_CHARS}
                    placeholder={t('留空则不携带；设置页的提示词模式照常生效')}
                    value={systemPrompt}
                    onChange={event => setSystemPrompt(event.currentTarget.value)} />
                </div>
              ) : null}

              <div className='flex flex-col gap-1.5'>
                <Label htmlFor='model-test-prompt'>
                  {isImage
                    ? (isImageEdit ? t('编辑指令') : t('生图提示词'))
                    : isEmbedding ? t('测试文本') : isRerank ? t('测试查询') : isDecision ? t('测试材料') : t('用户提示词')}
                </Label>
                <Textarea id='model-test-prompt' rows={2} maxLength={MAX_PROMPT_CHARS}
                  placeholder={
                    isImage
                      ? (isImageEdit
                        ? t('留空用默认指令「把画面改成温暖的日落色调」')
                        : t('留空用默认提示词「一只坐在窗台晒太阳的橘猫」'))
                      : isEmbedding
                        ? t('留空用默认文本「你好」')
                        : isRerank
                          ? t('留空用默认查询，系统会自动附带两条对比文档测试重排打分')
                          : isDecision
                            ? t('留空用默认文本，系统会自动附带是非题与分类选择题测试决策评估与协议互转')
                            : t('留空用默认问候「你好」')
                  }
                  value={prompt}
                  onChange={event => setPrompt(event.currentTarget.value)} />
              </div>

              {isImage ? (
                <ModelTestImageControls
                  editing={isImageEdit}
                  size={imageSize}
                  onSizeChange={setImageSize}
                  images={refImages}
                  onImagesChange={setRefImages}
                />
              ) : null}
            </>
          )}

          <div className='grid grid-cols-2 gap-4'>
            <div className='flex flex-col gap-1.5'>
              <div className='flex items-center gap-1.5'>
                <Label htmlFor='model-test-protocol'>{isNonChat ? t('测试协议') : t('对话协议')}</Label>
                <Tooltip>
                  <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('测试协议的说明')} />}>?</TooltipTrigger>
                  <TooltipContent>
                    {isImage
                      ? t('走标准图片接口（/v1/images/generations 或 /v1/images/edits）真实发起生图请求，并预览生成结果。')
                      : isEmbedding
                        ? t('使用 POST /v1/embeddings 接口测试嵌入模型的向量生成与连通性。')
                        : isRerank
                          ? t('使用 POST /v1/rerank 接口测试重排模型的相关度排序与连通性。')
                          : isDecision
                            ? t('可任选 OpenAI Decisions（/v1/decisions）或 System One（/v1/systemone）测试决策评估；与上游协议不同时将自动执行双向协议互转。')
                            : t('按所选网关对话协议组装请求并校验响应转换（Chat Completions / Responses / Anthropic Messages / Gemini）。')}
                  </TooltipContent>
                </Tooltip>
              </div>
              <Select value={protocol} disabled={protocols.length <= 1} onValueChange={next => handleProtocolChange(String(next))}>
                <SelectTrigger id='model-test-protocol' className='w-full'>
                  <SelectValue className='min-w-0 truncate'>{protocolLabel}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {protocols.map(item => (
                    <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className='flex flex-col gap-1.5'>
              <div className='flex items-center gap-1.5'>
                <Label htmlFor='model-test-proxy'>{t('测试节点')}</Label>
                <Tooltip>
                  <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('测试节点的说明')} />}>?</TooltipTrigger>
                  <TooltipContent>{t('仅本次测试临时生效，不修改账号保存的代理配置。可选系统代理、直连或「网络代理」页里的节点。')}</TooltipContent>
                </Tooltip>
              </div>
              <Select value={proxy} onValueChange={next => setProxy(String(next))}>
                <SelectTrigger id='model-test-proxy' className='w-full'>
                  <SelectValue className='min-w-0 truncate'>{proxyLabel}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {proxyItems.map(item => (
                    <SelectItem key={item.value} value={item.value} disabled={item.disabled}>{item.label}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>

          {!isNonChat ? (
            <div className='grid grid-cols-1 gap-4 sm:grid-cols-3'>
              <div className='flex flex-col gap-1.5'>
                <Label htmlFor='model-test-reasoning'>{t('思考等级')}</Label>
                <Select value={reasoning} onValueChange={next => { reasoningTouchedRef.current = true; setReasoning(String(next)) }}>
                  <SelectTrigger id='model-test-reasoning' className='w-full'>
                    <SelectValue className='min-w-0 truncate'>
                      {reasoning ? t('{level}（本次指定）', { level: reasoning }) : followLabel}
                    </SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value=''>{followLabel}</SelectItem>
                    {levelOptions.map(level => (
                      <SelectItem key={level} value={level}>{t('{level}（本次指定）', { level })}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <div className='flex flex-col gap-1.5'>
                <div className='flex items-center gap-1.5'>
                  <Label htmlFor='model-test-timeout'>{t('超时时间（秒）')}</Label>
                  <Tooltip>
                    <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('超时时间的说明')} />}>?</TooltipTrigger>
                    <TooltipContent>
                      {mode === 'fingerprint'
                        ? t('单轮探针的超时上限（默认 360 秒，可设 10～600 秒），多轮检测按每轮单独计时。')
                        : t('单次测试的超时上限（默认 180 秒，可设 10～600 秒）。')}
                    </TooltipContent>
                  </Tooltip>
                </div>
                <Input
                  id='model-test-timeout'
                  type='number'
                  min={MIN_TIMEOUT_SECS}
                  max={MAX_TIMEOUT_SECS}
                  step={1}
                  placeholder={String(defaultTestTimeoutSecs(mode))}
                  value={timeoutInput}
                  onChange={event => {
                    const next = event.currentTarget.value
                    timeoutTouchedRef.current = next.trim().length > 0
                    setTimeoutInput(next)
                  }}
                />
              </div>
              <div className='flex flex-col gap-1.5'>
                <div className='flex items-center gap-1.5'>
                  <Label htmlFor='model-test-stream'>{t('流式请求')}</Label>
                  <Tooltip>
                    <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('流式请求的说明')} />}>?</TooltipTrigger>
                    <TooltipContent>{t('默认开，与真实请求一致：可同时验证 SSE 链路与首字延迟。')}</TooltipContent>
                  </Tooltip>
                </div>
                <div className='flex h-9 items-center'>
                  <Switch id='model-test-stream' checked={stream}
                    onCheckedChange={value => setStream(Boolean(value))} />
                </div>
              </div>
            </div>
          ) : (
            <div className='grid grid-cols-2 gap-4'>
              <div className='flex flex-col gap-1.5'>
                <div className='flex items-center gap-1.5'>
                  <Label htmlFor='model-test-timeout'>{t('超时时间（秒）')}</Label>
                  <Tooltip>
                    <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('超时时间的说明')} />}>?</TooltipTrigger>
                    <TooltipContent>{t('单次测试的超时上限（默认 180 秒，可设 10～600 秒）。')}</TooltipContent>
                  </Tooltip>
                </div>
                <Input
                  id='model-test-timeout'
                  type='number'
                  min={MIN_TIMEOUT_SECS}
                  max={MAX_TIMEOUT_SECS}
                  step={1}
                  placeholder={String(DEFAULT_TIMEOUT_SECS)}
                  value={timeoutInput}
                  onChange={event => setTimeoutInput(event.currentTarget.value)}
                />
              </div>
            </div>
          )}

          <div className='flex flex-col gap-1.5'>
            <div className='flex items-center gap-2'>
              <Label htmlFor='model-test-accounts'>{t('测试账号')}</Label>
              <Tooltip>
                <TooltipTrigger render={<span className='tip-q' tabIndex={0} aria-label={t('测试账号的说明')} />}>?</TooltipTrigger>
                <TooltipContent>{t('勾几个就并行测几次；默认选队列里最靠前的一个。')}</TooltipContent>
              </Tooltip>
              <Button variant='ghost' size='xs' className='ml-auto'
                disabled={!usable.length || picked.length === usable.length}
                onClick={() => setPicked(usable.map(account => account.id))}>
                {t('全选（{n}）', { n: usable.length })}
              </Button>
            </div>
            <MultiSelect id='model-test-accounts' value={picked} onValueChange={setPicked}
              options={accountOptions} placeholder={t('选一个账号（至少一个）')}
              searchPlaceholder={t('搜索账号…')}
              emptyHint={t('这家没有可用账号（要在账号页启用一个、且凭证完整）')} />
          </div>

          <NoteBlock plain>
            {mode === 'fingerprint' && !isNonChat
              ? t('真实链路 · 每账号发 {n} 轮独立探针，本地算分不外传 · 日志带「测试」标记，不计报表', { n: probeRoundsKey })
              : isImage
                ? t('真实链路 · 生图通常耗时 10～90 秒，消耗该账号额度 · 日志带「测试」标记，不计报表')
                : t('真实链路 · 消耗少量额度 · 日志带「测试」标记，不计报表')}
          </NoteBlock>
        </DialogBody>
        <DialogFooter className='justify-end'>
          <Button variant='outline' onClick={onClose}>{t('关闭')}</Button>
          <Button variant='default' disabled={!picked.length || !usable.length || !keySelectionReady || !keyState.ready || !keyAllowed || (isImageEdit && !refImages.length)} onClick={run}>
            {mode === 'fingerprint' && !isNonChat ? t('开始指纹检测') : t('开始测试')}
          </Button>
        </DialogFooter>

        {/* ── 结果层：叠在参数层之上的一层 ── */}
        <Dialog open={hasResults} onOpenChange={next => { if (!next) closeResults() }}>
          <DialogContent overlayForceRender className='w-[min(700px,calc(100vw-48px))]'>
            <DialogHeader>
              <DialogTitle>
                {running
                  ? (resultMode === 'fingerprint' ? t('指纹检测中…') : t('测试中…'))
                  : (resultMode === 'fingerprint' ? t('指纹检测结果') : t('测试结果'))}
                {modelTag}
              </DialogTitle>
            </DialogHeader>
            <DialogBody>{results()}</DialogBody>
            <DialogFooter className='justify-end'>
              {running ? (
                <>
                  <span className='mr-auto text-xs text-subtle'>{t('关闭即中止')}</span>
                  <Button variant='outline' onClick={() => abort()}>{t('中止测试')}</Button>
                  <Button variant='default' disabled>{resultMode === 'fingerprint' ? t('检测中…') : t('测试中…')}</Button>
                </>
              ) : (
                <>
                  <Button variant='outline' onClick={closeResults}>{t('关闭')}</Button>
                  <Button variant='default' onClick={run}>{t('再测一次')}</Button>
                </>
              )}
            </DialogFooter>
          </DialogContent>
        </Dialog>
      </DialogContent>
    </Dialog>
  )
}
