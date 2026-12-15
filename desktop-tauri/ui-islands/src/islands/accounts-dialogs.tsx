/** 账号设置、分组设置与批量操作弹窗的状态宿主。 */

import { useSyncExternalStore } from 'react'
import { Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle, Spinner } from '@ui'
import { t } from '../i18n'
import { IslandErrorBoundary } from '../island-error-boundary'
import { closeDialog, getStore, subscribe } from './accounts-data'
import { BatchDialog } from './accounts-batch-dialog'
import { GroupSettingsDialog } from './accounts-group-settings'
import { AccountSettingsDialog } from './accounts-settings-dialog'
import { AccountWarmupDialogHost } from './accounts-warmup'
import { CodexResetCreditsDialogHost } from './accounts-codex-reset-credits'

export { AccountSettingsDialog } from './accounts-settings-dialog'
export { draftOfProxy, ProxyForm, readProxyDraft } from './accounts-proxy-form'
export type { ProxyDraft, ProxyPayload } from './accounts-proxy-form'

export function AccountsDialogs() {
  const store = useSyncExternalStore(subscribe, () => getStore())
  const dialogKey = store.dialog
    ? store.dialog.kind === 'settings' || store.dialog.kind === 'settings-loading'
      ? `${store.dialog.kind}:${store.dialog.id}`
      : store.dialog.kind === 'group'
        ? `group:${store.dialog.provider}`
        : `${store.dialog.kind}:${store.dialog.action}:${store.dialog.ids.join(',')}`
    : 'none'
  const dialogTitle = store.dialog
    ? store.dialog.kind === 'settings' || store.dialog.kind === 'settings-loading'
      ? t('账号设置')
      : store.dialog.kind === 'group'
        ? t('分组设置')
        : t('批量操作 · 已选 {count} 个账号', { count: store.dialog.ids.length })
    : undefined
  return (
    <>
      {store.dialog ? (
        <IslandErrorBoundary
          key={dialogKey}
          mode='dialog'
          scope='AccountsDialogs'
          title={dialogTitle}
          onDismiss={closeDialog}
        >
          {store.dialog.kind === 'settings-loading' ? (
            <Dialog open onOpenChange={open => { if (!open) closeDialog() }}>
              <DialogContent><DialogHeader><DialogTitle>{t('账号设置')}</DialogTitle></DialogHeader>
                <DialogBody><div className='flex items-center gap-2 text-subtle'><Spinner />{t('正在加载…')}</div></DialogBody>
              </DialogContent>
            </Dialog>
          ) : store.dialog.kind === 'settings' ? (
            <AccountSettingsDialog key={store.dialog.id} id={store.dialog.id} onClose={closeDialog} />
          ) : store.dialog.kind === 'batch-loading' ? (
            <Dialog open onOpenChange={open => { if (!open) closeDialog() }}>
              <DialogContent><DialogHeader><DialogTitle>{t('批量操作 · 已选 {count} 个账号', { count: store.dialog.ids.length })}</DialogTitle></DialogHeader>
                <DialogBody><div className='flex items-center gap-2 text-subtle'><Spinner />{t('正在加载…')}</div></DialogBody>
              </DialogContent>
            </Dialog>
          ) : store.dialog.kind === 'group' ? (
            <GroupSettingsDialog key={store.dialog.provider} provider={store.dialog.provider} allowBatch onClose={closeDialog} />
          ) : (
            <BatchDialog key={store.dialog.ids.join(',')} ids={store.dialog.ids} action={store.dialog.action}
              onClose={closeDialog} />
          )}
        </IslandErrorBoundary>
      ) : null}
      <AccountWarmupDialogHost />
      <CodexResetCreditsDialogHost />
    </>
  )
}
