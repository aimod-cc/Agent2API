import * as React from 'react'
import {
  Badge, Button, Card, Dialog, DialogBody, DialogContent, DialogDescription,
  DialogFooter, DialogHeader, DialogTitle, Empty, EmptyDescription, EmptyTitle, Input, Label, SegmentedControl, Switch,
} from '@ui'
import { formatBunRuntimeBadge, type ScriptOperation, type ScriptPackage, type ScriptPluginsState, type ScriptRecommendation } from './plugins'
import { matchesPluginStatus, matchesScriptPublisher, scriptPublisher, type PluginStatusFilter, type ScriptPublisherFilter } from './plugins-filters'
import { ScriptOperationCard, ScriptOperationProgress, scriptOperationMatches } from './plugins-script-progress'
import { PLUGIN_GRID_CLASS, PluginInstallButton, PluginSectionHeading, PluginSettingsButton, PluginStoreCard, type PluginTranslate } from './plugins-store'
import { ScriptPluginSettings } from './plugins-script-settings'
import { PluginDetailsDialog, type PluginDetailsPane } from './plugins-details'
import { ScriptPluginInstallNotice } from './plugins-script-install-notice'
import { resolveScriptPluginIconSrc, type ScriptIconProviderRef } from './provider-icons'
import { getPluginStartup, pluginFailed, pluginPending, refreshPluginStartup, startupForPack, subscribePluginStartup } from './plugin-startup'
import { requestPluginDiagnostics } from './plugin-startup-view'
import { isRecommendationInstalled, matchesRecommendedPlugin, matchesScriptPlugin, recommendationKey, recommendedDescription, reinstallRequest, scriptOfficialBadge, scriptPluginDescription, scriptPluginName, scriptRecommendations, scriptSourceLabel, scriptUpdate, updateLabel } from './plugins-script-display'
import { ScriptCatalogStatus, ScriptRepository, scriptUnavailableReason, type PluginOpenExternal } from './plugins-script-catalog'
import { PluginErrorBanner, formatScriptOperationFailure, resolveScriptOperationRetry, type PluginErrorBannerState } from './plugins-error-banner'
import { PluginStreamFooter, usePluginStream } from './plugins-stream-footer'
import { scriptSelectionKey } from './plugins-batch-items'
import type { PluginCardSelection } from './plugins-store'

type Install = { name: string; version: string; id?: string }
type GalleryItem = { kind: 'installed'; value: ScriptPackage } | { kind: 'recommended'; value: ScriptRecommendation }

export function ScriptPluginsPanel({ state, request, refresh, t, disabled = false, status = 'all',
  publisher: controlledPublisher, onPublisherChange, onClearFilters,
  query = '', galleryVisible = true, showInstallAction = true, installRequest = 0, onBusyChange,
  resolveIcon = path => path, onOpenExternal, selection, onSelectGroup }: {
  state: ScriptPluginsState
  request: (path: string, body: Record<string, unknown>) => Promise<unknown>
  refresh: () => Promise<void>
  t: PluginTranslate
  disabled?: boolean
  status?: PluginStatusFilter
  publisher?: ScriptPublisherFilter
  onPublisherChange?: (publisher: ScriptPublisherFilter) => void
  onClearFilters?: () => void
  query?: string
  galleryVisible?: boolean
  showInstallAction?: boolean
  installRequest?: number
  onBusyChange?: (busy: boolean) => void
  resolveIcon?: (path: string) => string
  onOpenExternal?: PluginOpenExternal
  selection?: (key: string) => PluginCardSelection
  onSelectGroup?: () => void
}) {
  React.useSyncExternalStore(subscribePluginStartup, getPluginStartup)
  const [localPublisher, setLocalPublisher] = React.useState<ScriptPublisherFilter>('all')
  const publisher = controlledPublisher ?? localPublisher
  const changePublisher = (value: ScriptPublisherFilter) => {
    setLocalPublisher(value)
    onPublisherChange?.(value)
  }
  const [install, setInstall] = React.useState<Install | null>(null)
  const [installNotice, setInstallNotice] = React.useState<Install | null>(null)
  const [remove, setRemove] = React.useState<ScriptPackage | null>(null)
  const [settingsId, setSettingsId] = React.useState<string | null>(null)
  const [detailsPane, setDetailsPane] = React.useState<PluginDetailsPane>('settings')
  const [detailsRecommendation, setDetailsRecommendation] = React.useState<ScriptRecommendation | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [dismissedKey, setDismissedKey] = React.useState('')
  const [operationTarget, setOperationTarget] = React.useState<ScriptOperation['target']>()
  const pending = React.useRef(false)
  const lastInstallRequest = React.useRef(0)
  const sectionRef = React.useRef<HTMLElement>(null)
  const prefix = React.useId()
  const locked = disabled || busy || state.operation.active
  const recommended = scriptRecommendations(state)
  const detailsItem = detailsRecommendation ? recommended.find(item => recommendationKey(item) === recommendationKey(detailsRecommendation)) || detailsRecommendation : null
  const github = /^(github:|https:\/\/github\.com\/)/i.test(install?.name.trim() || '')
  const magpie = install?.name.trim().startsWith('magpie:') === true
  const settingsPack = state.packages.find(pack => pack.id === settingsId)
  const operation: ScriptOperation = state.operation.target ? state.operation : { ...state.operation, target: operationTarget }
  const matchingPackages = state.packages.filter(pack => matchesPluginStatus({ installed: true, updatable: scriptUpdate(state, pack.id) !== undefined }, status)
    && matchesScriptPlugin(pack, recommended, query, t))
  const matchingRecommendations = recommended.filter(item => !isRecommendationInstalled(item, state.packages)
    && matchesPluginStatus({ installed: false, updatable: false }, status) && matchesRecommendedPlugin(item, query, t))
  const publisherItems = [...matchingPackages, ...matchingRecommendations]
  const publisherCount = (value: ScriptPublisherFilter) => publisherItems.filter(item => matchesScriptPublisher(item, value)).length
  const packages = state.packages.filter(pack => scriptOperationMatches(operation, pack)
    || (galleryVisible && matchingPackages.includes(pack) && matchesScriptPublisher(pack, publisher)))
  const recommendations = recommended.filter(item => !isRecommendationInstalled(item, state.packages)
    && (scriptOperationMatches(operation, item)
      || (galleryVisible && matchingRecommendations.includes(item) && matchesScriptPublisher(item, publisher))))
  const gallery: GalleryItem[] = [
    ...packages.map(value => ({ kind: 'installed' as const, value })),
    ...recommendations.map(value => ({ kind: 'recommended' as const, value })),
  ]
  const publisherRank = { official: 0, recommended: 1, 'third-party': 2 }
  gallery.sort((left, right) => publisherRank[scriptPublisher(left.value)] - publisherRank[scriptPublisher(right.value)]
    || (right.value.stars ?? -1) - (left.value.stars ?? -1))
  const count = gallery.length
  const stream = usePluginStream(count, JSON.stringify([publisher, status, query.trim().toLocaleLowerCase(), galleryVisible]))
  const visibleGallery = stream.slice(gallery)
  const catalogPending = Boolean(state.catalog && (state.catalog.refreshing
    || (!state.catalog.marketCheckedAt && !state.catalog.marketError)
    || (!state.catalog.githubCheckedAt && !state.catalog.githubError)))
  const catalogFailed = Boolean(state.catalog?.marketError || state.catalog?.githubError)
  const operationInGallery = gallery.some(entry => scriptOperationMatches(operation, entry.value))
  const unmatchedOperation = operation.active && !visibleGallery.some(entry => scriptOperationMatches(operation, entry.value))
  const iconUrl = (value?: string | null, providers?: ReadonlyArray<ScriptIconProviderRef> | null) =>
    resolveScriptPluginIconSrc(value, providers, resolveIcon)

  React.useEffect(() => { onBusyChange?.(busy) }, [busy, onBusyChange])
  React.useEffect(() => () => { onBusyChange?.(false) }, [onBusyChange])
  React.useEffect(() => {
    if (state.operation.active) setDismissedKey('')
    else setOperationTarget(undefined)
  }, [state.operation.active, state.operation.updatedAt])
  React.useEffect(() => {
    if (installRequest <= lastInstallRequest.current) return
    lastInstallRequest.current = installRequest
    setError(''); setSettingsId(null); setDetailsRecommendation(null); setInstallNotice(null); setInstall({ name: '', version: '' })
  }, [installRequest])
  React.useEffect(() => {
    if (settingsId && !settingsPack) setSettingsId(null)
  }, [settingsId, settingsPack])
  React.useEffect(() => {
    if (detailsRecommendation && isRecommendationInstalled(detailsRecommendation, state.packages)) setDetailsRecommendation(null)
  }, [detailsRecommendation, state.packages])

  async function act(path: string, body: Record<string, unknown>): Promise<boolean> {
    if (pending.current || locked) return false
    pending.current = true
    setBusy(true); setError(''); setDismissedKey('')
    const id = typeof body.id === 'string' ? body.id : undefined
    const pack = state.packages.find(pack => pack.id === id)
    setOperationTarget({ id, name: pack?.name, source: typeof body.name === 'string' ? body.name.trim() : undefined })
    try {
      await request(path, body)
      refreshPluginStartup()
      await refresh()
      return true
    } catch (failure) {
      setOperationTarget(undefined)
      setError(failure instanceof Error ? failure.message : String(failure))
      return false
    } finally { pending.current = false; setBusy(false) }
  }

  function openInstall(value: Install): void {
    setSettingsId(null); setDetailsRecommendation(null); setError(''); setInstallNotice(null); setInstall(value)
  }

  function openDetails(pack: ScriptPackage, pane: PluginDetailsPane): void {
    setError(''); setDetailsRecommendation(null); setDetailsPane(pane); setSettingsId(pack.id)
  }

  async function confirmInstall(): Promise<void> {
    if (!installNotice || locked || pending.current) return
    const source = installNotice.name.trim()
    const accepted = await act('/api/plugins/scripts/install', {
      id: installNotice.id, name: source, source, version: installNotice.version.trim(), trusted: true,
      // 旧网关仍读取这一字段；新版不再提供单独的签到授权开关。
      checkinAllowed: true,
    })
    if (accepted) { setInstallNotice(null); setInstall(null) }
  }

  const starting = state.packages.some(pack => pluginPending(startupForPack(pack.id, pack.startup)))
  const failureBanner: PluginErrorBannerState | null = (() => {
    if (error) return { message: error, onDismiss: () => setError('') }
    if (state.error) {
      const key = `state:${state.error}`
      return dismissedKey === key ? null : {
        message: state.error, retryDisabled: locked,
        onRetry: () => { setDismissedKey(''); void refresh() },
        onDismiss: () => setDismissedKey(key),
      }
    }
    if (starting) return null
    const hostOrRuntime = state.hostError || state.runtime.error || ''
    if (hostOrRuntime) {
      const key = `host:${hostOrRuntime}`
      return dismissedKey === key ? null : {
        message: hostOrRuntime, retryDisabled: locked,
        onRetry: () => { setDismissedKey(''); void refresh() },
        onDismiss: () => setDismissedKey(key),
      }
    }
    if (state.operation.error) {
      const op = state.operation
      const key = `op:${op.operationId || op.updatedAt || ''}:${op.error}`
      if (dismissedKey === key) return null
      return {
        message: formatScriptOperationFailure(op, state.packages, recommended, t),
        retryDisabled: locked,
        onRetry: resolveScriptOperationRetry(op, state.packages, { run: act, openInstall }),
        onDismiss: () => {
          setDismissedKey(key)
          void request('/api/plugins/scripts/change', {
            action: 'dismiss_error',
            operationId: op.operationId || undefined,
          }).then(() => refresh()).catch(() => undefined)
        },
      }
    }
    return null
  })()

  return <>
    {failureBanner ? <PluginErrorBanner {...failureBanner} t={t} /> : null}
    {galleryVisible || count > 0 || unmatchedOperation ? <section ref={sectionRef} className='@container/plugin-gallery min-w-0' aria-label={t('Magpie 插件')}>
      <PluginSectionHeading t={t} title={t('Magpie 插件')} count={count + Number(operation.active && !operationInGallery)}
        filters={galleryVisible ? <SegmentedControl<ScriptPublisherFilter> value={publisher} onValueChange={changePublisher}
          aria-label={`${t('Magpie 插件')} · ${t('来源')}`} className='max-w-full flex-wrap' options={[
            { value: 'all', label: t('全部'), count: publisherCount('all') },
            { value: 'official', label: t('Magpie 官方'), count: publisherCount('official') },
            { value: 'recommended', label: t('Magpie 推荐'), count: publisherCount('recommended') },
            { value: 'third-party', label: t('Magpie 社区'), count: publisherCount('third-party') },
          ]} /> : null}
        hint={t('Magpie 官方与社区插件，共用一个按需下载的运行时')}
        actions={<>{selection && onSelectGroup ? <Button variant='link' size='xs' onClick={onSelectGroup}>{t('全选本组')}</Button> : null}
          {galleryVisible && showInstallAction ? <Button variant='ghost' size='sm' disabled={locked} onClick={() => openInstall({ name: '', version: '' })}>
            {t('从 npm / GitHub / Magpie 安装')}
          </Button> : null}</>} />
      {galleryVisible && state.catalog ? <ScriptCatalogStatus catalog={state.catalog} request={request} refresh={refresh} disabled={disabled} t={t} /> : null}
      <div className={PLUGIN_GRID_CLASS}>
        {unmatchedOperation ? <ScriptOperationCard operation={operation} t={t} /> : null}
        {visibleGallery.map(entry => {
          const progress = scriptOperationMatches(operation, entry.value) ? <ScriptOperationProgress operation={operation} t={t} /> : null
          if (entry.kind === 'recommended') {
            const item = entry.value
            const unavailable = item.installable === false ? scriptUnavailableReason(item, t) : ''
            return <PluginStoreCard key={`recommended:${recommendationKey(item)}`} t={t} name={item.label}
              description={recommendedDescription(item, t)} version={item.version} downloads={item.downloads}
              onDetails={() => { setSettingsId(null); setDetailsRecommendation(item) }}
              highlightedSource={scriptOfficialBadge(item)} sourceLabel={scriptSourceLabel(item, t)}
              icon={iconUrl(item.icon, item.providers)} status='missing' providerCount={item.providers.length > 1 ? item.providers.length : undefined}
              selection={selection?.(scriptSelectionKey(item))}
              metadata={<ScriptRepository item={item} onOpenExternal={onOpenExternal} t={t} />}
              feedback={<>{unavailable ? <p className='m-0 break-words text-xs text-muted-foreground'>{unavailable}</p> : null}{progress}</>}
              actions={unavailable ? <Badge variant='secondary' shape='tag'>{t('暂不可安装')}</Badge>
                : <PluginInstallButton t={t} disabled={locked} onClick={() => openInstall({ name: item.source || item.name, version: item.selector ?? item.version })} />} />
          }
          const pack = entry.value
          const startup = startupForPack(pack.id, pack.startup)
          const name = scriptPluginName(pack, recommended, t)
          const update = scriptUpdate(state, pack.id)
          const showDiagnostics = pack.enabled && (pluginFailed(startup) || startup?.phase === 'blocked' || (!startup && pack.error))
          return <PluginStoreCard key={`installed:${pack.id}`} t={t} name={name} description={scriptPluginDescription(pack, recommended, t)}
            version={pack.version} downloads={pack.downloads} icon={iconUrl(pack.icon, pack.providers)} highlightedSource={scriptOfficialBadge(pack)} sourceLabel={scriptSourceLabel(pack, t)}
            badges={update ? <Badge variant='warning' shape='tag'>{updateLabel(update, t)}</Badge> : undefined}
            metadata={<ScriptRepository item={pack} onOpenExternal={onOpenExternal} t={t} />}
            status={!pack.enabled ? 'disabled' : pack.running && !pack.error ? 'running' : 'unavailable'} startup={startup}
            selection={selection?.(scriptSelectionKey(pack))}
            onDetails={() => openDetails(pack, 'about')}
            footerAction={showDiagnostics || update ? <>
              {showDiagnostics ? <Button variant='link' size='xs'
                onClick={() => requestPluginDiagnostics(pack.id)}>{t('加载诊断')}</Button> : null}
              {update && !selection ? <Button variant='outline' size='sm' disabled={locked}
                onClick={() => openInstall(reinstallRequest(pack))}>{t('更新')}</Button> : null}
            </> : null}
            providerCount={pack.providers.length > 1 ? pack.providers.length : undefined}
            enabledCount={pack.providers.length > 1 ? pack.providers.filter(provider => provider.enabled).length : undefined}
            actions={<>
              <PluginSettingsButton name={name} t={t} onClick={() => openDetails(pack, 'settings')} />
              <Switch checked={pack.enabled} disabled={locked} aria-label={`${t('启用')} ${name}`}
                onCheckedChange={enabled => { void act('/api/plugins/scripts/change', { id: pack.id, action: 'enable', enabled }) }} />
            </>}
            feedback={<>
              {pack.enabled && (startup ? (pluginFailed(startup) || startup.phase === 'blocked') && startup.error : pack.error)
                ? <p className='m-0 line-clamp-2 break-words text-xs text-destructive'>{startup?.error || pack.error}</p> : null}
              {progress}
            </>} />
        })}
      </div>
      {galleryVisible ? <PluginStreamFooter stream={stream} t={t} /> : null}
      {galleryVisible && count === 0 && !unmatchedOperation ? <Card><Empty>
        <EmptyTitle>{catalogPending ? t('正在读取插件清单…') : catalogFailed ? t('插件清单暂未完整读取')
          : !recommended.length && !state.packages.length ? t('暂无可安装的插件') : t('没有符合筛选条件的插件')}</EmptyTitle>
        <EmptyDescription>{catalogPending ? t('读取完成的插件会陆续显示，无需停留在此页面等待。')
          : catalogFailed ? t('请查看上方原因，稍后刷新重试。') : t('换一组筛选条件，或把来源和状态都切回「全部」。')}</EmptyDescription>
        {publisher !== 'all' || status !== 'all' || query.trim() ? <Button variant='outline' size='sm' className='mt-2'
          onClick={() => { changePublisher('all'); onClearFilters?.() }}>{t('清除筛选')}</Button> : null}
      </Empty></Card> : null}
    </section> : null}
    {detailsItem ? <PluginDetailsDialog name={detailsItem.label} version={detailsItem.version} sourceLabel={scriptSourceLabel(detailsItem, t)}
      downloads={detailsItem.downloads}
      description={recommendedDescription(detailsItem, t)} icon={iconUrl(detailsItem.icon, detailsItem.providers)} t={t} onClose={() => setDetailsRecommendation(null)}
      metadata={<>
        <ScriptRepository item={detailsItem} onOpenExternal={onOpenExternal} t={t} />
        {detailsItem.installable === false ? <p className='m-0 text-xs text-warning'>{scriptUnavailableReason(detailsItem, t)}</p> : null}
      </>}
      primaryAction={<PluginInstallButton t={t} disabled={locked || detailsItem.installable === false}
        onClick={() => openInstall({ name: detailsItem.source || detailsItem.name, version: detailsItem.selector ?? detailsItem.version })} />} /> : null}
    {settingsPack ? <ScriptPluginSettings key={settingsPack.id} pack={settingsPack} icon={iconUrl(settingsPack.icon, settingsPack.providers)} recommended={recommended} t={t}
      initialPane={detailsPane}
      disabled={locked} error={error} request={request} refresh={refresh} onOpenExternal={onOpenExternal} onClose={() => setSettingsId(null)}
      onEnabled={enabled => { void act('/api/plugins/scripts/change', { id: settingsPack.id, action: 'enable', enabled }) }}
      onProvider={(provider, enabled) => { void act('/api/plugins/scripts/change', { id: settingsPack.id, action: 'provider', provider, enabled }) }}
      onReinstall={() => openInstall(reinstallRequest(settingsPack))}
      onRemove={() => { setError(''); setSettingsId(null); setRemove(settingsPack) }} /> : null}
    <Dialog open={install !== null} onOpenChange={(open, details) => {
      if (!open) { if (busy || installNotice) details.cancel(); else setInstall(null) }
    }}>
      <DialogContent className='text-foreground'>
        <DialogHeader><DialogTitle>{install?.id ? t('更新脚本插件') : t('安装脚本插件')}</DialogTitle></DialogHeader>
        <DialogBody className='gap-4'>
          <DialogDescription className='text-xs leading-relaxed text-subtle'>{t('仅安装你信任的 npm 包、GitHub 仓库或 Magpie 社区分发包；完整性校验不等于安全审计。')}</DialogDescription>
          <div className='space-y-2'><Label htmlFor={`${prefix}-package`}>{t('npm 包名、GitHub 地址或 magpie:包名')}</Label>
            <Input id={`${prefix}-package`} value={install?.name || ''} disabled={busy} autoComplete='off' placeholder='@scope/plugin / https://github.com/owner/repo'
              onChange={event => { setInstall(value => value ? { ...value, name: event.target.value } : value) }} /></div>
          <div className='space-y-2'><Label htmlFor={`${prefix}-version`}>{github ? t('分支、标签或提交（留空使用默认分支）') : t('插件版本（留空使用 latest）')}</Label>
            <Input id={`${prefix}-version`} value={install?.version || ''} disabled={busy} placeholder={github ? t('默认分支') : 'latest'} autoComplete='off'
              onChange={event => { setInstall(value => value ? { ...value, version: event.target.value } : value) }} /></div>
          {github ? <p className='m-0 text-xs leading-relaxed text-muted-foreground'>{t('从 GitHub 官方源下载固定提交。仓库须包含可运行的提供商入口；安装运行依赖，但不执行构建和安装脚本。')}</p> : null}
          {magpie ? <p className='m-0 text-xs leading-relaxed text-muted-foreground'>{t('从 Magpie 社区官方分发目录下载，核验 SHA-512；更新与重装继续使用此来源。')}</p> : null}
          <p className='m-0 text-xs leading-relaxed text-muted-foreground'>{t('也可输入 file: 加网关电脑上的插件目录或 tgz 文件绝对路径；本地插件会复制安装，不修改源目录。')}</p>
          <p className='m-0 text-xs leading-relaxed text-muted-foreground'>{t('npm 未发布的包会尝试 Magpie 社区分发源；不会绕过完整性校验或执行安装脚本。')}</p>
          <div className='space-y-2 text-xs leading-relaxed text-muted-foreground'>
            <Badge variant='outline'>{formatBunRuntimeBadge(state.runtime, t)}</Badge>
            <p className='m-0'>{t('默认由软件按需下载并校验 Bun 运行时，也可在「插件设置 → Bun 运行环境」中改用本机已安装的 Bun。')}</p>
            <p className='m-0'>{t('兼容 OpenCode（v1 / v2）、Pi 扩展包与 Magpie 提供商插件及其运行依赖；不加载插件界面或独立工具。')}</p>
            <p className='m-0'>{t('支持自动授权、设备码、手动授权码和插件声明的凭据表单；本机读取作用于网关电脑。')}</p>
          </div>
          {error ? <p role='alert' className='m-0 text-xs text-destructive'>{error}</p> : null}
        </DialogBody>
        <DialogFooter><Button variant='outline' disabled={busy} onClick={() => setInstall(null)}>{t('取消')}</Button>
          <Button disabled={locked || !install?.name.trim()} onClick={() => {
            if (install && install.name.trim() && !locked && !pending.current) {
              setError('')
              setInstallNotice({ ...install, name: install.name.trim(), version: install.version.trim() })
            }
          }}>{install?.id ? t('继续更新') : t('继续安装')}</Button></DialogFooter>
        <ScriptPluginInstallNotice open={installNotice !== null} updating={Boolean(installNotice?.id)} source={installNotice?.name || ''}
          version={installNotice?.version || ''} disabled={locked} busy={busy} error={error} t={t}
          onCancel={() => { setInstallNotice(null); setError('') }} onConfirm={() => void confirmInstall()} />
      </DialogContent>
    </Dialog>
    <Dialog open={remove !== null} onOpenChange={open => { if (!open && !busy) setRemove(null) }}>
      <DialogContent className='text-foreground'><DialogHeader><DialogTitle>{t('卸载插件包')}</DialogTitle></DialogHeader>
        <DialogBody><p className='m-0 text-sm leading-relaxed'>{t('确定卸载「{name}」吗？对应提供商将停止转发，账号数据仍然保留，重新安装后恢复。', { name: remove?.name || '' })}</p>
          {error ? <p role='alert' className='m-0 text-xs text-destructive'>{error}</p> : null}
        </DialogBody>
        <DialogFooter><Button variant='outline' disabled={busy} onClick={() => setRemove(null)}>{t('取消')}</Button>
          <Button variant='destructive' disabled={locked} onClick={async () => {
            if (remove && await act('/api/plugins/scripts/change', { id: remove.id, action: 'remove' })) setRemove(null)
          }}>{t('卸载')}</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  </>
}
