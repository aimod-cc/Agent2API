import { useSyncExternalStore } from 'react'
import { t } from './i18n'
import { activeServer, serverIdentity } from './servers'

export type MobileConnectionState = {
  visible: boolean
  waiting: boolean
  reason: string
  probing: boolean
  dismissed: boolean
}

const PROBE_INTERVAL_MS = 5000
const PROBE_TIMEOUT_MS = 4000
const INITIAL_GRACE_MS = 600

let currentIdentity = typeof window !== 'undefined' ? serverIdentity() : ''
let everConnected = false
let shownInRound = false
let graceTimer: ReturnType<typeof setTimeout> | null = null
let probeTimer: ReturnType<typeof setInterval> | null = null
let probeInFlight: Promise<boolean> | null = null
let listenersInitialized = false

let onToastHandler: ((message: string) => void) | null = null
let onReconnectHandler: (() => void) | null = null

let state: MobileConnectionState = {
  visible: false,
  waiting: false,
  reason: '',
  probing: false,
  dismissed: false,
}

const listeners = new Set<() => void>()

function emit(): void {
  for (const listener of listeners) listener()
}

function patch(next: Partial<MobileConnectionState>): void {
  const updated: MobileConnectionState = { ...state, ...next }
  if (
    updated.visible === state.visible
    && updated.waiting === state.waiting
    && updated.reason === state.reason
    && updated.probing === state.probing
    && updated.dismissed === state.dismissed
  ) {
    return
  }
  state = updated
  if (updated.visible) shownInRound = true
  emit()
}

function clearGraceTimer(): void {
  if (graceTimer !== null) {
    clearTimeout(graceTimer)
    graceTimer = null
  }
}

function stopProbing(): void {
  if (probeTimer !== null) {
    clearInterval(probeTimer)
    probeTimer = null
  }
}

function startProbing(): void {
  if (probeTimer !== null || typeof window === 'undefined') return
  probeTimer = setInterval(() => {
    if (typeof document !== 'undefined' && document.hidden) return
    void probeMobileBackend()
  }, PROBE_INTERVAL_MS)
}

export function setNetworkHandlers(handlers: {
  onToast?: (message: string) => void
  onReconnect?: () => void
}): void {
  onToastHandler = handlers.onToast || null
  onReconnectHandler = handlers.onReconnect || null
}

export function isNetworkEverConnected(): boolean {
  return everConnected
}

export function syncNetworkTarget(identity: string, hasServer: boolean): void {
  if (!hasServer) {
    clearGraceTimer()
    stopProbing()
    currentIdentity = ''
    everConnected = false
    shownInRound = false
    patch({
      visible: false,
      waiting: false,
      reason: '',
      probing: false,
      dismissed: false,
    })
    return
  }
  if (identity !== currentIdentity) {
    clearGraceTimer()
    stopProbing()
    currentIdentity = identity
    everConnected = false
    shownInRound = false
    patch({
      visible: false,
      waiting: false,
      reason: '',
      probing: false,
      dismissed: false,
    })
  }
}

export function beginInitialConnecting(identity = serverIdentity()): void {
  const srv = activeServer()
  if (!srv?.base || identity !== serverIdentity()) return
  syncNetworkTarget(identity, true)
  if (everConnected || state.waiting) return
  if (typeof navigator !== 'undefined' && navigator.onLine === false) {
    markNetworkFailure('', identity)
    return
  }
  patch({ waiting: true, visible: false, reason: '', dismissed: false })
  clearGraceTimer()
  graceTimer = setTimeout(() => {
    graceTimer = null
    if (state.waiting && serverIdentity() === identity) {
      patch({ visible: true })
      startProbing()
      void probeMobileBackend()
    }
  }, INITIAL_GRACE_MS)
}

export function markNetworkFailure(reason = '', identity = serverIdentity()): void {
  const srv = activeServer()
  if (!srv?.base || identity !== serverIdentity()) return
  syncNetworkTarget(identity, true)
  clearGraceTimer()
  const nextDismissed = state.waiting ? state.dismissed : false
  patch({
    waiting: true,
    visible: true,
    reason: reason || state.reason,
    dismissed: nextDismissed,
  })
  startProbing()
}

export function markNetworkSuccess(identity = serverIdentity()): void {
  const srv = activeServer()
  if (!srv?.base || identity !== serverIdentity()) return
  syncNetworkTarget(identity, true)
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
      reason: '',
      probing: false,
      dismissed: false,
    })
  }

  if (wasWaiting) {
    onReconnectHandler?.()
    if (wasShown) {
      onToastHandler?.(wasEverConnected ? t('连接已恢复') : t('已连接上服务器'))
    }
  }
}

export async function probeMobileBackend(): Promise<boolean> {
  const srv = activeServer()
  if (!srv?.base) return false
  if (probeInFlight) return probeInFlight

  const identity = serverIdentity()
  patch({ probing: true })

  const run = (async () => {
    const controller = typeof AbortController === 'function' ? new AbortController() : null
    const timer = controller ? setTimeout(() => controller.abort(), PROBE_TIMEOUT_MS) : null
    try {
      const response = await fetch(`${srv.base}/health`, {
        headers: { Accept: 'application/json' },
        cache: 'no-store',
        signal: controller?.signal,
      })
      if (identity !== serverIdentity()) return false
      if (!response.ok) {
        markNetworkFailure(`HTTP ${response.status}`, identity)
        return false
      }
      const payload = (await response.json().catch(() => null)) as { status?: unknown } | null
      if (!payload || typeof payload.status !== 'string') {
        markNetworkFailure('', identity)
        return false
      }
      markNetworkSuccess(identity)
      return true
    } catch (error) {
      if (identity !== serverIdentity()) return false
      const message = error instanceof Error ? error.message : String(error)
      markNetworkFailure(message, identity)
      return false
    } finally {
      if (timer !== null) clearTimeout(timer)
      patch({ probing: false })
    }
  })()

  probeInFlight = run.finally(() => {
    probeInFlight = null
  })
  return probeInFlight
}

export function dismissMobileConnectionBanner(): void {
  patch({ dismissed: true })
}

function ensureGlobalListeners(): void {
  if (listenersInitialized || typeof window === 'undefined') return
  listenersInitialized = true

  if (typeof navigator !== 'undefined' && navigator.onLine === false && activeServer()?.base) {
    markNetworkFailure()
  }

  window.addEventListener('offline', () => {
    if (activeServer()?.base) markNetworkFailure()
  })

  window.addEventListener('online', () => {
    if (state.waiting && activeServer()?.base) {
      void probeMobileBackend()
    }
  })

  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && state.waiting && activeServer()?.base) {
        void probeMobileBackend()
      }
    })
  }
}

export function useMobileConnection(): MobileConnectionState {
  ensureGlobalListeners()
  return useSyncExternalStore(
    listener => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => state,
    () => state,
  )
}

if (typeof window !== 'undefined') {
  ensureGlobalListeners()
}
