import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TooltipProvider } from '@ui'
import { RequestDebugSwitch } from './request-raw-panes'
import { getSnapshot, renderDebug } from './settings-state'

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

describe('RequestDebugSwitch 与 renderDebug 轻量响应', () => {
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
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
  })

  it('轻量或保存响应缺少 count/limit 时保留既有缓存数值', () => {
    renderDebug({ debugMode: true, count: 42, limit: 500 })
    expect(getSnapshot().debug).toEqual({ status: 'ready', mode: 'all', on: true, count: 42, limit: 500 })

    renderDebug({ debugMode: false })
    expect(getSnapshot().debug).toEqual({ status: 'ready', mode: 'off', on: false, count: 42, limit: 500 })
  })

  it('已有 ready 状态时打开详情开关立即可交互且静默走 lightweight 校准', async () => {
    renderDebug({ debugMode: true, count: 12, limit: 500 })

    let resolveGet: ((value: unknown) => void) | undefined
    const getDebug = vi.fn(
      () => new Promise(resolve => {
        resolveGet = resolve
      }),
    )
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { getDebug }

    await act(async () => {
      root.render(
        <TooltipProvider>
          <RequestDebugSwitch />
        </TooltipProvider>,
      )
    })

    const sw = container.querySelector('[role="switch"]')
    expect(sw?.getAttribute('aria-checked')).toBe('true')
    expect(sw?.getAttribute('aria-disabled')).not.toBe('true')
    expect(container.querySelector('[aria-label="正在读取…"]')).toBeNull()
    expect(getDebug).toHaveBeenCalledWith({ lightweight: true })

    await act(async () => {
      resolveGet?.({ debugMode: false })
    })
    expect(container.querySelector('[role="switch"]')?.getAttribute('aria-checked')).toBe('false')
  })
})
