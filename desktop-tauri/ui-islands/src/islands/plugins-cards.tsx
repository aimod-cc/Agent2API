import * as React from 'react'
import { Badge, Button, Progress, Switch } from '@ui'
import { errorMessage, formatSize, formatTime, openAppUpdate, packLoadFailed, pluginDescription, pluginName } from './plugins-shared'
import { summarizeNetworkError } from '../../../ui-shared/updates'
import type { HostState, PackInstallSource, PackSummary, PluginOperation, PluginUpdate, StorePlugin } from './plugins-types'
import { t } from '../i18n'
import { PluginInstallButton, PluginSettingsButton, PluginStoreItem, type PluginCardSelection, type PluginViewMode } from '../../../ui-shared/plugins-store'
import { requestPluginDiagnostics, usePluginLoadStatus } from '../../../ui-shared/plugin-startup-view'
import { pluginInstallFailure } from '../../../ui-shared/plugins'
import { resolvePluginIconSrc } from '../../../ui-shared/provider-icons'
import { ScriptRepository } from '../../../ui-shared/plugins-script-catalog'
import { openExternal } from './update-shared'

export function packSourceLabel(source: PackInstallSource | undefined, signed: boolean): string {
  if (source?.kind === 'community_wasm') return t('Agent2API 社区')
  if (source?.kind === 'custom_source') {
    return source.source_name ? t('自定义源 · {name}', { name: source.source_name }) : t('自定义源')
  }
  if (source?.kind === 'github_repo') return t('GitHub 仓库')
  if (source?.kind === 'local') return t('本地导入')
  return signed ? t('官方') : t('第三方')
}

export function packSourceVariant(source: PackInstallSource | undefined, signed: boolean): 'brand' | 'info' | 'outline' {
  if (source?.kind === 'custom_source') return 'info'
  if (source?.kind === 'official' || (!source && signed)) return 'brand'
  return 'outline'
}

export function storeSourceLabel(item: StorePlugin): string {
  if (item.sourceKind === 'community_wasm') return t('Agent2API 社区')
  if (item.sourceKind === 'custom_source') return item.sourceName || t('自定义源')
  return t('官方')
}

export function storeSourceVariant(item: StorePlugin): 'brand' | 'info' | 'outline' {
  if (item.sourceKind === 'custom_source') return 'info'
  if (!item.sourceKind || item.sourceKind === 'official') return 'brand'
  return 'outline'
}

export function OperationProgress({ operation }: { operation: PluginOperation }) {
  const stage = operation.stage === 'downloading' ? t('正在下载…')
    : operation.stage === 'verifying' ? t('正在校验包内容…')
    : operation.stage === 'waiting' ? t('等待当前任务结束，插件继续服务…')
    : operation.stage === 'loading' ? t('正在加载新插件…')
    : operation.stage === 'restoring' ? t('正在恢复旧版本插件…') : t('正在安装…')
  const download = operation.stage === 'downloading'
  return <div aria-live='polite'>
    <div className='mb-1.5 flex flex-wrap items-center justify-between gap-2 text-[11.5px]'>
      <span className='text-subtle'>{operation.required ? `${t('正在补齐插件…')} · ${stage}` : stage}</span>
      <span className='tabular-nums text-muted-foreground'>
        {download ? (operation.total > 0
          ? `${formatSize(operation.received) || '0 B'} / ${formatSize(operation.total)} · ${Math.round(operation.percent || 0)}%`
          : formatSize(operation.received) || '0 B') : t('请稍候')}
      </span>
    </div>
    <Progress value={download ? operation.percent : null} aria-label={stage} />
  </div>
}

export function PluginInstallHistory({ operation }: { operation?: PluginOperation }) {
  if (!operation || operation.active) return null
  const failed = operation.stage === 'failed' || Boolean(operation.error || operation.hostError)
  if (!failed && !operation.done) return null
  const detail = failed ? pluginInstallFailure(operation, t, true) : errorMessage(operation.result?.installNotice)
  return <div className='text-[12px] text-muted-foreground'>
    <div className='flex flex-wrap items-baseline gap-x-2 gap-y-1'>
      <span className='font-medium text-foreground'>{t('最近安装')}</span>
      {operation.updatedAt > 0 ? <span>{formatTime(operation.updatedAt)}</span> : null}
      {operation.version ? <span className='tabular-nums'>v{operation.version}</span> : null}
      <span>{failed ? t('未完成') : t('成功')}</span>
    </div>
    {detail ? <p className='m-0 mt-1 whitespace-pre-wrap break-words'>{detail}</p> : null}
  </div>
}

export function PluginUpdateDetails({ pack, update, operation, disabled, checking = false, onUpdate, onCheck, onNotes }: {
  pack: PackSummary
  update?: PluginUpdate
  operation?: PluginOperation
  disabled: boolean
  checking?: boolean
  onUpdate: () => void
  onCheck?: () => void
  onNotes: () => void
}) {
  const required = pack.updateRequired === true
  const packNeedsAppUpgrade = pack.upgradeAppRequired === true
  const updateNeedsAppUpgrade = update?.upgradeAppRequired === true || update?.hostCompatible === false
  const needsAppUpgrade = packNeedsAppUpgrade || updateNeedsAppUpgrade
  const latestIncompatible = update?.latestIncompatibleVersion && !update.available ? update.latestIncompatibleVersion : null
  const upgradeReason = updateNeedsAppUpgrade
    ? (update?.compatibilityReason || update?.reason || t('当前软件版本过低，请先升级主程序'))
    : packNeedsAppUpgrade
      ? (pack.compatibilityError || t('当前软件版本过低，请先升级主程序'))
      : null
  return <div className='flex flex-col gap-3'>
    {needsAppUpgrade ? <div className='flex flex-col gap-1.5 text-[12px] leading-relaxed'>
      <div className='flex flex-wrap items-center gap-2'>
        <Badge variant='warning' shape='tag'>{t('需升级主程序')}</Badge>
        <span className='text-muted-foreground'>{upgradeReason}</span>
      </div>
    </div> : required ? <div className='text-[12px] leading-relaxed'>
      <p className='m-0 font-medium text-destructive'>{pack.compatibilityError || t('插件与当前网关的公共接口不兼容，暂未加载。')}</p>
      {!pack.compatibilityError ? <p className='m-0 mt-1 text-subtle'>{t('请根据不兼容原因更新插件或网关；不会要求两者版本号一致。')}</p> : null}
      {update?.retryAt && update.retryAt > Date.now() ? <p className='m-0 mt-1 text-subtle'>
        {t('下次自动重试：{time}', { time: formatTime(update.retryAt) })}
      </p> : null}
    </div> : null}
    {latestIncompatible && !needsAppUpgrade ? <div className='flex flex-wrap items-center gap-2 text-[12px] text-muted-foreground'>
      <Badge variant='warning' shape='tag'>{t('需升级主程序')}</Badge>
      <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: latestIncompatible })}</span>
    </div> : null}
    <div className='flex flex-wrap items-center justify-between gap-3'>
      <span className='text-[12px] text-muted-foreground'>
        {update?.available && !updateNeedsAppUpgrade ? t('可更新到 v{version}', { version: update.latest || '' })
          : updateNeedsAppUpgrade ? t('当前主程序暂不支持 v{version}', { version: update?.latest || '' })
          : update?.error ? null : update?.checked ? errorMessage(update.reason) || t('已是最新') : t('尚未检查更新')}
      </span>
      <div className='flex flex-wrap items-center gap-2'>
        {update?.latest ? <Button variant='outline' size='sm' onClick={onNotes}>{t('查看更新日志')}</Button> : null}
        {needsAppUpgrade || latestIncompatible ? <Button size='sm' onClick={openAppUpdate}>{t('升级主程序')}</Button> : null}
        {update?.available && !updateNeedsAppUpgrade ? <Button size='sm'
          disabled={disabled || operation?.active || update.error} onClick={onUpdate}>
          {update.latest ? t('更新到 v{version}', { version: update.latest }) : t('更新')}
        </Button> : required && !packNeedsAppUpgrade && onCheck && !operation?.active ? <Button variant='outline' size='sm'
          disabled={disabled || checking} onClick={onCheck}>
          {checking ? t('检查中…') : t('检查更新')}
        </Button> : null}
      </div>
    </div>
    {update?.reason && update.error && !updateNeedsAppUpgrade ? <div className='text-[12px] text-destructive'>{summarizeNetworkError(update.reason, t).summary}</div> : null}
    {!pack.entryPresent ? <p className='m-0 text-[12px] text-destructive'>{t('插件包的可执行文件不在磁盘上（可能被手工删除或移动），请重新安装。')}</p> : null}
    {operation?.active ? <OperationProgress operation={operation} /> : <PluginInstallHistory operation={operation} />}
  </div>
}

function BetaBadge() {
  return <Badge variant='warning' shape='tag' className='font-normal'>{t('beta 版')}</Badge>
}

export const StorePluginCard = React.memo(function StorePluginCard({
  item, target: _target, operation, disabled, selection, selecting, selected, selectionDisabled, selectionKey,
  onToggleSelect, viewMode = 'cards', emphasizeUpdated = false, resolveIcon, onInstall, onNotes, onDetails,
}: {
  item: StorePlugin
  target: string
  operation?: PluginOperation
  disabled: boolean
  selection?: PluginCardSelection
  selecting?: boolean
  selected?: boolean
  selectionDisabled?: boolean
  selectionKey?: string
  onToggleSelect?: (key: string, checked: boolean) => void
  viewMode?: PluginViewMode
  emphasizeUpdated?: boolean
  resolveIcon: (path: string) => string
  onInstall: (item: StorePlugin) => void
  onNotes: (item: StorePlugin) => void
  onDetails: (item: StorePlugin) => void
}) {
  const platform = item.platforms.find(platform => platform.target === 'wasm32-unknown-unknown')
  const needsAppUpgrade = item.upgradeAppRequired === true || item.hostCompatible === false
  const installable = Boolean(item.version && platform && !item.error && !needsAppUpgrade)
  const isOfficial = !item.sourceKind || item.sourceKind === 'official'
  const resolvedSelection = React.useMemo<PluginCardSelection | undefined>(() => {
    if (selection) return selection
    if (!selecting || !selectionKey || !onToggleSelect) return undefined
    return {
      checked: Boolean(selected),
      disabled: selectionDisabled,
      onChange: checked => onToggleSelect(selectionKey, checked),
    }
  }, [selection, selecting, selectionKey, selected, selectionDisabled, onToggleSelect])
  const handleInstall = React.useCallback(() => onInstall(item), [onInstall, item])
  const handleNotes = React.useCallback(() => onNotes(item), [onNotes, item])
  const handleDetails = React.useCallback(() => onDetails(item), [onDetails, item])
  return <PluginStoreItem viewMode={viewMode} t={t} name={pluginName(item.id, item.name)} description={pluginDescription(item.id, item.description)}
    version={item.version} icon={resolvePluginIconSrc(item.icon, resolveIcon)} artwork={item.id === 'agent2api-web-providers' ? 'web' : 'providers'}
    sourceLabel={storeSourceLabel(item)} sourceVariant={storeSourceVariant(item)} highlightedSource={isOfficial}
    publishedAt={item.publishedAt} emphasizeUpdated={emphasizeUpdated}
    downloads={item.downloads}
    status='missing' selection={resolvedSelection} onDetails={handleDetails}
    metadata={!isOfficial && item.repository ? <ScriptRepository item={{ repository: item.repository, stars: item.stars }} onOpenExternal={openExternal} t={t} /> : undefined}
    badges={<>{item.prerelease ? <BetaBadge /> : null}
      {needsAppUpgrade ? <Badge variant='warning' shape='tag'>{t('需升级主程序')}</Badge> : null}
      {!item.version ? <Badge variant='outline' shape='tag'>{t('暂未发布')}</Badge> : null}</>}
    actions={needsAppUpgrade
      ? <Button variant='outline' size={viewMode === 'list' ? 'xs' : 'sm'} onClick={openAppUpdate}>{t('升级主程序')}</Button>
      : <PluginInstallButton size={viewMode === 'list' ? 'xs' : 'sm'} t={t} disabled={disabled || operation?.active === true || !installable} onClick={handleInstall} />}
    footerAction={item.version ? <Button variant='link' size='xs' onClick={handleNotes}>{t('更新日志')}</Button> : null}
    feedback={<>
      {item.version && !platform && !needsAppUpgrade ? <p className='m-0 text-[12px] text-warning'>{t('当前平台暂无包')}</p> : null}
      {needsAppUpgrade ? <p className='m-0 text-[12px] leading-relaxed text-warning'>{item.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</p> : null}
      {!needsAppUpgrade && item.latestIncompatibleVersion ? <div className='flex flex-wrap items-center gap-2 text-[12px] text-muted-foreground'>
        <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: item.latestIncompatibleVersion })}</span>
        <Button variant='link' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
      </div> : null}
      {item.error && !needsAppUpgrade ? <div className='text-[12px] text-destructive'>{summarizeNetworkError(item.reason, t).summary}</div> : null}
      {operation?.active ? <OperationProgress operation={operation} /> : null}
    </>} />
})

export const InstalledPluginCard = React.memo(function InstalledPluginCard({
  pack, store, host, update, operation, disabled, checking = false, selection, selecting, selected, selectionDisabled, selectionKey,
  onToggleSelect, viewMode = 'cards', emphasizeUpdated = false, resolveIcon, onEnabled, onUpdate, onCheck, onSettings, onDetails,
}: {
  pack: PackSummary
  store?: StorePlugin
  host: HostState
  update?: PluginUpdate
  operation?: PluginOperation
  disabled: boolean
  checking?: boolean
  selection?: PluginCardSelection
  selecting?: boolean
  selected?: boolean
  selectionDisabled?: boolean
  selectionKey?: string
  onToggleSelect?: (key: string, checked: boolean) => void
  viewMode?: PluginViewMode
  emphasizeUpdated?: boolean
  resolveIcon: (path: string) => string
  onEnabled: (id: string, enabled: boolean) => void
  onUpdate?: (id: string) => void
  onCheck?: () => void
  onSettings: (id: string) => void
  onDetails: (id: string) => void
}) {
  const startup = usePluginLoadStatus(pack.id, pack.startup)
  const packHost = pack.host === undefined ? host : pack.host
  const legacy = pack.supportState === 'legacy_unsupported'
  const running = !legacy && pack.enabled && (packHost?.ready ?? packHost?.running) === true && pack.entryPresent && !pack.updateRequired
  const loadFailed = pack.enabled && packLoadFailed(startup, packHost)
  const loadError = loadFailed ? (startup ? startup.error : packHost?.lastError) : null
  const packNeedsAppUpgrade = pack.upgradeAppRequired === true
  const updateNeedsAppUpgrade = update?.upgradeAppRequired === true || update?.hostCompatible === false
  const latestIncompatible = update?.latestIncompatibleVersion && !update.available ? update.latestIncompatibleVersion : null
  const compatibilityText = pack.updateRequired
    ? (pack.compatibilityError || t('插件与当前网关的公共接口不兼容，暂未加载。'))
    : null
  const distinctLoadError = loadError && (!compatibilityText || loadError.trim() !== compatibilityText.trim())
    ? loadError
    : null
  const canUpdate = Boolean(!legacy && update?.available && !update.error && !updateNeedsAppUpgrade && !operation?.active && onUpdate)
  const name = pluginName(pack.id, store?.name || pack.name)
  const singleOverridden = !legacy && pack.providers.length === 1 && Boolean(pack.providers[0]?.overriddenBy)
  const multiProvider = pack.providers.length > 1
  const resolvedSelection = React.useMemo<PluginCardSelection | undefined>(() => {
    if (selection) return selection
    if (!selecting || !selectionKey || !onToggleSelect) return undefined
    return {
      checked: Boolean(selected),
      disabled: selectionDisabled,
      onChange: checked => onToggleSelect(selectionKey, checked),
    }
  }, [selection, selecting, selectionKey, selected, selectionDisabled, onToggleSelect])
  const handleEnabled = React.useCallback((enabled: boolean) => onEnabled(pack.id, enabled), [onEnabled, pack.id])
  const handleUpdate = React.useCallback(() => onUpdate?.(pack.id), [onUpdate, pack.id])
  const handleSettings = React.useCallback(() => onSettings(pack.id), [onSettings, pack.id])
  const handleDetails = React.useCallback(() => onDetails(pack.id), [onDetails, pack.id])
  const isOfficial = pack.source?.kind === 'official' || (!pack.source && pack.signed)
  const sourceRepo = !isOfficial ? ((pack.source?.kind === 'community_wasm' || pack.source?.kind === 'github_repo') ? pack.source.repository : store?.repository) : undefined
  return <PluginStoreItem viewMode={viewMode} t={t} name={name} description={pluginDescription(pack.id, store?.description || pack.description)}
    version={pack.version} icon={resolvePluginIconSrc(pack.icon || store?.icon, resolveIcon)} artwork={pack.id === 'agent2api-web-providers' ? 'web' : 'providers'}
    sourceLabel={packSourceLabel(pack.source, pack.signed)}
    sourceVariant={packSourceVariant(pack.source, pack.signed)}
    highlightedSource={pack.source?.kind === 'official' || (!pack.source && pack.signed)}
    publishedAt={store?.publishedAt} emphasizeUpdated={emphasizeUpdated}
    downloads={store?.downloads}
    status={!pack.enabled ? 'disabled' : running ? 'running' : 'unavailable'} startup={startup} selection={resolvedSelection}
    metadata={sourceRepo ? <ScriptRepository item={{ repository: sourceRepo, stars: store?.stars }} onOpenExternal={openExternal} t={t} /> : undefined}
    onDetails={handleDetails}
    footerAction={(loadFailed || (!pack.updateRequired && canUpdate)) ? <>
      {!pack.updateRequired && canUpdate
        ? <Button variant='link' size='xs' disabled={disabled} onClick={handleUpdate}>{t('更新')}</Button> : null}
      {loadFailed
        ? <Button variant='link' size='xs' onClick={() => requestPluginDiagnostics(pack.id)}>{t('加载诊断')}</Button> : null}
    </> : null}
    providerCount={multiProvider ? pack.providers.length : undefined}
    enabledCount={multiProvider ? (legacy ? 0 : pack.providers.filter(provider => provider.enabled && !provider.overriddenBy).length) : undefined}
    badges={<>
      {packNeedsAppUpgrade || updateNeedsAppUpgrade ? <Badge variant='warning' shape='tag'>{t('需升级主程序')}</Badge>
        : pack.updateRequired ? <Badge variant='destructive' shape='tag'>{t('接口不兼容')}</Badge> : null}
      {update?.available && !updateNeedsAppUpgrade ? <Badge variant='brand' shape='tag'>{t('有更新')}{update.latest ? ` v${update.latest}` : ''}</Badge> : null}
      {pack.version.includes('-') ? <BetaBadge /> : null}
      {pack.unavailableReason ? <Badge variant='secondary' shape='tag'>{legacy ? t('旧插件已停止支持') : t('暂未开放')}</Badge> : null}
      {!pack.unavailableReason && singleOverridden ? <Badge variant='secondary' shape='tag'>{t('由其他插件接管')}</Badge> : null}
      {!pack.entryPresent ? <Badge variant='destructive' shape='tag'>{t('文件缺失')}</Badge> : null}
    </>}
    actions={<>
      <PluginSettingsButton t={t} name={name} onClick={handleSettings} />
      <Switch checked={!legacy && pack.enabled} disabled={disabled || Boolean(pack.unavailableReason)} aria-label={`${t('启用')} ${name}`} onCheckedChange={handleEnabled} />
    </>}
    feedback={<>
      {pack.unavailableReason ? <p className='m-0 text-[12px] leading-relaxed text-muted-foreground'>{t(pack.unavailableReason)}</p> : null}
      {compatibilityText ? <div className='flex flex-col gap-2'>
        <p className={`m-0 text-[12px] leading-relaxed ${packNeedsAppUpgrade ? 'text-warning' : 'text-destructive'}`}>{compatibilityText}</p>
        {!operation?.active ? <div className='flex flex-wrap items-center gap-2'>
          {packNeedsAppUpgrade ? <Button variant='outline' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button> : null}
          {canUpdate ? <Button size='xs' disabled={disabled} onClick={handleUpdate}>
            {update?.latest ? t('更新到 v{version}', { version: update.latest }) : t('更新')}
          </Button> : onCheck && !legacy && !packNeedsAppUpgrade ? <Button variant='outline' size='xs' disabled={disabled || checking} onClick={onCheck}>
            {checking ? t('检查中…') : t('检查更新')}
          </Button> : null}
          <Button variant='link' size='xs' onClick={handleSettings}>{t('查看详情')}</Button>
        </div> : null}
      </div> : updateNeedsAppUpgrade ? <div className='flex flex-col gap-2'>
        <p className='m-0 text-[12px] leading-relaxed text-warning'>{update?.compatibilityReason || update?.reason || t('当前软件版本过低，请先升级主程序')}</p>
        <div className='flex flex-wrap items-center gap-2'>
          <Button variant='outline' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
          <Button variant='link' size='xs' onClick={handleSettings}>{t('查看详情')}</Button>
        </div>
      </div> : latestIncompatible ? <div className='flex flex-wrap items-center gap-2 text-[12px] text-muted-foreground'>
        <span>{t('发现新版 v{version}，需先升级主程序后方可安装', { version: latestIncompatible })}</span>
        <Button variant='link' size='xs' onClick={openAppUpdate}>{t('升级主程序')}</Button>
      </div> : null}
      {distinctLoadError ? <p className='m-0 line-clamp-2 break-words text-[12px] text-destructive'>{distinctLoadError}</p> : null}
      {operation?.active ? <OperationProgress operation={operation} /> : null}
    </>} />
})
