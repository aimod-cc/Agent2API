import { describe, expect, it } from 'vitest'
import {
  DEFAULT_KEY_LIST_FILTERS,
  KEY_EXPIRING_SOON_MS,
  computeKeyFilterCounts,
  countExtraKeyFilters,
  hasActiveKeyFilters,
  isKeyActiveConcurrent,
  isKeyExpiredAt,
  isKeyExpiringSoonAt,
  isKeyUsageExceeded,
  isKeyUsageNearLimit,
  matchesKeyFilters,
  type KeyFilterItem,
  type KeyListFilters,
} from '../../../../ui-shared/keys-filter'

const NOW = 1_750_000_000_000
const DAY = 24 * 60 * 60 * 1000

const SAMPLE_KEYS: KeyFilterItem[] = [
  // 0: 启用、已达上限、永久、正在并发、有并发上限
  {
    enabled: true,
    expiresAt: null,
    maxConcurrent: 5,
    inFlight: 2,
    usageLimit: { metric: 'tokens', daily: 100_000 },
    usage: {
      daily: { tokens: 100_000, requests: 20 },
      weekly: { tokens: 100_000, requests: 20 },
      monthly: { tokens: 100_000, requests: 20 },
      total: { tokens: 100_000, requests: 20 },
      exceeded: true,
    },
  },
  // 1: 启用、即将超限（90%）、即将到期（3 天后）、无并发限制但有运行中并发
  {
    enabled: true,
    expiresAt: NOW + 3 * DAY,
    maxConcurrent: null,
    inFlight: 1,
    usageLimit: { metric: 'requests', daily: 100 },
    usage: {
      daily: { tokens: 5000, requests: 90 },
      weekly: { tokens: 5000, requests: 90 },
      monthly: { tokens: 5000, requests: 90 },
      total: { tokens: 5000, requests: 90 },
      exceeded: false,
    },
  },
  // 2: 启用、不限量、已到期、无并发、限提供商
  {
    enabled: true,
    expiresAt: NOW - DAY,
    expired: true,
    allowedProviders: ['openai'],
    inFlight: 0,
    usageLimit: null,
    usage: null,
  },
  // 3: 已停用、不限量、远期有效（30 天后）、即使有残留 inFlight 也不算运行中并发
  {
    enabled: false,
    expiresAt: NOW + 30 * DAY,
    inFlight: 3,
    maxConcurrent: null,
    usageLimit: null,
    usage: null,
  },
]

describe('网关 Key 多维组合筛选与分面计数', () => {
  it('正确判定过期、即将到期、已达上限、即将超限与正在并发', () => {
    expect(isKeyUsageExceeded(SAMPLE_KEYS[0])).toBe(true)
    expect(isKeyUsageNearLimit(SAMPLE_KEYS[0])).toBe(false)
    expect(isKeyActiveConcurrent(SAMPLE_KEYS[0])).toBe(true)

    expect(isKeyUsageExceeded(SAMPLE_KEYS[1])).toBe(false)
    expect(isKeyUsageNearLimit(SAMPLE_KEYS[1])).toBe(true)
    expect(isKeyExpiringSoonAt(SAMPLE_KEYS[1], NOW)).toBe(true)
    expect(isKeyActiveConcurrent(SAMPLE_KEYS[1])).toBe(true)

    expect(isKeyExpiredAt(SAMPLE_KEYS[2], NOW)).toBe(true)
    expect(isKeyExpiringSoonAt(SAMPLE_KEYS[2], NOW)).toBe(false)

    // 停用 Key 不算正在并发
    expect(isKeyActiveConcurrent(SAMPLE_KEYS[3])).toBe(false)
    // 超过即将到期窗口不算即将到期
    expect(isKeyExpiringSoonAt({ expiresAt: NOW + KEY_EXPIRING_SOON_MS + 1000 }, NOW)).toBe(false)
  })

  it('支持多条件组合过滤（启用状态 + 用量 + 有效期 + 并发 + 受限）', () => {
    const f1: KeyListFilters = {
      ...DEFAULT_KEY_LIST_FILTERS,
      status: 'enabled',
      usage: 'exceeded',
      concurrency: 'active',
    }
    expect(SAMPLE_KEYS.filter(k => matchesKeyFilters(k, f1, NOW))).toEqual([SAMPLE_KEYS[0]])

    const f2: KeyListFilters = {
      ...DEFAULT_KEY_LIST_FILTERS,
      status: 'enabled',
      usage: 'near_limit',
      expiry: 'expiring_soon',
    }
    expect(SAMPLE_KEYS.filter(k => matchesKeyFilters(k, f2, NOW))).toEqual([SAMPLE_KEYS[1]])

    const f3: KeyListFilters = {
      ...DEFAULT_KEY_LIST_FILTERS,
      usage: 'unlimited',
      restrictedOnly: true,
    }
    expect(SAMPLE_KEYS.filter(k => matchesKeyFilters(k, f3, NOW))).toEqual([SAMPLE_KEYS[2]])
  })

  it('分面计数按其余已选条件实时收敛并保持同维度可切换', () => {
    const base = computeKeyFilterCounts(SAMPLE_KEYS, DEFAULT_KEY_LIST_FILTERS, NOW)
    expect(base.status).toEqual({ all: 4, enabled: 3, disabled: 1 })
    expect(base.usage).toEqual({ all: 4, exceeded: 1, near_limit: 1, limited: 2, unlimited: 2 })
    expect(base.expiry).toEqual({ all: 4, expired: 1, expiring_soon: 1, permanent: 1 })
    expect(base.concurrency).toEqual({ all: 4, active: 2, capped: 1 })
    expect(base.restrictedOnly).toBe(3)

    // 选中「已停用」后，其余维度计数收敛到停用集合，但 status 仍保留全部/启用中/已停用供切换
    const disabledOnly: KeyListFilters = { ...DEFAULT_KEY_LIST_FILTERS, status: 'disabled' }
    const scoped = computeKeyFilterCounts(SAMPLE_KEYS, disabledOnly, NOW)
    expect(scoped.status).toEqual({ all: 4, enabled: 3, disabled: 1 })
    expect(scoped.usage.unlimited).toBe(1)
    expect(scoped.usage.exceeded).toBe(0)
    expect(scoped.concurrency.active).toBe(0)
  })

  it('正确统计生效筛选与更多筛选徽标数', () => {
    expect(hasActiveKeyFilters(DEFAULT_KEY_LIST_FILTERS)).toBe(false)
    expect(countExtraKeyFilters(DEFAULT_KEY_LIST_FILTERS)).toBe(0)

    const quickOnly: KeyListFilters = {
      ...DEFAULT_KEY_LIST_FILTERS,
      status: 'enabled',
      usage: 'exceeded',
      expiry: 'expired',
      concurrency: 'active',
      restrictedOnly: true,
    }
    expect(hasActiveKeyFilters(quickOnly)).toBe(true)
    expect(countExtraKeyFilters(quickOnly)).toBe(0)

    const extra: KeyListFilters = {
      ...DEFAULT_KEY_LIST_FILTERS,
      usage: 'near_limit',
      expiry: 'permanent',
      concurrency: 'capped',
    }
    expect(countExtraKeyFilters(extra)).toBe(3)
  })
})
