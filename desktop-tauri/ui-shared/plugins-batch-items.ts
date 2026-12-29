import type { HiddenAccountProvider, PackInstallSource, PackSummary, PluginsPayload, PluginUpdate, ScriptIdentityRecord, ScriptPackage, ScriptRecommendation, StorePlugin } from './plugins'
import { resolvePluginIconSrc, resolveScriptPluginIconSrc } from './provider-icons'
import { isRecommendationInstalled, recommendationKey, reinstallRequest, scriptPluginName, scriptRecommendations, scriptSourceLabel, scriptUpdate } from './plugins-script-display'
import { scriptUnavailableReason } from './plugins-script-catalog'
import { resolveInstalledSourceMeta, resolveStoreSourceMeta, resolveThirdPartyUpdateTarget, type PluginTranslate, type ThirdPartyPrepareInput } from './plugins-store'
import type { TaskPluginsPayload } from './task-plugins-types'

export type PluginBatchAction = 'install' | 'update' | 'uninstall' | 'enable' | 'disable'
export type PluginAliasCandidate = {
  packageId: string
  name: string
  icon?: string | null
  original: string
  current: string
  sourceLabel: string
  active: boolean
}
export type PluginAliasBinding = {
  provider: HiddenAccountProvider
  candidates: PluginAliasCandidate[]
}
export type PluginBatchItem = {
  key: string
  kind: 'pack' | 'script' | 'task' | 'collector'
  id?: string
  collectorApiBase?: '/api/local-collectors' | '/api/client-collectors'
  name: string
  icon?: string | null
  version?: string | null
  latest?: string | null
  sourceLabel: string
  source?: string
  selector?: string
  providers: string[]
  installed: boolean
  enabled: boolean
  installable: boolean
  updatable: boolean
  enableable: boolean
  active: boolean
  reason?: string
  size?: number
  accounts: number
  required?: boolean
  thirdPartyUpdate?: ThirdPartyPrepareInput | null
  pack?: PackSummary
  store?: StorePlugin
  script?: ScriptPackage
  recommendation?: ScriptRecommendation
}

export const packSelectionKey = (id: string) => `pack:${id}`
export const scriptSelectionKey = (item: ScriptPackage | ScriptRecommendation) => 'id' in item
  ? `script:${item.id}` : `recommendation:${recommendationKey(item)}`
export const taskSelectionKey = (id: string) => `task:${id}`
export const collectorSelectionKey = (scope: 'server' | 'client', id: string) => `collector:${scope}:${id}`

export type CollectorBatchPayload = {
  packs?: Array<{
    packId: string
    name: string
    version: string
    signed: boolean
    sourceInfo?: PackInstallSource | null
    iconUrl?: string
    enabled: boolean
  }>
  store?: Array<{
    id: string
    name: string
    version?: string
    icon?: string
    sourceKind?: 'official' | 'community_wasm' | 'custom_source'
    sourceName?: string | null
    installed?: boolean
    hostCompatible?: boolean
    upgradeAppRequired?: boolean
    compatibilityReason?: string | null
    asset?: { size?: number } | null
  }>
  updates?: Array<{
    id: string
    latest: string
    sourceKind?: string
    sourceId?: string | null
  }>
}

export function collectorBatchItems(
  payload: CollectorBatchPayload | null,
  scope: 'server' | 'client',
  apiBase: '/api/local-collectors' | '/api/client-collectors',
  t: PluginTranslate,
  resolveIcon: (path: string) => string = path => path,
  scopeSuffix?: string,
): PluginBatchItem[] {
  if (!payload) return []
  const storeById = new Map((payload.store ?? []).map(item => [item.id, item]))
  const updateById = new Map((payload.updates ?? []).map(item => [item.id, item]))
  const installedIds = new Set((payload.packs ?? []).map(pack => pack.packId))
  const toIcon = (url?: string | null) => {
    if (!url) return null
    return url.startsWith('http') || url.startsWith('data:') ? url : resolveIcon(url)
  }
  const withScope = (label: string) => (scopeSuffix ? `${label} · ${scopeSuffix}` : label)
  const rows: PluginBatchItem[] = []
  for (const pack of payload.packs ?? []) {
    const store = storeById.get(pack.packId)
    const update = updateById.get(pack.packId)
    const officialUpdate = !update?.sourceKind || update.sourceKind === 'official'
    const thirdPartyUpdate = update && !officialUpdate
      ? resolveThirdPartyUpdateTarget(pack.packId, 'local_collector', pack.sourceInfo, update)
      : null
    const sourceMeta = resolveInstalledSourceMeta(pack.sourceInfo, pack.signed, t, {
      officialLabel: t('官方'),
      localLabel: t('本地导入'),
    })
    rows.push({
      key: collectorSelectionKey(scope, pack.packId),
      kind: 'collector',
      id: pack.packId,
      collectorApiBase: apiBase,
      name: pack.name || pack.packId,
      icon: toIcon(pack.iconUrl || store?.icon),
      version: pack.version,
      latest: update?.latest,
      sourceLabel: withScope(sourceMeta.label),
      providers: [],
      installed: true,
      enabled: pack.enabled,
      installable: false,
      enableable: true,
      updatable: Boolean(update && (officialUpdate || thirdPartyUpdate) && store?.hostCompatible !== false && !store?.upgradeAppRequired),
      thirdPartyUpdate,
      active: false,
      size: store?.asset?.size,
      accounts: 0,
    })
  }
  for (const item of payload.store ?? []) {
    if (item.installed || installedIds.has(item.id)) continue
    const officialStore = !item.sourceKind || item.sourceKind === 'official'
    const sourceMeta = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
    const needsUpgrade = item.hostCompatible === false || item.upgradeAppRequired === true
    const installable = Boolean(officialStore && item.asset !== null && !needsUpgrade)
    rows.push({
      key: collectorSelectionKey(scope, item.id),
      kind: 'collector',
      id: item.id,
      collectorApiBase: apiBase,
      name: item.name || item.id,
      icon: toIcon(item.icon),
      version: item.version,
      sourceLabel: withScope(sourceMeta.label),
      providers: [],
      installed: false,
      enabled: false,
      installable,
      enableable: false,
      updatable: false,
      active: false,
      size: item.asset?.size,
      reason: needsUpgrade
        ? (item.compatibilityReason || t('需先升级主程序'))
        : item.asset === null ? t('暂未发布') : !officialStore ? t('第三方插件需单独确认权限后安装') : undefined,
      accounts: 0,
    })
  }
  return rows
}

export function taskBatchItems(payload: TaskPluginsPayload | null, t: PluginTranslate): PluginBatchItem[] {
  if (!payload) return []
  const storeById = new Map((payload.store ?? []).map(item => [item.id, item]))
  const updateById = new Map((payload.updates ?? []).map(item => [item.id, item]))
  const installedIds = new Set((payload.plugins ?? []).map(plugin => plugin.id))
  const rows: PluginBatchItem[] = []
  for (const plugin of payload.plugins ?? []) {
    const store = storeById.get(plugin.id)
    const update = updateById.get(plugin.id)
    const officialUpdate = !update?.sourceKind || update.sourceKind === 'official'
    const thirdPartyUpdate = update && !officialUpdate
      ? resolveThirdPartyUpdateTarget(plugin.id, 'scheduled_task', plugin.sourceInfo, update)
      : null
    const sourceMeta = resolveInstalledSourceMeta(plugin.sourceInfo, plugin.signed, t, {
      officialLabel: t('官方'),
      localLabel: plugin.source === 'local' && !plugin.sourceInfo ? t('本地自建') : t('本地导入'),
      forceLocalBucket: plugin.source === 'local',
    })
    const icon = plugin.icon && plugin.icon.startsWith('data:image/') ? plugin.icon : (store?.icon || null)
    rows.push({
      key: taskSelectionKey(plugin.id),
      kind: 'task',
      id: plugin.id,
      name: plugin.name || plugin.id,
      icon,
      version: plugin.version,
      latest: update?.latest,
      sourceLabel: sourceMeta.label,
      providers: [],
      installed: true,
      enabled: plugin.enabled,
      installable: false,
      enableable: true,
      updatable: Boolean(update && (officialUpdate || thirdPartyUpdate) && store?.hostCompatible !== false && !store?.upgradeAppRequired),
      thirdPartyUpdate,
      active: false,
      size: store?.asset?.size,
      accounts: 0,
    })
  }
  for (const item of payload.store ?? []) {
    if (item.installed || installedIds.has(item.id)) continue
    const officialStore = !item.sourceKind || item.sourceKind === 'official'
    const sourceMeta = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
    const needsUpgrade = item.hostCompatible === false || item.upgradeAppRequired === true
    const installable = Boolean(officialStore && item.asset && !needsUpgrade)
    rows.push({
      key: taskSelectionKey(item.id),
      kind: 'task',
      id: item.id,
      name: item.name || item.id,
      icon: item.icon,
      version: item.version,
      sourceLabel: sourceMeta.label,
      providers: [],
      installed: false,
      enabled: false,
      installable,
      enableable: false,
      updatable: false,
      active: false,
      size: item.asset?.size,
      reason: needsUpgrade
        ? (item.compatibilityReason || t('需先升级主程序'))
        : !item.asset ? t('暂未发布') : !officialStore ? t('第三方插件需单独确认权限后安装') : undefined,
      accounts: 0,
    })
  }
  return rows
}

export function storeProviderIds(item: StorePlugin): string[] {
  const declared = item.providers?.map(provider => provider.id).filter(Boolean) || []
  if (declared.length) return declared
  // 兼容尚未返回 providers 字段的官方单提供商目录，不由名称猜测账号归属。
  return item.id.startsWith('agent2api-wasm-') ? [item.id.slice('agent2api-wasm-'.length)] : []
}

function resolvePackThirdPartyUpdate(pack: PackSummary, update?: PluginUpdate): ThirdPartyPrepareInput | null {
  if (!update || !update.sourceKind || update.sourceKind === 'official') return null
  if (update.sourceKind === 'community_wasm') {
    return pack.providerCategory
      ? { sourceKind: 'community_wasm', id: pack.id, category: pack.providerCategory }
      : { sourceKind: 'community_wasm', id: pack.id }
  }
  if (update.sourceKind === 'custom_source') {
    const sourceId = update.sourceId || (pack.source?.kind === 'custom_source' ? pack.source.source_id : '')
    if (!sourceId) return null
    return pack.providerCategory
      ? { sourceKind: 'custom_source', id: pack.id, sourceId, category: pack.providerCategory }
      : { sourceKind: 'custom_source', id: pack.id, sourceId }
  }
  return null
}

export function pluginBatchItems(payload: PluginsPayload | null, t: PluginTranslate, resolveIcon: (path: string) => string = path => path): PluginBatchItem[] {
  if (!payload) return []
  const counts = payload.accountCounts || {}
  const accountCount = (providers: string[]) => providers.reduce((total, id) => total + (counts[id] || 0), 0)
  const storeById = new Map((payload.catalog?.plugins || []).map(item => [item.id, item]))
  const updateById = new Map((payload.updates || []).map(item => [item.id, item]))
  const installedPackIds = new Set(payload.packs.map(pack => pack.id))
  const activeOpIds = new Set((payload.operations || []).filter(operation => operation.active).map(operation => operation.id))
  const rows: PluginBatchItem[] = []
  for (const pack of payload.packs) {
    const store = storeById.get(pack.id)
    const update = updateById.get(pack.id)
    const providers = pack.providers.map(provider => provider.id)
    const supported = pack.supportState !== 'legacy_unsupported'
    const officialUpdate = !update?.sourceKind || update.sourceKind === 'official'
    const thirdPartyUpdate = resolvePackThirdPartyUpdate(pack, update)
    const packSource = pack.source?.kind === 'community_wasm' ? t('Agent2API 社区')
      : pack.source?.kind === 'custom_source' ? (pack.source.source_name || t('自定义源'))
        : pack.source?.kind === 'github_repo' ? t('GitHub 仓库')
          : pack.source?.kind === 'local' ? t('本地导入') : t('Agent2API 官方')
    rows.push({ key: packSelectionKey(pack.id), kind: 'pack', id: pack.id, name: store?.name || pack.name || pack.id,
      icon: resolvePluginIconSrc(pack.icon || store?.icon, resolveIcon), version: pack.version, latest: update?.latest, sourceLabel: packSource,
      providers, installed: true, enabled: pack.enabled, installable: false, enableable: supported && pack.entryPresent && !pack.unavailableReason && !pack.updateRequired,
      updatable: (officialUpdate || Boolean(thirdPartyUpdate))
        && update?.available === true
        && !update.error
        && !update.repairing
        && supported
        && update.hostCompatible !== false
        && !update.upgradeAppRequired,
      thirdPartyUpdate,
      active: activeOpIds.has(pack.id), size: update?.asset?.size, accounts: accountCount(providers), pack, store })
  }
  for (const store of payload.catalog?.plugins || []) {
    if (store.category === 'scheduled_task' || store.category === 'local_collector') continue
    if (installedPackIds.has(store.id)) continue
    const asset = store.platforms?.find(platform => platform.target === 'wasm32-unknown-unknown')
    const providers = storeProviderIds(store)
    const needsUpgrade = store.hostCompatible === false || store.upgradeAppRequired === true
    const installable = Boolean(store.version && asset && !store.error && !needsUpgrade)
    const storeSource = store.sourceKind === 'community_wasm' ? t('Agent2API 社区')
      : store.sourceKind === 'custom_source' ? (store.sourceName || t('自定义源')) : t('Agent2API 官方')
    rows.push({ key: packSelectionKey(store.id), kind: 'pack', id: store.id, name: store.name || store.id, icon: resolvePluginIconSrc(store.icon, resolveIcon),
      version: store.version, sourceLabel: storeSource, providers, installed: false, enabled: false,
      installable, enableable: false, updatable: false, active: activeOpIds.has(store.id), size: asset?.size,
      reason: needsUpgrade
        ? (store.compatibilityReason || t('需先升级主程序'))
        : installable ? undefined : store.reason || t('当前通道暂无可安装的版本'), accounts: accountCount(providers), store })
  }
  const scripts = payload.scripts
  if (!scripts) return rows
  const recommendations = scriptRecommendations(scripts)
  const recsByName = new Map<string, ScriptRecommendation[]>()
  for (const item of recommendations) {
    const list = recsByName.get(item.name)
    if (list) list.push(item)
    else recsByName.set(item.name, [item])
  }
  const scriptsByName = new Map<string, ScriptPackage[]>()
  for (const script of scripts.packages) {
    const list = scriptsByName.get(script.name)
    if (list) list.push(script)
    else scriptsByName.set(script.name, [script])
  }
  const scriptUpdateById = new Map<string, ReturnType<typeof scriptUpdate>>()
  for (const item of scripts.updates?.updates || []) {
    if (item.available === true) scriptUpdateById.set(item.id, item)
  }
  const icon = (path?: string | null, providers?: unknown) => resolveScriptPluginIconSrc(path, providers, resolveIcon)
  for (const script of scripts.packages) {
    const providers = script.providers.map(provider => provider.id)
    const update = scriptUpdateById.get(script.id)
    const matched = recsByName.get(script.name)?.find(item => isRecommendationInstalled(item, [script]))
    rows.push({ key: scriptSelectionKey(script), kind: 'script', id: script.id, name: scriptPluginName(script, matched ? [matched] : [], t),
      icon: icon(script.icon, script.providers), version: script.version, latest: update?.latest, sourceLabel: scriptSourceLabel(script, t),
      source: reinstallRequest(script).name, selector: reinstallRequest(script).version,
      providers, installed: true, enabled: script.enabled, installable: false, enableable: true, updatable: Boolean(update),
      active: scripts.operation.active, accounts: accountCount(providers), script })
  }
  for (const recommendation of recommendations) {
    const sameNamePacks = scriptsByName.get(recommendation.name)
    if (sameNamePacks && isRecommendationInstalled(recommendation, sameNamePacks)) continue
    const providers = recommendation.providers
    rows.push({ key: scriptSelectionKey(recommendation), kind: 'script', name: recommendation.label, icon: icon(recommendation.icon, recommendation.providers),
      version: recommendation.version, sourceLabel: scriptSourceLabel(recommendation, t), source: recommendation.source || recommendation.name,
      selector: recommendation.selector ?? recommendation.version, providers, installed: false, enabled: false,
      installable: recommendation.installable !== false, enableable: false, updatable: false, active: scripts.operation.active,
      reason: recommendation.installable === false ? scriptUnavailableReason(recommendation, t) : undefined,
      accounts: accountCount(providers), recommendation })
  }
  return rows
}

export function applicablePluginItems(items: PluginBatchItem[], action: PluginBatchAction): PluginBatchItem[] {
  return items.filter(item => !item.active && (action === 'install' ? (!item.installed || item.required && item.pack?.entryPresent === false) && item.installable
    : action === 'update' ? item.installed && item.updatable
      : action === 'uninstall' ? item.installed
        : action === 'enable' ? item.installed && !item.enabled && item.enableable : item.installed && item.enabled))
}

function parseConflictOriginal(id: string): string | null {
  const match = /^(.+)-plugin(?:-[0-9a-f]{12})?$/.exec(id)
  if (!match) return null
  const base = match[1]
  return base.startsWith('magpie-custom-') ? base.slice('magpie-'.length) : base
}

function packageAliasesOf(pack: ScriptPackage): Record<string, string> {
  if (pack.providerAliases && Object.keys(pack.providerAliases).length) return pack.providerAliases
  return Object.fromEntries(pack.providers.map(provider => [provider.id, provider.id]))
}

function identityMatchesScriptRow(record: ScriptIdentityRecord, row: PluginBatchItem): boolean {
  if (row.kind !== 'script') return false
  const rec = row.recommendation
  if (record.repository && rec?.repository) {
    if (record.repository.toLowerCase() !== rec.repository.toLowerCase()) return false
    return !record.name || !rec.name || record.name === rec.name
  }
  if (record.source && row.source && record.source.toLowerCase() === row.source.toLowerCase()) {
    return !record.name || !rec?.name || record.name === rec.name
  }
  return Boolean(record.name && rec?.name && record.name === rec.name && !record.repository)
}

export function missingPluginItems(
  payload: PluginsPayload | null,
  rows: PluginBatchItem[],
  t: PluginTranslate = key => key,
  resolveIcon: (path: string) => string = path => path,
): { required: PluginBatchItem[]; bindable: PluginAliasBinding[]; unresolved: HiddenAccountProvider[] } {
  const hidden = payload?.hiddenAccounts?.providers.filter(item => item.reason === 'not_installed' || item.reason === 'legacy_unsupported') || []
  const missing = rows.filter(item => !item.installed || item.pack?.entryPresent === false && item.pack.enabled && item.pack.supportState !== 'legacy_unsupported')
  const claimed = new Set<string>()
  const required: PluginBatchItem[] = []
  const bindable: PluginAliasBinding[] = []
  const counts = payload?.accountCounts || {}
  const scripts = payload?.scripts
  const recommendations = scripts ? scriptRecommendations(scripts) : []
  const icon = (path?: string | null, providers?: unknown) => resolveScriptPluginIconSrc(path, providers, resolveIcon)
  const appendRequired = (row: PluginBatchItem, matched: HiddenAccountProvider[], repairFile = false) => {
    const existing = required.find(item => item.key === row.key)
    const selectedProviders = matched.map(item => item.id)
    matched.forEach(item => claimed.add(item.id))
    if (existing) {
      for (const id of selectedProviders) {
        if (!existing.providers.includes(id)) existing.providers.push(id)
      }
      existing.accounts += matched.reduce((sum, item) => sum + item.count, 0)
      return
    }
    const asset = row.store?.platforms.find(platform => platform.target === 'wasm32-unknown-unknown')
    const needsUpgrade = row.store?.hostCompatible === false || row.store?.upgradeAppRequired === true
    required.push({
      ...row,
      required: true,
      providers: matched.length ? selectedProviders : row.providers,
      accounts: matched.reduce((sum, item) => sum + item.count, 0) || row.accounts,
      installable: needsUpgrade ? false : (repairFile ? Boolean(row.store?.version && asset && !row.store.error) : row.installable),
      reason: needsUpgrade
        ? (row.store?.compatibilityReason || t('需先升级主程序'))
        : (repairFile && !asset ? row.store?.reason ?? undefined : row.reason),
    })
  }
  const toCandidate = (pack: ScriptPackage, original: string, current: string): PluginAliasCandidate => ({
    packageId: pack.id,
    name: scriptPluginName(pack, recommendations, t),
    icon: icon(pack.icon, pack.providers),
    original,
    current,
    sourceLabel: scriptSourceLabel(pack, t),
    active: scripts?.operation.active === true,
  })

  // 1. 优先按云同步带回的精确脚本包身份映射匹配（区分同原名的不同第三方脚本插件）。
  if (scripts?.identities) {
    for (const item of hidden) {
      if (claimed.has(item.id)) continue
      const found = Object.entries(scripts.identities).find(([, record]) =>
        Object.values(record?.aliases || {}).includes(item.id))
      if (!found) continue
      const [pkgId, record] = found
      const entry = Object.entries(record.aliases).find(([, allocated]) => allocated === item.id)
      if (!entry) continue
      const [original] = entry
      const installed = scripts.packages.find(pack => pack.id === pkgId)
      if (installed) {
        const aliases = packageAliasesOf(installed)
        const current = aliases[original] || installed.providers[0]?.id || original
        if (current !== item.id && (counts[current] || 0) === 0) {
          claimed.add(item.id)
          bindable.push({ provider: item, candidates: [toCandidate(installed, original, current)] })
        }
        continue
      }
      const catalogRow = missing.find(row => identityMatchesScriptRow(record, row))
      if (catalogRow) {
        appendRequired(catalogRow, [item])
      } else if (record.source) {
        const sourceLabel = record.source.startsWith('magpie:') ? t('Magpie 社区') : t('第三方')
        appendRequired({
          key: `script:${pkgId}`,
          kind: 'script',
          id: pkgId,
          name: record.name || record.repository || item.label,
          sourceLabel,
          source: record.source,
          selector: record.selector || '',
          providers: [item.id],
          installed: false,
          enabled: false,
          installable: true,
          updatable: false,
          enableable: false,
          active: scripts.operation.active,
          accounts: item.count,
        }, [item])
      }
    }
  }

  // 2. 常规按提供商 ID 匹配未安装的原生/WASM 包与商店脚本推荐。
  for (const row of missing.filter(item => item.kind === 'pack').concat(missing.filter(item => item.kind === 'script'))) {
    const matched = hidden.filter(item => !claimed.has(item.id) && row.providers.includes(item.id))
    const repairFile = row.pack?.entryPresent === false && row.pack.enabled
    if (!matched.length && !repairFile) continue
    appendRequired(row, matched, repairFile)
  }

  // 3. 兼容旧版同步快照（不含 identities 元数据）：为冲突改名后的隐藏账号列出本机已安装的同源候选插件供用户确认关联。
  if (scripts?.packages.length) {
    for (const item of hidden) {
      if (claimed.has(item.id)) continue
      const parsedOriginal = parseConflictOriginal(item.id)
      const candidates: PluginAliasCandidate[] = []
      for (const pack of scripts.packages) {
        const aliases = packageAliasesOf(pack)
        for (const [original, current] of Object.entries(aliases)) {
          if (current === item.id || (counts[current] || 0) > 0) continue
          if (original === parsedOriginal || original === item.id) {
            candidates.push(toCandidate(pack, original, current))
            break
          }
        }
      }
      if (candidates.length) {
        claimed.add(item.id)
        bindable.push({ provider: item, candidates })
      }
    }
  }

  return { required, bindable, unresolved: hidden.filter(item => !claimed.has(item.id)) }
}
