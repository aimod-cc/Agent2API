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
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@ui'
import { t } from '../i18n'
import { ModelApiKeyField } from '../../../ui-shared/model-api-key-field'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'
import { useRememberedModelApiKey } from '../../../ui-shared/model-api-key-memory'
import type { ManageModel } from './models-custom-source'
import { gatewayBase } from './assistant-state'
import { accept, bindingsOf, errorMessage, rowKeyOf, toast, writeBinding } from './models-panel-state'
import {
  DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  MAX_TIMEOUT_SECS,
  MIN_TIMEOUT_SECS,
  defaultTestTimeoutSecs,
  modelTestBridge,
  testBlockReason,
} from './model-test-shared'
import {
  setFingerprintBankBuiltAt,
  type FingerprintBankStatus,
} from './model-fingerprint-store'
import {
  batchConnectivityBlockReason,
  computeConnStats,
  computeFpStats,
  failedDisableTargets,
  isNonChatModel,
  type BatchTestMode,
} from './models/models-batch-test-helpers'
import { ConnectivityBatchRow, FingerprintBatchRow } from './models/models-batch-test-row'
import {
  focusModelTestTask,
  minimizeModelTestTask,
  removeModelTestTask,
  type BatchModelTestTask,
} from './model-test-tasks-store'
import { abortModelTestTask, startBatchModelTest } from './model-test-runner'

export { isNonChatModel, type BatchTestMode } from './models/models-batch-test-helpers'

function MinimizeIcon() {
  return (
    <svg width='12' height='12' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' aria-hidden='true'>
      <path d='M3 11.5h10' />
    </svg>
  )
}

export function ModelsBatchTestDialog({
  mode: initialMode,
  models: initialModels,
  task,
  onClose,
}: {
  mode?: BatchTestMode
  models?: ManageModel[]
  task?: BatchModelTestTask
  onClose: () => void
}) {
  const mode: BatchTestMode = task?.mode ?? initialMode ?? 'connectivity'
  const models: ManageModel[] = task?.params.models ?? initialModels ?? []

  const keyState = useModelApiKeys(async () => {
    const load = modelTestBridge().workbuddyDesktop?.getModelApiKeys
    if (!load) throw new Error(t('当前环境不支持读取 API Key'))
    return load()
  })
  const apiKeys = keyState.keys
  const keysLoading = keyState.loading
  const { value: rememberedKeyId, ready: keySelectionReady, select: setRememberedKeyId } = useRememberedModelApiKey('model-test', gatewayBase)
  const [taskKeyId, setTaskKeyId] = React.useState<string>(() => task?.params.apiKeyId || '')
  const apiKeyId = task ? (taskKeyId || rememberedKeyId) : rememberedKeyId
  const setApiKeyId = (nextId: string) => {
    if (task) setTaskKeyId(nextId)
    setRememberedKeyId(nextId)
  }
  const selectedKey = React.useMemo(
    () => apiKeys.find(item => item.id === apiKeyId) || null,
    [apiKeys, apiKeyId],
  )

  const defaultTimeoutSecs = defaultTestTimeoutSecs(mode)
  const [concurrency, setConcurrency] = React.useState(() =>
    task ? String(task.params.concurrency) : (mode === 'connectivity' ? '3' : '2'),
  )
  const [timeoutInput, setTimeoutInput] = React.useState(() =>
    task ? String(task.params.timeoutSecs) : String(defaultTimeoutSecs),
  )
  const [stream, setStream] = React.useState(() => (task ? task.params.stream : true))
  const [fpRounds, setFpRounds] = React.useState(() =>
    task ? String(task.params.fpRounds) : DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  )
  const [skipNonChat, setSkipNonChat] = React.useState(() => (task ? task.params.skipNonChat : true))

  const [disabling, setDisabling] = React.useState(false)
  const [expandedKey, setExpandedKey] = React.useState<string | null>(null)
  const [localBankStatus, setLocalBankStatus] = React.useState<FingerprintBankStatus | null>(null)
  const [bankBusy, setBankBusy] = React.useState(false)

  const bankStatus = task?.bankStatus ?? localBankStatus
  const running = task?.status === 'running'
  const connMap = task?.connMap ?? {}
  const fpMap = task?.fpMap ?? {}

  React.useEffect(() => {
    if (mode !== 'fingerprint') return
    let alive = true
    void (async () => {
      const api = modelTestBridge().workbuddyDesktop
      if (!api?.getFingerprintStatus) return
      try {
        const res = await api.getFingerprintStatus()
        if (!alive || !res?.status) return
        setLocalBankStatus(res.status)
        setFingerprintBankBuiltAt(res.status.built_at)
        if (!res.status.ready && api.refreshFingerprintBank) {
          setBankBusy(true)
          try {
            const refreshed = await api.refreshFingerprintBank()
            if (alive && refreshed?.status) {
              setLocalBankStatus(refreshed.status)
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

  function parseTimeoutSecs(): number | null {
    const trimmed = timeoutInput.trim()
    if (!trimmed) return defaultTimeoutSecs
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value < MIN_TIMEOUT_SECS || value > MAX_TIMEOUT_SECS) {
      return null
    }
    return value
  }

  function startRun(targets: ManageModel[]): void {
    if (!targets.length || running) return
    const keyObj = selectedKey
    const effectiveKey = keyObj?.key || task?.params.apiKey || ''
    const effectiveScope = keyObj || task?.params.apiKeyScope
    if (!effectiveKey || !effectiveScope) {
      toast(t('请先选择一把可用的 API Key'), 'err')
      return
    }
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      toast(t('超时时间需填写 {min}～{max} 之间的整数（秒）', { min: MIN_TIMEOUT_SECS, max: MAX_TIMEOUT_SECS }), 'err')
      return
    }

    const res = startBatchModelTest(
      {
        mode,
        models,
        apiKeyId: keyObj?.id || apiKeyId || '',
        apiKey: effectiveKey,
        apiKeyScope: effectiveScope,
        concurrency: Math.max(1, Math.min(mode === 'connectivity' ? 5 : 3, Number(concurrency) || (mode === 'connectivity' ? 3 : 2))),
        timeoutSecs,
        stream,
        fpRounds: Math.max(1, Math.min(3, Number(fpRounds) || 3)),
        skipNonChat,
      },
      {
        retryTargets: targets,
        existingTaskId: task?.id,
      },
    )

    if (!res.ok) {
      if (res.existingTaskId) focusModelTestTask(res.existingTaskId)
      toast(res.reason, 'err')
      return
    }
    // 新建批量测试弹窗启动成功后交由后台任务宿主接管渲染
    if (!task) onClose()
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

  function handleMinimize(fromDismiss = false): void {
    if (!task) return
    minimizeModelTestTask(task.id)
    if (fromDismiss) {
      toast(
        isConn
          ? t('批量测试已转入顶栏后台运行，如需停止请点「中止测试」')
          : t('批量指纹检测已转入顶栏后台运行，如需停止请点「中止检测」'),
      )
    }
  }

  function handleClose(): void {
    if (disabling) return
    if (task && running) {
      handleMinimize(true)
      return
    }
    if (task) {
      removeModelTestTask(task.id)
    } else {
      onClose()
    }
  }

  const canStart = Boolean(!disabling && models.length && (selectedKey || task?.params.apiKey) && (!keysLoading || Boolean(task?.params.apiKey)))

  return (
    <Dialog open onOpenChange={open => { if (!open) handleClose() }}>
      <DialogContent className='w-[min(700px,calc(100vw-48px))]'>
        {task && running ? (
          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  type='button'
                  variant='ghost'
                  size='icon-sm'
                  className='absolute top-3 right-11'
                  aria-label={t('最小化到顶栏')}
                  onClick={() => handleMinimize(false)}
                >
                  <MinimizeIcon />
                </Button>
              }
            />
            <TooltipContent side='bottom'>
              {t('最小化到顶栏，后台继续运行')}
            </TooltipContent>
          </Tooltip>
        ) : null}

        <DialogHeader className={task && running ? 'shrink-0 pr-20' : 'shrink-0'}>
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
              disabled={!keySelectionReady || running}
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
                    preflightHint={batchConnectivityBlockReason(model, selectedKey || task?.params.apiKeyScope)}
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
          {task && running ? (
            <>
              <Button
                variant='destructive'
                size='sm'
                onClick={() => { abortModelTestTask(task.id, { removeAfterAbort: false }) }}
              >
                {isConn ? t('中止测试') : t('中止检测')}
              </Button>
              <Button variant='default' size='sm' onClick={() => handleMinimize(false)}>
                <MinimizeIcon />
                <span>{t('后台运行')}</span>
              </Button>
            </>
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
                    startRun(failed)
                  }}
                >
                  {t('仅重试失败（{n}）', { n: failCount })}
                </Button>
              ) : null}
              <Button
                variant='default'
                size='sm'
                disabled={!canStart}
                onClick={() => startRun(models)}
              >
                {finishedCount > 0
                  ? (isConn ? t('重新全部测试') : t('重新全部检测'))
                  : (isConn ? t('开始批量测试') : t('开始批量指纹检测'))}
              </Button>
              <Button variant='ghost' size='sm' disabled={disabling} onClick={handleClose}>
                {t('关闭')}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
