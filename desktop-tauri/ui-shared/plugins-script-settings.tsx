import * as React from 'react'
import { Badge, Button, DialogSection, Input, Label, Switch } from '@ui'
import type { ScriptPackage, ScriptRecommendation } from './plugins'
import type { PluginTranslate } from './plugins-store'
import { PluginDetailsDialog, type PluginDetailsPane } from './plugins-details'
import { scriptPluginDescription, scriptPluginName, scriptSourceLabel } from './plugins-script-display'
import { requestPluginDiagnostics, usePluginLoadStatus } from './plugin-startup-view'
import { PluginDiagnosticsMenu, PluginStartupSummary } from './plugins-startup-summary'
import { pluginPhaseLabel } from './plugin-startup'
import { ScriptPluginOptions } from './plugins-script-options'
import { ScriptRepository, type PluginOpenExternal } from './plugins-script-catalog'

export function ScriptPluginSettings({ pack, recommended, disabled, error, initialPane, onClose, onEnabled, onProvider,
  onReinstall, onRemove, icon, t, request, refresh, onOpenExternal }: {
  pack: ScriptPackage
  icon?: string | null
  recommended: ScriptRecommendation[]
  disabled: boolean
  error?: string
  initialPane?: PluginDetailsPane
  onClose: () => void
  onEnabled: (enabled: boolean) => void
  onProvider: (id: string, enabled: boolean) => void
  onReinstall: () => void
  onRemove: () => void
  t: PluginTranslate
  request: (path: string, body: Record<string, unknown>) => Promise<unknown>
  refresh: () => Promise<void>
  onOpenExternal?: PluginOpenExternal
}) {
  const startup = usePluginLoadStatus(pack.id, pack.startup)
  const [search, setSearch] = React.useState('')
  const prefix = React.useId()
  const showProviders = pack.providers.length > 1
  const keyword = search.trim().toLocaleLowerCase()
  const providers = pack.providers.filter(provider => !keyword
    || `${t(provider.label)} ${provider.id}`.toLocaleLowerCase().includes(keyword))
  const name = scriptPluginName(pack, recommended, t)
  const diagnostics = () => { onClose(); requestPluginDiagnostics(pack.id) }

  return <PluginDetailsDialog name={name} version={pack.version} sourceLabel={scriptSourceLabel(pack, t)} icon={icon}
    downloads={pack.downloads}
    description={scriptPluginDescription(pack, recommended, t)} initialPane={initialPane ?? 'settings'} onClose={onClose} t={t}
    metadata={<ScriptRepository item={pack} onOpenExternal={onOpenExternal} t={t} />}
    more={<PluginDiagnosticsMenu onDiagnostics={diagnostics} t={t} />}
    settingsActions={<Button variant='destructive' size='sm' disabled={disabled} onClick={onRemove}>{t('卸载插件')}</Button>}
    settings={<>
      {/* 合并运行状态与版本信息为统一的平面分组 */}
      <div className='shrink-0 divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface-inset'>
        <div className='flex flex-col gap-2 px-3.5 py-3'>
          <Label htmlFor={`${prefix}-enabled`} className='justify-between text-[13px] font-semibold text-foreground'>
            {t('启用')}<Switch id={`${prefix}-enabled`} checked={pack.enabled} disabled={disabled} onCheckedChange={onEnabled} />
          </Label>
          <PluginStartupSummary id={pack.id} status={startup} enabled={pack.enabled} running={pack.running} error={pack.error}
            disabled={disabled} script onDiagnostics={diagnostics} t={t}
            retry={async () => { await request('/api/plugins/scripts/change', { id: pack.id, action: 'reload' }); await refresh() }} />
          <p className='m-0 text-[11.5px] leading-relaxed text-muted-foreground'>{t('更新或启停会等待共享宿主内的请求结束；账号数据始终由网关统一保存。')}</p>
        </div>

        <div className='flex flex-col gap-2 px-3.5 py-3'>
          <div className='flex flex-wrap items-center justify-between gap-3'>
            <div className='min-w-0 flex-1'>
              <div className='flex flex-wrap items-center gap-2'>
                <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('版本')}</h3>
                <span className='text-[12px] text-muted-foreground tabular-nums'>v{pack.version}</span>
              </div>
              <div className='mt-0.5 break-all font-mono text-[11.5px] text-muted-foreground'>{pack.name}</div>
            </div>
            {pack.source?.kind !== 'uploaded' ? (
              <Button variant='outline' size='sm' disabled={disabled} onClick={onReinstall}>{t('更新／重装')}</Button>
            ) : null}
          </div>
          {pack.installedAt ? <div className='text-[11.5px] text-muted-foreground tabular-nums'>
            {t('安装于 {time}', { time: new Date(pack.installedAt).toLocaleString() })}
          </div> : null}
          {pack.source?.kind === 'github' ? <p className='m-0 break-all text-[11.5px] text-muted-foreground'>
            GitHub · {pack.source.repository} · {pack.source.ref || t('默认分支')} · <span className='font-mono'>{pack.source.commit.slice(0, 12)}</span>
          </p> : null}
          {pack.source?.kind === 'magpie' ? <p className='m-0 break-all text-[11.5px] text-muted-foreground'>{t('Magpie 社区分发源')} · SHA-512</p> : null}
          {pack.source?.kind === 'uploaded' ? <p className='m-0 break-all text-[11.5px] text-muted-foreground'>
            {t('本地上传')} · <span className='font-mono'>{pack.source.filename}</span>
          </p> : null}
          {pack.source?.kind === 'local' ? <p className='m-0 break-all text-[11.5px] text-muted-foreground'>
            {t('本机路径')} · <span className='font-mono'>{pack.source.path}</span>
          </p> : null}
        </div>
      </div>

      {showProviders ? <DialogSection>
        <h3 className='m-0 flex items-baseline justify-between gap-3'>
          <span>{t('提供商启停')}</span>
          <span className='text-[11.5px] font-normal text-muted-foreground tabular-nums'>
            {pack.providers.filter(provider => provider.enabled).length}/{pack.providers.length} {t('已启用')}
          </span>
        </h3>
        <p className='m-0'>{t('这个包提供的提供商（可单独停用某一家）')}</p>
        {pack.providers.length > 6 ? <Input type='search' value={search} placeholder={t('搜索提供商')} aria-label={t('搜索提供商')}
          onChange={event => setSearch(event.currentTarget.value)} /> : null}
        <div className='divide-y divide-hairline'>
          {providers.map(provider => <div key={provider.id} className='flex items-center justify-between gap-3 py-2 first:pt-0 last:pb-0'>
            <Label htmlFor={`${prefix}-${provider.id}`} className='min-w-0 flex-1 flex-wrap text-[12.5px] text-foreground'>
              <span className='break-words'>{t(provider.label)}</span>
              {provider.enabled && !provider.loaded ? <Badge variant='secondary' shape='tag'>{pluginPhaseLabel(startup, t)}</Badge> : null}
            </Label>
            <Switch id={`${prefix}-${provider.id}`} checked={provider.enabled} disabled={disabled || !pack.enabled}
              onCheckedChange={enabled => onProvider(provider.id, enabled)} />
          </div>)}
          {!providers.length ? <p className='m-0 py-3 text-center'>{t('没有匹配「{keyword}」的提供商', { keyword: search.trim() })}</p> : null}
        </div>
      </DialogSection> : null}
      <ScriptPluginOptions pack={pack} disabled={disabled} request={request} refresh={refresh} t={t} />
      {error ? <p role='alert' className='m-0 break-words text-[12px] text-destructive'>{error}</p> : null}
    </>} />
}
