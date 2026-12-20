import { useSyncExternalStore } from 'react'
import { t } from './i18n'

export type ConnectionKind = 'starting' | 'offline' | 'failed'

export type ConnectionBannerState = {
  visible: boolean
  waiting: boolean
  kind: ConnectionKind
  reason: string
  detail: string
  probing: boolean
  dismissed: boolean
}

type BackendStatusPayload = {
  ready?: boolean
  phase?: string
  detail?: string | null
  failure?: { label?: string; message?: string } | null
}

type ConnectionBridge = {
  platform?: string
  target?: { id: string; base: string; name: string } | null
  getBackendStatus?(): Promise<BackendStatusPayload | null | undefined>
  onBackendError?(callback: (payload: unknown) => void): (() => void) | void
  onBackendReady?(callback: () => void): (() => void) | void
}

type HostWindow = Window & {
  workbuddyDesktop?: ConnectionBridge
  wbApp?: { refresh?: (opts?: { force?: boolean }) => Promise<unknown> | void }
  wbPortPanel?: { sync?: (options?: { force?: boolean }) => Promise<void> }
}

const LOCAL_STARTUP_PROBE_INTERVAL_MS = 1000
const LOCAL_PROBE_INTERVAL_MS = 3000
const REMOTE_PROBE_INTERVAL_MS = 6000
const LOCAL_STARTUP_GRACE_MS = 8000
const REMOTE_STARTUP_GRACE_MS = 4500
const HEALTH_TIMEOUT_MS = 10_000
const LOCAL_CONFIRM_DELAY_MS = 1500
const REMOTE_CONFIRM_DELAY_MS = 2500
const BROWSER_OFFLINE_CONFIRM_DELAY_MS = 600
const OFFLINE_STREAK_REQUIRED = 2

let state: ConnectionBannerState = {
  visible: false,
  waiting: false,
  kind: 'offline',
  reason: '',
  detail: '',
  probing: false,
  dismissed: false,
}

let started = false
let monitorStartedAt = 0
let everConnected = false
let shownInRound = false
let offlineStreak = 0
let browserOfflinePending = false
let confirmTimer: number | null = null
let graceTimer: number | null = null
let probeTimer: number | null = null
let activeProbeIntervalMs = 0
let probeInFlight: Promise<boolean> | null = null
let recoveredHandler: ((message: string) => void) | null = null
const listeners = new Set<() => void>()

function host(): HostWindow {
  return window as unknown as HostWindow
}

function bridge(): ConnectionBridge | undefined {
  return host().workbuddyDesktop
}

function isLocalDesktop(): boolean {
  const api = bridge()
  return Boolean(api?.platform && api.platform !== 'web' && !api.target)
}

function isRemoteDesktop(): boolean {
  return Boolean(bridge()?.target)
}

function emit(): void {
  for (const listener of listeners) listener()
}

function patch(next: Partial<ConnectionBannerState>): void {
  const prev = state
  const updated: ConnectionBannerState = { ...prev, ...next }
  if (
    updated.visible === prev.visible
    && updated.waiting === prev.waiting
    && updated.kind === prev.kind
    && updated.reason === prev.reason
    && updated.detail === prev.detail
    && updated.probing === prev.probing
    && updated.dismissed === prev.dismissed
  ) {
    return
  }
  state = updated
  if (updated.visible) shownInRound = true
  emit()
}

function clearGraceTimer(): void {
  if (graceTimer !== null) {
    window.clearTimeout(graceTimer)
    graceTimer = null
  }
}

function clearConfirmTimer(): void {
  if (confirmTimer !== null) {
    window.clearTimeout(confirmTimer)
    confirmTimer = null
  }
}

function stopProbing(): void {
  if (probeTimer !== null) {
    window.clearInterval(probeTimer)
    probeTimer = null
  }
  activeProbeIntervalMs = 0
}

function desiredProbeIntervalMs(kind: ConnectionKind): number {
  if (isLocalDesktop()) {
    return kind === 'starting' ? LOCAL_STARTUP_PROBE_INTERVAL_MS : LOCAL_PROBE_INTERVAL_MS
  }
  return REMOTE_PROBE_INTERVAL_MS
}

function startProbing(kind: ConnectionKind = state.kind): void {
  const interval = desiredProbeIntervalMs(kind)
  if (probeTimer !== null && activeProbeIntervalMs === interval) return
  stopProbing()
  activeProbeIntervalMs = interval
  probeTimer = window.setInterval(() => {
    if (document.hidden) return
    void probeBackendConnection()
  }, interval)
}

function confirmDelayMs(): number {
  return isLocalDesktop() ? LOCAL_CONFIRM_DELAY_MS : REMOTE_CONFIRM_DELAY_MS
}

function remainingStartupGraceMs(windowMs: number): number {
  if (everConnected) return 0
  const base = monitorStartedAt || Date.now()
  return Math.max(0, windowMs - (Date.now() - base))
}

function scheduleSilentConfirm(delayMs = confirmDelayMs()): void {
  if (confirmTimer !== null || state.waiting) return
  confirmTimer = window.setTimeout(() => {
    confirmTimer = null
    if (!state.waiting && !document.hidden) {
      void probeBackendConnection()
    }
  }, delayMs)
}

function notifyOfflineConfirmed(reason: string): void {
  try {
    window.dispatchEvent(new CustomEvent('wb:connection-offline-confirmed', { detail: { reason } }))
  } catch { /* ignore */ }
}

function enterStarting(): void {
  clearConfirmTimer()
  offlineStreak = 0
  browserOfflinePending = false
  if (state.waiting && state.kind === 'starting') {
    startProbing('starting')
    return
  }
  const remaining = remainingStartupGraceMs(LOCAL_STARTUP_GRACE_MS)
  if (remaining === 0) {
    clearGraceTimer()
    patch({
      waiting: true,
      visible: true,
      kind: 'starting',
      reason: '',
      detail: '',
      dismissed: false,
    })
  } else {
    patch({
      waiting: true,
      visible: false,
      kind: 'starting',
      reason: '',
      detail: '',
      dismissed: false,
    })
    clearGraceTimer()
    graceTimer = window.setTimeout(() => {
      graceTimer = null
      if (state.waiting && state.kind === 'starting') {
        patch({ visible: true })
      }
    }, remaining)
  }
  startProbing('starting')
}

function enterFailed(reason: string, detail: string): void {
  clearGraceTimer()
  clearConfirmTimer()
  // 本机后端启动失败后处于终态，无需后台每 2 秒空转轮询；用户仍可手动点「重试」重新读取状态。
  stopProbing()
  offlineStreak = 0
  browserOfflinePending = false
  patch({
    waiting: true,
    visible: true,
    kind: 'failed',
    reason: reason.trim(),
    detail: detail.trim(),
    dismissed: false,
  })
}

function enterOffline(reason: string, immediate: boolean): void {
  const nextReason = reason || state.reason
  if (state.waiting && state.kind === 'failed') {
    return
  }
  if (state.waiting && state.kind === 'offline') {
    if (immediate && !state.visible) {
      clearGraceTimer()
      patch({ visible: true, reason: nextReason, detail: nextReason })
    } else {
      patch({ reason: nextReason, detail: nextReason })
    }
    startProbing('offline')
    return
  }

  const remaining = immediate
    ? 0
    : remainingStartupGraceMs(isLocalDesktop() ? LOCAL_STARTUP_GRACE_MS : REMOTE_STARTUP_GRACE_MS)
  if (remaining === 0) {
    clearGraceTimer()
    patch({
      waiting: true,
      visible: true,
      kind: 'offline',
      reason: nextReason,
      detail: nextReason,
      dismissed: false,
    })
  } else {
    patch({
      waiting: true,
      visible: false,
      kind: 'offline',
      reason: nextReason,
      detail: nextReason,
      dismissed: false,
    })
    clearGraceTimer()
    graceTimer = window.setTimeout(() => {
      graceTimer = null
      if (state.waiting && state.kind === 'offline') {
        patch({ visible: true })
      }
    }, remaining)
  }
  startProbing('offline')
}

function handleOfflineSignal(reason: string, source: 'network' | 'probe' | 'browser'): void {
  if (state.waiting && state.kind === 'failed') {
    return
  }

  // 本机模式访问 127.0.0.1 回环，电脑断网或切换 Wi-Fi 不影响本机网关。
  if (source === 'browser') {
    if (isLocalDesktop()) return
    browserOfflinePending = true
    if (state.waiting && state.kind === 'offline') {
      enterOffline(reason, true)
      notifyOfflineConfirmed(reason)
      return
    }
    scheduleSilentConfirm(BROWSER_OFFLINE_CONFIRM_DELAY_MS)
    return
  }

  // 本机冷启动阶段遇到普通接口请求失败，不直接升级为红色断连，交由状态探测核实真实阶段。
  if (isLocalDesktop() && !everConnected && source === 'network') {
    if (!state.waiting) {
      enterStarting()
    }
    if (!probeInFlight) {
      void probeBackendConnection()
    }
    return
  }

  if (state.waiting && state.kind === 'offline') {
    enterOffline(reason, everConnected)
    return
  }

  // 单次普通接口报错或慢超时不直接判掉线，先静默复测真实健康状态。
  if (source === 'network') {
    scheduleSilentConfirm()
    return
  }

  // 真实健康探活失败：需连续失败达到阈值（或浏览器已报离线且复测确认失败）才弹出断连提示。
  offlineStreak += 1
  if (!browserOfflinePending && offlineStreak < OFFLINE_STREAK_REQUIRED) {
    scheduleSilentConfirm()
    return
  }

  clearConfirmTimer()
  browserOfflinePending = false
  enterOffline(reason, everConnected)
  notifyOfflineConfirmed(reason)
}

function markConnected(): void {
  clearGraceTimer()
  clearConfirmTimer()
  stopProbing()
  const wasWaiting = state.waiting
  const wasShown = shownInRound
  const wasEverConnected = everConnected
  everConnected = true
  shownInRound = false
  offlineStreak = 0
  browserOfflinePending = false

  if (wasWaiting || state.visible || state.reason || state.detail || state.dismissed) {
    patch({
      visible: false,
      waiting: false,
      kind: 'offline',
      reason: '',
      detail: '',
      probing: false,
      dismissed: false,
    })
  }

  if (wasWaiting) {
    window.dispatchEvent(new CustomEvent('wb:backend-reconnected'))
    void host().wbPortPanel?.sync?.({ force: true })
    void host().wbApp?.refresh?.({ force: false })
    if (wasShown) {
      recoveredHandler?.(wasEverConnected ? t('连接已恢复') : t('已连接上服务器'))
    }
  }
}

function applyBackendStatus(status: BackendStatusPayload | null | undefined): void {
  if (!status) return
  if (isRemoteDesktop()) {
    if (status.phase === 'offline') {
      handleOfflineSignal(status.detail || '', 'probe')
      return
    }
    if (status.phase === 'login') {
      if (typeof window !== 'undefined' && !window.location.pathname.endsWith('/login.html')) {
        window.location.replace(`login.html${window.location.search}`)
        return
      }
      markConnected()
      return
    }
    if (status.phase === 'ready' || status.phase === 'error') {
      markConnected()
      return
    }
  }

  if (status.ready === true) {
    markConnected()
    return
  }

  if (status.failure) {
    enterFailed(status.failure.label || '', status.failure.message || '')
    return
  }

  if (status.phase === 'failed' || status.phase === 'stopped') {
    enterFailed('', status.detail || '')
    return
  }

  if (status.phase === 'offline') {
    handleOfflineSignal(status.detail || '', 'probe')
    return
  }

  if (status.ready === false) {
    // 冷启动阶段走静默宽限；已运行后若单次健康检查未通过，走连续复测防抖而非直接弹窗。
    if (status.phase === 'starting' || !everConnected) {
      enterStarting()
    } else {
      handleOfflineSignal(status.detail || '', 'probe')
    }
  }
}

let healthProbeInflight: Promise<boolean> | null = null

async function probeHealthDirect(): Promise<boolean> {
  if (healthProbeInflight) return healthProbeInflight
  const task = (async () => {
    const controller = typeof AbortController === 'function' ? new AbortController() : null
    const timer = controller ? window.setTimeout(() => controller.abort(), HEALTH_TIMEOUT_MS) : null
    try {
      const response = await fetch('/health', {
        cache: 'no-store',
        headers: { Accept: 'application/json' },
        signal: controller?.signal,
      })
      if (response.status === 404) {
        const fallback = await fetch('/api/panel/status', {
          cache: 'no-store',
          headers: { Accept: 'application/json' },
          signal: controller?.signal,
        })
        if (!fallback.ok) return false
        const payload = (await fallback.json().catch(() => null)) as {
          success?: unknown
          data?: { registered?: unknown } | null
        } | null
        return Boolean(payload?.success === true && typeof payload.data?.registered === 'boolean')
      }
      if (!response.ok) return false
      const payload = (await response.json().catch(() => null)) as { status?: unknown } | null
      return Boolean(payload && typeof payload.status === 'string')
    } catch {
      return false
    } finally {
      if (timer !== null) window.clearTimeout(timer)
    }
  })()
  healthProbeInflight = task
  try {
    return await task
  } finally {
    if (healthProbeInflight === task) healthProbeInflight = null
  }
}

export function reportBackendNetworkStatus(ok: boolean, reason = ''): void {
  if (ok) {
    offlineStreak = 0
    browserOfflinePending = false
    clearConfirmTimer()
    // 桌面端本地未启动完成前不因某个静态查询误判已就绪
    if (isLocalDesktop() && state.waiting && state.kind === 'starting') return
    markConnected()
  } else {
    handleOfflineSignal(reason, 'network')
  }
}

export async function probeBackendConnection(): Promise<boolean> {
  if (probeInFlight) return probeInFlight
  patch({ probing: true })
  const run = (async () => {
    try {
      const api = bridge()
      if (api?.getBackendStatus) {
        const status = await api.getBackendStatus()
        applyBackendStatus(status)
        if (isRemoteDesktop()) return status?.phase !== 'offline'
        return status?.ready === true
      }
      const ok = await probeHealthDirect()
      if (ok) {
        markConnected()
        return true
      }
      handleOfflineSignal('', 'probe')
      return false
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      handleOfflineSignal(message, 'probe')
      return false
    } finally {
      patch({ probing: false })
    }
  })()
  probeInFlight = run.finally(() => {
    probeInFlight = null
  })
  return probeInFlight
}

export function dismissConnectionBanner(): void {
  patch({ dismissed: true })
}

export function setConnectionRecoveredHandler(handler: ((message: string) => void) | null): void {
  recoveredHandler = handler
}

export function startConnectionMonitor(): void {
  if (started || typeof window === 'undefined') return
  started = true
  monitorStartedAt = Date.now()

  if (!isLocalDesktop() && navigator.onLine === false) {
    handleOfflineSignal('', 'browser')
  }

  window.addEventListener('offline', () => {
    handleOfflineSignal('', 'browser')
  })

  window.addEventListener('online', () => {
    browserOfflinePending = false
    if (state.waiting || offlineStreak > 0) void probeBackendConnection()
  })

  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && (state.waiting || offlineStreak > 0)) {
      void probeBackendConnection()
    }
  })

  window.addEventListener('wb:network-status', (event) => {
    const detail = (event as CustomEvent<{ ok?: boolean; reason?: string }>).detail
    if (!detail) return
    reportBackendNetworkStatus(detail.ok === true, detail.reason || '')
  })

  window.addEventListener('wb:backend-status', (event) => {
    const detail = (event as CustomEvent<BackendStatusPayload | null>).detail
    applyBackendStatus(detail)
  })

  const api = bridge()
  api?.onBackendReady?.(() => {
    markConnected()
  })
  api?.onBackendError?.(() => {
    void probeBackendConnection()
  })

  if (api?.getBackendStatus) {
    void probeBackendConnection()
  }
}

export function useConnectionBannerState(): ConnectionBannerState {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => state,
    () => state,
  )
}
