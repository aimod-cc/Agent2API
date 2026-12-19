import { t } from '../i18n'
import { runBounded } from './bounded-run'
import { bridgeApi, errorMessage, loadCenter, patch, store, toast, type OnboardingCache } from './checkin-store'
import { currentOnboardingCache, normalizeOnboardingTasks } from './checkin-onboarding-cache'

export function onboardingOf(id: string): OnboardingCache {
  const provider = store.center?.extras.onboarding.find(row => row.id === id)?.provider
  return currentOnboardingCache(provider, store.onboarding.get(id)) ?? {
    status: 'idle', tasks: [], earned: 0, claiming: false, settled: false,
  }
}

function patchOnboarding(id: string, next: Partial<OnboardingCache>): void {
  const map = new Map(store.onboarding)
  map.set(id, { ...onboardingOf(id), ...next })
  patch({ onboarding: map })
}

/** 手动查询可强制刷新；批量查询跳过已结清的账号。 */
export async function queryOnboarding(id: string, refresh = false, reload = true): Promise<void> {
  const cached = onboardingOf(id)
  if (cached.status === 'loading' || cached.claiming) return
  if (!refresh && cached.settled) return
  patchOnboarding(id, { status: 'loading', error: '' })
  try {
    const data = await bridgeApi().getOnboardingTasks?.(id, refresh)
    if (!data) throw new Error(t('后端未返回新手福利数据'))
    patchOnboarding(id, {
      status: 'loaded',
      tasks: normalizeOnboardingTasks(data.tasks),
      earned: Number(data.earned) || 0,
      settled: data.settled === true,
      settledAt: Number(data.settledAt) || undefined,
      checkedAt: Date.now(),
    })
    if (reload) await loadCenter(true)
  } catch (error) {
    patchOnboarding(id, { status: 'error', error: errorMessage(error) })
  }
}

/** 「全部查询」同一时刻在途的条数上限。 */
export const ONBOARDING_QUERY_CONCURRENCY = 3

export async function queryOnboardingBatch(accountIds: string[]): Promise<void> {
  if (store.onboardingBatch) return
  const ids = [...new Set(accountIds)]
  patch({ onboardingBatch: ids })
  try {
    // 一次全发出去，后端就要同时处理这一组里每一条「按账号」的请求；
    // 账号多的部署上十几条并发就把内存顶穿过。分批走，界面上仍是「一批」。
    await runBounded(ids, ONBOARDING_QUERY_CONCURRENCY, id => queryOnboarding(id, false, false))
  } finally {
    await loadCenter(true)
    patch({ onboardingBatch: null })
  }
}

export function onboardingClaimable(id: string): boolean {
  const cache = onboardingOf(id)
  if (cache.status !== 'loaded' || cache.claiming || cache.settled) return false
  const provider = store.center?.extras.onboarding.find(row => row.id === id)?.provider
  return provider === 'officeace' || cache.tasks.some(task => !task.done && !task.blocked)
}

export async function claimOnboardingBatch(accountIds: string[]): Promise<void> {
  if (store.onboardingBatch) return
  const ids = [...new Set(accountIds)].filter(onboardingClaimable)
  if (ids.length === 0) return
  patch({ onboardingBatch: ids })
  try {
    for (const id of ids) {
      if (onboardingClaimable(id)) await claimOnboarding(id, false)
    }
  } finally {
    await loadCenter(true)
    patch({ onboardingBatch: null })
  }
}

export async function claimOnboarding(id: string, reload = true): Promise<void> {
  const cached = onboardingOf(id)
  if (cached.status !== 'loaded' || cached.claiming || cached.settled) return
  patchOnboarding(id, { claiming: true, error: '' })
  try {
    const data = await bridgeApi().claimOnboardingTasks?.(id)
    if (!data) throw new Error(t('后端未返回新手福利数据'))
    const failed = Number(data.failed) || 0
    patchOnboarding(id, {
      claiming: false,
      status: 'loaded',
      tasks: Array.isArray(data.tasks) ? normalizeOnboardingTasks(data.tasks) : cached.tasks,
      earned: Number.isFinite(data.earned) ? Number(data.earned) : cached.earned,
      settled: data.settled === true,
      settledAt: Number(data.settledAt) || undefined,
      checkedAt: Date.now(),
    })
    if (reload) await loadCenter(true)
    const message = typeof data.message === 'string' ? data.message.trim() : ''
    toast(message || (failed > 0
      ? t('新手福利领取失败 {n} 项', { n: failed })
      : t('✅ 新手福利领取完成')), failed > 0 ? 'err' : 'ok')
  } catch (error) {
    patchOnboarding(id, { claiming: false, status: 'error', error: errorMessage(error) })
    toast(t('领取失败：{error}', { error: errorMessage(error) }), 'err')
  }
}
