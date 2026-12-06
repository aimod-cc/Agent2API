import * as React from 'react'
import { api, errorMessage, toast } from './plugins-shared'
import type { PluginOperation, StorePlugin, ThirdPartyConfirmResult, ThirdPartyPrepareResult } from './plugins-types'
import { ThirdPartyInstallPreviewDialog } from '../../../ui-shared/plugins-third-party-dialog'
import type { ThirdPartyPrepareInput } from '../../../ui-shared/plugins-store'
import { openExternal } from './update-shared'
import { t } from '../i18n'

export type ThirdPartyInstallScope = 'server' | 'client'

type PreviewState = {
  open: boolean
  loading: boolean
  submitting: boolean
  error: string
  scope: ThirdPartyInstallScope
  data: ThirdPartyPrepareResult | null
}

const EMPTY_PREVIEW: PreviewState = {
  open: false,
  loading: false,
  submitting: false,
  error: '',
  scope: 'server',
  data: null,
}

export function useThirdPartyWasmController({
  mounted,
  onStarted,
  onTaskPluginInstalled,
  onCollectorInstalled,
}: {
  mounted: React.MutableRefObject<boolean>
  onStarted?: (operation: PluginOperation) => void
  onTaskPluginInstalled?: () => Promise<void> | void
  onCollectorInstalled?: (scope: ThirdPartyInstallScope) => Promise<void> | void
}) {
  const [preview, setPreview] = React.useState<PreviewState>(EMPTY_PREVIEW)

  const prepare = React.useCallback((
    body: ThirdPartyPrepareInput | Record<string, unknown>,
    scope: ThirdPartyInstallScope = 'server',
  ): void => {
    const base = scope === 'client' ? '/api/client-collectors/third-party' : '/api/plugins/third-party'
    setPreview({ open: true, loading: true, submitting: false, error: '', scope, data: null })
    void api<ThirdPartyPrepareResult>('POST', `${base}/prepare`, body)
      .then(data => {
        if (mounted.current) setPreview({ open: true, loading: false, submitting: false, error: '', scope, data })
      })
      .catch(cause => {
        if (mounted.current) setPreview({ open: true, loading: false, submitting: false, error: errorMessage(cause), scope, data: null })
      })
  }, [mounted])

  const confirm = React.useCallback((): void => {
    const current = preview.data
    if (!current || preview.submitting) return
    const scope = preview.scope
    const base = scope === 'client' ? '/api/client-collectors/third-party' : '/api/plugins/third-party'
    const isUpdate = Boolean(current.pack.previousVersion)
    setPreview(previous => ({ ...previous, submitting: true, error: '' }))
    void api<ThirdPartyConfirmResult>('POST', `${base}/confirm`, {
      token: current.token,
      sha256: current.pack.sha256,
    })
      .then(async result => {
        if (!mounted.current) return
        if (result.kind === 'local_collector') {
          await onCollectorInstalled?.(scope)
          if (mounted.current) {
            toast(isUpdate ? t('本机采集插件已更新') : t('本机采集插件安装成功'), 'ok')
          }
        } else if (result.kind === 'task_script') {
          await onTaskPluginInstalled?.()
          if (mounted.current) {
            toast(isUpdate ? t('定时任务插件已更新') : t('定时任务插件已安装'), 'ok')
          }
        } else {
          onStarted?.(result.operation)
        }
        if (mounted.current) setPreview(EMPTY_PREVIEW)
      })
      .catch(cause => {
        if (mounted.current) setPreview(previous => ({ ...previous, submitting: false, error: errorMessage(cause) }))
      })
  }, [mounted, preview.data, preview.submitting, preview.scope, onStarted, onCollectorInstalled, onTaskPluginInstalled])

  const installStoreItem = React.useCallback((item: StorePlugin): boolean => {
    if (item.sourceKind === 'community_wasm') {
      prepare({ sourceKind: 'community_wasm', id: item.id }, 'server')
      return true
    }
    if (item.sourceKind === 'custom_source' && item.sourceId) {
      prepare({ sourceKind: 'custom_source', id: item.id, sourceId: item.sourceId }, 'server')
      return true
    }
    return false
  }, [prepare])

  const dialogs = (
    <ThirdPartyInstallPreviewDialog
      open={preview.open}
      loading={preview.loading}
      submitting={preview.submitting}
      error={preview.error}
      preview={preview.data}
      onConfirm={confirm}
      onClose={() => setPreview(EMPTY_PREVIEW)}
      onOpenExternal={openExternal}
      t={t}
    />
  )

  return { prepare, installStoreItem, dialogs }
}
