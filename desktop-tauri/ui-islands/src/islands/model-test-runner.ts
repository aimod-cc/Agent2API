import { t } from '../i18n'
import { errorMessage, toast } from './models-panel-state'
import { modelTestOk as isOk, type ModelTestSlot } from './model-test-result'
import { canUseLiveModelTestStream, runLiveModelTestStream } from './model-test-stream'
import {
  beginConnectivityTest,
  cancelConnectivityRun,
  finishConnectivityTest,
  updateConnectivityRunning,
} from './model-test-store'
import type { FingerprintRoundRecord, ModelFingerprintSlot } from './model-fingerprint-result'
import {
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  type FingerprintChallenge,
} from './model-fingerprint-store'
import {
  resetAbortedConnMap,
  resetAbortedFpMap,
} from './models/models-batch-test-helpers'
import {
  accountLabel,
  allAccounts,
  groupRankMap,
  modelTestBridge,
  newTestId,
  pickSummaryForTable,
  type TestModelRequest,
} from './model-test-shared'
import {
  MAX_CONCURRENT_SINGLE_TASKS,
  addModelTestTask,
  findRunningSingleTaskForModel,
  getModelTestTask,
  listRunningSingleTasks,
  modelTaskKey,
  registerModelTestAbortHandler,
  removeModelTestTask,
  updateModelTestTask,
  type BatchModelTestTask,
  type ModelTestTaskOutcome,
  type SingleModelTestParams,
  type SingleModelTestTask,
} from './model-test-tasks-store'

export { startBatchModelTest } from './models-batch-test-runner'

const liveStreamControllers = new Map<string, AbortController>()

export type StartTaskResult =
  | { ok: true; taskId: string }
  | { ok: false; reason: string; existingTaskId?: string }

function notifyGlobal(message: string, kind?: 'err' | 'warn' | 'ok'): void {
  const shellToast = modelTestBridge().wbShell?.toast
  if (shellToast) {
    shellToast(message, kind || 'ok')
    return
  }
  toast(message, kind === 'err' ? 'err' : undefined)
}

function summarizeSingleConnectivity(slots: ModelTestSlot[]): {
  outcome: ModelTestTaskOutcome
  summary: string
} {
  const okCount = slots.filter(isOk).length
  const total = slots.length
  const failCount = total - okCount
  if (okCount === total && total > 0) {
    const first = slots[0]
    const status = typeof first?.result?.status === 'number' ? first.result.status : 200
    return {
      outcome: 'ok',
      summary: total > 1
        ? t('全部 {n} 个账号通过', { n: total })
        : t('连通正常（HTTP {status}）', { status }),
    }
  }
  if (okCount > 0) {
    return {
      outcome: 'warn',
      summary: t('{ok} 成功 · {fail} 失败', { ok: okCount, fail: failCount }),
    }
  }
  const firstFail = slots[0]
  const status = typeof firstFail?.result?.status === 'number' ? firstFail.result.status : null
  return {
    outcome: 'fail',
    summary: total > 1
      ? t('全部 {n} 个账号失败', { n: total })
      : (status ? t('上游返回 HTTP {status}', { status }) : t('测试失败')),
  }
}

function summarizeSingleFingerprint(slots: ModelFingerprintSlot[]): {
  outcome: ModelTestTaskOutcome
  summary: string
} {
  const total = slots.length
  const failCount = slots.filter(
    s => Boolean(s.error) || s.analysis?.verdict === 'unscorable' || s.analysis?.verdict === 'not_model',
  ).length
  const mismatchCount = slots.filter(s => s.analysis?.verdict === 'mismatch').length
  const driftCount = slots.filter(s => s.analysis?.verdict === 'drift').length
  const matchCount = slots.filter(s => s.analysis?.verdict === 'match').length
  const blindCount = slots.filter(s => s.analysis?.verdict === 'blind').length

  if (failCount === total && total > 0) {
    return { outcome: 'fail', summary: t('检测失败') }
  }
  if (mismatchCount > 0) {
    return {
      outcome: 'warn',
      summary: total > 1 ? t('{n} 个账号疑似替换', { n: mismatchCount }) : t('疑似替换'),
    }
  }
  if (driftCount > 0 || failCount > 0) {
    return {
      outcome: 'warn',
      summary: driftCount > 0
        ? (total > 1 ? t('{n} 个账号存在漂移', { n: driftCount }) : t('存在漂移'))
        : t('{ok} 完成 · {fail} 异常', { ok: total - failCount, fail: failCount }),
    }
  }
  if (matchCount > 0) {
    const first = slots.find(s => s.analysis?.verdict === 'match')?.analysis
    const top = first?.prediction_name || first?.prediction
    return {
      outcome: 'ok',
      summary: total > 1
        ? t('全部 {n} 个账号指纹一致', { n: total })
        : (top ? t('一致 · {model}', { model: top }) : t('指纹一致')),
    }
  }
  if (blindCount > 0) {
    const first = slots.find(s => s.analysis?.verdict === 'blind')?.analysis
    const top = first?.prediction_name || first?.prediction
    return {
      outcome: 'ok',
      summary: top ? t('盲测：{model}', { model: top }) : t('盲测完成'),
    }
  }
  return { outcome: 'neutral', summary: t('检测完成') }
}

function publishConnectivityOutcomeToList(
  provider: string,
  modelId: string,
  runToken: string,
  finalSlots: ModelTestSlot[],
): void {
  const okSlots = finalSlots.filter(isOk)
  if (okSlots.length > 0) {
    const best = [...okSlots].sort((a, b) => {
      const left = a.result?.ttfb_ms ?? a.result?.duration_ms ?? Number.MAX_SAFE_INTEGER
      const right = b.result?.ttfb_ms ?? b.result?.duration_ms ?? Number.MAX_SAFE_INTEGER
      return left - right
    })[0]
    const status = typeof best.result?.status === 'number' ? best.result.status : null
    finishConnectivityTest(provider, modelId, runToken, {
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
  finishConnectivityTest(provider, modelId, runToken, {
    status: 'fail',
    httpStatus: status,
    summary,
  })
}

async function runSingleProbe(
  params: SingleModelTestParams,
  accountId: string,
  round: number,
  challenge: FingerprintChallenge,
  testId: string,
): Promise<{ ok: boolean; record: FingerprintRoundRecord; status?: number; error?: string }> {
  const started = Date.now()
  const body: TestModelRequest = {
    provider: params.provider,
    model: params.modelId,
    account_id: accountId,
    prompt: challenge.prompt,
    system_prompt: '',
    reasoning: params.reasoning,
    stream: params.stream,
    protocol: params.protocol,
    ...(params.proxy ? { proxy: params.proxy } : {}),
    timeout_secs: params.timeoutSecs,
    test_id: testId,
  }
  try {
    const result = await modelTestBridge().workbuddyDesktop?.testModel(body, params.apiKey)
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

function isSingleRunActive(taskId: string, runSeq: number): boolean {
  const current = getModelTestTask(taskId)
  return Boolean(current && current.kind === 'single' && current.runSeq === runSeq)
}

function finalizeSingleTaskIfDone(taskId: string, runSeq: number): void {
  const current = getModelTestTask(taskId)
  if (!current || current.kind !== 'single' || current.runSeq !== runSeq) return
  if (current.status === 'done') return

  const stillRunning = current.mode === 'connectivity'
    ? current.slots.some(slot => slot.state === 'running')
    : current.fpSlots.some(slot => slot.state === 'running' || Boolean(slot.supplementing))
  if (stillRunning) return

  const summaryInfo = current.mode === 'connectivity'
    ? summarizeSingleConnectivity(current.slots)
    : summarizeSingleFingerprint(current.fpSlots)

  if (current.mode === 'connectivity' && current.connRunToken) {
    publishConnectivityOutcomeToList(current.provider, current.modelId, current.connRunToken, current.slots)
  }

  if (current.mode === 'fingerprint') {
    const summary = pickSummaryForTable(current.fpSlots)
    if (summary) {
      setLastFingerprint(current.provider, current.modelId, {
        verdict: summary.verdict,
        topModel: summary.prediction_name || summary.prediction,
        probability: summary.probability,
        summary: summary.summary,
        referenceModel: summary.reference_model ?? current.params.referenceModel,
        bankBuiltAt: summary.bank_built_at || current.bankStatus?.built_at || '',
      })
    }
  }

  const finished = updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'done',
    finishedAt: Date.now(),
    connRunToken: '',
    outcome: summaryInfo.outcome,
    outcomeSummary: summaryInfo.summary,
  }))

  if (finished?.minimized) {
    const label = finished.mode === 'fingerprint'
      ? t('指纹检测完成：{model}（{summary}）', { model: finished.modelId, summary: summaryInfo.summary })
      : t('模型测试完成：{model}（{summary}）', { model: finished.modelId, summary: summaryInfo.summary })
    notifyGlobal(label, summaryInfo.outcome === 'fail' ? 'err' : summaryInfo.outcome === 'warn' ? 'warn' : 'ok')
  }
}

async function runSingleConnectivitySlot(
  taskId: string,
  slot: ModelTestSlot,
  params: SingleModelTestParams,
  runSeq: number,
  runToken: string,
): Promise<void> {
  const body: TestModelRequest = {
    provider: params.provider,
    model: params.modelId,
    account_id: slot.accountId,
    prompt: params.prompt.trim(),
    system_prompt: params.isNonChat ? '' : params.systemPrompt.trim(),
    reasoning: params.isNonChat ? '' : params.reasoning,
    stream: params.isNonChat ? false : params.stream,
    protocol: params.protocol,
    ...(params.isImage && params.imageSize ? { size: params.imageSize } : {}),
    ...(params.protocol === 'images_edits' ? { images: params.refImages } : {}),
    ...(params.proxy ? { proxy: params.proxy } : {}),
    timeout_secs: params.timeoutSecs,
    test_id: slot.testId,
  }

  let settled = false
  let flushTimer: number | null = null
  const clearFlushTimer = () => {
    if (flushTimer !== null) {
      window.clearTimeout(flushTimer)
      flushTimer = null
    }
  }

  const settle = (patch: Partial<ModelTestSlot>): void => {
    settled = true
    clearFlushTimer()
    if (!isSingleRunActive(taskId, runSeq)) return
    const nextTask = updateModelTestTask<SingleModelTestTask>(taskId, prev => {
      if (prev.runSeq !== runSeq) return prev
      return {
        ...prev,
        slots: prev.slots.map(item => (item.testId === slot.testId ? { ...item, ...patch, streaming: undefined } : item)),
      }
    })
    if (!nextTask) return
    const doneCount = nextTask.slots.filter(item => item.state === 'done').length
    if (doneCount < nextTask.slots.length) {
      updateConnectivityRunning(
        params.provider,
        params.modelId,
        runToken,
        t('测试中（{done}/{total}）…', { done: doneCount, total: nextTask.slots.length }),
      )
    } else {
      finalizeSingleTaskIfDone(taskId, runSeq)
    }
  }

  const useLiveStream = !params.isNonChat && params.stream && canUseLiveModelTestStream()
  if (useLiveStream) {
    const controller = new AbortController()
    liveStreamControllers.set(slot.testId, controller)
    let liveReply = ''
    let liveReasoning = ''
    let liveTtfbMs: number | null = null
    let emittedFirst = false

    const flushStreaming = () => {
      flushTimer = null
      if (settled || !isSingleRunActive(taskId, runSeq)) return
      updateModelTestTask<SingleModelTestTask>(taskId, prev => {
        if (prev.runSeq !== runSeq) return prev
        return {
          ...prev,
          slots: prev.slots.map(item => (
            item.testId === slot.testId && item.state === 'running'
              ? {
                ...item,
                streaming: {
                  reply: liveReply,
                  reasoning: liveReasoning,
                  ttfbMs: liveTtfbMs,
                },
              }
              : item
          )),
        }
      })
    }

    try {
      const result = await runLiveModelTestStream(body, params.apiKey, {
        signal: controller.signal,
        onDelta: delta => {
          if (delta.content) liveReply += delta.content
          if (delta.reasoning) liveReasoning += delta.reasoning
          if (liveTtfbMs === null && typeof delta.ttfbMs === 'number') {
            liveTtfbMs = delta.ttfbMs
          }
          if (!emittedFirst) {
            emittedFirst = true
            flushStreaming()
          } else if (flushTimer === null) {
            flushTimer = window.setTimeout(flushStreaming, 40)
          }
        },
      })
      if (controller.signal.aborted && !result) return
      if (!result) {
        settle({ state: 'done', transport: t('桥接调用返回空（本机网关没有响应这次测试）') })
        return
      }
      settle({ state: 'done', result })
    } catch (error) {
      if (controller.signal.aborted) return
      settle({ state: 'done', transport: errorMessage(error) })
    } finally {
      clearFlushTimer()
      liveStreamControllers.delete(slot.testId)
    }
    return
  }

  try {
    const result = await modelTestBridge().workbuddyDesktop?.testModel(body, params.apiKey)
    if (!result) {
      settle({ state: 'done', transport: t('桥接调用返回空（本机网关没有响应这次测试）') })
      return
    }
    settle({ state: 'done', result })
  } catch (error) {
    settle({ state: 'done', transport: errorMessage(error) })
  }
}

async function runSingleFingerprintSlot(
  taskId: string,
  accountId: string,
  params: SingleModelTestParams,
  runSeq: number,
): Promise<void> {
  const api = modelTestBridge().workbuddyDesktop
  const updateSlot = (patch: Partial<ModelFingerprintSlot>) => {
    if (!isSingleRunActive(taskId, runSeq)) return
    updateModelTestTask<SingleModelTestTask>(taskId, prev => {
      if (prev.runSeq !== runSeq) return prev
      return {
        ...prev,
        fpSlots: prev.fpSlots.map(item => (item.accountId === accountId ? { ...item, ...patch } : item)),
      }
    })
  }

  try {
    if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint) {
      throw new Error(t('当前网关版本不支持指纹检测接口，请更新并重启软件'))
    }
    const gen = await api.generateFingerprintChallenges({ count: params.probeRounds })
    if (!isSingleRunActive(taskId, runSeq)) return
    const challenges = gen?.challenges || []
    if (!challenges.length) throw new Error(t('未能生成指纹探针'))

    const records: FingerprintRoundRecord[] = []
    let firstErr: string | undefined
    let firstErrStatus: number | undefined

    for (let i = 0; i < challenges.length; i += 1) {
      if (!isSingleRunActive(taskId, runSeq)) return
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
      const res = await runSingleProbe(params, accountId, i + 1, challenge, testId)
      if (!isSingleRunActive(taskId, runSeq)) return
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
      if (!res.ok && i === 0 && (res.status === 429 || res.status === 401 || res.status === 403 || res.status === 404)) {
        updateSlot({
          state: 'done',
          error: res.error,
          errorStatus: res.status,
          rounds: [...records],
        })
        finalizeSingleTaskIfDone(taskId, runSeq)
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
      finalizeSingleTaskIfDone(taskId, runSeq)
      return
    }

    updateSlot({
      phaseText: t('探针全部返回，正在本地比对指纹库…'),
      activeTestId: '',
    })

    const analyzed = await api.analyzeFingerprint({
      outputs: records.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
      reference_model: params.referenceModel,
    })
    if (!isSingleRunActive(taskId, runSeq)) return
    if (analyzed?.status) {
      setFingerprintBankBuiltAt(analyzed.status.built_at)
      updateModelTestTask<SingleModelTestTask>(taskId, prev => (
        prev.runSeq === runSeq ? { ...prev, bankStatus: analyzed.status ?? prev.bankStatus } : prev
      ))
    }
    if (!analyzed?.analysis) throw new Error(t('指纹评分返回为空'))

    updateSlot({
      state: 'done',
      activeTestId: '',
      rounds: [...records],
      analysis: analyzed.analysis,
    })
    finalizeSingleTaskIfDone(taskId, runSeq)
  } catch (error) {
    if (!isSingleRunActive(taskId, runSeq)) return
    updateSlot({
      state: 'done',
      activeTestId: '',
      error: errorMessage(error),
    })
    finalizeSingleTaskIfDone(taskId, runSeq)
  }
}

function launchSingleRun(taskId: string, params: SingleModelTestParams, runSeq: number, startedAt: number): void {
  if (params.mode === 'connectivity' || params.isNonChat) {
    const runToken = `single-${runSeq}-${newTestId()}`
    beginConnectivityTest(params.provider, params.modelId, runToken, t('测试中…'))
    const slots: ModelTestSlot[] = params.accounts.map(account => ({
      accountId: account.accountId,
      label: account.label,
      position: account.position,
      testId: newTestId(),
      startedAt,
      state: 'running',
    }))
    updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
      ...prev,
      status: 'running',
      startedAt,
      finishedAt: undefined,
      outcome: undefined,
      outcomeSummary: undefined,
      runSeq,
      connRunToken: runToken,
      slots,
      fpSlots: [],
    }))
    for (const slot of slots) {
      void runSingleConnectivitySlot(taskId, slot, params, runSeq, runToken)
    }
    return
  }

  const fpSlots: ModelFingerprintSlot[] = params.accounts.map(account => ({
    accountId: account.accountId,
    label: account.label,
    position: account.position,
    startedAt,
    totalRounds: params.probeRounds,
    completedRounds: 0,
    phaseText: t('正在准备指纹探针…'),
    activeTestId: '',
    state: 'running',
    rounds: [],
  }))
  updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'running',
    startedAt,
    finishedAt: undefined,
    outcome: undefined,
    outcomeSummary: undefined,
    runSeq,
    connRunToken: '',
    slots: [],
    fpSlots,
  }))
  for (const slot of fpSlots) {
    void runSingleFingerprintSlot(taskId, slot.accountId, params, runSeq)
  }
}

/** 发起单模型测试（连通性或指纹检测），执行同模型防重复与并行上限保护 */
export function startSingleModelTest(params: SingleModelTestParams): StartTaskResult {
  const existing = findRunningSingleTaskForModel(params.provider, params.modelId)
  if (existing) {
    return {
      ok: false,
      existingTaskId: existing.id,
      reason: t('该模型已有测试正在后台运行，已为你展开当前进度'),
    }
  }
  const runningSingles = listRunningSingleTasks()
  if (runningSingles.length >= MAX_CONCURRENT_SINGLE_TASKS) {
    return {
      ok: false,
      reason: t('最多同时运行 {n} 个单模型测试，请等待完成或在顶栏中止部分任务', { n: MAX_CONCURRENT_SINGLE_TASKS }),
    }
  }

  const taskId = `single-${newTestId()}`
  const startedAt = Date.now()
  const effectiveMode = params.isNonChat ? 'connectivity' : params.mode
  const normalizedParams: SingleModelTestParams = { ...params, mode: effectiveMode }

  const task: SingleModelTestTask = {
    id: taskId,
    kind: 'single',
    mode: effectiveMode,
    modelKey: modelTaskKey(params.provider, params.modelId),
    provider: params.provider,
    modelId: params.modelId,
    providerLabel: params.providerLabel,
    status: 'running',
    minimized: false,
    everMinimized: false,
    startedAt,
    params: normalizedParams,
    slots: [],
    fpSlots: [],
    bankStatus: null,
    runSeq: 1,
    connRunToken: '',
  }

  addModelTestTask(task, true)
  launchSingleRun(taskId, normalizedParams, 1, startedAt)
  return { ok: true, taskId }
}

/** 使用原参数重跑一次单模型测试 */
export function rerunSingleModelTest(taskId: string): StartTaskResult {
  const current = getModelTestTask(taskId)
  if (!current || current.kind !== 'single') {
    return { ok: false, reason: t('当前测试任务不存在') }
  }
  if (current.status === 'running') {
    return { ok: true, taskId }
  }
  const existingOther = findRunningSingleTaskForModel(current.provider, current.modelId)
  if (existingOther && existingOther.id !== taskId) {
    return {
      ok: false,
      existingTaskId: existingOther.id,
      reason: t('该模型已有测试正在后台运行'),
    }
  }
  const runningSingles = listRunningSingleTasks()
  if (runningSingles.length >= MAX_CONCURRENT_SINGLE_TASKS) {
    return {
      ok: false,
      reason: t('最多同时运行 {n} 个单模型测试，请等待完成或在顶栏中止部分任务', { n: MAX_CONCURRENT_SINGLE_TASKS }),
    }
  }
  const ranks = groupRankMap(current.provider)
  const latestAccounts = new Map(allAccounts().map(account => [account.id, account]))
  const nextParams: SingleModelTestParams = {
    ...current.params,
    accounts: current.params.accounts.map(account => {
      const latest = latestAccounts.get(account.accountId)
      return {
        ...account,
        label: latest ? accountLabel(latest) : account.label,
        position: ranks.get(account.accountId) ?? account.position,
      }
    }),
  }
  const nextSeq = current.runSeq + 1
  updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
    ...prev,
    params: nextParams,
  }))
  launchSingleRun(taskId, nextParams, nextSeq, Date.now())
  return { ok: true, taskId }
}

/** 单模型指纹检测：单账号原地补测 1 轮（补测中支持再次最小化到顶栏后台运行） */
export async function supplementSingleFingerprintAccount(
  taskId: string,
  accountId: string,
): Promise<{ ok: boolean; unaccepted?: boolean }> {
  const MAX_FINGERPRINT_ATTEMPTS = 6
  const current = getModelTestTask(taskId)
  if (!current || current.kind !== 'single' || current.mode !== 'fingerprint') {
    return { ok: false }
  }
  const targetSlot = current.fpSlots.find(s => s.accountId === accountId)
  if (
    !targetSlot
    || !targetSlot.analysis?.can_supplement
    || targetSlot.rounds.length >= MAX_FINGERPRINT_ATTEMPTS
    || targetSlot.supplementing
  ) {
    return { ok: false }
  }

  const api = modelTestBridge().workbuddyDesktop
  if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint) {
    toast(t('当前网关版本不支持指纹检测接口，请更新并重启软件'), 'err')
    return { ok: false }
  }

  const runSeq = current.runSeq
  const testId = newTestId()
  updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'running',
    fpSlots: prev.fpSlots.map(item => (
      item.accountId === accountId ? { ...item, supplementing: true, activeTestId: testId } : item
    )),
  }))

  try {
    const usedLengths = targetSlot.rounds.map(r => r.challenge.expected_count)
    const gen = await api.generateFingerprintChallenges({ count: 1, used_lengths: usedLengths })
    if (!isSingleRunActive(taskId, runSeq)) return { ok: false }
    const challenge = gen?.challenges?.[0]
    if (!challenge) throw new Error(t('未能生成补充探针'))

    const nextRoundNo = targetSlot.rounds.length + 1
    const probeRes = await runSingleProbe(current.params, accountId, nextRoundNo, challenge, testId)
    if (!isSingleRunActive(taskId, runSeq)) return { ok: false }

    const mergedRounds = [...targetSlot.rounds, probeRes.record]
    const analyzed = await api.analyzeFingerprint({
      outputs: mergedRounds.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
      reference_model: current.params.referenceModel,
    })
    if (!isSingleRunActive(taskId, runSeq)) return { ok: false }
    if (analyzed?.status) {
      setFingerprintBankBuiltAt(analyzed.status.built_at)
    }
    if (!analyzed?.analysis) throw new Error(t('补测评分返回为空'))

    const newDiag = analyzed.analysis.diagnostics[mergedRounds.length - 1]
    const newRoundAccepted = !probeRes.record.error && Boolean(newDiag?.accepted)

    updateModelTestTask<SingleModelTestTask>(taskId, prev => {
      if (prev.runSeq !== runSeq) return prev
      return {
        ...prev,
        bankStatus: analyzed.status ?? prev.bankStatus,
        fpSlots: prev.fpSlots.map(item => (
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
            : item
        )),
      }
    })
    const wasMinimized = Boolean(getModelTestTask(taskId)?.minimized)
    finalizeSingleTaskIfDone(taskId, runSeq)

    if (!wasMinimized) {
      if (probeRes.record.error) {
        toast(t('第 {n} 轮补测失败：{error}', { n: nextRoundNo, error: probeRes.record.error }), 'err')
      } else if (!newRoundAccepted) {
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
    }
    return { ok: true, unaccepted: !newRoundAccepted }
  } catch (error) {
    if (!isSingleRunActive(taskId, runSeq)) return { ok: false }
    updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
      ...prev,
      fpSlots: prev.fpSlots.map(item => (
        item.accountId === accountId ? { ...item, supplementing: false, activeTestId: '' } : item
      )),
    }))
    finalizeSingleTaskIfDone(taskId, runSeq)
    toast(errorMessage(error), 'err')
    return { ok: false }
  }
}

/** 中止任意后台/前台测试任务（取消网关在途请求并复位列表行状态） */
export function abortModelTestTask(
  taskId: string,
  options?: { removeAfterAbort?: boolean; quiet?: boolean },
): void {
  const removeAfterAbort = options?.removeAfterAbort ?? true
  const quiet = options?.quiet ?? false
  const task = getModelTestTask(taskId)
  if (!task) return

  if (task.kind === 'single') {
    const inflightConn = task.slots.filter(slot => slot.state === 'running')
    const inflightFp = task.fpSlots.filter(slot => slot.state === 'running' || slot.supplementing)
    if (task.connRunToken) {
      cancelConnectivityRun(task.connRunToken)
    }
    for (const slot of inflightConn) {
      const controller = liveStreamControllers.get(slot.testId)
      if (controller) {
        liveStreamControllers.delete(slot.testId)
        controller.abort()
      }
      void modelTestBridge().workbuddyDesktop?.terminateStatsRequest?.(slot.testId)?.catch(() => {})
    }
    for (const slot of inflightFp) {
      if (slot.activeTestId) {
        void modelTestBridge().workbuddyDesktop?.terminateStatsRequest?.(slot.activeTestId)?.catch(() => {})
      }
    }
    updateModelTestTask<SingleModelTestTask>(taskId, prev => ({
      ...prev,
      runSeq: prev.runSeq + 1,
      connRunToken: '',
      status: 'done',
    }))
    removeModelTestTask(taskId)
    const total = inflightConn.length + inflightFp.length
    if (total && !quiet) {
      notifyGlobal(t('已中止在途测试（{n} 个账号）', { n: total }))
    }
    return
  }

  const ids = [...task.activeTestIds]
  task.activeTestIds.clear()
  if (task.connRunToken) {
    cancelConnectivityRun(task.connRunToken)
  }
  for (const id of ids) {
    void modelTestBridge().workbuddyDesktop?.terminateStatsRequest?.(id)?.catch(() => {})
  }
  updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
    ...prev,
    aborted: true,
    runSeq: prev.runSeq + 1,
    connRunToken: '',
    status: 'done',
    finishedAt: Date.now(),
    connMap: resetAbortedConnMap(prev.connMap),
    fpMap: resetAbortedFpMap(prev.fpMap),
    outcome: 'neutral',
    outcomeSummary: t('已中止'),
  }))
  if (removeAfterAbort) {
    removeModelTestTask(taskId)
  }
  if (ids.length && !quiet) {
    notifyGlobal(t('已中止在途测试（{n} 个请求）', { n: ids.length }))
  }
}

registerModelTestAbortHandler(abortModelTestTask)
