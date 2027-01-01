import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
} from '@ui'
import { PluginNotesDialog, type PluginNotes } from './plugins-notes'
import { PluginPackSettingsDialog } from './plugins-pack-settings'
import { PluginSettingsDialog, type PluginSettingsPaneId } from './plugins-settings'
import { PluginInstallHistory, storeSourceLabel } from './plugins-cards'
import { api, bridge, errorMessage, openAppUpdate, pluginDescription, pluginName } from './plugins-shared'
import { UnifiedPluginInstallDialog, type PluginFileInstallModel, type UnifiedInstallTab } from './plugins-file-install'
import type { UnifiedInstallTarget } from '../../../ui-shared/plugins-unified-install'
import {
  PluginDetailsDialog, PluginFundingStrip, PluginOriginsList, resolvePluginFunding, type PluginDetailsPane,
} from '../../../ui-shared/plugins-details'
import { PluginInstallButton } from '../../../ui-shared/plugins-store'
import { PluginBatchDialog } from '../../../ui-shared/plugins-batch-view'
import { PluginMissingDialog } from '../../../ui-shared/plugins-missing'
import { PluginStartupDialog } from '../../../ui-shared/plugin-startup-view'
import { waitScriptOperation, type PluginBatchModel, type PluginRequest } from '../../../ui-shared/plugins-batch-runner'
import { refreshPluginStartup } from '../../../ui-shared/plugin-startup'
import type { PluginAliasBinding, PluginBatchItem } from '../../../ui-shared/plugins-batch-items'
import type { HiddenAccountProvider, ScriptOperation } from '../../../ui-shared/plugins'
import type { PackSummary, PluginMutation, PluginOperation, PluginUpdate, PluginsPayload, StorePlugin } from './plugins-types'
import { PluginDiagnostics } from './plugins-page-tools'
import { openExternal } from './update-shared'
import { resolvePluginIconSrc } from '../../../ui-shared/provider-icons'
import { t } from '../i18n'

type MissingPluginsState = {
  required: PluginBatchItem[]
  bindable: PluginAliasBinding[]
  unresolved: HiddenAccountProvider[]
}

export function PluginsPageDialogs({
  payload,
  packs,
  operations,
  updatesById,
  storeById,
  locked,
  checking,
  maxPackBytes,
  maxScriptPackBytes,
  onPickLocalFolder,
  fileInstall,
  installTab,
  installTabRequest,
  installTarget,
  onInstallTargetChange,
  remoteServerName,
  installRequest,
  onStartedThirdParty,
  onTaskPluginInstalled,
  onCollectorInstalled,
  batch,
  missing,
  missingOpen,
  onCloseMissing,
  settingsOpen,
  settingsInitialPane,
  onCloseSettings,
  onCheck,
  onOpenRemoteInstall,
  onOpenBunSettings,
  diagnosticsOpen,
  onCloseDiagnostics,
  startupId,
  onCloseStartup,
  detailsItem,
  detailsInstallable,
  onCloseDetails,
  onInstallStore,
  settingsPack,
  settingsOperation,
  detailsPane,
  onClosePackSettings,
  onMutation,
  onUpdatePack,
  notes,
  onSetNotes,
  confirmRemove,
  onSetConfirmRemove,
  scriptDialogs,
  thirdPartyDialogs,
  resolveIcon,
  onForceLoad,
  onSynchronize,
  onSetPayload,
  onUpdateRevision,
}: {
  payload: PluginsPayload | null
  packs: PackSummary[]
  operations: PluginOperation[]
  updatesById: Map<string, PluginUpdate>
  storeById: Map<string, StorePlugin>
  locked: boolean
  checking: boolean
  maxPackBytes: number
  maxScriptPackBytes?: number
  onPickLocalFolder?: (currentPath?: string) => Promise<string | null>
  fileInstall: PluginFileInstallModel
  installTab: UnifiedInstallTab
  installTabRequest: number
  installTarget?: UnifiedInstallTarget
  onInstallTargetChange?: (next: UnifiedInstallTarget) => void
  remoteServerName?: string
  installRequest?: PluginRequest
  onStartedThirdParty: (operation: PluginOperation) => void
  onTaskPluginInstalled: () => Promise<void> | void
  onCollectorInstalled: () => Promise<void> | void
  batch: PluginBatchModel
  missing: MissingPluginsState
  missingOpen: boolean
  onCloseMissing: () => void
  settingsOpen: boolean
  settingsInitialPane: PluginSettingsPaneId
  onCloseSettings: () => void
  onCheck: () => Promise<void>
  onOpenRemoteInstall: () => void
  onOpenBunSettings?: () => void
  diagnosticsOpen: boolean
  onCloseDiagnostics: () => void
  startupId: string | null
  onCloseStartup: () => void
  detailsItem: StorePlugin | null
  detailsInstallable: boolean
  onCloseDetails: () => void
  onInstallStore: (item: StorePlugin) => void
  settingsPack: PackSummary | undefined
  settingsOperation: PluginOperation | undefined
  detailsPane: PluginDetailsPane
  onClosePackSettings: () => void
  onMutation: (key: string, path: string, body: unknown) => Promise<void>
  onUpdatePack: (id: string) => void
  notes: PluginNotes | null
  onSetNotes: (next: PluginNotes | null) => void
  confirmRemove: PackSummary | null
  onSetConfirmRemove: (next: PackSummary | null) => void
  scriptDialogs: React.ReactNode
  thirdPartyDialogs: React.ReactNode
  resolveIcon: (path: string) => string
  onForceLoad: () => Promise<void>
  onSynchronize: (result: PluginMutation) => Promise<void>
  onSetPayload: React.Dispatch<React.SetStateAction<PluginsPayload | null>>
  onUpdateRevision: (revision: string) => void
}) {
  return <>
    {scriptDialogs}
    <UnifiedPluginInstallDialog
      fileModel={fileInstall}
      initialTab={installTab}
      tabRequest={installTabRequest}
      installTarget={installTarget}
      onInstallTargetChange={onInstallTargetChange}
      remoteServerName={remoteServerName}
      maxPackBytes={maxPackBytes}
      maxScriptPackBytes={maxScriptPackBytes}
      onPickLocalFolder={onPickLocalFolder}
      request={installRequest || api}
      scripts={installTarget === 'client' ? null : payload?.scripts}
      disabled={locked}
      onStartedThirdParty={onStartedThirdParty}
      onTaskPluginInstalled={onTaskPluginInstalled}
      onCollectorInstalled={onCollectorInstalled}
      onRefresh={onForceLoad}
      onSourceAdded={onCheck}
      onOpenScheduledTasks={() => { fileInstall.close(); bridge().wbApp?.showPage?.('scheduled') }}
      onOpenLocalDirect={() => {
        fileInstall.close()
        bridge().wbApp?.showPage?.('agent')
        window.wbAgentPanel?.openLocalDirect?.(installTarget === 'client' ? 'client' : 'server')
      }}
      onOpenExternal={openExternal}
      t={t}
    />
    <PluginBatchDialog model={batch} disabled={locked} t={t} />
    {missingOpen ? (
      <PluginMissingDialog
        required={missing.required}
        bindable={missing.bindable}
        unresolved={missing.unresolved}
        disabled={locked}
        t={t}
        onClose={onCloseMissing}
        onInstall={items => { onCloseMissing(); void batch.execute('install', items) }}
        onBindAlias={async ({ packageId, original, alias }) => {
          const response = await api<{ operation?: ScriptOperation }>('POST', '/api/plugins/scripts/change', {
            id: packageId, action: 'bind_alias', original, alias,
          })
          if (response?.operation) {
            const finalOp = await waitScriptOperation(response.operation, api as PluginRequest, t)
            if (finalOp.error || finalOp.stage === 'failed') throw new Error(finalOp.error || t('插件操作失败'))
          }
          refreshPluginStartup()
          const next = await api<PluginsPayload>('GET', '/api/plugins?scope=installed&icons=url')
          onUpdateRevision(typeof next.revision === 'string' ? next.revision : '')
          onSetPayload(next)
          await onSynchronize(next)
          await onForceLoad()
        }}
      />
    ) : null}
    <PluginSettingsDialog
      open={settingsOpen}
      initialPane={settingsInitialPane}
      onClose={onCloseSettings}
      onChanged={onCheck}
      onRuntimeChanged={onForceLoad}
      onInstallGithub={onOpenRemoteInstall}
    />
    {thirdPartyDialogs}
    <PluginDiagnostics
      open={diagnosticsOpen}
      payload={payload}
      onClose={onCloseDiagnostics}
      onConfigureBun={onOpenBunSettings}
    />
    {startupId ? (
      <PluginStartupDialog
        id={startupId}
        name={packs.find(pack => pack.id === startupId)?.name || payload?.scripts?.packages.find(pack => pack.id === startupId)?.name || startupId}
        status={packs.find(pack => pack.id === startupId)?.startup || payload?.scripts?.packages.find(pack => pack.id === startupId)?.startup}
        script={startupId.startsWith('script-')}
        t={t}
        onClose={onCloseStartup}
        retry={async () => {
          if (startupId.startsWith('script-')) await api('POST', '/api/plugins/scripts/change', { id: startupId, action: 'reload' })
          else await api('POST', '/api/plugins/reload', { id: startupId })
          refreshPluginStartup()
          await onForceLoad()
        }}
      />
    ) : null}
    {detailsItem ? (
      <PluginDetailsDialog
        name={pluginName(detailsItem.id, detailsItem.name)}
        description={pluginDescription(detailsItem.id, detailsItem.description)}
        version={detailsItem.version}
        sourceLabel={storeSourceLabel(detailsItem)}
        downloads={detailsItem.downloads}
        icon={resolvePluginIconSrc(detailsItem.icon, resolveIcon)}
        artwork={detailsItem.id === 'agent2api-web-providers' ? 'web' : 'providers'}
        t={t}
        onClose={onCloseDetails}
        metadata={<div className='flex flex-col gap-2 text-xs'>
          {detailsItem.repository ? (
            <div className='text-muted-foreground'>
              {t('开源仓库')}：
              {detailsItem.homepage ? (
                <button
                  type='button'
                  className='cursor-pointer border-0 bg-transparent p-0 font-mono text-xs text-primary underline-offset-2 hover:underline'
                  onClick={() => openExternal(detailsItem.homepage!)}
                >
                  {detailsItem.repository}
                </button>
              ) : <span className='font-mono text-foreground'>{detailsItem.repository}</span>}
            </div>
          ) : null}
          {detailsItem.origins && detailsItem.origins.length > 0 ? (
            <PluginOriginsList origins={detailsItem.origins} t={t} />
          ) : null}
          {detailsItem.upgradeAppRequired === true || detailsItem.hostCompatible === false ? (
            <div className='flex flex-wrap items-center gap-2 text-warning'>
              <Badge variant='warning' shape='tag'>{t('需升级主程序')}</Badge>
              <span>{detailsItem.compatibilityReason || t('当前软件版本过低，请先升级主程序')}</span>
            </div>
          ) : detailsItem.error ? <div className='text-warning'>{errorMessage(detailsItem.reason)}</div>
            : detailsItem.version && !detailsInstallable ? <p className='m-0 text-warning'>{t('当前平台暂无包')}</p> : null}
        </div>}
        settings={(() => {
          const historyOp = operations.find(operation => operation.id === detailsItem.id)
          const notePreview = (detailsItem.notes || '').trim()
          const showHistory = Boolean(historyOp && !historyOp.active && (historyOp.done || historyOp.stage === 'failed' || historyOp.error || historyOp.hostError))
          const funding = resolvePluginFunding(detailsItem.funding, null, detailsItem.fundingHidden)
          if (!notePreview && !showHistory && !funding.length) return undefined
          return (
            <>
              {notePreview || showHistory ? (
                <div className='shrink-0 divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface-inset'>
                  {notePreview ? (
                    <div className='flex flex-col gap-1.5 px-3.5 py-3'>
                      <div className='text-[13px] font-semibold text-foreground'>
                        {detailsItem.version ? `v${detailsItem.version} · ${t('更新日志')}` : t('更新日志')}
                      </div>
                      <p className='m-0 line-clamp-6 whitespace-pre-wrap break-words text-[12px] leading-relaxed text-subtle'>
                        {notePreview}
                      </p>
                    </div>
                  ) : null}
                  {showHistory ? (
                    <div className='px-3.5 py-3'>
                      <PluginInstallHistory operation={historyOp} />
                    </div>
                  ) : null}
                </div>
              ) : null}
              <PluginFundingStrip funding={funding} onOpenExternal={openExternal} t={t} />
            </>
          )
        })()}
        aboutActions={detailsItem.version ? (
          <Button variant='link' size='sm' onClick={() => {
            onCloseDetails()
            onSetNotes({
              name: pluginName(detailsItem.id, detailsItem.name),
              version: detailsItem.version || '',
              notes: detailsItem.notes,
              page: detailsItem.page,
              prerelease: detailsItem.prerelease,
            })
          }}>{t('更新日志')}</Button>
        ) : null}
        primaryAction={detailsItem.upgradeAppRequired === true || detailsItem.hostCompatible === false ? (
          <Button onClick={() => { onCloseDetails(); openAppUpdate() }}>{t('升级主程序')}</Button>
        ) : (
          <PluginInstallButton
            t={t}
            disabled={locked || !detailsInstallable || operations.some(item => item.id === detailsItem.id && item.active)}
            onClick={() => { onCloseDetails(); onInstallStore(detailsItem) }}
          />
        )}
      />
    ) : null}
    {settingsPack ? (
      <PluginPackSettingsDialog
        key={settingsPack.id}
        pack={settingsPack}
        initialPane={detailsPane}
        store={storeById.get(settingsPack.id)}
        update={updatesById.get(settingsPack.id)}
        operation={settingsOperation}
        disabled={locked || settingsOperation?.active === true}
        checking={checking}
        resolveIcon={resolveIcon}
        onClose={onClosePackSettings}
        onEnabled={enabled => void onMutation(`enable:${settingsPack.id}`, '/api/plugins/enable', { id: settingsPack.id, enabled })}
        onProvider={(provider, enabled) => void onMutation(`provider:${provider.id}`, '/api/plugins/provider', {
          id: settingsPack.id, provider: provider.id, enabled,
        })}
        onUpdate={() => onUpdatePack(settingsPack.id)}
        onCheck={() => { void onCheck() }}
        onReload={async () => { await api('POST', '/api/plugins/reload', { id: settingsPack.id }); await onForceLoad() }}
        onNotes={() => {
          const update = updatesById.get(settingsPack.id)
          onClosePackSettings()
          onSetNotes({
            name: pluginName(settingsPack.id, settingsPack.name),
            version: update?.latest || settingsPack.version,
            notes: update?.notes,
            page: update?.page,
            prerelease: update?.prerelease,
          })
        }}
        onRemove={() => { onSetConfirmRemove(settingsPack); onClosePackSettings() }}
      />
    ) : null}
    <PluginNotesDialog value={notes} onClose={() => onSetNotes(null)} />
    <Dialog open={confirmRemove !== null} onOpenChange={next => { if (!next) onSetConfirmRemove(null) }}>
      <DialogContent className='text-foreground'>
        <DialogHeader><DialogTitle>{t('卸载插件包')}</DialogTitle></DialogHeader>
        <DialogBody><p className='text-[13px]'>
          {t('确定卸载「{name}」吗？卸载后这个包里的提供商将无法转发，也无法添加账号。账号数据本身不会被删除，重新安装后可以继续使用。', {
            name: confirmRemove ? pluginName(confirmRemove.id, confirmRemove.name) : '',
          })}
        </p></DialogBody>
        <DialogFooter>
          <span className='flex-1' /><Button variant='outline' onClick={() => onSetConfirmRemove(null)}>{t('取消')}</Button>
          <Button variant='destructive' disabled={locked} onClick={() => {
            const pack = confirmRemove
            onSetConfirmRemove(null)
            if (pack) void onMutation(`remove:${pack.id}`, '/api/plugins/uninstall', { id: pack.id })
          }}>{t('卸载')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  </>
}
