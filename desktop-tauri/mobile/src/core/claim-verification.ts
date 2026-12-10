import { apiCall } from './client'
import { loadCaptcha, type CaptchaPhase } from './api-zcode'
import { providerDisplayName } from './format'
import { t } from './i18n'
import { serverIdentity } from './servers'

export type MobileClaimVerificationState = {
  requestId: string
  provider: string
  providerLabel: string
  accountId: string
  accountName: string
  planName: string
  phase: CaptchaPhase
}

type AccountLike = {
  id?: string
  provider?: string
  name?: string
  displayName?: string | null
  available?: boolean
}

type HostHooks = {
  getAccounts: () => AccountLike[]
  getProviders: () => string[] | undefined
  toast: (text: string, tone?: 'info' | 'success' | 'danger') => void
}

type VerifiedTask = {
  requestId: string
  provider: string
  accountId: string
  planId: string
  planName: string
  remainingMs: number
  expiresAt: number
  config: {
    enabled: boolean
    engine: string
    protocol?: 'v2' | 'v3'
    provider: string
    accountId: string
    configId: string
    prefix: string
    sceneId: string
    region: string
  }
  configId: string
}

type ActiveFlow = {
  task: VerifiedTask
  identity: string
  generation: number
  controller: AbortController
  deadline: number
  submitted: boolean
  awaitingFollowup: boolean
  completion: Promise<unknown> | null
  completionStatus: string
  cancelStatus: 'cancelled' | 'timeout' | 'failed'
}

const WATCH_POLL_MS = 400
const ACTIVE_POLL_MS = 5000
const clientId =
  typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `mclaim-${Date.now()}-${Math.random().toString(36).slice(2)}`

let host: HostHooks | null = null
let timer = 0
let polling = false
let generation = 0
let lastAccount = ''
let active: ActiveFlow | null = null
let currentStatus: MobileClaimVerificationState | null = null
let watchSeq = 0
const watchers = new Map<number, string>()
const watcherWaiters = new Set<() => void>()
const handled = new Map<string, number>()
const listeners = new Set<() => void>()

const hasExactWatcher = (accountId: string): boolean => {
  if (!accountId) return false
  for (const watched of watchers.values()) if (watched === accountId) return true
  return false
}
const notifyWatchers = (): void => {
  for (const wake of [...watcherWaiters]) {
    try {
      wake()
    } catch {
      /* ignore */
    }
  }
}

function waitFollowup(ms: number, signal: AbortSignal, accountId: string, watchedExact: boolean): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(cancelled())
      return
    }
    if (watchedExact && !hasExactWatcher(accountId)) {
      resolve()
      return
    }
    let done = false
    const cleanup = () => {
      window.clearTimeout(waitTimer)
      signal.removeEventListener('abort', onAbort)
      watcherWaiters.delete(onWatchChange)
    }
    const finish = (error?: unknown) => {
      if (done) return
      done = true
      cleanup()
      if (error) reject(error)
      else resolve()
    }
    const onAbort = () => finish(cancelled())
    const onWatchChange = () => {
      if (watchedExact && !hasExactWatcher(accountId)) finish()
    }
    const waitTimer = window.setTimeout(() => finish(), ms)
    signal.addEventListener('abort', onAbort, { once: true })
    if (watchedExact) watcherWaiters.add(onWatchChange)
  })
}

const text = (v: unknown): v is string =>
  typeof v === 'string' && v.trim().length > 0 && v.length <= 512 && !/[\u0000-\u001f\u007f]/.test(v)
const isZcode = (provider: string) => provider === 'zcode' || provider === 'zcode-intl'
const cancelled = () => new DOMException('请求已取消', 'AbortError')
const accountKey = (a: { provider: string; id: string }) => JSON.stringify([a.provider, a.id])

function publish(next: MobileClaimVerificationState | null) {
  currentStatus = next
  for (const fn of listeners) fn()
}

export function subscribeClaimVerification(fn: () => void): () => void {
  listeners.add(fn)
  return () => {
    listeners.delete(fn)
  }
}

export function getClaimVerificationStatus(): MobileClaimVerificationState | null {
  return currentStatus
}

export function configureClaimVerificationHost(next: HostHooks | null): void {
  host = next
  if (!next) {
    generation += 1
    window.clearTimeout(timer)
    watchers.clear()
    notifyWatchers()
    if (active) {
      abortFlow(active, 'cancelled')
      active = null
    }
    publish(null)
  }
}

function allowedProviders(): Set<string> {
  const declared = host?.getProviders()
  if (Array.isArray(declared)) return new Set(declared.filter(text))
  return new Set(['zcode', 'zcode-intl'])
}

function eligibleAccounts(): Array<{ id: string; provider: string; name: string }> {
  const rows = host?.getAccounts() || []
  const allowed = allowedProviders()
  const seen = new Set<string>()
  const out: Array<{ id: string; provider: string; name: string }> = []
  for (const row of rows) {
    if (!row || !text(row.id) || !text(row.provider) || !allowed.has(row.provider) || row.available === false) {
      continue
    }
    const key = accountKey({ provider: row.provider, id: row.id })
    if (seen.has(key)) continue
    seen.add(key)
    out.push({ id: row.id, provider: row.provider, name: row.displayName || row.name || row.id })
  }
  return out
}

function rememberTask(task: VerifiedTask): boolean {
  const now = performance.now()
  for (const [k, until] of handled) if (until <= now) handled.delete(k)
  const key = JSON.stringify([task.provider, task.accountId, task.requestId])
  if (handled.has(key)) return false
  handled.set(key, now + 60_000)
  return true
}

function parseTask(raw: unknown, account: { id: string; provider: string }): VerifiedTask | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const r = raw as Record<string, unknown>
  if (
    !text(r.requestId) ||
    !text(r.accountId) ||
    !text(r.planId) ||
    r.provider !== account.provider ||
    r.accountId !== account.id ||
    typeof r.remainingMs !== 'number' ||
    !Number.isFinite(r.remainingMs) ||
    r.remainingMs <= 0 ||
    typeof r.expiresAt !== 'number' ||
    !Number.isFinite(r.expiresAt) ||
    r.expiresAt <= 0
  ) {
    return null
  }
  const cfg = r.config && typeof r.config === 'object' && !Array.isArray(r.config)
    ? (r.config as Record<string, unknown>)
    : null
  if (
    !cfg ||
    cfg.enabled !== true ||
    cfg.engine !== 'aliyun' ||
    cfg.provider !== account.provider ||
    cfg.accountId !== account.id ||
    !text(cfg.configId) ||
    !text(cfg.prefix) ||
    !text(cfg.sceneId) ||
    !text(cfg.region)
  ) {
    return null
  }
  if (Object.prototype.hasOwnProperty.call(cfg, 'protocol') && cfg.protocol !== 'v2' && cfg.protocol !== 'v3') {
    return null
  }
  return {
    requestId: r.requestId,
    provider: account.provider,
    accountId: account.id,
    planId: r.planId,
    planName: text(r.planName) ? r.planName : r.planId,
    remainingMs: r.remainingMs,
    expiresAt: r.expiresAt,
    configId: cfg.configId,
    config: {
      enabled: true,
      engine: 'aliyun',
      ...(cfg.protocol === 'v2' || cfg.protocol === 'v3' ? { protocol: cfg.protocol } : {}),
      provider: account.provider,
      accountId: account.id,
      configId: cfg.configId,
      prefix: cfg.prefix,
      sceneId: cfg.sceneId,
      region: cfg.region,
    },
  }
}

function isFlowCurrent(flow: ActiveFlow): boolean {
  return (
    active === flow &&
    flow.generation === generation &&
    serverIdentity() === flow.identity &&
    eligibleAccounts().some(a => a.id === flow.task.accountId && a.provider === flow.task.provider)
  )
}

function requireCurrent(flow: ActiveFlow): void {
  if (performance.now() >= flow.deadline) abortFlow(flow, 'timeout')
  if (!isFlowCurrent(flow) || flow.controller.signal.aborted) throw cancelled()
}

function completeFlow(flow: ActiveFlow, status: 'verified' | 'cancelled' | 'timeout' | 'failed', param?: string): Promise<unknown> {
  if (flow.completion) return flow.completion
  if (serverIdentity() !== flow.identity) return Promise.resolve(null)
  flow.submitted = true
  flow.completionStatus = status
  const body = {
    action: 'complete',
    provider: flow.task.provider,
    accountId: flow.task.accountId,
    clientId,
    requestId: flow.task.requestId,
    planId: flow.task.planId,
    configId: flow.task.configId,
    status,
    ...(status === 'verified' ? { param } : {}),
  }
  flow.completion = apiCall('/api/zcode/claim-verification', {
    method: 'POST',
    body,
    quiet: true,
  })
  return flow.completion
}

function abortFlow(flow: ActiveFlow, status: 'cancelled' | 'timeout' | 'failed' = 'cancelled'): void {
  if (active !== flow) return
  flow.cancelStatus = status
  flow.controller.abort()
  if (!flow.submitted) void completeFlow(flow, status).catch(() => {})
}

function schedule(delay: number): void {
  window.clearTimeout(timer)
  if (watchers.size === 0 && !active) return
  timer = window.setTimeout(() => void poll(), Math.max(0, delay))
}

async function runVerify(task: VerifiedTask, epoch: number, startedAt: number): Promise<void> {
  if (active || epoch !== generation) return
  const remaining = Math.min(50_000, task.remainingMs) - (performance.now() - startedAt)
  if (remaining <= 1000 || !rememberTask(task)) return
  const controller = new AbortController()
  const identity = serverIdentity()
  const flow: ActiveFlow = {
    task,
    identity,
    generation: epoch,
    controller,
    deadline: performance.now() + remaining - 750,
    submitted: false,
    awaitingFollowup: false,
    completion: null,
    completionStatus: '',
    cancelStatus: 'cancelled',
  }
  active = flow
  const acc = eligibleAccounts().find(a => a.id === task.accountId && a.provider === task.provider)
  const providerLabel = providerDisplayName(task.provider)
  const baseInfo = {
    requestId: task.requestId,
    provider: task.provider,
    providerLabel,
    accountId: task.accountId,
    accountName: acc?.name || task.accountId,
    planName: task.planName,
  }
  const setPhase = (phase: CaptchaPhase) => {
    if (isFlowCurrent(flow) && !controller.signal.aborted && performance.now() < flow.deadline) {
      publish({ ...baseInfo, phase })
    }
  }
  setPhase('preparing')
  let timeout = 0
  const armLeaseTimeout = (ms: number) => {
    window.clearTimeout(timeout)
    timeout = window.setTimeout(() => abortFlow(flow, 'timeout'), Math.max(100, ms))
  }
  armLeaseTimeout(remaining - 750)
  const submitVerifiedParam = async (param: unknown): Promise<boolean> => {
    requireCurrent(flow)
    if (typeof param !== 'string' || !param.trim() || param.length > 16_384 || /[\r\n\0]/.test(param)) {
      throw new Error('invalid_claim_token')
    }
    setPhase('submitting')
    const result = (await completeFlow(flow, 'verified', param)) as { accepted?: boolean } | null
    if (isFlowCurrent(flow) && result?.accepted !== true) {
      host?.toast(t('领取验证任务已结束，请查看签到记录'), 'info')
      return false
    }
    return true
  }
  try {
    requireCurrent(flow)
    const captcha = await loadCaptcha()
    requireCurrent(flow)
    if (flow.task.config.protocol === 'v2' && typeof captcha.solve === 'function') {
      await captcha.solve(
        flow.task.config,
        async param => {
          const accepted = await submitVerifiedParam(param)
          if (!accepted) return { captchaResult: true, bizResult: true }
          const prevRequestId = flow.task.requestId
          const watchedExact = hasExactWatcher(flow.task.accountId)
          const followupEnd = performance.now() + (watchedExact ? 15_000 : 3_500)
          flow.awaitingFollowup = true
          try {
            while (isFlowCurrent(flow) && !controller.signal.aborted && performance.now() < followupEnd) {
              await waitFollowup(250, controller.signal, flow.task.accountId, watchedExact)
              if (watchedExact && !hasExactWatcher(flow.task.accountId)) break
              if (!isFlowCurrent(flow) || controller.signal.aborted) break
              const pollStarted = performance.now()
              let nextPoll: { supported?: boolean; task?: unknown } | null = null
              try {
                nextPoll = (await apiCall('/api/zcode/claim-verification', {
                  method: 'POST',
                  quiet: true,
                  body: {
                    action: 'poll',
                    provider: flow.task.provider,
                    accountId: flow.task.accountId,
                    clientId,
                    ready: true,
                  },
                })) as { supported?: boolean; task?: unknown } | null
              } catch {
                continue
              }
              if (!nextPoll?.task) continue
              const currentAcc = eligibleAccounts().find(
                a => a.id === flow.task.accountId && a.provider === flow.task.provider,
              )
              if (!currentAcc) break
              const next = parseTask(nextPoll.task, currentAcc)
              if (
                !next ||
                next.requestId === prevRequestId ||
                next.planId !== flow.task.planId ||
                next.config.prefix !== flow.task.config.prefix ||
                next.config.sceneId !== flow.task.config.sceneId ||
                next.config.region !== flow.task.config.region ||
                next.config.protocol !== flow.task.config.protocol
              ) {
                continue
              }
              const nextRem = Math.min(50_000, next.remainingMs) - (performance.now() - pollStarted)
              if (nextRem <= 1000 || !rememberTask(next)) continue
              flow.task = next
              flow.submitted = false
              flow.completion = null
              flow.completionStatus = ''
              flow.deadline = performance.now() + nextRem - 750
              baseInfo.requestId = next.requestId
              baseInfo.planName = next.planName
              armLeaseTimeout(nextRem - 750)
              return { captchaResult: false, bizResult: false, continueVerification: true }
            }
          } finally {
            flow.awaitingFollowup = false
          }
          return { captchaResult: true, bizResult: true }
        },
        controller.signal,
        { protocol: 'v2', onPhase: setPhase },
      )
    } else {
      const token = await captcha.requestToken(task.config, controller.signal, { onPhase: setPhase })
      await submitVerifiedParam(token?.param)
    }
  } catch (error) {
    const wasCancelled =
      controller.signal.aborted || ['CaptchaCancelledError', 'AbortError'].includes((error as Error)?.name || '')
    if (!flow.submitted) {
      try {
        await completeFlow(flow, wasCancelled ? flow.cancelStatus : 'failed')
      } catch {
        /* ignore */
      }
    }
    if (epoch === generation && serverIdentity() === identity) {
      host?.toast(
        flow.completionStatus === 'verified'
          ? t('验证提交结果未确认，请查看签到记录，勿重复领取')
          : isZcode(task.provider)
            ? t('本次自动领取未完成验证，请在套餐明细中手动领取')
            : t('本次领取未完成验证，请重新签到'),
        'info',
      )
    }
  } finally {
    window.clearTimeout(timeout)
    if (active === flow) {
      active = null
      publish(null)
    }
    if (epoch === generation && watchers.size > 0) schedule(WATCH_POLL_MS)
  }
}

async function poll(): Promise<void> {
  if (!host || (watchers.size === 0 && !active)) return
  if (polling) {
    schedule(WATCH_POLL_MS)
    return
  }
  if (active?.awaitingFollowup) {
    schedule(WATCH_POLL_MS)
    return
  }
  const list = eligibleAccounts()
  const owned = active
  const watchedIds = new Set([...watchers.values()].filter(Boolean))
  const preferred = !owned && watchedIds.size > 0 ? list.filter(a => watchedIds.has(a.id)) : list
  const candidates = preferred.length > 0 ? preferred : list
  const selected = owned
    ? list.find(a => a.id === owned.task.accountId && a.provider === owned.task.provider)
    : candidates[(candidates.findIndex(a => accountKey(a) === lastAccount) + 1) % Math.max(1, candidates.length)]
  if (!selected) {
    if (watchers.size > 0) schedule(WATCH_POLL_MS)
    return
  }
  if (!owned) lastAccount = accountKey(selected)
  polling = true
  const epoch = generation
  const identity = serverIdentity()
  const captchaBusy = (window as Window & { wbAliyunCaptcha?: { isBusy?: () => boolean } }).wbAliyunCaptcha?.isBusy?.() === true
  const ready = !owned && !captchaBusy && document.visibilityState === 'visible'
  const startedAt = performance.now()
  try {
    const result = (await apiCall('/api/zcode/claim-verification', {
      method: 'POST',
      quiet: true,
      body: {
        action: 'poll',
        provider: selected.provider,
        accountId: selected.id,
        clientId,
        ready,
      },
    })) as { supported?: boolean; task?: unknown } | null
    if (epoch !== generation || serverIdentity() !== identity) return
    if (owned) {
      if (active !== owned || owned.submitted || !isFlowCurrent(owned)) return
      if (result?.supported === false || result?.task === null) {
        abortFlow(owned, 'timeout')
      } else if (result?.task) {
        const next = parseTask(result.task, selected)
        if (!next || next.requestId !== owned.task.requestId || next.planId !== owned.task.planId) {
          abortFlow(owned, 'timeout')
        } else {
          owned.deadline = Math.min(owned.deadline, startedAt + next.remainingMs - 750)
          if (performance.now() >= owned.deadline) abortFlow(owned, 'timeout')
        }
      }
      return
    }
    if (result?.supported !== false && result?.task && ready) {
      const parsed = parseTask(result.task, selected)
      if (parsed) void runVerify(parsed, epoch, startedAt)
    }
  } catch {
    /* keep polling while watched */
  } finally {
    polling = false
    if (epoch === generation && (watchers.size > 0 || active)) {
      schedule(active ? ACTIVE_POLL_MS : WATCH_POLL_MS)
    }
  }
}

export function watchClaimVerification(accountId?: string): () => void {
  const token = ++watchSeq
  watchers.set(token, typeof accountId === 'string' ? accountId.trim() : '')
  schedule(0)
  return () => {
    watchers.delete(token)
    notifyWatchers()
    if (watchers.size === 0 && !active) window.clearTimeout(timer)
  }
}

export function cancelClaimVerification(): void {
  if (active && !active.submitted) abortFlow(active, 'cancelled')
}
