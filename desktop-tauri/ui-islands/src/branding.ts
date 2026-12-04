import { displayName, target } from './islands/desktop-connection'
import * as React from 'react'
import { applyDocumentBranding, createBrandingStore, normalizeBranding, useBrandingRefresh, type BrandingPatch } from '../../ui-shared/branding'
import { t } from './i18n'
import { reportBackendNetworkStatus } from './connection-status'

type BrandBridge = {
  platform?: string
  title?: string
  waitForBackend?(): Promise<{ port?: number }>
  saveBranding?(patch: BrandingPatch): Promise<unknown>
  syncBrandingTitle?(): Promise<unknown>
}

const bridge = () => (window as unknown as { workbuddyDesktop?: BrandBridge }).workbuddyDesktop

async function baseUrl(): Promise<string> {
  const selected = target()
  if (selected) return selected.base
  const api = bridge()
  if (api?.platform && api.platform !== 'web') {
    const state = await api.waitForBackend?.()
    if (!state?.port || !Number.isInteger(state.port) || state.port < 1 || state.port > 65535) throw new Error(t('网关尚未就绪'))
    return `http://127.0.0.1:${state.port}`
  }
  return window.location.origin
}

export const desktopBranding = createBrandingStore(() => target()?.connection || 'local', async () => {
  try {
    const base = await baseUrl()
    const response = await fetch(new URL('/api/panel/branding', base), { cache: 'no-store' })
    if (!response.ok) {
      if (response.status === 502 || response.status === 503 || response.status === 504) {
        reportBackendNetworkStatus(false, `HTTP ${response.status}`)
      }
      throw new Error(t('无法读取品牌设置'))
    }
    const payload = await response.json() as { data?: unknown }
    reportBackendNetworkStatus(true)
    return normalizeBranding(payload.data, base)
  } catch (error) {
    if (error instanceof TypeError) {
      reportBackendNetworkStatus(false, error.message)
    }
    throw error
  }
})

export async function saveBranding(patch: BrandingPatch) {
  const api = bridge()
  if (!api?.saveBranding) throw new Error(t('当前版本不支持品牌设置'))
  const result = await api.saveBranding(patch)
  const next = normalizeBranding(result, await baseUrl())
  desktopBranding.accept(next)
  void api.syncBrandingTitle?.().catch(() => {})
  return next
}

export function useDesktopBranding(page?: string) {
  const branding = desktopBranding.useValue()
  useBrandingRefresh(desktopBranding, target()?.connection || 'local')
  React.useEffect(() => {
    const api = bridge()
    const dev = api?.title?.startsWith('[Dev]') ? '[Dev] ' : ''
    const title = page ? `${dev}${branding.displayName} · ${page}`
      : branding.displayName === 'Agent2API' ? api?.title || t('Agent2API · 多提供商本地网关') : `${dev}${branding.displayName}`
    const selected = target()
    applyDocumentBranding(branding, selected ? `${dev}${branding.displayName} · ${displayName(selected)}` : title)
    void api?.syncBrandingTitle?.().catch(() => {})
  }, [branding, page])
  return branding
}
