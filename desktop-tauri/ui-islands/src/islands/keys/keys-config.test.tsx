import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import {
  MAX_KEY_CONCURRENT,
  draftFromLimit,
  escapeHtml,
  formatCompactTokens,
  formatDateTimeLocalInput,
  formatMetricShort,
  generatePreviewKey,
  isKeyExpired,
  isKeyRestricted,
  normalizeListMode,
  parseDateTimeLocalInput,
  parseMaxConcurrentDraft,
  parseUsageDraft,
  type KeyEntry,
  type KeyUsageLimit,
} from './keys-types'
import { ConcurrencyCell, UsageCell } from './keys-usage-limit'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function installI18nStub() {
  window.wbI18n = {
    t(key: string, params?: Record<string, string | number>) {
      if (!params) return key
      return key.replace(/\{(\w+)\}/g, (_, k: string) =>
        Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
      )
    },
    locale: () => 'zh-CN',
    rawLocale: () => 'zh-CN',
    setLocale: () => {},
    sweep: () => {},
    LOCALES: [],
  }
}

describe('网关密钥权限与配置：核心校验与换算逻辑', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    delete window.wbI18n
  })

  it('normalizeListMode 准确识别黑名单/白名单并容错大小写与空白', () => {
    expect(normalizeListMode('deny')).toBe('deny')
    expect(normalizeListMode('  DENY  ')).toBe('deny')
    expect(normalizeListMode('allow')).toBe('allow')
    expect(normalizeListMode('')).toBe('allow')
    expect(normalizeListMode(undefined)).toBe('allow')
  })

  it('isKeyRestricted 覆盖提供商/账号/路由组/模型/并发/用量六大权限维度', () => {
    const openKey: KeyEntry = { id: 'k-open', enabled: true }
    expect(isKeyRestricted(openKey)).toBe(false)

    expect(isKeyRestricted({ id: 'k1', allowedProviders: ['workbuddy'] })).toBe(true)
    expect(isKeyRestricted({ id: 'k2', allowedAccounts: ['acc-1'] })).toBe(true)
    expect(isKeyRestricted({ id: 'k3', allowedRoutingGroups: ['grp-1'] })).toBe(true)
    expect(isKeyRestricted({ id: 'k4', allowedModels: ['gpt-5'] })).toBe(true)
    expect(isKeyRestricted({ id: 'k5', maxConcurrent: 3 })).toBe(true)
    expect(isKeyRestricted({ id: 'k6', usageLimit: { metric: 'tokens', daily: 100_000 } })).toBe(true)

    // 空数组或 0 并发不算受限
    expect(
      isKeyRestricted({
        id: 'k7',
        allowedProviders: [],
        allowedAccounts: [],
        allowedRoutingGroups: [],
        allowedModels: [],
        maxConcurrent: 0,
        usageLimit: { metric: 'tokens', daily: null },
      }),
    ).toBe(false)
  })

  it('isKeyExpired 与到期时间解析正确处理过期、未来与永久有效', () => {
    expect(isKeyExpired({ id: 'k1', expiresAt: null })).toBe(false)
    expect(isKeyExpired({ id: 'k2', expired: true })).toBe(true)
    expect(isKeyExpired({ id: 'k3', expiresAt: Date.now() - 1000 })).toBe(true)
    expect(isKeyExpired({ id: 'k4', expiresAt: Date.now() + 60_000 })).toBe(false)

    expect(parseDateTimeLocalInput('   ')).toEqual({ ok: true, value: null })
    expect(parseDateTimeLocalInput('not-a-date')).toEqual({ ok: false, error: '请输入有效的到期时间' })

    const targetMs = new Date(2026, 11, 20, 14, 30).getTime()
    const formatted = formatDateTimeLocalInput(targetMs)
    expect(formatted).toBe('2026-12-20T14:30')
    expect(parseDateTimeLocalInput(formatted)).toEqual({ ok: true, value: targetMs })
  })

  it('parseMaxConcurrentDraft 严格校验整数、零值不限与并发上限', () => {
    expect(parseMaxConcurrentDraft('')).toEqual({ ok: true, value: null })
    expect(parseMaxConcurrentDraft('0')).toEqual({ ok: true, value: null })
    expect(parseMaxConcurrentDraft('5')).toEqual({ ok: true, value: 5 })
    expect(parseMaxConcurrentDraft(String(MAX_KEY_CONCURRENT))).toEqual({ ok: true, value: MAX_KEY_CONCURRENT })

    expect(parseMaxConcurrentDraft('-1').ok).toBe(false)
    expect(parseMaxConcurrentDraft('2.5').ok).toBe(false)
    expect(parseMaxConcurrentDraft('abc').ok).toBe(false)
    const tooLarge = parseMaxConcurrentDraft(String(MAX_KEY_CONCURRENT + 1))
    expect(tooLarge.ok).toBe(false)
    if (!tooLarge.ok) expect(tooLarge.error).toContain('10,000')
  })

  it('draftFromLimit 与 parseUsageDraft 实现 Token(个/万/亿) 与请求次数的双向校验转换', () => {
    const tokenLimit: KeyUsageLimit = {
      metric: 'tokens',
      daily: 50_000,
      weekly: null,
      monthly: 200_000_000,
      total: 12_345,
    }
    const draft = draftFromLimit(tokenLimit)
    expect(draft.mode).toBe('tokens')
    expect(draft.fields.daily).toEqual({ amount: '5', unit: 'wan' })
    expect(draft.fields.monthly).toEqual({ amount: '2', unit: 'yi' })
    expect(draft.fields.total).toEqual({ amount: '12345', unit: 'unit' })

    expect(parseUsageDraft(draft)).toEqual({ ok: true, value: tokenLimit })

    // 请求次数不允许小数
    const reqDraft = draftFromLimit({ metric: 'requests', daily: 100 })
    expect(reqDraft.mode).toBe('requests')
    reqDraft.fields.daily.amount = '12.5'
    const badReq = parseUsageDraft(reqDraft)
    expect(badReq.ok).toBe(false)
    if (!badReq.ok) expect(badReq.error).toContain('正整数')

    // 选择了限制模式但所有周期都留空时报错
    const emptyDraft = draftFromLimit(null)
    emptyDraft.mode = 'tokens'
    expect(parseUsageDraft(emptyDraft).ok).toBe(false)

    // 不限制模式直接返回 null
    expect(parseUsageDraft(draftFromLimit(null))).toEqual({ ok: true, value: null })
  })

  it('generatePreviewKey 与格式化/转义工具符合安全契约', () => {
    const k1 = generatePreviewKey()
    const k2 = generatePreviewKey()
    expect(k1).toMatch(/^sk-a2a-[0-9a-f]{32}$/)
    expect(k2).toMatch(/^sk-a2a-[0-9a-f]{32}$/)
    expect(k1).not.toBe(k2)

    expect(formatCompactTokens(950)).toBe('950')
    expect(formatCompactTokens(25_000)).toBe('2.5万')
    expect(formatCompactTokens(150_000_000)).toBe('1.5亿')
    expect(formatMetricShort('requests', 1200)).toBe('1,200 次')
    expect(escapeHtml(`<script>"a"&'b'</script>`)).toBe('&lt;script&gt;&quot;a&quot;&amp;&#39;b&#39;&lt;/script&gt;')
  })
})

describe('网关密钥权限与配置：并发与用量展示组件', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
  })

  it('ConcurrencyCell 正确区分不限、运行中与已满状态', async () => {
    await act(async () => {
      root.render(<ConcurrencyCell entry={{ id: 'k1', enabled: true, maxConcurrent: null }} />)
    })
    expect(container.textContent).toContain('不限')

    await act(async () => {
      root.render(<ConcurrencyCell entry={{ id: 'k2', enabled: true, maxConcurrent: 3, inFlight: 3 }} />)
    })
    expect(container.textContent).toContain('3 / 3')
    expect(container.textContent).toContain('已满')

    await act(async () => {
      root.render(<ConcurrencyCell entry={{ id: 'k3', enabled: false, maxConcurrent: 3, inFlight: 3 }} />)
    })
    expect(container.textContent).not.toContain('已满')
  })

  it('UsageCell 正确展示不限已用摘要与超限告警进度条', async () => {
    await act(async () => {
      root.render(
        <UsageCell
          entry={{
            id: 'k1',
            usageLimit: null,
            usage: {
              daily: { tokens: 1000, requests: 2 },
              weekly: { tokens: 1000, requests: 2 },
              monthly: { tokens: 1000, requests: 2 },
              total: { tokens: 50_000, requests: 12 },
              exceeded: false,
            },
          }}
        />,
      )
    })
    expect(container.textContent).toContain('不限')
    expect(container.textContent).toContain('已用 5万 · 12 次')
    expect(container.textContent).toContain('今日 1,000 tokens · 2 次')

    await act(async () => {
      root.render(
        <UsageCell
          entry={{
            id: 'k2',
            usageLimit: { metric: 'tokens', daily: 100_000 },
            usage: {
              daily: { tokens: 120_000, requests: 20 },
              weekly: { tokens: 120_000, requests: 20 },
              monthly: { tokens: 120_000, requests: 20 },
              total: { tokens: 120_000, requests: 20 },
              exceeded: true,
              exceededPeriod: 'daily',
              exceededReason: '已超出每日 Token 上限',
            },
          }}
        />,
      )
    })
    expect(container.textContent).toContain('已达上限')
    expect(container.textContent).toContain('12万 / 10万')
    expect(container.textContent).toContain('今日 12万 tokens · 20 次')

    await act(async () => {
      root.render(
        <UsageCell
          entry={{
            id: 'k3',
            usageLimit: { metric: 'tokens', total: 1_000_000 },
            usage: {
              daily: { tokens: 0, requests: 0 },
              weekly: { tokens: 50_000, requests: 5 },
              monthly: { tokens: 50_000, requests: 5 },
              total: { tokens: 50_000, requests: 5 },
              exceeded: false,
            },
          }}
        />,
      )
    })
    expect(container.textContent).toContain('5万 / 100万')
    expect(container.textContent).not.toContain('今日')
  })
})
