import type { PluginsPayload, PluginsStorePayload, StorePlugin } from './plugins-types'

const CACHE_KEY_PREFIX = 'agent2api-plugins-installed:v1:'
const CACHE_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000
const MAX_CACHED_INLINE_ICON = 8 * 1024

export type CachedInstalledPlugins = {
  payload: PluginsPayload
  revision: string
  cachedAt: number
}

function cacheKey(gatewayBase: string): string {
  const normalized = (gatewayBase || '').trim().replace(/\/+$/, '') || 'default'
  return `${CACHE_KEY_PREFIX}${normalized}`
}

function stripHeavyInlineIcon(icon: string | null | undefined): string | null | undefined {
  if (!icon) return icon
  if (icon.startsWith('data:') && icon.length > MAX_CACHED_INLINE_ICON) return null
  return icon
}

function trimStoreForCache(items: StorePlugin[] | undefined, installedIds: Set<string>): StorePlugin[] {
  if (!Array.isArray(items)) return []
  return items
    .filter(item => installedIds.has(item.id))
    .map(item => ({ ...item, icon: stripHeavyInlineIcon(item.icon) }))
}

function sanitizeForCache(payload: PluginsPayload): PluginsPayload {
  const installedIds = new Set((payload.packs || []).map(pack => pack.id))
  const packs = (payload.packs || []).map(pack => ({
    ...pack,
    icon: stripHeavyInlineIcon(pack.icon),
  }))
  const catalog = payload.catalog
    ? { ...payload.catalog, plugins: trimStoreForCache(payload.catalog.plugins, installedIds) }
    : payload.catalog
  const communityWasmCatalog = payload.communityWasmCatalog
    ? {
        ...payload.communityWasmCatalog,
        plugins: trimStoreForCache(payload.communityWasmCatalog.plugins, installedIds),
      }
    : undefined
  const customSources = Array.isArray(payload.customSources)
    ? payload.customSources.map(source => ({
        ...source,
        plugins: trimStoreForCache(source.plugins, installedIds),
      }))
    : undefined
  const scripts = payload.scripts
    ? {
        ...payload.scripts,
        recommended: null,
        recommendations: [],
      }
    : undefined
  return {
    ...payload,
    packs,
    catalog,
    communityWasmCatalog,
    customSources,
    scripts,
  }
}

export function readCachedInstalledPlugins(gatewayBase: string): CachedInstalledPlugins | null {
  try {
    const raw = window.localStorage.getItem(cacheKey(gatewayBase))
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<CachedInstalledPlugins> | null
    if (!parsed || typeof parsed !== 'object') return null
    if (!parsed.payload || !Array.isArray(parsed.payload.packs)) return null
    const cachedAt = typeof parsed.cachedAt === 'number' ? parsed.cachedAt : 0
    if (cachedAt <= 0 || Date.now() - cachedAt > CACHE_MAX_AGE_MS) return null
    return {
      payload: parsed.payload,
      revision: typeof parsed.revision === 'string' ? parsed.revision : '',
      cachedAt,
    }
  } catch {
    return null
  }
}

export function writeCachedInstalledPlugins(gatewayBase: string, payload: PluginsPayload, revision: string): void {
  try {
    const isScoped = payload.scope === 'installed'
    const entry: CachedInstalledPlugins = {
      payload: sanitizeForCache(payload),
      // 仅新服务端拆分接口保存 revision，旧服务端回退全量时清空 revision 以避免跳过商店数据加载。
      revision: isScoped ? revision : '',
      cachedAt: Date.now(),
    }
    window.localStorage.setItem(cacheKey(gatewayBase), JSON.stringify(entry))
  } catch {
    /* ignore storage quota errors */
  }
}

export function mergePluginsPayloads(
  installed: PluginsPayload | null,
  store: PluginsStorePayload | null,
): PluginsPayload | null {
  if (!installed) return null
  if (!store) return installed
  const mergedScripts = installed.scripts
    ? {
        ...installed.scripts,
        recommendations: store.scripts?.recommendations ?? installed.scripts.recommendations,
        recommended: store.scripts?.recommended !== undefined ? store.scripts.recommended : installed.scripts.recommended,
        catalog: store.scripts?.catalog ?? installed.scripts.catalog,
      }
    : undefined
  return {
    ...installed,
    catalog: store.catalog ?? installed.catalog,
    communityWasmCatalog: store.communityWasmCatalog ?? installed.communityWasmCatalog,
    customSources: store.customSources ?? installed.customSources,
    scripts: mergedScripts,
  }
}
