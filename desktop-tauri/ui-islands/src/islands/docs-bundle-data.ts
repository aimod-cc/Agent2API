import * as React from 'react'
import { api, toast } from './plugins-shared'
import { t } from '../i18n'
import type { DocsApiResponse, DocsBundle, DocsSyncMeta } from '../../../ui-shared/docs-bundle'

const PAGE_SELECTOR = '.page[data-page="docs"]'

function currentLocale(): string {
  return (window as unknown as { wbI18n?: { locale(): string } }).wbI18n?.locale() || 'zh-Hans'
}

export function useDocsBundle() {
  const [bundle, setBundle] = React.useState<DocsBundle | null>(null)
  const [meta, setMeta] = React.useState<DocsSyncMeta | null>(null)
  const [loading, setLoading] = React.useState(true)
  const [refreshing, setRefreshing] = React.useState(false)
  const [error, setError] = React.useState('')
  const alive = React.useRef(false)
  const seq = React.useRef(0)

  const load = React.useCallback(async () => {
    const request = ++seq.current
    if (alive.current) setLoading(true)
    try {
      const locale = encodeURIComponent(currentLocale())
      const data = await api<DocsApiResponse>('GET', `/api/docs?locale=${locale}`)
      if (!alive.current || request !== seq.current) return
      if (data?.bundle) setBundle(data.bundle)
      if (data?.meta) setMeta(data.meta)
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
      const data = await api<DocsApiResponse>('POST', '/api/docs/refresh', { locale: currentLocale() })
      if (!alive.current) return
      if (data?.bundle) setBundle(data.bundle)
      if (data?.meta) setMeta(data.meta)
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
    const visible = () => !document.hidden && section?.classList.contains('active') === true
    const refreshIfVisible = () => { if (visible()) void load() }
    const observer = new MutationObserver(refreshIfVisible)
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
