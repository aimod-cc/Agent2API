export type DocsSlot = 'addresses' | 'providers'

export type DocsPageItem = {
  id: string
  title: string
  description: string
  path?: string
  slot?: DocsSlot
  markdown: string
}

export type DocsGroup = {
  id: string
  title: string
  pages: DocsPageItem[]
}

export type DocsSection = {
  id: string
  title: string
  description: string
  groups: DocsGroup[]
}

export type DocsBundle = {
  schemaVersion: number
  locale: string
  revision: string
  updatedAt: string
  sections: DocsSection[]
}

export type DocsSyncMeta = {
  requestedLocale: string
  resolvedLocale: string
  fallback: boolean
  source: 'builtin' | 'remote'
  revision: string
  updatedAt: string
  syncedAt: number
  checkedAt: number
  refreshing: boolean
  lastError: string
}

export type DocsApiResponse = {
  unchanged?: boolean
  revision?: string
  bundle?: DocsBundle
  meta?: DocsSyncMeta
  updated?: boolean
  message?: string
  error?: string
}
