import { useEffect, useState, useSyncExternalStore } from 'react'
import {
  cancelUsageQuery,
  fetchAccountUsage,
  fetchUsageSnapshot,
  startUsageQuery,
  type DailyBurnSummary,
  type UsageRow,
} from './api'
import { ApiError } from './client'
import { t } from './i18n'
import { serverIdentity } from './servers'
import { store } from './store'
import { mergeUsageQueryRow, usageQueryNoticeOf } from '../../../ui-shared/usage-query-state'
import { usageTaskPending, type UsageQueryTask } from '../../../ui-shared/usage-query-task'

export type MobileUsageBatch = {
  scopeLabel: string
  entries: Record<string, string>
  startedAt: number
  finishedAt: number | null
  dismissed: boolean
}

export type MobileUsageBatchMetrics = {
  total: number
  done: number
  succeeded: number
  failed: number
  cancelled: number
  running: number
  queued: number
  active: boolean
  percent: number
}

export type MobileUsageState = {
  rows: Record<string, UsageRow>
  tasks: Record<string, UsageQueryTask>
  dailyBurn: Record<string, DailyBurnSummary>
  batch: MobileUsageBatch | null
  startingKeys: string[]
  revision: number
}

const POLL_MS = 1_000
const HARD_QUEUE_DEADLINE_MS = 240_000

const listeners = new Set<() => void>()
const startingSet = new Set<string>()
let currentServerKey = ''
let lastResultsRev = ''
let pollTimer: ReturnType<typeof setTimeout> | null = null
let pollBusy = false
let syncInflight: Promise<boolean> | null = null
let onSettledCallback: (() => void) | null = null

let state: MobileUsageState = {
  rows: {},
  tasks: {},
  dailyBurn: {},
  batch: null,
  startingKeys: [],
  revision: 0,
}

function emit(): void {
  state = {
    ...state,
    startingKeys: [...startingSet],
    revision: state.revision + 1,
  }
  for (const fn of listeners) fn()
}

function clearPoll(): void {
  if (pollTimer !== null) {
    clearTimeout(pollTimer)
    pollTimer = null
  }
}

function resetIfServerChanged(): boolean {
  const key = serverIdentity()
  if (key === currentServerKey) return false
  currentServerKey = key
  lastResultsRev = ''
  startingSet.clear()
  clearPoll()
  state = {
    rows: {},
    tasks: {},
    dailyBurn: {},
    batch: null,
    startingKeys: [],
    revision: state.revision + 1,
  }
  for (const fn of listeners) fn()
  return true
}

function hasPendingTasks(tasks: Record<string, UsageQueryTask>): boolean {
  return Object.values(tasks).some(task => usageTaskPending(task))
}

function schedulePoll(): void {
  if (pollTimer !== null || pollBusy || !hasPendingTasks(state.tasks)) return
  pollTimer = setTimeout(async () => {
    pollTimer = null
    if (!hasPendingTasks(state.tasks)) return
    const key = serverIdentity()
    if (!key) return
    pollBusy = true
    try {
      await syncUsageSnapshot()
    } finally {
      pollBusy = false
    }
    if (serverIdentity() !== key) return
    // 兜底处理超期未收尾的任务，避免界面永远卡在查询中
    const now = Date.now()
    let timedOut = false
    const nextTasks = { ...state.tasks }
    for (const [id, task] of Object.entries(nextTasks)) {
      if (!usageTaskPending(task)) continue
      const hardDeadline = typeof task.deadlineAt === 'number' && Number.isFinite(task.deadlineAt)
        ? task.deadlineAt + 15_000
        : task.startedAt + HARD_QUEUE_DEADLINE_MS
      if (now > hardDeadline) {
        nextTasks[id] = { ...task, status: 'timeout' }
        timedOut = true
        void cancelUsageQuery(id, task.requestId).catch(() => {})
      }
    }
    if (timedOut) {
      state = { ...state, tasks: nextTasks }
      updateBatchFinishedState()
      emit()
    }
    if (hasPendingTasks(state.tasks)) {
      schedulePoll()
    }
  }, POLL_MS)
}

function updateBatchFinishedState(): void {
  if (!state.batch || state.batch.finishedAt !== null) return
  const stillActive = Object.entries(state.batch.entries).some(([id, reqId]) => {
    const task = state.tasks[id]
    return task?.requestId === reqId && usageTaskPending(task)
  })
  if (!stillActive) {
    state = {
      ...state,
      batch: { ...state.batch, finishedAt: Date.now() },
    }
  }
}

function applyTasks(incoming: UsageQueryTask[] | undefined): boolean {
  if (!Array.isArray(incoming) || incoming.length === 0) return false
  const nextTasks = { ...state.tasks }
  let changed = false
  for (const task of incoming) {
    if (!task?.id || !task.requestId || !Number.isFinite(task.startedAt)) continue
    const prev = nextTasks[task.id]
    if (
      prev && (
        prev.startedAt > task.startedAt
        || (prev.requestId === task.requestId && !usageTaskPending(prev) && usageTaskPending(task))
        || (prev.requestId === task.requestId && prev.status === 'running' && task.status === 'queued')
        || (prev.requestId === task.requestId && prev.status === 'config_changed')
      )
    ) {
      continue
    }
    if (
      prev?.requestId === task.requestId
      && prev.status === task.status
      && prev.runningAt === task.runningAt
      && prev.deadlineAt === task.deadlineAt
      && prev.error === task.error
      && prev.code === task.code
    ) {
      continue
    }
    nextTasks[task.id] = task
    changed = true
  }
  if (changed) {
    const wasPending = hasPendingTasks(state.tasks)
    state = { ...state, tasks: nextTasks }
    updateBatchFinishedState()
    const nowPending = hasPendingTasks(state.tasks)
    if (wasPending && !nowPending) {
      clearPoll()
      onSettledCallback?.()
    } else if (nowPending) {
      schedulePoll()
    }
  }
  return changed
}

export function setUsageSettledHandler(handler: (() => void) | null): void {
  onSettledCallback = handler
}

export function computeBatchMetrics(
  batch: MobileUsageBatch | null,
  tasks: Record<string, UsageQueryTask>,
  rows: Record<string, UsageRow>,
): MobileUsageBatchMetrics | null {
  if (!batch || batch.dismissed) return null
  const entries = Object.entries(batch.entries)
  if (!entries.length) return null
  let succeeded = 0
  let failed = 0
  let cancelled = 0
  let running = 0
  let queued = 0
  for (const [id, requestId] of entries) {
    const task = tasks[id]
    const row = rows[id]
    const isNotice = Boolean(row?.requestId === requestId && row.error && usageQueryNoticeOf(row.code, t))
    if (task && task.requestId === requestId) {
      if (task.status === 'running') running++
      else if (task.status === 'queued') queued++
      else if (task.status === 'success' || (task.status === 'failed' && isNotice)) succeeded++
      else if (task.status === 'failed' || task.status === 'timeout') failed++
      else cancelled++
    } else if (row?.requestId === requestId) {
      if (row.error && !isNotice) failed++
      else succeeded++
    } else if (task && usageTaskPending(task)) {
      if (task.status === 'running') running++
      else queued++
    } else {
      cancelled++
    }
  }
  const total = entries.length
  const done = succeeded + failed + cancelled
  const active = running + queued > 0
  const percent = total > 0 ? Math.round((done / total) * 100) : 0
  return { total, done, succeeded, failed, cancelled, running, queued, active, percent }
}

export function queuePositionOf(id: string, tasks: Record<string, UsageQueryTask>): number | null {
  const target = tasks[id]
  if (!target || target.status !== 'queued') return null
  let ahead = 0
  for (const [otherId, task] of Object.entries(tasks)) {
    if (otherId === id || task.status !== 'queued') continue
    if (task.startedAt < target.startedAt || (task.startedAt === target.startedAt && otherId < id)) {
      ahead++
    }
  }
  return ahead + 1
}

export function syncUsageSnapshot(options?: { signal?: AbortSignal; forceFull?: boolean }): Promise<boolean> {
  resetIfServerChanged()
  const key = serverIdentity()
  if (!key) return Promise.resolve(false)
  if (syncInflight && !options?.forceFull) return syncInflight

  const rev = options?.forceFull ? undefined : (lastResultsRev || undefined)
  const req = fetchUsageSnapshot(options?.signal, undefined, rev ? { resultsRev: rev } : undefined)
    .then(snap => {
      if (serverIdentity() !== key) return false
      let changed = false

      if (snap.resultsUnchanged !== true && Array.isArray(snap.results)) {
        const nextRows: Record<string, UsageRow> = {}
        for (const raw of snap.results) {
          if (!raw?.id) continue
          const merged = mergeUsageQueryRow(raw, state.rows[raw.id]) as UsageRow
          nextRows[raw.id] = merged
        }
        state = { ...state, rows: nextRows }
        changed = true
      }

      if (typeof snap.resultsRev === 'string' && snap.resultsRev) {
        lastResultsRev = snap.resultsRev
      }

      if (snap.dailyBurn && typeof snap.dailyBurn === 'object') {
        state = { ...state, dailyBurn: snap.dailyBurn }
        changed = true
      }

      const tasksChanged = applyTasks(snap.queries)
      if (changed || tasksChanged) emit()
      return changed || tasksChanged
    })
    .catch(() => false)
    .finally(() => {
      if (syncInflight === req) syncInflight = null
    })

  syncInflight = req
  return req
}

export async function querySingleAccountUsage(id: string): Promise<void> {
  resetIfServerChanged()
  const key = `single:${id}`
  if (startingSet.has(key)) return
  startingSet.add(key)
  emit()
  const serverKey = serverIdentity()
  try {
    const res = await startUsageQuery(id, true)
    if (serverIdentity() !== serverKey) return
    if (Array.isArray(res?.queries) && res.queries.length > 0) {
      applyTasks(res.queries)
      emit()
      void syncUsageSnapshot()
      return
    }
    store.toast(t('未发起额度查询，请确认账号已配置查询能力'), 'info')
  } catch (err) {
    // 兼容旧版网关：缺少 /usage/start 时自动退回同步查询接口
    if (err instanceof ApiError && (err.status === 404 || err.status === 405)) {
      try {
        const legacy = await fetchAccountUsage(id)
        if (serverIdentity() !== serverKey) return
        const row = legacy.results?.[0]
        if (row?.id) {
          const merged = mergeUsageQueryRow(row, state.rows[row.id]) as UsageRow
          state = { ...state, rows: { ...state.rows, [row.id]: merged } }
          emit()
          onSettledCallback?.()
          if (merged.error) {
            store.toast(merged.error, 'danger')
          } else {
            store.toast(t('已更新额度信息'), 'success')
          }
          return
        }
      } catch (legacyErr) {
        store.toast(legacyErr instanceof Error ? legacyErr.message : t('查询额度失败'), 'danger')
        return
      }
    }
    store.toast(err instanceof Error ? err.message : t('查询额度失败'), 'danger')
  } finally {
    startingSet.delete(key)
    emit()
  }
}

export async function queryBatchUsage(
  target: string[] | undefined,
  scopeLabel: string,
): Promise<void> {
  resetIfServerChanged()
  const startKey = target ? `batch:${scopeLabel}` : 'batch:*'
  if (startingSet.has(startKey)) return
  startingSet.add(startKey)
  emit()
  const serverKey = serverIdentity()
  try {
    const res = await startUsageQuery(target, true)
    if (serverIdentity() !== serverKey) return
    const queries = Array.isArray(res?.queries) ? res.queries : []
    if (!queries.length) {
      store.toast(t('暂无可查询额度的账号'), 'info')
      return
    }
    const entries: Record<string, string> = {}
    for (const q of queries) {
      if (q.id && q.requestId) entries[q.id] = q.requestId
    }
    state = {
      ...state,
      batch: {
        scopeLabel,
        entries,
        startedAt: Date.now(),
        finishedAt: null,
        dismissed: false,
      },
    }
    applyTasks(queries)
    emit()
    void syncUsageSnapshot()
  } catch (err) {
    store.toast(err instanceof Error ? err.message : t('批量查询额度失败'), 'danger')
  } finally {
    startingSet.delete(startKey)
    emit()
  }
}

export async function cancelAccountUsage(id: string): Promise<void> {
  const task = state.tasks[id]
  if (!task || !usageTaskPending(task)) return
  try {
    await cancelUsageQuery(id, task.requestId)
    state = {
      ...state,
      tasks: { ...state.tasks, [id]: { ...task, status: 'cancelled' } },
    }
    updateBatchFinishedState()
    emit()
    void syncUsageSnapshot()
  } catch {
    void syncUsageSnapshot()
  }
}

export async function cancelAllUsageQueries(): Promise<void> {
  const pending = Object.values(state.tasks).filter(task => usageTaskPending(task))
  if (!pending.length) return
  await Promise.allSettled(pending.map(task => cancelUsageQuery(task.id, task.requestId)))
  const nextTasks = { ...state.tasks }
  for (const task of pending) {
    if (nextTasks[task.id]?.requestId === task.requestId) {
      nextTasks[task.id] = { ...task, status: 'cancelled' }
    }
  }
  state = { ...state, tasks: nextTasks }
  updateBatchFinishedState()
  clearPoll()
  emit()
  void syncUsageSnapshot()
}

export function dismissUsageBatch(): void {
  if (!state.batch) return
  state = { ...state, batch: { ...state.batch, dismissed: true } }
  emit()
}

export function failedBatchAccountIds(): string[] {
  const out: string[] = []
  const batch = state.batch
  if (batch) {
    for (const [id, reqId] of Object.entries(batch.entries)) {
      const task = state.tasks[id]
      const row = state.rows[id]
      const isNotice = Boolean(row?.requestId === reqId && row.error && usageQueryNoticeOf(row.code, t))
      if (
        (task?.requestId === reqId && (task.status === 'failed' || task.status === 'timeout') && !isNotice)
        || (row?.requestId === reqId && row.error && !isNotice)
      ) {
        out.push(id)
      }
    }
  }
  if (out.length) return out
  for (const [id, row] of Object.entries(state.rows)) {
    if (row.error && !usageQueryNoticeOf(row.code, t)) out.push(id)
  }
  return out
}

export function useUsageStore(): MobileUsageState {
  return useSyncExternalStore(
    fn => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    () => state,
  )
}

/** 轻量级动态时钟：仅在存在活跃倒计时或进行中任务时按需跳动，空闲时不空转。 */
export function useUsageClock(active: boolean, intervalMs = 1_000): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (!active) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), intervalMs)
    return () => window.clearInterval(timer)
  }, [active, intervalMs])
  return now
}
