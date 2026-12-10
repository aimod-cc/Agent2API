import * as React from 'react'
import { taskSelectionKey } from '../../../ui-shared/plugins-batch-items'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import {
  resolveInstalledSourceMeta,
  resolveStoreSourceMeta,
  type PluginSourceBucket,
} from '../../../ui-shared/plugins-store'
import type { TaskJob, TaskJobsPayload, TaskPluginsPayload } from '../../../ui-shared/task-plugins-types'
import { t } from '../i18n'
import type { CategorySourceCounts } from './plugins-filter-bar'
import { api, errorMessage } from './plugins-shared'

export type PluginsTaskData = {
  payload: TaskPluginsPayload | null
  loaded: boolean
  error: string
  jobCounts: Map<string, number>
  installedCount: number
  storeUninstalledCount: number
  updatableCount: number
  totalCount: number
  sourceCounts: CategorySourceCounts
  load: () => Promise<void>
  refresh: () => Promise<void>
  clearError: () => void
  countMatching: (status: PluginStatusFilter, keyword: string, sourceFilter?: PluginSourceBucket) => number
  matchingSelectionKeys: (status: PluginStatusFilter, keyword: string, sourceFilter?: PluginSourceBucket) => string[]
}

export function usePluginsTaskData(): PluginsTaskData {
  const [payload, setPayload] = React.useState<TaskPluginsPayload | null>(null)
  const [jobs, setJobs] = React.useState<TaskJob[]>([])
  const [loaded, setLoaded] = React.useState(false)
  const [error, setError] = React.useState('')
  const mountedRef = React.useRef(true)
  const loadingRef = React.useRef<Promise<void> | null>(null)

  const runLoad = React.useCallback(async (force = false): Promise<void> => {
    if (loadingRef.current) {
      if (!force) return loadingRef.current
      await loadingRef.current.catch(() => undefined)
    }
    const task = (async () => {
      try {
        const [pluginsResult, jobsResult] = await Promise.allSettled([
          api<TaskPluginsPayload>('GET', '/api/task-plugins'),
          api<TaskJobsPayload>('GET', '/api/task-jobs'),
        ])
        if (!mountedRef.current) return
        if (pluginsResult.status === 'fulfilled') {
          setPayload(pluginsResult.value)
          setError('')
        } else {
          setError(errorMessage(pluginsResult.reason))
        }
        if (jobsResult.status === 'fulfilled') {
          setJobs(jobsResult.value.jobs || [])
        }
      } catch (cause) {
        if (mountedRef.current) setError(errorMessage(cause))
      } finally {
        if (mountedRef.current) setLoaded(true)
      }
    })()
    loadingRef.current = task
    try {
      await task
    } finally {
      if (loadingRef.current === task) loadingRef.current = null
    }
  }, [])

  const load = React.useCallback(() => runLoad(false), [runLoad])

  const refresh = React.useCallback(async () => {
    await runLoad(true)
    void window.wbScheduledPage?.load?.()
  }, [runLoad])

  React.useEffect(() => {
    mountedRef.current = true
    void load()
    return () => {
      mountedRef.current = false
    }
  }, [load])

  const jobCounts = React.useMemo(() => {
    const map = new Map<string, number>()
    for (const job of jobs) map.set(job.pluginId, (map.get(job.pluginId) ?? 0) + 1)
    return map
  }, [jobs])

  const installedCount = payload?.plugins?.length ?? 0
  const storeUninstalledCount = React.useMemo(
    () => (payload?.store ?? []).filter(item => !item.installed).length,
    [payload?.store],
  )
  const updatableCount = payload?.updates?.length ?? 0
  const totalCount = installedCount + storeUninstalledCount

  const sourceCounts = React.useMemo<CategorySourceCounts>(() => {
    const counts: CategorySourceCounts = { total: 0, official: 0, community: 0, custom: 0, local: 0 }
    if (!payload) return counts
    for (const p of payload.plugins ?? []) {
      const bucket = resolveInstalledSourceMeta(p.sourceInfo, p.signed, t, {
        officialLabel: t('官方'),
        localLabel: p.source === 'local' && !p.sourceInfo ? t('本地自建') : t('本地导入'),
        forceLocalBucket: p.source === 'local',
      }).bucket
      counts.total += 1
      counts[bucket] += 1
    }
    for (const item of payload.store ?? []) {
      if (item.installed) continue
      const bucket = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t).bucket
      counts.total += 1
      counts[bucket] += 1
    }
    return counts
  }, [payload])

  const matchingSelectionKeys = React.useCallback((
    status: PluginStatusFilter,
    keyword: string,
    sourceFilter: PluginSourceBucket = 'all',
  ): string[] => {
    if (!payload) return []
    const installed = payload.plugins ?? []
    const storeItems = payload.store ?? []
    const updates = payload.updates ?? []
    const q = keyword.trim().toLowerCase()
    const matchText = (name: string, desc: string, id: string) =>
      !q || `${name} ${desc} ${id}`.toLowerCase().includes(q)

    const keys: string[] = []
    for (const p of installed) {
      if (!matchText(p.name, p.description, p.id)) continue
      if (sourceFilter !== 'all') {
        const bucket = resolveInstalledSourceMeta(p.sourceInfo, p.signed, t, {
          officialLabel: t('官方'),
          localLabel: p.source === 'local' && !p.sourceInfo ? t('本地自建') : t('本地导入'),
          forceLocalBucket: p.source === 'local',
        }).bucket
        if (bucket !== sourceFilter) continue
      }
      if (status === 'missing') continue
      if (status === 'updatable' && !updates.some(u => u.id === p.id)) continue
      keys.push(taskSelectionKey(p.id))
    }
    for (const item of storeItems) {
      if (item.installed) continue
      if (!matchText(item.name, item.description, item.id)) continue
      if (sourceFilter !== 'all') {
        const bucket = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t).bucket
        if (bucket !== sourceFilter) continue
      }
      if (status === 'installed' || status === 'updatable') continue
      keys.push(taskSelectionKey(item.id))
    }
    return keys
  }, [payload])

  const countMatching = React.useCallback((
    status: PluginStatusFilter,
    keyword: string,
    sourceFilter: PluginSourceBucket = 'all',
  ): number => matchingSelectionKeys(status, keyword, sourceFilter).length, [matchingSelectionKeys])

  const clearError = React.useCallback(() => setError(''), [])

  return {
    payload,
    loaded,
    error,
    jobCounts,
    installedCount,
    storeUninstalledCount,
    updatableCount,
    totalCount,
    sourceCounts,
    load,
    refresh,
    clearError,
    countMatching,
    matchingSelectionKeys,
  }
}
