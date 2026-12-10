import * as React from 'react'
import { api, toast } from './plugins-shared'
import { t } from '../i18n'
import type { DocsApiResponse, DocsBundle, DocsSyncMeta } from '../../../ui-shared/docs-bundle'

const PAGE_SELECTOR = '.page[data-page="docs"]'
const REVALIDATE_COOLDOWN_MS = 60_000

type CachedDocsEntry = {
  bundle: DocsBundle
  meta: DocsSyncMeta | null
  rev: string
  loadedAt: number
}

const docsCache = new Map<string, CachedDocsEntry>()
let inflightKey = ''
let inflightRequest: Promise<DocsApiResponse> | null = null

function currentLocale(): string {
  return (window as unknown as { wbI18n?: { locale(): string } }).wbI18n?.locale() || 'zh-Hans'
}

function fetchDocsOnce(locale: string, rev: string): Promise<DocsApiResponse> {
  const path = rev
    ? `/api/docs?locale=${encodeURIComponent(locale)}&rev=${encodeURIComponent(rev)}`
    : `/api/docs?locale=${encodeURIComponent(locale)}`
  if (inflightRequest && inflightKey === path) return inflightRequest
  inflightKey = path
  const req = api<DocsApiResponse>('GET', path).finally(() => {
    if (inflightRequest === req) {
      inflightRequest = null
      inflightKey = ''
    }
  })
  inflightRequest = req
  return req
}

export function useDocsBundle() {
  const initialLocale = currentLocale()
  const initial = docsCache.get(initialLocale)
  const [bundle, setBundle] = React.useState<DocsBundle | null>(() => initial?.bundle ?? null)
  const [meta, setMeta] = React.useState<DocsSyncMeta | null>(() => initial?.meta ?? null)
  const [loading, setLoading] = React.useState(() => !initial?.bundle)
  const [refreshing, setRefreshing] = React.useState(false)
  const [error, setError] = React.useState('')
  const alive = React.useRef(false)
  const seq = React.useRef(0)

  const load = React.useCallback(async (options?: { force?: boolean }) => {
    const locale = currentLocale()
    const cached = docsCache.get(locale)
    if (cached?.bundle && alive.current) {
      setBundle(cached.bundle)
      if (cached.meta) setMeta(cached.meta)
    }
    if (!options?.force && cached?.bundle && Date.now() - cached.loadedAt < REVALIDATE_COOLDOWN_MS) {
      if (alive.current) {
        setLoading(false)
        setError('')
      }
      return
    }
    const request = ++seq.current
    if (alive.current && !cached?.bundle) setLoading(true)
    try {
      const data = await fetchDocsOnce(locale, options?.force ? '' : (cached?.rev ?? ''))
      if (!alive.current || request !== seq.current) return
      const nextRev = typeof data?.revision === 'string' && data.revision
        ? data.revision
        : (cached?.rev ?? '')
      if (data?.unchanged && cached?.bundle) {
        const nextMeta = data.meta ?? cached.meta
        docsCache.set(locale, { ...cached, meta: nextMeta, rev: nextRev, loadedAt: Date.now() })
        setBundle(cached.bundle)
        if (nextMeta) setMeta(nextMeta)
      } else if (data?.bundle) {
        const nextMeta = data.meta ?? null
        docsCache.set(locale, { bundle: data.bundle, meta: nextMeta, rev: nextRev, loadedAt: Date.now() })
        setBundle(data.bundle)
        if (nextMeta) setMeta(nextMeta)
      }
      setError('')
    } catch (cause) {
      if (alive.current && request === seq.current) {
        setError(cause instanceof Error ? cause.message : String(cause))
      }
    } finally {
      if (alive.current && request === seq.current) setLoading(false)
    }
  }, [])

  const refresh = React.useCallback(async () => {
    if (refreshing) return
    setRefreshing(true)
    try {
      const locale = currentLocale()
      const data = await api<DocsApiResponse>('POST', '/api/docs/refresh', { locale })
      if (!alive.current) return
      const nextRev = typeof data?.revision === 'string' ? data.revision : ''
      if (data?.bundle) {
        const nextMeta = data.meta ?? null
        docsCache.set(locale, { bundle: data.bundle, meta: nextMeta, rev: nextRev, loadedAt: Date.now() })
        setBundle(data.bundle)
        if (nextMeta) setMeta(nextMeta)
      }
      setError('')
      if (data?.error) {
        toast(t('检查文档更新失败：{error}', { error: data.error }), 'err')
      } else if (data?.updated) {
        toast(t('已从官网同步最新文档'), 'ok')
      } else {
        toast(t('当前文档已是最新版本'), 'ok')
      }
    } catch (cause) {
      if (!alive.current) return
      const msg = cause instanceof Error ? cause.message : String(cause)
      toast(t('检查文档更新失败：{error}', { error: msg }), 'err')
    } finally {
      if (alive.current) setRefreshing(false)
    }
  }, [refreshing])

  React.useEffect(() => {
    alive.current = true
    const section = document.querySelector(PAGE_SELECTOR)
    const isActive = () => !document.hidden && section?.classList.contains('active') === true
    let wasActive = isActive()
    const observer = new MutationObserver(() => {
      const nowActive = isActive()
      if (nowActive && !wasActive) void load()
      wasActive = nowActive
    })
    if (section) observer.observe(section, { attributes: true, attributeFilter: ['class'] })
    void load()
    return () => {
      alive.current = false
      seq.current += 1
      observer.disconnect()
    }
  }, [load])

  return { bundle, meta, loading, refreshing, error, load, refresh }
}
