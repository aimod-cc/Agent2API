import * as React from 'react'
import { api, errorMessage, toast } from './plugins-shared'
import type { PluginOperation, StorePlugin, ThirdPartyConfirmResult, ThirdPartyPrepareResult } from './plugins-types'
import { ThirdPartyInstallPreviewDialog } from '../../../ui-shared/plugins-third-party-dialog'
import type { ThirdPartyPrepareInput } from '../../../ui-shared/plugins-store'
import { openExternal } from './update-shared'
import { t } from '../i18n'

type PreviewState = {
  open: boolean
  loading: boolean
  submitting: boolean
  error: string
  data: ThirdPartyPrepareResult | null
}

const EMPTY_PREVIEW: PreviewState = {
  open: false,
  loading: false,
  submitting: false,
  error: '',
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
  onCollectorInstalled?: () => Promise<void> | void
}) {
  const [preview, setPreview] = React.useState<PreviewState>(EMPTY_PREVIEW)

  const prepare = React.useCallback((body: ThirdPartyPrepareInput | Record<string, unknown>): void => {
    setPreview({ open: true, loading: true, submitting: false, error: '', data: null })
    void api<ThirdPartyPrepareResult>('POST', '/api/plugins/third-party/prepare', body)
      .then(data => {
        if (mounted.current) setPreview({ open: true, loading: false, submitting: false, error: '', data })
      })
      .catch(cause => {
        if (mounted.current) setPreview({ open: true, loading: false, submitting: false, error: errorMessage(cause), data: null })
      })
  }, [mounted])

  const confirm = React.useCallback((): void => {
    const current = preview.data
    if (!current || preview.submitting) return
    const isUpdate = Boolean(current.pack.previousVersion)
    setPreview(previous => ({ ...previous, submitting: true, error: '' }))
    void api<ThirdPartyConfirmResult>('POST', '/api/plugins/third-party/confirm', {
      token: current.token,
      sha256: current.pack.sha256,
    })
      .then(async result => {
        if (!mounted.current) return
        if (result.kind === 'local_collector') {
          await onCollectorInstalled?.()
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
  }, [mounted, preview.data, preview.submitting, onStarted, onCollectorInstalled, onTaskPluginInstalled])

  const installStoreItem = React.useCallback((item: StorePlugin): boolean => {
    if (item.sourceKind === 'community_wasm') {
      prepare({ sourceKind: 'community_wasm', id: item.id })
      return true
    }
    if (item.sourceKind === 'custom_source' && item.sourceId) {
      prepare({ sourceKind: 'custom_source', id: item.id, sourceId: item.sourceId })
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
