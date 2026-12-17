import {
  errorMessage, shared, toast, type AccountRecord, type TokenReading,
} from './accounts-shared'
import { displayNameOf, supportsCreditDetail, supportsUsage } from './accounts-domain'
import { allAccounts, bump, findAccount, getStore } from './accounts-store'
import { adoptLimiterSnapshot } from './accounts-limiter-model'
import { adoptAccountSorting, refreshAccountSorting } from './accounts-sort'
import {
  putUsageRow, usageEntries, usageEntryOf, usageFailureOf, usageFailureStatusOf, usageSettlementOf,
} from './accounts-usage-cache'
import { usageEmptyStateOf } from '../../../ui-shared/usage-readings'
import { usageQueryDeadline } from '../../../ui-shared/usage-query-task'
import { applyAccountLimited } from './accounts-limited-snapshot'
import { applyUsageTasks, installUsageTaskSync, startUsageTasks, usageTaskRevision, waitUsageTask } from './accounts-usage-tasks'
import { applyDailyBurnSnapshot, dailyBurnOf, dailyBurnRevision, pruneDailyBurn } from './accounts-daily-burn'
export { cancelAllUsage, cancelUsageQuery, dismissUsageBatch, invalidateUsageTasks, usageQueuePositionOf } from './accounts-usage-tasks'
export { dailyBurnOf, dailyBurnRevision, pruneDailyBurn } from './accounts-daily-burn'
import { t } from '../i18n'

export {
  NOT_CONFIGURED_CODE, pruneUsageCache, usageAttemptAtOf, usageEntries, usageEntryOf, usageFailureOf,
  usageFailureStatusOf, usageRowOf, usageSettlementOf, usageUpdatedAtOf,
  type UsageSettlement, type UsageSettlementOutcome,
} from './accounts-usage-cache'

const tokenUsageMap = new Map<string, TokenReading[]>()
let lastTokenAt = 0
let lastResultsRev = ''
let lastResultsScopeKey = ''
let shapeRepairStarted = false
let listRevision = 0
let balanceRevision = 0
const BALANCE_SNAPSHOT_TIMEOUT_MS = 20_000
export function accountUsageRevision(): number { return listRevision }
export function accountBalanceRevision(): number { return balanceRevision }
let snapshotPending: Promise<boolean> | undefined
let snapshotRequested = 0
let snapshotInflightScopeKey: string | null = null
let snapshotInflightAt = 0
const SNAPSHOT_COALESCE_MS = 800
installUsageTaskSync(syncBalancesSnapshot)
if (typeof window !== 'undefined') {
  window.addEventListener('wb:management-session-changed', () => {
    lastResultsRev = ''
    lastResultsScopeKey = ''
  })
}

export function tokenUsageOf(account: AccountRecord | null | undefined): TokenReading[] {
  return account ? tokenUsageMap.get(account.id) || [] : []
}

function applyTokenUsage(
  snapshot: { tokenAt?: unknown; tokenUsage?: Record<string, unknown>; partial?: boolean } | null | undefined,
): boolean {
  const tokenAt = Number(snapshot?.tokenAt) || 0
  if (!tokenAt || tokenAt === lastTokenAt) return false
  const usage = snapshot?.tokenUsage
  if (!usage || typeof usage !== 'object') return false
  lastTokenAt = tokenAt
  const fresh = new Map<string, TokenReading[]>()
  for (const [id, rows] of Object.entries(usage)) {
    if (!Array.isArray(rows)) continue
    const readings: TokenReading[] = []
    for (const row of rows) {
      if (!row || typeof row !== 'object') continue
      const kind = Number((row as Record<string, unknown>).kind)
      const windowStart = Number((row as Record<string, unknown>).windowStart)
      const used = Number((row as Record<string, unknown>).used)
      if (!Number.isFinite(kind) || kind < 0) continue
      if (!Number.isFinite(windowStart) || windowStart <= 0) continue
      if (!Number.isFinite(used) || used < 0) continue
      readings.push({ kind, windowStart, used })
    }
    fresh.set(id, readings)
  }
  const changed = !snapshot?.partial && fresh.size !== tokenUsageMap.size
    || [...fresh].some(([id, readings]) => {
      const current = tokenUsageMap.get(id)
      return !current || current.length !== readings.length
        || readings.some((row, index) => row.used !== current[index]?.used
          || row.windowStart !== current[index]?.windowStart)
    })
  if (!snapshot?.partial) tokenUsageMap.clear()
  for (const [id, readings] of fresh) tokenUsageMap.set(id, readings)
  return changed
}

/** 批量只查有余额能力且凭证完整的账号；禁用不影响余额查询。 */
function batchUsageTargets(): AccountRecord[] {
  return allAccounts().filter(account => supportsUsage(account) && account.available !== false)
}

/** 行级时间戳优先，避免其他账号的查询时间覆盖这条失败结论的时刻。 */
export function applyBalances(
  balances: { results?: Array<Record<string, unknown>>; at?: unknown } | null | undefined,
): number {
  const rows = Array.isArray(balances?.results) ? balances.results : []
  const at = Number(balances?.at) || Date.now()
  let applied = 0
  for (const row of rows) {
    if (row && putUsageRow(row, at)) {
      applied++
      if (row.code === 'refresh_token_expired') void shared().wbApp?.refresh?.()
    }
  }
  if (applied) {
    listRevision++
    balanceRevision++
    bump()
    shared().wbApp?.renderTopbarStatus?.()
  }
  return applied
}

function detailMissing(account: AccountRecord): boolean {
  if (!supportsCreditDetail(account) || account.needsRelogin) return false
  const entry = usageEntryOf(account)
  if (!entry || typeof entry !== 'object' || Array.isArray(entry) || usageFailureOf(entry)) return false
  return !Array.isArray(entry.credits)
}

/** 每个会话只补一次旧版读数的明细；查询失败也必须保留失败状态。 */
async function repairStaleDetail(): Promise<void> {
  if (shapeRepairStarted) return
  shapeRepairStarted = true
  for (const account of allAccounts().filter(detailMissing)) {
    if (document.hidden || shared().wbApp?.currentPage !== 'accounts') {
      shapeRepairStarted = false
      return
    }
    try {
      await queryUsageFor(account.id, false)
    } catch { /* 明细补查不覆盖已有的余额结论。 */ }
  }
}

function computeSnapshotScope(): { scope: string[] | undefined; scopeKey: string } {
  const store = getStore()
  const dialog = store.dialog
  const batchIds = store.usageBatch && !store.usageBatch.dismissed
    ? [...store.usageBatch.entries.keys()]
    : []
  const scope = shared().wbApp?.getState?.()?.accounts?.indexOnly
    ? [...new Set([...store.visibleUsageIds, ...store.usageInflight, ...batchIds,
      ...(dialog?.kind === 'settings' ? [dialog.id] : [])])]
    : undefined
  const scopeKey = Array.isArray(scope) ? [...scope].sort().join('|') : '*'
  return { scope, scopeKey }
}

export function syncBalancesSnapshot(): Promise<boolean> {
  if (snapshotPending) {
    const { scopeKey } = computeSnapshotScope()
    if (scopeKey === snapshotInflightScopeKey && Date.now() - snapshotInflightAt < SNAPSHOT_COALESCE_MS) {
      return snapshotPending
    }
  }
  snapshotRequested++
  if (!snapshotPending) snapshotPending = (async () => {
    let completed: number
    let applied = false
    do {
      completed = snapshotRequested
      applied = await readBalancesSnapshot() || applied
    } while (completed !== snapshotRequested)
    return applied
  })().finally(() => {
    snapshotPending = undefined
    snapshotInflightScopeKey = null
  })
  return snapshotPending
}

async function readBalancesSnapshot(): Promise<boolean> {
  try {
    const revision = usageTaskRevision()
    const { scope, scopeKey } = computeSnapshotScope()
    snapshotInflightScopeKey = scopeKey
    snapshotInflightAt = Date.now()
    const resultsRev = lastResultsRev && lastResultsScopeKey === scopeKey ? lastResultsRev : undefined
    const data = await usageQueryDeadline(
      Promise.resolve(shared().workbuddyDesktop?.getBalancesSnapshot?.(scope, resultsRev ? { resultsRev } : undefined)),
      BALANCE_SNAPSHOT_TIMEOUT_MS,
    )
    if (revision !== usageTaskRevision()) return false
    // Token 消耗独立于余额查询变化，不能被余额的时间戳早退挡住。
    const limiterApplied = adoptLimiterSnapshot(data)
    applyAccountLimited(data?.listLimited)
    const sortingApplied = !getStore().sortBusy && adoptAccountSorting(data?.sorting)
    const burnApplied = applyDailyBurnSnapshot(data)
    const tokenApplied = applyTokenUsage(data) || limiterApplied || sortingApplied || burnApplied
    if (burnApplied) balanceRevision++
    if (tokenApplied) {
      listRevision++
      bump()
      shared().wbApp?.renderTopbarStatus?.()
    }
    const applied = data?.resultsUnchanged === true ? 0 : applyBalances(data)
    if (typeof data?.resultsRev === 'string' && data.resultsRev) {
      lastResultsRev = data.resultsRev
      lastResultsScopeKey = scopeKey
    }
    applyUsageTasks(data?.queries)
    if (!applied) return tokenApplied
    void repairStaleDetail()
    return true
  } catch {
    // 快照读取失败不代表上游余额查询失败，保留当前结果等待下次轮询。
    return false
  }
}

export async function queryUsageFor(id?: string | null, replace = true): Promise<{ results: Array<Record<string, unknown>> }> {
  const started = await startUsageTasks(id || undefined, replace)
  if (!started) return { results: [] }
  const completed = await Promise.all(started.queries.map(waitUsageTask))
  void refreshAccountSorting()
  return { results: completed.filter((row): row is NonNullable<typeof row> => row !== null) }
}

export async function queryAllUsage(): Promise<void> {
  if (getStore().usageStarting.has('*')) return
  if (!batchUsageTargets().length) { toast(t('暂无可查询余额的账号'), 'err'); return }
  try {
    await startUsageTasks(undefined, true, t('全部'))
  } catch (error) {
    toast(t('余额查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

export async function queryGroupUsage(label: string, ids: string[]): Promise<void> {
  const eligible = ids.filter(id => {
    const acc = findAccount(id)
    return Boolean(acc && supportsUsage(acc) && acc.available !== false)
  })
  if (!eligible.length) { toast(t('本组暂无可查询余额的账号'), 'err'); return }
  try {
    await startUsageTasks(eligible, true, t('「{name}」', { name: label }))
  } catch (error) {
    toast(t('余额查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

export async function querySelectedUsage(ids: string[]): Promise<void> {
  const eligible = ids.filter(id => {
    const acc = findAccount(id)
    return Boolean(acc && supportsUsage(acc) && acc.available !== false)
  })
  if (!eligible.length) { toast(t('已选账号暂无可查询余额的账号'), 'err'); return }
  try {
    await startUsageTasks(eligible, true, t('已选账号'))
  } catch (error) {
    toast(t('余额查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

export function failedUsageAccountIds(): string[] {
  const out: string[] = []
  for (const account of allAccounts()) {
    if (!supportsUsage(account) || account.available === false) continue
    const task = getStore().usageTasks.get(account.id)
    if (task?.status === 'timeout' || task?.status === 'failed' || usageFailureStatusOf(account)) {
      out.push(account.id)
    }
  }
  return out
}

export async function queryFailedUsage(): Promise<void> {
  const ids = failedUsageAccountIds()
  if (!ids.length) { toast(t('当前没有查询失败的账号'), 'ok'); return }
  try {
    await startUsageTasks(ids, true, t('失败账号'))
  } catch (error) {
    toast(t('余额查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

export async function queryUsageOnce(id: string): Promise<void> {
  try {
    const result = await queryUsageFor(id, true)
    if (!result.results.length) return
    const account = findAccount(id)
    const who = account ? displayNameOf(account) : ''
    const prefix = who ? `${who} · ` : ''
    const entry = usageEntries().get(id)
    const failure = usageFailureOf(entry)
    const empty = usageEmptyStateOf(entry, t)
    const settlement = usageSettlementOf(id)
    if (failure?.notice) toast(`${prefix}${failure.message}`, failure.noticeTone === 'warn' ? 'warn' : 'ok')
    else if (failure) toast(t('{prefix}余额查询失败：{message}', { prefix, message: failure.message }), 'err')
    else if (empty) toast(`${prefix}${empty.detail}`, 'ok')
    else if (settlement?.outcome === 'unchanged') toast(t('✅ {prefix}已核对，余额无变化', { prefix }))
    else toast(t('✅ {prefix}余额已更新', { prefix }))
  } catch (error) {
    toast(t('余额查询失败：{message}', { message: errorMessage(error) }), 'err')
  }
}

/** 签到或领取套餐后刷新余额，但不能用余额 toast 顶掉刚完成的动作结果。 */
export async function refreshUsageAfterCheckin(id?: string): Promise<void> {
  const account = id ? findAccount(id) : null
  if (id && (!account || !supportsUsage(account) || account.needsRelogin)) return
  try { await startUsageTasks(id, false) } catch { /* 不覆盖签到结果，余额任务状态另行显示。 */ }
}
