import * as React from 'react'
import {
  Alert, Badge, Button, Card, Dialog, DialogBody, DialogContent, DialogFooter,
  DialogHeader, DialogTitle, Empty, EmptyDescription, EmptyTitle, Switch,
} from '@ui'
import {
  PLUGIN_GRID_CLASS,
  PluginInstallButton,
  PluginSettingsButton,
  parsePluginPublishedAtMs,
  PluginStoreItem,
  resolveInstalledSourceMeta,
  resolveStoreSourceMeta,
  resolveThirdPartyStoreTarget,
  resolveThirdPartyUpdateTarget,
  type PluginSourceBucket,
  type PluginViewMode,
  type ThirdPartyPrepareInput,
} from '../../../ui-shared/plugins-store'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import { collectorSelectionKey } from '../../../ui-shared/plugins-batch-items'
import type { PackInstallSource } from './plugins-types'
import type { CategorySourceCounts } from './plugins-filter-bar'
import type { PluginNotes } from './plugins-notes'
import type { CollectorScope } from './plugins-rail'
import type { PluginSortKey } from './plugins-toolbar'
import { api, errorMessage, openAppUpdate, toast } from './plugins-shared'
import { downloadZipBase64, type ExportedPluginZip, type PluginFundingLink } from '../../../ui-shared/plugins'
import { ScriptRepository } from '../../../ui-shared/plugins-script-catalog'
import { CollectorDetailDialog } from './plugins-collector-detail-dialog'
import { openExternal } from './update-shared'
import { t } from '../i18n'

export type CollectorAllowedRoot = {
  base: string
  env?: string
  fallbackRel?: string
  rel?: string
  kind: string
  label: string
  wsl?: boolean
  auxiliary?: boolean
}

export type InstalledCollectorCard = {
  id: string
  packId: string
  name: string
  description: string
  version: string
  signed: boolean
  verified: boolean
  source: string
  sourceInfo?: PackInstallSource | null
  homepage?: string | null
  iconUrl: string
  enabled: boolean
  detected: boolean
  detectedRoots: Array<{ path: string; kind: string; kindLabel: string; custom: boolean; exists: boolean }>
  customPaths: string[]
  allowedRoots: CollectorAllowedRoot[]
  requires?: string[]
  requests: number
  totalTokens: number
  lastTs: number | null
  lastError?: string | null
}

export type StoreCollectorEntry = {
  id: string
  name: string
  description?: string
  version?: string
  icon?: string
  downloads?: number
  stars?: number
  repository?: string | null
  homepage?: string | null
  funding?: PluginFundingLink[]
  fundingHidden?: boolean
  page?: string | null
  notes?: string | null
  publishedAt?: string | null
  prerelease?: boolean
  requires?: string[]
  abi?: number | null
  minAppVersion?: string | null
  hostCompatible?: boolean
  upgradeAppRequired?: boolean
  missingCapabilities?: string[]
  compatibilityReason?: string | null
  latestIncompatibleVersion?: string | null
  allowedRoots?: CollectorAllowedRoot[]
  sourceKind?: 'official' | 'community_wasm' | 'custom_source'
  sourceId?: string | null
  sourceName?: string | null
  installed?: boolean
  updatable?: boolean
  asset?: { size?: number } | null
}

export type CollectorUpdateEntry = {
  id: string
  current: string
  latest: string
  notes?: string | null
  page?: string | null
  publishedAt?: string | null
  prerelease?: boolean
  sourceKind?: string
  sourceId?: string | null
  sourceName?: string | null
}

export type LocalCollectorsPayload = {
  scope?: 'server' | 'client'
  deviceId?: string
  deviceName?: string
  serverName?: string
  serverSupported?: boolean
  enabled: boolean
  packs: InstalledCollectorCard[]
  store: StoreCollectorEntry[]
  updates: CollectorUpdateEntry[]
  updatableCount: number
}

export type PluginsCollectorData = {
  payload: LocalCollectorsPayload | null
  loaded: boolean
  error: string
  installedCount: number
  storeUninstalledCount: number
  updatableCount: number
  errorCount: number
  totalCount: number
  sourceCounts: CategorySourceCounts
  load: () => Promise<void>
  refresh: () => Promise<void>
  clearError: () => void
  countMatching: (
    keyword: string,
    status?: PluginStatusFilter,
    onlyErrored?: boolean,
    sourceFilter?: PluginSourceBucket,
  ) => number
  matchingSelectionKeys: (
    scope: CollectorScope,
    keyword: string,
    status?: PluginStatusFilter,
    onlyErrored?: boolean,
    sourceFilter?: PluginSourceBucket,
  ) => string[]
}

type UnitsBridge = { formatTokens?: (value: unknown) => string }

function formatTokenParts(tokens: number): { value: string; unit: string } | null {
  if (!tokens || tokens <= 0) return null
  const units = (window as unknown as { wbUnits?: UnitsBridge }).wbUnits
  const text = units?.formatTokens ? units.formatTokens(Math.round(tokens)) : Math.round(tokens).toLocaleString()
  return { value: text, unit: 'Tokens' }
}

function formatTokens(tokens: number): string {
  const parts = formatTokenParts(tokens)
  return parts ? `${parts.value} ${parts.unit}` : ''
}

function resolveCollectorIcon(iconUrl: string | undefined, resolveIcon: (path: string) => string): string | null {
  if (!iconUrl) return null
  if (iconUrl.startsWith('http') || iconUrl.startsWith('data:')) return iconUrl
  return resolveIcon(iconUrl)
}

function getInstalledCollectorSource(pack: InstalledCollectorCard) {
  return resolveInstalledSourceMeta(pack.sourceInfo, pack.signed, t, {
    officialLabel: t('官方'),
    localLabel: t('本地导入'),
  })
}

export function usePluginsCollectorData(
  apiBase = '/api/local-collectors',
  enabled = true,
): PluginsCollectorData {
  const [payload, setPayload] = React.useState<LocalCollectorsPayload | null>(null)
  const [loaded, setLoaded] = React.useState(false)
  const [error, setError] = React.useState('')
  const mountedRef = React.useRef(true)
  const loadingRef = React.useRef<Promise<void> | null>(null)

  const runLoad = React.useCallback(async (force = false): Promise<void> => {
    if (!enabled) return
    if (loadingRef.current) {
      if (!force) return loadingRef.current
      await loadingRef.current.catch(() => undefined)
    }
    const task = (async () => {
      try {
        const res = await api<LocalCollectorsPayload>('GET', apiBase)
        if (!mountedRef.current) return
        setPayload(res)
        setError('')
      } catch (cause) {
        if (mountedRef.current) setError(errorMessage(cause))
      } finally {
        if (mountedRef.current) setLoaded(true)
      }
    })()
    loadingRef.current = task
    try { await task } finally { if (loadingRef.current === task) loadingRef.current = null }
  }, [apiBase, enabled])

  const load = React.useCallback(() => runLoad(false), [runLoad])
  const refresh = React.useCallback(() => runLoad(true), [runLoad])

  React.useEffect(() => {
    mountedRef.current = true
    if (enabled) void load()
    return () => { mountedRef.current = false }
  }, [load, enabled])

  const installedCount = payload?.packs?.length ?? 0
  const storeUninstalledCount = React.useMemo(
    () => (payload?.store ?? []).filter(item => !item.installed).length,
    [payload?.store],
  )
  const updatableCount = payload?.updatableCount ?? 0
  const errorCount = React.useMemo(
    () => (payload?.packs ?? []).filter(pack => pack.enabled && Boolean(pack.lastError)).length,
    [payload?.packs],
  )
  const totalCount = installedCount + storeUninstalledCount

  const sourceCounts = React.useMemo<CategorySourceCounts>(() => {
    const counts: CategorySourceCounts = { total: 0, official: 0, community: 0, custom: 0, local: 0 }
    if (!payload) return counts
    for (const pack of payload.packs ?? []) {
      const bucket = getInstalledCollectorSource(pack).bucket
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
    scope: CollectorScope,
    keyword: string,
    status: PluginStatusFilter = 'all',
    onlyErrored = false,
    sourceFilter: PluginSourceBucket = 'all',
  ): string[] => {
    if (!payload) return []
    const q = keyword.trim().toLowerCase()
    const match = (name: string, desc: string, id: string) =>
      !q || `${name} ${desc} ${id}`.toLowerCase().includes(q)
    const updateIds = new Set((payload.updates ?? []).map(item => item.id))
    const keys: string[] = []
    for (const pack of payload.packs ?? []) {
      if (!match(pack.name, pack.description, pack.packId)) continue
      if (sourceFilter !== 'all' && getInstalledCollectorSource(pack).bucket !== sourceFilter) continue
      if (onlyErrored) {
        if (!(pack.enabled && Boolean(pack.lastError))) continue
      } else {
        if (status === 'missing') continue
        if (status === 'updatable' && !updateIds.has(pack.packId)) continue
      }
      keys.push(collectorSelectionKey(scope, pack.packId))
    }
    if (!onlyErrored && status !== 'installed' && status !== 'updatable') {
      for (const item of payload.store ?? []) {
        if (item.installed || !match(item.name, item.description || '', item.id)) continue
        if (sourceFilter !== 'all' && resolveStoreSourceMeta(item.sourceKind, item.sourceName, t).bucket !== sourceFilter) {
          continue
        }
        keys.push(collectorSelectionKey(scope, item.id))
      }
    }
    return keys
  }, [payload])

  const countMatching = React.useCallback((
    keyword: string,
    status: PluginStatusFilter = 'all',
    onlyErrored = false,
    sourceFilter: PluginSourceBucket = 'all',
  ): number => matchingSelectionKeys('server', keyword, status, onlyErrored, sourceFilter).length, [matchingSelectionKeys])

  const clearError = React.useCallback(() => setError(''), [])

  return {
    payload,
    loaded,
    error,
    installedCount,
    storeUninstalledCount,
    updatableCount,
    errorCount,
    totalCount,
    sourceCounts,
    load,
    refresh,
    clearError,
    countMatching,
    matchingSelectionKeys,
  }
}

export type CollectorSourceSlice = {
  scope: CollectorScope
  apiBase: string
  payload: LocalCollectorsPayload | null
  onRefresh: () => Promise<void>
  onPrepareThirdParty?: (input: ThirdPartyPrepareInput) => void
  onOpenLocalDirect: () => void
}

export type UnifiedCollectorRow =
  | {
    kind: 'installed'
    key: string
    scope: CollectorScope
    slice: CollectorSourceSlice
    pack: InstalledCollectorCard
    store?: StoreCollectorEntry
    update?: CollectorUpdateEntry
    downloads: number
    stars: number
    publishedAt: string | null
    publishedAtMs: number
    official: boolean
    name: string
  }
  | {
    kind: 'store'
    key: string
    scope: CollectorScope
    slice: CollectorSourceSlice
    item: StoreCollectorEntry
    downloads: number
    stars: number
    publishedAt: string | null
    publishedAtMs: number
    official: boolean
    name: string
  }

function ScopeTag({ scope, serverName }: { scope: CollectorScope; serverName: string }) {
  return (
    <Badge variant='outline' shape='tag' className='gap-1 font-normal text-muted-foreground'>
      {scope === 'client' ? (
        <svg viewBox='0 0 24 24' className='size-2.5 shrink-0' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
          <rect x='3' y='4' width='18' height='12' rx='2' />
          <path d='M2 20h20' />
        </svg>
      ) : (
        <svg viewBox='0 0 24 24' className='size-2.5 shrink-0' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
          <path d='M6.5 19h11a4 4 0 0 0 .9-7.9A5.5 5.5 0 0 0 7.7 9.4 3.5 3.5 0 0 0 6.5 19Z' />
        </svg>
      )}
      {scope === 'client' ? t('当前电脑') : (serverName || t('远程服务器'))}
    </Badge>
  )
}

export function LocalCollectorsSection({
  slices,
  query,
  status = 'all',
  sourceFilter = 'all',
  viewMode = 'cards',
  sortBy = 'downloads',
  onlyErrored = false,
  hideEmpty = false,
  showScopeTag = false,
  remoteMode = false,
  remoteServerName = '',
  sectionHeader,
  locked,
  selecting = false,
  selected,
  selectionDisabled = false,
  onToggleSelect,
  resolveIcon,
  onFileInstall,
  onOpenNotes,
}: {
  slices: CollectorSourceSlice[]
  query: string
  status?: PluginStatusFilter
  sourceFilter?: PluginSourceBucket
  viewMode?: PluginViewMode
  sortBy?: PluginSortKey
  onlyErrored?: boolean
  hideEmpty?: boolean
  showScopeTag?: boolean
  remoteMode?: boolean
  remoteServerName?: string
  sectionHeader?: React.ReactNode
  locked: boolean
  selecting?: boolean
  selected?: Set<string>
  selectionDisabled?: boolean
  onToggleSelect?: (key: string, checked: boolean) => void
  resolveIcon: (path: string) => string
  onFileInstall: () => void
  onOpenNotes?: (notes: PluginNotes) => void
}) {
  const [busyKey, setBusyKey] = React.useState('')
  const [detailTarget, setDetailTarget] = React.useState<{ kind: 'installed' | 'store'; key: string } | null>(null)
  const [removing, setRemoving] = React.useState<{ pack: InstalledCollectorCard; slice: CollectorSourceSlice } | null>(null)
  const [, setUnitsTick] = React.useState(0)

  React.useEffect(() => {
    const onChange = () => setUnitsTick(tick => tick + 1)
    window.addEventListener('wb-units-changed', onChange)
    return () => window.removeEventListener('wb-units-changed', onChange)
  }, [])

  const keyword = query.trim().toLowerCase()
  const match = (name: string, desc: string, id: string) =>
    !keyword || `${name} ${desc} ${id}`.toLowerCase().includes(keyword)

  const anyLoaded = slices.some(s => s.payload !== null)
  const showUnsupportedBanner = slices.some(s => s.scope === 'client' && s.payload?.serverSupported === false)

  const rows: UnifiedCollectorRow[] = []
  for (const slice of slices) {
    const payload = slice.payload
    if (!payload) continue
    const allPacks = payload.packs ?? []
    const allStore = payload.store ?? []
    const storeById = new Map(allStore.map(item => [item.id, item]))
    const updatesById = new Map((payload.updates ?? []).map(u => [u.id, u]))

    for (const pack of allPacks) {
      if (!match(pack.name, pack.description, pack.packId)) continue
      const sourceMeta = getInstalledCollectorSource(pack)
      if (sourceFilter !== 'all' && sourceMeta.bucket !== sourceFilter) continue
      if (onlyErrored && !(pack.enabled && Boolean(pack.lastError))) continue
      if (!onlyErrored && status === 'missing') continue
      if (!onlyErrored && status === 'updatable' && !updatesById.has(pack.packId)) continue
      const storeInfo = storeById.get(pack.packId)
      rows.push({
        kind: 'installed',
        key: `${slice.scope}:installed:${pack.packId}`,
        scope: slice.scope,
        slice,
        pack,
        store: storeInfo,
        update: updatesById.get(pack.packId),
        downloads: storeInfo?.downloads ?? 0,
        stars: storeInfo?.stars ?? 0,
        publishedAt: storeInfo?.publishedAt ?? null,
        publishedAtMs: parsePluginPublishedAtMs(storeInfo?.publishedAt),
        official: sourceMeta.bucket === 'official',
        name: pack.name,
      })
    }

    if (!onlyErrored && status !== 'installed' && status !== 'updatable') {
      for (const item of allStore) {
        if (item.installed || !match(item.name, item.description || '', item.id)) continue
        const sm = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
        if (sourceFilter !== 'all' && sm.bucket !== sourceFilter) continue
        rows.push({
          kind: 'store',
          key: `${slice.scope}:store:${item.id}`,
          scope: slice.scope,
          slice,
          item,
          downloads: item.downloads ?? 0,
          stars: item.stars ?? 0,
          publishedAt: item.publishedAt ?? null,
          publishedAtMs: parsePluginPublishedAtMs(item.publishedAt),
          official: sm.bucket === 'official',
          name: item.name,
        })
      }
    }
  }

  rows.sort((a, b) => {
    const compareName = (left: string, right: string) => left.localeCompare(right, 'zh-CN')
    if (sortBy === 'updated') {
      return (b.publishedAtMs - a.publishedAtMs)
        || (b.downloads - a.downloads)
        || (b.stars - a.stars)
        || (Number(b.kind === 'installed') - Number(a.kind === 'installed'))
        || compareName(a.name, b.name)
    }
    if (sortBy === 'downloads') return (b.downloads - a.downloads) || compareName(a.name, b.name)
    if (sortBy === 'stars') return (b.stars - a.stars) || (b.downloads - a.downloads) || compareName(a.name, b.name)
    if (sortBy === 'installed-first') {
      if (a.kind !== b.kind) return a.kind === 'installed' ? -1 : 1
      return (b.downloads - a.downloads) || compareName(a.name, b.name)
    }
    if (sortBy === 'name') return compareName(a.name, b.name)
    if (a.official !== b.official) return a.official ? -1 : 1
    return (b.downloads - a.downloads) || compareName(a.name, b.name)
  })

  async function toggleEnabled(slice: CollectorSourceSlice, pack: InstalledCollectorCard, enabled: boolean) {
    const k = `${slice.scope}:${pack.packId}`
    if (busyKey || locked) return
    setBusyKey(k)
    try {
      await api('POST', `${slice.apiBase}/enable`, { id: pack.packId, enabled })
      await slice.onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyKey('')
    }
  }

  async function installStore(slice: CollectorSourceSlice, packId: string) {
    const k = `${slice.scope}:${packId}`
    if (busyKey || locked) return
    setBusyKey(k)
    try {
      await api('POST', `${slice.apiBase}/install-store`, { id: packId })
      toast(t('本机采集插件安装成功'), 'ok')
      await slice.onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyKey('')
    }
  }

  function handleUpdateCollector(
    slice: CollectorSourceSlice,
    pack: InstalledCollectorCard,
    update: CollectorUpdateEntry,
  ) {
    const target = resolveThirdPartyUpdateTarget(pack.packId, 'local_collector', pack.sourceInfo, update)
    if (target && slice.onPrepareThirdParty) {
      slice.onPrepareThirdParty(target)
      return
    }
    void installStore(slice, pack.packId)
  }

  function handleInstallStoreItem(slice: CollectorSourceSlice, item: StoreCollectorEntry) {
    const target = resolveThirdPartyStoreTarget(item, 'local_collector')
    if (target && slice.onPrepareThirdParty) {
      slice.onPrepareThirdParty(target)
      return
    }
    void installStore(slice, item.id)
  }

  async function confirmUninstall() {
    if (!removing || busyKey) return
    const { pack, slice } = removing
    setRemoving(null)
    setDetailTarget(null)
    setBusyKey(`${slice.scope}:${pack.packId}`)
    try {
      await api('POST', `${slice.apiBase}/uninstall`, { id: pack.packId })
      toast(t('已卸载「{name}」', { name: pack.name }), 'ok')
      await slice.onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyKey('')
    }
  }

  if (!anyLoaded) {
    if (hideEmpty) return null
    return (
      <Card className='shrink-0'>
        <Empty>
          <EmptyTitle>{t('正在读取本机采集插件…')}</EmptyTitle>
        </Empty>
      </Card>
    )
  }

  const unsupportedBanner = showUnsupportedBanner ? (
    <Alert variant='warning'>
      {t('当前远程服务器版本过低，请将服务端升级后再上报本机采集用量；你仍可先管理当前电脑上的采集插件。')}
    </Alert>
  ) : null

  if (rows.length === 0) {
    if (hideEmpty) return null
    const hasFilter = Boolean(keyword || status !== 'all' || sourceFilter !== 'all')
    const singleScope = slices.length === 1 ? slices[0].scope : 'server'
    return (
      <>
        {unsupportedBanner}
        <Card className='shrink-0'>
          <Empty>
            <EmptyTitle>
              {sourceFilter === 'community' && !keyword
                ? t('暂无社区收录的用量采集插件')
                : hasFilter
                  ? t('没有匹配的用量采集插件')
                  : t('尚未安装用量采集插件')}
            </EmptyTitle>
            <EmptyDescription>
              {sourceFilter === 'community' && !keyword
                ? t('符合离线只读规范并带有 #agent2api-plugin 标签的 GitHub 采集插件仓库会自动收录到这里，也可通过右上角「更多操作 → 安装插件」直接输入 GitHub 仓库安装。')
                : hasFilter
                  ? t('切换筛选条件或调整搜索词后再查看。')
                  : singleScope === 'client' && remoteMode
                    ? t('安装到当前电脑后，即可离线只读采集本机客户端用量并同步到远程服务器。')
                    : t('用量采集插件运行在离线只读沙箱中，不联网、不改写文件。可通过右上角更多操作安装本地或第三方采集插件包。')}
            </EmptyDescription>
            {!hasFilter || sourceFilter === 'community' ? (
              <Button variant='outline' size='sm' className='mt-2' onClick={onFileInstall}>
                {t('安装插件')}
              </Button>
            ) : null}
          </Empty>
        </Card>
      </>
    )
  }

  const activeDetailRow = detailTarget ? rows.find(r => r.key === detailTarget.key) ?? null : null
  const serverLabel = remoteServerName || t('远程服务器')
  const activeDetailIconSrc = activeDetailRow
    ? resolveCollectorIcon(
      activeDetailRow.kind === 'installed'
        ? (activeDetailRow.pack.iconUrl || activeDetailRow.store?.icon)
        : activeDetailRow.item.icon,
      resolveIcon,
    )
    : null
  const activeDetailSourceMeta = activeDetailRow
    ? (activeDetailRow.kind === 'installed'
      ? getInstalledCollectorSource(activeDetailRow.pack)
      : resolveStoreSourceMeta(activeDetailRow.item.sourceKind, activeDetailRow.item.sourceName, t))
    : null
  const activeDetailTokenParts = activeDetailRow?.kind === 'installed'
    ? formatTokenParts(activeDetailRow.pack.totalTokens)
    : null

  function handleExportZip(slice: CollectorSourceSlice, pack: InstalledCollectorCard) {
    const key = `${slice.scope}:${pack.packId}`
    setBusyKey(key)
    void api<ExportedPluginZip>(
      'GET',
      `${slice.apiBase}/${encodeURIComponent(pack.packId)}/export`,
    )
      .then(async data => {
        const saved = await downloadZipBase64(data.filename, data.zipBase64)
        if (saved) toast(t('已导出插件包「{name}」', { name: data.filename }), 'ok')
      })
      .catch(cause => {
        toast(errorMessage(cause), 'err')
      })
      .finally(() => setBusyKey(''))
  }

  return (
    <>
      <section className='@container/plugin-gallery flex min-w-0 shrink-0 flex-col gap-3' aria-label={t('用量采集插件')}>
        {sectionHeader}
        {unsupportedBanner}

        <div className={viewMode === 'list' ? 'plugins-list-stack' : PLUGIN_GRID_CLASS}>
          {rows.map(row => {
            if (row.kind === 'installed') {
              const { pack, slice, store, update } = row
              const rootCount = pack.detectedRoots.filter(r => r.exists).length
              const tokenText = formatTokens(pack.totalTokens)
              const disabled = locked || busyKey === `${slice.scope}:${pack.packId}`
              const sourceMeta = getInstalledCollectorSource(pack)
              const sourceVariant = sourceMeta.variant === 'warning' ? 'outline' : sourceMeta.variant
              const footerMetric = rootCount > 0
                ? (tokenText
                  ? t('{n} 个目录 · {tokens}', { n: rootCount, tokens: tokenText })
                  : t('已识别 {n} 个目录', { n: rootCount }))
                : t('未检测到目录')
              const notesPayload: PluginNotes | null = update?.notes
                ? { name: pack.name, version: update.latest, notes: update.notes, page: update.page, prerelease: update.prerelease }
                : store?.notes
                  ? { name: pack.name, version: store.version || pack.version, notes: store.notes, page: store.page, prerelease: store.prerelease }
                  : null
              const storeNeedsAppUpgrade = store?.upgradeAppRequired === true || store?.hostCompatible === false
              const latestIncompatible = store?.latestIncompatibleVersion && !update ? store.latestIncompatibleVersion : null
              const iconSrc = resolveCollectorIcon(pack.iconUrl || store?.icon, resolveIcon)

              return (
                <PluginStoreItem
                  key={row.key}
                  viewMode={viewMode}
                  t={t}
                  name={pack.name}
                  description={pack.description}
                  version={pack.version}
                  icon={iconSrc}
                  artwork='providers'
                  sourceLabel={sourceMeta.label}
                  sourceVariant={sourceVariant}
                  highlightedSource={sourceMeta.bucket === 'official'}
                  status={!pack.enabled ? 'disabled' : pack.lastError ? 'unavailable' : 'running'}
                  metadata={sourceMeta.bucket !== 'official' ? (() => {
                    const repo = (pack.sourceInfo?.kind === 'community_wasm' || pack.sourceInfo?.kind === 'github_repo') ? pack.sourceInfo.repository : store?.repository
                    return repo ? <ScriptRepository item={{ repository: repo, stars: store?.stars }} onOpenExternal={openExternal} t={t} /> : undefined
                  })() : undefined}
                  footerMeta={footerMetric}
                  publishedAt={row.publishedAt}
                  emphasizeUpdated={sortBy === 'updated'}
                  downloads={row.downloads}
                  badges={
                    <>
                      {showScopeTag && remoteMode ? <ScopeTag scope={row.scope} serverName={serverLabel} /> : null}
                      {storeNeedsAppUpgrade ? <Badge variant='warning' shape='tag' className='font-normal'>{t('需升级主程序')}</Badge>
                        : update ? <Badge variant='warning' shape='tag' className='font-normal'>{t('可更新')}</Badge> : null}
                    </>
                  }
                  selection={selecting && onToggleSelect ? {
                    checked: selected?.has(collectorSelectionKey(row.scope, pack.packId)) === true,
                    disabled: selectionDisabled || disabled,
                    onChange: checked => onToggleSelect(collectorSelectionKey(row.scope, pack.packId), checked),
                  } : undefined}
                  actions={
                    <>
                      <PluginSettingsButton
                        name={pack.name}
                        onClick={() => setDetailTarget({ kind: 'installed', key: row.key })}
                        t={t}
                      />
                      <Switch
                        checked={pack.enabled}
                        disabled={disabled}
                        aria-label={t('启用 {name}', { name: pack.name })}
                        onCheckedChange={checked => void toggleEnabled(slice, pack, Boolean(checked))}
                      />
                    </>
                  }
                  footerAction={
                    update ? (
                      <Button variant='link' size='xs' disabled={disabled} onClick={() => handleUpdateCollector(slice, pack, update)}>
                        {t('更新 v{version}', { version: update.latest })}
                      </Button>
                    ) : notesPayload && onOpenNotes ? (
                      <Button variant='link' size='xs' onClick={() => onOpenNotes(notesPayload)}>
                        {t('更新日志')}
                      </Button>
                    ) : null
                  }
                  feedback={pack.lastError ? (
                    <p className='m-0 text-xs text-destructive'>{pack.lastError}</p>
                  ) : storeNeedsAppUpgrade ? (
                    <div className='flex flex-wrap items-center gap-2 text-xs text-warning'>
                      <span>{store?.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
                      <Button variant='link' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
                    </div>
                  ) : latestIncompatible ? (
                    <div className='flex flex-wrap items-center gap-2 text-xs text-muted-foreground'>
                      <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: latestIncompatible })}</span>
                      <Button variant='link' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
                    </div>
                  ) : null}
                  onDetails={() => setDetailTarget({ kind: 'installed', key: row.key })}
                />
              )
            }

            const { item, slice } = row
            const needsAppUpgrade = item.upgradeAppRequired === true || item.hostCompatible === false
            const disabled = locked || busyKey === `${slice.scope}:${item.id}`
            const sourceMeta = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
            const sourceVariant = sourceMeta.variant === 'warning' ? 'outline' : sourceMeta.variant
            const iconSrc = resolveCollectorIcon(item.icon, resolveIcon)

            return (
              <PluginStoreItem
                key={row.key}
                viewMode={viewMode}
                t={t}
                name={item.name}
                description={item.description || ''}
                version={item.version}
                icon={iconSrc}
                artwork='providers'
                sourceLabel={sourceMeta.label}
                sourceVariant={sourceVariant}
                highlightedSource={sourceMeta.bucket === 'official'}
                status='missing'
                publishedAt={row.publishedAt}
                emphasizeUpdated={sortBy === 'updated'}
                downloads={item.downloads}
                metadata={sourceMeta.bucket !== 'official' && item.repository ? <ScriptRepository item={{ repository: item.repository, stars: item.stars }} onOpenExternal={openExternal} t={t} /> : undefined}
                badges={
                  <>
                    {item.prerelease ? <Badge variant='warning' shape='tag' className='font-normal'>{t('beta 版')}</Badge> : null}
                    {needsAppUpgrade ? <Badge variant='warning' shape='tag' className='font-normal'>{t('需升级主程序')}</Badge> : null}
                  </>
                }
                selection={selecting && onToggleSelect ? {
                  checked: selected?.has(collectorSelectionKey(row.scope, item.id)) === true,
                  disabled: selectionDisabled || disabled,
                  onChange: checked => onToggleSelect(collectorSelectionKey(row.scope, item.id), checked),
                } : undefined}
                actions={needsAppUpgrade ? (
                  <Button variant='outline' size={viewMode === 'list' ? 'xs' : 'sm'} onClick={openAppUpdate}>
                    {t('升级主程序')}
                  </Button>
                ) : (
                  <PluginInstallButton
                    size={viewMode === 'list' ? 'xs' : 'sm'}
                    t={t}
                    disabled={disabled || !item.asset}
                    onClick={() => handleInstallStoreItem(slice, item)}
                  />
                )}
                feedback={needsAppUpgrade ? (
                  <p className='m-0 text-xs text-warning'>{item.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</p>
                ) : item.latestIncompatibleVersion ? (
                  <div className='flex flex-wrap items-center gap-2 text-xs text-muted-foreground'>
                    <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: item.latestIncompatibleVersion })}</span>
                    <Button variant='link' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
                  </div>
                ) : null}
                footerAction={
                  item.version && onOpenNotes ? (
                    <Button
                      variant='link'
                      size='xs'
                      onClick={() => onOpenNotes({
                        name: item.name,
                        version: item.version || '',
                        notes: item.notes,
                        page: item.page,
                        prerelease: item.prerelease,
                      })}
                    >
                      {t('更新日志')}
                    </Button>
                  ) : null
                }
                onDetails={() => setDetailTarget({ kind: 'store', key: row.key })}
              />
            )
          })}
        </div>
      </section>

      {/* 统一的采集插件详情与设置弹窗 */}
      <CollectorDetailDialog
        row={activeDetailRow}
        iconSrc={activeDetailIconSrc}
        sourceMeta={activeDetailSourceMeta}
        tokenParts={activeDetailTokenParts}
        remoteMode={remoteMode}
        serverLabel={serverLabel}
        locked={locked}
        busyKey={busyKey}
        onClose={() => setDetailTarget(null)}
        onToggleEnabled={(slice, pack, enabled) => void toggleEnabled(slice, pack, enabled)}
        onExportZip={handleExportZip}
        onRequestUninstall={(slice, pack) => setRemoving({ pack, slice })}
        onUpdateCollector={handleUpdateCollector}
        onInstallStoreItem={handleInstallStoreItem}
        onOpenAppUpdate={openAppUpdate}
        onOpenNotes={onOpenNotes}
      />

      <Dialog open={removing !== null} onOpenChange={open => { if (!open) setRemoving(null) }}>
        <DialogContent className='text-foreground'>
          <DialogHeader><DialogTitle>{t('卸载本机采集插件')}</DialogTitle></DialogHeader>
          <DialogBody>
            <p className='m-0 text-[13px] leading-relaxed'>
              {t('确定卸载「{name}」吗？卸载后不会删除已经汇总到报表和请求日志的历史记录，重新安装后可继续增量采集。', {
                name: removing?.pack.name || '',
              })}
            </p>
          </DialogBody>
          <DialogFooter>
            <span className='flex-1' />
            <Button variant='outline' onClick={() => setRemoving(null)}>{t('取消')}</Button>
            <Button variant='destructive' onClick={() => void confirmUninstall()}>{t('卸载')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  )
}
