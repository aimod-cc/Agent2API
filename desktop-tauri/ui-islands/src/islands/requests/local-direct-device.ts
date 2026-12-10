import * as React from 'react'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from '../desktop-connection'

export type ClientDeviceIdentity = {
  deviceId: string
  deviceName: string
}

type BridgeWindow = {
  workbuddyDesktop?: {
    getClientDeviceIdentity?: () => Promise<Partial<ClientDeviceIdentity> | null | undefined>
  }
}

const EVENT_RENAMED = 'wb:client-device-renamed'

let cachedDevice: ClientDeviceIdentity | null = null
let loadingPromise: Promise<void> | null = null
let listenerBound = false
const subscribers = new Set<() => void>()

function emit(): void {
  for (const listener of subscribers) listener()
}

function setDevice(next: ClientDeviceIdentity | null): void {
  if (
    cachedDevice?.deviceId === next?.deviceId
    && cachedDevice?.deviceName === next?.deviceName
  ) {
    return
  }
  cachedDevice = next
  emit()
}

function bindRenameEvent(): void {
  if (listenerBound || typeof window === 'undefined') return
  listenerBound = true
  window.addEventListener(EVENT_RENAMED, (event: Event) => {
    const detail = (event as CustomEvent<Partial<ClientDeviceIdentity> | undefined>).detail
    const deviceId = String(detail?.deviceId ?? '').trim()
    const deviceName = String(detail?.deviceName ?? '').trim()
    if (deviceId) {
      setDevice({ deviceId, deviceName })
    }
  })
}

function ensureLoaded(): void {
  if (cachedDevice || loadingPromise) return
  if (!desktopRemoteTarget()) return
  const fetcher = (window as unknown as BridgeWindow).workbuddyDesktop?.getClientDeviceIdentity
  if (typeof fetcher !== 'function') return
  loadingPromise = fetcher()
    .then(res => {
      const deviceId = String(res?.deviceId ?? '').trim()
      const deviceName = String(res?.deviceName ?? '').trim()
      if (deviceId) setDevice({ deviceId, deviceName })
    })
    .catch(() => { /* 忽略：非桌面或旧壳不提供 */ })
    .finally(() => {
      loadingPromise = null
    })
}

export function notifyClientDeviceRenamed(identity: ClientDeviceIdentity): void {
  setDevice(identity)
  if (typeof window !== 'undefined') {
    window.dispatchEvent(new CustomEvent(EVENT_RENAMED, { detail: identity }))
  }
}

function subscribe(listener: () => void): () => void {
  bindRenameEvent()
  ensureLoaded()
  subscribers.add(listener)
  return () => { subscribers.delete(listener) }
}

function getSnapshot(): ClientDeviceIdentity | null {
  return cachedDevice
}

export function useClientDeviceIdentity(): ClientDeviceIdentity | null {
  return React.useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}

export type LocalDirectSourceInfo = {
  /** 列表「来源」列副文案（如「直连 · HOMEPC」「直连 · 阿里云」「本机直连」） */
  shortLabel: string
  /** 详情卡片「来源设备」展示名（如「HOMEPC」「阿里云」「本机」） */
  deviceLabel: string
  /** 悬停说明 */
  tooltip: string
  /** 是否就是当前桌面客户端所在电脑 */
  isCurrentDevice: boolean
  /** 在远端模式下，记录是否来自远程服务器本机采集 */
  isRemoteServer: boolean
}

type Translator = (key: string, params?: Record<string, string | number>) => string

export function describeLocalDirectSource(
  source: { deviceId?: string | null; deviceName?: string | null },
  currentDevice: ClientDeviceIdentity | null,
  t: Translator,
): LocalDirectSourceInfo {
  const remote = desktopRemoteTarget()
  const deviceId = String(source.deviceId ?? '').trim()
  const rawName = String(source.deviceName ?? '').trim()

  if (deviceId) {
    const isCurrentDevice = Boolean(currentDevice?.deviceId && currentDevice.deviceId === deviceId)
    // 若当前设备刚刚原地改了别名，优先展示最新别名，避免刷新列表前仍显示旧名字。
    const resolvedName = (isCurrentDevice && currentDevice?.deviceName)
      ? currentDevice.deviceName
      : (rawName || deviceId)
    return {
      shortLabel: t('直连 · {device}', { device: resolvedName }),
      deviceLabel: resolvedName,
      tooltip: isCurrentDevice
        ? t('由当前电脑「{device}」本机采集（未经过网关），支持查看本地对话原文', { device: resolvedName })
        : t('由「{device}」本机采集上报（未经过网关），对话原文仅保存在该电脑本地', { device: resolvedName }),
      isCurrentDevice,
      isRemoteServer: false,
    }
  }

  if (remote) {
    const serverLabel = remoteDisplayName(remote) || t('远程服务器')
    return {
      shortLabel: t('直连 · {device}', { device: serverLabel }),
      deviceLabel: serverLabel,
      tooltip: t('由远程服务器「{server}」本机采集（未经过网关）', { server: serverLabel }),
      isCurrentDevice: false,
      isRemoteServer: true,
    }
  }

  return {
    shortLabel: t('本机直连'),
    deviceLabel: t('本机'),
    tooltip: t('本机直接发起（未经过本网关），由本地记录采集统计'),
    isCurrentDevice: true,
    isRemoteServer: false,
  }
}
