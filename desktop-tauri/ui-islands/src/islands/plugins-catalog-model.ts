import * as React from 'react'
import type { PluginStartupSnapshot } from '../../../ui-shared/plugin-startup'
import type { ScriptPackage, ScriptRecommendation } from '../../../ui-shared/plugins'
import { applicablePluginItems, missingPluginItems, pluginBatchItems } from '../../../ui-shared/plugins-batch-items'
import { isRecommendationInstalled, scriptRecommendations } from '../../../ui-shared/plugins-script-display'
import type { PluginTranslate } from '../../../ui-shared/plugins-store'
import { buildUnifiedRows, indexScriptPackages } from './plugins-rows'
import type { PackSummary, PluginOperation, PluginUpdate, PluginsPayload, StorePlugin } from './plugins-types'

const EMPTY_PACKS: PackSummary[] = []
const EMPTY_STORE: StorePlugin[] = []
const EMPTY_OPERATIONS: PluginOperation[] = []
const EMPTY_UPDATES: PluginUpdate[] = []
const EMPTY_SCRIPTS: ScriptPackage[] = []

export function usePluginsCatalogModel({
  payload,
  storeLoaded = true,
  startupSnapshot,
  detailsStore,
  settingsPackId,
  resolveIcon,
  t,
}: {
  payload: PluginsPayload | null
  storeLoaded?: boolean
  startupSnapshot: PluginStartupSnapshot | null
  detailsStore: StorePlugin | null
  settingsPackId: string | null
  resolveIcon: (path: string) => string
  t: PluginTranslate
}) {
  const packs = payload?.packs || EMPTY_PACKS
  const host = payload?.host
  const catalog = payload?.catalog
  const store = React.useMemo(
    () => (catalog?.plugins || EMPTY_STORE).filter(item => item.category !== 'scheduled_task' && item.category !== 'local_collector'),
    [catalog?.plugins],
  )
  const communityWasmCatalog = payload?.communityWasmCatalog
  const customSources = payload?.customSources || []
  const installedIds = React.useMemo(() => new Set(packs.map(pack => pack.id)), [packs])
  const communityWasmAll = React.useMemo(
    () => (
      communityWasmCatalog?.enabled !== false
        ? (communityWasmCatalog?.plugins || EMPTY_STORE).filter(
            item => item.category !== 'scheduled_task' && item.category !== 'local_collector',
          )
        : EMPTY_STORE
    ),
    [communityWasmCatalog],
  )
  const customSourceAll = React.useMemo(
    () => customSources
      .flatMap(source => (source.enabled ? source.plugins || [] : []))
      .filter(item => item.category !== 'scheduled_task' && item.category !== 'local_collector'),
    [customSources],
  )
  const storeById = React.useMemo(() => {
    const map = new Map<string, StorePlugin>()
    for (const item of customSourceAll) { if (!map.has(item.id)) map.set(item.id, item) }
    for (const item of communityWasmAll) map.set(item.id, item)
    for (const item of store) map.set(item.id, item)
    return map
  }, [store, communityWasmAll, customSourceAll])

  const detailsItem = detailsStore
    ? (detailsStore.sourceKind === 'custom_source'
      ? customSourceAll.find(item => item.id === detailsStore.id && item.sourceId === detailsStore.sourceId) || detailsStore
      : detailsStore.sourceKind === 'community_wasm'
        ? communityWasmAll.find(item => item.id === detailsStore.id) || detailsStore
        : storeById.get(detailsStore.id) || detailsStore)
    : null
  const detailsInstallable = Boolean(
    detailsItem?.version
    && !detailsItem.error
    && detailsItem.hostCompatible !== false
    && !detailsItem.upgradeAppRequired
    && detailsItem.platforms.some(platform => platform.target === 'wasm32-unknown-unknown'),
  )

  const unpublishedCount = React.useMemo(
    () => (!storeLoaded && payload?.scope === 'installed' && typeof payload.unpublishedStoreCount === 'number'
      ? payload.unpublishedStoreCount
      : store.filter(item => !installedIds.has(item.id) && !item.version).length),
    [storeLoaded, payload?.scope, payload?.unpublishedStoreCount, store, installedIds],
  )
  const storePlugins = React.useMemo(
    () => store.filter(item => !installedIds.has(item.id) && Boolean(item.version)),
    [store, installedIds],
  )
  const communityWasmPlugins = React.useMemo(
    () => communityWasmAll.filter(item => !installedIds.has(item.id) && Boolean(item.version)),
    [communityWasmAll, installedIds],
  )
  const customSourcePlugins = React.useMemo(
    () => customSourceAll.filter(item => !installedIds.has(item.id) && Boolean(item.version)),
    [customSourceAll, installedIds],
  )

  const operations = payload?.operations || EMPTY_OPERATIONS
  const operationById = React.useMemo(() => new Map(operations.map(item => [item.id, item])), [operations])
  const active = operations.some(operation => operation.active)
  const settingsPack = packs.find(pack => pack.id === settingsPackId)
  const settingsOperation = settingsPackId ? operationById.get(settingsPackId) : undefined

  const updates = payload?.updates || EMPTY_UPDATES
  const updatesById = React.useMemo(() => new Map(updates.map(item => [item.id, item])), [updates])
  const scripts = payload?.scripts
  const scriptItems = scripts?.packages || EMPTY_SCRIPTS
  const recommendations = React.useMemo(
    () => (scripts ? scriptRecommendations(scripts) : ([] as ScriptRecommendation[])),
    [scripts],
  )
  const missingScripts = React.useMemo(() => {
    const scriptsByName = indexScriptPackages(scriptItems)
    return recommendations.filter(item => {
      const sameName = scriptsByName.get(item.name)
      return !sameName || !isRecommendationInstalled(item, sameName)
    })
  }, [recommendations, scriptItems])

  const { allRows, providerCounts: computedProviderCounts } = React.useMemo(() => buildUnifiedRows({
    packs,
    storeById,
    storePlugins,
    communityWasmPlugins,
    customSourcePlugins,
    host,
    updatesById,
    scripts,
    scriptItems,
    recommendations,
    missingScripts,
    startupSnapshot,
    t,
  }), [packs, storeById, storePlugins, communityWasmPlugins, customSourcePlugins, host, updatesById, scripts, scriptItems, recommendations, missingScripts, startupSnapshot, t])

  const providerCounts = React.useMemo(() => {
    const summary = !storeLoaded && payload?.scope === 'installed' ? payload.providerStoreCounts : undefined
    if (!summary) return computedProviderCounts
    return {
      ...computedProviderCounts,
      total: Math.max(computedProviderCounts.total, summary.total),
      agent2apiTotal: Math.max(computedProviderCounts.agent2apiTotal, summary.agent2apiTotal),
      agent2apiOfficial: Math.max(computedProviderCounts.agent2apiOfficial, summary.agent2apiOfficial),
      agent2apiCommunity: Math.max(computedProviderCounts.agent2apiCommunity, summary.agent2apiCommunity),
      magpieTotal: Math.max(computedProviderCounts.magpieTotal, summary.magpieTotal),
      magpieOfficial: Math.max(computedProviderCounts.magpieOfficial, summary.magpieOfficial),
      magpieRecommended: Math.max(computedProviderCounts.magpieRecommended, summary.magpieRecommended),
      magpieCommunity: Math.max(computedProviderCounts.magpieCommunity, summary.magpieCommunity),
      customTotal: Math.max(computedProviderCounts.customTotal, summary.customTotal),
    }
  }, [storeLoaded, payload?.scope, payload?.providerStoreCounts, computedProviderCounts])

  const batchItems = React.useMemo(() => pluginBatchItems(payload, t, resolveIcon), [payload, resolveIcon, t])
  const batchItemByKey = React.useMemo(() => new Map(batchItems.map(item => [item.key, item])), [batchItems])
  const pendingUpdates = React.useMemo(() => applicablePluginItems(batchItems, 'update'), [batchItems])
  const missing = React.useMemo(() => missingPluginItems(payload, batchItems, t, resolveIcon), [payload, batchItems, resolveIcon, t])
  const missingAccounts = React.useMemo(() => (
    missing.required.reduce((total, item) => total + item.accounts, 0)
    + missing.bindable.reduce((total, item) => total + item.provider.count, 0)
    + missing.unresolved.reduce((total, item) => total + item.count, 0)
  ), [missing])

  return {
    packs,
    host,
    catalog,
    customSources,
    installedIds,
    storeById,
    detailsItem,
    detailsInstallable,
    unpublishedCount,
    operations,
    operationById,
    active,
    settingsPack,
    settingsOperation,
    updatesById,
    scripts,
    allRows,
    providerCounts,
    showCustomSources: customSources.length > 0 || providerCounts.customTotal > 0,
    batchItems,
    batchItemByKey,
    pendingUpdates,
    missing,
    missingAccounts,
  }
}
