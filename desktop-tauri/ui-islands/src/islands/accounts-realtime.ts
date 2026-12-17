import type { PanelChanges, PanelRevisions } from '../../../ui-shared/panel-events'
import { PANEL_EVENTS_PATH, subscribePanelEvents } from '../../../ui-shared/panel-events'
import { requestDirect } from './assistant-api'
import { bump, getStore, requestDetailRecovery } from './accounts-store'
import { refreshAccountIndex } from './accounts-index-refresh'
import { setAccountEventsConnected } from './accounts-live-state'
import { invalidateAccountDetails } from './accounts-list-api'
import { syncBalancesSnapshot } from './accounts-usage'
import { refreshUsageTaskPolling } from './accounts-usage-tasks'
import { syncConnections } from './accounts-data'
import { refreshProxyPool } from './proxy-pool-cache'
import { shared, type AccountRecord } from './accounts-shared'

let started = false
let stop: (() => void) | undefined
let syncing = false
let generation = 0
let balanceRevision = 0
let lastRevisions: PanelRevisions | null = null
let lastSyncDoneAt = 0
let needsDetailRecovery = false
let throttleTimer: ReturnType<typeof setTimeout> | undefined
const syncFields = ['accounts', 'balances', 'usage', 'connections', 'proxies'] as const
const emptyPending = (): PanelChanges => ({
  accounts: false,
  balances: false,
  usage: false,
  connections: false,
  proxies: false,
  claimVerification: false,
})
let pending: PanelChanges = emptyPending()

function wakeClaimVerification(): void {
  ;(window as unknown as { wbZcodeClaimVerification?: { wake?: () => void } }).wbZcodeClaimVerification?.wake?.()
}

/** 后台高频转发时给 SSE 驱动的列表同步做合并节流，避免在低带宽远端连接上形成刷新风暴。 */
const IDLE_SYNC_GAP_MS = 4_000
/** 正在进行余额查询时缩短节流窗口，保证查询进度反馈及时。 */
const ACTIVE_USAGE_SYNC_GAP_MS = 1_500

export const accountBalanceEventsRevision = (): number => balanceRevision

function visible(): boolean {
  return !document.hidden && shared().wbApp?.currentPage === 'accounts'
}

async function sync(changes: PanelChanges): Promise<void> {
  const tasks: Array<Promise<unknown>> = []
  if (changes.accounts || changes.proxies) tasks.push(refreshAccountIndex())
  if (changes.accounts) tasks.push(shared().wbProviders?.refreshCustom?.() || Promise.resolve())
  if (changes.balances || changes.usage) tasks.push(syncBalancesSnapshot())
  if (changes.connections) tasks.push(syncConnections())
  if (changes.proxies) {
    tasks.push(refreshProxyPool())
    invalidateAccountDetails(getStore().visibleUsageIds)
    bump()
  }
  await Promise.allSettled(tasks)
  if (changes.balances) { balanceRevision++; bump() }
}

function scheduleDrain(): void {
  if (syncing || throttleTimer || !visible() || !Object.values(pending).some(Boolean)) return
  const minGap = getStore().usageInflight.size > 0 ? ACTIVE_USAGE_SYNC_GAP_MS : IDLE_SYNC_GAP_MS
  const elapsed = lastSyncDoneAt ? Date.now() - lastSyncDoneAt : minGap
  const wait = Math.max(0, minGap - elapsed)
  if (wait > 0) {
    throttleTimer = setTimeout(() => {
      throttleTimer = undefined
      scheduleDrain()
    }, wait)
    return
  }
  const run = generation
  syncing = true
  const changes = pending
  pending = emptyPending()
  void sync(changes).finally(() => {
    if (run === generation) lastSyncDoneAt = Date.now()
    syncing = false
    scheduleDrain()
  })
}

function enqueue(changes: PanelChanges): void {
  if (changes.claimVerification) wakeClaimVerification()
  for (const key of syncFields) pending[key] ||= changes[key]
  scheduleDrain()
}

export function startAccountEvents(): void {
  if (started) return
  started = true
  const activate = () => {
    if (!visible()) {
      generation++
      if (throttleTimer) { clearTimeout(throttleTimer); throttleTimer = undefined }
      lastSyncDoneAt = 0
      stop?.()
      stop = undefined
      setAccountEventsConnected(false)
      refreshUsageTaskPolling(false)
      return
    }
    if (stop) {
      refreshUsageTaskPolling(false)
      return
    }
    refreshUsageTaskPolling(true)
    stop = subscribePanelEvents({
      open: signal => requestDirect(PANEL_EVENTS_PATH, { method: 'GET', signal }),
      changed: enqueue,
      fallback: async () => {
        await sync({
          accounts: true,
          balances: true,
          usage: true,
          connections: true,
          proxies: true,
          claimVerification: false,
        })
        if (needsDetailRecovery && !getStore().listError) {
          needsDetailRecovery = false
          requestDetailRecovery()
        }
      },
      connection: status => {
        setAccountEventsConnected(status === 'connected')
        if (status === 'disconnected') {
          needsDetailRecovery = true
        } else if (status === 'connected' && needsDetailRecovery) {
          needsDetailRecovery = false
          requestDetailRecovery()
        }
      },
      baseline: lastRevisions,
      onRevisions: next => { lastRevisions = next },
      onInitialReady: next => {
        if (next.connections > 0) void syncConnections()
        if (next.claimVerificationActive) wakeClaimVerification()
      },
    })
  }
  window.addEventListener('wb:page', activate)
  document.addEventListener('visibilitychange', activate)
  activate()
}

export function accountListSignature(accounts: AccountRecord[]): string {
  return JSON.stringify(accounts.map(account => {
    const { detailsLoaded: _loaded, ...fields } = account
    return fields
  }))
}
