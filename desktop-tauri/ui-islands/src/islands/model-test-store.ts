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

type ConnectivityEntry = {
  badge: LastConnectivityBadge
  runToken?: string
  previous?: LastConnectivityBadge
}

const store = new Map<string, ConnectivityEntry>()
const listeners = new Set<() => void>()
let revision = 0

function makeKey(provider: string, modelId: string): string {
  return `${provider}\u0001${modelId}`
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function emit(): void {
  revision += 1
  for (const listener of listeners) listener()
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
    badge: {
      ...badge,
      at: badge.at ?? formatNowHm(),
    },
  })
  emit()
}

/** 标记一次连通性测试开始：保留此前已完成结果，以便中止或关闭弹窗时无损恢复。 */
export function beginConnectivityTest(
  provider: string,
  modelId: string,
  runToken: string,
  summary: string,
  status: 'queued' | 'running' = 'running',
): void {
  const key = makeKey(provider, modelId)
  const existing = store.get(key)
  const previous = existing
    ? (existing.badge.status === 'ok' || existing.badge.status === 'fail' ? existing.badge : existing.previous)
    : undefined
  store.set(key, {
    badge: {
      status,
      summary,
      at: formatNowHm(),
    },
    runToken,
    previous,
  })
  emit()
}

/** 仅当仍属于同一在途批次时更新进行中提示，避免旧请求或已中止请求回写覆盖。 */
export function updateConnectivityRunning(
  provider: string,
  modelId: string,
  runToken: string,
  summary: string,
): void {
  const key = makeKey(provider, modelId)
  const existing = store.get(key)
  if (!existing || existing.runToken !== runToken) return
  if (existing.badge.status !== 'running' && existing.badge.status !== 'queued') return
  store.set(key, {
    ...existing,
    badge: {
      ...existing.badge,
      summary,
    },
  })
  emit()
}

/** 提交本次连通性测试终态：若已被更新批次接管或已中止则直接丢弃。 */
export function finishConnectivityTest(
  provider: string,
  modelId: string,
  runToken: string,
  badge: Omit<LastConnectivityBadge, 'at'> & { at?: string },
): void {
  const key = makeKey(provider, modelId)
  const existing = store.get(key)
  if (existing?.runToken && existing.runToken !== runToken) return
  if (!existing && runToken) {
    // 已被中止清理掉的批次不再写入终态
    // （直接调用 setLastConnectivityTest 的场景仍允许写入）
    return
  }
  store.set(key, {
    badge: {
      ...badge,
      at: badge.at ?? formatNowHm(),
    },
  })
  emit()
}

/** 中止或关闭测试弹窗时清理该批次仍在进行的占位状态，并恢复之前的已完成结果。 */
export function cancelConnectivityRun(runToken: string): void {
  if (!runToken) return
  let changed = false
  for (const [key, entry] of store.entries()) {
    if (entry.runToken !== runToken) continue
    if (entry.badge.status !== 'running' && entry.badge.status !== 'queued') continue
    if (entry.previous) {
      store.set(key, { badge: entry.previous })
    } else {
      store.delete(key)
    }
    changed = true
  }
  if (changed) emit()
}

export function getLastConnectivityTest(
  provider: string,
  modelId: string,
): LastConnectivityBadge | undefined {
  return store.get(makeKey(provider, modelId))?.badge
}

export function useLastConnectivityTest(
  provider: string,
  modelId: string,
): LastConnectivityBadge | undefined {
  const key = makeKey(provider, modelId)
  React.useSyncExternalStore(subscribe, () => revision)
  return store.get(key)?.badge
}

export function clearConnectivityTests(): void {
  store.clear()
  emit()
}
