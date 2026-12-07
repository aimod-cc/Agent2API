import { t } from '../i18n'
import {
  errorMessage,
  shared,
  toast,
  type InstallPreflight,
  type InstallProgressEvent,
} from './update-shared'

export async function readInstallPreflight(): Promise<InstallPreflight | null> {
  try {
    return (await shared().workbuddyDesktop?.getInstallPreflight?.()) ?? null
  } catch {
    return null
  }
}

export async function confirmInstallIfActive(
  preflight: InstallPreflight | null,
  closesBackend: boolean,
): Promise<boolean> {
  if (!closesBackend || !preflight || preflight.closing || preflight.totalActive <= 0) {
    return true
  }
  const ask = shared().wbConfirm?.ask
  if (!ask) return true
  return ask({
    title: t('确认立即安装更新'),
    text: t('当前有 {count} 个进行中的对话或插件任务，立即更新将会中断这些任务并重启软件。是否继续？', {
      count: preflight.totalActive,
    }),
    okText: t('继续安装'),
    cancelText: t('稍后再说'),
  })
}

export function formatInstallProgress(event: InstallProgressEvent): {
  badge: string
  text: string
  isError: boolean
} {
  const sec = Math.max(0, Math.floor(Number(event.elapsedSec) || 0))
  const active = (Number(event.activeRequests) || 0)
    + (Number(event.activeConnections) || 0)
    + (Number(event.activePlugins) || 0)
  switch (event.phase) {
    case 'draining':
      return {
        badge: t('收尾中'),
        text: t('正在主动收尾残留连接并保存数据库（已等待 {sec} 秒）…', { sec }),
        isError: false,
      }
    case 'flushing':
      return {
        badge: t('保存中'),
        text: t('正在保存数据库并准备退出旧程序…'),
        isError: false,
      }
    case 'launching':
      return {
        badge: t('启动中'),
        text: t('本地服务已安全停止，正在启动安装程序（如弹出 UAC 请点「是」）…'),
        isError: false,
      }
    case 'failed':
      return {
        badge: t('启动失败'),
        text: event.detail || t('未能确认本地网关和插件已安全停止，已自动完成数据库保底保存。'),
        isError: true,
      }
    default:
      return {
        badge: t('停止中'),
        text: active > 0
          ? t('正在安全停止本地网关与插件（剩余 {count} 个活跃任务，已等待 {sec} 秒）…', {
            count: active,
            sec,
          })
          : t('正在安全停止本地网关与插件（已等待 {sec} 秒）…', { sec }),
        isError: false,
      }
  }
}

export function subscribeInstallProgress(
  onProgress: (event: InstallProgressEvent) => void,
): () => void {
  const subscribe = shared().workbuddyDesktop?.onInstallProgress
  if (!subscribe) return () => {}
  let disposed = false
  let unlisten: (() => void) | null = null
  const handle = subscribe((raw) => {
    if (!disposed && raw && typeof raw === 'object') {
      onProgress(raw)
    }
  })
  if (typeof handle === 'function') {
    unlisten = handle
  } else if (handle && typeof (handle as Promise<unknown>).then === 'function') {
    void (handle as Promise<(() => void) | void>)
      .then((fn) => {
        if (typeof fn !== 'function') return
        if (disposed) fn()
        else unlisten = fn
      })
      .catch(() => undefined)
  }
  return () => {
    disposed = true
    if (unlisten) {
      unlisten()
      unlisten = null
    }
  }
}

export async function openDownloadFolder(path: string): Promise<void> {
  const open = shared().workbuddyDesktop?.openUpdateDownloadDir
  if (!open) return
  try {
    await open(path || null)
  } catch (error) {
    toast(t('打开安装包目录失败：{error}', { error: errorMessage(error) }), 'err')
  }
}
