import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'

function makeEntries(count: number, prefix: string) {
  return Array.from({ length: count }, (_, idx) => ({
    id: `${prefix}-${idx + 1}`,
    ts: 1_760_000_000_000 - idx * 1000,
    status: 200,
    ok: true,
    provider: 'openai',
    model: 'gpt-4o-mini',
    durationMs: 120,
    stream: false,
  }))
}

describe('RequestsPage 切页回顶与静默刷新滚动行为', () => {
  const queries: string[] = []

  beforeEach(() => {
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
    queries.length = 0
    document.body.innerHTML = '<section class="page active" data-page="requests"></section>'
    Object.defineProperty(window, 'workbuddyDesktop', {
      configurable: true,
      writable: true,
      value: {
        getStatsRequests: vi.fn(async (query: string) => {
          queries.push(query)
          return {
            entries: makeEntries(20, `batch-${queries.length}`),
            total: 120,
            matched: 120,
            running: 0,
            requestLogEnabled: true,
          }
        }),
        getStatsRequestFilters: vi.fn(async () => ({
          providers: [],
          models: [],
          clients: [],
          apiKeys: [],
        })),
      },
    })
    Object.defineProperty(window, 'wbApp', {
      configurable: true,
      writable: true,
      value: { currentPage: 'requests', showPage: vi.fn() },
    })
  })

  afterEach(() => {
    vi.restoreAllMocks()
    document.body.innerHTML = ''
  })

  it('切回请求日志触发非静默 load() 时滚回当前页顶部且保留分页，静默刷新不打断阅读位置', async () => {
    await import('./requests-page')
    await act(async () => {
      window.dispatchEvent(new CustomEvent('wb:page', { detail: 'requests' }))
      await Promise.resolve()
      await Promise.resolve()
    })

    const list = document.getElementById('req-list') as HTMLDivElement | null
    expect(list).not.toBeNull()
    expect(queries.length).toBeGreaterThanOrEqual(1)

    // 切到第 2 页
    const nextBtn = Array.from(document.querySelectorAll('button')).find(
      btn => btn.textContent?.trim() === '下一页',
    )
    expect(nextBtn).toBeTruthy()
    await act(async () => {
      nextBtn!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    const page2Query = queries[queries.length - 1]
    const page2Offset = new URLSearchParams(page2Query).get('offset')
    expect(Number(page2Offset)).toBeGreaterThan(0)

    // 模拟用户在第 2 页向下滚动后，后台静默刷新：应保持滚动位置
    list!.scrollTop = 240
    await act(async () => {
      await window.wbRequestsPanel?.load({ silent: true })
    })
    expect(list!.scrollTop).toBe(240)
    expect(new URLSearchParams(queries[queries.length - 1]).get('offset')).toBe(page2Offset)

    // 模拟从其他页面切回请求日志（app.js 调用 wbRequestsPanel.load()）：
    // 只滚回当前页顶部（scrollTop = 0），不重置分页 offset
    list!.scrollTop = 360
    await act(async () => {
      await window.wbRequestsPanel?.load()
    })
    expect(list!.scrollTop).toBe(0)
    expect(new URLSearchParams(queries[queries.length - 1]).get('offset')).toBe(page2Offset)
  })

  it('超过 30 条启用虚拟滚动时，切回请求日志仍能回顶并保持静默刷新位置', async () => {
    const origRect = HTMLElement.prototype.getBoundingClientRect
    const origRO = globalThis.ResizeObserver
    class StubRO { observe() {} unobserve() {} disconnect() {} }
    globalThis.ResizeObserver = StubRO as unknown as typeof ResizeObserver
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.id === 'req-list') {
        return { width: 1000, height: 480, top: 0, left: 0, bottom: 480, right: 1000, x: 0, y: 0, toJSON() {} }
      }
      return { width: 1000, height: 48, top: 0, left: 0, bottom: 48, right: 1000, x: 0, y: 0, toJSON() {} }
    }
    try {
      const desk = (window as unknown as { workbuddyDesktop: { getStatsRequests: unknown } }).workbuddyDesktop
      desk.getStatsRequests = vi.fn(async () => ({
        entries: makeEntries(40, 'virt'),
        total: 40,
        matched: 40,
        running: 0,
        requestLogEnabled: true,
      }))
      vi.resetModules()
      await import('./requests-page')
      await act(async () => {
        window.dispatchEvent(new CustomEvent('wb:page', { detail: 'requests' }))
        await Promise.resolve()
        await Promise.resolve()
      })
      const list = document.getElementById('req-list') as HTMLDivElement | null
      expect(list).not.toBeNull()
      list!.scrollTop = 480
      const app = window.wbApp as { currentPage: string }
      app.currentPage = 'overview'
      act(() => { window.dispatchEvent(new CustomEvent('wb:page', { detail: 'overview' })) })
      app.currentPage = 'requests'
      await act(async () => {
        window.dispatchEvent(new CustomEvent('wb:page', { detail: 'requests' }))
        await window.wbRequestsPanel?.load()
      })
      expect(list!.scrollTop).toBe(0)
      list!.scrollTop = 360
      await act(async () => {
        await window.wbRequestsPanel?.load({ silent: true })
      })
      expect(list!.scrollTop).toBe(360)
    } finally {
      HTMLElement.prototype.getBoundingClientRect = origRect
      globalThis.ResizeObserver = origRO
    }
  })

  it('page-logs.css 的 .log-list 禁用浏览器的滚动锚定以防顶部插入新请求时自动下滚', () => {
    const css = readFileSync(resolve(process.cwd(), '../ui/css/page-logs.css'), 'utf-8')
    const match = css.match(/\.log-list\s*\{[\s\S]*?\}/)
    expect(match?.[0]).toContain('overflow-anchor: none;')
  })
})
