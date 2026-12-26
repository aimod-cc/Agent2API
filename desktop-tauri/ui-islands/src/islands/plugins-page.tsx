import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { createRoot } from 'react-dom/client'
import { confirmDialog } from '@ui'
import type { PluginNotes } from './plugins-notes'
import type { PluginSettingsPaneId } from './plugins-settings'
import { api, bridge, errorMessage, pluginName, toast } from './plugins-shared'
import { clampMaxPackBytes, clampMaxScriptPackBytes, LEGACY_MAX_PACK_BYTES, usePluginFileInstall, type UnifiedInstallTab } from './plugins-file-install'
import { pluginOperationNotice, samePackOperation } from '../../../ui-shared/plugins'
import type { PackSummary, PluginMutation, PluginOperation, PluginUpdate, PluginsPayload, PluginsStorePayload, ReleaseState, StorePlugin } from './plugins-types'
import { mergePluginsPayloads, readCachedInstalledPlugins, writeCachedInstalledPlugins } from './plugins-cache'
import { useThirdPartyWasmController, type ThirdPartyInstallScope } from './plugins-third-party-controller'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from './desktop-connection'
import type { PluginRequest } from '../../../ui-shared/plugins-batch-runner'
import type { UnifiedInstallTarget } from '../../../ui-shared/plugins-unified-install'
import { t } from '../i18n'
import { useScriptPluginsController } from '../../../ui-shared/plugins-scripts-controller'
import type { PluginSourceBucket, PluginViewMode } from '../../../ui-shared/plugins-store'
import type { PluginDetailsPane } from '../../../ui-shared/plugins-details'
import { useGatewayBase } from './port-panel'
import { subscribePluginDiagnostics, takePluginDiagnostics } from '../../../ui-shared/plugin-startup-view'
import { getPluginStartup, subscribePluginStartup } from '../../../ui-shared/plugin-startup'
import { openExternal } from './update-shared'
import type { PluginSortKey } from './plugins-toolbar'
import { normalizePluginRailKey, PluginCategoryRail, type CollectorScope, type PluginRailKey } from './plugins-rail'
import {
  applicablePluginItems,
  collectorBatchItems,
  taskBatchItems,
  type PluginBatchAction,
  type PluginBatchItem,
} from '../../../ui-shared/plugins-batch-items'
import { usePluginBatch } from '../../../ui-shared/plugins-batch-runner'
import { usePluginStream } from '../../../ui-shared/plugins-stream-footer'
import { scriptOperationMatches } from '../../../ui-shared/plugins-script-progress'
import { summarizeNetworkError } from '../../../ui-shared/updates'
import { filterAndSortRows, type ProviderFilterState } from './plugins-rows'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import { usePluginsTaskData } from './plugins-scheduled-pane'
import { usePluginsCollectorData } from './plugins-collectors-pane'
import type { PluginErrorBannerState } from '../../../ui-shared/plugins-error-banner'
import type { OverviewDeviceFilter, OverviewTypeFilter } from './plugins-filter-bar'
import { PluginsPageDialogs } from './plugins-dialogs'
import { PluginsGalleryPane } from './plugins-gallery-pane'
import { usePluginsCatalogModel } from './plugins-catalog-model'
import { clearPendingPluginProvider, peekPendingPluginProvider, subscribePluginProviderOpen } from './plugins-navigation'
import '../styles/plugins-page.css'

const VIEW_MODE_KEY = 'agent2api-plugins-view-mode'

const DEFAULT_PROVIDER_FILTERS: ProviderFilterState = {
  ecosystem: 'all',
  agent2apiTier: 'all',
  magpieTier: 'all',
  onlyTrusted: false,
  installStatus: 'all',
}

type ConditionalPluginsResponse =
  | (PluginsPayload & { maxPackBytes?: unknown; unchanged?: false })
  | { unchanged: true; revision?: string }

type ConditionalStoreResponse =
  | (PluginsStorePayload & { unchanged?: false })
  | (PluginsPayload & { unchanged?: false })
  | { unchanged: true; revision?: string }

function readStoredViewMode(): PluginViewMode {
  try {
    return window.localStorage.getItem(VIEW_MODE_KEY) === 'list' ? 'list' : 'cards'
  } catch {
    return 'cards'
  }
}

function PluginsPage(): React.ReactElement {
  const startupView = React.useSyncExternalStore(subscribePluginStartup, getPluginStartup)
  const gatewayBase = useGatewayBase()
  const remoteTarget = desktopRemoteTarget()
  const remoteMode = Boolean(remoteTarget)
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const initialCached = React.useMemo(() => readCachedInstalledPlugins(gatewayBase), [])
  const [installedPayload, setInstalledPayload] = React.useState<PluginsPayload | null>(() => initialCached?.payload ?? null)
  const [storePayload, setStorePayload] = React.useState<PluginsStorePayload | null>(null)
  const [storeLoaded, setStoreLoaded] = React.useState(false)
  const [storeLoading, setStoreLoading] = React.useState(false)
  const payload = React.useMemo(
    () => mergePluginsPayloads(installedPayload, storePayload),
    [installedPayload, storePayload],
  )
  const [maxPackBytes, setMaxPackBytes] = React.useState(() => clampMaxPackBytes(initialCached?.payload?.maxPackBytes))
  const [maxScriptPackBytes, setMaxScriptPackBytes] = React.useState(() => clampMaxScriptPackBytes(initialCached?.payload?.maxScriptPackBytes))
  const [error, setError] = React.useState('')
  const [syncError, setSyncError] = React.useState('')
  const [busy, setBusy] = React.useState('')
  const [settingsOpen, setSettingsOpen] = React.useState(false)
  const [settingsInitialPane, setSettingsInitialPane] = React.useState<PluginSettingsPaneId>('check')
  const [settingsPackId, setSettingsPackId] = React.useState<string | null>(null)
  const [detailsPane, setDetailsPane] = React.useState<PluginDetailsPane>('settings')
  const [detailsStore, setDetailsStore] = React.useState<StorePlugin | null>(null)
  const [confirmRemove, setConfirmRemove] = React.useState<PackSummary | null>(null)
  const [notes, setNotes] = React.useState<PluginNotes | null>(null)
  const [rail, setRail] = React.useState<PluginRailKey>('installed')
  const [railTouched, setRailTouched] = React.useState(false)
  const [overviewType, setOverviewType] = React.useState<OverviewTypeFilter>('all')
  const [overviewDevice, setOverviewDevice] = React.useState<OverviewDeviceFilter>('all')
  const [collectorScope, setCollectorScope] = React.useState<CollectorScope>(() => (remoteMode ? 'client' : 'server'))
  const [providerFilters, setProviderFilters] = React.useState<ProviderFilterState>(DEFAULT_PROVIDER_FILTERS)
  const [taskStatus, setTaskStatus] = React.useState<PluginStatusFilter>('all')
  const [taskSource, setTaskSource] = React.useState<PluginSourceBucket>('all')
  const [collectorStatus, setCollectorStatus] = React.useState<PluginStatusFilter>('all')
  const [collectorSource, setCollectorSource] = React.useState<PluginSourceBucket>('all')
  const [search, setSearch] = React.useState('')
  const deferredSearch = React.useDeferredValue(search)
  const [sortBy, setSortBy] = React.useState<PluginSortKey>('updated')
  const [viewMode, setViewModeState] = React.useState<PluginViewMode>(readStoredViewMode)
  const [diagnosticsOpen, setDiagnosticsOpen] = React.useState(false)
  const [startupId, setStartupId] = React.useState<string | null>(null)
  React.useEffect(() => {
    const open = () => { const id = takePluginDiagnostics(); if (id) setStartupId(id) }
    open()
    return subscribePluginDiagnostics(open)
  }, [])
  const [scriptBusy, setScriptBusy] = React.useState(false)
  const [installTab, setInstallTab] = React.useState<UnifiedInstallTab>('file')
  const [installTabRequest, setInstallTabRequest] = React.useState(0)
  const [installTarget, setInstallTarget] = React.useState<UnifiedInstallTarget>('server')
  const [taskCreateRequest, setTaskCreateRequest] = React.useState(0)
  const [selecting, setSelecting] = React.useState(false)
  const [selected, setSelected] = React.useState(new Set<string>())
  const [missingOpen, setMissingOpen] = React.useState(false)
  const listRef = React.useRef<HTMLDivElement>(null)
  const taskData = usePluginsTaskData()
  const collectorData = usePluginsCollectorData('/api/local-collectors', true)
  const clientCollectorData = usePluginsCollectorData('/api/client-collectors', remoteMode)
  // 仅单个、由本页发起的安装需要弹窗；本地导入和批量操作有各自的结果面板。
  const pendingNotices = React.useRef(new Map<string, PluginOperation>())
  const previousSignature = React.useRef('')
  const lastRevision = React.useRef(initialCached?.revision || '')
  const storeRevision = React.useRef('')
  const storeLoadedRef = React.useRef(false)
  storeLoadedRef.current = storeLoaded
  const railRef = React.useRef<PluginRailKey>(rail)
  railRef.current = rail
  const gatewayBaseRef = React.useRef(gatewayBase)
  const lastPacksSignature = React.useRef('')
  const mounted = React.useRef(true)
  const fileOperationLocked = React.useRef(false)
  const mutationLocked = React.useRef(false)
  const busyRef = React.useRef(busy)
  busyRef.current = busy
  const scriptBusyRef = React.useRef(scriptBusy)
  scriptBusyRef.current = scriptBusy
  const targetRef = React.useRef(payload?.target)
  targetRef.current = payload?.target
  const loading = React.useRef<Promise<void> | null>(null)
  const storeLoadingPromise = React.useRef<Promise<void> | null>(null)

  const setViewMode = React.useCallback((next: PluginViewMode) => {
    setViewModeState(next)
    try { window.localStorage.setItem(VIEW_MODE_KEY, next) } catch { /* ignore */ }
  }, [])

  const updateProviderFilters = React.useCallback((patch: Partial<ProviderFilterState>) => {
    setProviderFilters(prev => ({ ...prev, ...patch }))
  }, [])

  const resetProviderFilters = React.useCallback(() => {
    setProviderFilters(DEFAULT_PROVIDER_FILTERS)
  }, [])

  const selectRail = React.useCallback((rawNext: PluginRailKey | string) => {
    const next = normalizePluginRailKey(rawNext)
    setRailTouched(true)
    setRail(next)
    setOverviewType('all')
    if (rawNext === 'client-collectors' && remoteMode) {
      setCollectorScope('client')
    } else if (rawNext === 'local-collectors') {
      setCollectorScope('server')
    }
    if (next === 'scheduled') {
      setSelecting(false)
      setSelected(new Set())
      setTaskStatus('all')
      setTaskSource('all')
      void taskData.load()
    } else if (next === 'collectors') {
      setSelecting(false)
      setSelected(new Set())
      setCollectorStatus('all')
      setCollectorSource('all')
      void collectorData.load()
      if (remoteMode) void clientCollectorData.load()
    } else if (next === 'installed' || next === 'updatable' || next === 'error') {
      void taskData.load()
      void collectorData.load()
      if (remoteMode) void clientCollectorData.load()
    }
  }, [remoteMode, taskData.load, collectorData.load, clientCollectorData.load])

  const synchronize = React.useCallback(async (result: PluginMutation): Promise<void> => {
    const app = bridge().wbApp
    const [refreshed] = await Promise.all([app?.refresh?.(), app?.refreshPluginPages?.(result)])
    if (mounted.current) {
      setSyncError(refreshed === true ? ''
        : t('插件状态已变更，但账号列表同步失败。请回到账号页点击「刷新」重试。'))
    }
  }, [])

  const loadStore = React.useCallback(async (options?: { force?: boolean }): Promise<void> => {
    if (storeLoadingPromise.current) {
      if (!options?.force) return storeLoadingPromise.current
      await storeLoadingPromise.current.catch(() => undefined)
    }
    const request = (async () => {
      if (mounted.current && !storeLoadedRef.current) setStoreLoading(true)
      try {
        const path = !options?.force && storeRevision.current
          ? `/api/plugins?scope=store&icons=url&rev=${encodeURIComponent(storeRevision.current)}`
          : '/api/plugins?scope=store&icons=url'
        const response = await api<ConditionalStoreResponse>('GET', path)
        if (!mounted.current) return
        if ('unchanged' in response && response.unchanged === true) {
          if (typeof response.revision === 'string' && response.revision) storeRevision.current = response.revision
          setStoreLoaded(true)
          return
        }
        if ('scope' in response && response.scope === 'store') {
          const storeData = response as PluginsStorePayload
          storeRevision.current = typeof storeData.revision === 'string' ? storeData.revision : ''
          setStorePayload(storeData)
          setStoreLoaded(true)
          return
        }
        // 旧服务端不识别 scope=store，直接返回全量数据时复用并标记商店已就绪。
        const full = response as PluginsPayload
        setInstalledPayload(full)
        setStorePayload(null)
        setStoreLoaded(true)
      } catch {
        /* 商店按需加载失败时保持已安装列表可见，由主错误或商店重试处理 */
      } finally {
        if (mounted.current) setStoreLoading(false)
      }
    })()
    storeLoadingPromise.current = request
    try { await request } finally { if (storeLoadingPromise.current === request) storeLoadingPromise.current = null }
  }, [])

  const load = React.useCallback(async (options?: { force?: boolean; refresh?: boolean }): Promise<void> => {
    if (loading.current) {
      if (!options?.force && !options?.refresh) return loading.current
      await loading.current.catch(() => undefined)
    }
    const request = (async () => {
      try {
        const refreshParam = options?.refresh ? '&refresh=1' : ''
        const path = !options?.force && lastRevision.current
          ? `/api/plugins?scope=installed&icons=url${refreshParam}&rev=${encodeURIComponent(lastRevision.current)}`
          : `/api/plugins?scope=installed&icons=url${refreshParam}`
        const response = await api<ConditionalPluginsResponse>('GET', path)
        if (!mounted.current) return
        if ('unchanged' in response && response.unchanged === true) {
          if (typeof response.revision === 'string' && response.revision) lastRevision.current = response.revision
          setError('')
          return
        }
        const next = response as PluginsPayload & { maxPackBytes?: unknown }
        const rev = typeof next.revision === 'string' ? next.revision : ''
        lastRevision.current = rev
        const signature = JSON.stringify({
          packs: next.packs.map(pack => ({ id: pack.id, version: pack.version, enabled: pack.enabled, providers: pack.providers })),
          running: next.host?.running,
          scripts: next.scripts?.packages.map(pack => ({
            id: pack.id, version: pack.version, enabled: pack.enabled, running: pack.running, providers: pack.providers, error: pack.error,
          })),
        })
        const changed = Boolean(previousSignature.current && previousSignature.current !== signature)
        previousSignature.current = signature
        const packsSig = JSON.stringify(next.packs.map(pack => ({
          id: pack.id, enabled: pack.enabled, ui: (pack as PackSummary & { ui?: unknown }).ui,
        })))
        const packsUiChanged = packsSig !== lastPacksSignature.current
        lastPacksSignature.current = packsSig
        setMaxPackBytes(clampMaxPackBytes(next.maxPackBytes))
        setMaxScriptPackBytes(clampMaxScriptPackBytes(next.maxScriptPackBytes))
        setInstalledPayload(next)
        writeCachedInstalledPlugins(gatewayBaseRef.current, next, rev)
        if (next.scope !== 'installed') {
          // 兼容旧服务端：未拆分时已携带完整商店目录。
          setStorePayload(null)
          setStoreLoaded(true)
        }
        if (packsUiChanged) void bridge().wbApp?.refreshPluginPages?.(next)
        setError('')
        for (const operation of next.operations || []) {
          const initial = pendingNotices.current.get(operation.id)
          if (operation.active || !initial || !samePackOperation(initial, operation)) continue
          pendingNotices.current.delete(operation.id)
          const notice = pluginOperationNotice(next, operation, t)
          if (notice) toast(notice.message, notice.kind)
        }
        if (changed) await synchronize(next)
      } catch (cause) {
        if (mounted.current) setError(errorMessage(cause))
      }
    })()
    loading.current = request
    try { await request } finally { if (loading.current === request) loading.current = null }
  }, [synchronize])

  const forceLoad = React.useCallback(async () => {
    await Promise.all([
      load({ force: true }),
      storeLoadedRef.current || railRef.current === 'providers' ? loadStore({ force: true }) : Promise.resolve(),
      taskData.refresh(),
      collectorData.refresh(),
      remoteMode ? clientCollectorData.refresh() : Promise.resolve(),
    ])
  }, [load, loadStore, taskData.refresh, collectorData.refresh, remoteMode, clientCollectorData.refresh])

  const pageLoad = React.useCallback(async () => {
    await Promise.all([
      load({ refresh: true }),
      storeLoadedRef.current || railRef.current === 'providers' ? loadStore() : Promise.resolve(),
      taskData.load(),
      collectorData.load(),
      remoteMode ? clientCollectorData.load() : Promise.resolve(),
    ])
  }, [load, loadStore, taskData.load, collectorData.load, remoteMode, clientCollectorData.load])

  React.useEffect(() => {
    mounted.current = true
    void load({ refresh: true })
    return () => { mounted.current = false }
  }, [load])

  const installedMarketCheckedAt = installedPayload?.scripts?.catalog?.marketCheckedAt ?? 0
  const lastSyncedMarketAtRef = React.useRef<number>(installedMarketCheckedAt)
  React.useEffect(() => {
    if (installedMarketCheckedAt <= 0 || installedMarketCheckedAt === lastSyncedMarketAtRef.current) return
    lastSyncedMarketAtRef.current = installedMarketCheckedAt
    if (storeLoadedRef.current || railRef.current === 'providers') {
      void loadStore()
    }
  }, [installedMarketCheckedAt, loadStore])

  React.useEffect(() => {
    if (gatewayBaseRef.current === gatewayBase) return
    gatewayBaseRef.current = gatewayBase
    const cached = readCachedInstalledPlugins(gatewayBase)
    lastRevision.current = cached?.revision || ''
    storeRevision.current = ''
    setStorePayload(null)
    setStoreLoaded(false)
    setInstalledPayload(cached?.payload ?? null)
    void load()
  }, [gatewayBase, load])

  React.useEffect(() => {
    // 仅在切换到插件商店或打开缺失插件弹窗时按需拉取完整商店目录，避免「已安装」首屏多下载 ~159 KB。
    const needsStore = rail === 'providers' || missingOpen
    if (needsStore && !storeLoaded) {
      void loadStore()
    }
  }, [rail, missingOpen, storeLoaded, loadStore])

  React.useEffect(() => {
    currentLoad = pageLoad
    currentOpenRail = selectRail
    if (pendingOpenRail) {
      const next = pendingOpenRail
      pendingOpenRail = null
      selectRail(next)
    }
    return () => {
      if (currentLoad === pageLoad) currentLoad = null
      if (currentOpenRail === selectRail) currentOpenRail = null
    }
  }, [pageLoad, selectRail])

  const run = React.useCallback(async (key: string, action: () => Promise<void>): Promise<void> => {
    if (busyRef.current || scriptBusyRef.current || fileOperationLocked.current || mutationLocked.current) return
    mutationLocked.current = true
    setBusy(key)
    try { await action() }
    catch (cause) { toast(cause instanceof Error ? cause.message : String(cause), 'err') }
    finally { mutationLocked.current = false; if (mounted.current) setBusy('') }
  }, [])

  const check = React.useCallback(async (): Promise<void> => {
    await run('check', async () => {
      const [result] = await Promise.all([
        api<{ updates: PluginUpdate[]; error: boolean; reason?: string }>('GET', '/api/plugins/update'),
        api('GET', '/api/plugins/scripts/check').catch(() => undefined),
      ])
      await forceLoad()
      if (result.error) toast(summarizeNetworkError(result.reason, t).summary || t('检查更新失败'), 'err')
    })
  }, [run, forceLoad])

  const refreshStore = React.useCallback(async (): Promise<void> => {
    await run('refresh', async () => {
      const result = await api<ReleaseState>('GET', '/api/plugins/release')
      await forceLoad()
      if (result.error) toast(summarizeNetworkError(result.reason, t).summary || t('检查更新失败'), 'err')
    })
  }, [run, forceLoad])

  const accept = React.useCallback(async (result: PluginMutation): Promise<void> => {
    setInstalledPayload(previous => previous ? { ...previous, ...result } : previous)
    await synchronize(result)
    await forceLoad()
  }, [synchronize, forceLoad])

  const mutation = React.useCallback(async (key: string, path: string, body: unknown): Promise<void> => {
    await run(key, async () => {
      const result = await api<PluginMutation>('POST', path, body)
      await accept(result)
      if (result.hostError) toast(result.hostError, 'err')
      else if (result.installNotice) toast(t(result.installNotice), 'ok')
    })
  }, [run, accept])

  const rememberPackOperation = React.useCallback((operation: PluginOperation) => {
    setInstalledPayload(previous => previous ? {
      ...previous,
      operations: [...(previous.operations || []).filter(item => item.id !== operation.id), operation],
    } : previous)
  }, [])

  const trackInstall = React.useCallback((operation: PluginOperation) => {
    pendingNotices.current.set(operation.id, operation)
    lastRevision.current = ''
    rememberPackOperation(operation)
  }, [rememberPackOperation])

  const start = React.useCallback(async (id: string, update: boolean): Promise<void> => {
    await run(`start:${id}`, async () => {
      const result = await api<{ operation: PluginOperation }>('POST', update
        ? '/api/plugins/update' : '/api/plugins/install-from-release', { id, target: targetRef.current })
      trackInstall(result.operation)
    })
  }, [run, trackInstall])

  const batchSynchronize = React.useCallback(async () => {
    const next = await api<PluginsPayload>('GET', '/api/plugins?scope=installed&icons=url')
    lastRevision.current = typeof next.revision === 'string' ? next.revision : ''
    setInstalledPayload(next)
    writeCachedInstalledPlugins(gatewayBaseRef.current, next, lastRevision.current)
    await synchronize(next)
  }, [synchronize])

  const batchCompleted = React.useCallback((items: PluginBatchItem[]) => {
    setSelected(previous => {
      const next = new Set(previous)
      items.forEach(item => next.delete(item.key))
      return next
    })
    if (items.some(item => item.kind === 'collector')) {
      void window.wbAgentPanel?.refreshLocalDirect?.()
    }
  }, [])

  const batch = usePluginBatch({
    request: api,
    refresh: forceLoad,
    target: payload?.target || '',
    t,
    disabled: Boolean(busy) || scriptBusy || fileOperationLocked.current,
    synchronize: batchSynchronize,
    completed: batchCompleted,
  })

  const onTaskPluginInstalled = React.useCallback(() => taskData.refresh(), [taskData.refresh])
  const onCollectorInstalled = React.useCallback(async (scope?: ThirdPartyInstallScope) => {
    const isClient = scope ? scope === 'client' : installTarget === 'client'
    if (isClient) {
      await clientCollectorData.refresh()
    } else {
      await collectorData.refresh()
    }
    void window.wbAgentPanel?.refreshLocalDirect?.()
  }, [installTarget, clientCollectorData.refresh, collectorData.refresh])

  const installRequest = React.useCallback<PluginRequest>(async (method, path, body, options) => {
    if (remoteMode && installTarget === 'client') {
      if (path.startsWith('/api/plugins/install')) {
        return api(method, path.replace('/api/plugins/install', '/api/client-collectors/install'), body, options)
      }
      if (path.startsWith('/api/plugins/third-party/')) {
        return api(method, path.replace('/api/plugins/third-party/', '/api/client-collectors/third-party/'), body, options)
      }
      if (path.startsWith('/api/task-plugins/')) {
        throw new Error(t('当前安装位置为「当前电脑」，仅支持本机采集插件；如需安装定时任务插件，请将安装位置切到「远程服务器」'))
      }
      if (path.startsWith('/api/plugins/scripts/')) {
        throw new Error(t('当前安装位置为「当前电脑」，仅支持本机采集插件；如需安装脚本插件，请将安装位置切到「远程服务器」'))
      }
    }
    return api(method, path, body, options)
  }, [remoteMode, installTarget])

  const desktopPickFolder = React.useMemo<((currentPath?: string) => Promise<string | null>) | undefined>(() => {
    if (remoteMode) return undefined
    const desktop = (window as unknown as {
      workbuddyDesktop?: {
        platform?: string
        pickFolder?: (defaultDir?: string | null) => Promise<{ canceled?: boolean; path?: string } | null | undefined>
      }
    }).workbuddyDesktop
    if (desktop?.platform === 'web' || typeof desktop?.pickFolder !== 'function') return undefined
    const pick = desktop.pickFolder
    return async currentPath => {
      const result = await pick(currentPath ?? null)
      if (!result || result.canceled || typeof result.path !== 'string') return null
      const trimmed = result.path.trim()
      return trimmed || null
    }
  }, [remoteMode])

  const fileInstall = usePluginFileInstall({
    request: installRequest,
    t,
    scope: remoteMode ? installTarget : 'server',
    maxPackBytes,
    maxScriptPackBytes,
    scriptsAvailable: !(remoteMode && installTarget === 'client') && Boolean(payload?.scripts),
    previewAvailable: (remoteMode && installTarget === 'client') || payload?.supportsPackPreview === true,
    disabled: Boolean(busy) || scriptBusy || batch.running,
    accept,
    onTaskPluginInstalled,
    onCollectorInstalled: () => onCollectorInstalled(remoteMode ? installTarget : 'server'),
    refresh: forceLoad,
    remember: rememberPackOperation,
  })
  fileOperationLocked.current = fileInstall.running
  mutationLocked.current = Boolean(busy) || batch.running

  const target = payload?.target || ''
  const locked = Boolean(busy) || scriptBusy || batch.running || fileInstall.running
  const resolveIcon = React.useCallback((path: string) => `${gatewayBase.replace(/\/+$/, '')}${path}`, [gatewayBase])
  const scriptRequest = React.useCallback((path: string, body: Record<string, unknown>) => api('POST', path, body), [])

  const {
    packs, host, catalog, installedIds, storeById, detailsItem, detailsInstallable,
    unpublishedCount, operations, operationById, active, settingsPack, settingsOperation,
    updatesById, scripts, allRows, providerCounts, showCustomSources,
    batchItems: providerBatchItems, batchItemByKey: providerBatchItemByKey, pendingUpdates: providerPendingUpdates, missing, missingAccounts,
  } = usePluginsCatalogModel({
    payload,
    storeLoaded,
    startupSnapshot: startupView.value,
    detailsStore,
    settingsPackId,
    resolveIcon,
    t,
  })

  const scriptCtrl = useScriptPluginsController({
    state: scripts,
    request: scriptRequest,
    refresh: forceLoad,
    t,
    disabled: locked,
    onBusyChange: setScriptBusy,
    resolveIcon,
    onOpenExternal: openExternal,
    onConfigureBun: () => {
      setSettingsInitialPane('bun')
      setSettingsOpen(true)
    },
  })

  React.useEffect(() => {
    if (!showCustomSources && providerFilters.ecosystem === 'custom') {
      setProviderFilters(prev => ({ ...prev, ecosystem: 'all' }))
    }
    if (!scripts && providerFilters.ecosystem === 'magpie') {
      setProviderFilters(prev => ({ ...prev, ecosystem: 'all', magpieTier: 'all' }))
    }
  }, [showCustomSources, scripts, providerFilters.ecosystem])

  const taskUpdatable = taskData.loaded ? taskData.updatableCount : (payload?.taskUpdateCount ?? 0)
  const collectorUpdatable = collectorData.loaded ? collectorData.updatableCount : (payload?.collectorUpdateCount ?? 0)
  const clientCollectorUpdatable = remoteMode ? clientCollectorData.updatableCount : 0
  const clientCollectorInstalled = remoteMode ? clientCollectorData.installedCount : 0
  const clientCollectorErrors = remoteMode ? clientCollectorData.errorCount : 0
  const collectorsRailCount = remoteMode
    ? Math.max(collectorData.totalCount, clientCollectorData.totalCount)
    : collectorData.totalCount
  const mergedRailCounts = React.useMemo(() => ({
    installed: providerCounts.installed + taskData.installedCount + collectorData.installedCount + clientCollectorInstalled,
    updatable: providerCounts.updatable + taskUpdatable + collectorUpdatable + clientCollectorUpdatable,
    error: providerCounts.error + collectorData.errorCount + clientCollectorErrors,
    providers: providerCounts.total,
    scheduled: taskData.totalCount,
    scheduledUpdatable: taskUpdatable,
    collectors: collectorsRailCount,
    collectorsUpdatable: collectorUpdatable + clientCollectorUpdatable,
  }), [
    providerCounts.installed, providerCounts.updatable, providerCounts.error, providerCounts.total,
    taskData.installedCount, taskData.totalCount, taskUpdatable,
    collectorData.installedCount, collectorData.errorCount, collectorUpdatable,
    clientCollectorInstalled, clientCollectorErrors, clientCollectorUpdatable, collectorsRailCount,
  ])

  React.useEffect(() => {
    if (!payload || railTouched) return
    if (mergedRailCounts.installed === 0 && mergedRailCounts.providers > 0 && rail === 'installed') {
      setRail('providers')
    }
  }, [payload, railTouched, mergedRailCounts.installed, mergedRailCounts.providers, rail])

  React.useEffect(() => {
    if (rail === 'error' && mergedRailCounts.error === 0) setRail('installed')
  }, [rail, mergedRailCounts.error])

  React.useEffect(() => {
    if (!payload) return
    bridge().wbApp?.updatePluginsBadge?.(mergedRailCounts.updatable)
  }, [payload, mergedRailCounts.updatable])

  const deferredKeyword = deferredSearch.trim().toLocaleLowerCase()
  const filteredRows = React.useMemo(
    () => filterAndSortRows(allRows, rail, providerFilters, deferredKeyword, sortBy),
    [allRows, rail, providerFilters, deferredKeyword, sortBy],
  )
  const streamResetKey = React.useMemo(
    () => JSON.stringify([rail, overviewType, providerFilters, deferredKeyword, sortBy]),
    [rail, overviewType, providerFilters, deferredKeyword, sortBy],
  )
  const stream = usePluginStream(filteredRows.length, streamResetKey)
  const visibleRows = React.useMemo(() => stream.slice(filteredRows), [stream, filteredRows])

  const unmatchedScriptOperation = Boolean(
    scripts && scriptCtrl.operation.active
    && !visibleRows.some(row => (row.kind === 'script-installed' && scriptOperationMatches(scriptCtrl.operation, row.pack))
      || (row.kind === 'script-recommended' && scriptOperationMatches(scriptCtrl.operation, row.item)))
  )

  const pollBusy = active || scripts?.operation.active === true || catalog?.checking === true
    || scripts?.catalog?.refreshing === true || fileInstall.running || batch.running || Boolean(busy) || scriptBusy
  React.useEffect(() => {
    let activeTimer = true
    let timer = 0
    const interval = pollBusy ? 1500 : 8000
    const schedule = () => {
      timer = window.setTimeout(async () => {
        if (!activeTimer || !mounted.current) return
        const page = bridge().wbApp?.currentPage
        if (!document.hidden && (!page || page === 'plugins')) {
          await load()
          if (railRef.current === 'providers' && (pollBusy || !storeLoadedRef.current)) {
            await loadStore()
          }
        }
        if (activeTimer && mounted.current) schedule()
      }, interval)
    }
    schedule()
    return () => { activeTimer = false; window.clearTimeout(timer) }
  }, [load, loadStore, pollBusy])

  const isOverviewRail = rail === 'installed' || rail === 'updatable'
  const isErrorRail = rail === 'error'
  const isScheduledRail = rail === 'scheduled'
  const isCollectorRail = rail === 'collectors'

  const effectiveTaskStatus: PluginStatusFilter = isScheduledRail
    ? taskStatus
    : rail === 'updatable' ? 'updatable' : 'installed'
  const effectiveCollectorStatus: PluginStatusFilter = isCollectorRail
    ? collectorStatus
    : rail === 'updatable' ? 'updatable' : 'installed'

  const includeServerInOverview = !remoteMode || overviewDevice !== 'client'
  const includeClientInOverview = remoteMode && overviewDevice !== 'server'

  const taskBatchList = React.useMemo(
    () => taskBatchItems(taskData.payload, t),
    [taskData.payload],
  )
  const serverCollectorBatchList = React.useMemo(
    () => collectorBatchItems(
      collectorData.payload,
      'server',
      '/api/local-collectors',
      t,
      resolveIcon,
      remoteMode ? (remoteServerName || t('远程服务器')) : undefined,
    ),
    [collectorData.payload, resolveIcon, remoteMode, remoteServerName],
  )
  const clientCollectorBatchList = React.useMemo(
    () => (remoteMode
      ? collectorBatchItems(
        clientCollectorData.payload,
        'client',
        '/api/client-collectors',
        t,
        resolveIcon,
        t('当前电脑'),
      )
      : []),
    [remoteMode, clientCollectorData.payload, resolveIcon],
  )
  const batchItems = React.useMemo(
    () => [...providerBatchItems, ...taskBatchList, ...serverCollectorBatchList, ...clientCollectorBatchList],
    [providerBatchItems, taskBatchList, serverCollectorBatchList, clientCollectorBatchList],
  )
  const batchItemByKey = React.useMemo(() => {
    const map = new Map(providerBatchItemByKey)
    for (const item of taskBatchList) map.set(item.key, item)
    for (const item of serverCollectorBatchList) map.set(item.key, item)
    for (const item of clientCollectorBatchList) map.set(item.key, item)
    return map
  }, [providerBatchItemByKey, taskBatchList, serverCollectorBatchList, clientCollectorBatchList])
  const taskPendingUpdates = React.useMemo(
    () => applicablePluginItems(taskBatchList, 'update'),
    [taskBatchList],
  )
  const serverCollectorPendingUpdates = React.useMemo(
    () => applicablePluginItems(serverCollectorBatchList, 'update'),
    [serverCollectorBatchList],
  )
  const clientCollectorPendingUpdates = React.useMemo(
    () => applicablePluginItems(clientCollectorBatchList, 'update'),
    [clientCollectorBatchList],
  )
  const pendingUpdates = React.useMemo(() => {
    if (isScheduledRail) return taskPendingUpdates
    if (isCollectorRail) return remoteMode && collectorScope === 'client' ? clientCollectorPendingUpdates : serverCollectorPendingUpdates
    if (rail === 'providers') return providerPendingUpdates
    return [
      ...(includeServerInOverview ? [...providerPendingUpdates, ...taskPendingUpdates, ...serverCollectorPendingUpdates] : []),
      ...(includeClientInOverview ? clientCollectorPendingUpdates : []),
    ]
  }, [
    isScheduledRail, isCollectorRail, rail, remoteMode, collectorScope,
    includeServerInOverview, includeClientInOverview,
    providerPendingUpdates, taskPendingUpdates, serverCollectorPendingUpdates, clientCollectorPendingUpdates,
  ])

  const matchingTaskKeys = React.useMemo(
    () => taskData.matchingSelectionKeys(
      effectiveTaskStatus,
      deferredKeyword,
      isScheduledRail ? taskSource : 'all',
    ),
    [taskData.matchingSelectionKeys, effectiveTaskStatus, deferredKeyword, isScheduledRail, taskSource],
  )
  const matchingTasksCount = matchingTaskKeys.length
  const matchingServerCollectorKeys = React.useMemo(
    () => collectorData.matchingSelectionKeys(
      'server',
      deferredKeyword,
      effectiveCollectorStatus,
      isErrorRail,
      isCollectorRail ? collectorSource : 'all',
    ),
    [collectorData.matchingSelectionKeys, deferredKeyword, effectiveCollectorStatus, isErrorRail, isCollectorRail, collectorSource],
  )
  const matchingClientCollectorKeys = React.useMemo(
    () => (remoteMode
      ? clientCollectorData.matchingSelectionKeys(
        'client',
        deferredKeyword,
        effectiveCollectorStatus,
        isErrorRail,
        isCollectorRail ? collectorSource : 'all',
      )
      : []),
    [remoteMode, clientCollectorData.matchingSelectionKeys, deferredKeyword, effectiveCollectorStatus, isErrorRail, isCollectorRail, collectorSource],
  )

  const hasAny = allRows.length > 0
  const selectableVisibleKeys = React.useMemo(() => {
    const providerKeys = filteredRows
      .map(row => row.selectionKey)
      .filter(key => !batchItemByKey.get(key)?.active)
    if (isScheduledRail) return matchingTaskKeys
    if (isCollectorRail) return remoteMode && collectorScope === 'client' ? matchingClientCollectorKeys : matchingServerCollectorKeys
    if (isErrorRail) return [...providerKeys, ...matchingClientCollectorKeys, ...matchingServerCollectorKeys]
    if (isOverviewRail) {
      const collectorKeys = [
        ...(includeClientInOverview ? matchingClientCollectorKeys : []),
        ...(includeServerInOverview ? matchingServerCollectorKeys : []),
      ]
      if (overviewType === 'providers') return includeServerInOverview ? providerKeys : []
      if (overviewType === 'scheduled') return includeServerInOverview ? matchingTaskKeys : []
      if (overviewType === 'collectors') return collectorKeys
      return [
        ...(includeServerInOverview ? [...providerKeys, ...matchingTaskKeys] : []),
        ...collectorKeys,
      ]
    }
    return providerKeys
  }, [
    filteredRows, batchItemByKey, isScheduledRail, isCollectorRail, isErrorRail, isOverviewRail,
    remoteMode, collectorScope, includeServerInOverview, includeClientInOverview, overviewType,
    matchingTaskKeys, matchingServerCollectorKeys, matchingClientCollectorKeys,
  ])

  const changeSelection = React.useCallback((keys: string[], checked: boolean): void => {
    setSelected(previous => {
      const next = new Set(previous)
      keys.forEach(key => checked ? next.add(key) : next.delete(key))
      return next
    })
  }, [])
  const handleToggleSelect = React.useCallback((key: string, checked: boolean): void => {
    changeSelection([key], checked)
  }, [changeSelection])

  const batchItemsRef = React.useRef(batchItems)
  batchItemsRef.current = batchItems
  const missingRef = React.useRef(missing)
  missingRef.current = missing
  const selectedRef = React.useRef(selected)
  selectedRef.current = selected
  const pendingUpdatesRef = React.useRef(pendingUpdates)
  pendingUpdatesRef.current = pendingUpdates

  const confirmBatch = React.useCallback((action: PluginBatchAction, items?: PluginBatchItem[]): void => {
    const picked = items ?? batchItemsRef.current.filter(item => selectedRef.current.has(item.key))
    const current = picked.flatMap(item => {
      const row = item.required
        ? missingRef.current.required.find(r => r.key === item.key) || batchItemsRef.current.find(r => r.key === item.key)
        : batchItemsRef.current.find(r => r.key === item.key)
      return row ? [{ ...row, required: item.required }] : []
    })
    const targets = applicablePluginItems(current, action)
    if (targets.length) batch.prepare(action, targets)
  }, [batch.prepare])

  React.useEffect(() => {
    if (!payload) return
    const valid = new Set(batchItems.map(item => item.key))
    setSelected(previous => {
      const next = new Set([...previous].filter(key => valid.has(key)))
      return next.size === previous.size ? previous : next
    })
  }, [payload, batchItems])

  React.useEffect(() => {
    if (listRef.current) listRef.current.scrollTop = 0
  }, [rail, overviewType, overviewDevice, collectorScope, providerFilters, deferredKeyword, sortBy, taskStatus, taskSource, collectorStatus, collectorSource])

  React.useEffect(() => {
    if (settingsPackId && payload && !settingsPack) setSettingsPackId(null)
    if (detailsStore && installedIds.has(detailsStore.id)) setDetailsStore(null)
  }, [payload, settingsPack, settingsPackId, detailsStore, installedIds])

  const [pendingProviderOpen, setPendingProviderOpen] = React.useState<{ provider: string; seq: number } | null>(() => peekPendingPluginProvider())
  React.useEffect(() => {
    const existing = peekPendingPluginProvider()
    if (existing) setPendingProviderOpen(existing)
    return subscribePluginProviderOpen(target => setPendingProviderOpen(target))
  }, [])
  React.useEffect(() => {
    if (!pendingProviderOpen) return
    const { provider, seq } = pendingProviderOpen
    if (!provider) {
      selectRail('installed')
      clearPendingPluginProvider(seq)
      setPendingProviderOpen(null)
      return
    }
    if (!payload) return
    const matched = packs.find(pack => pack.id === provider || pack.providers.some(item => item.id === provider))
    selectRail('installed')
    if (matched) {
      setDetailsPane('settings')
      setSettingsPackId(matched.id)
    } else {
      setSearch(provider)
    }
    clearPendingPluginProvider(seq)
    setPendingProviderOpen(null)
  }, [pendingProviderOpen, payload, packs, selectRail])

  const openPackDetails = React.useCallback((id: string, pane: PluginDetailsPane): void => {
    setDetailsPane(pane)
    setSettingsPackId(id)
  }, [])
  const handleEnablePack = React.useCallback((id: string, enabled: boolean) => {
    void mutation(`enable:${id}`, '/api/plugins/enable', { id, enabled })
  }, [mutation])
  const handlePackSettings = React.useCallback((id: string) => openPackDetails(id, 'settings'), [openPackDetails])
  const handlePackAbout = React.useCallback((id: string) => openPackDetails(id, 'about'), [openPackDetails])
  const thirdParty = useThirdPartyWasmController({
    mounted,
    onStarted: trackInstall,
    onTaskPluginInstalled,
    onCollectorInstalled,
  })
  const handleUpdatePack = React.useCallback((id: string) => {
    const update = updatesById.get(id)
    if (update?.sourceKind === 'community_wasm') {
      if (settingsPackId === id) setSettingsPackId(null)
      thirdParty.prepare({ sourceKind: 'community_wasm', id })
    } else if (update?.sourceKind === 'custom_source' && update.sourceId) {
      if (settingsPackId === id) setSettingsPackId(null)
      thirdParty.prepare({ sourceKind: 'custom_source', id, sourceId: update.sourceId })
    } else {
      void start(id, true)
    }
  }, [updatesById, settingsPackId, thirdParty.prepare, start])

  const handleInstallStore = React.useCallback((item: StorePlugin) => {
    if (!thirdParty.installStoreItem(item)) void start(item.id, false)
  }, [thirdParty.installStoreItem, start])
  const openUnifiedInstall = React.useCallback((tab: UnifiedInstallTab = 'file', targetOverride?: UnifiedInstallTarget) => {
    setInstallTarget(remoteMode ? (targetOverride ?? (rail === 'collectors' && collectorScope === 'client' ? 'client' : 'server')) : 'server')
    setInstallTab(tab)
    setInstallTabRequest(value => value + 1)
    fileInstall.show()
  }, [fileInstall.show, remoteMode, rail, collectorScope])
  React.useEffect(() => {
    currentOpenInstall = openUnifiedInstall
    return () => {
      if (currentOpenInstall === openUnifiedInstall) currentOpenInstall = null
    }
  }, [openUnifiedInstall])
  const handleOpenInstall = React.useCallback(() => openUnifiedInstall('file'), [openUnifiedInstall])
  const handleOpenRemoteInstall = React.useCallback(() => openUnifiedInstall('remote'), [openUnifiedInstall])
  const handlePrepareServerThirdParty = React.useCallback((input: Parameters<typeof thirdParty.prepare>[0]) => {
    thirdParty.prepare(input, 'server')
  }, [thirdParty.prepare])
  const handlePrepareClientThirdParty = React.useCallback((input: Parameters<typeof thirdParty.prepare>[0]) => {
    thirdParty.prepare(input, 'client')
  }, [thirdParty.prepare])
  const handleOpenStoreDetails = React.useCallback((item: StorePlugin) => setDetailsStore(item), [])
  const handleShowStoreNotes = React.useCallback((item: StorePlugin) => {
    setNotes({
      name: pluginName(item.id, item.name),
      version: item.version || '',
      notes: item.notes,
      page: item.page,
      prerelease: item.prerelease,
    })
  }, [])

  const handleToggleSelectMode = React.useCallback(() => {
    setSelecting(value => !value)
    setSelected(new Set())
  }, [])
  const handleUpdateAll = React.useCallback(() => confirmBatch('update', pendingUpdatesRef.current), [confirmBatch])
  const handleOpenMissing = React.useCallback(() => setMissingOpen(true), [])
  const handleRemoveMissingAccounts = React.useCallback(() => {
    void (async () => {
      if (!missingAccounts) return
      const confirmed = await confirmDialog(
        t('将永久移除缺失插件对应的 {accounts} 个不可用账号，不会安装缺失插件。移除后无法恢复，如需继续使用请重新添加账号。', { accounts: missingAccounts }),
        { title: t('移除不可用账号'), confirmText: t('移除账号'), destructive: true },
      )
      if (!confirmed) return
      await run('remove-missing-accounts', async () => {
        const result = await api<{ removed?: unknown[]; failed?: Array<{ error?: string }> }>('POST', '/api/accounts/missing-plugin/remove', {})
        const removed = Array.isArray(result?.removed) ? result.removed.length : 0
        const failed = Array.isArray(result?.failed) ? result.failed.length : 0
        await Promise.all([
          forceLoad(),
          Promise.resolve(bridge().wbApp?.refresh?.()).catch(() => undefined),
        ])
        if (failed > 0 && removed === 0) {
          toast(t('移除失败：{message}', { message: result?.failed?.[0]?.error || t('部分受保护账号无法移除') }), 'err')
        } else if (failed > 0) {
          toast(t('已移除 {removed} 个不可用账号，另有 {failed} 个账号未能移除', { removed, failed }), 'ok')
        } else if (removed > 0) {
          toast(t('已移除 {count} 个不可用账号', { count: removed }), 'ok')
        }
      })
    })()
  }, [missingAccounts, run, forceLoad])
  const handleRefreshStore = React.useCallback(() => { void refreshStore() }, [refreshStore])
  const handleCheck = React.useCallback(() => { void check() }, [check])
  const handleOpenSettings = React.useCallback(() => {
    setSettingsInitialPane('check')
    setSettingsOpen(true)
  }, [])
  const handleManageCustomSources = React.useCallback(() => {
    setSettingsInitialPane('sources')
    setSettingsOpen(true)
  }, [])
  const handleOpenBunSettings = React.useCallback(() => {
    setSettingsInitialPane('bun')
    setSettingsOpen(true)
  }, [])
  const handleOpenDiagnostics = React.useCallback(() => setDiagnosticsOpen(true), [])
  const handleExitBatch = React.useCallback(() => { setSelecting(false); setSelected(new Set()) }, [])
  const handleTaskCreate = React.useCallback(() => setTaskCreateRequest(value => value + 1), [])
  const handleTaskNotify = React.useCallback((message: string, kind?: 'ok' | 'err') => {
    toast(message, kind === 'err' ? 'err' : 'ok')
  }, [])
  const handleOpenScheduledPage = React.useCallback((pluginId?: string) => {
    bridge().wbApp?.showPage?.('scheduled')
    if (pluginId) window.wbScheduledPage?.openCreateForPlugin?.(pluginId)
  }, [])
  const scrollListToTop = React.useCallback(() => { listRef.current?.scrollTo({ top: 0, behavior: 'smooth' }) }, [])

  const matchingServerCollectors = matchingServerCollectorKeys.length
  const matchingClientCollectors = matchingClientCollectorKeys.length
  const matchingCollectorsCount = isCollectorRail
    ? (remoteMode && collectorScope === 'client' ? matchingClientCollectors : matchingServerCollectors)
    : isErrorRail
      ? matchingServerCollectors + matchingClientCollectors
      : (includeServerInOverview ? matchingServerCollectors : 0) + (includeClientInOverview ? matchingClientCollectors : 0)

  const overviewProviderCount = includeServerInOverview
    ? (rail === 'updatable' ? providerCounts.updatable : providerCounts.installed)
    : 0
  const overviewTaskCount = includeServerInOverview
    ? (rail === 'updatable' ? taskUpdatable : taskData.installedCount)
    : 0
  const overviewCollectorCount = (includeServerInOverview
    ? (rail === 'updatable' ? collectorUpdatable : collectorData.installedCount)
    : 0) + (includeClientInOverview
    ? (rail === 'updatable' ? clientCollectorUpdatable : clientCollectorData.installedCount)
    : 0)

  const toolbarCount = isScheduledRail
    ? matchingTasksCount
    : isCollectorRail
      ? matchingCollectorsCount
      : isErrorRail
        ? filteredRows.length + matchingCollectorsCount
        : isOverviewRail
          ? (overviewType === 'all'
            ? (includeServerInOverview ? filteredRows.length + matchingTasksCount : 0) + matchingCollectorsCount
            : overviewType === 'providers' ? (includeServerInOverview ? filteredRows.length : 0)
              : overviewType === 'scheduled' ? (includeServerInOverview ? matchingTasksCount : 0) : matchingCollectorsCount)
          : filteredRows.length

  const activeCollectorErrorData = remoteMode && collectorScope === 'client' ? clientCollectorData : collectorData
  const topBanner: PluginErrorBannerState | null = isScheduledRail
    ? (taskData.error ? {
      message: taskData.error,
      retryDisabled: locked,
      onRetry: () => { void taskData.refresh() },
      onDismiss: taskData.clearError,
    } : null)
    : isCollectorRail
      ? (activeCollectorErrorData.error ? {
        message: activeCollectorErrorData.error,
        retryDisabled: locked,
        onRetry: () => { void activeCollectorErrorData.refresh() },
        onDismiss: activeCollectorErrorData.clearError,
      } : null)
      : error ? {
        message: error,
        retryDisabled: locked,
        onRetry: () => { void forceLoad() },
        onDismiss: () => setError(''),
      } : syncError ? {
        message: syncError,
        retryDisabled: locked,
        onRetry: () => {
          void bridge().wbApp?.refresh?.().then(refreshed => {
            if (mounted.current && refreshed === true) setSyncError('')
          })
        },
        onDismiss: () => setSyncError(''),
      } : scriptCtrl.failureBanner

  return <>
    <div className='plugins-page-layout'>
      <PluginCategoryRail
        value={rail}
        counts={mergedRailCounts}
        onChange={selectRail}
      />

      <PluginsGalleryPane
        rail={rail}
        remoteMode={remoteMode}
        remoteServerName={remoteServerName}
        collectorScope={collectorScope}
        overviewDevice={overviewDevice}
        payload={payload}
        storeLoading={storeLoading}
        host={host}
        scripts={scripts}
        catalog={catalog}
        target={target}
        toolbarCount={toolbarCount}
        search={search}
        deferredKeyword={deferredKeyword}
        deferredSearch={deferredSearch}
        sortBy={sortBy}
        viewMode={viewMode}
        selecting={selecting}
        selected={selected}
        locked={locked}
        busy={busy}
        active={active}
        hasAny={hasAny}
        unpublishedCount={unpublishedCount}
        showCustomSources={showCustomSources}
        overviewType={overviewType}
        overviewProviderCount={overviewProviderCount}
        overviewTaskCount={overviewTaskCount}
        overviewCollectorCount={overviewCollectorCount}
        providerFilters={providerFilters}
        providerCounts={providerCounts}
        taskStatus={taskStatus}
        taskSource={taskSource}
        collectorStatus={collectorStatus}
        collectorSource={collectorSource}
        taskData={taskData}
        collectorData={collectorData}
        clientCollectorData={clientCollectorData}
        matchingTasksCount={matchingTasksCount}
        matchingCollectorsCount={matchingCollectorsCount}
        effectiveTaskStatus={effectiveTaskStatus}
        effectiveCollectorStatus={effectiveCollectorStatus}
        filteredRows={filteredRows}
        visibleRows={visibleRows}
        stream={stream}
        unmatchedScriptOperation={unmatchedScriptOperation}
        scriptCtrl={scriptCtrl}
        batchItems={batchItems}
        batchItemByKey={batchItemByKey}
        selectableVisibleKeys={selectableVisibleKeys}
        pendingUpdatesCount={pendingUpdates.length}
        missingCount={missing.required.length + missing.bindable.length + missing.unresolved.length}
        missingAccounts={missingAccounts}
        batch={batch}
        fileInstall={fileInstall}
        topBanner={topBanner}
        operationById={operationById}
        updatesById={updatesById}
        taskCreateRequest={taskCreateRequest}
        listRef={listRef}
        resolveIcon={resolveIcon}
        scriptRequest={scriptRequest}
        onSelectRail={selectRail}
        onOverviewTypeChange={next => {
          setOverviewType(next)
          setSelected(new Set())
        }}
        onOverviewDeviceChange={next => {
          setOverviewDevice(next)
          setSelected(new Set())
        }}
        onCollectorScopeChange={next => {
          setCollectorScope(next)
          setSelected(new Set())
          if (next === 'client') void clientCollectorData.load()
          else void collectorData.load()
        }}
        onProviderFiltersChange={updateProviderFilters}
        onResetProviderFilters={resetProviderFilters}
        onManageCustomSources={handleManageCustomSources}
        onTaskStatusChange={setTaskStatus}
        onTaskSourceChange={setTaskSource}
        onCollectorStatusChange={setCollectorStatus}
        onCollectorSourceChange={setCollectorSource}
        onSearch={setSearch}
        onSort={setSortBy}
        onViewMode={setViewMode}
        onToggleSelectMode={handleToggleSelectMode}
        onChangeSelection={changeSelection}
        onToggleSelect={handleToggleSelect}
        onConfirmBatch={confirmBatch}
        onUpdateAll={handleUpdateAll}
        onExitBatch={handleExitBatch}
        onTaskCreate={handleTaskCreate}
        onOpenInstall={handleOpenInstall}
        onOpenMissing={handleOpenMissing}
        onRemoveMissingAccounts={handleRemoveMissingAccounts}
        removingMissingAccounts={busy === 'remove-missing-accounts'}
        onRefreshStore={handleRefreshStore}
        onForceLoad={forceLoad}
        onCheck={handleCheck}
        onOpenSettings={handleOpenSettings}
        onOpenDiagnostics={handleOpenDiagnostics}
        onEnablePack={handleEnablePack}
        onUpdatePack={handleUpdatePack}
        onPackSettings={handlePackSettings}
        onPackAbout={handlePackAbout}
        onInstallStore={handleInstallStore}
        onOpenStoreDetails={handleOpenStoreDetails}
        onShowStoreNotes={handleShowStoreNotes}
        onOpenNotes={setNotes}
        onTaskNotify={handleTaskNotify}
        onPrepareThirdParty={handlePrepareServerThirdParty}
        onPrepareClientThirdParty={handlePrepareClientThirdParty}
        onOpenScheduledPage={handleOpenScheduledPage}
        onScrollToTop={scrollListToTop}
      />
    </div>

    <PluginsPageDialogs
      payload={payload}
      packs={packs}
      operations={operations}
      updatesById={updatesById}
      storeById={storeById}
      locked={locked}
      checking={busy === 'check' || catalog?.checking === true}
      maxPackBytes={maxPackBytes}
      maxScriptPackBytes={maxScriptPackBytes}
      onPickLocalFolder={desktopPickFolder}
      fileInstall={fileInstall}
      installTab={installTab}
      installTabRequest={installTabRequest}
      installTarget={remoteMode ? installTarget : 'server'}
      onInstallTargetChange={remoteMode ? setInstallTarget : undefined}
      remoteServerName={remoteServerName}
      installRequest={installRequest}
      onStartedThirdParty={trackInstall}
      onTaskPluginInstalled={onTaskPluginInstalled}
      onCollectorInstalled={() => onCollectorInstalled(remoteMode ? installTarget : 'server')}
      batch={batch}
      missing={missing}
      missingOpen={missingOpen}
      onCloseMissing={() => setMissingOpen(false)}
      settingsOpen={settingsOpen}
      settingsInitialPane={settingsInitialPane}
      onCloseSettings={() => setSettingsOpen(false)}
      onCheck={check}
      onOpenRemoteInstall={handleOpenRemoteInstall}
      onOpenBunSettings={handleOpenBunSettings}
      diagnosticsOpen={diagnosticsOpen}
      onCloseDiagnostics={() => setDiagnosticsOpen(false)}
      startupId={startupId}
      onCloseStartup={() => setStartupId(null)}
      detailsItem={detailsItem}
      detailsInstallable={detailsInstallable}
      onCloseDetails={() => setDetailsStore(null)}
      onInstallStore={handleInstallStore}
      settingsPack={settingsPack}
      settingsOperation={settingsOperation}
      detailsPane={detailsPane}
      onClosePackSettings={() => setSettingsPackId(null)}
      onMutation={mutation}
      onUpdatePack={handleUpdatePack}
      notes={notes}
      onSetNotes={setNotes}
      confirmRemove={confirmRemove}
      onSetConfirmRemove={setConfirmRemove}
      scriptDialogs={scriptCtrl.dialogs}
      thirdPartyDialogs={thirdParty.dialogs}
      resolveIcon={resolveIcon}
      onForceLoad={forceLoad}
      onSynchronize={synchronize}
      onSetPayload={setInstalledPayload}
      onUpdateRevision={rev => { lastRevision.current = rev }}
    />
  </>
}

const PAGE_SELECTOR = '.page[data-page="plugins"]'
let mounted = false
let currentLoad: (() => Promise<void>) | null = null
let currentOpenRail: ((rail: PluginRailKey | string) => void) | null = null
let pendingOpenRail: PluginRailKey | string | null = null
let currentOpenInstall: ((tab?: UnifiedInstallTab) => void) | null = null

function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='PluginsPage'>
      <PluginsPage />
    </IslandErrorBoundary>,
  )
}

mountOnPage('plugins', PAGE_SELECTOR, mount)

declare global {
  interface Window {
    wbPluginsPage?: {
      load(): Promise<void>
      openRail?(rail: PluginRailKey | string): void
      openInstall?(tab?: UnifiedInstallTab): void
    }
    wbScheduledPage?: { load(): Promise<void>; openCreateForPlugin?(pluginId: string): void }
  }
}

window.wbPluginsPage = {
  async load() { await currentLoad?.() },
  openRail(rail: PluginRailKey | string) {
    if (currentOpenRail) currentOpenRail(rail)
    else pendingOpenRail = rail
  },
  openInstall(tab?: UnifiedInstallTab) { currentOpenInstall?.(tab) },
}
