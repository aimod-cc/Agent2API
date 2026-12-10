/**
 * 跨岛跳转桥：从模型页、设置搜索等入口直达「插件」页，并自动展开对应提供商所属的插件详情弹窗。
 */

const EVENT_NAME = 'wb:plugins-open-provider'

type PendingOpen = {
  provider: string
  seq: number
}

let pending: PendingOpen | null = null
let seq = 0

function appBridge(): { wbApp?: { showPage?: (page: string) => void } } {
  return window as unknown as { wbApp?: { showPage?: (page: string) => void } }
}

/** 跳转到「插件」页；传入 provider 时自动定位并打开其所属插件的详情弹窗。 */
export function openPluginDetailsForProvider(provider = ''): void {
  pending = { provider: provider.trim(), seq: ++seq }
  appBridge().wbApp?.showPage?.('plugins')
  window.dispatchEvent(new CustomEvent<PendingOpen>(EVENT_NAME, { detail: pending }))
}

export function peekPendingPluginProvider(): PendingOpen | null {
  return pending
}

export function clearPendingPluginProvider(expectedSeq?: number): void {
  if (expectedSeq === undefined || pending?.seq === expectedSeq) {
    pending = null
  }
}

export function subscribePluginProviderOpen(listener: (target: PendingOpen) => void): () => void {
  const onEvent = (event: Event) => {
    const detail = (event as CustomEvent<PendingOpen>).detail
    if (detail) listener(detail)
  }
  window.addEventListener(EVENT_NAME, onEvent)
  return () => window.removeEventListener(EVENT_NAME, onEvent)
}
