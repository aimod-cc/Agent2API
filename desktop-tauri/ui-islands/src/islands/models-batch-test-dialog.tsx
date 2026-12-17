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
  Spinner,
  Switch,
  cn,
} from '@ui'
import { t } from '../i18n'
import { ModelApiKeyField } from '../../../ui-shared/model-api-key-field'
import { modelApiKeyAllows } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'
import type { ManageModel } from './models-custom-source'
import { gatewayBase } from './assistant-state'
import { errorMessage, providerLabelOf, rowKeyOf, toast } from './models-panel-state'
import { type TestModelResponse } from './model-test-result'
import { setLastConnectivityTest } from './model-test-store'
import {
  fingerprintVerdictMeta,
  setLastFingerprint,
  type FingerprintAnalysis,
  type FingerprintBankStatus,
  type FingerprintChallenge,
  type FingerprintRefreshResponse,
  type FingerprintStatusResponse,
  type FingerprintVerdict,
} from './model-fingerprint-store'

export type BatchTestMode = 'connectivity' | 'fingerprint'

type TestModelRequest = {
  provider: string
  model: string
  prompt?: string
  system_prompt?: string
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

export function isNonChatModel(model: ManageModel): boolean {
  return model.kind === 'image'
    || model.supports_image_generation === true
    || model.supports_image_editing === true
    || model.effectiveProtocol === 'images'
    || model.kind === 'embedding'
    || model.supports_embeddings === true
    || model.effectiveProtocol === 'embeddings'
    || model.kind === 'rerank'
    || model.supports_rerank === true
    || model.effectiveProtocol === 'rerank'
    || model.kind === 'decision'
    || model.supports_decisions === true
    || model.effectiveProtocol === 'decisions'
    || model.effectiveProtocol === 'systemone'
}

function defaultProtocolForModel(model: ManageModel): string {
  if (model.kind === 'image' || model.effectiveProtocol === 'images') {
    return model.supports_image_generation === false && model.supports_image_editing === true
      ? 'images_edits'
      : 'images_generations'
  }
  if (model.kind === 'embedding' || model.supports_embeddings === true || model.effectiveProtocol === 'embeddings') {
    return 'embeddings'
  }
  if (model.kind === 'rerank' || model.supports_rerank === true || model.effectiveProtocol === 'rerank') {
    return 'rerank'
  }
  if (model.kind === 'decision' || model.supports_decisions === true || model.effectiveProtocol === 'decisions') {
    return 'decisions'
  }
  if (model.effectiveProtocol === 'systemone') return 'systemone'
  return 'chat_completions'
}

type ConnItemState = {
  status: 'idle' | 'queued' | 'running' | 'ok' | 'fail'
  ttftMs?: number | null
  totalMs?: number | null
  httpStatus?: number | null
  detail?: string
}

type FpItemState = {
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

function CheckCircleIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2.3' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function AlertCircleIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2.2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='12' cy='12' r='10' />
      <path d='M12 8v4M12 16h.01' />
    </svg>
  )
}

function FingerprintIcon({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M12 10a2 2 0 0 0-2 2c0 1.02-.1 2.51-.26 4' />
      <path d='M14 13.12c0 2.38 0 6.38-1 8.88' />
      <path d='M17.29 21.02c.12-.6.43-2.3.5-3.02' />
      <path d='M2 12a10 10 0 0 1 18-6' />
      <path d='M2 16h.01' />
      <path d='M21.8 16c.2-2 .131-5.354 0-6' />
      <path d='M5 19.5C5.5 18 6 15 6 12a6 6 0 0 1 .34-2' />
      <path d='M8.65 22c.21-.66.45-1.32.57-2' />
      <path d='M9 6.8a6 6 0 0 1 9 5.2v2' />
    </svg>
  )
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

  // 共用运行参数
  const [concurrency, setConcurrency] = React.useState(mode === 'connectivity' ? '3' : '2')
  const [timeoutInput, setTimeoutInput] = React.useState('60')
  const [stream, setStream] = React.useState(true)
  const [fpRounds, setFpRounds] = React.useState('3')
  const [skipNonChat, setSkipNonChat] = React.useState(true)

  const [running, setRunning] = React.useState(false)
  const [connMap, setConnMap] = React.useState<Record<string, ConnItemState>>({})
  const [fpMap, setFpMap] = React.useState<Record<string, FpItemState>>({})
  const [expandedKey, setExpandedKey] = React.useState<string | null>(null)
  const [bankStatus, setBankStatus] = React.useState<FingerprintBankStatus | null>(null)
  const [bankBusy, setBankBusy] = React.useState(false)

  const abortRef = React.useRef(false)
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
        if (!res.status.ready && api.refreshFingerprintBank) {
          setBankBusy(true)
          try {
            const refreshed = await api.refreshFingerprintBank()
            if (alive && refreshed?.status) setBankStatus(refreshed.status)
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
    const ids = [...activeTestIdsRef.current]
    activeTestIdsRef.current.clear()
    for (const id of ids) {
      void bridge().workbuddyDesktop?.terminateStatsRequest?.(id)?.catch(() => {})
    }
    if (!quiet && ids.length) toast(t('已中止在途测试（{n} 个请求）', { n: ids.length }))
  }, [])

  React.useEffect(() => () => { abortAll(true) }, [abortAll])

  async function runConnectivity(targets: ManageModel[]): Promise<void> {
    if (!targets.length || running) return
    if (!selectedKey) {
      toast(t('请先选择一把可用的 API Key'), 'err')
      return
    }
    const timeoutSecs = Math.min(600, Math.max(10, Number(timeoutInput) || 60))
    const conc = Math.max(1, Math.min(5, Number(concurrency) || 3))
    abortRef.current = false
    setRunning(true)

    setConnMap(prev => {
      const next = { ...prev }
      for (const m of targets) next[rowKeyOf(m)] = { status: 'queued' }
      return next
    })

    const queue = [...targets]
    let okCount = 0
    let failCount = 0

    const worker = async () => {
      while (queue.length && !abortRef.current) {
        const model = queue.shift()
        if (!model) break
        const key = rowKeyOf(model)
        const provider = model.provider || ''
        if (!modelApiKeyAllows(selectedKey, model.id, provider)) {
          failCount += 1
          const detail = t('当前所选 API Key 无权访问该模型')
          setConnMap(prev => ({ ...prev, [key]: { status: 'fail', detail } }))
          setLastConnectivityTest(provider, model.id, { status: 'fail', summary: detail })
          continue
        }

        const testId = newTestId()
        activeTestIdsRef.current.add(testId)
        setConnMap(prev => ({ ...prev, [key]: { status: 'running' } }))
        setLastConnectivityTest(provider, model.id, { status: 'running', summary: t('正在执行连通性测试…') })

        try {
          const nonChat = isNonChatModel(model)
          const res = await bridge().workbuddyDesktop?.testModel({
            provider,
            model: model.id,
            prompt: nonChat ? undefined : '你好',
            stream: nonChat ? false : stream,
            protocol: defaultProtocolForModel(model),
            timeout_secs: timeoutSecs,
            test_id: testId,
          }, selectedKey.key)

          if (abortRef.current) break

          const status = Number(res?.status) || 0
          const ok = Boolean(res && !res.error && status >= 200 && status < 300)
          if (ok) {
            okCount += 1
            const ttftMs = typeof res?.ttfb_ms === 'number' ? Math.round(res.ttfb_ms) : null
            const totalMs = typeof res?.duration_ms === 'number' ? Math.round(res.duration_ms) : null
            const detail = `HTTP ${status}${ttftMs ? ` · TTFT ${ttftMs}ms` : ''}${totalMs ? ` · ${totalMs}ms` : ''}`
            setConnMap(prev => ({ ...prev, [key]: { status: 'ok', ttftMs, totalMs, httpStatus: status, detail } }))
            setLastConnectivityTest(provider, model.id, { status: 'ok', ttftMs, totalMs, httpStatus: status, summary: detail })
          } else {
            failCount += 1
            const detail = String(res?.error || (status ? `HTTP ${status}` : t('本机网关未返回有效响应')))
            setConnMap(prev => ({ ...prev, [key]: { status: 'fail', httpStatus: status || null, detail } }))
            setLastConnectivityTest(provider, model.id, { status: 'fail', httpStatus: status || null, summary: detail })
          }
        } catch (error) {
          if (abortRef.current) break
          failCount += 1
          const detail = errorMessage(error)
          setConnMap(prev => ({ ...prev, [key]: { status: 'fail', detail } }))
          setLastConnectivityTest(provider, model.id, { status: 'fail', summary: detail })
        } finally {
          activeTestIdsRef.current.delete(testId)
        }
      }
    }

    await Promise.all(Array.from({ length: Math.min(conc, targets.length) }, () => worker()))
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
    const api = bridge().workbuddyDesktop
    if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint || !api?.testModel) {
      toast(t('当前环境不支持模型指纹检测接口'), 'err')
      return
    }

    const rounds = Math.max(1, Math.min(3, Number(fpRounds) || 3))
    const conc = Math.max(1, Math.min(3, Number(concurrency) || 2))
    const timeoutSecs = Math.min(600, Math.max(10, Number(timeoutInput) || 60))
    abortRef.current = false
    setRunning(true)

    setFpMap(prev => {
      const next = { ...prev }
      for (const m of targets) {
        const key = rowKeyOf(m)
        if (skipNonChat && isNonChatModel(m)) {
          next[key] = { status: 'skipped', skipReason: t('非对话模型不支持指纹检测，已自动跳过') }
        } else {
          next[key] = { status: 'queued', round: 0, totalRounds: rounds }
        }
      }
      return next
    })

    const runnable = targets.filter(m => !skipNonChat || !isNonChatModel(m))
    const queue = [...runnable]

    const worker = async () => {
      while (queue.length && !abortRef.current) {
        const model = queue.shift()
        if (!model) break
        const key = rowKeyOf(model)
        const provider = model.provider || ''

        if (!modelApiKeyAllows(selectedKey, model.id, provider)) {
          setFpMap(prev => ({ ...prev, [key]: { status: 'fail', verdict: 'error', summary: t('当前所选 API Key 无权访问该模型') } }))
          continue
        }

        try {
          const chRes = await api.generateFingerprintChallenges!({ count: rounds })
          const challenges = chRes?.challenges || []
          if (!challenges.length) throw new Error(t('未能生成指纹探针题目'))

          const outputs: Array<{ text: string; expected_count: number }> = []
          for (let i = 0; i < challenges.length; i += 1) {
            if (abortRef.current) break
            const challenge = challenges[i]
            setFpMap(prev => ({ ...prev, [key]: { status: 'running', round: i + 1, totalRounds: challenges.length } }))
            const testId = newTestId()
            activeTestIdsRef.current.add(testId)
            try {
              const res = await api.testModel({
                provider,
                model: model.id,
                prompt: challenge.prompt,
                stream: false,
                protocol: 'chat_completions',
                timeout_secs: timeoutSecs,
                test_id: testId,
              }, selectedKey.key)
              const status = Number(res?.status) || 0
              if (!res || res.error || status < 200 || status >= 300) {
                throw new Error(String(res?.error || `HTTP ${status || 'ERR'}`))
              }
              outputs.push({ text: String(res.reply || ''), expected_count: challenge.expected_count })
            } finally {
              activeTestIdsRef.current.delete(testId)
            }
          }

          if (abortRef.current) break

          const analyzeRes = await api.analyzeFingerprint!({
            outputs,
            reference_model: model.id,
          })
          if (analyzeRes?.status) setBankStatus(analyzeRes.status)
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
              round: challenges.length,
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
          })
        } catch (error) {
          if (abortRef.current) break
          const msg = errorMessage(error)
          setFpMap(prev => ({
            ...prev,
            [key]: { status: 'fail', verdict: 'error', summary: msg },
          }))
          setLastFingerprint(provider, model.id, {
            verdict: 'error',
            topModel: '',
            probability: null,
            summary: msg,
          })
        }
      }
    }

    await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
    setRunning(false)
    if (!abortRef.current) toast(t('批量指纹检测完成，结果已回写至模型列表'))
  }

  const connStats = React.useMemo(() => {
    let ok = 0, fail = 0, active = 0, queued = 0
    for (const m of models) {
      const s = connMap[rowKeyOf(m)]?.status
      if (s === 'ok') ok += 1
      else if (s === 'fail') fail += 1
      else if (s === 'running') active += 1
      else if (s === 'queued') queued += 1
    }
    const finished = ok + fail
    return { ok, fail, active, queued, finished, pct: models.length ? Math.round((finished / models.length) * 100) : 0 }
  }, [models, connMap])

  const fpStats = React.useMemo(() => {
    let match = 0, mismatch = 0, drift = 0, skipped = 0, fail = 0
    for (const m of models) {
      const r = fpMap[rowKeyOf(m)]
      if (!r) continue
      if (r.status === 'skipped') skipped += 1
      else if (r.status === 'fail') fail += 1
      else if (r.status === 'done') {
        if (r.verdict === 'match') match += 1
        else if (r.verdict === 'mismatch') mismatch += 1
        else if (r.verdict === 'drift') drift += 1
      }
    }
    const finished = match + mismatch + drift + skipped + fail
    return { match, mismatch, drift, skipped, fail, finished, pct: models.length ? Math.round((finished / models.length) * 100) : 0 }
  }, [models, fpMap])

  const isConn = mode === 'connectivity'
  const progressPct = isConn ? connStats.pct : fpStats.pct
  const finishedCount = isConn ? connStats.finished : fpStats.finished
  const failCount = isConn ? connStats.fail : fpStats.fail

  return (
    <Dialog open onOpenChange={open => { if (!open && !running) onClose() }}>
      <DialogContent className='max-w-[700px]'>
        <DialogHeader>
          <DialogTitle>{isConn ? t('批量模型测试（连通性）') : t('批量模型指纹检测')}</DialogTitle>
          <DialogDescription>
            {isConn
              ? t('对已选 {n} 个模型按并发队列发起真实转发链路探测，结果会实时回写到模型列表中。', { n: models.length })
              : t('对已选 {n} 个模型发起跨语言随机探针并在本地比对参考指纹库，识别模型漂移与渠道替换。', { n: models.length })}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='flex flex-col gap-3'>
          {!isConn ? (
            <div className='flex items-center justify-between rounded-lg border border-border bg-surface-2 px-3 py-2 text-xs'>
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

          <div className='grid grid-cols-1 gap-2.5 rounded-lg border border-border bg-surface-2 p-3 sm:grid-cols-3'>
            {!isConn ? (
              <Field>
                <FieldLabel>{t('探测轮数')}</FieldLabel>
                <Select value={fpRounds} onValueChange={v => setFpRounds(String(v))}>
                  <SelectTrigger className='w-full'>
                    <SelectValue>{t('{n} 轮探针', { n: fpRounds })}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value='1'>{t('1 轮探针（快速）')}</SelectItem>
                    <SelectItem value='2'>{t('2 轮探针（均衡）')}</SelectItem>
                    <SelectItem value='3'>{t('3 轮探针（推荐）')}</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            ) : null}

            <Field>
              <FieldLabel>{t('并发数')}</FieldLabel>
              <Select value={concurrency} onValueChange={v => setConcurrency(String(v))}>
                <SelectTrigger className='w-full'>
                  <SelectValue>{t('{n} 并发', { n: concurrency })}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value='1'>{t('1 并发（串行）')}</SelectItem>
                  <SelectItem value='2'>{t('2 并发')}</SelectItem>
                  <SelectItem value='3'>{t('3 并发')}</SelectItem>
                  {isConn ? <SelectItem value='5'>{t('5 并发')}</SelectItem> : null}
                </SelectContent>
              </Select>
            </Field>

            {isConn ? (
              <Field>
                <FieldLabel>{t('单模型超时（秒）')}</FieldLabel>
                <Input value={timeoutInput} onChange={e => setTimeoutInput(e.target.value)} disabled={running} />
              </Field>
            ) : null}

            {isConn ? (
              <Field>
                <FieldLabel>{t('流式响应')}</FieldLabel>
                <div className='flex h-9 items-center gap-2'>
                  <Switch checked={stream} disabled={running} onCheckedChange={setStream} />
                  <span className='text-xs text-subtle'>{stream ? t('开启（测 TTFT）') : t('关闭')}</span>
                </div>
              </Field>
            ) : (
              <Field>
                <FieldLabel>{t('非对话模型')}</FieldLabel>
                <div className='flex h-9 items-center gap-2'>
                  <Switch checked={skipNonChat} disabled={running} onCheckedChange={setSkipNonChat} />
                  <span className='text-xs text-subtle'>{t('自动跳过')}</span>
                </div>
              </Field>
            )}
          </div>

          <div className='flex flex-col gap-1.5'>
            <div className='flex flex-wrap items-center justify-between gap-2'>
              <div className='flex flex-wrap items-center gap-1.5'>
                {isConn ? (
                  <>
                    <Badge variant='outline' shape='tag'>{t('总计 {n}', { n: models.length })}</Badge>
                    <Badge variant='success' shape='tag'>{t('通过 {n}', { n: connStats.ok })}</Badge>
                    <Badge variant='destructive' shape='tag'>{t('失败 {n}', { n: connStats.fail })}</Badge>
                    {connStats.active > 0 ? <Badge variant='brand' shape='tag'>{t('测试中 {n}', { n: connStats.active })}</Badge> : null}
                    {connStats.queued > 0 ? <Badge variant='outline' shape='tag'>{t('排队 {n}', { n: connStats.queued })}</Badge> : null}
                  </>
                ) : (
                  <>
                    <Badge variant='success' shape='tag'>{t('一致 {n}', { n: fpStats.match })}</Badge>
                    <Badge variant='destructive' shape='tag'>{t('疑似替换 {n}', { n: fpStats.mismatch })}</Badge>
                    <Badge variant='warning' shape='tag'>{t('漂移 {n}', { n: fpStats.drift })}</Badge>
                    {fpStats.skipped > 0 ? <Badge variant='outline' shape='tag'>{t('已跳过 {n}', { n: fpStats.skipped })}</Badge> : null}
                    {fpStats.fail > 0 ? <Badge variant='destructive' shape='tag'>{t('失败 {n}', { n: fpStats.fail })}</Badge> : null}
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

          <div className='flex max-h-[300px] flex-col gap-1.5 overflow-y-auto pr-0.5'>
            {models.map(model => {
              const key = rowKeyOf(model)
              const provLabel = model.providerLabel || providerLabelOf(model.provider || '')
              if (isConn) {
                const res = connMap[key]
                return (
                  <div key={key} className='flex flex-col gap-1 rounded-lg border border-border bg-surface px-3 py-2'>
                    <div className='flex items-center justify-between gap-2'>
                      <div className='flex min-w-0 items-center gap-2'>
                        {res?.status === 'running' ? (
                          <Spinner className='size-3.5 flex-none text-[var(--primary)]' />
                        ) : res?.status === 'ok' ? (
                          <span className='flex-none text-[var(--ok,#16a34a)]'><CheckCircleIcon /></span>
                        ) : res?.status === 'fail' ? (
                          <span className='flex-none text-[var(--err,#dc2626)]'><AlertCircleIcon /></span>
                        ) : (
                          <BadgeDot className='flex-none bg-[var(--text-3)]' />
                        )}
                        <span className='truncate font-mono text-xs font-semibold'>{model.id}</span>
                        <span className='flex-none text-[11px] text-subtle'>{provLabel}</span>
                      </div>
                      <div className='flex flex-none items-center gap-2'>
                        {res?.status === 'ok' ? (
                          <Badge variant='success' shape='tag'>{res.ttftMs ? `${res.ttftMs}ms` : t('通过')}</Badge>
                        ) : res?.status === 'fail' ? (
                          <Badge variant='destructive' shape='tag'>{t('失败')}</Badge>
                        ) : res?.status === 'running' ? (
                          <Badge variant='brand' shape='tag'>{t('测试中…')}</Badge>
                        ) : res?.status === 'queued' ? (
                          <Badge variant='outline' shape='tag'>{t('排队中')}</Badge>
                        ) : (
                          <Badge variant='outline' shape='tag'>{t('待测试')}</Badge>
                        )}
                      </div>
                    </div>
                    {res?.detail ? (
                      <div className={cn('pl-5 text-[11.5px]', res.status === 'fail' ? 'text-[var(--err,#dc2626)]' : 'text-subtle')}>
                        {res.detail}
                      </div>
                    ) : null}
                  </div>
                )
              }

              const res = fpMap[key]
              const hasCandidates = Boolean(res?.candidates && res.candidates.length > 0)
              const expanded = expandedKey === key
              return (
                <div
                  key={key}
                  className={cn(
                    'flex flex-col gap-1.5 rounded-lg border border-border bg-surface px-3 py-2',
                    hasCandidates && 'cursor-pointer hover:border-[var(--primary)]',
                  )}
                  onClick={() => {
                    if (!hasCandidates) return
                    setExpandedKey(prev => (prev === key ? null : key))
                  }}
                >
                  <div className='flex items-center justify-between gap-2'>
                    <div className='flex min-w-0 items-center gap-2'>
                      {res?.status === 'running' ? (
                        <Spinner className='size-3.5 flex-none text-[var(--primary)]' />
                      ) : (
                        <FingerprintIcon size={14} />
                      )}
                      <span className='truncate font-mono text-xs font-semibold'>{model.id}</span>
                      <span className='flex-none text-[11px] text-subtle'>{provLabel}</span>
                    </div>
                    <div className='flex flex-none items-center gap-2'>
                      {res?.status === 'running' ? (
                        <Badge variant='brand' shape='tag'>{t('第 {r}/{t} 轮…', { r: res.round || 1, t: res.totalRounds || 3 })}</Badge>
                      ) : res?.status === 'skipped' ? (
                        <Badge variant='outline' shape='tag'>{t('已跳过')}</Badge>
                      ) : res?.status === 'done' || res?.status === 'fail' ? (() => {
                        const meta = fingerprintVerdictMeta(res.verdict || 'error')
                        const label = res.verdict === 'mismatch' && res.topModel
                          ? `${meta.label} → ${res.topModel}`
                          : meta.label
                        return (
                          <>
                            {typeof res.probability === 'number' ? (
                              <span className='font-mono text-[11px] text-subtle'>
                                {Math.round(res.probability * 100)}%
                              </span>
                            ) : null}
                            <Badge variant={meta.variant} shape='tag'>{label}</Badge>
                          </>
                        )
                      })() : res?.status === 'queued' ? (
                        <Badge variant='outline' shape='tag'>{t('排队中')}</Badge>
                      ) : isNonChatModel(model) ? (
                        <Badge variant='outline' shape='tag'>{t('非对话模型')}</Badge>
                      ) : (
                        <Badge variant='outline' shape='tag'>{t('待检测')}</Badge>
                      )}
                    </div>
                  </div>
                  {res?.skipReason || res?.summary ? (
                    <div className='pl-5 text-[11.5px] text-subtle'>
                      {res.skipReason || res.summary}
                      {hasCandidates ? (
                        <span className='ml-2 text-[var(--primary)]'>
                          {expanded ? t('收起分布 ▴') : t('查看候选分布 ▾')}
                        </span>
                      ) : null}
                    </div>
                  ) : null}
                  {expanded && res?.candidates?.length ? (
                    <div className='ml-5 flex flex-col gap-1.5 rounded-md border border-hairline bg-surface-2 p-2'>
                      {res.candidates.map(c => (
                        <div key={c.model} className='grid grid-cols-[140px_minmax(0,1fr)_40px] items-center gap-2 text-[11px]'>
                          <span className='truncate font-mono'>{c.model}</span>
                          <div className='h-1.5 overflow-hidden rounded-full bg-border'>
                            <div className='h-full rounded-full bg-[var(--primary)]' style={{ width: `${Math.min(100, Math.max(0, c.share))}%` }} />
                          </div>
                          <span className='text-right font-mono text-subtle'>{c.share}%</span>
                        </div>
                      ))}
                    </div>
                  ) : null}
                </div>
              )
            })}
          </div>
        </DialogBody>

        <DialogFooter>
          {running ? (
            <Button variant='destructive' size='sm' onClick={() => abortAll(false)}>
              {isConn ? t('中止测试') : t('中止检测')}
            </Button>
          ) : (
            <>
              {failCount > 0 ? (
                <Button
                  variant='outline'
                  size='sm'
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
                disabled={!models.length || keysLoading || !selectedKey}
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
          <Button variant='ghost' size='sm' disabled={running} onClick={onClose}>
            {t('关闭')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
