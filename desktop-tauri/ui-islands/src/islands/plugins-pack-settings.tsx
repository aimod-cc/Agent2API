import * as React from 'react'
import { Alert, Badge, Button, DialogSection, Label, SearchInput, Switch } from '@ui'
import { api, errorMessage, formatTime, pluginDescription, pluginName, toast } from './plugins-shared'
import { downloadZipBase64, type ExportedPluginZip } from '../../../ui-shared/plugins'
import type { PackProvider, PackSummary, PluginOperation, PluginUpdate, StorePlugin } from './plugins-types'
import {
  PluginDetailsDialog, PluginFundingStrip, PluginOriginsList, resolvePluginFunding, type PluginDetailsPane,
} from '../../../ui-shared/plugins-details'
import { openExternal } from './update-shared'
import { requestPluginDiagnostics, usePluginLoadStatus } from '../../../ui-shared/plugin-startup-view'
import { PluginDiagnosticsMenu, PluginStartupSummary } from '../../../ui-shared/plugins-startup-summary'
import { pluginPhaseLabel } from '../../../ui-shared/plugin-startup'
import { packSourceLabel, PluginUpdateDetails } from './plugins-cards'
import { PluginPackExtras } from './plugins-pack-extras'
import { resolvePluginIconSrc } from '../../../ui-shared/provider-icons'
import { t } from '../i18n'

export function PluginPackSettingsDialog({ pack, store, update, operation, disabled, checking = false, initialPane, resolveIcon, onClose, onEnabled, onProvider,
  onRemove, onUpdate, onCheck, onNotes, onReload }: {
  pack: PackSummary
  store?: StorePlugin
  update?: PluginUpdate
  operation?: PluginOperation
  disabled: boolean
  checking?: boolean
  initialPane?: PluginDetailsPane
  resolveIcon: (path: string) => string
  onClose: () => void
  onEnabled: (enabled: boolean) => void
  onProvider: (provider: PackProvider, enabled: boolean) => void
  onRemove: () => void
  onUpdate: () => void
  onCheck?: () => void
  onNotes: () => void
  onReload: () => Promise<unknown>
}) {
  const startup = usePluginLoadStatus(pack.id, pack.startup)
  const [search, setSearch] = React.useState('')
  const [exporting, setExporting] = React.useState(false)
  const locked = disabled
  const idPrefix = React.useId()
  const singleProvider = pack.providers.length === 1 ? pack.providers[0] : null
  const showProviders = pack.providers.length > 1
  const keyword = search.trim().toLocaleLowerCase()
  const providers = pack.providers.filter(provider => !keyword
    || `${t(provider.label)} ${provider.id}`.toLocaleLowerCase().includes(keyword))
  const diagnostics = () => { onClose(); requestPluginDiagnostics(pack.id) }
  const exportZip = async () => {
    if (exporting) return
    setExporting(true)
    try {
      const data = await api<ExportedPluginZip>('GET', `/api/plugins/${encodeURIComponent(pack.id)}/export`)
      const saved = await downloadZipBase64(data.filename, data.zipBase64)
      if (saved) toast(t('已导出插件包「{name}」', { name: data.filename }), 'ok')
    } catch (cause) {
      toast(errorMessage(cause), 'err')
    } finally {
      setExporting(false)
    }
  }

  const sourceRepo = pack.source?.kind === 'community_wasm' || pack.source?.kind === 'github_repo'
    ? pack.source.repository
    : store?.repository
  const origins = pack.wasmOrigins || []
  const funding = resolvePluginFunding(store?.funding, pack.funding, store?.fundingHidden)

  const signatureSummary = pack.signed
    ? t('官方签名')
    : pack.source?.kind === 'community_wasm'
      ? t('社区来源（非官方签名，需手动更新）')
      : pack.source?.kind === 'custom_source'
        ? t('自定义源（非官方签名，需手动更新）')
        : pack.source?.kind === 'github_repo'
          ? t('GitHub 仓库（非官方签名，需手动更新）')
          : t('非官方签名（需手动更新）')

  return <PluginDetailsDialog name={pluginName(pack.id, store?.name || pack.name)} version={pack.version}
    sourceLabel={packSourceLabel(pack.source, pack.signed)}
    downloads={store?.downloads}
    description={pluginDescription(pack.id, store?.description || pack.description)} icon={resolvePluginIconSrc(pack.icon || store?.icon, resolveIcon)}
    artwork={pack.id === 'agent2api-web-providers' ? 'web' : 'providers'} initialPane={initialPane ?? 'settings'}
    onClose={onClose} t={t}
    metadata={(sourceRepo || origins.length > 0) ? (
      <div className='flex flex-col gap-2 text-[12px]'>
        {sourceRepo ? (
          <div className='text-muted-foreground'>
            {t('开源仓库')}：<span className='font-mono text-foreground'>{sourceRepo}</span>
          </div>
        ) : null}
        <PluginOriginsList origins={origins} label={t('联网域名白名单（{count}）', { count: origins.length })} t={t} />
      </div>
    ) : undefined}
    more={<PluginDiagnosticsMenu exporting={exporting} onDiagnostics={diagnostics} onExportZip={pack.entryPresent ? () => void exportZip() : undefined} t={t} />}
    settingsActions={<Button variant='destructive' size='sm' disabled={locked} onClick={onRemove}>{t('卸载插件')}</Button>}
    settings={<>
      {/* 合并运行状态与版本信息为统一的平面分组，用发丝线分隔，不再拆成多个孤立卡片 */}
      <div className='shrink-0 divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface-inset'>
        <div className='flex flex-col gap-2 px-3.5 py-3'>
          <Label htmlFor={`${idPrefix}-enabled`} className='justify-between text-[13px] font-semibold text-foreground'>
            {t('启用')}
            <Switch id={`${idPrefix}-enabled`} checked={pack.supportState !== 'legacy_unsupported' && pack.enabled} disabled={locked || Boolean(pack.unavailableReason)} onCheckedChange={onEnabled} />
          </Label>
          {pack.unavailableReason ? <Alert>{t(pack.unavailableReason)}</Alert> : null}
          {!pack.unavailableReason && singleProvider?.overriddenBy ? <Alert>{t('已由其他插件接管，请到对应插件中管理。')}</Alert> : null}
          <PluginStartupSummary id={pack.id} status={startup} enabled={pack.enabled}
            running={(pack.host?.ready ?? pack.host?.running) && pack.entryPresent && !pack.updateRequired} error={pack.host?.lastError}
            disabled={locked} onDiagnostics={diagnostics} retry={onReload} t={t} />
          <div className='flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11.5px] text-muted-foreground'>
            <span>{signatureSummary}</span>
            <span aria-hidden='true'>·</span><span>{t('协议版本')} {pack.protocol}</span>
            {pack.installedAt ? <><span aria-hidden='true'>·</span>
              <span className='tabular-nums'>{t('安装于 {time}', { time: formatTime(pack.installedAt) })}</span></> : null}
          </div>
        </div>
        <div className='flex flex-col gap-2 px-3.5 py-3'>
          <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('版本')}</h3>
          <PluginUpdateDetails pack={pack} update={update} operation={operation} disabled={locked} checking={checking} onUpdate={onUpdate} onCheck={onCheck} onNotes={onNotes} />
        </div>
      </div>

      <PluginPackExtras pack={pack} disabled={locked} />
      <PluginFundingStrip funding={funding} onOpenExternal={openExternal} t={t} />

      {showProviders ? <DialogSection>
        <h3 className='m-0 flex items-baseline justify-between gap-3'>
          <span>{t('提供商启停')}</span>
          <span className='text-[11.5px] font-normal text-muted-foreground tabular-nums'>
            {pack.supportState === 'legacy_unsupported' ? 0 : pack.providers.filter(provider => provider.enabled && !provider.overriddenBy).length}/{pack.providers.length} {t('已启用')}
          </span>
        </h3>
        <p className='m-0'>{t('这个包提供的提供商（可单独停用某一家）')}</p>
        {pack.providers.length > 6 ? (
          <SearchInput
            value={search}
            placeholder={t('搜索提供商')}
            aria-label={t('搜索提供商')}
            onValueChange={setSearch}
          />
        ) : null}
        <div className='divide-y divide-hairline'>
          {providers.map(provider => <div key={provider.id} className='flex items-center justify-between gap-3 py-2 first:pt-0 last:pb-0'>
            <Label htmlFor={`${idPrefix}-${provider.id}`} className='min-w-0 flex-1 flex-wrap text-[12.5px] text-foreground'>
              <span className='break-words'>{t(provider.label)}</span>
              {provider.overriddenBy ? <Badge variant='secondary' shape='tag'
                title={t('已由其他插件接管，请到对应插件中管理。')}>{t('由其他插件接管')}</Badge>
                : provider.enabled && !provider.loaded ? <Badge variant='secondary' shape='tag'>{pluginPhaseLabel(startup, t)}</Badge> : null}
            </Label>
            <Switch id={`${idPrefix}-${provider.id}`} checked={pack.supportState !== 'legacy_unsupported' && provider.enabled && !provider.overriddenBy}
              disabled={locked || !pack.enabled || Boolean(pack.unavailableReason) || Boolean(provider.overriddenBy)}
              onCheckedChange={value => onProvider(provider, value)} />
          </div>)}
          {!providers.length ? <p className='m-0 py-3 text-center'>{t('没有匹配「{keyword}」的提供商', { keyword: search.trim() })}</p> : null}
        </div>
      </DialogSection> : null}
    </>} />
}
