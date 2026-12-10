import * as React from 'react'
import {
  Alert, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogFooter,
  DialogHeader, DialogTitle, Spinner,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import {
  deleteCustomMcp, deleteCustomSkill, isDesktopShell, isRemoteDesktopShell, serviceDisplayName,
  uninstallMcp, uninstallSkill, type InstallOutcome, type ToolInstallScope, type ToolService,
} from './tools-data'

export function ToolDeleteDialog({
  service,
  scope = 'server',
  installedCount,
  installedClients = [],
  onClose,
  onDeleted,
}: {
  service: ToolService
  scope?: ToolInstallScope
  installedCount: number
  installedClients?: string[]
  onClose: () => void
  onDeleted: () => void
}) {
  const desktop = isDesktopShell()
  const remoteMode = isRemoteDesktopShell()
  const isClientLocal = remoteMode && scope === 'client'
  const [alsoUninstall, setAlsoUninstall] = React.useState(desktop && installedCount > 0)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')

  const label = serviceDisplayName(service)
  const isSkill = service.protocol === 'skill'

  const confirmDelete = async () => {
    setBusy(true); setError('')
    try {
      let uninstallResults: InstallOutcome[] = []
      if (desktop && alsoUninstall && isClientLocal && installedClients.length > 0) {
        const res = isSkill
          ? await uninstallSkill({ service_id: service.id, package_name: service.package_name, clients: installedClients }, 'client')
          : await uninstallMcp({ service_id: service.id, package_name: service.package_name, clients: installedClients }, 'client')
        uninstallResults = res.results || []
      }
      const serverUninstall = desktop && alsoUninstall && !isClientLocal
      const result = isSkill
        ? await deleteCustomSkill(service.id, serverUninstall)
        : await deleteCustomMcp(service.id, serverUninstall)
      const combined = [...uninstallResults, ...(result.uninstall_results || [])]
      const failed = combined.filter(item => !item.ok)
      if (failed.length) {
        toast(t('已删除，但部分客户端移除失败'), 'warn')
      } else {
        toast(isSkill ? t('自定义 Skill 已删除') : t('自定义 MCP 已删除'), 'ok')
      }
      onDeleted()
      onClose()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setBusy(false)
    }
  }

  const checkboxLabel = remoteMode
    ? (isClientLocal
      ? t('同时从当前电脑已接入的 {count} 个客户端中移除此配置', { count: installedCount })
      : t('同时从远程服务器已接入的 {count} 个客户端中移除此配置', { count: installedCount }))
    : t('同时从已接入的 {count} 个本机客户端中移除此配置', { count: installedCount })

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy) details.cancel(); else onClose() } }}>
    <DialogContent className='max-w-md'>
      <DialogHeader>
        <DialogTitle>{isSkill ? t('删除自定义 Skill') : t('删除自定义 MCP')}</DialogTitle>
      </DialogHeader>
      <DialogBody className='flex flex-col gap-3'>
        <p className='text-sm'>
          {t('确定要删除「{name}」吗？删除后将从 Agent2API 列表中移除且无法撤销。', { name: label })}
        </p>
        {desktop && installedCount > 0 && <label className='flex cursor-pointer items-start gap-2 rounded-md border border-border p-2.5 text-xs'>
          <Checkbox checked={alsoUninstall} onCheckedChange={checked => setAlsoUninstall(checked === true)} />
          <span>{checkboxLabel}</span>
        </label>}
        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
        <Button variant='destructive' disabled={busy} onClick={() => void confirmDelete()}>
          {busy ? <Spinner /> : null}{t('确认删除')}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
}
