import * as React from 'react'
import {
  Alert, Badge, Button, Card, Dialog, DialogBody, DialogContent, DialogFooter,
  DialogHeader, DialogTitle, Empty, EmptyDescription, EmptyTitle, Switch,
} from '@ui'
import {
  PLUGIN_GRID_CLASS,
  PluginDownloadCount,
  PluginSourceFilterSelect,
  resolveInstalledSourceMeta,
  resolveStoreSourceMeta,
  resolveThirdPartyStoreTarget,
  resolveThirdPartyUpdateTarget,
  type PluginSourceBucket,
  type ThirdPartyPrepareInput,
} from '../../../ui-shared/plugins-store'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import type { PackInstallSource } from './plugins-types'
import { api, errorMessage, toast } from './plugins-shared'
import { t } from '../i18n'

export type CollectorAllowedRoot = {
  base: string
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
  sourceKind?: 'official' | 'community_wasm' | 'custom_source'
  sourceId?: string | null
  sourceName?: string | null
  installed?: boolean
  updatable?: boolean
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
  updates: Array<{ id: string; current: string; latest: string; sourceKind?: string; sourceId?: string | null; sourceName?: string | null }>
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
  load: () => Promise<void>
  refresh: () => Promise<void>
  clearError: () => void
  countMatching: (keyword: string, status?: PluginStatusFilter, onlyErrored?: boolean) => number
}

type UnitsBridge = { formatTokens?: (value: unknown) => string }

function formatTokens(tokens: number): string {
  if (!tokens || tokens <= 0) return ''
  const api = (window as unknown as { wbUnits?: UnitsBridge }).wbUnits
  const text = api?.formatTokens ? api.formatTokens(Math.round(tokens)) : Math.round(tokens).toLocaleString()
  return `${text} Tokens`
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

  const countMatching = React.useCallback((keyword: string, status: PluginStatusFilter = 'all', onlyErrored = false): number => {
    if (!payload) return 0
    const q = keyword.trim().toLowerCase()
    const match = (name: string, desc: string, id: string) =>
      !q || `${name} ${desc} ${id}`.toLowerCase().includes(q)
    const updateIds = new Set((payload.updates ?? []).map(item => item.id))
    const installed = (payload.packs ?? []).filter(pack => {
      if (!match(pack.name, pack.description, pack.packId)) return false
      if (onlyErrored) return pack.enabled && Boolean(pack.lastError)
      if (status === 'missing') return false
      if (status === 'updatable') return updateIds.has(pack.packId)
      return true
    }).length
    const store = onlyErrored || status === 'installed' || status === 'updatable'
      ? 0
      : (payload.store ?? []).filter(item => !item.installed && match(item.name, item.description || '', item.id)).length
    return installed + store
  }, [payload])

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
    load,
    refresh,
    clearError,
    countMatching,
  }
}

function CollectorAvatar({
  name,
  iconUrl,
  resolveIcon,
}: {
  name: string
  iconUrl: string
  resolveIcon: (path: string) => string
}) {
  const [broken, setBroken] = React.useState(false)
  const src = iconUrl ? (iconUrl.startsWith('http') || iconUrl.startsWith('data:') ? iconUrl : resolveIcon(iconUrl)) : ''
  const showImg = Boolean(src) && !broken
  return (
    <span className='flex size-9 shrink-0 items-center justify-center overflow-hidden rounded-lg border border-hairline bg-surface-2 text-xs font-semibold text-foreground'>
      {showImg ? (
        <img src={src} alt='' className='size-6 object-contain' onError={() => setBroken(true)} />
      ) : (
        name.slice(0, 2).toUpperCase()
      )}
    </span>
  )
}

export function LocalCollectorsSection({
  payload,
  apiBase = '/api/local-collectors',
  scope = 'server',
  query,
  status = 'all',
  onlyErrored = false,
  hideEmpty = false,
  sectionHeader,
  locked,
  resolveIcon,
  onRefresh,
  onFileInstall,
  onPrepareThirdParty,
  onOpenLocalDirect,
}: {
  payload: LocalCollectorsPayload | null
  apiBase?: string
  scope?: 'server' | 'client'
  query: string
  status?: PluginStatusFilter
  onlyErrored?: boolean
  hideEmpty?: boolean
  sectionHeader?: React.ReactNode
  locked: boolean
  resolveIcon: (path: string) => string
  onRefresh: () => Promise<void>
  onFileInstall: () => void
  onPrepareThirdParty?: (input: ThirdPartyPrepareInput) => void
  onOpenLocalDirect: () => void
}) {
  const [busyId, setBusyId] = React.useState('')
  const [removing, setRemoving] = React.useState<InstalledCollectorCard | null>(null)
  const [sourceFilter, setSourceFilter] = React.useState<PluginSourceBucket>('all')
  const [, setUnitsTick] = React.useState(0)
  React.useEffect(() => {
    const onChange = () => setUnitsTick(tick => tick + 1)
    window.addEventListener('wb-units-changed', onChange)
    return () => window.removeEventListener('wb-units-changed', onChange)
  }, [])
  const keyword = query.trim().toLowerCase()
  const match = (name: string, desc: string, id: string) =>
    !keyword || `${name} ${desc} ${id}`.toLowerCase().includes(keyword)

  const getInstalledSource = (pack: InstalledCollectorCard) => resolveInstalledSourceMeta(pack.sourceInfo, pack.signed, t, {
    officialLabel: t('官方'),
    localLabel: t('本地导入'),
  })
  const allPacks = payload?.packs ?? []
  const allStore = payload?.store ?? []
  const hasCommunity = allPacks.some(p => getInstalledSource(p).bucket === 'community')
    || allStore.some(item => !item.installed && item.sourceKind === 'community_wasm')
  const hasCustom = allPacks.some(p => getInstalledSource(p).bucket === 'custom')
    || allStore.some(item => !item.installed && item.sourceKind === 'custom_source')
  const hasLocal = allPacks.some(p => getInstalledSource(p).bucket === 'local')
  const activeSourceFilter: PluginSourceBucket = !onlyErrored && (hasCommunity || hasCustom) ? sourceFilter : 'all'

  const updatesById = new Map((payload?.updates ?? []).map(u => [u.id, u]))
  const storeDownloadsById = new Map(allStore.map(item => [item.id, item.downloads ?? 0]))
  const installed = allPacks.filter(pack => {
    if (!match(pack.name, pack.description, pack.packId)) return false
    if (activeSourceFilter !== 'all' && getInstalledSource(pack).bucket !== activeSourceFilter) return false
    if (onlyErrored) return pack.enabled && Boolean(pack.lastError)
    if (status === 'missing') return false
    if (status === 'updatable') return updatesById.has(pack.packId)
    return true
  })
  const storeAvailable = onlyErrored || status === 'installed' || status === 'updatable'
    ? []
    : allStore.filter(item => {
      if (item.installed || !match(item.name, item.description || '', item.id)) return false
      const sm = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
      return activeSourceFilter === 'all' || sm.bucket === activeSourceFilter
    })

  async function toggleEnabled(pack: InstalledCollectorCard, enabled: boolean) {
    if (busyId || locked) return
    setBusyId(pack.packId)
    try {
      await api('POST', `${apiBase}/enable`, { id: pack.packId, enabled })
      await onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  async function installStore(packId: string) {
    if (busyId || locked) return
    setBusyId(packId)
    try {
      await api('POST', `${apiBase}/install-store`, { id: packId })
      toast(t('本机采集插件安装成功'), 'ok')
      await onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  function handleUpdateCollector(pack: InstalledCollectorCard, update: LocalCollectorsPayload['updates'][number]) {
    const target = resolveThirdPartyUpdateTarget(pack.packId, 'local_collector', pack.sourceInfo, update)
    if (target && onPrepareThirdParty) {
      onPrepareThirdParty(target)
      return
    }
    void installStore(pack.packId)
  }

  function handleInstallStoreItem(item: StoreCollectorEntry) {
    const target = resolveThirdPartyStoreTarget(item, 'local_collector')
    if (target && onPrepareThirdParty) {
      onPrepareThirdParty(target)
      return
    }
    void installStore(item.id)
  }

  async function confirmUninstall() {
    if (!removing || busyId) return
    const target = removing
    setRemoving(null)
    setBusyId(target.packId)
    try {
      await api('POST', `${apiBase}/uninstall`, { id: target.packId })
      toast(t('已卸载「{name}」', { name: target.name }), 'ok')
      await onRefresh()
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  if (!payload) {
    if (hideEmpty) return null
    return (
      <Card className='shrink-0'>
        <Empty>
          <EmptyTitle>{t('正在读取本机采集插件…')}</EmptyTitle>
        </Empty>
      </Card>
    )
  }

  const sourceFilterBar = !onlyErrored && (hasCommunity || hasCustom) ? (
    <div className='flex items-center justify-end'>
      <PluginSourceFilterSelect
        value={activeSourceFilter}
        onChange={setSourceFilter}
        hasCommunity={hasCommunity}
        hasCustom={hasCustom}
        hasLocal={hasLocal}
        t={t}
      />
    </div>
  ) : null

  const unsupportedBanner = scope === 'client' && payload.serverSupported === false ? (
    <Alert variant='warning'>
      {t('当前远程服务器版本过低，请将服务端升级后再上报本机采集用量；你仍可先管理当前电脑上的采集插件。')}
    </Alert>
  ) : null

  if (installed.length === 0 && storeAvailable.length === 0) {
    if (hideEmpty) return null
    const hasFilter = Boolean(keyword || status !== 'all' || activeSourceFilter !== 'all')
    return (
      <>
        {unsupportedBanner}
        {sourceFilterBar}
        <Card className='shrink-0'>
          <Empty>
            <EmptyTitle>{hasFilter ? t('没有匹配的本机采集插件') : t('尚未安装本机采集插件')}</EmptyTitle>
            <EmptyDescription>
              {hasFilter
                ? t('切换筛选条件或调整搜索词后再查看。')
                : scope === 'client'
                  ? t('安装到当前电脑后，即可离线只读采集本机客户端用量并同步到远程服务器。')
                  : t('本机采集插件运行在离线只读沙箱中，不联网、不改写文件。可通过右上角更多操作安装本地采集插件包。')}
            </EmptyDescription>
            {!hasFilter ? (
              <Button variant='outline' size='sm' className='mt-2' onClick={onFileInstall}>
                {t('安装插件')}
              </Button>
            ) : null}
          </Empty>
        </Card>
      </>
    )
  }

  return (
    <>
      <section className='@container/plugin-gallery flex min-w-0 shrink-0 flex-col gap-3' aria-label={t('本机采集插件')}>
        {sectionHeader}
        {unsupportedBanner}
        {sourceFilterBar}
        {installed.length > 0 ? (
          <div className={PLUGIN_GRID_CLASS}>
            {installed.map(pack => {
              const rootCount = pack.detectedRoots.filter(r => r.exists).length
              const tokenText = formatTokens(pack.totalTokens)
              const update = updatesById.get(pack.packId)
              const disabled = locked || busyId === pack.packId
              const sourceMeta = getInstalledSource(pack)
              const downloads = storeDownloadsById.get(pack.packId)
              return (
                <Card key={pack.packId} className='flex flex-col gap-3 p-4'>
                  <div className='flex items-start gap-3'>
                    <CollectorAvatar name={pack.name} iconUrl={pack.iconUrl} resolveIcon={resolveIcon} />
                    <div className='min-w-0 flex-1'>
                      <div className='flex flex-wrap items-center gap-1.5'>
                        <span className='truncate text-sm font-semibold text-foreground'>{pack.name}</span>
                        <Badge variant='outline' shape='tag' className='tabular-nums'>v{pack.version}</Badge>
                        <Badge variant={sourceMeta.variant} shape='tag'>{sourceMeta.label}</Badge>
                        <Badge variant='secondary' shape='tag'>{t('离线只读')}</Badge>
                        {downloads && downloads > 0 ? <PluginDownloadCount downloads={downloads} t={t} className='text-[11px] text-muted-foreground' /> : null}
                      </div>
                      {pack.description ? (
                        <p className='m-0 mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground'>{pack.description}</p>
                      ) : null}
                    </div>
                    <Switch
                      checked={pack.enabled}
                      disabled={disabled}
                      aria-label={t('启用 {name}', { name: pack.name })}
                      onCheckedChange={checked => void toggleEnabled(pack, Boolean(checked))}
                    />
                  </div>

                  <div className='flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[11.5px] text-subtle'>
                    <span>{rootCount > 0 ? t('已识别 {n} 个目录', { n: rootCount }) : t('未检测到默认目录')}</span>
                    {pack.requests > 0 ? <span className='tabular-nums'>· {t('{n} 条', { n: pack.requests.toLocaleString() })}</span> : null}
                    {tokenText ? <span className='tabular-nums'>· {tokenText}</span> : null}
                  </div>

                  {pack.lastError ? (
                    <p className='m-0 text-xs text-destructive'>{pack.lastError}</p>
                  ) : null}

                  <div className='mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5'>
                    <Button type='button' variant='outline' size='xs' disabled={disabled} onClick={onOpenLocalDirect}>
                      {t('目录与同步')}
                    </Button>
                    <div className='flex items-center gap-1.5'>
                      {update ? (
                        <Button type='button' size='xs' disabled={disabled} onClick={() => handleUpdateCollector(pack, update)}>
                          {t('更新至 v{ver}', { ver: update.latest })}
                        </Button>
                      ) : null}
                      <Button type='button' variant='ghost' size='xs' disabled={disabled} onClick={() => setRemoving(pack)}>
                        {t('卸载')}
                      </Button>
                    </div>
                  </div>
                </Card>
              )
            })}
          </div>
        ) : null}

        {storeAvailable.length > 0 ? (
          <div className={PLUGIN_GRID_CLASS}>
            {storeAvailable.map(item => {
              const disabled = locked || busyId === item.id
              const sourceMeta = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
              return (
                <Card key={item.id} className='flex flex-col gap-3 p-4'>
                  <div className='flex items-start gap-3'>
                    <CollectorAvatar name={item.name} iconUrl={item.icon || ''} resolveIcon={resolveIcon} />
                    <div className='min-w-0 flex-1'>
                      <div className='flex flex-wrap items-center gap-1.5'>
                        <span className='truncate text-sm font-semibold text-foreground'>{item.name}</span>
                        {item.version ? <Badge variant='outline' shape='tag'>v{item.version}</Badge> : null}
                        <Badge variant={sourceMeta.variant} shape='tag'>{sourceMeta.label}</Badge>
                        {item.stars && item.stars > 0 ? (
                          <Badge variant='outline' shape='tag' className='font-normal tabular-nums'>★ {item.stars}</Badge>
                        ) : null}
                        {item.downloads && item.downloads > 0 ? (
                          <PluginDownloadCount downloads={item.downloads} t={t} className='text-[11px] text-muted-foreground' />
                        ) : null}
                      </div>
                      {item.description ? (
                        <p className='m-0 mt-1 line-clamp-2 text-xs leading-relaxed text-muted-foreground'>{item.description}</p>
                      ) : null}
                    </div>
                  </div>
                  <div className='mt-auto flex justify-end border-t border-hairline pt-2.5'>
                    <Button type='button' size='xs' disabled={disabled} onClick={() => handleInstallStoreItem(item)}>
                      {busyId === item.id ? t('安装中…') : t('安装')}
                    </Button>
                  </div>
                </Card>
              )
            })}
          </div>
        ) : null}
      </section>

      <Dialog open={removing !== null} onOpenChange={open => { if (!open) setRemoving(null) }}>
        <DialogContent className='text-foreground'>
          <DialogHeader><DialogTitle>{t('卸载本机采集插件')}</DialogTitle></DialogHeader>
          <DialogBody>
            <p className='m-0 text-[13px] leading-relaxed'>
              {t('确定卸载「{name}」吗？卸载后不会删除已经汇总到报表和请求日志的历史记录，重新安装后可继续增量采集。', {
                name: removing?.name || '',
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
