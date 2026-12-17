import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { ALL_CLIENTS, AdvancedFiltersPopover, type AdvancedFiltersState } from './source-filters'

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

const EMPTY_FILTERS: AdvancedFiltersState = {
  provider: '',
  model: '',
  client: ALL_CLIENTS,
  clientIp: '',
  apiKey: '',
  origin: '',
  event: '',
}

describe('AdvancedFiltersPopover 触发器与锚点稳定性', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
  })

  it('激活数量在 0 与多项间切换时，不重建触发按钮且弹窗保持打开', async () => {
    let latestFilters: AdvancedFiltersState = EMPTY_FILTERS
    const renderWith = (filters: AdvancedFiltersState) => (
      <AdvancedFiltersPopover
        filters={filters}
        providers={[{ value: 'agy', label: 'Antigravity' }]}
        models={['gemini-2.5-pro']}
        clients={[{ value: 'cursor', label: 'Cursor' }]}
        apiKeys={[{ value: 'k1', label: 'Default Key' }]}
        onChange={patch => {
          latestFilters = { ...latestFilters, ...patch }
          root.render(renderWith(latestFilters))
        }}
        onClearAll={() => {
          latestFilters = EMPTY_FILTERS
          root.render(renderWith(latestFilters))
        }}
      />
    )

    await act(async () => {
      root.render(renderWith(EMPTY_FILTERS))
    })

    const trigger = container.querySelector<HTMLButtonElement>('button[aria-label="筛选条件"]')
    expect(trigger).not.toBeNull()
    expect(trigger?.textContent).toContain('筛选')

    await act(async () => {
      trigger?.click()
    })
    expect(document.body.textContent).toContain('筛选条件')

    // 0 -> 1 项筛选（模拟在弹窗内选择「本机直连」）
    latestFilters = { ...EMPTY_FILTERS, origin: 'local_direct' }
    await act(async () => {
      root.render(renderWith(latestFilters))
    })
    const triggerAfterOne = container.querySelector<HTMLButtonElement>('button[aria-label="筛选条件"]')
    expect(triggerAfterOne).toBe(trigger)
    expect(triggerAfterOne?.textContent).toContain('筛选 (1)')
    expect(document.body.textContent).toContain('筛选条件')
    expect(document.body.textContent).toContain('1 项生效')

    // 1 -> 2 项筛选（再切换其他选项）
    latestFilters = { ...latestFilters, event: 'retry' }
    await act(async () => {
      root.render(renderWith(latestFilters))
    })
    const triggerAfterTwo = container.querySelector<HTMLButtonElement>('button[aria-label="筛选条件"]')
    expect(triggerAfterTwo).toBe(trigger)
    expect(triggerAfterTwo?.textContent).toContain('筛选 (2)')
    expect(document.body.textContent).toContain('筛选条件')
    expect(document.body.textContent).toContain('2 项生效')

    // 2 -> 0 点击弹窗内的「清空全部」
    const clearAll = Array.from(document.querySelectorAll('button')).find(btn => btn.textContent?.trim() === '清空全部')
    expect(clearAll).toBeDefined()
    await act(async () => {
      clearAll?.click()
    })
    const triggerAfterClear = container.querySelector<HTMLButtonElement>('button[aria-label="筛选条件"]')
    expect(triggerAfterClear).toBe(trigger)
    expect(triggerAfterClear?.textContent).toContain('筛选')
    expect(document.body.textContent).toContain('筛选条件')
    expect(document.body.textContent).not.toContain('项生效')
  })
})
