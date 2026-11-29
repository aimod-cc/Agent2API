import * as React from 'react'
import { api, errorMessage } from './plugins-shared'
import type { PluginOperation, PluginsPayload, StorePlugin, ThirdPartyPrepareResult } from './plugins-types'
import { GithubWasmInstallDialog } from './plugins-github-install'
import { ThirdPartyInstallPreviewDialog } from '../../../ui-shared/plugins-third-party-dialog'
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
  setPayload,
}: {
  mounted: React.MutableRefObject<boolean>
  setPayload: React.Dispatch<React.SetStateAction<PluginsPayload | null>>
}) {
  const [githubInstallOpen, setGithubInstallOpen] = React.useState(false)
  const [preview, setPreview] = React.useState<PreviewState>(EMPTY_PREVIEW)

  const prepare = React.useCallback((body: Record<string, unknown>): void => {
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
    setPreview(previous => ({ ...previous, submitting: true, error: '' }))
    void api<{ operation: PluginOperation }>('POST', '/api/plugins/third-party/confirm', {
      token: current.token,
      sha256: current.pack.sha256,
    })
      .then(result => {
        if (!mounted.current) return
        setPayload(previous => previous ? {
          ...previous,
          operations: [...(previous.operations || []).filter(item => item.id !== result.operation.id), result.operation],
        } : previous)
        setPreview(EMPTY_PREVIEW)
      })
      .catch(cause => {
        if (mounted.current) setPreview(previous => ({ ...previous, submitting: false, error: errorMessage(cause) }))
      })
  }, [mounted, preview.data, preview.submitting, setPayload])

  const openGithubInstall = React.useCallback(() => setGithubInstallOpen(true), [])
  const submitGithubInstall = React.useCallback((repository: string) => {
    setGithubInstallOpen(false)
    prepare({ sourceKind: 'github_repo', repository })
  }, [prepare])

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

  const dialogs = <>
    <GithubWasmInstallDialog
      open={githubInstallOpen}
      busy={preview.loading || preview.submitting}
      onClose={() => setGithubInstallOpen(false)}
      onSubmit={submitGithubInstall}
    />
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
  </>

  return { prepare, openGithubInstall, installStoreItem, dialogs }
}
