import { t } from '../i18n'
import { errorMessage, shared, toast } from './accounts-shared'
import { getStore, patch, type UsageBatchTracker } from './accounts-store'
import { markUsageStale, recordUsageCancelled, usageRowOf } from './accounts-usage-cache'
import { accountEventsConnected } from './accounts-live-state'
import {
  USAGE_QUERY_POLL_MS, usageQueryDeadline, usageTaskPending,
  type UsageQueryTask, type UsageQueryStart,
} from '../../../ui-shared/usage-query-task'
import type { UsageQueryRow } from '../../../ui-shared/usage-query-state'

let sync: (() => Promise<boolean>) | undefined
let timer: ReturnType<typeof setTimeout> | undefined
let pollBusy = false
let batch: UsageBatchTracker | null = null
let sequence = 0
let revision = 0
export const usageTaskRevision = (): number => revision
const starts = new Map<string, number>()
const waits = new Map<string, Array<{ resolve: (row: UsageQueryRow | null) => void; timer: ReturnType<typeof setTimeout> }>>()

export function installUsageTaskSync(callback: () => Promise<boolean>): void { sync = callback }

export function usageQueuePositionOf(id: string): number | null {
  const tasks = getStore().usageTasks
  const target = tasks.get(id)
  if (!target || target.status !== 'queued') return null
  let ahead = 0
  for (const [otherId, task] of tasks) {
    if (otherId === id || task.status !== 'queued') continue
    if (task.startedAt < target.startedAt || (task.startedAt === target.startedAt && otherId < id)) ahead++
  }
  return ahead + 1
}

export function dismissUsageBatch(): void {
  if (!batch) return
  batch = { ...batch, dismissed: true }
  patch({ usageBatch: batch })
}

function batchHasPending(tracker: UsageBatchTracker | null, tasks: ReadonlyMap<string, UsageQueryTask>): boolean {
  if (!tracker) return false
  for (const [id, requestId] of tracker.entries) {
    const task = tasks.get(id)
    if (task?.requestId === requestId && usageTaskPending(task)) return true
  }
  return false
}

function isAccountsPageVisible(): boolean {
  return !document.hidden && shared().wbApp?.currentPage === 'accounts'
}

function clearPollTimer(): void {
  if (!timer) return
  clearTimeout(timer)
  timer = undefined
}

export function refreshUsageTaskPolling(syncIfInflight = false): void {
  if (!isAccountsPageVisible()) {
    clearPollTimer()
    return
  }
  if (!getStore().usageInflight.size) return
  if (syncIfInflight && sync && !pollBusy) {
    pollBusy = true
    void usageQueryDeadline(sync(), 20_000)
      .catch(() => { /* 保留已知查询状态。 */ })
      .finally(() => {
        pollBusy = false
        schedule()
      })
    return
  }
  schedule()
}

function schedule(): void {
  if (!isAccountsPageVisible()) {
    clearPollTimer()
    return
  }
  if (timer || pollBusy || !sync || !getStore().usageInflight.size) return
  timer = setTimeout(async () => {
    timer = undefined
    if (!isAccountsPageVisible()) return
    pollBusy = true
    try {
      if (isAccountsPageVisible() && !accountEventsConnected()) await usageQueryDeadline(sync!(), 20_000)
    } catch { /* 保留已知查询状态。 */ }
    if (!isAccountsPageVisible()) {
      pollBusy = false
      return
    }
    const tasks = new Map(getStore().usageTasks)
    let changed = false
    const now = Date.now()
    for (const [id, task] of tasks) {
      if (!usageTaskPending(task)) continue
      // queued 任务的 deadlineAt 为 null，按排队上限 240s 兜底，绝不把 null 当 0 误判超时
      const hardDeadline = typeof task.deadlineAt === 'number' && Number.isFinite(task.deadlineAt)
        ? task.deadlineAt + 15_000
        : task.startedAt + 240_000
      if (now > hardDeadline) {
        tasks.set(id, { ...task, status: 'timeout' })
        changed = true
        void shared().workbuddyDesktop?.cancelBalanceQuery?.(id, task.requestId).catch(() => {})
      }
    }
    if (changed) { revision++; publish(tasks) }
    pollBusy = false
    schedule()
  }, accountEventsConnected() ? 1000 : Math.max(5000, USAGE_QUERY_POLL_MS))
}

function settle(requestId: string, row: UsageQueryRow | null): void {
  const waiters = waits.get(requestId)
  if (!waiters) return
  waits.delete(requestId)
  for (const waiter of waiters) { clearTimeout(waiter.timer); waiter.resolve(row) }
}

function publish(tasks: Map<string, UsageQueryTask>): void {
  const previous = getStore().usageTasks
  for (const [id, task] of tasks) {
    const before = previous.get(id)
    if (before && before.requestId !== task.requestId) settle(before.requestId, null)
    if (!usageTaskPending(task)) {
      const row = usageRowOf(id)
      settle(task.requestId, row?.requestId === task.requestId ? row : null)
    }
  }
  const inflight = new Set([...tasks].filter(([, task]) => usageTaskPending(task)).map(([id]) => id))
  const usageBusy = batchHasPending(batch, tasks)
  if (batch && !usageBusy && batch.finishedAt === null) {
    batch = { ...batch, finishedAt: Date.now() }
  }
  patch({ usageTasks: tasks, usageInflight: inflight, usageBusy, usageBatch: batch ? { ...batch } : null })
  schedule()
}

export function applyUsageTasks(incoming?: UsageQueryTask[]): void {
  if (!Array.isArray(incoming)) return
  const tasks = new Map(getStore().usageTasks)
  let changed = false
  for (const task of incoming) {
    if (!task?.id || !task.requestId || !Number.isFinite(task.startedAt)) continue
    if (task.deadlineAt !== null && task.deadlineAt !== undefined && !Number.isFinite(task.deadlineAt)) continue
    const current = tasks.get(task.id)
    if (current && (current.startedAt > task.startedAt
      || current.requestId === task.requestId && !usageTaskPending(current) && usageTaskPending(task)
      || current.requestId === task.requestId && current.status === 'running' && task.status === 'queued'
      || current.requestId === task.requestId && current.status === 'config_changed')) continue
    if (current?.requestId === task.requestId && current.status === task.status
      && current.manual === task.manual
      && current.runningAt === task.runningAt
      && current.deadlineAt === task.deadlineAt && current.error === task.error
      && current.code === task.code && JSON.stringify(current.diagnostics) === JSON.stringify(task.diagnostics)) {
      if (!usageTaskPending(task)) {
        const row = usageRowOf(task.id)
        settle(task.requestId, row?.requestId === task.requestId ? row : null)
      }
      continue
    }
    tasks.set(task.id, task)
    changed = true
  }
  if (changed) publish(tasks)
}

export async function startUsageTasks(
  target?: string | string[],
  replace = true,
  batchScopeLabel?: string,
): Promise<UsageQueryStart | null> {
  const isList = Array.isArray(target)
  const key = isList ? `batch:${batchScopeLabel || target.length}` : (target || '*')
  if (starts.has(key)) return null
  const api = shared().workbuddyDesktop
  if (!api?.startBalanceQuery) throw new Error(t('余额查询接口不可用，请更新网关后重试'))
  const start = ++sequence
  starts.set(key, start)
  patch({ usageStarting: new Set(starts.keys()) })
  try {
    const data = await usageQueryDeadline(api.startBalanceQuery(target, replace))
    if (starts.get(key) !== start) return null
    const singleId = !isList ? target : undefined
    if (!Array.isArray(data?.queries) || (singleId && !data.queries.some(task => task.id === singleId))) {
      throw new Error(t('余额查询接口返回异常'))
    }
    revision++
    const trackAsBatch = !singleId && (Boolean(batchScopeLabel) || !isList || data.queries.length > 1)
    if (trackAsBatch && data.queries.length > 0) {
      batch = {
        scopeLabel: batchScopeLabel || t('全部'),
        entries: new Map(data.queries.map(task => [task.id, task.requestId])),
        startedAt: Date.now(),
        finishedAt: null,
        dismissed: false,
      }
    }
    applyUsageTasks(data.queries)
    if (trackAsBatch) publish(new Map(getStore().usageTasks))
    if (sync && isAccountsPageVisible()) void sync()
    return data
  } finally {
    if (starts.get(key) === start) starts.delete(key)
    patch({ usageStarting: new Set(starts.keys()) })
  }
}

export function waitUsageTask(task: UsageQueryTask): Promise<UsageQueryRow | null> {
  const current = getStore().usageTasks.get(task.id)
  if (!current || current.requestId !== task.requestId) return Promise.resolve(null)
  if (!usageTaskPending(current)) {
    const row = usageRowOf(task.id)
    if (row?.requestId === task.requestId) return Promise.resolve(row)
    if (!['success', 'failed', 'timeout'].includes(current.status) || !sync) return Promise.resolve(null)
    return sync().then(async () => {
      if (usageRowOf(task.id)?.requestId !== task.requestId) await sync!()
      const latest = usageRowOf(task.id)
      return getStore().usageTasks.get(task.id)?.requestId === task.requestId && latest?.requestId === task.requestId ? latest : null
    })
  }
  return new Promise(resolve => {
    const executionBudget = current.status === 'queued' ? 180_000 : 0
    const baseDeadline = typeof current.deadlineAt === 'number' && Number.isFinite(current.deadlineAt)
      ? current.deadlineAt
      : Date.now() + 60_000
    const budget = Math.max(1000, Math.min(495_000, baseDeadline - Date.now() + executionBudget + 15_000))
    const timer = setTimeout(() => settle(task.requestId, null), budget)
    waits.set(task.requestId, [...(waits.get(task.requestId) || []), { resolve, timer }])
  })
}

export async function cancelUsageQuery(id: string): Promise<void> {
  const task = getStore().usageTasks.get(id)
  if (!task || !usageTaskPending(task)) return
  try {
    const result = await usageQueryDeadline(shared().workbuddyDesktop!.cancelBalanceQuery(id, task.requestId))
    if (getStore().usageTasks.get(id)?.requestId !== task.requestId) return
    if (result.cancelled) {
      revision++
      recordUsageCancelled(id, task.requestId)
      applyUsageTasks([{ ...task, status: 'cancelled' }])
    } else if (sync) void sync()
  } catch (error) {
    toast(t('取消查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

export async function cancelAllUsage(): Promise<void> {
  const store = getStore()
  const targets = new Map<string, string>()
  if (batch) {
    for (const [id, requestId] of batch.entries) {
      if (store.usageTasks.get(id)?.requestId === requestId) targets.set(id, requestId)
    }
  }
  for (const [id, task] of store.usageTasks) {
    if (usageTaskPending(task)) targets.set(id, task.requestId)
  }
  if (!targets.size) return
  await Promise.all([...targets.keys()].map(id => cancelUsageQuery(id)))
}

export function invalidateUsageTasks(ids: string[]): void {
  revision++
  const tasks = new Map(getStore().usageTasks)
  for (const id of ids) {
    markUsageStale(id)
    starts.delete(id)
    const task = tasks.get(id)
    if (!task) continue
    settle(task.requestId, null)
    tasks.set(id, { ...task, status: 'config_changed' })
    if (usageTaskPending(task)) void shared().workbuddyDesktop?.cancelBalanceQuery?.(id, task.requestId).catch(() => {})
  }
  patch({ usageStarting: new Set(starts.keys()) })
  publish(tasks)
}
