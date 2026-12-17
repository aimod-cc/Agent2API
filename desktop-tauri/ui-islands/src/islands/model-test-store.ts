import * as React from 'react'

export type ConnectivityTestStatus = 'queued' | 'running' | 'ok' | 'fail'

export type LastConnectivityBadge = {
  status: ConnectivityTestStatus
  ttftMs?: number | null
  totalMs?: number | null
  httpStatus?: number | null
  summary: string
  at: string
}

const store = new Map<string, LastConnectivityBadge>()
const listeners = new Set<() => void>()
let revision = 0

function makeKey(provider: string, modelId: string): string {
  return `${provider}\u0001${modelId}`
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function formatNowHm(): string {
  const now = new Date()
  return `${String(now.getHours()).padStart(2, '0')}:${String(now.getMinutes()).padStart(2, '0')}`
}

export function setLastConnectivityTest(
  provider: string,
  modelId: string,
  badge: Omit<LastConnectivityBadge, 'at'> & { at?: string },
): void {
  store.set(makeKey(provider, modelId), {
    ...badge,
    at: badge.at ?? formatNowHm(),
  })
  revision += 1
  for (const listener of listeners) listener()
}

export function getLastConnectivityTest(
  provider: string,
  modelId: string,
): LastConnectivityBadge | undefined {
  return store.get(makeKey(provider, modelId))
}

export function useLastConnectivityTest(
  provider: string,
  modelId: string,
): LastConnectivityBadge | undefined {
  const key = makeKey(provider, modelId)
  React.useSyncExternalStore(subscribe, () => revision)
  return store.get(key)
}

export function clearConnectivityTests(): void {
  store.clear()
  revision += 1
  for (const listener of listeners) listener()
}
