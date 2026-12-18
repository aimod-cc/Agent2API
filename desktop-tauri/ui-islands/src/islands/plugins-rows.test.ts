import { describe, expect, it } from 'vitest'
import {
  formatPluginUpdatedFull,
  formatPluginUpdatedShort,
  parsePluginPublishedAtMs,
} from '../../../ui-shared/plugins-store'
import { sortRows, type UnifiedPluginRow } from './plugins-rows'

function makeStoreRow(overrides: Partial<{
  id: string
  name: string
  downloads: number
  stars: number
  installed: boolean
  publishedAt: string | null
}>): UnifiedPluginRow {
  const id = overrides.id ?? 'test-plugin'
  const publishedAt = overrides.publishedAt ?? null
  return {
    kind: 'native-store',
    item: {
      id,
      name: overrides.name ?? id,
      description: '',
      version: '1.0.0',
      platforms: [],
      publishedAt,
    } as never,
    key: `native-store:${id}`,
    selectionKey: `pack:${id}`,
    bucket: 'community',
    installed: overrides.installed ?? false,
    updatable: false,
    errored: false,
    name: overrides.name ?? id,
    stars: overrides.stars ?? 0,
    downloads: overrides.downloads ?? 0,
    publishedAt,
    publishedAtMs: parsePluginPublishedAtMs(publishedAt),
    searchText: id,
  }
}

describe('plugins updated-time helpers', () => {
  it('parses valid ISO timestamps and falls back to 0 for missing/invalid values', () => {
    expect(parsePluginPublishedAtMs('2026-12-18T02:15:00Z')).toBe(Date.parse('2026-12-18T02:15:00Z'))
    expect(parsePluginPublishedAtMs('  2026-12-18T02:15:00Z  ')).toBe(Date.parse('2026-12-18T02:15:00Z'))
    expect(parsePluginPublishedAtMs(null)).toBe(0)
    expect(parsePluginPublishedAtMs(undefined)).toBe(0)
    expect(parsePluginPublishedAtMs('')).toBe(0)
    expect(parsePluginPublishedAtMs('not-a-date')).toBe(0)
  })

  it('formats short relative and date labels accurately', () => {
    const now = Date.parse('2026-12-18T10:00:00Z')
    expect(formatPluginUpdatedShort('2026-12-18T09:30:00Z', undefined, now)).toBe('刚刚更新')
    expect(formatPluginUpdatedShort('2026-12-18T06:00:00Z', undefined, now)).toBe('4 小时前更新')
    expect(formatPluginUpdatedShort('2026-12-15T10:00:00Z', undefined, now)).toBe('3 天前更新')
    expect(formatPluginUpdatedShort('2026-10-05T10:00:00Z', undefined, now)).toBe('10-05 更新')
    expect(formatPluginUpdatedShort('2025-11-20T10:00:00Z', undefined, now)).toBe('2025-11-20 更新')
    expect(formatPluginUpdatedShort(null, undefined, now)).toBeNull()
    expect(formatPluginUpdatedShort('invalid', undefined, now)).toBeNull()
  })

  it('formats full timestamp for tooltips and returns null for invalid values', () => {
    expect(formatPluginUpdatedFull('2026-12-18T02:15:00Z')).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/)
    expect(formatPluginUpdatedFull(null)).toBeNull()
    expect(formatPluginUpdatedFull('')).toBeNull()
  })
})

describe('sortRows with updated sort key', () => {
  it('sorts by publishedAt descending and places items without timestamps last', () => {
    const rows: UnifiedPluginRow[] = [
      makeStoreRow({ id: 'no-date-high-dl', name: 'NoDateHigh', downloads: 99999, publishedAt: null }),
      makeStoreRow({ id: 'old', name: 'Old', downloads: 5000, publishedAt: '2026-11-01T00:00:00Z' }),
      makeStoreRow({ id: 'newest', name: 'Newest', downloads: 10, publishedAt: '2026-12-18T02:00:00Z' }),
      makeStoreRow({ id: 'mid-low-dl', name: 'MidLow', downloads: 100, publishedAt: '2026-12-10T00:00:00Z' }),
      makeStoreRow({ id: 'mid-high-dl', name: 'MidHigh', downloads: 800, publishedAt: '2026-12-10T00:00:00Z' }),
      makeStoreRow({ id: 'no-date-low-dl', name: 'NoDateLow', downloads: 50, publishedAt: null }),
    ]

    const sorted = sortRows(rows, 'updated')
    expect(sorted.map(r => r.name)).toEqual([
      'Newest',
      'MidHigh',
      'MidLow',
      'Old',
      'NoDateHigh',
      'NoDateLow',
    ])
  })
})
