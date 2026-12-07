import * as React from 'react'
import { api } from './plugins-shared'
import type { PluginProviderDocumentation, ProviderDocsPayload } from '../../../ui-shared/provider-docs'

const PAGE_SELECTOR = '.page[data-page="docs"]'
const BACKGROUND_COOLDOWN_MS = 30_000

type ScopedProviderDocsResponse = ProviderDocsPayload & {
  unchanged?: boolean
  revision?: string
}

type AppRefresh = {
  getRefreshStatus?: () => { pending: boolean; error: string }
  subscribeRefresh?: (listener: () => void) => () => void
}

let cachedPacks: PluginProviderDocumentation[] | null = null
let cachedRev = ''
let cachedAt = 0
let inflight: Promise<ScopedProviderDocsResponse> | null = null

function fetchProviderDocs(force = false): Promise<ScopedProviderDocsResponse> {
  if (!force && inflight) return inflight
  const path = !force && cachedRev
    ? `/api/plugins?scope=docs&rev=${encodeURIComponent(cachedRev)}`
    : '/api/plugins?scope=docs'
  const req = api<ScopedProviderDocsResponse>('GET', path).finally(() => {
    if (inflight === req) inflight = null
  })
  inflight = req
  return req
}

export function useProviderDocumentation() {
  const [packs, setPacks] = React.useState<PluginProviderDocumentation[]>(() => cachedPacks ?? [])
  const [error, setError] = React.useState('')
  const [loading, setLoading] = React.useState(false)
  const alive = React.useRef(false)
  const sequence = React.useRef(0)

  const load = React.useCallback(async (options?: { force?: boolean; background?: boolean }) => {
    if (
      options?.background
      && cachedPacks !== null
      && Date.now() - cachedAt < BACKGROUND_COOLDOWN_MS
    ) {
      return
    }
    const request = ++sequence.current
    if (alive.current && cachedPacks === null) setLoading(true)
    try {
      const data = await fetchProviderDocs(options?.force === true)
      if (!alive.current || request !== sequence.current) return
      if (typeof data?.revision === 'string' && data.revision) cachedRev = data.revision
      cachedAt = Date.now()
      if (data?.unchanged && cachedPacks !== null) {
        setPacks(cachedPacks)
      } else {
        const next = Array.isArray(data?.providerDocs) ? data.providerDocs : []
        cachedPacks = next
        setPacks(next)
      }
      setError('')
    } catch (cause) {
      if (alive.current && request === sequence.current) {
        setError(cause instanceof Error ? cause.message : String(cause))
      }
    } finally {
      if (alive.current && request === sequence.current) setLoading(false)
    }
  }, [])

  React.useEffect(() => {
    alive.current = true
    const section = document.querySelector(PAGE_SELECTOR)
    const visible = () => !document.hidden && section?.classList.contains('active') === true
    let wasVisible = visible()
    const refreshBackground = () => { if (visible()) void load({ background: true }) }
    const app = (window as unknown as { wbApp?: AppRefresh }).wbApp
    const unsubscribe = app?.subscribeRefresh?.(() => {
      const status = app.getRefreshStatus?.()
      if (status && !status.pending && !status.error) refreshBackground()
    })
    const observer = new MutationObserver(() => {
      const nowVisible = visible()
      if (nowVisible && !wasVisible) void load({ background: false })
      wasVisible = nowVisible
    })
    if (section) observer.observe(section, { attributes: true, attributeFilter: ['class'] })
    document.addEventListener('visibilitychange', refreshBackground)
    const timer = unsubscribe ? null : window.setInterval(refreshBackground, 60_000)
    if (wasVisible) void load()
    return () => {
      alive.current = false
      sequence.current += 1
      observer.disconnect()
      unsubscribe?.()
      document.removeEventListener('visibilitychange', refreshBackground)
      if (timer !== null) window.clearInterval(timer)
    }
  }, [load])

  return { packs, error, loading, load }
}
