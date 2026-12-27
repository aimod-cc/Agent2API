/**
 * Agent2API · 「测试模型」参数配置弹窗 —— React 岛（支持「连通性测试」与「指纹检测」双模式）。
 *
 * 点击「开始测试 / 开始指纹检测」后，测试任务交由 `model-test-runner.ts` 与全局任务中心
 * `model-test-tasks-store.ts` 托管执行，参数弹窗自动关闭并无缝切入 `ModelTestResultDialog`，
 * 支持在运行期间最小化至顶栏后台静默运行、跨页随时还原，以及多模型并行测试（同模型防重复）。
 */

import * as React from 'react'
import {
  Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList, ComboboxTrigger, ComboboxValue,
  Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Input, Label, MultiSelect, SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Switch, Textarea, Tooltip, TooltipContent, TooltipTrigger,
} from '@ui'
import { isRateLimited, positionMap } from './accounts-domain'
import { POOL_VALUE_PREFIX, poolItemLabel, type PoolItem } from './accounts-shared'
import * as customSource from './models-custom-source'
import { levels as reasoningLevels } from './models-reasoning'
import {
  bindingsOf, errorMessage, getSnapshot, levelOf, modelRowOf, providerLabelOf, toast,
} from './models-panel-state'
import { t } from '../i18n'
import { ModelApiKeyField } from '../../../ui-shared/model-api-key-field'
import { modelApiKeyAllowsTest } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'
import { gatewayBase } from './assistant-state'
import {
  DEFAULT_IMAGE_EDIT_PROMPT,
  DEFAULT_IMAGE_GENERATE_PROMPT,
  ModelTestImageControls,
} from './model-test-image-controls'
import {
  clearLastFingerprint,
  fingerprintVerdictMeta,
  isFingerprintStale,
  setFingerprintBankBuiltAt,
  useLastFingerprint,
  type FingerprintBankStatus,
} from './model-fingerprint-store'
import {
  DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  DEFAULT_FINGERPRINT_TIMEOUT_SECS,
  DEFAULT_PROMPT,
  DEFAULT_TIMEOUT_SECS,
  DEFAULT_TTS_PROMPT,
  FALLBACK_PROTOCOLS,
  MAX_PROMPT_CHARS,
  MAX_TIMEOUT_SECS,
  MIN_TIMEOUT_SECS,
  PROXY_DIRECT,
  PROXY_SYSTEM,
  REF_UNSET,
  accountLabel,
  allAccounts,
  defaultTestReasoning,
  defaultTestTimeoutSecs,
  formatBuiltDate,
  highestReasoningLevel,
  imageCapabilitiesOf,
  matchesFingerprintRefModel,
  modelTestBridge,
  sourceLabelOf,
  testBlockReason,
  usableAccounts,
  type FingerprintRefOption,
  type ModelTestMode,
  type ModelTestTarget,
} from './model-test-shared'
import { focusModelTestTask } from './model-test-tasks-store'
import { startSingleModelTest } from './model-test-runner'

export {
  DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  DEFAULT_FINGERPRINT_TIMEOUT_SECS,
  DEFAULT_PROMPT,
  DEFAULT_TIMEOUT_SECS,
  MAX_TIMEOUT_SECS,
  MIN_TIMEOUT_SECS,
  defaultTestReasoning,
  defaultTestTimeoutSecs,
  highestReasoningLevel,
  imageCapabilitiesOf,
  matchesFingerprintRefModel,
  testBlockReason,
  type FingerprintRefOption,
  type ModelTestMode,
  type ModelTestTarget,
}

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
  const isTranscription = Boolean(model && (
    model.kind === 'transcription'
    || model.effectiveProtocol === 'transcription'
  ))
  const isNonChat = isImage || isEmbedding || isRerank || isDecision || isTts || isTranscription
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
            : isTranscription
              ? 'transcription'
              : 'chat_completions'
  const defaultPromptFor = (proto: string): string => (
    proto === 'images_generations'
      ? DEFAULT_IMAGE_GENERATE_PROMPT
      : proto === 'images_edits'
        ? DEFAULT_IMAGE_EDIT_PROMPT
        : proto === 'tts'
          ? DEFAULT_TTS_PROMPT
          : proto === 'transcription'
            ? ''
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
    const load = modelTestBridge().workbuddyDesktop?.getModelApiKeys
    if (!load) throw new Error(t('当前环境不支持读取 API Key'))
    return load()
  })
  const { value: apiKeyId, ready: keySelectionReady, select: setApiKeyId } = useRememberedModelApiKey('model-test', gatewayBase)
  const selectedKey = keyState.keys.find(key => key.id === apiKeyId)
  const keyAllowed = Boolean(selectedKey && modelApiKeyAllowsTest(selectedKey, target.id, provider))

  const [picked, setPicked] = React.useState<string[]>(() => {
    const first = usable.find(account => !isRateLimited(account, target.id)) || usable[0]
    return first ? [first.id] : []
  })

  React.useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const getPool = modelTestBridge().workbuddyDesktop?.getProxyPool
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

  React.useEffect(() => {
    if (mode !== 'fingerprint' || isNonChat) return
    let alive = true
    void (async () => {
      const api = modelTestBridge().workbuddyDesktop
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
    const api = modelTestBridge().workbuddyDesktop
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

  function parseTimeoutSecs(): number | null {
    const trimmed = timeoutInput.trim()
    if (!trimmed) return defaultTestTimeoutSecs(mode)
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value < MIN_TIMEOUT_SECS || value > MAX_TIMEOUT_SECS) {
      return null
    }
    return value
  }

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

    const effectiveMode: ModelTestMode = isNonChat ? 'connectivity' : mode
    const effectiveProtocol = isImage
      ? (protocol === 'images_edits' && imageCaps.supportsEdit ? 'images_edits' : (imageCaps.supportsGen ? 'images_generations' : 'images_edits'))
      : isEmbedding
        ? 'embeddings'
        : isRerank
          ? 'rerank'
          : isDecision
            ? (protocol === 'systemone' ? 'systemone' : 'decisions')
            : isTts
              ? 'tts'
              : isTranscription
                ? 'transcription'
                : protocol

    const totalRounds = Math.min(3, Math.max(1, Number(probeRoundsKey) || Number(DEFAULT_FINGERPRINT_PROBE_ROUNDS)))
    const res = startSingleModelTest({
      provider,
      modelId: target.id,
      providerLabel: providerLabelOf(provider),
      mode: effectiveMode,
      isImage,
      isImageEdit,
      isNonChat,
      protocol: effectiveProtocol,
      proxy,
      prompt,
      systemPrompt,
      reasoning,
      stream,
      imageSize,
      refImages,
      timeoutSecs,
      probeRounds: totalRounds,
      referenceModel: refModel === REF_UNSET ? null : refModel,
      apiKey: selectedKey.key,
      accounts: chosen.map(account => ({
        accountId: account.id,
        label: accountLabel(account),
        position: positions.get(account.id)?.position || 0,
      })),
    })

    if (!res.ok) {
      if (res.existingTaskId) {
        focusModelTestTask(res.existingTaskId)
        toast(res.reason)
        onClose()
      } else {
        toast(res.reason, 'err')
      }
      return
    }

    onClose()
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

  const baseProtocols = modelTestBridge().wbProviders?.PROTOCOL_OPTIONS || FALLBACK_PROTOCOLS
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
            : isTranscription
              ? [{ value: 'transcription', label: t('语音转写 (/audio/transcriptions)') }]
              : baseProtocols.filter(item =>
                item.value !== 'images'
                && item.value !== 'images_edits'
                && item.value !== 'embeddings'
                && item.value !== 'rerank'
                && item.value !== 'decisions'
                && item.value !== 'systemone'
                && item.value !== 'tts'
                && item.value !== 'gemini_tts'
                && item.value !== 'transcription',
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

  return (
    <Dialog open onOpenChange={next => { if (!next) onClose() }}>
      <DialogContent className='w-[min(620px,calc(100vw-48px))]'>
        <DialogHeader>
          <DialogTitle>{t('测试模型')}{modelTag}</DialogTitle>
        </DialogHeader>
        <DialogBody>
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

          <div className='flex items-center gap-2 rounded-md border border-border bg-surface-inset px-3 py-2.5'>
            <span className='min-w-0 flex-1 truncate font-mono text-[12.5px] font-semibold text-primary-fg'
              title={model.id}>{model.id}</span>
            <Badge shape='tag' variant='brand'>{providerLabelOf(provider)}</Badge>
            <Badge shape='tag' variant='outline'>
              {customSource.isCustom(provider) ? t('自定义家') : sourceLabelOf(model.source)}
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
                    : isEmbedding
                      ? t('测试文本')
                      : isRerank
                        ? t('测试查询')
                        : isDecision
                          ? t('测试材料')
                          : isTranscription
                            ? t('可选转写提示词')
                            : t('用户提示词')}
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
                            : isTranscription
                              ? t('留空即可，系统会自动上传内置短测试音频验证转写接口连通性')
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
                            : isTranscription
                              ? t('使用 POST /v1/audio/transcriptions 上传内置短测试音频，验证语音转写模型与上游接口的连通性。')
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
      </DialogContent>
    </Dialog>
  )
}
