import { t } from '../i18n'

declare global {
  interface Window {
    wbServerConnection?: string
  }
}

export type ServerEntry = { id: string; name: string; base: string; authKind?: 'admin' | 'api-key' | null; authLabel?: string }
export type ServerState = {
  activeServerId: string
  connection: string
  servers: ServerEntry[]
  localPort: number
  localVersion: string
  autoConnectLast: boolean
  rememberRemoteSession: boolean
}
export type Probe = {
  latencyMs: number
  version?: string
  panel: {
    registered: boolean
    captchaEnabled: boolean
    captchaProvider?: 'altcha' | 'turnstile'
    captchaError?: string
    oauth?: { github?: boolean; google?: boolean }
  }
}
export type DesktopTarget = { id: string; base: string; name: string; connection: string }
export type ConnectionBridge = {
  target?: DesktopTarget | null
  serverAction?<T>(action: string, input?: Record<string, unknown>): Promise<T>
  getBackendStatus?(): Promise<{ ready: boolean; phase?: string }>
}
export const connectionBridge = () => (window as unknown as { workbuddyDesktop?: ConnectionBridge }).workbuddyDesktop
export const target = () => connectionBridge()?.target
export const hasServerSettings = () => typeof connectionBridge()?.serverAction === 'function'
export function action<T>(name: string, input: Record<string, unknown> = {}): Promise<T> {
  const api = connectionBridge()
  if (!api?.serverAction) return Promise.reject(new Error(t('桌面运行时不可用')))
  return api.serverAction<T>(name, input)
}
export const displayName = (entry: { name: string; base: string }) => entry.name || entry.base.replace(/^https?:\/\//, '')
export const message = (error: unknown) => (error instanceof Error ? error.message : String(error))
export function openServerSettings() {
  try {
    localStorage.setItem('workbuddy-desktop-settings-cat', 'server')
  } catch {
    /* storage unavailable */
  }
  const host = window as unknown as {
    wbApp?: { showPage(name: string): void }
    wbSettingsPanel?: { showCategory(name: string): void }
  }
  host.wbApp?.showPage('settings')
  host.wbSettingsPanel?.showCategory('server')
}
export function insecurePublic(base: string) {
  if (!base.startsWith('http://')) return false
  const host = new URL(base).hostname.toLowerCase()
  return (
    !/^(localhost|127\.[\d.]+|10\.[\d.]+|192\.168\.[\d.]+|172\.(1[6-9]|2\d|3[01])\.[\d.]+|\[::1\]|\[f[cd][\da-f:]+\])$/.test(
      host,
    ) && !/\.(local|lan|internal)$/.test(host)
  )
}
