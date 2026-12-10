import * as React from 'react'
import { Alert, Button } from '@ui'
import { PluginDesktopLaunchDialog } from '../../../ui-shared/plugin-desktop-launch-dialog'
import { launchMessage, readLaunchHostStatus, readLaunchRecoveries, type LaunchClient, type LaunchPendingRecovery, type LaunchPlatform, type LaunchTarget } from '../../../ui-shared/plugin-desktop-launch'
import { t } from '../i18n'
import { shared } from './accounts-shared'
import { api } from './plugins-shared'

type NativeWindow = {
  wbServerConnection?: string
  __TAURI_INTERNALS__?: { invoke?: unknown }
  workbuddyDesktop?: { platform?: string; pickDesktopClient?: (path?: string) => Promise<{ canceled: boolean; path?: string }> }
}

type PendingItem = LaunchPendingRecovery & { target: LaunchTarget; platform: LaunchPlatform }

export function DesktopLaunchRecovery() {
  const [rows, setRows] = React.useState<PendingItem[]>([])
  const [selected, setSelected] = React.useState<PendingItem | null>(null)
  const [error, setError] = React.useState('')
  const alive = React.useRef(false)
  const native = window as unknown as NativeWindow
  const remoteMode = Boolean(native.wbServerConnection)
  const localPlatform = native.workbuddyDesktop?.platform
  const hasTauri = Boolean(native.__TAURI_INTERNALS__?.invoke)
  const localEnabled = hasTauri && (localPlatform === 'windows' || localPlatform === 'linux')
  const remoteHost = remoteMode ? readLaunchHostStatus(shared().wbApp?.getState?.()?.desktopLaunchHost) : null
  const remoteEnabled = Boolean(hasTauri && remoteMode && remoteHost?.supported && (remoteHost.platform === 'windows' || remoteHost.platform === 'linux'))
  const enabled = localEnabled || remoteEnabled
  const load = React.useCallback(async () => {
    if (!enabled) return
    const nextRows: PendingItem[] = []
    const errors: string[] = []
    if (localEnabled) {
      try {
        const result = await api<{ pending: LaunchPendingRecovery[] }>('GET', '/api/plugins/desktop-launch/pending', undefined, { retry: 'never' })
        const platform: LaunchPlatform = localPlatform === 'linux' ? 'linux' : 'windows'
        nextRows.push(...readLaunchRecoveries(result).map(row => ({ ...row, target: 'local' as const, platform })))
      } catch (failure) {
        errors.push(failure instanceof Error ? failure.message : String(failure))
      }
    }
    if (remoteEnabled && remoteHost) {
      try {
        const result = await api<{ pending: LaunchPendingRecovery[] }>('GET', '/api/plugins/remote-desktop-launch/pending', undefined, { retry: 'never' })
        const platform: LaunchPlatform = remoteHost.platform === 'linux' ? 'linux' : 'windows'
        nextRows.push(...readLaunchRecoveries(result).map(row => ({ ...row, target: 'remote' as const, platform })))
      } catch (failure) {
        errors.push(failure instanceof Error ? failure.message : String(failure))
      }
    }
    if (alive.current) {
      setRows(nextRows)
      setError(errors.join('；'))
    }
  }, [enabled, localEnabled, localPlatform, remoteEnabled, remoteHost?.platform])
  React.useEffect(() => {
    alive.current = true
    const refresh = () => { if (alive.current) void load() }
    refresh()
    window.addEventListener('wb:desktop-launch-changed', refresh)
    window.addEventListener('wb:management-session-changed', refresh)
    return () => { alive.current = false; window.removeEventListener('wb:desktop-launch-changed', refresh); window.removeEventListener('wb:management-session-changed', refresh) }
  }, [load])
  if (!enabled || !rows.length && !error && !selected) return null
  const clients: LaunchClient[] = selected ? [{ id: selected.client, label: selected.label, platform: selected.platform }] : []
  return <>
    {error ? <Alert variant='warning' className='mx-4 mt-4'>
      <div className='flex flex-wrap items-center justify-between gap-3'><span>{t('凭证备份读取失败，请重新读取后处理')}</span>
        <Button size='sm' variant='outline' onClick={() => void load()}>{t('重新读取')}</Button></div>
      <p className='mt-2 text-xs'>{launchMessage(error, t)}</p>
    </Alert> : null}
    {rows.length ? <Alert variant='warning' className='mx-4 mt-4'>
      <div className='flex flex-wrap items-center justify-between gap-3'>
        <span>{t('有未完成的凭证切换，原凭证备份已保留')}</span>
        <div className='flex flex-wrap gap-2'>{rows.map(row => <Button key={`${row.target}:${row.backup}`} size='sm' variant='outline'
          title={row.executable} onClick={() => setSelected(row)}>{remoteMode
            ? (row.target === 'remote' ? t('恢复远程 {client}', { client: row.label }) : t('恢复本机 {client}', { client: row.label }))
            : t('恢复 {client}', { client: row.label })}</Button>)}</div>
      </div>
    </Alert> : null}
    {selected ? <PluginDesktopLaunchDialog provider={selected.provider} account={selected.account} name={selected.account} clients={clients}
      remoteMode={remoteMode} target={selected.target}
      recoveryBackup={selected.backup} request={api} pickProgram={path => native.workbuddyDesktop?.pickDesktopClient?.(path) || Promise.resolve({ canceled: true })}
      onClose={() => { setSelected(null); void load().catch(() => {}) }} onChanged={load} t={t} /> : null}
  </>
}
