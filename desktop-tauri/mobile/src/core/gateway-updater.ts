import {
  assetMissingReason,
  summarizeNetworkError,
  updateErrorMessage,
  updatePageUrl,
  updateUnavailableReason,
  type AssetProbe,
  type ForceUpdatePolicy,
  type ServiceUpdateTask,
  type UpdateCapability,
  type UpdateChannels,
} from '../../../ui-shared/updates'
import { apiCall } from './client'

export type { AssetProbe, ForceUpdatePolicy, ServiceUpdateTask, UpdateCapability, UpdateChannels }
export { summarizeNetworkError, updateErrorMessage, updatePageUrl }

type Translator = (key: string, params?: Record<string, string | number>) => string

export type GatewayUpdateInfo = {
  updateCapability?: UpdateCapability
  updateSource?: string
  systemdTask?: ServiceUpdateTask | null
  serviceTask?: ServiceUpdateTask | null
  forceUpdate?: ForceUpdatePolicy | null
  currentVersion?: string | null
  latestVersion?: string | null
  hasUpdate?: boolean | null
  notes?: string | null
  publishedAt?: string | null
  pageUrl?: string | null
  prerelease?: boolean
  asset?: { url?: string; name?: string } | null
  serverAsset?: { url?: string; name?: string; size?: number } | null
  pendingRestart?: boolean
  selfUpdate?: boolean
  installerKind?: string
  assetProbe?: AssetProbe | null
  checked?: boolean
  checkedAt?: number
  lastError?: string | null
  lastAttemptAt?: number
  checking?: boolean
  channelChanged?: boolean
  channels?: UpdateChannels
}

export type GatewayDownloadTask = {
  active?: boolean
  done?: boolean
  canceled?: boolean
  error?: string | null
  filename?: string
  path?: string | null
  received?: number
  total?: number
  percent?: number
  preparing?: boolean
}

const COMPLETED_NOTICE_TTL_MS = 5 * 60_000

export function normalizeVersionTag(value: unknown): string {
  return String(value || '').trim().replace(/^v/i, '')
}

export function isGatewaySelfUpdate(info: GatewayUpdateInfo | null | undefined): boolean {
  return info?.updateCapability ? info.updateCapability.mode === 'docker' : info?.selfUpdate === true
}

export function isGatewayServiceUpdate(info: GatewayUpdateInfo | null | undefined): boolean {
  return info?.updateCapability?.mode === 'systemd' || info?.updateCapability?.mode === 'windows-service'
}

export function isGatewayDesktopDeployment(info: GatewayUpdateInfo | null | undefined): boolean {
  return info?.updateCapability?.mode === 'desktop'
}

export function isGatewayManualUpdate(info: GatewayUpdateInfo | null | undefined): boolean {
  return isGatewayDesktopDeployment(info) || info?.updateCapability?.installSupported === false
}

export function gatewayServiceTask(info: GatewayUpdateInfo | null | undefined): ServiceUpdateTask | null {
  return info?.serviceTask ?? info?.systemdTask ?? null
}

export function isServiceTaskActive(task?: ServiceUpdateTask | null): boolean {
  return Boolean(task && ['downloading', 'verifying', 'installing', 'restarting'].includes(task.phase))
}

export function isObsoleteFailedServiceTask(
  info: GatewayUpdateInfo | null | undefined,
  task: ServiceUpdateTask | null | undefined = gatewayServiceTask(info),
): boolean {
  if (!task || task.phase !== 'failed') return false
  const current = normalizeVersionTag(info?.currentVersion)
  const target = normalizeVersionTag(task.version)
  return Boolean(current && target && current === target)
}

export function isMatchedCompletedServiceTask(
  info: GatewayUpdateInfo | null | undefined,
  task: ServiceUpdateTask | null | undefined = gatewayServiceTask(info),
): boolean {
  if (!task || task.phase !== 'completed') return false
  const current = normalizeVersionTag(info?.currentVersion)
  const target = normalizeVersionTag(task.version)
  return Boolean(current && target && current === target)
}

export function isRecentCompletedServiceTask(
  info: GatewayUpdateInfo | null | undefined,
  task: ServiceUpdateTask | null | undefined = gatewayServiceTask(info),
  dismissedTaskId = '',
): boolean {
  if (!task || !isMatchedCompletedServiceTask(info, task)) return false
  if (dismissedTaskId && task.id === dismissedTaskId) return false
  const updatedAt = Number(task.updatedAt) || 0
  if (updatedAt <= 0) return false
  const checkedAt = Number(info?.checkedAt) || 0
  if (checkedAt >= updatedAt) {
    return checkedAt - updatedAt <= COMPLETED_NOTICE_TTL_MS
  }
  return Math.max(0, Date.now() - updatedAt) <= COMPLETED_NOTICE_TTL_MS
}

export function gatewayDownloadAsset(
  info: GatewayUpdateInfo | null | undefined,
): { url?: string; name?: string; size?: number } | null {
  if (!info) return null
  const isServer = info.updateCapability?.packageKind === 'server' || isGatewaySelfUpdate(info)
  return isServer ? (info.serverAsset ?? null) : (info.asset ?? null)
}

export function gatewayManualReason(info: GatewayUpdateInfo | null | undefined, t: Translator): string {
  if (isGatewayDesktopDeployment(info)) {
    return t('远端运行的是桌面端，请前往该主机上的客户端完成更新。')
  }
  if (!info?.updateCapability) return ''
  const reason = updateUnavailableReason(info.updateCapability, t)
  return info.updateCapability.deployment === 'docker'
    ? `${reason} ${t('在宿主机执行 docker compose pull && docker compose up -d 即可升级。')}`
    : reason
}

function installerSuffixOf(info: GatewayUpdateInfo | null | undefined): string {
  switch (String(info?.installerKind || '')) {
    case 'dmg': return '.dmg'
    case 'deb': return '.deb'
    case 'appimage': return '.AppImage'
    case 'nsis': return '.exe'
    default: return ''
  }
}

export function gatewayMissingAssetReason(info: GatewayUpdateInfo | null | undefined, t: Translator): string {
  return assetMissingReason(
    info?.assetProbe,
    {
      selfUpdate: isGatewaySelfUpdate(info),
      serverPackage: info?.updateCapability?.packageKind === 'server',
      fallbackSuffix: installerSuffixOf(info),
    },
    t,
  )
}

export function gatewayDeploymentLabel(cap: UpdateCapability | undefined, t: Translator): string {
  if (!cap) return ''
  switch (cap.deployment) {
    case 'systemd': return t('Linux 服务 (systemd)')
    case 'windows-service': return t('Windows 服务')
    case 'docker': return t('Docker 容器')
    case 'desktop': return t('桌面端')
    case 'foreground': return t('直接运行')
    default: return ''
  }
}

export function describeServiceTaskPhase(
  info: GatewayUpdateInfo,
  task: ServiceUpdateTask,
  t: Translator,
): { badge: string; text: string; active: boolean; failed: boolean } {
  const names: Record<ServiceUpdateTask['phase'], string> = {
    downloading: t('下载中'),
    verifying: t('校验中'),
    installing: t('安装中'),
    restarting: t('重启中'),
    completed: t('更新完成'),
    failed: t('更新失败'),
  }
  const current = normalizeVersionTag(info.currentVersion)
  const target = normalizeVersionTag(task.version)
  let text = ''
  switch (task.phase) {
    case 'downloading':
      text = t('正在下载 {version} 的服务端更新包…', { version: task.version })
      break
    case 'verifying':
      text = t('正在独立核验官方更新包，校验通过前不会修改现有程序…')
      break
    case 'installing':
      text = t('正在备份并替换服务端程序与界面，请勿关闭服务器…')
      break
    case 'restarting':
      text = t('正在重启服务并确认新版本，恢复后会自动重连…')
      break
    case 'completed':
      text = current === target
        ? t('已更新至 {version}，服务已恢复。', { version: task.version })
        : t('更新任务已结束，但当前运行版本与目标不一致，请检查服务日志。')
      break
    case 'failed':
      text = t('更新失败：{error}', { error: updateErrorMessage(task.error || t('请检查服务日志'), t) })
      break
  }
  return {
    badge: names[task.phase],
    text,
    active: isServiceTaskActive(task),
    failed: task.phase === 'failed' || (task.phase === 'completed' && current !== target),
  }
}

export function describeGatewayBackendError(value: string | null | undefined, t: Translator): string {
  const cleaned = String(value || '').trim().replace(/^检查失败[：:]\s*/, '')
  return cleaned ? updateErrorMessage(cleaned, t) : ''
}

export async function getCachedGatewayUpdate(
  signal?: AbortSignal,
  opts?: { suppressNetworkError?: boolean },
): Promise<GatewayUpdateInfo> {
  return apiCall<GatewayUpdateInfo>('/api/update/status', {
    quiet: true,
    suppressNetworkError: opts?.suppressNetworkError,
    signal,
  })
}

export async function checkGatewayUpdate(): Promise<GatewayUpdateInfo> {
  return apiCall<GatewayUpdateInfo>('/api/update/check')
}

export async function startGatewaySystemdUpdate(version: string): Promise<ServiceUpdateTask> {
  return apiCall<ServiceUpdateTask>('/api/update/systemd', {
    method: 'POST',
    body: { version },
    noAuthReplay: true,
  })
}

export async function startGatewayWindowsServiceUpdate(version: string): Promise<ServiceUpdateTask> {
  return apiCall<ServiceUpdateTask>('/api/update/windows-service', {
    method: 'POST',
    body: { version },
    noAuthReplay: true,
  })
}

export async function startGatewayDownload(url: string, name?: string): Promise<GatewayDownloadTask> {
  return apiCall<GatewayDownloadTask>('/api/update/download', {
    method: 'POST',
    body: { url, name: name || '' },
  })
}

export async function getGatewayDownloadProgress(
  opts?: { suppressNetworkError?: boolean },
): Promise<GatewayDownloadTask | null> {
  return apiCall<GatewayDownloadTask | null>('/api/update/progress', {
    quiet: true,
    suppressNetworkError: opts?.suppressNetworkError,
  })
}

export async function cancelGatewayDownload(): Promise<void> {
  await apiCall('/api/update/cancel', { method: 'POST', body: {}, quiet: true }).catch(() => {})
}

export async function installGatewaySelfUpdate(): Promise<{ applied?: boolean; version?: string; needRestart?: boolean }> {
  return apiCall<{ applied?: boolean; version?: string; needRestart?: boolean }>('/api/update/install', {
    method: 'POST',
    body: {},
    noAuthReplay: true,
  })
}

export async function restartGatewayService(): Promise<void> {
  await apiCall('/api/update/restart', {
    method: 'POST',
    body: {},
    quiet: true,
    noAuthReplay: true,
    suppressNetworkError: true,
  })
}
