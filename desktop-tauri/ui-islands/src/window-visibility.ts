type VisibilityBridge = {
  platform?: string
  windowIsHidden?(): Promise<boolean>
  onWindowVisibilityChange?(listener: (hidden: unknown) => void): unknown
}

const bridge = (window as unknown as { workbuddyDesktop?: VisibilityBridge }).workbuddyDesktop
let nativeHidden = false

function syncAppVisibility(): void {
  if (document.hidden || nativeHidden) {
    document.documentElement.dataset.appHidden = 'true'
  } else {
    delete document.documentElement.dataset.appHidden
  }
}

function queryNativeVisibility(): void {
  if (!bridge?.platform || bridge.platform === 'web' || !bridge.windowIsHidden) return
  void bridge.windowIsHidden()
    .then(hidden => {
      nativeHidden = hidden === true
      syncAppVisibility()
    })
    .catch(() => {})
}

document.addEventListener('visibilitychange', syncAppVisibility)
window.addEventListener('pageshow', () => {
  syncAppVisibility()
  queryNativeVisibility()
})
window.addEventListener('pagehide', () => {
  document.documentElement.dataset.appHidden = 'true'
})

if (bridge?.platform && bridge.platform !== 'web') {
  bridge.onWindowVisibilityChange?.(hidden => {
    nativeHidden = hidden === true
    syncAppVisibility()
  })
  window.addEventListener('focus', queryNativeVisibility)
  queryNativeVisibility()
}

syncAppVisibility()
