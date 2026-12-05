import { useSyncExternalStore } from 'react'
import { t } from './i18n'

export type ConnectionKind = 'starting' | 'offline' | 'failed'

export type ConnectionBannerState = {
  visible: boolean
  waiting: boolean
  kind: ConnectionKind
  reason: string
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
  wbPortPanel?: { sync?: () => Promise<void> }
}

const LOCAL_PROBE_INTERVAL_MS = 2000
const REMOTE_PROBE_INTERVAL_MS = 5000
const STARTUP_GRACE_MS = 350
const HEALTH_TIMEOUT_MS = 4000

let state: ConnectionBannerState = {
  visible: false,
  waiting: false,
  kind: 'offline',
  reason: '',
  probing: false,
  dismissed: false,
}

let started = false
let everConnected = false
let shownInRound = false
let graceTimer: number | null = null
let probeTimer: number | null = null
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

function stopProbing(): void {
  if (probeTimer !== null) {
    window.clearInterval(probeTimer)
    probeTimer = null
  }
}

function probeIntervalMs(): number {
  return isLocalDesktop() ? LOCAL_PROBE_INTERVAL_MS : REMOTE_PROBE_INTERVAL_MS
}

function startProbing(): void {
  if (probeTimer !== null) return
  probeTimer = window.setInterval(() => {
    if (document.hidden) return
    void probeBackendConnection()
  }, probeIntervalMs())
}

function enterWaiting(kind: ConnectionKind, reason: string, immediate: boolean): void {
  if (state.waiting) {
    const nextReason = reason || state.reason
    const nextKind = kind === 'failed' || state.kind === 'failed'
      ? 'failed'
      : (kind === 'offline' || state.kind === 'offline' ? 'offline' : 'starting')
    if (immediate && !state.visible) {
      clearGraceTimer()
      patch({ visible: true, kind: nextKind, reason: nextReason })
    } else {
      patch({ kind: nextKind, reason: nextReason })
    }
    startProbing()
    return
  }

  if (immediate || everConnected) {
    clearGraceTimer()
    patch({
      waiting: true,
      visible: true,
      kind,
      reason,
      dismissed: false,
    })
  } else {
    patch({
      waiting: true,
      visible: false,
      kind,
      reason,
      dismissed: false,
    })
    clearGraceTimer()
    graceTimer = window.setTimeout(() => {
      graceTimer = null
      if (state.waiting) {
        patch({ visible: true })
      }
    }, STARTUP_GRACE_MS)
  }
  startProbing()
}

function markConnected(): void {
  clearGraceTimer()
  stopProbing()
  const wasWaiting = state.waiting
  const wasShown = shownInRound
  const wasEverConnected = everConnected
  everConnected = true
  shownInRound = false

  if (wasWaiting || state.visible || state.reason || state.dismissed) {
    patch({
      visible: false,
      waiting: false,
      kind: 'offline',
      reason: '',
      probing: false,
      dismissed: false,
    })
  }

  if (wasWaiting) {
    window.dispatchEvent(new CustomEvent('wb:backend-reconnected'))
    void host().wbPortPanel?.sync?.()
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
      enterWaiting('offline', status.detail || '', true)
      return
    }
    if (status.phase === 'ready' || status.phase === 'login' || status.phase === 'error') {
      markConnected()
      return
    }
  }

  if (status.ready === true) {
    markConnected()
    return
  }

  if (status.failure) {
    enterWaiting('failed', status.failure.label || status.failure.message || '', true)
    return
  }

  if (status.phase === 'failed' || status.phase === 'stopped') {
    enterWaiting('failed', '', true)
    return
  }

  if (status.phase === 'offline') {
    enterWaiting('offline', status.detail || '', true)
    return
  }

  if (status.ready === false) {
    enterWaiting('starting', '', false)
  }
}

async function probeHealthDirect(): Promise<boolean> {
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  const timer = controller ? window.setTimeout(() => controller.abort(), HEALTH_TIMEOUT_MS) : null
  try {
    const response = await fetch('/health', {
      cache: 'no-store',
      headers: { Accept: 'application/json' },
      signal: controller?.signal,
    })
    if (!response.ok) return false
    const payload = (await response.json().catch(() => null)) as { status?: unknown } | null
    return Boolean(payload && typeof payload.status === 'string')
  } catch {
    return false
  } finally {
    if (timer !== null) window.clearTimeout(timer)
  }
}

export function reportBackendNetworkStatus(ok: boolean, reason = ''): void {
  if (ok) {
    // 桌面端本地未启动完成前不因某个静态查询误判已就绪
    if (isLocalDesktop() && state.waiting && state.kind === 'starting') return
    markConnected()
  } else {
    enterWaiting('offline', reason, true)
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
      enterWaiting('offline', '', true)
      return false
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      enterWaiting('offline', message, true)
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

  if (navigator.onLine === false) {
    enterWaiting('offline', '', true)
  }

  window.addEventListener('offline', () => {
    enterWaiting('offline', '', true)
  })

  window.addEventListener('online', () => {
    if (state.waiting) void probeBackendConnection()
  })

  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && state.waiting) {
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
