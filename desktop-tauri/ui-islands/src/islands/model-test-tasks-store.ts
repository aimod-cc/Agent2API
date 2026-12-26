import * as React from 'react'
import { t } from '../i18n'
import type { ManageModel } from './models-custom-source'
import type { ModelTestSlot } from './model-test-result'
import type { ModelFingerprintSlot } from './model-fingerprint-result'
import type { FingerprintBankStatus } from './model-fingerprint-store'
import type { ConnItemState, FpItemState } from './models/models-batch-test-helpers'
import type { ModelApiKeyScope } from '../../../ui-shared/model-api-key'

export type ModelTestTaskKind = 'single' | 'batch'
export type ModelTestTaskMode = 'connectivity' | 'fingerprint'
export type ModelTestTaskStatus = 'running' | 'done'
export type ModelTestTaskOutcome = 'ok' | 'warn' | 'fail' | 'neutral'

export const MAX_CONCURRENT_SINGLE_TASKS = 5
export const MAX_CONCURRENT_BATCH_TASKS = 1

export type SingleModelTestAccountInput = {
  accountId: string
  label: string
  position: number
}

export type SingleModelTestParams = {
  provider: string
  modelId: string
  providerLabel: string
  mode: ModelTestTaskMode
  isImage: boolean
  isImageEdit: boolean
  isNonChat: boolean
  protocol: string
  proxy: string
  prompt: string
  systemPrompt: string
  reasoning: string
  stream: boolean
  imageSize: string
  refImages: string[]
  timeoutSecs: number
  probeRounds: number
  referenceModel: string | null
  apiKey: string
  accounts: SingleModelTestAccountInput[]
}

export type SingleModelTestTask = {
  id: string
  kind: 'single'
  mode: ModelTestTaskMode
  modelKey: string
  provider: string
  modelId: string
  providerLabel: string
  status: ModelTestTaskStatus
  minimized: boolean
  everMinimized: boolean
  startedAt: number
  finishedAt?: number
  outcome?: ModelTestTaskOutcome
  outcomeSummary?: string
  params: SingleModelTestParams
  slots: ModelTestSlot[]
  fpSlots: ModelFingerprintSlot[]
  bankStatus: FingerprintBankStatus | null
  runSeq: number
  connRunToken: string
}

export type BatchModelTestParams = {
  mode: ModelTestTaskMode
  models: ManageModel[]
  apiKeyId: string
  apiKey: string
  apiKeyScope: ModelApiKeyScope
  concurrency: number
  timeoutSecs: number
  stream: boolean
  fpRounds: number
  skipNonChat: boolean
}

export type BatchModelTestTask = {
  id: string
  kind: 'batch'
  mode: ModelTestTaskMode
  status: ModelTestTaskStatus
  minimized: boolean
  everMinimized: boolean
  startedAt: number
  finishedAt?: number
  outcome?: ModelTestTaskOutcome
  outcomeSummary?: string
  params: BatchModelTestParams
  connMap: Record<string, ConnItemState>
  fpMap: Record<string, FpItemState>
  bankStatus: FingerprintBankStatus | null
  runSeq: number
  connRunToken: string
  activeTestIds: Set<string>
  aborted: boolean
}

export type ModelTestTask = SingleModelTestTask | BatchModelTestTask

export type TaskProgressSummary = {
  done: number
  total: number
  pct: number
  unit: 'account' | 'round' | 'model'
  runningText: string
}

export type ModelFingerprintRunningHint = {
  taskId: string
  kind: ModelTestTaskKind
  label: string
  detail: string
}

type AbortTaskHandler = (
  taskId: string,
  options?: { removeAfterAbort?: boolean; quiet?: boolean },
) => void

export type ModelTestTasksSnapshot = {
  tasks: readonly ModelTestTask[]
  focusedTaskId: string | null
  revision: number
}

let tasks: ModelTestTask[] = []
let focusedTaskId: string | null = null
let revision = 0
let snapshot: ModelTestTasksSnapshot = { tasks, focusedTaskId, revision }
let abortHandler: AbortTaskHandler | null = null
const listeners = new Set<() => void>()

export function modelTaskKey(provider: string, modelId: string): string {
  return `${provider || ''}\u0001${modelId}`
}

function batchModelKey(model: ManageModel): string {
  return `${model.provider || ''}:${model.id}`
}

function publish(): void {
  revision += 1
  snapshot = { tasks, focusedTaskId, revision }
  for (const listener of listeners) listener()
}

export function subscribeModelTestTasks(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function getModelTestTasksSnapshot(): ModelTestTasksSnapshot {
  return snapshot
}

export function useModelTestTasksSnapshot(): ModelTestTasksSnapshot {
  return React.useSyncExternalStore(
    subscribeModelTestTasks,
    getModelTestTasksSnapshot,
    getModelTestTasksSnapshot,
  )
}

export function registerModelTestAbortHandler(handler: AbortTaskHandler): void {
  abortHandler = handler
}

export function requestAbortModelTestTask(
  taskId: string,
  options?: { removeAfterAbort?: boolean; quiet?: boolean },
): void {
  if (abortHandler) {
    abortHandler(taskId, options)
    return
  }
  removeModelTestTask(taskId)
}

export function getModelTestTask(taskId: string): ModelTestTask | undefined {
  return tasks.find(item => item.id === taskId)
}

export function getFocusedModelTestTask(): ModelTestTask | undefined {
  if (!focusedTaskId) return undefined
  return tasks.find(item => item.id === focusedTaskId)
}

export function listRunningSingleTasks(): SingleModelTestTask[] {
  return tasks.filter((item): item is SingleModelTestTask => item.kind === 'single' && item.status === 'running')
}

export function listRunningBatchTasks(): BatchModelTestTask[] {
  return tasks.filter((item): item is BatchModelTestTask => item.kind === 'batch' && item.status === 'running')
}

/** 查找同一模型正在运行中的单模型任务（不区分模式，保证同模型互斥防重复） */
export function findRunningSingleTaskForModel(
  provider: string,
  modelId: string,
): SingleModelTestTask | undefined {
  const key = modelTaskKey(provider, modelId)
  return tasks.find(
    (item): item is SingleModelTestTask =>
      item.kind === 'single' && item.modelKey === key && item.status === 'running',
  )
}

/** 查找同一模型在后台等待查看的已完成单模型任务（可选限定模式） */
export function findCompletedSingleTaskForModel(
  provider: string,
  modelId: string,
  mode?: ModelTestTaskMode,
): SingleModelTestTask | undefined {
  const key = modelTaskKey(provider, modelId)
  return tasks.find(
    (item): item is SingleModelTestTask =>
      item.kind === 'single'
      && item.modelKey === key
      && item.status === 'done'
      && item.minimized
      && (!mode || item.mode === mode),
  )
}

export function findRunningBatchTask(): BatchModelTestTask | undefined {
  return tasks.find(
    (item): item is BatchModelTestTask => item.kind === 'batch' && item.status === 'running',
  )
}

export function findCompletedBatchTask(mode?: ModelTestTaskMode): BatchModelTestTask | undefined {
  return tasks.find(
    (item): item is BatchModelTestTask =>
      item.kind === 'batch'
      && item.status === 'done'
      && item.minimized
      && (!mode || item.mode === mode),
  )
}

/** 新增任务并设为当前前台焦点（若已有前台聚焦任务，则将其安全最小化至后台，不中止） */
export function addModelTestTask(task: ModelTestTask, focus = true): void {
  let next = tasks
  if (focus && focusedTaskId) {
    next = next.map(item => (
      item.id === focusedTaskId
        ? { ...item, minimized: true, everMinimized: true }
        : item
    ))
  }
  if (task.kind === 'single') {
    // 同一模型若残留旧的已完成后台条目，直接替换掉，保持一个模型至多一条记录
    next = next.filter(item => !(item.kind === 'single' && item.modelKey === task.modelKey && item.status === 'done'))
  } else {
    // 若残留旧的已完成批量条目，直接替换掉
    next = next.filter(item => !(item.kind === 'batch' && item.status === 'done'))
  }
  tasks = [task, ...next]
  if (focus) {
    focusedTaskId = task.id
  }
  publish()
}

export function updateModelTestTask<T extends ModelTestTask>(
  taskId: string,
  updater: (prev: T) => T,
): T | undefined {
  let updated: T | undefined
  let changed = false
  const next = tasks.map(item => {
    if (item.id !== taskId) return item
    updated = updater(item as T)
    changed = true
    return updated
  })
  if (!changed) return undefined
  tasks = next
  publish()
  return updated
}

/** 最小化指定任务至顶栏后台继续运行（不中止） */
export function minimizeModelTestTask(taskId: string): void {
  let changed = false
  const next = tasks.map(item => {
    if (item.id !== taskId) return item
    if (item.minimized && item.everMinimized) return item
    changed = true
    return { ...item, minimized: true, everMinimized: true }
  })
  if (focusedTaskId === taskId) {
    focusedTaskId = null
    changed = true
  }
  if (!changed) return
  tasks = next
  publish()
}

/** 将指定任务还原到前台弹窗；若之前已有其他聚焦任务，将其安全最小化而非中止 */
export function focusModelTestTask(taskId: string): boolean {
  const exists = tasks.some(item => item.id === taskId)
  if (!exists) return false
  const prevFocused = focusedTaskId
  tasks = tasks.map(item => {
    if (item.id === taskId) {
      return item.minimized ? { ...item, minimized: false } : item
    }
    if (prevFocused && item.id === prevFocused) {
      return { ...item, minimized: true, everMinimized: true }
    }
    return item
  })
  focusedTaskId = taskId
  publish()
  return true
}

/** 移除已完成或已中止的任务，并在其为当前焦点时释放焦点 */
export function removeModelTestTask(taskId: string): void {
  const next = tasks.filter(item => item.id !== taskId)
  const focusCleared = focusedTaskId === taskId
  if (next.length === tasks.length && !focusCleared) return
  tasks = next
  if (focusCleared) focusedTaskId = null
  publish()
}

/** 仅清空所有处于后台已完成状态的任务 */
export function clearCompletedMinimizedTasks(): void {
  const next = tasks.filter(item => !(item.status === 'done' && item.minimized))
  if (next.length === tasks.length) return
  tasks = next
  publish()
}

/** 仅供单元测试复位全局状态 */
export function resetModelTestTasksForTest(): void {
  tasks = []
  focusedTaskId = null
  publish()
}

/** 计算单个任务的统一进度（用于顶栏胶囊与任务清单浮层） */
export function computeTaskProgress(task: ModelTestTask): TaskProgressSummary {
  if (task.kind === 'single') {
    if (task.mode === 'fingerprint') {
      const totalAccounts = task.fpSlots.length
      if (totalAccounts === 1) {
        const slot = task.fpSlots[0]
        const totalRounds = Math.max(1, slot.totalRounds || task.params.probeRounds || 3)
        const doneRounds = slot.state === 'done' && !slot.supplementing
          ? totalRounds
          : Math.min(totalRounds, slot.completedRounds)
        const pct = slot.state === 'done' && !slot.supplementing
          ? 100
          : Math.min(95, Math.max(8, Math.round(((doneRounds + 0.3) / (totalRounds + 0.5)) * 100)))
        return {
          done: doneRounds,
          total: totalRounds,
          pct,
          unit: 'round',
          runningText: slot.supplementing
            ? t('补测中…')
            : t('{done}/{total} 轮', { done: doneRounds, total: totalRounds }),
        }
      }
      const doneAccounts = task.fpSlots.filter(s => s.state === 'done' && !s.supplementing).length
      const roundRatio = totalAccounts > 0
        ? task.fpSlots.reduce((sum, s) => {
          if (s.state === 'done' && !s.supplementing) return sum + 1
          const tr = Math.max(1, s.totalRounds || 3)
          return sum + Math.min(0.92, (s.completedRounds + 0.25) / (tr + 0.5))
        }, 0) / totalAccounts
        : 0
      const pct = task.status === 'done' ? 100 : Math.min(96, Math.max(8, Math.round(roundRatio * 100)))
      return {
        done: doneAccounts,
        total: totalAccounts,
        pct,
        unit: 'account',
        runningText: t('{done}/{total} 账号', { done: doneAccounts, total: totalAccounts }),
      }
    }

    const total = task.slots.length
    const done = task.slots.filter(s => s.state === 'done').length
    const pct = total > 0
      ? (task.status === 'done' ? 100 : Math.max(10, Math.round((done / total) * 100)))
      : 0
    return {
      done,
      total,
      pct,
      unit: 'account',
      runningText: total > 1
        ? t('{done}/{total} 账号', { done, total })
        : t('测试中…'),
    }
  }

  const total = task.params.models.length
  let done = 0
  if (task.mode === 'connectivity') {
    for (const model of task.params.models) {
      const status = task.connMap[batchModelKey(model)]?.status
      if (status === 'ok' || status === 'fail' || status === 'skipped') done += 1
    }
  } else {
    for (const model of task.params.models) {
      const status = task.fpMap[batchModelKey(model)]?.status
      if (status === 'done' || status === 'fail' || status === 'skipped') done += 1
    }
  }
  const pct = total > 0
    ? (task.status === 'done' ? 100 : Math.max(6, Math.round((done / total) * 100)))
    : 0
  return {
    done,
    total,
    pct,
    unit: 'model',
    runningText: t('{done}/{total} 模型', { done, total }),
  }
}

/**
 * 查询某模型当前是否处于指纹检测进行中（含单模型指纹检测与批量指纹检测队列/执行中），
 * 供模型列表「行为指纹」列展示实时进度并一键拉起对应弹窗。
 */
export function getModelFingerprintRunningHint(
  provider: string,
  modelId: string,
): ModelFingerprintRunningHint | null {
  const key = modelTaskKey(provider, modelId)
  for (const task of tasks) {
    if (task.status !== 'running' || task.mode !== 'fingerprint') continue
    if (task.kind === 'single' && task.modelKey === key) {
      const progress = computeTaskProgress(task)
      return {
        taskId: task.id,
        kind: 'single',
        label: progress.unit === 'account' && progress.total > 1
          ? `${t('检测中')} ${progress.done}/${progress.total}`
          : progress.unit === 'round'
            ? `${t('检测中')} ${progress.done}/${progress.total}`
            : t('检测中'),
        detail: t('指纹检测正在进行（{progress}），点击查看详情', { progress: progress.runningText }),
      }
    }
    if (task.kind === 'batch') {
      const state = task.fpMap[`${provider || ''}:${modelId}`]
      if (state && (state.status === 'running' || state.status === 'queued')) {
        const label = state.status === 'queued'
          ? t('排队中')
          : state.round && state.totalRounds
            ? `${t('检测中')} ${state.round}/${state.totalRounds}`
            : t('检测中')
        return {
          taskId: task.id,
          kind: 'batch',
          label,
          detail: state.status === 'queued'
            ? t('批量指纹检测排队中，点击查看进度')
            : t('批量指纹检测中（第 {cur}/{total} 轮），点击查看进度', {
              cur: state.round || 1,
              total: state.totalRounds || task.params.fpRounds || 3,
            }),
        }
      }
    }
  }
  return null
}

export function useModelFingerprintRunning(
  provider: string,
  modelId: string,
): ModelFingerprintRunningHint | null {
  useModelTestTasksSnapshot()
  return getModelFingerprintRunningHint(provider, modelId)
}
