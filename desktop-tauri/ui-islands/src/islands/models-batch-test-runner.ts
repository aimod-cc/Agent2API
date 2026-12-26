import { t } from '../i18n'
import type { ManageModel } from './models-custom-source'
import { errorMessage, rowKeyOf, toast } from './models-panel-state'
import { beginConnectivityTest, finishConnectivityTest } from './model-test-store'
import { setFingerprintBankBuiltAt, setLastFingerprint } from './model-fingerprint-store'
import {
  batchConnectivityBlockReason,
  batchTestReasoningFor,
  isNonChatModel,
  resolvedModelProtocol,
  type ConnItemState,
  type FpItemState,
} from './models/models-batch-test-helpers'
import {
  DEFAULT_PROMPT,
  modelTestBridge,
  newTestId,
  testBlockReason,
} from './model-test-shared'
import { modelApiKeyAllowsTest } from '../../../ui-shared/model-api-key'
import {
  MAX_CONCURRENT_BATCH_TASKS,
  addModelTestTask,
  findRunningBatchTask,
  getModelTestTask,
  listRunningBatchTasks,
  removeModelTestTask,
  updateModelTestTask,
  type BatchModelTestParams,
  type BatchModelTestTask,
  type ModelTestTaskOutcome,
} from './model-test-tasks-store'

export type BatchStartResult =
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

function isBatchRunActive(taskId: string, runSeq: number): boolean {
  const current = getModelTestTask(taskId)
  return Boolean(current && current.kind === 'batch' && !current.aborted && current.runSeq === runSeq)
}

async function executeBatchConnectivity(
  taskId: string,
  targets: ManageModel[],
  params: BatchModelTestParams,
  runSeq: number,
): Promise<void> {
  const conc = Math.max(1, Math.min(5, params.concurrency || 3))
  const runToken = `batch-conn-${runSeq}-${newTestId()}`

  const runnable: ManageModel[] = []
  let preSkipped = 0
  const initialStates: Record<string, ConnItemState> = {}
  for (const model of targets) {
    const key = rowKeyOf(model)
    const blockReason = batchConnectivityBlockReason(model, params.apiKeyScope)
    if (blockReason) {
      initialStates[key] = { status: 'skipped', detail: blockReason }
      preSkipped += 1
    } else {
      initialStates[key] = { status: 'queued' }
      runnable.push(model)
    }
  }

  updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'running',
    aborted: false,
    runSeq,
    connRunToken: runToken,
    startedAt: Date.now(),
    finishedAt: undefined,
    outcome: undefined,
    outcomeSummary: undefined,
    connMap: { ...prev.connMap, ...initialStates },
  }))

  if (!runnable.length) {
    updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
      ...prev,
      status: 'done',
      connRunToken: '',
      finishedAt: Date.now(),
      outcome: 'warn',
      outcomeSummary: t('已跳过 {n} 个', { n: preSkipped }),
    }))
    toast(t('所选模型均已跳过（{n} 个不可测，请查看每行说明）', { n: preSkipped }), 'err')
    return
  }

  const queue = [...runnable]
  const worker = async () => {
    while (queue.length && isBatchRunActive(taskId, runSeq)) {
      const model = queue.shift()
      if (!model) break
      const key = rowKeyOf(model)
      const provider = model.provider || ''
      const testId = newTestId()
      const taskRef = getModelTestTask(taskId)
      if (!taskRef || taskRef.kind !== 'batch') break
      taskRef.activeTestIds.add(testId)

      updateModelTestTask<BatchModelTestTask>(taskId, prev => (
        prev.runSeq === runSeq ? { ...prev, connMap: { ...prev.connMap, [key]: { status: 'running' } } } : prev
      ))
      beginConnectivityTest(provider, model.id, runToken, t('正在执行连通性测试…'))

      try {
        const nonChat = isNonChatModel(model)
        const res = await modelTestBridge().workbuddyDesktop?.testModel({
          provider,
          model: model.id,
          prompt: nonChat ? undefined : DEFAULT_PROMPT,
          reasoning: nonChat ? '' : batchTestReasoningFor(model),
          stream: nonChat ? false : params.stream,
          protocol: resolvedModelProtocol(model),
          timeout_secs: params.timeoutSecs,
          test_id: testId,
        }, params.apiKey)

        if (!isBatchRunActive(taskId, runSeq)) break

        const status = Number(res?.status) || 0
        const ok = Boolean(res && !res.error && status >= 200 && status < 300)
        if (ok) {
          const ttftMs = typeof res?.ttfb_ms === 'number' ? Math.round(res.ttfb_ms) : null
          const totalMs = typeof res?.duration_ms === 'number' ? Math.round(res.duration_ms) : null
          const detail = `HTTP ${status}${ttftMs ? ` · TTFT ${ttftMs}ms` : ''}${totalMs ? ` · ${totalMs}ms` : ''}`
          updateModelTestTask<BatchModelTestTask>(taskId, prev => (
            prev.runSeq === runSeq
              ? { ...prev, connMap: { ...prev.connMap, [key]: { status: 'ok', ttftMs, totalMs, httpStatus: status, detail } } }
              : prev
          ))
          finishConnectivityTest(provider, model.id, runToken, { status: 'ok', ttftMs, totalMs, httpStatus: status, summary: detail })
        } else {
          const detail = String(res?.error || (status ? `HTTP ${status}` : t('本机网关未返回有效响应')))
          updateModelTestTask<BatchModelTestTask>(taskId, prev => (
            prev.runSeq === runSeq
              ? { ...prev, connMap: { ...prev.connMap, [key]: { status: 'fail', httpStatus: status || null, detail } } }
              : prev
          ))
          finishConnectivityTest(provider, model.id, runToken, { status: 'fail', httpStatus: status || null, summary: detail })
        }
      } catch (error) {
        if (!isBatchRunActive(taskId, runSeq)) break
        const detail = errorMessage(error)
        updateModelTestTask<BatchModelTestTask>(taskId, prev => (
          prev.runSeq === runSeq
            ? { ...prev, connMap: { ...prev.connMap, [key]: { status: 'fail', detail } } }
            : prev
        ))
        finishConnectivityTest(provider, model.id, runToken, { status: 'fail', summary: detail })
      } finally {
        const latest = getModelTestTask(taskId)
        if (latest?.kind === 'batch') latest.activeTestIds.delete(testId)
      }
    }
  }

  await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
  const latest = getModelTestTask(taskId)
  if (!latest || latest.kind !== 'batch' || latest.runSeq !== runSeq || latest.aborted) return

  let okCount = 0
  let failCount = 0
  for (const model of latest.params.models) {
    const status = latest.connMap[rowKeyOf(model)]?.status
    if (status === 'ok') okCount += 1
    else if (status === 'fail') failCount += 1
  }
  const outcome: ModelTestTaskOutcome = failCount === 0 && okCount > 0
    ? 'ok'
    : okCount === 0 && failCount > 0
      ? 'fail'
      : 'warn'
  const summary = t('通过 {ok} · 失败 {fail}', { ok: okCount, fail: failCount })

  updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'done',
    connRunToken: '',
    finishedAt: Date.now(),
    outcome,
    outcomeSummary: summary,
  }))
  notifyGlobal(
    t('批量测试完成：通过 {ok} 个，失败 {fail} 个', { ok: okCount, fail: failCount }),
    failCount ? 'warn' : 'ok',
  )
}

async function executeBatchFingerprint(
  taskId: string,
  targets: ManageModel[],
  params: BatchModelTestParams,
  runSeq: number,
): Promise<void> {
  const api = modelTestBridge().workbuddyDesktop
  if (!api?.generateFingerprintChallenges || !api?.analyzeFingerprint || !api?.testModel) {
    toast(t('当前环境不支持模型指纹检测接口'), 'err')
    removeModelTestTask(taskId)
    return
  }

  const rounds = Math.max(1, Math.min(3, params.fpRounds || 3))
  const conc = Math.max(1, Math.min(3, params.concurrency || 2))

  const runnable: ManageModel[] = []
  let preSkipped = 0
  const initialStates: Record<string, FpItemState> = {}
  for (const model of targets) {
    const key = rowKeyOf(model)
    const provider = model.provider || ''
    if (params.skipNonChat && isNonChatModel(model)) {
      initialStates[key] = { status: 'skipped', skipReason: t('非对话模型不支持指纹检测，已自动跳过') }
      preSkipped += 1
    } else {
      const blockReason = testBlockReason(provider, model)
      if (blockReason) {
        initialStates[key] = { status: 'skipped', skipReason: blockReason }
        preSkipped += 1
      } else if (!modelApiKeyAllowsTest(params.apiKeyScope, model.id, provider)) {
        initialStates[key] = { status: 'fail', verdict: 'error', summary: t('当前所选 API Key 无权访问该模型') }
        preSkipped += 1
      } else {
        initialStates[key] = { status: 'queued', round: 0, totalRounds: rounds }
        runnable.push(model)
      }
    }
  }

  updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'running',
    aborted: false,
    runSeq,
    startedAt: Date.now(),
    finishedAt: undefined,
    outcome: undefined,
    outcomeSummary: undefined,
    fpMap: { ...prev.fpMap, ...initialStates },
  }))

  if (!runnable.length) {
    updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
      ...prev,
      status: 'done',
      finishedAt: Date.now(),
      outcome: 'warn',
      outcomeSummary: t('已跳过 {n} 个', { n: preSkipped }),
    }))
    toast(t('所选模型均已跳过（{n} 个不可测，请查看每行说明）', { n: preSkipped }), 'err')
    return
  }

  const queue = [...runnable]
  const worker = async () => {
    while (queue.length && isBatchRunActive(taskId, runSeq)) {
      const model = queue.shift()
      if (!model) break
      const key = rowKeyOf(model)
      const provider = model.provider || ''
      const protocol = isNonChatModel(model) ? 'chat_completions' : resolvedModelProtocol(model)

      try {
        const chRes = await api.generateFingerprintChallenges!({ count: rounds })
        if (!isBatchRunActive(taskId, runSeq)) break
        const challenges = chRes?.challenges || []
        if (!challenges.length) throw new Error(t('未能生成指纹探针题目'))

        const outputs: Array<{ text: string; expected_count: number }> = []
        let succeededCount = 0
        let firstErr = ''
        let shortCircuit = false

        for (let i = 0; i < challenges.length; i += 1) {
          if (!isBatchRunActive(taskId, runSeq)) break
          const challenge = challenges[i]
          updateModelTestTask<BatchModelTestTask>(taskId, prev => (
            prev.runSeq === runSeq
              ? { ...prev, fpMap: { ...prev.fpMap, [key]: { status: 'running', round: i + 1, totalRounds: challenges.length } } }
              : prev
          ))
          const testId = newTestId()
          const taskRef = getModelTestTask(taskId)
          if (taskRef?.kind === 'batch') taskRef.activeTestIds.add(testId)
          try {
            const res = await api.testModel({
              provider,
              model: model.id,
              prompt: challenge.prompt,
              stream: params.stream,
              protocol,
              timeout_secs: params.timeoutSecs,
              test_id: testId,
            }, params.apiKey)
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
            const latest = getModelTestTask(taskId)
            if (latest?.kind === 'batch') latest.activeTestIds.delete(testId)
          }
        }

        if (!isBatchRunActive(taskId, runSeq)) break
        if (shortCircuit || succeededCount === 0) {
          throw new Error(firstErr || t('所有探针轮次均未返回有效正文'))
        }

        const analyzeRes = await api.analyzeFingerprint!({
          outputs,
          reference_model: null,
        })
        if (!isBatchRunActive(taskId, runSeq)) break
        if (analyzeRes?.status) {
          setFingerprintBankBuiltAt(analyzeRes.status.built_at)
        }
        const analysis = analyzeRes?.analysis
        if (!analysis) throw new Error(t('本地指纹分析返回为空'))

        const candidates = (analysis.results || []).slice(0, 3).map(c => ({
          model: c.display_name || c.model,
          share: Math.round((c.relative_share || 0) * 100),
        }))
        const topModel = analysis.prediction_name || analysis.prediction || ''

        const latestBefore = getModelTestTask(taskId)
        const bankBuiltAt = analysis.bank_built_at
          || analyzeRes?.status?.built_at
          || (latestBefore?.kind === 'batch' ? latestBefore.bankStatus?.built_at : '')
          || ''

        updateModelTestTask<BatchModelTestTask>(taskId, prev => (
          prev.runSeq === runSeq
            ? {
              ...prev,
              bankStatus: analyzeRes?.status ?? prev.bankStatus,
              fpMap: {
                ...prev.fpMap,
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
              },
            }
            : prev
        ))

        setLastFingerprint(provider, model.id, {
          verdict: analysis.verdict,
          topModel,
          probability: analysis.probability,
          summary: analysis.summary,
          referenceModel: analysis.reference_model ?? null,
          bankBuiltAt,
        })
      } catch (error) {
        if (!isBatchRunActive(taskId, runSeq)) break
        const msg = errorMessage(error)
        updateModelTestTask<BatchModelTestTask>(taskId, prev => (
          prev.runSeq === runSeq
            ? { ...prev, fpMap: { ...prev.fpMap, [key]: { status: 'fail', verdict: 'error', summary: msg } } }
            : prev
        ))
      }
    }
  }

  await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
  const latest = getModelTestTask(taskId)
  if (!latest || latest.kind !== 'batch' || latest.runSeq !== runSeq || latest.aborted) return

  let doneCount = 0
  let failCount = 0
  let warnCount = 0
  for (const model of latest.params.models) {
    const st = latest.fpMap[rowKeyOf(model)]
    if (st?.status === 'fail') failCount += 1
    else if (st?.status === 'done') {
      doneCount += 1
      if (st.verdict === 'mismatch' || st.verdict === 'drift' || st.verdict === 'not_model') warnCount += 1
    }
  }
  const outcome: ModelTestTaskOutcome = failCount > 0 && doneCount === 0
    ? 'fail'
    : (failCount > 0 || warnCount > 0)
      ? 'warn'
      : 'ok'
  const summary = failCount > 0
    ? t('完成 {ok} · 失败 {fail}', { ok: doneCount, fail: failCount })
    : t('完成 {ok} 个模型', { ok: doneCount })

  updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
    ...prev,
    status: 'done',
    finishedAt: Date.now(),
    outcome,
    outcomeSummary: summary,
  }))
  notifyGlobal(t('批量指纹检测完成，结果已回写至模型列表'), outcome === 'fail' ? 'err' : outcome === 'warn' ? 'warn' : 'ok')
}

/** 发起新的批量测试，或在已有批量任务上重试失败/重新全部测试 */
export function startBatchModelTest(
  params: BatchModelTestParams,
  options?: { retryTargets?: ManageModel[]; existingTaskId?: string },
): BatchStartResult {
  const existingTaskId = options?.existingTaskId
  const runningBatch = findRunningBatchTask()
  if (runningBatch && runningBatch.id !== existingTaskId) {
    return {
      ok: false,
      existingTaskId: runningBatch.id,
      reason: t('当前已有批量测试正在后台运行，请等待完成或先中止后再发起新批量任务'),
    }
  }
  if (!existingTaskId && listRunningBatchTasks().length >= MAX_CONCURRENT_BATCH_TASKS) {
    return {
      ok: false,
      reason: t('当前已有批量测试正在后台运行，请等待完成或先中止后再发起新批量任务'),
    }
  }

  const targets = options?.retryTargets?.length ? options.retryTargets : params.models
  if (!targets.length) {
    return { ok: false, reason: t('没有可测试的模型') }
  }

  let taskId = existingTaskId
  let nextSeq = 1
  if (taskId) {
    const existing = getModelTestTask(taskId)
    if (existing && existing.kind === 'batch') {
      nextSeq = existing.runSeq + 1
      updateModelTestTask<BatchModelTestTask>(taskId, prev => ({
        ...prev,
        params,
      }))
    } else {
      taskId = undefined
    }
  }

  if (!taskId) {
    taskId = `batch-${newTestId()}`
    const task: BatchModelTestTask = {
      id: taskId,
      kind: 'batch',
      mode: params.mode,
      status: 'running',
      minimized: false,
      everMinimized: false,
      startedAt: Date.now(),
      params,
      connMap: {},
      fpMap: {},
      bankStatus: null,
      runSeq: nextSeq,
      connRunToken: '',
      activeTestIds: new Set<string>(),
      aborted: false,
    }
    addModelTestTask(task, true)
  }

  if (params.mode === 'connectivity') {
    void executeBatchConnectivity(taskId, targets, params, nextSeq)
  } else {
    void executeBatchFingerprint(taskId, targets, params, nextSeq)
  }
  return { ok: true, taskId }
}
