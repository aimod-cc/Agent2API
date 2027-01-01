import * as React from 'react'
import { ScriptRepository } from './plugins-script-catalog'
import { downloadZipBase64, type ExportedPluginZip } from './plugins'
import {
  Alert,
  AlertDialog,
  AlertDialogBody,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
  Card,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Empty,
  EmptyDescription,
  EmptyTitle,
  Input,
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  Label,
  SegmentedControl,
  Sheet,
  SheetBody,
  SheetContent,
  SheetDescription,
  SheetFooter,
  SheetHeader,
  SheetTitle,
  Spinner,
  Switch,
  Textarea,
  useMediaQuery,
} from '@ui'
import { readFileAsDataUrl } from './file-read'
import { PluginFundingStrip, resolvePluginFunding } from './plugins-details'
import {
  PLUGIN_GRID_CLASS,
  PluginInstallButton,
  PluginSectionHeading,
  PluginSettingsButton,
  PluginSourceFilterSelect,
  parsePluginPublishedAtMs,
  PluginStoreItem,
  resolveInstalledSourceMeta,
  resolveStoreSourceMeta,
  resolveThirdPartyStoreTarget,
  resolveThirdPartyUpdateTarget,
  type PluginSourceBucket,
  type PluginViewMode,
  type ThirdPartyPrepareInput,
} from './plugins-store'
import { PluginStreamFooter, usePluginStream } from './plugins-stream-footer'
import { taskSelectionKey } from './plugins-batch-items'
import type { PluginStatusFilter } from './plugins-filters'
import {
  templateLoginCheckin,
  type TaskApiRequest,
  type TaskPlugin,
  type TaskPluginsPayload,
  type TaskPluginStoreItem,
  type TaskTranslate,
} from './task-plugins-types'
import { TaskPluginEditorDialog } from './task-plugin-editor'

export type TaskPluginSortKey = 'updated' | 'default' | 'installed-first' | 'downloads' | 'stars' | 'name'

export type TaskPluginNotesPayload = {
  name: string
  version: string
  notes?: string | null
  page?: string | null
  prerelease?: boolean
}

function formatImportFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1048576) return `${(bytes / 1024).toFixed(bytes >= 102400 ? 0 : 1)} KiB`
  return `${(bytes / 1048576).toFixed(1)} MiB`
}

export function TaskPluginsSection({
  payload,
  status,
  query,
  sourceFilter: controlledSourceFilter,
  viewMode = 'cards',
  sortBy = 'downloads',
  request,
  refresh,
  onOpenScheduledPage,
  onOpenAppUpdate,
  onOpenNotes,
  onOpenExternal,
  jobCounts,
  embedded = false,
  hideContent = false,
  hideEmpty = false,
  sectionHeader,
  drawer,
  scrollRef,
  importRequest = 0,
  createRequest = 0,
  selecting = false,
  selected,
  selectionDisabled = false,
  onToggleSelect,
  onInstallPlugin,
  onPrepareThirdParty,
  t,
  notify,
}: {
  payload: TaskPluginsPayload | null
  status?: PluginStatusFilter
  query?: string
  sourceFilter?: PluginSourceBucket
  viewMode?: PluginViewMode
  sortBy?: TaskPluginSortKey
  request: TaskApiRequest
  refresh: () => Promise<void>
  onOpenScheduledPage?: (pluginId?: string) => void
  onOpenAppUpdate?: () => void
  onOpenNotes?: (payload: TaskPluginNotesPayload) => void
  onOpenExternal?: (url: string) => void
  jobCounts?: ReadonlyMap<string, number>
  embedded?: boolean
  hideContent?: boolean
  hideEmpty?: boolean
  sectionHeader?: React.ReactNode
  drawer?: {
    open: boolean
    onOpenChange: (open: boolean) => void
  }
  scrollRef?: React.RefObject<HTMLElement | null>
  importRequest?: number
  createRequest?: number
  selecting?: boolean
  selected?: Set<string>
  selectionDisabled?: boolean
  onToggleSelect?: (key: string, checked: boolean) => void
  onInstallPlugin?: () => void
  onPrepareThirdParty?: (input: ThirdPartyPrepareInput) => void
  t: TaskTranslate
  notify?: (message: string, kind?: 'ok' | 'err') => void
}) {
  const mobile = useMediaQuery('(max-width: 767px)')
  const [localStatus, setLocalStatus] = React.useState<PluginStatusFilter>('all')
  const [localQuery, setLocalQuery] = React.useState('')
  const [localSourceFilter, setLocalSourceFilter] = React.useState<PluginSourceBucket>('all')
  const effectiveStatus = status ?? localStatus
  const effectiveQuery = query ?? localQuery

  const [busyId, setBusyId] = React.useState('')
  const [inspectId, setInspectId] = React.useState<string | null>(null)
  const [storeInspect, setStoreInspect] = React.useState<TaskPluginStoreItem | null>(null)
  const [removeTarget, setRemoveTarget] = React.useState<TaskPlugin | null>(null)
  const [editor, setEditor] = React.useState<{ plugin: TaskPlugin | null; isNew: boolean } | null>(null)
  const [importOpen, setImportOpen] = React.useState(false)
  const [importText, setImportText] = React.useState('')
  const [importFile, setImportFile] = React.useState<{ name: string; size: number } | null>(null)
  const [importDragging, setImportDragging] = React.useState(false)
  const [importBusy, setImportBusy] = React.useState(false)
  const [importError, setImportError] = React.useState('')
  const [exportData, setExportData] = React.useState<{ id: string; filename: string; content: string } | null>(null)
  const [exportingZip, setExportingZip] = React.useState(false)
  const [copied, setCopied] = React.useState(false)
  const sectionRef = React.useRef<HTMLElement>(null)
  const drawerBodyRef = React.useRef<HTMLDivElement>(null)
  const importFileInputRef = React.useRef<HTMLInputElement>(null)
  const lastImportRequest = React.useRef(importRequest)
  const lastCreateRequest = React.useRef(createRequest)

  const openEditor = React.useCallback((next: { plugin: TaskPlugin | null; isNew: boolean }) => {
    drawer?.onOpenChange(false)
    setEditor(next)
  }, [drawer])

  const openImport = React.useCallback(() => {
    drawer?.onOpenChange(false)
    if (onInstallPlugin) {
      onInstallPlugin()
      return
    }
    setImportError('')
    setImportDragging(false)
    setImportOpen(true)
  }, [drawer, onInstallPlugin])

  React.useEffect(() => {
    if (importRequest > lastImportRequest.current) {
      lastImportRequest.current = importRequest
      openImport()
    }
  }, [importRequest, openImport])

  React.useEffect(() => {
    if (createRequest > lastCreateRequest.current) {
      lastCreateRequest.current = createRequest
      openEditor({ plugin: templateLoginCheckin(), isNew: true })
    }
  }, [createRequest, openEditor])

  const installed = payload?.plugins ?? []
  const storeItems = payload?.store ?? []
  const storeById = new Map(storeItems.map(item => [item.id, item]))
  const storeDownloadsById = new Map(storeItems.map(item => [item.id, item.downloads ?? 0]))
  const storeUninstalledCount = storeItems.filter(item => !item.installed).length
  const updates = payload?.updates ?? []
  const q = effectiveQuery.trim().toLowerCase()

  const matchText = (name: string, desc: string, id: string) =>
    !q || `${name} ${desc} ${id}`.toLowerCase().includes(q)

  const displayDescription = (description?: string | null): string => {
    const trimmed = description?.trim()
    return trimmed ? t(trimmed) : t('定时任务脚本插件')
  }

  const getInstalledSource = (p: TaskPlugin) => resolveInstalledSourceMeta(p.sourceInfo, p.signed, t, {
    officialLabel: t('官方'),
    localLabel: p.source === 'local' && !p.sourceInfo ? t('本地自建') : t('本地导入'),
    forceLocalBucket: p.source === 'local',
  })
  const hasCommunity = installed.some(p => getInstalledSource(p).bucket === 'community')
    || storeItems.some(item => !item.installed && item.sourceKind === 'community_wasm')
  const hasCustom = installed.some(p => getInstalledSource(p).bucket === 'custom')
    || storeItems.some(item => !item.installed && item.sourceKind === 'custom_source')
  const hasLocal = installed.some(p => getInstalledSource(p).bucket === 'local')
  const activeSourceFilter: PluginSourceBucket = controlledSourceFilter !== undefined
    ? controlledSourceFilter
    : (hasCommunity || hasCustom ? localSourceFilter : 'all')

  const visibleInstalled = installed.filter(p => {
    if (!matchText(p.name, p.description, p.id)) return false
    if (activeSourceFilter !== 'all' && getInstalledSource(p).bucket !== activeSourceFilter) return false
    if (effectiveStatus === 'missing') return false
    if (effectiveStatus === 'updatable') return updates.some(u => u.id === p.id)
    return true
  })

  const visibleStore = storeItems.filter(item => {
    if (item.installed) return false
    if (!matchText(item.name, item.description, item.id)) return false
    const sm = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
    if (activeSourceFilter !== 'all' && sm.bucket !== activeSourceFilter) return false
    if (effectiveStatus === 'installed' || effectiveStatus === 'updatable') return false
    return true
  })

  const inspecting = inspectId ? installed.find(p => p.id === inspectId) ?? null : null
  const inspectingUpdate = inspecting ? updates.find(u => u.id === inspecting.id) : undefined
  const inspectingStore = inspecting ? storeById.get(inspecting.id) : undefined
  const totalCount = visibleInstalled.length + visibleStore.length
  const taskRows = [
    ...visibleInstalled.map(plugin => {
      const publishedAt = storeById.get(plugin.id)?.publishedAt ?? null
      return {
        kind: 'installed' as const,
        plugin,
        downloads: storeDownloadsById.get(plugin.id) ?? 0,
        stars: storeById.get(plugin.id)?.stars ?? 0,
        publishedAt,
        publishedAtMs: parsePluginPublishedAtMs(publishedAt),
        official: getInstalledSource(plugin).bucket === 'official',
        name: plugin.name,
      }
    }),
    ...visibleStore.map(item => ({
      kind: 'store' as const,
      item,
      downloads: item.downloads ?? 0,
      stars: item.stars ?? 0,
      publishedAt: item.publishedAt ?? null,
      publishedAtMs: parsePluginPublishedAtMs(item.publishedAt),
      official: !item.sourceKind || item.sourceKind === 'official',
      name: item.name,
    })),
  ].sort((a, b) => {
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
  const stream = usePluginStream(totalCount, JSON.stringify([effectiveStatus, activeSourceFilter, q, sortBy]))
  const visibleRows = stream.slice(taskRows)

  const patchPlugin = async (id: string, patch: { enabled?: boolean; notifyAllowed?: boolean; captchaAllowed?: boolean }) => {
    setBusyId(id)
    try {
      await request('PATCH', `/api/task-plugins/${encodeURIComponent(id)}`, patch)
      await refresh()
      if (patch.notifyAllowed !== undefined) {
        notify?.(patch.notifyAllowed ? t('已开启系统通知权限') : t('已关闭系统通知权限'), 'ok')
      }
      if (patch.captchaAllowed !== undefined) {
        notify?.(patch.captchaAllowed ? t('已开启人机验证权限') : t('已关闭人机验证权限'), 'ok')
      }
    } catch (cause) {
      notify?.(cause instanceof Error ? cause.message : String(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  const installFromStore = async (item: TaskPluginStoreItem | string) => {
    if (typeof item !== 'string') {
      const thirdPartyTarget = resolveThirdPartyStoreTarget(item, 'scheduled_task')
      if (thirdPartyTarget && onPrepareThirdParty) {
        onPrepareThirdParty(thirdPartyTarget)
        return
      }
    }
    const id = typeof item === 'string' ? item : item.id
    setBusyId(id)
    try {
      await request('POST', '/api/task-plugins/install-store', { id })
      await refresh()
      notify?.(t('定时任务插件已安装'), 'ok')
    } catch (cause) {
      notify?.(cause instanceof Error ? cause.message : String(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  const handleUpdatePlugin = (plugin: TaskPlugin, update: { id: string; sourceKind?: string; sourceId?: string | null }) => {
    const thirdPartyTarget = resolveThirdPartyUpdateTarget(plugin.id, 'scheduled_task', plugin.sourceInfo, update)
    if (thirdPartyTarget && onPrepareThirdParty) {
      onPrepareThirdParty(thirdPartyTarget)
      return
    }
    void installFromStore(plugin.id)
  }

  const uninstall = async (plugin: TaskPlugin) => {
    setBusyId(plugin.id)
    try {
      await request('DELETE', `/api/task-plugins/${encodeURIComponent(plugin.id)}`)
      await refresh()
      notify?.(t('已卸载插件，相关任务配置已保留'), 'ok')
    } catch (cause) {
      notify?.(cause instanceof Error ? cause.message : String(cause), 'err')
    } finally {
      setBusyId('')
      setRemoveTarget(null)
      setInspectId(null)
    }
  }

  const openExport = async (plugin: TaskPlugin) => {
    setBusyId(plugin.id)
    try {
      const data = await request<{ filename: string; content: string }>(
        'GET',
        `/api/task-plugins/${encodeURIComponent(plugin.id)}/export`
      )
      setCopied(false)
      setExportData({ id: plugin.id, ...data })
    } catch (cause) {
      notify?.(cause instanceof Error ? cause.message : String(cause), 'err')
    } finally {
      setBusyId('')
    }
  }

  const handleImportSubmit = async () => {
    if (!importText.trim()) return
    setImportBusy(true)
    setImportError('')
    try {
      await request('POST', '/api/task-plugins/import', { rawScript: importText })
      setImportOpen(false)
      setImportText('')
      setImportFile(null)
      await refresh()
      notify?.(t('定时任务插件已导入'), 'ok')
    } catch (cause) {
      setImportError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setImportBusy(false)
    }
  }

  const handleFileUpload = async (file: File | null) => {
    if (!file) return
    setImportError('')
    if (!/\.(js|mjs|txt|zip)$/i.test(file.name)) {
      setImportError(t('仅支持 .js、.mjs、.txt 脚本文件或 .zip 插件包'))
      return
    }
    if (file.size === 0) {
      setImportError(t('文件为空'))
      return
    }
    setImportBusy(true)
    try {
      if (file.name.toLowerCase().endsWith('.zip')) {
        const dataUrl = await readFileAsDataUrl(file, t('读取文件失败'))
        const zipBase64 = dataUrl.slice(dataUrl.indexOf('base64,') + 7)
        await request('POST', '/api/task-plugins/import', { zipBase64 })
        setImportOpen(false)
        setImportFile(null)
        setImportText('')
        await refresh()
        notify?.(t('定时任务插件包已导入'), 'ok')
      } else {
        const text = await file.text()
        setImportFile({ name: file.name, size: file.size })
        setImportText(text)
      }
    } catch (cause) {
      setImportError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setImportBusy(false)
    }
  }

  const galleryContent = hideEmpty && totalCount === 0 ? null : (
    <section ref={sectionRef} className='@container/plugin-gallery min-w-0 shrink-0' aria-label={t('定时任务插件')}>
      {sectionHeader}
      {controlledSourceFilter === undefined && (hasCommunity || hasCustom) ? (
        <div className='mb-2 flex items-center justify-end'>
          <PluginSourceFilterSelect
            value={activeSourceFilter}
            onChange={setLocalSourceFilter}
            hasCommunity={hasCommunity}
            hasCustom={hasCustom}
            hasLocal={hasLocal}
            t={t}
          />
        </div>
      ) : null}
      {!embedded && !drawer ? (
        <PluginSectionHeading
          t={t}
          title={t('定时任务插件')}
          count={totalCount}
          hint={t('沙箱轻脚本插件，按声明自动渲染表单与操作按钮')}
          actions={
            <>
              <Button variant='outline' size='sm' onClick={openImport}>
                {onInstallPlugin ? t('安装插件') : t('导入脚本/包')}
              </Button>
              <Button size='sm' onClick={() => openEditor({ plugin: templateLoginCheckin(), isNew: true })}>
                {t('新建定时任务插件')}
              </Button>
            </>
          }
        />
      ) : null}

      {totalCount === 0 ? (
        <Card className={embedded || drawer ? '' : 'mt-2'}>
          <Empty>
            <EmptyTitle>{installed.length + storeItems.length === 0 ? t('暂无定时任务插件') : t('没有符合筛选条件的任务插件')}</EmptyTitle>
            <EmptyDescription>
              {installed.length + storeItems.length === 0
                ? t('可以在线新建自定义定时任务脚本，或导入单文件 / ZIP 插件包。')
                : t('切换筛选条件或调整搜索词后再查看。')}
            </EmptyDescription>
            {installed.length + storeItems.length === 0 ? (
              <div className='mt-3 flex flex-wrap items-center justify-center gap-2'>
                <Button size='sm' onClick={() => openEditor({ plugin: templateLoginCheckin(), isNew: true })}>
                  {t('新建定时任务插件')}
                </Button>
                <Button variant='outline' size='sm' onClick={openImport}>
                  {onInstallPlugin ? t('安装插件') : t('导入脚本/包')}
                </Button>
              </div>
            ) : null}
          </Empty>
        </Card>
      ) : (
        <>
          <div className={viewMode === 'list' ? 'plugins-list-stack' : (embedded || drawer ? PLUGIN_GRID_CLASS : `${PLUGIN_GRID_CLASS} mt-2`)}>
            {visibleRows.map(row => {
              if (row.kind === 'installed') {
                const plugin = row.plugin
                const update = updates.find(u => u.id === plugin.id)
                const storeInfo = storeById.get(plugin.id)
                const storeNeedsAppUpgrade = storeInfo?.upgradeAppRequired === true || storeInfo?.hostCompatible === false
                const latestIncompatible = storeInfo?.latestIncompatibleVersion && !update ? storeInfo.latestIncompatibleVersion : null
                const busy = busyId === plugin.id
                const usedJobs = jobCounts?.get(plugin.id) ?? 0
                const sourceMeta = getInstalledSource(plugin)
                const iconSrc = plugin.icon && plugin.icon.startsWith('data:image/')
                  ? plugin.icon
                  : (storeInfo?.icon || null)
                const sourceVariant = sourceMeta.variant === 'warning' ? 'outline' : sourceMeta.variant
                const notesSource = update?.notes
                  ? { name: plugin.name, version: update.latest, notes: update.notes, page: update.page, prerelease: update.prerelease }
                  : storeInfo?.notes
                    ? { name: plugin.name, version: storeInfo.version || plugin.version, notes: storeInfo.notes, page: storeInfo.page, prerelease: storeInfo.prerelease }
                    : null
                return (
                  <PluginStoreItem
                    key={plugin.id}
                    viewMode={viewMode}
                    t={t}
                    name={plugin.name}
                    description={displayDescription(plugin.description)}
                    version={plugin.version}
                    icon={iconSrc}
                    artwork='script'
                    sourceLabel={sourceMeta.label}
                    sourceVariant={sourceVariant}
                    highlightedSource={sourceMeta.bucket === 'official'}
                    status={plugin.enabled ? 'running' : 'disabled'}
                    metadata={sourceMeta.bucket !== 'official' ? (() => {
                      const repo = (plugin.sourceInfo?.kind === 'community_wasm' || plugin.sourceInfo?.kind === 'github_repo') ? plugin.sourceInfo.repository : storeInfo?.repository
                      return repo ? <ScriptRepository item={{ repository: repo, stars: storeInfo?.stars }} onOpenExternal={onOpenExternal} t={t} /> : undefined
                    })() : undefined}
                    footerMeta={usedJobs > 0 ? t('{count} 个任务', { count: usedJobs }) : undefined}
                    publishedAt={row.publishedAt}
                    emphasizeUpdated={sortBy === 'updated'}
                    downloads={row.downloads}
                    badges={storeNeedsAppUpgrade ? (
                      <Badge variant='warning' shape='tag' className='font-normal'>{t('需升级主程序')}</Badge>
                    ) : update ? (
                      <Badge variant='warning' shape='tag' className='font-normal'>{t('可更新')}</Badge>
                    ) : null}
                    feedback={storeNeedsAppUpgrade ? (
                      <div className='flex flex-wrap items-center gap-2 text-xs text-warning'>
                        <span>{storeInfo?.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
                        {onOpenAppUpdate ? <Button variant='link' size='xs' onClick={onOpenAppUpdate}>{t('升级主程序')}</Button> : null}
                      </div>
                    ) : latestIncompatible ? (
                      <div className='flex flex-wrap items-center gap-2 text-xs text-muted-foreground'>
                        <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: latestIncompatible })}</span>
                        {onOpenAppUpdate ? <Button variant='link' size='xs' onClick={onOpenAppUpdate}>{t('升级主程序')}</Button> : null}
                      </div>
                    ) : null}
                    selection={selecting && onToggleSelect ? {
                      checked: selected?.has(taskSelectionKey(plugin.id)) === true,
                      disabled: selectionDisabled || busy,
                      onChange: checked => onToggleSelect(taskSelectionKey(plugin.id), checked),
                    } : undefined}
                    actions={
                      <>
                        <PluginSettingsButton name={plugin.name} onClick={() => setInspectId(plugin.id)} t={t} />
                        <Switch
                          checked={plugin.enabled}
                          disabled={busy}
                          aria-label={`${t('启用')} ${plugin.name}`}
                          onCheckedChange={enabled => void patchPlugin(plugin.id, { enabled })}
                        />
                      </>
                    }
                    footerAction={
                      update ? (
                        <Button variant='link' size='xs' disabled={busy} onClick={() => handleUpdatePlugin(plugin, update)}>
                          {t('更新 v{version}', { version: update.latest })}
                        </Button>
                      ) : notesSource && onOpenNotes ? (
                        <Button variant='link' size='xs' onClick={() => onOpenNotes(notesSource)}>
                          {t('更新日志')}
                        </Button>
                      ) : null
                    }
                    onDetails={() => setInspectId(plugin.id)}
                  />
                )
              }
              const item = row.item
              const needsAppUpgrade = item.upgradeAppRequired === true || item.hostCompatible === false
              const busy = busyId === item.id
              const sourceMeta = resolveStoreSourceMeta(item.sourceKind, item.sourceName, t)
              const sourceVariant = sourceMeta.variant === 'warning' ? 'outline' : sourceMeta.variant
              return (
                <PluginStoreItem
                  key={`store:${item.id}`}
                  viewMode={viewMode}
                  t={t}
                  name={item.name}
                  description={displayDescription(item.description)}
                  version={item.version}
                  icon={item.icon}
                  artwork='script'
                  sourceLabel={sourceMeta.label}
                  sourceVariant={sourceVariant}
                  highlightedSource={sourceMeta.bucket === 'official'}
                  status='missing'
                  publishedAt={row.publishedAt}
                  emphasizeUpdated={sortBy === 'updated'}
                  downloads={item.downloads}
                  metadata={sourceMeta.bucket !== 'official' && item.repository ? <ScriptRepository item={{ repository: item.repository, stars: item.stars }} onOpenExternal={onOpenExternal} t={t} /> : undefined}
                  badges={
                    <>
                      {item.prerelease ? <Badge variant='warning' shape='tag' className='font-normal'>{t('beta 版')}</Badge> : null}
                      {needsAppUpgrade ? <Badge variant='warning' shape='tag' className='font-normal'>{t('需升级主程序')}</Badge> : null}
                      {!item.asset ? <Badge variant='outline' shape='tag'>{t('暂未发布')}</Badge> : null}
                    </>
                  }
                  selection={selecting && onToggleSelect ? {
                    checked: selected?.has(taskSelectionKey(item.id)) === true,
                    disabled: selectionDisabled || busy,
                    onChange: checked => onToggleSelect(taskSelectionKey(item.id), checked),
                  } : undefined}
                  actions={needsAppUpgrade && onOpenAppUpdate ? (
                    <Button variant='outline' size={viewMode === 'list' ? 'xs' : 'sm'} onClick={onOpenAppUpdate}>
                      {t('升级主程序')}
                    </Button>
                  ) : (
                    <PluginInstallButton
                      size={viewMode === 'list' ? 'xs' : 'sm'}
                      t={t}
                      disabled={busy || !item.asset || needsAppUpgrade}
                      onClick={() => void installFromStore(item)}
                    />
                  )}
                  feedback={needsAppUpgrade ? (
                    <p className='m-0 text-xs text-warning'>{item.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</p>
                  ) : item.latestIncompatibleVersion ? (
                    <div className='flex flex-wrap items-center gap-2 text-xs text-muted-foreground'>
                      <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: item.latestIncompatibleVersion })}</span>
                      {onOpenAppUpdate ? <Button variant='link' size='xs' onClick={onOpenAppUpdate}>{t('升级主程序')}</Button> : null}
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
                  onDetails={() => setStoreInspect(item)}
                />
              )
            })}
          </div>
          <PluginStreamFooter stream={stream} scrollRef={drawer ? drawerBodyRef : scrollRef} t={t} />
        </>
      )}
    </section>
  )

  return (
    <>
      {drawer ? (
        <Sheet open={drawer.open} onOpenChange={drawer.onOpenChange}>
          <SheetContent
            side={mobile ? 'bottom' : 'right'}
            showHandle={mobile}
            className={mobile ? 'text-foreground' : 'w-[min(760px,94vw)] text-foreground'}
          >
            <SheetHeader className='shrink-0'>
              <div className='flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2 pr-8'>
                <SheetTitle className='m-0'>{t('插件管理')}</SheetTitle>
                <div className='flex flex-wrap items-center gap-2'>
                  <Button variant='outline' size='sm' onClick={openImport}>
                    {onInstallPlugin ? t('安装插件') : t('导入脚本/包')}
                  </Button>
                  <Button size='sm' onClick={() => openEditor({ plugin: templateLoginCheckin(), isNew: true })}>
                    {t('新建定时任务插件')}
                  </Button>
                </div>
              </div>
              <SheetDescription className='sr-only'>{t('管理与安装定时任务插件')}</SheetDescription>
            </SheetHeader>
            <div className='flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-hairline px-5 py-3'>
              <SegmentedControl<PluginStatusFilter>
                aria-label={t('任务插件筛选')}
                value={effectiveStatus}
                onValueChange={setLocalStatus}
                options={[
                  { value: 'all', label: t('全部'), count: installed.length + storeUninstalledCount },
                  { value: 'installed', label: t('已安装'), count: installed.length },
                  { value: 'missing', label: t('未安装'), count: storeUninstalledCount },
                  { value: 'updatable', label: t('可更新'), count: updates.length },
                ]}
              />
              <InputGroup className='w-48 rounded-sm border-hairline bg-surface'>
                <InputGroupInput
                  type='search'
                  value={effectiveQuery}
                  placeholder={t('搜索任务插件')}
                  aria-label={t('搜索任务插件')}
                  onChange={e => setLocalQuery(e.currentTarget.value)}
                />
                <InputGroupAddon>
                  <svg viewBox='0 0 16 16' className='size-3.5' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' aria-hidden='true'>
                    <circle cx='6.8' cy='6.8' r='4.6' />
                    <path d='M10.3 10.3 14 14' />
                  </svg>
                </InputGroupAddon>
              </InputGroup>
            </div>
            <SheetBody ref={drawerBodyRef} className='min-h-0 flex-1 gap-4 [scrollbar-gutter:stable]'>
              {galleryContent}
            </SheetBody>
            <SheetFooter className='shrink-0'>
              <Button variant='outline' size='sm' onClick={() => drawer.onOpenChange(false)}>{t('完成')}</Button>
            </SheetFooter>
          </SheetContent>
        </Sheet>
      ) : !hideContent ? galleryContent : null}

      {/* 权限与详情弹窗 */}
      <Dialog open={Boolean(inspecting)} onOpenChange={open => { if (!open) setInspectId(null) }}>
        <DialogContent className='w-[min(560px,calc(100vw-32px))] text-foreground'>
          <DialogHeader>
            <DialogTitle className='flex flex-wrap items-center gap-2'>
              <span>{inspecting?.name}</span>
              {inspecting ? <Badge variant='outline' shape='tag' className='tabular-nums'>v{inspecting.version}</Badge> : null}
              {inspecting ? (
                <Badge variant={getInstalledSource(inspecting).variant} shape='tag'>
                  {getInstalledSource(inspecting).label}
                </Badge>
              ) : null}
            </DialogTitle>
          </DialogHeader>
          {inspecting ? (
            <DialogBody>
              {inspecting.description?.trim() ? <p className='m-0 text-xs leading-relaxed text-subtle'>{displayDescription(inspecting.description)}</p> : null}
              {inspectingStore && (inspectingStore.upgradeAppRequired === true || inspectingStore.hostCompatible === false) ? (
                <Alert variant='warning'>
                  <div className='flex flex-wrap items-center justify-between gap-2'>
                    <span>{inspectingStore.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
                    {onOpenAppUpdate ? <Button variant='outline' size='xs' onClick={() => { setInspectId(null); onOpenAppUpdate() }}>{t('升级主程序')}</Button> : null}
                  </div>
                </Alert>
              ) : null}
              {onOpenScheduledPage ? (
                <div className='flex flex-wrap items-center justify-between gap-2 rounded-md border border-hairline bg-surface-2 px-3.5 py-2.5'>
                  <div className='text-xs'>
                    <div className='font-medium text-foreground'>{t('关联定时任务')}</div>
                    <div className='text-[11.5px] text-muted-foreground'>
                      {t('当前已创建 {count} 个任务', { count: jobCounts?.get(inspecting.id) ?? 0 })}
                    </div>
                  </div>
                  <div className='flex items-center gap-2'>
                    {inspecting.source !== 'official' ? (
                      <Button variant='outline' size='xs' onClick={() => { setInspectId(null); openEditor({ plugin: inspecting, isNew: false }) }}>
                        {t('编辑脚本')}
                      </Button>
                    ) : null}
                    {inspecting.enabled ? (
                      <Button size='xs' onClick={() => {
                        setInspectId(null)
                        drawer?.onOpenChange(false)
                        onOpenScheduledPage(inspecting.id)
                      }}>
                        {t('建任务')}
                      </Button>
                    ) : null}
                  </div>
                </div>
              ) : null}
              <div className='flex flex-col gap-2 rounded-md border border-hairline bg-surface-2 p-3.5'>
                <div className='text-xs font-semibold'>{t('允许访问的网址白名单')}</div>
                <div className='flex flex-wrap gap-1.5'>
                  {inspecting.domains.length ? inspecting.domains.map(d => (
                    <Badge key={d} variant='outline' shape='tag'>{d}</Badge>
                  )) : <span className='text-xs text-muted-foreground'>{t('未声明域名（仅本地纯计算）')}</span>}
                </div>
              </div>
              {inspecting.declaresNotify ? (
                <div className='flex items-center justify-between gap-3 rounded-md border border-hairline bg-surface-2 p-3.5'>
                  <div className='min-w-0'>
                    <Label className='text-[13px] font-medium'>{t('允许调用系统通知')}</Label>
                    <p className='m-0 mt-0.5 text-[11.5px] text-muted-foreground'>
                      {t('该插件声明了通知权限，默认开启；关闭后不会发送任何系统通知。')}
                    </p>
                  </div>
                  <Switch
                    checked={inspecting.notifyAllowed}
                    disabled={busyId === inspecting.id}
                    onCheckedChange={allowed => void patchPlugin(inspecting.id, { notifyAllowed: allowed })}
                  />
                </div>
              ) : null}
              {inspecting.declaresCaptcha ? (
                <div className='flex items-center justify-between gap-3 rounded-md border border-hairline bg-surface-2 p-3.5'>
                  <div className='min-w-0'>
                    <Label className='text-[13px] font-medium'>{t('允许弹出人机验证')}</Label>
                    <p className='m-0 mt-0.5 text-[11.5px] text-muted-foreground'>
                      {t('该插件声明了人机验证权限，默认开启；关闭后不会弹出任何验证窗口。')}
                    </p>
                  </div>
                  <Switch
                    checked={inspecting.captchaAllowed !== false}
                    disabled={busyId === inspecting.id}
                    onCheckedChange={allowed => void patchPlugin(inspecting.id, { captchaAllowed: allowed })}
                  />
                </div>
              ) : null}
              <div className='rounded-md border border-hairline bg-surface-inset p-3 text-xs text-muted-foreground'>
                {t('界面声明：{fields} 个输入项 · {actions} 个按钮 · {status} 个状态指标', {
                  fields: inspecting.fields.length,
                  actions: inspecting.actions.length,
                  status: inspecting.statusFields.length,
                })}
              </div>
              <PluginFundingStrip
                funding={resolvePluginFunding(inspectingStore?.funding, null, inspectingStore?.fundingHidden)}
                onOpenExternal={onOpenExternal}
                t={t}
              />
            </DialogBody>
          ) : null}
          <DialogFooter>
            {inspecting ? (
              <>
                <Button variant='outline' className='mr-auto' onClick={() => void openExport(inspecting)}>
                  {t('导出分享文件')}
                </Button>
                {onOpenNotes && (inspectingUpdate?.notes || inspectingStore?.notes) ? (
                  <Button variant='ghost' onClick={() => {
                    const target = inspecting
                    const upd = inspectingUpdate
                    const st = inspectingStore
                    setInspectId(null)
                    onOpenNotes({
                      name: target.name,
                      version: upd?.latest || st?.version || target.version,
                      notes: upd?.notes || st?.notes,
                      page: upd?.page || st?.page,
                      prerelease: upd?.prerelease ?? st?.prerelease,
                    })
                  }}>
                    {t('查看更新日志')}
                  </Button>
                ) : null}
                {inspectingUpdate ? (
                  <Button disabled={busyId === inspecting.id} onClick={() => {
                    const target = inspecting
                    const upd = inspectingUpdate
                    setInspectId(null)
                    handleUpdatePlugin(target, upd)
                  }}>
                    {t('更新至 v{ver}', { ver: inspectingUpdate.latest })}
                  </Button>
                ) : null}
                {!onOpenScheduledPage && inspecting.source !== 'official' ? (
                  <Button variant='outline' onClick={() => { setInspectId(null); openEditor({ plugin: inspecting, isNew: false }) }}>
                    {t('编辑脚本')}
                  </Button>
                ) : null}
                <Button variant='destructive' onClick={() => setRemoveTarget(inspecting)}>
                  {t('卸载')}
                </Button>
              </>
            ) : null}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 未安装任务插件详情预览弹窗 */}
      <Dialog open={Boolean(storeInspect)} onOpenChange={open => { if (!open) setStoreInspect(null) }}>
        <DialogContent className='w-[min(520px,calc(100vw-32px))] text-foreground'>
          <DialogHeader>
            <DialogTitle className='flex flex-wrap items-center gap-2'>
              <span>{storeInspect?.name}</span>
              {storeInspect?.version ? <Badge variant='outline' shape='tag' className='tabular-nums'>v{storeInspect.version}</Badge> : null}
              {storeInspect ? (
                <Badge variant={resolveStoreSourceMeta(storeInspect.sourceKind, storeInspect.sourceName, t).variant} shape='tag'>
                  {resolveStoreSourceMeta(storeInspect.sourceKind, storeInspect.sourceName, t).label}
                </Badge>
              ) : null}
            </DialogTitle>
          </DialogHeader>
          {storeInspect ? (
            <DialogBody>
              <p className='m-0 text-xs leading-relaxed text-subtle'>{displayDescription(storeInspect.description)}</p>
              {storeInspect.upgradeAppRequired === true || storeInspect.hostCompatible === false ? (
                <Alert variant='warning'>
                  <div className='flex flex-wrap items-center justify-between gap-2'>
                    <span>{storeInspect.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
                    {onOpenAppUpdate ? <Button variant='outline' size='xs' onClick={() => { setStoreInspect(null); onOpenAppUpdate() }}>{t('升级主程序')}</Button> : null}
                  </div>
                </Alert>
              ) : null}
              {storeInspect.repository ? (
                <div className='text-xs text-muted-foreground'>
                  {t('开源仓库')}：
                  {storeInspect.homepage && onOpenExternal ? (
                    <button
                      type='button'
                      className='cursor-pointer border-0 bg-transparent p-0 font-mono text-xs text-primary underline-offset-2 hover:underline'
                      onClick={() => onOpenExternal(storeInspect.homepage!)}
                    >
                      {storeInspect.repository}
                    </button>
                  ) : <span className='font-mono text-foreground'>{storeInspect.repository}</span>}
                </div>
              ) : null}
              {storeInspect.domains && storeInspect.domains.length > 0 ? (
                <div className='flex flex-col gap-2 rounded-md border border-hairline bg-surface-2 p-3.5'>
                  <div className='text-xs font-semibold'>{t('允许访问的网址白名单')}</div>
                  <div className='flex flex-wrap gap-1.5'>
                    {storeInspect.domains.map(d => <Badge key={d} variant='outline' shape='tag'>{d}</Badge>)}
                  </div>
                </div>
              ) : null}
              <PluginFundingStrip
                funding={resolvePluginFunding(storeInspect.funding, null, storeInspect.fundingHidden)}
                onOpenExternal={onOpenExternal}
                t={t}
              />
            </DialogBody>
          ) : null}
          <DialogFooter>
            {storeInspect?.version && onOpenNotes ? (
              <Button variant='ghost' className='mr-auto' onClick={() => {
                const target = storeInspect
                setStoreInspect(null)
                onOpenNotes({
                  name: target.name,
                  version: target.version || '',
                  notes: target.notes,
                  page: target.page,
                  prerelease: target.prerelease,
                })
              }}>
                {t('查看更新日志')}
              </Button>
            ) : null}
            <Button variant='outline' onClick={() => setStoreInspect(null)}>{t('关闭')}</Button>
            {storeInspect ? (
              storeInspect.upgradeAppRequired === true || storeInspect.hostCompatible === false ? (
                onOpenAppUpdate ? (
                  <Button onClick={() => { setStoreInspect(null); onOpenAppUpdate() }}>{t('升级主程序')}</Button>
                ) : (
                  <Button disabled>{t('需升级主程序')}</Button>
                )
              ) : (
                <Button disabled={busyId === storeInspect.id || !storeInspect.asset} onClick={() => {
                  const target = storeInspect
                  setStoreInspect(null)
                  void installFromStore(target)
                }}>
                  {storeInspect.asset ? t('安装') : t('暂无发布包')}
                </Button>
              )
            ) : null}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 卸载确认 */}
      <AlertDialog open={Boolean(removeTarget)} onOpenChange={open => { if (!open) setRemoveTarget(null) }}>
        <AlertDialogContent overlayForceRender className='text-foreground'>
          <AlertDialogHeader>
            <AlertDialogTitle>{t('卸载定时任务插件')}</AlertDialogTitle>
          </AlertDialogHeader>
          <AlertDialogBody>
            <AlertDialogDescription className='m-0 text-[13px] leading-relaxed text-foreground'>
              {t('确认卸载「{name}」吗？名下定时任务将暂停，填写的配置与历史记录会保留，重装后恢复。', { name: removeTarget?.name || '' })}
            </AlertDialogDescription>
          </AlertDialogBody>
          <AlertDialogFooter>
            <Button variant='outline' onClick={() => setRemoveTarget(null)}>{t('取消')}</Button>
            <Button variant='destructive' onClick={() => { if (removeTarget) void uninstall(removeTarget) }}>
              {t('确认卸载')}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {/* 导入弹窗 */}
      <Dialog open={importOpen} onOpenChange={next => {
        if (!next && importBusy) return
        setImportOpen(next); if (!next) setImportDragging(false)
      }}>
        <DialogContent className='w-[min(640px,calc(100vw-32px))] text-foreground'>
          <DialogHeader><DialogTitle>{t('导入定时任务插件')}</DialogTitle></DialogHeader>
          <DialogBody>
            <Alert className='shrink-0'>{t('支持上传 .js 单文件或官方/社区 .zip 插件包，也可直接粘贴单文件脚本内容。')}</Alert>
            <Input ref={importFileInputRef} type='file' accept='.js,.mjs,.txt,.zip' className='hidden' disabled={importBusy}
              onChange={e => { const file = e.currentTarget.files?.[0] ?? null; e.currentTarget.value = ''; void handleFileUpload(file) }} />
            <div
              onDragOver={e => { e.preventDefault(); if (!importBusy) setImportDragging(true) }}
              onDragLeave={e => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setImportDragging(false) }}
              onDrop={e => { e.preventDefault(); setImportDragging(false); if (!importBusy) void handleFileUpload(e.dataTransfer.files?.[0] ?? null) }}
              className={`flex shrink-0 items-center gap-2 rounded-md border border-dashed px-3 py-2.5 transition-colors ${
                importDragging
                  ? 'border-primary bg-primary-soft'
                  : 'border-control-border bg-surface-2 hover:border-control-border-hover'
              } ${importBusy ? 'opacity-60' : ''}`}
            >
              <button
                type='button'
                disabled={importBusy}
                onClick={() => importFileInputRef.current?.click()}
                className='flex min-w-0 flex-1 items-center gap-3 rounded-sm border-0 bg-transparent p-0 text-left outline-none focus-visible:shadow-focus disabled:cursor-not-allowed'
              >
                <span className='flex size-8 shrink-0 items-center justify-center rounded-sm border border-hairline bg-surface text-muted-foreground'>
                  {importBusy ? (
                    <Spinner className='size-3.5' />
                  ) : (
                    <svg viewBox='0 0 24 24' className='size-4' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
                      <path d='M12 16V4m0 0L7.5 8.5M12 4l4.5 4.5M4.5 15v4.5h15V15' />
                    </svg>
                  )}
                </span>
                <span className='min-w-0 flex-1'>
                  <span className='block truncate text-[12.5px] font-medium text-foreground' title={importFile?.name}>
                    {importFile ? importFile.name : t('点击选择文件，或拖放到此处')}
                  </span>
                  <span className='mt-0.5 block truncate text-[11.5px] text-muted-foreground'>
                    {importFile ? formatImportFileSize(importFile.size) : '.js / .mjs / .txt / .zip'}
                  </span>
                </span>
              </button>
              <Button
                type='button'
                variant='outline'
                size='sm'
                disabled={importBusy}
                onClick={() => importFileInputRef.current?.click()}
              >
                {importFile ? t('重新选择') : t('选择文件')}
              </Button>
              {importFile ? (
                <Button
                  type='button'
                  variant='ghost'
                  size='icon-sm'
                  disabled={importBusy}
                  aria-label={t('清空')}
                  title={t('清空')}
                  onClick={() => {
                    setImportFile(null)
                    setImportText('')
                    setImportError('')
                  }}
                >
                  <svg viewBox='0 0 16 16' className='size-3' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' aria-hidden='true'>
                    <path d='m4 4 8 8M12 4l-8 8' />
                  </svg>
                </Button>
              ) : null}
            </div>
            <Textarea
              rows={12}
              disabled={importBusy}
              className='font-mono text-xs'
              value={importText}
              placeholder='/* @agent2api-task-plugin ... */'
              onChange={e => {
                const value = e.currentTarget.value
                setImportText(value)
                if (!value) setImportFile(null)
              }}
            />
            {importError ? <Alert variant='destructive' className='shrink-0 whitespace-pre-wrap break-words'>{importError}</Alert> : null}
          </DialogBody>
          <DialogFooter>
            <Button variant='outline' disabled={importBusy} onClick={() => setImportOpen(false)}>{t('取消')}</Button>
            <Button disabled={importBusy || !importText.trim()} onClick={() => void handleImportSubmit()}>
              {importBusy ? <Spinner /> : null}{t('解析并导入')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 导出弹窗 */}
      <Dialog open={Boolean(exportData)} onOpenChange={open => { if (!open) setExportData(null) }}>
        <DialogContent className='w-[min(640px,calc(100vw-32px))] text-foreground'>
          <DialogHeader><DialogTitle>{t('导出分享')} · {exportData?.filename}</DialogTitle></DialogHeader>
          <DialogBody>
            <Alert variant='success'>
              {t('导出内容仅包含界面声明与脚本代码，不包含账号密码、表单参数和登录凭证。')}
            </Alert>
            <Textarea rows={14} readOnly className='font-mono text-xs' value={exportData?.content || ''} />
          </DialogBody>
          <DialogFooter>
            <Button variant='outline' onClick={() => setExportData(null)}>{t('关闭')}</Button>
            <Button
              variant='outline'
              disabled={!exportData || exportingZip}
              onClick={() => {
                if (!exportData || exportingZip) return
                setExportingZip(true)
                void request<ExportedPluginZip>(
                  'GET',
                  `/api/task-plugins/${encodeURIComponent(exportData.id)}/export-zip`,
                )
                  .then(async data => {
                    const saved = await downloadZipBase64(data.filename, data.zipBase64)
                    if (saved) notify?.(t('已导出插件包「{name}」', { name: data.filename }), 'ok')
                  })
                  .catch(cause => {
                    notify?.(cause instanceof Error ? cause.message : String(cause), 'err')
                  })
                  .finally(() => setExportingZip(false))
              }}
            >
              {exportingZip ? t('导出中…') : t('导出 ZIP')}
            </Button>
            <Button
              variant='outline'
              onClick={() => {
                if (!exportData) return
                const blob = new Blob([exportData.content], { type: 'text/javascript;charset=utf-8' })
                const url = URL.createObjectURL(blob)
                const a = document.createElement('a')
                a.href = url
                a.download = exportData.filename
                a.click()
                URL.revokeObjectURL(url)
              }}
            >
              {t('下载文件')}
            </Button>
            <Button
              onClick={() => {
                if (exportData) {
                  void navigator.clipboard?.writeText(exportData.content)
                  setCopied(true)
                }
              }}
            >
              {copied ? t('已复制') : t('复制内容')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 双向编辑器 */}
      <TaskPluginEditorDialog
        open={Boolean(editor)}
        initialPlugin={editor?.plugin ?? null}
        isNew={editor?.isNew ?? true}
        autoCreateDefaultJob={editor?.isNew === true}
        request={request}
        t={t}
        onClose={() => setEditor(null)}
        onSaved={async (plugin, createJob) => {
          setEditor(null)
          if (createJob && !embedded && !drawer) {
            try {
              await request('POST', '/api/task-jobs', {
                pluginId: plugin.id,
                name: plugin.name,
                cronExpression: plugin.defaultCron,
                timezone: plugin.defaultTimezone,
                timeoutSeconds: plugin.defaultTimeout,
                proxyId: '',
                enabled: false,
                values: {},
              })
            } catch { /* ignore */ }
          }
          await refresh()
          notify?.(t('定时任务插件已保存'), 'ok')
          if (createJob && onOpenScheduledPage) onOpenScheduledPage(plugin.id)
        }}
      />
    </>
  )
}
