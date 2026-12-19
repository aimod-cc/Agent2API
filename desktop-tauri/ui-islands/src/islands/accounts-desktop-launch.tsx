import * as React from 'react'
import { Button } from '@ui'
import { launchClients, readLaunchHostStatus, type LaunchLocalProxyOption, type LaunchRequest } from '../../../ui-shared/plugin-desktop-launch'
import { PluginDesktopLaunchDialog } from '../../../ui-shared/plugin-desktop-launch-dialog'
import { t } from '../i18n'
import { shared, type AccountRecord } from './accounts-shared'
import { providerOf, displayNameOf } from './accounts-domain'
import { api } from './plugins-shared'

type NativeWindow = {
  wbServerConnection?: string
  wbApp?: { showPage?: (name: string) => void }
  wbProxiesPanel?: { selectScope?: (scope: 'server' | 'client') => void }
  __TAURI_INTERNALS__?: { invoke?: (command: string, args?: unknown) => Promise<unknown> }
  workbuddyDesktop?: { platform?: string; pickDesktopClient?: (path?: string) => Promise<{ canceled: boolean; path?: string }> }
}

let activeLaunch: string | null = null
const listeners = new Set<() => void>()
const publish = () => listeners.forEach(listener => listener())

type ActiveEntry = { client: string; email: string }
const activeEmailListeners = new Set<() => void>()
let activeEmailMap = new Map<string, string[]>()
let activeEmailFetched = false
let activeEmailInflight: Promise<void> | null = null
let activeEmailBound = false

function publishActiveEmails() {
  activeEmailListeners.forEach(listener => listener())
}

function refreshLocalActiveEmails() {
  const native = window as unknown as NativeWindow
  if (!native.wbServerConnection || !native.__TAURI_INTERNALS__?.invoke) return
  if (activeEmailInflight) return
  activeEmailInflight = api<{ active?: ActiveEntry[] }>('GET', '/api/plugins/desktop-launch/active', undefined, { retry: 'never' })
    .then(data => {
      const next = new Map<string, string[]>()
      const rows = Array.isArray(data?.active) ? data.active : []
      for (const item of rows) {
        const client = String(item?.client || '').trim()
        const email = String(item?.email || '').trim().toLowerCase()
        if (!client || !email) continue
        const list = next.get(email) || []
        if (!list.includes(client)) list.push(client)
        next.set(email, list)
      }
      activeEmailMap = next
      activeEmailFetched = true
      publishActiveEmails()
    })
    .catch(() => {
      activeEmailFetched = true
    })
    .finally(() => {
      activeEmailInflight = null
    })
}

function ensureActiveEmailEvents() {
  if (activeEmailBound || typeof window === 'undefined') return
  activeEmailBound = true
  const onRefresh = () => {
    activeEmailFetched = false
    refreshLocalActiveEmails()
  }
  window.addEventListener('wb:desktop-launch-changed', onRefresh)
  window.addEventListener('wb:management-session-changed', onRefresh)
}

export function useRemoteLocalActiveClients(account: AccountRecord): string[] {
  const native = window as unknown as NativeWindow
  const isRemoteAntigravity = Boolean(
    native.wbServerConnection
    && native.__TAURI_INTERNALS__?.invoke
    && providerOf(account) === 'antigravity',
  )
  const [, redraw] = React.useReducer(value => value + 1, 0)
  React.useEffect(() => {
    if (!isRemoteAntigravity) return
    ensureActiveEmailEvents()
    activeEmailListeners.add(redraw)
    if (!activeEmailFetched) refreshLocalActiveEmails()
    return () => { activeEmailListeners.delete(redraw) }
  }, [isRemoteAntigravity])
  if (!isRemoteAntigravity || activeEmailMap.size === 0) return []
  const candidates = [account.email, account.userId]
    .map(value => (typeof value === 'string' ? value.trim().toLowerCase() : ''))
    .filter(Boolean)
  for (const email of candidates) {
    const matched = activeEmailMap.get(email)
    if (matched?.length) return matched
  }
  return []
}

export function DesktopLaunchButton({ account }: { account: AccountRecord }) {
  const [open, setOpen] = React.useState(false)
  const [, redraw] = React.useReducer(value => value + 1, 0)
  React.useEffect(() => {
    listeners.add(redraw)
    return () => { listeners.delete(redraw); if (activeLaunch === account.id) { activeLaunch = null; publish() } }
  }, [account.id])
  const native = window as unknown as NativeWindow
  if (!native.__TAURI_INTERNALS__?.invoke) return null
  const provider = providerOf(account)
  const appState = shared().wbApp?.getState?.()
  const rawLaunch = appState?.desktopLaunch
  const remoteMode = Boolean(native.wbServerConnection)
  const localPlatform = native.workbuddyDesktop?.platform
  const localClients = localPlatform === 'windows' || localPlatform === 'linux'
    ? launchClients(rawLaunch, provider, localPlatform)
    : []
  const remoteHost = remoteMode ? readLaunchHostStatus(appState?.desktopLaunchHost) : null
  const remoteClients = remoteMode && remoteHost?.supported
    ? launchClients(rawLaunch, provider, remoteHost.platform)
    : []
  if (!localClients.length && !remoteClients.length) return null
  const unavailable = account.desktopLaunchAvailable === false || account.needsRelogin === true
  const request: LaunchRequest = (method, path, body, options) => api(method, path, body, options)
  const buttonTitle = unavailable
    ? t('该账号没有可切换的完整凭证，请重新登录或导入完整凭证')
    : remoteMode
      ? (localClients.length && remoteClients.length
          ? t('切换本机或远程服务器客户端到此账号')
          : remoteClients.length
            ? t('切换远程服务器客户端到此账号')
            : t('切换本机客户端到此账号'))
      : t('切换本机客户端到此账号')
  return <>
    <Button variant='outline' size='xs' disabled={unavailable || activeLaunch !== null && activeLaunch !== account.id} title={buttonTitle} onClick={() => {
      if (activeLaunch !== null && activeLaunch !== account.id) return
      activeLaunch = account.id; publish(); setOpen(true)
    }}>{t('切号')}</Button>
    {open ? <PluginDesktopLaunchDialog
      provider={provider}
      account={account.id}
      name={displayNameOf(account)}
      clients={localClients.length ? localClients : remoteClients}
      remoteMode={remoteMode}
      localClients={localClients}
      remoteClients={remoteClients}
      remoteHost={remoteHost}
      request={request}
      loadLocalProxies={remoteMode ? async () => {
        const data = await api<{ items?: LaunchLocalProxyOption[] }>('GET', '/api/client-proxies/pool', undefined, { retry: 'never' })
        return Array.isArray(data?.items) ? data.items : []
      } : undefined}
      openLocalProxies={remoteMode ? () => {
        activeLaunch = null; publish(); setOpen(false)
        native.wbProxiesPanel?.selectScope?.('client')
        native.wbApp?.showPage?.('proxies')
      } : undefined}
      pickProgram={path => {
        const pick = native.workbuddyDesktop?.pickDesktopClient
        if (!pick) return Promise.reject(new Error(t('本机程序选择不可用，请更新桌面端')))
        return pick(path)
      }}
      onClose={() => { activeLaunch = null; publish(); setOpen(false) }}
      onRelogin={() => {
        activeLaunch = null; publish(); setOpen(false)
        shared().wbAddAccountModal?.openProvider?.(provider)
      }}
      onChanged={() => shared().wbApp?.refresh?.()}
      t={t}
    /> : null}
  </>
}
