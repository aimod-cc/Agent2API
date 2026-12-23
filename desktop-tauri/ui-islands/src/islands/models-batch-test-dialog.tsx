import * as React from 'react'
import {
  Badge,
  BadgeDot,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
  Progress,
  ProgressIndicator,
  ProgressTrack,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
} from '@ui'
import { t } from '../i18n'
import { ModelApiKeyField } from '../../../ui-shared/model-api-key-field'
import { modelApiKeyAllowsTest } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'
import type { ManageModel } from './models-custom-source'
import { gatewayBase } from './assistant-state'
import { accept, bindingsOf, errorMessage, rowKeyOf, toast, writeBinding } from './models-panel-state'
import {
  DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  DEFAULT_PROMPT,
  MAX_TIMEOUT_SECS,
  MIN_TIMEOUT_SECS,
  defaultTestTimeoutSecs,
  testBlockReason,
} from './model-test-dialog'
import { type TestModelResponse } from './model-test-result'
import {
  beginConnectivityTest,
  cancelConnectivityRun,
  finishConnectivityTest,
} from './model-test-store'
import {
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  type FingerprintAnalysis,
  type FingerprintBankStatus,
  type FingerprintChallenge,
  type FingerprintRefreshResponse,
  type FingerprintStatusResponse,
} from './model-fingerprint-store'
import {
  batchConnectivityBlockReason,
  batchTestReasoningFor,
  computeConnStats,
  computeFpStats,
  failedDisableTargets,
  isNonChatModel,
  resetAbortedConnMap,
  resetAbortedFpMap,
  resolvedModelProtocol,
  type BatchTestMode,
  type ConnItemState,
  type FpItemState,
} from './models/models-batch-test-helpers'
import { ConnectivityBatchRow, FingerprintBatchRow } from './models/models-batch-test-row'

export { isNonChatModel, type BatchTestMode } from './models/models-batch-test-helpers'

type TestModelRequest = {
  provider: string
  model: string
  prompt?: string
  system_prompt?: string
  reasoning?: string
  stream?: boolean
  protocol?: string
  timeout_secs?: number
  test_id?: string
}

type WindowBridge = {
  workbuddyDesktop?: {
    testModel(payload: TestModelRequest, apiKey: string): Promise<TestModelResponse | null | undefined>
    getModelApiKeys?(): Promise<unknown>
    terminateStatsRequest?(id: string): Promise<unknown>
    getFingerprintStatus?(): Promise<FingerprintStatusResponse | null | undefined>
    refreshFingerprintBank?(): Promise<FingerprintRefreshResponse | null | undefined>
    generateFingerprintChallenges?(payload: { count: number; used_lengths?: number[] }): Promise<{ challenges?: FingerprintChallenge[] } | null | undefined>
    analyzeFingerprint?(payload: { outputs: Array<{ text: string; expected_count: number }>; reference_model?: string | null }): Promise<{ analysis?: FingerprintAnalysis; status?: FingerprintBankStatus } | null | undefined>
  }
}

function bridge(): WindowBridge {
  return window as unknown as WindowBridge
}

function newTestId(): string {
  const uuid = globalThis.crypto?.randomUUID?.()
  if (uuid) return uuid
  const hex = (count: number): string =>
    Array.from({ length: count }, () => Math.floor(Math.random() * 16).toString(16)).join('')
  return `${hex(8)}-${hex(4)}-4${hex(3)}-a${hex(3)}-${hex(12)}`
}

export function ModelsBatchTestDialog({
  mode,
  models,
  onClose,
}: {
  mode: BatchTestMode
  models: ManageModel[]
  onClose: () => void
}) {
  const keyState = useModelApiKeys(async () => {
    const load = bridge().workbuddyDesktop?.getModelApiKeys
    if (!load) throw new Error(t('当前环境不支持读取 API Key'))
    return load()
  })
  const apiKeys = keyState.keys
  const keysLoading = keyState.loading
  const { value: apiKeyId, ready: keySelectionReady, select: setApiKeyId } = useRememberedModelApiKey('model-test', gatewayBase)
  const selectedKey = React.useMemo(
    () => apiKeys.find(item => item.id === apiKeyId) || null,
    [apiKeys, apiKeyId],
  )

  const defaultTimeoutSecs = defaultTestTimeoutSecs(mode)
  const [concurrency, setConcurrency] = React.useState(mode === 'connectivity' ? '3' : '2')
  const [timeoutInput, setTimeoutInput] = React.useState(String(defaultTimeoutSecs))
  const [stream, setStream] = React.useState(true)
  const [fpRounds, setFpRounds] = React.useState(DEFAULT_FINGERPRINT_PROBE_ROUNDS)
  const [skipNonChat, setSkipNonChat] = React.useState(true)

  const [running, setRunning] = React.useState(false)
  const [disabling, setDisabling] = React.useState(false)
  const [connMap, setConnMap] = React.useState<Record<string, ConnItemState>>({})
  const [fpMap, setFpMap] = React.useState<Record<string, FpItemState>>({})
  const [expandedKey, setExpandedKey] = React.useState<string | null>(null)
  const [bankStatus, setBankStatus] = React.useState<FingerprintBankStatus | null>(null)
  const [bankBusy, setBankBusy] = React.useState(false)

  const abortRef = React.useRef(false)
  const runSeqRef = React.useRef(0)
  const activeRunTokenRef = React.useRef('')
  const activeTestIdsRef = React.useRef<Set<string>>(new Set())

  React.useEffect(() => {
    if (mode !== 'fingerprint') return
    let alive = true
    void (async () => {
      const api = bridge().workbuddyDesktop
      if (!api?.getFingerprintStatus) return
      try {
        const res = await api.getFingerprintStatus()
        if (!alive || !res?.status) return
        setBankStatus(res.status)
        setFingerprintBankBuiltAt(res.status.built_at)
        if (!res.status.ready && api.refreshFingerprintBank) {
          setBankBusy(true)
          try {
            const refreshed = await api.refreshFingerprintBank()
            if (alive && refreshed?.status) {
              setBankStatus(refreshed.status)
              setFingerprintBankBuiltAt(refreshed.status.built_at)
            }
          } finally {
            if (alive) setBankBusy(false)
          }
        }
      } catch {
        // 留给用户点击测试时提示
      }
    })()
    return () => { alive = false }
  }, [mode])

  const abortAll = React.useCallback((quiet = false) => {
    abortRef.current = true
    runSeqRef.current += 1
    if (activeRunTokenRef.current) {
      cancelConnectivityRun(activeRunTokenRef.current)
      activeRunTokenRef.current = ''
    }
    const ids = [...activeTestIdsRef.current]
    activeTestIdsRef.current.clear()
    for (const id of ids) {
      void bridge().workbuddyDesktop?.terminateStatsRequest?.(id)?.catch(() => {})
    }
    setConnMap(resetAbortedConnMap)
    setFpMap(resetAbortedFpMap)
    setRunning(false)
    if (!quiet && ids.length) toast(t('已中止在途测试（{n} 个请求）', { n: ids.length }))
  }, [])

  React.useEffect(() => () => { abortAll(true) }, [abortAll])

  function parseTimeoutSecs(): number | null {
    const trimmed = timeoutInput.trim()
    if (!trimmed) return defaultTimeoutSecs
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value < MIN_TIMEOUT_SECS || value > MAX_TIMEOUT_SECS) {
      return null
    }
    return value
  }

  async function runConnectivity(targets: ManageModel[]): Promise<void> {
    if (!targets.length || running) return
    if (!selectedKey) {
      toast(t('请先选择一把可用的 API Key'), 'err')
      return
    }
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      toast(t('超时时间需填写 {min}～{max} 之间的整数（秒）', { min: MIN_TIMEOUT_SECS, max: MAX_TIMEOUT_SECS }), 'err')
      return
    }

    const conc = Math.max(1, Math.min(5, Number(concurrency) || 3))
    const runId = runSeqRef.current + 1
    runSeqRef.current = runId
    const runToken = `batch-conn-${runId}-${newTestId()}`
    activeRunTokenRef.current = runToken
    abortRef.current = false
    setRunning(true)

    const runnable: ManageModel[] = []
    let preSkipped = 0
    const initialStates: Record<string, ConnItemState> = {}
    for (const model of targets) {
      const key = rowKeyOf(model)
      const blockReason = batchConnectivityBlockReason(model, selectedKey)
      if (blockReason) {
        initialStates[key] = { status: 'skipped', detail: blockReason }
        preSkipped += 1
      } else {
        initialStates[key] = { status: 'queued' }
        runnable.push(model)
      }
    }
    setConnMap(prev => ({ ...prev, ...initialStates }))

    if (!runnable.length) {
      activeRunTokenRef.current = ''
      setRunning(false)
      toast(t('所选模型均已跳过（{n} 个不可测，请查看每行说明）', { n: preSkipped }), 'err')
      return
    }

    const queue = [...runnable]
    let okCount = 0
    let failCount = 0
    const isStale = () => abortRef.current || runSeqRef.current !== runId

    const worker = async () => {
      while (queue.length && !isStale()) {
        const model = queue.shift()
        if (!model) break
        const key = rowKeyOf(model)
        const provider = model.provider || ''
        const testId = newTestId()
        activeTestIdsRef.current.add(testId)
        setConnMap(prev => ({ ...prev, [key]: { status: 'running' } }))
        beginConnectivityTest(provider, model.id, runToken, t('正在执行连通性测试…'))

        try {
          const nonChat = isNonChatModel(model)
          const res = await bridge().workbuddyDesktop?.testModel({
            provider,
            model: model.id,
            prompt: nonChat ? undefined : DEFAULT_PROMPT,
            reasoning: nonChat ? '' : batchTestReasoningFor(model),
            stream: nonChat ? false : stream,
            protocol: resolvedModelProtocol(model),
            timeout_secs: timeoutSecs,
            test_id: testId,
          }, selectedKey.key)

          if (isStale()) break

          const status = Number(res?.status) || 0
          const ok = Boolean(res && !res.error && status >= 200 && status < 300)
          if (ok) {
            okCount += 1
            const ttftMs = typeof res?.ttfb_ms === 'number' ? Math.round(res.ttfb_ms) : null
            const totalMs = typeof res?.duration_ms === 'number' ? Math.round(res.duration_ms) : null
            const detail = `HTTP ${status}${ttftMs ? ` · TTFT ${ttftMs}ms` : ''}${totalMs ? ` · ${totalMs}ms` : ''}`
            setConnMap(prev => ({ ...prev, [key]: { status: 'ok', ttftMs, totalMs, httpStatus: status, detail } }))
            finishConnectivityTest(provider, model.id, runToken, { status: 'ok', ttftMs, totalMs, httpStatus: status, summary: detail })
          } else {
            failCount += 1
            const detail = String(res?.error || (status ? `HTTP ${status}` : t('本机网关未返回有效响应')))
            setConnMap(prev => ({ ...prev, [key]: { status: 'fail', httpStatus: status || null, detail } }))
            finishConnectivityTest(provider, model.id, runToken, { status: 'fail', httpStatus: status || null, summary: detail })
          }
        } catch (error) {
          if (isStale()) break
          failCount += 1
          const detail = errorMessage(error)
          setConnMap(prev => ({ ...prev, [key]: { status: 'fail', detail } }))
          finishConnectivityTest(provider, model.id, runToken, { status: 'fail', summary: detail })
        } finally {
          activeTestIdsRef.current.delete(testId)
        }
      }
    }

    await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
    if (runSeqRef.current !== runId) return
    activeRunTokenRef.current = ''
    setRunning(false)
    if (!abortRef.current) {
      toast(t('批量测试完成：通过 {ok} 个，失败 {fail} 个', { ok: okCount, fail: failCount }), failCount ? 'err' : undefined)
    }
  }

  async function runFingerprint(targets: ManageModel[]): Promise<void> {
    if (!targets.length || running) return
    if (!selectedKey) {
      toast(t('请先选择一把可用的 API Key'), 'err')
      return
    }
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      toast(t('超时时间需填写 {min}～{max} 之间的整数（秒）', { min: MIN_TIMEOUT_SECS, max: MAX_TIMEOUT_SECS }), 'err')
      return
    }
    const api = bridge().workbuddyDesktop
    if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint || !api?.testModel) {
      toast(t('当前环境不支持模型指纹检测接口'), 'err')
      return
    }

    const rounds = Math.max(1, Math.min(3, Number(fpRounds) || 3))
    const conc = Math.max(1, Math.min(3, Number(concurrency) || 2))
    const runId = runSeqRef.current + 1
    runSeqRef.current = runId
    abortRef.current = false
    setRunning(true)

    const runnable: ManageModel[] = []
    let preSkipped = 0
    const initialStates: Record<string, FpItemState> = {}
    for (const model of targets) {
      const key = rowKeyOf(model)
      const provider = model.provider || ''
      if (skipNonChat && isNonChatModel(model)) {
        initialStates[key] = { status: 'skipped', skipReason: t('非对话模型不支持指纹检测，已自动跳过') }
        preSkipped += 1
      } else {
        const blockReason = testBlockReason(provider, model)
        if (blockReason) {
          initialStates[key] = { status: 'skipped', skipReason: blockReason }
          preSkipped += 1
        } else if (!modelApiKeyAllowsTest(selectedKey, model.id, provider)) {
          initialStates[key] = { status: 'fail', verdict: 'error', summary: t('当前所选 API Key 无权访问该模型') }
          preSkipped += 1
        } else {
          initialStates[key] = { status: 'queued', round: 0, totalRounds: rounds }
          runnable.push(model)
        }
      }
    }
    setFpMap(prev => ({ ...prev, ...initialStates }))

    if (!runnable.length) {
      setRunning(false)
      toast(t('所选模型均已跳过（{n} 个不可测，请查看每行说明）', { n: preSkipped }), 'err')
      return
    }

    const queue = [...runnable]
    const isStale = () => abortRef.current || runSeqRef.current !== runId

    const worker = async () => {
      while (queue.length && !isStale()) {
        const model = queue.shift()
        if (!model) break
        const key = rowKeyOf(model)
        const provider = model.provider || ''
        const protocol = isNonChatModel(model) ? 'chat_completions' : resolvedModelProtocol(model)

        try {
          const chRes = await api.generateFingerprintChallenges!({ count: rounds })
          if (isStale()) break
          const challenges = chRes?.challenges || []
          if (!challenges.length) throw new Error(t('未能生成指纹探针题目'))

          const outputs: Array<{ text: string; expected_count: number }> = []
          let succeededCount = 0
          let firstErr = ''
          let shortCircuit = false

          for (let i = 0; i < challenges.length; i += 1) {
            if (isStale()) break
            const challenge = challenges[i]
            setFpMap(prev => ({ ...prev, [key]: { status: 'running', round: i + 1, totalRounds: challenges.length } }))
            const testId = newTestId()
            activeTestIdsRef.current.add(testId)
            try {
              const res = await api.testModel({
                provider,
                model: model.id,
                prompt: challenge.prompt,
                stream,
                protocol,
                timeout_secs: timeoutSecs,
                test_id: testId,
              }, selectedKey.key)
              const status = Number(res?.status) || 0
              const ok = Boolean(res && !res.error && status >= 200 && status < 300)
              const text = ok ? String(res?.reply || '') : ''
              if (ok && text.trim().length > 0) {
                succeededCount += 1
              } else if (!firstErr) {
                firstErr = String(res?.error || t('上游返回 HTTP {status}', { status: status || 0 }))
              }
              outputs.push({ text, expected_count: challenge.expected_count })
              if (!ok && i === 0 && (status === 429 || status === 401 || status === 403 || status === 404)) {
                shortCircuit = true
                break
              }
            } catch (error) {
              if (!firstErr) firstErr = errorMessage(error)
              outputs.push({ text: '', expected_count: challenge.expected_count })
            } finally {
              activeTestIdsRef.current.delete(testId)
            }
          }

          if (isStale()) break
          if (shortCircuit || succeededCount === 0) {
            throw new Error(firstErr || t('所有探针轮次均未返回有效正文'))
          }

          // 与单模型测试默认口径一致：不指定对照模型，走本地指纹库盲测识别
          const analyzeRes = await api.analyzeFingerprint!({
            outputs,
            reference_model: null,
          })
          if (isStale()) break
          if (analyzeRes?.status) {
            setBankStatus(analyzeRes.status)
            setFingerprintBankBuiltAt(analyzeRes.status.built_at)
          }
          const analysis = analyzeRes?.analysis
          if (!analysis) throw new Error(t('本地指纹分析返回为空'))

          const candidates = (analysis.results || []).slice(0, 3).map(c => ({
            model: c.display_name || c.model,
            share: Math.round((c.relative_share || 0) * 100),
          }))
          const topModel = analysis.prediction_name || analysis.prediction || ''

          setFpMap(prev => ({
            ...prev,
            [key]: {
              status: 'done',
              round: outputs.length,
              totalRounds: challenges.length,
              verdict: analysis.verdict,
              topModel,
              probability: analysis.probability,
              summary: analysis.summary,
              candidates,
            },
          }))

          setLastFingerprint(provider, model.id, {
            verdict: analysis.verdict,
            topModel,
            probability: analysis.probability,
            summary: analysis.summary,
            referenceModel: analysis.reference_model ?? null,
            bankBuiltAt: analysis.bank_built_at || bankStatus?.built_at || '',
          })
        } catch (error) {
          if (isStale()) break
          const msg = errorMessage(error)
          setFpMap(prev => ({
            ...prev,
            [key]: { status: 'fail', verdict: 'error', summary: msg },
          }))
        }
      }
    }

    await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
    if (runSeqRef.current !== runId) return
    setRunning(false)
    if (!abortRef.current) toast(t('批量指纹检测完成，结果已回写至模型列表'))
  }

  const connStats = React.useMemo(() => computeConnStats(models, connMap), [models, connMap])
  const fpStats = React.useMemo(() => computeFpStats(models, fpMap), [models, fpMap])

  const isConn = mode === 'connectivity'
  const progressPct = isConn ? connStats.pct : fpStats.pct
  const finishedCount = isConn ? connStats.finished : fpStats.finished
  const failCount = isConn ? connStats.fail : fpStats.fail
  const disableableFailed = React.useMemo(
    () => failedDisableTargets(models, mode, connMap, fpMap),
    [models, mode, connMap, fpMap],
  )

  async function disableFailedModels(): Promise<void> {
    if (running || disabling || !disableableFailed.length) return
    setDisabling(true)
    let ok = 0
    let failed = 0
    let firstError = ''
    for (const model of disableableFailed) {
      const provider = model.provider || ''
      try {
        for (const binding of bindingsOf(model)) {
          accept(await writeBinding(provider, binding.alias, model.id, { enabled: false }))
        }
        ok += 1
      } catch (error) {
        failed += 1
        if (!firstError) firstError = errorMessage(error)
      }
    }
    setDisabling(false)
    if (failed === 0) {
      toast(t('✅ 已禁用 {n} 个失败模型', { n: ok }))
    } else {
      toast(t('禁用失败模型完成：成功 {ok} 个，失败 {failed} 个（{error}）', {
        ok, failed, error: firstError,
      }), 'err')
    }
  }

  const fpRoundOptions = [
    { value: '1', label: t('1 轮探针（快速）') },
    { value: '2', label: t('2 轮探针（均衡）') },
    { value: '3', label: t('3 轮探针（推荐）') },
  ]
  const fpRoundLabel = fpRoundOptions.find(item => item.value === fpRounds)?.label || t('{n} 轮探针', { n: fpRounds })

  const concurrencyOptions = [
    { value: '1', label: t('1 并发（串行）') },
    { value: '2', label: t('2 并发') },
    { value: '3', label: t('3 并发') },
    ...(isConn ? [{ value: '5', label: t('5 并发') }] : []),
  ]
  const concurrencyLabel = concurrencyOptions.find(item => item.value === concurrency)?.label || t('{n} 并发', { n: concurrency })

  function handleClose(): void {
    if (disabling) return
    abortAll(true)
    onClose()
  }

  return (
    <Dialog open onOpenChange={open => { if (!open) handleClose() }}>
      <DialogContent className='w-[min(700px,calc(100vw-48px))]'>
        <DialogHeader className='shrink-0'>
          <DialogTitle>{isConn ? t('批量模型测试（连通性）') : t('批量模型指纹检测')}</DialogTitle>
          <DialogDescription>
            {isConn
              ? t('对已选 {n} 个模型按并发队列发起真实转发链路探测，结果会实时回写到模型列表中。', { n: models.length })
              : t('对已选 {n} 个模型发起跨语言随机探针并在本地比对参考指纹库，识别模型漂移与实际底层模型。', { n: models.length })}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='min-h-0 flex-1 gap-3 overflow-hidden'>
          {!isConn ? (
            <div className='flex shrink-0 items-center justify-between rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs'>
              <span className='flex items-center gap-2'>
                <Badge variant={bankStatus?.ready ? 'success' : 'outline'} shape='tag'>
                  <BadgeDot />
                  {bankBusy ? t('正在拉取指纹库…') : bankStatus?.ready ? t('指纹库就绪') : t('指纹库未就绪')}
                </Badge>
                {bankStatus?.ready ? (
                  <span className='text-subtle'>
                    {t('已加载 {n} 个参考模型指纹', { n: bankStatus.model_count })}
                  </span>
                ) : null}
              </span>
              <span className='font-mono text-[11px] text-subtle'>lmfpd</span>
            </div>
          ) : null}

          <div className='shrink-0'>
            <ModelApiKeyField
              {...keyState}
              value={apiKeyId}
              onChange={setApiKeyId}
              id='models-batch-test-api-key'
              disabled={!keySelectionReady}
              rememberSelection
              onRefresh={() => { void keyState.refresh().catch(() => {}) }}
              t={t}
            />
          </div>

          <div className='grid shrink-0 grid-cols-1 gap-2.5 rounded-lg border border-border bg-surface-2 p-3 sm:grid-cols-3'>
            {!isConn ? (
              <Field>
                <FieldLabel>{t('探测轮数')}</FieldLabel>
                <Select value={fpRounds} disabled={running} onValueChange={v => setFpRounds(String(v))}>
                  <SelectTrigger className='w-full'>
                    <SelectValue>{fpRoundLabel}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {fpRoundOptions.map(option => (
                      <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            ) : null}

            <Field>
              <FieldLabel>{t('并发数')}</FieldLabel>
              <Select value={concurrency} disabled={running} onValueChange={v => setConcurrency(String(v))}>
                <SelectTrigger className='w-full'>
                  <SelectValue>{concurrencyLabel}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {concurrencyOptions.map(option => (
                    <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>

            <Field>
              <FieldLabel>{isConn ? t('单模型超时（秒）') : t('单轮超时（秒）')}</FieldLabel>
              <Input
                type='number'
                min={MIN_TIMEOUT_SECS}
                max={MAX_TIMEOUT_SECS}
                step={1}
                placeholder={String(defaultTimeoutSecs)}
                value={timeoutInput}
                onChange={e => setTimeoutInput(e.target.value)}
                disabled={running}
              />
            </Field>

            <Field>
              <FieldLabel>{t('流式响应')}</FieldLabel>
              <div className='flex h-9 items-center gap-2'>
                <Switch checked={stream} disabled={running} onCheckedChange={setStream} />
                <span className='text-xs text-subtle'>{stream ? (isConn ? t('开启（测 TTFT）') : t('开启（推荐）')) : t('关闭')}</span>
              </div>
            </Field>

            {!isConn ? (
              <Field>
                <FieldLabel>{t('非对话模型')}</FieldLabel>
                <div className='flex h-9 items-center gap-2'>
                  <Switch checked={skipNonChat} disabled={running} onCheckedChange={setSkipNonChat} />
                  <span className='text-xs text-subtle'>{t('自动跳过')}</span>
                </div>
              </Field>
            ) : null}
          </div>

          <div className='flex shrink-0 flex-col gap-1.5'>
            <div className='flex flex-wrap items-center justify-between gap-2'>
              <div className='flex flex-wrap items-center gap-1.5'>
                {isConn ? (
                  <>
                    <Badge variant='outline' shape='tag'>{t('总计 {n}', { n: models.length })}</Badge>
                    <Badge variant='success' shape='tag'>{t('通过 {n}', { n: connStats.ok })}</Badge>
                    <Badge variant='destructive' shape='tag'>{t('失败 {n}', { n: connStats.fail })}</Badge>
                    {connStats.skipped > 0 ? <Badge variant='outline' shape='tag'>{t('已跳过 {n}', { n: connStats.skipped })}</Badge> : null}
                    {connStats.active > 0 ? <Badge variant='brand' shape='tag'>{t('测试中 {n}', { n: connStats.active })}</Badge> : null}
                    {connStats.queued > 0 ? <Badge variant='outline' shape='tag'>{t('排队 {n}', { n: connStats.queued })}</Badge> : null}
                  </>
                ) : (
                  <>
                    {fpStats.match > 0 ? <Badge variant='success' shape='tag'>{t('一致 {n}', { n: fpStats.match })}</Badge> : null}
                    {fpStats.mismatch > 0 ? <Badge variant='destructive' shape='tag'>{t('疑似替换 {n}', { n: fpStats.mismatch })}</Badge> : null}
                    {fpStats.drift > 0 ? <Badge variant='warning' shape='tag'>{t('漂移 {n}', { n: fpStats.drift })}</Badge> : null}
                    {fpStats.blind > 0 ? <Badge variant='brand' shape='tag'>{t('盲测完成 {n}', { n: fpStats.blind })}</Badge> : null}
                    {fpStats.notModel > 0 ? <Badge variant='warning' shape='tag'>{t('疑似非模型 {n}', { n: fpStats.notModel })}</Badge> : null}
                    {fpStats.unscorable > 0 ? <Badge variant='outline' shape='tag'>{t('暂不可评分 {n}', { n: fpStats.unscorable })}</Badge> : null}
                    {fpStats.skipped > 0 ? <Badge variant='outline' shape='tag'>{t('已跳过 {n}', { n: fpStats.skipped })}</Badge> : null}
                    {fpStats.fail > 0 ? <Badge variant='destructive' shape='tag'>{t('失败 {n}', { n: fpStats.fail })}</Badge> : null}
                    {finishedCount === 0 ? <Badge variant='outline' shape='tag'>{t('待检测 {n}', { n: models.length })}</Badge> : null}
                  </>
                )}
              </div>
              <span className='font-mono text-[11.5px] text-subtle'>
                {finishedCount}/{models.length} ({progressPct}%)
              </span>
            </div>
            <Progress value={progressPct}>
              <ProgressTrack>
                <ProgressIndicator />
              </ProgressTrack>
            </Progress>
          </div>

          <div className='flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto pr-0.5'>
            {models.map(model => {
              const key = rowKeyOf(model)
              const provider = model.provider || ''
              if (isConn) {
                return (
                  <ConnectivityBatchRow
                    key={key}
                    model={model}
                    state={connMap[key]}
                    preflightHint={batchConnectivityBlockReason(model, selectedKey)}
                  />
                )
              }
              const fpPreflight = skipNonChat && isNonChatModel(model)
                ? ''
                : testBlockReason(provider, model)
              return (
                <FingerprintBatchRow
                  key={key}
                  model={model}
                  state={fpMap[key]}
                  preflightHint={fpPreflight}
                  expanded={expandedKey === key}
                  onToggleExpand={() => setExpandedKey(prev => (prev === key ? null : key))}
                />
              )
            })}
          </div>
        </DialogBody>

        <DialogFooter className='shrink-0'>
          {running ? (
            <Button variant='destructive' size='sm' onClick={() => abortAll(false)}>
              {isConn ? t('中止测试') : t('中止检测')}
            </Button>
          ) : (
            <>
              {disableableFailed.length > 0 ? (
                <Button
                  variant='destructive'
                  size='sm'
                  disabled={disabling}
                  onClick={() => void disableFailedModels()}
                >
                  {disabling ? t('禁用中…') : t('禁用失败模型（{n}）', { n: disableableFailed.length })}
                </Button>
              ) : null}
              {failCount > 0 ? (
                <Button
                  variant='outline'
                  size='sm'
                  disabled={disabling}
                  onClick={() => {
                    const failed = models.filter(m => {
                      const key = rowKeyOf(m)
                      return isConn ? connMap[key]?.status === 'fail' : fpMap[key]?.status === 'fail'
                    })
                    if (isConn) void runConnectivity(failed)
                    else void runFingerprint(failed)
                  }}
                >
                  {t('仅重试失败（{n}）', { n: failCount })}
                </Button>
              ) : null}
              <Button
                variant='default'
                size='sm'
                disabled={disabling || !models.length || keysLoading || !selectedKey}
                onClick={() => {
                  if (isConn) void runConnectivity(models)
                  else void runFingerprint(models)
                }}
              >
                {finishedCount > 0
                  ? (isConn ? t('重新全部测试') : t('重新全部检测'))
                  : (isConn ? t('开始批量测试') : t('开始批量指纹检测'))}
              </Button>
            </>
          )}
          <Button variant='ghost' size='sm' disabled={disabling} onClick={handleClose}>
            {running ? t('关闭并中止') : t('关闭')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
