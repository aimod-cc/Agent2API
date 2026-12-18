import { pluginFailed, startupForPack, type PluginStartupSnapshot } from '../../../ui-shared/plugin-startup'
import type { ScriptPackage, ScriptPluginsState, ScriptRecommendation, ScriptUpdate } from '../../../ui-shared/plugins'
import { packSelectionKey, scriptSelectionKey } from '../../../ui-shared/plugins-batch-items'
import { scriptPublisher, type PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import {
  isRecommendationInstalled, recommendedDescription, scriptPluginDescription, scriptPluginName, scriptSourceLabel,
} from '../../../ui-shared/plugins-script-display'
import { parsePluginPublishedAtMs, type PluginTranslate } from '../../../ui-shared/plugins-store'
import type { PluginRailKey } from './plugins-rail'
import { packLoadFailed, pluginDescription, pluginName } from './plugins-shared'
import type { PluginSortKey } from './plugins-toolbar'
import type { HostState, PackSummary, PluginUpdate, StorePlugin } from './plugins-types'

export type UnifiedBucket =
  | 'community'
  | 'wasm-community'
  | 'custom-sources'
  | 'magpie-official'
  | 'magpie-recommended'
  | 'magpie-third-party'

export type ProviderEcosystemFilter = 'all' | 'agent2api' | 'magpie' | 'custom'
export type Agent2ApiTierFilter = 'all' | 'official' | 'community'
export type MagpieTierFilter = 'all' | 'official' | 'recommended' | 'community'

export type ProviderFilterState = {
  ecosystem: ProviderEcosystemFilter
  agent2apiTier: Agent2ApiTierFilter
  magpieTier: MagpieTierFilter
  onlyTrusted: boolean
  installStatus: PluginStatusFilter
}

export type ProviderCounts = {
  total: number
  installed: number
  updatable: number
  error: number
  agent2apiTotal: number
  agent2apiOfficial: number
  agent2apiCommunity: number
  magpieTotal: number
  magpieOfficial: number
  magpieRecommended: number
  magpieCommunity: number
  customTotal: number
}

export type UnifiedPluginRow = (
  | { kind: 'native-installed'; pack: PackSummary; store?: StorePlugin }
  | { kind: 'native-store'; item: StorePlugin }
  | { kind: 'script-installed'; pack: ScriptPackage }
  | { kind: 'script-recommended'; item: ScriptRecommendation }
) & {
  key: string
  selectionKey: string
  bucket: UnifiedBucket
  installed: boolean
  updatable: boolean
  errored: boolean
  name: string
  stars: number
  downloads: number
  publishedAt: string | null
  publishedAtMs: number
  searchText: string
}

const zhCollator = new Intl.Collator('zh-CN')

const BUCKET_ORDER: Record<UnifiedBucket, number> = {
  community: 0,
  'wasm-community': 1,
  'custom-sources': 2,
  'magpie-official': 3,
  'magpie-recommended': 4,
  'magpie-third-party': 5,
}

function packBucket(pack: PackSummary): UnifiedBucket {
  if (pack.source?.kind === 'community_wasm') return 'wasm-community'
  if (pack.source?.kind === 'custom_source' || pack.source?.kind === 'github_repo') return 'custom-sources'
  return 'community'
}

function storeBucket(item: StorePlugin): UnifiedBucket {
  if (item.sourceKind === 'community_wasm') return 'wasm-community'
  if (item.sourceKind === 'custom_source') return 'custom-sources'
  return 'community'
}

function scriptBucket(item: ScriptPackage | ScriptRecommendation): UnifiedBucket {
  const pub = scriptPublisher(item)
  if (pub === 'official') return 'magpie-official'
  if (pub === 'recommended') return 'magpie-recommended'
  return 'magpie-third-party'
}

function allSummaryTexts(summary?: Record<string, string> | null): string[] {
  if (!summary || typeof summary !== 'object') return []
  return Object.values(summary).filter((value): value is string => typeof value === 'string' && value.trim().length > 0)
}

export function sortRows(rows: UnifiedPluginRow[], sortBy: PluginSortKey): UnifiedPluginRow[] {
  const list = [...rows]
  if (sortBy === 'updated') {
    return list.sort((a, b) =>
      b.publishedAtMs - a.publishedAtMs
      || b.downloads - a.downloads
      || b.stars - a.stars
      || Number(b.installed) - Number(a.installed)
      || zhCollator.compare(a.name, b.name))
  }
  if (sortBy === 'name') {
    return list.sort((a, b) => zhCollator.compare(a.name, b.name))
  }
  if (sortBy === 'downloads') {
    return list.sort((a, b) =>
      b.downloads - a.downloads
      || b.stars - a.stars
      || Number(b.installed) - Number(a.installed)
      || zhCollator.compare(a.name, b.name))
  }
  if (sortBy === 'stars') {
    return list.sort((a, b) => b.stars - a.stars || Number(b.installed) - Number(a.installed) || zhCollator.compare(a.name, b.name))
  }
  if (sortBy === 'installed-first') {
    return list.sort((a, b) =>
      Number(b.installed) - Number(a.installed)
      || Number(b.updatable) - Number(a.updatable)
      || BUCKET_ORDER[a.bucket] - BUCKET_ORDER[b.bucket]
      || b.stars - a.stars)
  }
  return list.sort((a, b) =>
    Number(b.errored) - Number(a.errored)
    || Number(b.updatable) - Number(a.updatable)
    || Number(b.installed) - Number(a.installed)
    || BUCKET_ORDER[a.bucket] - BUCKET_ORDER[b.bucket]
    || b.stars - a.stars)
}

export function indexScriptRecommendations(recommendations: ScriptRecommendation[]): Map<string, ScriptRecommendation[]> {
  const map = new Map<string, ScriptRecommendation[]>()
  for (const item of recommendations) {
    const list = map.get(item.name)
    if (list) list.push(item)
    else map.set(item.name, [item])
  }
  return map
}

export function indexScriptPackages(packages: ScriptPackage[]): Map<string, ScriptPackage[]> {
  const map = new Map<string, ScriptPackage[]>()
  for (const pack of packages) {
    const list = map.get(pack.name)
    if (list) list.push(pack)
    else map.set(pack.name, [pack])
  }
  return map
}

export function buildUnifiedRows({
  packs,
  storeById,
  storePlugins,
  communityWasmPlugins = [],
  customSourcePlugins = [],
  host,
  updatesById,
  scripts,
  scriptItems,
  recommendations,
  missingScripts,
  startupSnapshot: _startupSnapshot,
  t,
}: {
  packs: PackSummary[]
  storeById: Map<string, StorePlugin>
  storePlugins: StorePlugin[]
  communityWasmPlugins?: StorePlugin[]
  customSourcePlugins?: StorePlugin[]
  host: HostState | undefined
  updatesById: Map<string, PluginUpdate>
  scripts: ScriptPluginsState | undefined
  scriptItems: ScriptPackage[]
  recommendations: ScriptRecommendation[]
  missingScripts: ScriptRecommendation[]
  startupSnapshot: PluginStartupSnapshot | null
  t: PluginTranslate
}): { allRows: UnifiedPluginRow[]; providerCounts: ProviderCounts } {
  const allRows: UnifiedPluginRow[] = []
  const recsByName = indexScriptRecommendations(recommendations)
  const scriptUpdates = new Map<string, ScriptUpdate>()
  for (const item of scripts?.updates?.updates || []) {
    if (item.available === true) scriptUpdates.set(item.id, item)
  }

  for (const pack of packs) {
    const entry = storeById.get(pack.id)
    const startup = startupForPack(pack.id, pack.startup)
    const packHost = pack.host === undefined ? host : pack.host
    const errored = Boolean(
      pack.updateRequired || !pack.entryPresent
      || (pack.enabled && packLoadFailed(startup, packHost))
    )
    const name = pluginName(pack.id, entry?.name || pack.name)
    const searchText = [
      pack.id,
      name,
      pluginDescription(pack.id, entry?.description || pack.description),
      entry?.repository || '',
      ...pack.providers.map(provider => `${provider.id} ${t(provider.label)}`),
    ].join(' ').toLocaleLowerCase()
    allRows.push({
      kind: 'native-installed',
      pack,
      store: entry,
      key: `native-installed:${pack.id}`,
      selectionKey: packSelectionKey(pack.id),
      bucket: packBucket(pack),
      installed: true,
      updatable: updatesById.get(pack.id)?.available === true,
      errored,
      name,
      stars: typeof entry?.stars === 'number' && Number.isFinite(entry.stars) ? entry.stars : 0,
      downloads: typeof entry?.downloads === 'number' && Number.isFinite(entry.downloads) ? entry.downloads : 0,
      publishedAt: entry?.publishedAt ?? null,
      publishedAtMs: parsePluginPublishedAtMs(entry?.publishedAt),
      searchText,
    })
  }

  for (const item of [...storePlugins, ...communityWasmPlugins, ...customSourcePlugins]) {
    const name = pluginName(item.id, item.name)
    const searchText = [
      item.id,
      name,
      pluginDescription(item.id, item.description),
      item.repository || '',
      item.sourceName || '',
      ...(item.providers || []).map(provider => `${provider.id} ${provider.label || ''}`),
    ].join(' ').toLocaleLowerCase()
    const bucket = storeBucket(item)
    const keySuffix = item.sourceKind === 'custom_source' && item.sourceId
      ? `${item.sourceId}:${item.id}`
      : `${bucket}:${item.id}`
    allRows.push({
      kind: 'native-store',
      item,
      key: `native-store:${keySuffix}`,
      selectionKey: packSelectionKey(item.id),
      bucket,
      installed: false,
      updatable: false,
      errored: false,
      name,
      stars: typeof item.stars === 'number' && Number.isFinite(item.stars) ? item.stars : 0,
      downloads: typeof item.downloads === 'number' && Number.isFinite(item.downloads) ? item.downloads : 0,
      publishedAt: item.publishedAt ?? null,
      publishedAtMs: parsePluginPublishedAtMs(item.publishedAt),
      searchText,
    })
  }

  for (const pack of scriptItems) {
    const startup = startupForPack(pack.id, pack.startup)
    const errored = Boolean(pack.enabled && (pluginFailed(startup) || startup?.phase === 'blocked' || (!startup && pack.error)))
    const matched = recsByName.get(pack.name)?.find(item => isRecommendationInstalled(item, [pack]))
    const matchedList = matched ? [matched] : []
    const name = scriptPluginName(pack, matchedList, t)
    const searchText = [
      pack.id,
      pack.name,
      pack.repository,
      pack.source?.kind === 'github' ? pack.source.repository : '',
      name,
      scriptPluginDescription(pack, matchedList, t),
      ...allSummaryTexts(pack.summary),
      ...allSummaryTexts(matched?.summary),
      scriptSourceLabel(pack, t),
      ...pack.providers.map(provider => `${provider.id} ${provider.label} ${t(provider.label)}`),
    ].join(' ').toLocaleLowerCase()
    allRows.push({
      kind: 'script-installed',
      pack,
      key: `script-installed:${pack.id}`,
      selectionKey: scriptSelectionKey(pack),
      bucket: scriptBucket(pack),
      installed: true,
      updatable: scriptUpdates.has(pack.id),
      errored,
      name,
      stars: typeof pack.stars === 'number' && Number.isFinite(pack.stars) ? pack.stars : 0,
      downloads: typeof pack.downloads === 'number' && Number.isFinite(pack.downloads)
        ? pack.downloads
        : (typeof matched?.downloads === 'number' && Number.isFinite(matched.downloads) ? matched.downloads : 0),
      publishedAt: null,
      publishedAtMs: 0,
      searchText,
    })
  }

  for (const item of missingScripts) {
    const searchText = [
      item.name,
      item.source,
      item.repository,
      item.label,
      t(item.label),
      scriptSourceLabel(item, t),
      ...item.providers,
      recommendedDescription(item, t),
      ...allSummaryTexts(item.summary),
    ].join(' ').toLocaleLowerCase()
    allRows.push({
      kind: 'script-recommended',
      item,
      key: `script-recommended:${item.name}:${item.source || ''}`,
      selectionKey: scriptSelectionKey(item),
      bucket: scriptBucket(item),
      installed: false,
      updatable: false,
      errored: false,
      name: item.label,
      stars: typeof item.stars === 'number' && Number.isFinite(item.stars) ? item.stars : 0,
      downloads: typeof item.downloads === 'number' && Number.isFinite(item.downloads) ? item.downloads : 0,
      publishedAt: null,
      publishedAtMs: 0,
      searchText,
    })
  }

  const providerCounts: ProviderCounts = {
    total: allRows.length,
    installed: 0,
    updatable: 0,
    error: 0,
    agent2apiTotal: 0,
    agent2apiOfficial: 0,
    agent2apiCommunity: 0,
    magpieTotal: 0,
    magpieOfficial: 0,
    magpieRecommended: 0,
    magpieCommunity: 0,
    customTotal: 0,
  }
  for (const row of allRows) {
    if (row.installed) {
      providerCounts.installed++
      if (row.updatable) providerCounts.updatable++
      if (row.errored) providerCounts.error++
    }
    if (row.bucket === 'community') {
      providerCounts.agent2apiTotal++
      providerCounts.agent2apiOfficial++
    } else if (row.bucket === 'wasm-community') {
      providerCounts.agent2apiTotal++
      providerCounts.agent2apiCommunity++
    } else if (row.bucket === 'custom-sources') {
      providerCounts.customTotal++
    } else if (row.bucket === 'magpie-official') {
      providerCounts.magpieTotal++
      providerCounts.magpieOfficial++
    } else if (row.bucket === 'magpie-recommended') {
      providerCounts.magpieTotal++
      providerCounts.magpieRecommended++
    } else {
      providerCounts.magpieTotal++
      providerCounts.magpieCommunity++
    }
  }

  return { allRows, providerCounts }
}

function matchesProviderFilters(row: UnifiedPluginRow, filters: ProviderFilterState): boolean {
  if (filters.ecosystem === 'agent2api') {
    if (row.bucket !== 'community' && row.bucket !== 'wasm-community') return false
    if (filters.agent2apiTier === 'official' && row.bucket !== 'community') return false
    if (filters.agent2apiTier === 'community' && row.bucket !== 'wasm-community') return false
  } else if (filters.ecosystem === 'magpie') {
    if (row.bucket !== 'magpie-official' && row.bucket !== 'magpie-recommended' && row.bucket !== 'magpie-third-party') return false
    if (filters.magpieTier === 'official' && row.bucket !== 'magpie-official') return false
    if (filters.magpieTier === 'recommended' && row.bucket !== 'magpie-recommended') return false
    if (filters.magpieTier === 'community' && row.bucket !== 'magpie-third-party') return false
  } else if (filters.ecosystem === 'custom') {
    if (row.bucket !== 'custom-sources') return false
  } else if (filters.onlyTrusted) {
    if (row.bucket !== 'community' && row.bucket !== 'magpie-official' && row.bucket !== 'magpie-recommended') return false
  }

  if (filters.installStatus === 'installed' && !row.installed) return false
  if (filters.installStatus === 'missing' && row.installed) return false
  if (filters.installStatus === 'updatable' && !(row.installed && row.updatable)) return false
  return true
}

export function filterAndSortRows(
  allRows: UnifiedPluginRow[],
  rail: PluginRailKey,
  filters: ProviderFilterState,
  keyword: string,
  sortBy: PluginSortKey,
): UnifiedPluginRow[] {
  const filtered = allRows.filter(row => {
    if (rail === 'installed' && !row.installed) return false
    if (rail === 'updatable' && !(row.installed && row.updatable)) return false
    if (rail === 'error' && !(row.installed && row.errored)) return false
    if (rail === 'providers' && !matchesProviderFilters(row, filters)) return false
    if (rail === 'scheduled' || rail === 'collectors') return false
    return !keyword || row.searchText.includes(keyword)
  })
  return sortRows(filtered, sortBy)
}
