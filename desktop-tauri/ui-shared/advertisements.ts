import * as React from 'react'

export type AdvertisementCopy = { title: string; description: string; linkLabel: string; tags: string[]; note: string }
export type Advertisement = {
  id: string
  category: 'provider' | 'proxy'
  presetKey: string
  order: number
  startsAt: number | null
  endsAt: number | null
  url: string
  imageUrl: string
  imageDarkUrl: string
  tone: 'gold' | 'blue' | 'neutral'
  translations: Record<string, AdvertisementCopy>
}

type Snapshot = {
  schemaVersion: number; revision: number; enabled: boolean; serverTime?: number; expiresInSeconds: number; items: Advertisement[]
}
type Reader = () => Promise<unknown>
const EMPTY: readonly Advertisement[] = []
const listeners = new Set<() => void>()
let reader: Reader | null = null
let identity = () => ''
let sourceIdentity = ''
let current: readonly Advertisement[] = EMPTY
let currentKey = ''
let requestGeneration = 0
let inFlight = false
let lastFetchedAt = 0
let refreshDelayMs = 300_000
let timer: ReturnType<typeof setTimeout> | null = null
let expiryTimer: ReturnType<typeof setTimeout> | null = null
let visibilityBound = false

const MIN_REFRESH_MS = 60_000
const MAX_REFRESH_MS = 3_600_000
const DEFAULT_REFRESH_MS = 300_000

function clearPollTimer(): void {
  if (timer) { clearTimeout(timer); timer = null }
}

function scheduleNextPoll(): void {
  clearPollTimer()
  if (!listeners.size || (typeof document !== 'undefined' && document.hidden)) return
  timer = setTimeout(() => {
    timer = null
    if (listeners.size && (typeof document === 'undefined' || !document.hidden)) void refresh()
  }, refreshDelayMs)
}

function onVisibilityChange(): void {
  if (!listeners.size) { clearPollTimer(); return }
  if (typeof document !== 'undefined' && document.hidden) {
    clearPollTimer()
    return
  }
  const age = lastFetchedAt ? Date.now() - lastFetchedAt : refreshDelayMs
  if (age >= refreshDelayMs) void refresh()
  else scheduleNextPoll()
}

function ensureVisibilityListener(): void {
  if (visibilityBound || typeof document === 'undefined') return
  visibilityBound = true
  document.addEventListener('visibilitychange', onVisibilityChange)
}

export function configureAdvertisements(read: Reader, source: () => string): void {
  reader = read
  identity = source
  resetAdvertisements()
}

export function resetAdvertisements(): void {
  const nextSource = identity()
  const switched = sourceIdentity !== '' && nextSource !== sourceIdentity
  requestGeneration++
  inFlight = false
  lastFetchedAt = 0
  refreshDelayMs = DEFAULT_REFRESH_MS
  clearPollTimer()
  if (expiryTimer) { clearTimeout(expiryTimer); expiryTimer = null }
  sourceIdentity = nextSource
  if (switched) publish(EMPTY)
  if (reader && listeners.size > 0) void refresh()
}

function publish(items: readonly Advertisement[]): void {
  if (items.length === 0 && current.length === 0) return
  const nextKey = items.length ? JSON.stringify(items) : ''
  if (nextKey === currentKey) return
  currentKey = nextKey
  current = items
  for (const listener of listeners) listener()
}

function activeItemsAt(items: readonly Advertisement[], serverTime: number): readonly Advertisement[] {
  return items
    .filter(ad => (ad.startsAt === null || ad.startsAt <= serverTime) && (ad.endsAt === null || ad.endsAt > serverTime))
    .sort((left, right) => left.order - right.order || left.id.localeCompare(right.id))
}

const MAX_TIMEOUT_MS = 24 * 60 * 60 * 1000

function scheduleNextEnd(items: readonly Advertisement[], serverTime: number, started: number): void {
  if (expiryTimer) { clearTimeout(expiryTimer); expiryTimer = null }
  const endTimes = items.filter(ad => ad.endsAt !== null).map(ad => started + ad.endsAt! - serverTime)
  if (!endTimes.length) return
  const nextEnd = Math.min(...endTimes)
  const delay = Math.min(MAX_TIMEOUT_MS, Math.max(0, nextEnd - performance.now()) + 1)
  expiryTimer = setTimeout(() => {
    const nowServerTime = serverTime + Math.max(0, performance.now() - started)
    const remaining = activeItemsAt(items, nowServerTime)
    if (remaining.length !== items.length) publish(remaining)
    if (remaining.length) scheduleNextEnd(remaining, nowServerTime, performance.now())
    if (listeners.size) void refresh()
  }, delay)
}

async function refresh(): Promise<void> {
  if (sourceIdentity !== identity()) { resetAdvertisements(); return }
  if (!reader || inFlight) return
  inFlight = true
  const generation = requestGeneration
  const source = sourceIdentity
  const started = performance.now()
  try {
    const result = await reader() as Snapshot
    if (generation !== requestGeneration || source !== identity()) return
    if (!result || result.schemaVersion !== 1 || typeof result.enabled !== 'boolean'
      || typeof result.expiresInSeconds !== 'number' || !Number.isFinite(result.expiresInSeconds)
      || result.expiresInSeconds < 0 || result.expiresInSeconds > 3600 || !Array.isArray(result.items) || result.items.length > 100) {
      return
    }
    const nextDelay = Math.min(MAX_REFRESH_MS, Math.max(MIN_REFRESH_MS, Math.round(result.expiresInSeconds * 1000) || DEFAULT_REFRESH_MS))
    refreshDelayMs = nextDelay
    lastFetchedAt = Date.now()
    const serverTime = result.serverTime
    if (!result.enabled) {
      if (expiryTimer) { clearTimeout(expiryTimer); expiryTimer = null }
      publish(EMPTY)
      return
    }
    if (typeof serverTime !== 'number') return
    const items = activeItemsAt(result.items.filter(validAdvertisement), serverTime)
    publish(items)
    scheduleNextEnd(items, serverTime, started)
  } catch {
    // 读取失败时保留上一次明确获得的展示状态，不因临时网络或桥接异常清空广告。
  } finally {
    if (generation === requestGeneration) {
      inFlight = false
      scheduleNextPoll()
    }
  }
}

function validAdvertisement(ad: Advertisement): boolean {
  if (!ad || typeof ad.id !== 'string' || typeof ad.presetKey !== 'string'
    || !['provider', 'proxy'].includes(ad.category) || !['gold', 'blue', 'neutral'].includes(ad.tone)
    || !Number.isInteger(ad.order) || !safeLink(ad.url) || !safeImage(ad.imageUrl) || !safeImage(ad.imageDarkUrl)
    || !ad.translations || typeof ad.translations !== 'object') return false
  return Object.entries(ad.translations).every(([locale, copy]) => ['zh-Hans', 'zh-Hant', 'en', 'ja', 'ko', 'pt-BR'].includes(locale)
    && copy && typeof copy.title === 'string' && typeof copy.description === 'string' && typeof copy.linkLabel === 'string'
    && typeof copy.note === 'string' && Array.isArray(copy.tags) && copy.tags.every(tag => typeof tag === 'string'))
    && Boolean(ad.translations['zh-Hans'])
}

function safeLink(value: unknown): boolean {
  if (typeof value !== 'string') return false
  try { const url = new URL(value); return url.protocol === 'https:' && !url.username && !url.password } catch { return false }
}

function safeImage(value: unknown): boolean {
  if (value === '') return true
  if (typeof value !== 'string') return false
  if (/^assets\/(?:[\w-]+\/)*[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(value)) return true
  try {
    const url = new URL(value)
    if (url.search || url.hash) return false
    if (url.origin === 'https://agent2api.dev') {
      return /^\/(?:ad-assets\/[\w-]+\.(?:png|jpg|jpeg|webp)|api\/media\/[a-f0-9-]+\.(?:png|jpg|webp))$/.test(url.pathname)
    }
    if (url.origin === 'https://cdn.agent2api.dev') {
      return /^\/advertisements\/[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(url.pathname)
    }
    return false
  } catch { return false }
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  ensureVisibilityListener()
  const stale = !lastFetchedAt || Date.now() - lastFetchedAt >= MIN_REFRESH_MS
  if (stale) void refresh()
  else scheduleNextPoll()
  return () => {
    listeners.delete(listener)
    if (!listeners.size) clearPollTimer()
  }
}

export function useAdvertisements(): readonly Advertisement[] {
  return React.useSyncExternalStore(subscribe, () => current, () => EMPTY)
}

export function advertisements(): readonly Advertisement[] { return current }

export function advertisementCopy(ad: Advertisement): AdvertisementCopy {
  const api = (window as unknown as { wbI18n?: { locale?: () => string } }).wbI18n
  const locale = api?.locale?.() || 'zh-Hans'
  return ad.translations[locale] || ad.translations['zh-Hans']
}
