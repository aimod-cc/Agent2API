import {
  fetchCustomProviders,
  fetchHomeCheckinSummary,
  fetchKeys,
  fetchManageModels,
  fetchRoutingConfig,
  fetchRoutingQueue,
  fetchStatsSummary,
  getActiveVoucher,
  getFullCheckinCenter,
  type CheckinCenter,
  type CheckinCenterPayload,
  type CustomProviderRecord,
  type KeysPayload,
  type ManageView,
  type RouteQueuePayload,
  type RouteSettings,
  type StatsRange,
  type StatsSummary,
} from './api'
import { fetchTaskJobs, fetchTaskPlugins } from './api-task-plugins'
import { syncProviderLabels } from './format'
import { syncPricingDisplay } from './pricing'
import { activeServer, serverIdentity } from './servers'
import type { ActiveVoucherPayload } from '../../../ui-shared/checkin-voucher'
import type { TaskJob, TaskPlugin, TaskProxyOption } from '../../../ui-shared/task-plugins-types'

export const TTL_DASHBOARD_STATS_MS = 60_000
export const TTL_DASHBOARD_CHECKIN_MS = 60_000
export const TTL_CHECKIN_CENTER_MS = 60_000
export const TTL_CHECKIN_VOUCHER_MS = 300_000
export const TTL_KEYS_MS = 45_000
export const TTL_MODELS_MS = 90_000
export const TTL_ROUTING_CONFIG_MS = 60_000
export const TTL_ROUTING_QUEUE_MS = 45_000
export const TTL_SCHEDULED_MS = 45_000

const PRELOAD_INITIAL_DELAY_MS = 450
const PRELOAD_STAGE_GAP_MS = 180

type CacheEntry<T> = {
  data: T
  fetchedAt: number
}

export type CachedModelsData = {
  manage: ManageView
  customProviders: CustomProviderRecord[]
}

export type CachedScheduledData = {
  plugins: TaskPlugin[]
  jobs: TaskJob[]
  proxies: TaskProxyOption[]
}

type PageCacheBridge = {
  getNavTabs: () => readonly string[]
  isAuthLost: () => boolean
  getKeysData: () => KeysPayload | null
  getKeysMutationSeq: () => number
  setKeysData: (
    keysData: KeysPayload | null,
    options?: { mutation?: boolean; expectedSeq?: number },
  ) => void
}

let bridge: PageCacheBridge | null = null

export function configurePageCacheBridge(next: PageCacheBridge): void {
  bridge = next
}

let generation = 0
let preloadedIdentity = ''
let preloadTimer: ReturnType<typeof setTimeout> | null = null
let preloadRunSeq = 0

let dashboardStats = new Map<StatsRange, CacheEntry<StatsSummary>>()
let dashboardCheckin: CacheEntry<CheckinCenterPayload> | null = null
let checkinCenter: CacheEntry<CheckinCenter> | null = null
let checkinVoucher: CacheEntry<ActiveVoucherPayload | null> | null = null
let keysFetchedAt = 0
let modelsCache: CacheEntry<CachedModelsData> | null = null
let routingConfigCache: CacheEntry<RouteSettings> | null = null
let routingQueueCache = new Map<string, CacheEntry<RouteQueuePayload>>()
let scheduledCache: CacheEntry<CachedScheduledData> | null = null

const inFlight = new Map<string, Promise<unknown>>()
const listeners = new Set<() => void>()

function emit(): void {
  for (const listener of listeners) listener()
}

export function subscribePageCache(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function isFreshEntry<T>(entry: CacheEntry<T> | null | undefined, ttlMs: number): boolean {
  return Boolean(entry && entry.fetchedAt > 0 && Date.now() - entry.fetchedAt < ttlMs)
}

function routeModelKey(model?: string): string {
  return (model || '').trim()
}

export function resetMobilePageCache(): void {
  generation += 1
  preloadedIdentity = ''
  preloadRunSeq += 1
  if (preloadTimer) {
    clearTimeout(preloadTimer)
    preloadTimer = null
  }
  dashboardStats = new Map()
  dashboardCheckin = null
  checkinCenter = null
  checkinVoucher = null
  keysFetchedAt = 0
  modelsCache = null
  routingConfigCache = null
  routingQueueCache = new Map()
  scheduledCache = null
  inFlight.clear()
  emit()
}

/** 保留现有缓存画面，仅将早于 cutoff 的缓存标记为待静默更新（用于全局刷新或断线重连） */
export function markMobilePageCacheStale(cutoff = Date.now()): void {
  for (const [k, entry] of dashboardStats.entries()) {
    if (entry.fetchedAt < cutoff) dashboardStats.set(k, { ...entry, fetchedAt: 0 })
  }
  if (dashboardCheckin && dashboardCheckin.fetchedAt < cutoff) {
    dashboardCheckin = { ...dashboardCheckin, fetchedAt: 0 }
  }
  if (checkinCenter && checkinCenter.fetchedAt < cutoff) {
    checkinCenter = { ...checkinCenter, fetchedAt: 0 }
  }
  if (keysFetchedAt < cutoff) keysFetchedAt = 0
  if (modelsCache && modelsCache.fetchedAt < cutoff) {
    modelsCache = { ...modelsCache, fetchedAt: 0 }
  }
  if (routingConfigCache && routingConfigCache.fetchedAt < cutoff) {
    routingConfigCache = { ...routingConfigCache, fetchedAt: 0 }
  }
  for (const [k, entry] of routingQueueCache.entries()) {
    if (entry.fetchedAt < cutoff) routingQueueCache.set(k, { ...entry, fetchedAt: 0 })
  }
  if (scheduledCache && scheduledCache.fetchedAt < cutoff) {
    scheduledCache = { ...scheduledCache, fetchedAt: 0 }
  }
  emit()
}

export function syncKeysCacheTimestamp(hasData: boolean): void {
  keysFetchedAt = hasData ? Date.now() : 0
}

export function isKeysCacheFresh(): boolean {
  return Boolean(
    bridge?.getKeysData()
    && keysFetchedAt > 0
    && Date.now() - keysFetchedAt < TTL_KEYS_MS,
  )
}

export function invalidateCheckinCache(): void {
  if (checkinCenter) checkinCenter = { ...checkinCenter, fetchedAt: 0 }
  if (dashboardCheckin) dashboardCheckin = { ...dashboardCheckin, fetchedAt: 0 }
  emit()
}

export function invalidateRoutingQueueCache(): void {
  for (const [k, entry] of routingQueueCache.entries()) {
    routingQueueCache.set(k, { ...entry, fetchedAt: 0 })
  }
  emit()
}

export function invalidateModelsCache(): void {
  if (modelsCache) modelsCache = { ...modelsCache, fetchedAt: 0 }
  emit()
}

function dedupe<T>(key: string, force: boolean, runner: () => Promise<T>): Promise<T> {
  if (!force) {
    const existing = inFlight.get(key)
    if (existing) return existing as Promise<T>
  }
  const gen = generation
  const promise = runner().finally(() => {
    if (generation === gen && inFlight.get(key) === promise) {
      inFlight.delete(key)
    }
  })
  inFlight.set(key, promise)
  return promise
}

/* ─── 总览统计与签到概览 ─────────────────────────────────── */

export function getCachedDashboardStats(range: StatsRange): StatsSummary | null {
  return dashboardStats.get(range)?.data ?? null
}

export function isDashboardStatsFresh(range: StatsRange): boolean {
  return isFreshEntry(dashboardStats.get(range), TTL_DASHBOARD_STATS_MS)
}

export async function loadCachedDashboardStats(
  range: StatsRange,
  options?: { force?: boolean },
): Promise<StatsSummary> {
  const force = Boolean(options?.force)
  if (!force && isDashboardStatsFresh(range)) {
    return dashboardStats.get(range)!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe(`dashboard:stats:${range}`, force, async () => {
    const data = await fetchStatsSummary(range)
    if (serverIdentity() === id && generation === gen) {
      dashboardStats.set(range, { data, fetchedAt: Date.now() })
      if (data && (data.currency || data.exchangeRate || data.fx)) {
        syncPricingDisplay({
          currency: data.currency,
          exchangeRate: data.exchangeRate,
          fx: data.fx,
        })
      }
      emit()
    }
    return data
  })
}

export function getCachedDashboardCheckin(): CheckinCenterPayload | null {
  return dashboardCheckin?.data ?? null
}

export function isDashboardCheckinFresh(): boolean {
  return isFreshEntry(dashboardCheckin, TTL_DASHBOARD_CHECKIN_MS)
}

export function updateCachedDashboardCheckin(data: CheckinCenterPayload): void {
  dashboardCheckin = { data, fetchedAt: Date.now() }
  emit()
}

export async function loadCachedDashboardCheckin(
  options?: { force?: boolean },
): Promise<CheckinCenterPayload> {
  const force = Boolean(options?.force)
  if (!force && isDashboardCheckinFresh()) {
    return dashboardCheckin!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe('dashboard:checkin', force, async () => {
    const data = await fetchHomeCheckinSummary()
    if (serverIdentity() === id && generation === gen) {
      dashboardCheckin = { data, fetchedAt: Date.now() }
      emit()
    }
    return data
  })
}

/* ─── 签到中心与福利兑换码 ───────────────────────────────── */

export function getCachedCheckinCenter(): CheckinCenter | null {
  return checkinCenter?.data ?? null
}

export function isCheckinCenterFresh(): boolean {
  return isFreshEntry(checkinCenter, TTL_CHECKIN_CENTER_MS)
}

export async function loadCachedCheckinCenter(
  options?: { force?: boolean },
): Promise<CheckinCenter> {
  const force = Boolean(options?.force)
  if (!force && isCheckinCenterFresh()) {
    return checkinCenter!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe('checkin:center', force, async () => {
    const next = await getFullCheckinCenter()
    if (serverIdentity() === id && generation === gen) {
      syncProviderLabels(next.auto?.providerOptions)
      syncProviderLabels(next.daily?.providers)
      const now = Date.now()
      checkinCenter = { data: next, fetchedAt: now }
      dashboardCheckin = {
        data: {
          daily: {
            todayDone: next.daily?.todayDone ?? 0,
            todayEligible: next.daily?.todayEligible ?? 0,
          },
          auto: {
            enabled: Boolean(next.auto?.enabled),
          },
        },
        fetchedAt: now,
      }
      emit()
    }
    return next
  })
}

export function getCachedCheckinVoucher(): ActiveVoucherPayload | null | undefined {
  return checkinVoucher ? checkinVoucher.data : undefined
}

export function isCheckinVoucherFresh(): boolean {
  return isFreshEntry(checkinVoucher, TTL_CHECKIN_VOUCHER_MS)
}

export function updateCachedCheckinVoucher(payload: ActiveVoucherPayload | null): void {
  checkinVoucher = { data: payload, fetchedAt: Date.now() }
  emit()
}

export async function loadCachedCheckinVoucher(
  options?: { force?: boolean },
): Promise<ActiveVoucherPayload | null> {
  const force = Boolean(options?.force)
  if (!force && isCheckinVoucherFresh()) {
    return checkinVoucher!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe('checkin:voucher', force, async () => {
    const raw = await getActiveVoucher()
    const payload = raw && typeof raw === 'object' ? raw : null
    if (serverIdentity() === id && generation === gen) {
      checkinVoucher = { data: payload, fetchedAt: Date.now() }
      emit()
    }
    return payload
  })
}

/* ─── 网关 Key ───────────────────────────────────────────── */

export async function loadCachedKeys(
  options?: { force?: boolean },
): Promise<KeysPayload> {
  const force = Boolean(options?.force)
  const existing = bridge?.getKeysData()
  if (!force && existing && isKeysCacheFresh()) {
    return existing
  }
  const id = serverIdentity()
  const gen = generation
  const mutationSeq = bridge?.getKeysMutationSeq() ?? 0
  return dedupe('keys', force, async () => {
    const res = await fetchKeys()
    if (serverIdentity() === id && generation === gen) {
      if (bridge?.getKeysMutationSeq() === mutationSeq) {
        bridge.setKeysData(res, { expectedSeq: mutationSeq })
        keysFetchedAt = Date.now()
        emit()
      }
    }
    return res
  })
}

/* ─── 模型管理 ───────────────────────────────────────────── */

export function getCachedModels(): CachedModelsData | null {
  return modelsCache?.data ?? null
}

export function isModelsCacheFresh(): boolean {
  return isFreshEntry(modelsCache, TTL_MODELS_MS)
}

export function updateCachedModels(patch: Partial<CachedModelsData>): void {
  if (!modelsCache) {
    if (patch.manage) {
      modelsCache = {
        data: { manage: patch.manage, customProviders: patch.customProviders || [] },
        fetchedAt: Date.now(),
      }
      emit()
    }
    return
  }
  modelsCache = {
    data: {
      manage: patch.manage ?? modelsCache.data.manage,
      customProviders: patch.customProviders ?? modelsCache.data.customProviders,
    },
    fetchedAt: Date.now(),
  }
  emit()
}

export async function loadCachedModels(
  options?: { force?: boolean },
): Promise<CachedModelsData> {
  const force = Boolean(options?.force)
  if (!force && isModelsCacheFresh()) {
    return modelsCache!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe('models', force, async () => {
    const [res, customRes] = await Promise.all([
      fetchManageModels(),
      fetchCustomProviders().catch(() => ({ providers: [] as CustomProviderRecord[] })),
    ])
    const customs = Array.isArray(customRes?.providers) ? customRes.providers : []
    const bundle: CachedModelsData = { manage: res, customProviders: customs }
    if (serverIdentity() === id && generation === gen) {
      syncProviderLabels([
        ...(res.providers || []),
        ...customs.map(cp => ({ provider: cp.id, providerLabel: cp.name || cp.id })),
      ])
      const extra = res as {
        pricingSettings?: {
          currency?: 'usd' | 'cny'
          fx?: { rate: number; updatedAt: number; stale: boolean; fallback: boolean }
        }
      }
      if (extra?.pricingSettings) {
        syncPricingDisplay({
          currency: extra.pricingSettings.currency,
          exchangeRate: extra.pricingSettings.fx?.rate,
          fx: extra.pricingSettings.fx,
        })
      }
      modelsCache = { data: bundle, fetchedAt: Date.now() }
      emit()
    }
    return bundle
  })
}

/* ─── 路由策略与候选队列 ─────────────────────────────────── */

export function getCachedRoutingConfig(): RouteSettings | null {
  return routingConfigCache?.data ?? null
}

export function getCachedRoutingQueue(model?: string): RouteQueuePayload | null {
  return routingQueueCache.get(routeModelKey(model))?.data ?? null
}

export function isRoutingCacheFresh(model?: string): boolean {
  return (
    isFreshEntry(routingConfigCache, TTL_ROUTING_CONFIG_MS)
    && isFreshEntry(routingQueueCache.get(routeModelKey(model)), TTL_ROUTING_QUEUE_MS)
  )
}

export function updateCachedRoutingConfig(config: RouteSettings): void {
  routingConfigCache = { data: config, fetchedAt: Date.now() }
  emit()
}

export function updateCachedRoutingQueue(model: string | undefined, queue: RouteQueuePayload): void {
  routingQueueCache.set(routeModelKey(model), { data: queue, fetchedAt: Date.now() })
  emit()
}

export async function loadCachedRouting(
  model?: string,
  options?: { force?: boolean },
): Promise<{ config: RouteSettings; queue: RouteQueuePayload }> {
  const force = Boolean(options?.force)
  const key = routeModelKey(model)
  if (!force && isRoutingCacheFresh(key)) {
    return {
      config: routingConfigCache!.data,
      queue: routingQueueCache.get(key)!.data,
    }
  }
  const id = serverIdentity()
  const gen = generation
  const [config, queue] = await Promise.all([
    !force && isFreshEntry(routingConfigCache, TTL_ROUTING_CONFIG_MS)
      ? Promise.resolve(routingConfigCache!.data)
      : dedupe('routing:config', force, async () => {
          const cfg = await fetchRoutingConfig()
          if (serverIdentity() === id && generation === gen) {
            routingConfigCache = { data: cfg, fetchedAt: Date.now() }
            emit()
          }
          return cfg
        }),
    !force && isFreshEntry(routingQueueCache.get(key), TTL_ROUTING_QUEUE_MS)
      ? Promise.resolve(routingQueueCache.get(key)!.data)
      : dedupe(`routing:queue:${key}`, force, async () => {
          const q = await fetchRoutingQueue(key || undefined)
          if (serverIdentity() === id && generation === gen) {
            routingQueueCache.set(key, { data: q, fetchedAt: Date.now() })
            emit()
          }
          return q
        }),
  ])
  return { config, queue }
}

/* ─── 定时任务 ───────────────────────────────────────────── */

export function getCachedScheduled(): CachedScheduledData | null {
  return scheduledCache?.data ?? null
}

export function isScheduledCacheFresh(): boolean {
  return isFreshEntry(scheduledCache, TTL_SCHEDULED_MS)
}

export async function loadCachedScheduled(
  options?: { force?: boolean },
): Promise<CachedScheduledData> {
  const force = Boolean(options?.force)
  if (!force && isScheduledCacheFresh()) {
    return scheduledCache!.data
  }
  const id = serverIdentity()
  const gen = generation
  return dedupe('scheduled', force, async () => {
    const [pluginsRes, jobsRes] = await Promise.all([
      fetchTaskPlugins(),
      fetchTaskJobs(),
    ])
    const bundle: CachedScheduledData = {
      plugins: pluginsRes.plugins || [],
      jobs: jobsRes.jobs || [],
      proxies: jobsRes.proxies || [],
    }
    if (serverIdentity() === id && generation === gen) {
      scheduledCache = { data: bundle, fetchedAt: Date.now() }
      emit()
    }
    return bundle
  })
}

/* ─── 启动后异步静默预加载 ───────────────────────────────── */

function waitMs(ms: number): Promise<void> {
  return new Promise(resolve => {
    setTimeout(resolve, ms)
  })
}

function canContinuePreload(identity: string, gen: number, runSeq: number): boolean {
  if (runSeq !== preloadRunSeq) return false
  if (gen !== generation) return false
  if (serverIdentity() !== identity) return false
  if (!activeServer()?.base) return false
  if (bridge?.isAuthLost()) return false
  return true
}

/**
 * 首屏主流程完成后触发一次温和的分阶段静默预加载：
 * - 不抢首屏带宽（延迟 450ms 后启动）
 * - 分批错峰执行，避免同时打满远端网关
 * - 全部静默吞错，不弹窗、不干扰主交互
 */
export function scheduleMobilePreload(identity: string): void {
  if (!identity || preloadedIdentity === identity) return
  if (!activeServer()?.base || bridge?.isAuthLost()) return
  preloadedIdentity = identity
  if (preloadTimer) {
    clearTimeout(preloadTimer)
    preloadTimer = null
  }
  const gen = generation
  const runSeq = ++preloadRunSeq

  const start = () => {
    preloadTimer = null
    void runStagedPreload(identity, gen, runSeq)
  }

  preloadTimer = setTimeout(() => {
    if (typeof window !== 'undefined' && 'requestIdleCallback' in window) {
      ;(window as Window & {
        requestIdleCallback: (cb: () => void, opts?: { timeout: number }) => number
      }).requestIdleCallback(start, { timeout: 800 })
    } else {
      start()
    }
  }, PRELOAD_INITIAL_DELAY_MS)
}

async function runStagedPreload(identity: string, gen: number, runSeq: number): Promise<void> {
  if (!canContinuePreload(identity, gen, runSeq)) return
  const navTabs = bridge?.getNavTabs() || []

  // 第 1 批：Key 列表 + 底部导航中的签到中心（高频入口）
  const stage1: Array<Promise<unknown>> = []
  if (!isKeysCacheFresh()) {
    stage1.push(loadCachedKeys().catch(() => {}))
  }
  if (navTabs.includes('checkin') && !isCheckinCenterFresh()) {
    stage1.push(loadCachedCheckinCenter().catch(() => {}))
  }
  if (stage1.length > 0) {
    await Promise.allSettled(stage1)
  }

  if (!canContinuePreload(identity, gen, runSeq)) return
  await waitMs(PRELOAD_STAGE_GAP_MS)
  if (!canContinuePreload(identity, gen, runSeq)) return

  // 第 2 批：模型管理
  if (!isModelsCacheFresh()) {
    await loadCachedModels().catch(() => {})
  }

  if (!canContinuePreload(identity, gen, runSeq)) return
  await waitMs(PRELOAD_STAGE_GAP_MS)
  if (!canContinuePreload(identity, gen, runSeq)) return

  // 第 3 批：路由策略与全局队列（以及若用户把定时任务放进底栏则一并预热）
  const stage3: Array<Promise<unknown>> = []
  if (!isRoutingCacheFresh('')) {
    stage3.push(loadCachedRouting('').catch(() => {}))
  }
  if (navTabs.includes('scheduled') && !isScheduledCacheFresh()) {
    stage3.push(loadCachedScheduled().catch(() => {}))
  }
  if (stage3.length > 0) {
    await Promise.allSettled(stage3)
  }
}
