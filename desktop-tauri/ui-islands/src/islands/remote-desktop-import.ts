/**
 * 远端模式下「从当前桌面端电脑读取本机客户端登录快照并上传到远端网关」的纯逻辑。
 *
 * 仅允许一次性快照型提供商（导入后网关独立持有凭证并续期，不依赖本机实时文件）；
 * 实时绑定本机文件的提供商（如 CatPaw / AutoClaw / 小浣熊 / Kiro 等）在远端模式继续隐藏。
 */

import type { Method } from './add-account-dynamic-fields'

export const REMOTE_LOCAL_DESKTOP_IMPORT_PROVIDERS = new Set([
  'workbuddy',
  'workbuddy-intl',
  'commandcode',
  'doubaowork',
  'dumate',
  'quwork',
])

const WINDOWS_ONLY_REMOTE_DESKTOP_IMPORT_PROVIDERS = new Set([
  'doubaowork',
])

export type LocalDesktopCredentialsSnapshot = {
  content?: string
  fileName?: string
}

export function canImportRemoteLocalDesktop(
  provider: string,
  platform: string | undefined,
  hasReader: boolean,
): boolean {
  if (!hasReader || !platform || platform === 'web') return false
  if (!REMOTE_LOCAL_DESKTOP_IMPORT_PROVIDERS.has(provider)) return false
  if (WINDOWS_ONLY_REMOTE_DESKTOP_IMPORT_PROVIDERS.has(provider) && platform !== 'windows') return false
  return true
}

export function filterDynamicLoginMethods(
  methods: Method[],
  options: {
    isRemoteServer: boolean
    isDesktop: boolean
    provider: string
    platform: string | undefined
    hasRemoteLocalDesktopReader: boolean
  },
): Method[] {
  const allowRemoteLocalDesktop = options.isRemoteServer
    && canImportRemoteLocalDesktop(options.provider, options.platform, options.hasRemoteLocalDesktopReader)
  let next = methods
  if (options.isRemoteServer) {
    next = next.filter(method => !method.localOnly || (method.type === 'desktop' && allowRemoteLocalDesktop))
  }
  if (!options.isDesktop) {
    next = next.filter(method => !method.desktopOnly)
  }
  return next
}

export function buildRemoteLocalDesktopPayload(options: {
  provider: string
  snapshot: LocalDesktopCredentialsSnapshot | null | undefined
  proxyPayload: unknown
  remark?: string
  settingsPayload: Record<string, unknown>
  emptyErrorMessage: string
}): Record<string, unknown> {
  const content = typeof options.snapshot?.content === 'string' ? options.snapshot.content : ''
  if (!content.trim()) {
    throw new Error(options.emptyErrorMessage)
  }
  const fileName = typeof options.snapshot?.fileName === 'string' && options.snapshot.fileName.trim()
    ? options.snapshot.fileName.trim()
    : undefined
  return {
    provider: options.provider,
    proxy: options.proxyPayload,
    ...(options.remark ? { name: options.remark } : {}),
    ...options.settingsPayload,
    authFileContent: content,
    ...(fileName ? { authFileName: fileName } : {}),
  }
}
