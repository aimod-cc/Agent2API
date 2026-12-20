import * as React from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SafeguardsPanel } from './settings-safeguards'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

describe('SafeguardsPanel', () => {
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  afterEach(async () => {
    if (root) {
      await act(async () => { root?.unmount() })
      root = null
    }
    host?.remove()
    host = null
    delete (window as { workbuddyDesktop?: unknown }).workbuddyDesktop
  })

  it('读取当前配置并支持切换开关与保存审核模型和超时', async () => {
    let state = { enabled: false, classifierModel: '', timeoutSecs: 20 }
    const getSafeguards = vi.fn(async () => ({ ...state }))
    const saveSafeguards = vi.fn(async (patch: Record<string, unknown>) => {
      state = { ...state, ...patch } as typeof state
      return { ...state }
    })
    const getModelManage = vi.fn(async () => ({
      models: [{ id: 'claude-haiku-4-5', enabled: true, aliases: ['haiku-fast'] }],
      mappings: [{ alias: 'fast-route', enabled: true }],
    }))
    const getRoutingGroups = vi.fn(async () => ({
      groups: [{ group: { id: 'g1', name: '轻量组', model: 'fast-group' }, revision: '1' }],
    }))
    ;(window as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      getSafeguards,
      saveSafeguards,
      getModelManage,
      getRoutingGroups,
    }

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root?.render(<SafeguardsPanel active />)
    })
    await flush()

    expect(getSafeguards).toHaveBeenCalledTimes(1)
    const optionValues = Array.from(host.querySelectorAll('datalist option')).map(el => el.getAttribute('value'))
    expect(optionValues).toEqual(['claude-haiku-4-5', 'fast-group', 'fast-route', 'haiku-fast'])
    const toggle = host.querySelector('[role="switch"]') as HTMLElement | null
    expect(toggle).not.toBeNull()
    expect(toggle?.getAttribute('aria-checked')).toBe('false')

    // 切换开关开启
    await act(async () => {
      toggle?.click()
    })
    await flush()
    expect(saveSafeguards).toHaveBeenCalledWith({ enabled: true })
    expect(toggle?.getAttribute('aria-checked')).toBe('true')
    // 开启但未指定审核模型时应提示告警
    expect(host.textContent).toContain('尚未指定审核模型')

    // 填写审核模型与超时并保存
    const modelInput = host.querySelector('#settings-safeguards-model') as HTMLInputElement
    const timeoutInput = host.querySelector('#settings-safeguards-timeout') as HTMLInputElement
    const saveBtn = host.querySelector('#btn-safeguards-save') as HTMLButtonElement

    const setInputValue = (input: HTMLInputElement, value: string) => {
      const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set
      setter?.call(input, value)
      input.dispatchEvent(new Event('input', { bubbles: true }))
    }

    await act(async () => {
      setInputValue(modelInput, 'claude-haiku-4-5')
      setInputValue(timeoutInput, '30')
    })
    expect(saveBtn.disabled).toBe(false)

    await act(async () => {
      saveBtn.click()
    })
    await flush()

    expect(saveSafeguards).toHaveBeenLastCalledWith({
      classifierModel: 'claude-haiku-4-5',
      timeoutSecs: 30,
    })
    expect(host.textContent).not.toContain('尚未指定审核模型')

    // 编辑模型但尚未点击保存时切换开关，不应清空用户输入中的草稿
    await act(async () => {
      setInputValue(modelInput, 'fast-group')
    })
    await act(async () => {
      toggle?.click()
    })
    await flush()
    expect(saveSafeguards).toHaveBeenLastCalledWith({ enabled: false })
    expect(modelInput.value).toBe('fast-group')
  })

  it('旧版服务端返回 404 时降级提示需更新服务端', async () => {
    ;(window as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      getSafeguards: vi.fn(async () => { throw new Error('HTTP 404 Not Found') }),
      saveSafeguards: vi.fn(),
    }

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root?.render(<SafeguardsPanel active />)
    })
    await flush()

    expect(host.textContent).toContain('需更新服务端')
    expect(host.textContent).toContain('v3.7.4')
  })
})
