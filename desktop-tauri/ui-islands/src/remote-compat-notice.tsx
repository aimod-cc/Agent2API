import * as React from 'react'
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  cn,
} from '@ui'
import { t } from './i18n'
import {
  connectionBridge,
  displayName,
  openAboutSettings,
  openRemoteInBrowser,
  openServerSettings,
  target,
  type RemoteCompatibility,
} from './islands/desktop-connection'

const DISMISS_KEY = 'agent2api.remoteCompatDismissed'

type CompatState = {
  compat: RemoteCompatibility | null
  dismissedKey: string
}

function readDismissed(): string {
  try {
    return sessionStorage.getItem(DISMISS_KEY) || ''
  } catch {
    return ''
  }
}

let state: CompatState = {
  compat: null,
  dismissedKey: readDismissed(),
}

const listeners = new Set<() => void>()
let monitorStarted = false
let inFlight = false

function emit(): void {
  for (const listener of listeners) listener()
}

function compatKey(compat: RemoteCompatibility | null): string {
  if (!compat) return ''
  return `${compat.status}|${compat.clientVersion || ''}|${compat.serverVersion || ''}|${compat.minClientVersion || ''}`
}

export function publishRemoteCompatibility(compat: RemoteCompatibility | null | undefined): void {
  const next = compat ?? null
  if (compatKey(next) === compatKey(state.compat) && next?.severity === state.compat?.severity) {
    return
  }
  state = { ...state, compat: next }
  emit()
}

export function dismissRemoteCompatBanner(): void {
  const key = compatKey(state.compat)
  if (!key) return
  try {
    sessionStorage.setItem(DISMISS_KEY, key)
  } catch {
    /* 隐私模式忽略 */
  }
  state = { ...state, dismissedKey: key }
  emit()
}

export async function refreshRemoteCompatibility(): Promise<void> {
  if (!target() || inFlight) return
  const api = connectionBridge()
  if (!api?.getBackendStatus) return
  inFlight = true
  try {
    const status = await api.getBackendStatus()
    if (status?.probe?.compatibility) {
      publishRemoteCompatibility(status.probe.compatibility)
    }
  } catch {
    /* 网络异常由 ConnectionBanner 负责，不覆盖已有版本比对 */
  } finally {
    inFlight = false
  }
}

function ensureMonitor(): void {
  if (monitorStarted || !target()) return
  monitorStarted = true
  void refreshRemoteCompatibility()
  const onCheck = () => { void refreshRemoteCompatibility() }
  window.addEventListener('wb:connection-checked', onCheck)
  window.addEventListener('wb:management-session-changed', onCheck)
  window.setInterval(() => {
    if (!document.hidden) void refreshRemoteCompatibility()
  }, 60_000)
}

function useRemoteCompat(): CompatState {
  React.useEffect(() => {
    ensureMonitor()
  }, [])
  return React.useSyncExternalStore(
    (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => state,
  )
}

function isOnSafeUpdateOrServerPane(): boolean {
  const settingsActive = document.querySelector('.page[data-page="settings"]')?.classList.contains('active')
  if (!settingsActive) return false
  const aboutActive = document.querySelector('.settings-pane[data-cat="about"]')?.classList.contains('active')
  const serverActive = document.querySelector('.settings-pane[data-cat="server"]')?.classList.contains('active')
  return Boolean(aboutActive || serverActive)
}

function useSafePaneEscape(active: boolean): boolean {
  const [safe, setSafe] = React.useState(() => (active ? isOnSafeUpdateOrServerPane() : false))
  React.useEffect(() => {
    if (!active) {
      setSafe(false)
      return
    }
    const sync = () => setSafe(isOnSafeUpdateOrServerPane())
    sync()
    const observer = new MutationObserver(sync)
    const root = document.getElementById('desktop-app') || document.body
    observer.observe(root, { attributes: true, subtree: true, attributeFilter: ['class'] })
    return () => observer.disconnect()
  }, [active])
  return safe
}

export function RemoteCompatBanner() {
  const remote = target()
  const { compat, dismissedKey } = useRemoteCompat()
  if (!remote || !compat) return null
  if (compat.severity !== 'warn' && compat.severity !== 'info') return null
  const key = compatKey(compat)
  if (key && key === dismissedKey) return null

  const serverName = displayName(remote)
  const clientVer = compat.clientVersion || ''
  const serverVer = compat.serverVersion || ''
  const clientBehind = compat.status === 'client_outdated'
  const warn = compat.severity === 'warn'

  const text = clientBehind
    ? warn
      ? t('桌面客户端（v{client}）低于服务器「{name}」（v{server}），部分新功能可能无法显示或操作异常。', {
        client: clientVer,
        name: serverName,
        server: serverVer,
      })
      : t('桌面客户端（v{client}）低于服务器「{name}」（v{server}），建议同步升级客户端。', {
        client: clientVer,
        name: serverName,
        server: serverVer,
      })
    : warn
      ? t('服务器「{name}」（v{server}）低于桌面客户端（v{client}），部分新界面功能可能暂不可用。', {
        name: serverName,
        server: serverVer,
        client: clientVer,
      })
      : t('服务器「{name}」（v{server}）低于桌面客户端（v{client}），建议同步更新服务端。', {
        name: serverName,
        server: serverVer,
        client: clientVer,
      })

  return (
    <div
      role='status'
      className={cn(
        'flex shrink-0 flex-wrap items-center justify-between gap-2 border-b px-4 py-2 text-[12.5px]',
        warn
          ? 'border-warning-bd bg-warning-soft/55 text-foreground'
          : 'border-hairline bg-surface-2/80 text-foreground',
      )}
    >
      <span className='min-w-0 flex-1 leading-snug'>{text}</span>
      <div className='flex shrink-0 items-center gap-1.5'>
        {clientBehind ? (
          <>
            <Button
              type='button'
              size='xs'
              variant='default'
              onClick={() => openAboutSettings({ startClientUpdate: true })}
            >
              {t('更新客户端')}
            </Button>
            <Button
              type='button'
              size='xs'
              variant='outline'
              onClick={() => void openRemoteInBrowser()}
            >
              {t('用浏览器打开')}
            </Button>
          </>
        ) : (
          <Button
            type='button'
            size='xs'
            variant='outline'
            onClick={() => openAboutSettings()}
          >
            {t('去更新服务端')}
          </Button>
        )}
        <Button
          type='button'
          size='icon-xs'
          variant='ghost'
          aria-label={t('暂时关闭提示')}
          title={t('本次会话不再提示')}
          onClick={dismissRemoteCompatBanner}
          className='size-6 text-muted-foreground hover:bg-control-hover hover:text-foreground'
        >
          <svg viewBox='0 0 24 24' width={13} height={13} fill='none' stroke='currentColor' strokeWidth={2} strokeLinecap='round' aria-hidden='true'>
            <path d='M18 6 6 18M6 6l12 12' />
          </svg>
        </Button>
      </div>
    </div>
  )
}

export function RemoteCompatBlockDialog() {
  const remote = target()
  const { compat } = useRemoteCompat()
  const blocking = Boolean(remote && compat?.status === 'client_outdated_blocking')
  const onSafePane = useSafePaneEscape(blocking)

  if (!blocking || onSafePane || !remote || !compat) return null

  const serverName = displayName(remote)

  return (
    <Dialog open onOpenChange={() => {}}>
      <DialogContent showCloseButton={false}>
        <DialogHeader>
          <DialogTitle>{t('桌面客户端版本过旧')}</DialogTitle>
        </DialogHeader>
        <DialogBody className='flex flex-col gap-3'>
          <Alert variant='warning'>
            <AlertDescription>
              {t('当前桌面客户端（v{client}）低于服务器「{name}」要求的最低兼容版本（v{min}），继续使用旧界面管理可能导致配置异常。', {
                client: compat.clientVersion || '',
                name: serverName,
                min: compat.minClientVersion || '',
              })}
            </AlertDescription>
          </Alert>
          <p className='m-0 text-xs text-muted-foreground'>
            {compat.serverVersion
              ? t('远端服务器当前版本：v{server}。你可以直接更新桌面客户端，或临时改用浏览器打开该服务器的网页后台。', {
                server: compat.serverVersion,
              })
              : t('你可以直接更新桌面客户端，或临时改用浏览器打开该服务器的网页后台。')}
          </p>
        </DialogBody>
        <DialogFooter>
          <Button type='button' variant='outline' onClick={() => openServerSettings()}>
            {t('切换服务器')}
          </Button>
          <Button type='button' variant='outline' onClick={() => void openRemoteInBrowser()}>
            {t('用浏览器打开服务端')}
          </Button>
          <Button type='button' variant='default' onClick={() => openAboutSettings({ startClientUpdate: true })}>
            {t('立即更新客户端')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
