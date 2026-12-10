import * as React from 'react'

export type AboutTab = 'client' | 'server' | 'feedback'

let activeTab: AboutTab | null = null
const listeners = new Set<() => void>()

function hasRemoteTarget(): boolean {
  const win = window as unknown as { workbuddyDesktop?: { target?: unknown } }
  return Boolean(win.workbuddyDesktop?.target)
}

export function resolveAboutTab(tab: AboutTab, hasRemote: boolean): AboutTab {
  if (!hasRemote && tab === 'client') return 'server'
  return tab
}

export function getAboutTab(): AboutTab {
  const hasRemote = hasRemoteTarget()
  return resolveAboutTab(activeTab ?? (hasRemote ? 'client' : 'server'), hasRemote)
}

export function setAboutTab(next: AboutTab): void {
  const resolved = resolveAboutTab(next, hasRemoteTarget())
  if (resolved === activeTab) return
  activeTab = resolved
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function useAboutTab(): AboutTab {
  return React.useSyncExternalStore(subscribe, getAboutTab)
}
