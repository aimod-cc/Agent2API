import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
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
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1024)
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(768)
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.tagName === 'BUTTON') {
        return {
          x: 20, y: 20, top: 20, left: 20, right: 220, bottom: 52, width: 200, height: 32,
          toJSON: () => ({}),
        } as DOMRect
      }
      return {
        x: 0, y: 0, top: 0, left: 0, right: 1024, bottom: 768, width: 1024, height: 768,
        toJSON: () => ({}),
      } as DOMRect
    })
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
    vi.restoreAllMocks()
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

  it('API Key 下拉完整渲染全部去重选项，搜索过滤与父组件重渲染后仍保持完整', async () => {
    const apiKeys = [
      ...Array.from({ length: 30 }, (_, idx) => ({
        value: `key:k-${idx + 1}`,
        label: `Key-${String(idx + 1).padStart(2, '0')}`,
      })),
      { value: 'key:k-5', label: 'Key-05 Duplicate' },
    ]
    const renderWith = (filters: AdvancedFiltersState, tick = 0) => (
      <div data-tick={tick}>
        <AdvancedFiltersPopover
          filters={filters}
          providers={[{ value: 'agy', label: 'Antigravity' }]}
          models={['gemini-2.5-pro']}
          clients={[{ value: 'cursor', label: 'Cursor' }]}
          apiKeys={apiKeys}
          onChange={() => {}}
          onClearAll={() => {}}
        />
      </div>
    )

    await act(async () => {
      root.render(renderWith(EMPTY_FILTERS, 0))
    })

    const trigger = container.querySelector<HTMLButtonElement>('button[aria-label="筛选条件"]')
    await act(async () => {
      trigger?.click()
    })
    const keyTrigger = document.getElementById('req-apiKey') as HTMLButtonElement | null
    expect(keyTrigger).not.toBeNull()
    await act(async () => {
      keyTrigger?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
      keyTrigger?.click()
      await new Promise(resolve => setTimeout(resolve, 30))
    })

    const listItems = () => Array.from(document.querySelectorAll('[data-slot="combobox-list"] [data-slot="combobox-item"]'))
    expect(listItems()).toHaveLength(31)
    expect(listItems().map(item => item.textContent?.trim())).toContain('Key-30')
    expect(listItems().map(item => item.textContent?.trim())).not.toContain('Key-05 Duplicate')

    const input = document.querySelector<HTMLInputElement>('[data-slot="combobox-input"]')
    expect(input).not.toBeNull()
    const setInput = (next: string) => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
      setter?.call(input, next)
      input?.dispatchEvent(new Event('input', { bubbles: true }))
    }

    await act(async () => {
      setInput('Key-27')
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    expect(listItems().map(item => item.textContent?.trim())).toEqual(['Key-27'])

    await act(async () => {
      setInput('')
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    expect(listItems()).toHaveLength(31)

    await act(async () => {
      root.render(renderWith(EMPTY_FILTERS, 1))
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    expect(listItems()).toHaveLength(31)
  })
})
