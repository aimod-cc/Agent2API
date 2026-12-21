import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RoutingStickyDialog } from './routing-sticky'
import type { RoutingHost, StickyCandidatesResponse, StickyEntry } from './routing-types'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

vi.mock('./routing-state', () => ({
  loadWorkspace: vi.fn().mockResolvedValue(undefined),
}))

describe('会话粘滞弹窗与手动强制改绑', () => {
  let container: HTMLDivElement
  let root: Root
  const now = 1_700_000_000_000

  const sampleEntry: StickyEntry = {
    id: 'a'.repeat(64),
    keyPreview: 'sess-001',
    model: 'claude-sonnet-4-6',
    source: 'session-id',
    candidateId: 'acc-1',
    accountId: 'acc-1',
    accountName: '主号 A',
    provider: 'anthropic',
    providerLabel: 'Anthropic',
    apiKeyId: 'key-1',
    apiKeyName: '团队研发 Key',
    createdAt: now - 60_000,
    lastSeen: now - 5_000,
    expiresAt: now + 600_000,
    remainingMs: 600_000,
    hits: 4,
  }

  const sampleCandidates: StickyCandidatesResponse = {
    id: sampleEntry.id,
    model: sampleEntry.model,
    currentCandidateId: 'acc-1',
    apiKeyId: 'key-1',
    apiKeyName: '团队研发 Key',
    keyStatus: 'active',
    groupName: null,
    notice: null,
    candidates: [
      {
        candidateId: 'acc-1',
        accountId: 'acc-1',
        accountName: '主号 A',
        provider: 'anthropic',
        providerLabel: 'Anthropic',
        targetModel: 'claude-sonnet-4-6',
        viaMapping: false,
        current: true,
        selectable: true,
        state: 'usable',
        reason: '',
      },
      {
        candidateId: 'acc-2',
        accountId: 'acc-2',
        accountName: '备用号 B',
        provider: 'openrouter',
        providerLabel: 'OpenRouter',
        targetModel: 'anthropic/claude-sonnet-4.6',
        viaMapping: true,
        current: false,
        selectable: true,
        state: 'usable',
        reason: '',
      },
      {
        candidateId: 'acc-3',
        accountId: 'acc-3',
        accountName: '禁用号 C',
        provider: 'openrouter',
        providerLabel: 'OpenRouter',
        targetModel: 'anthropic/claude-sonnet-4.6',
        viaMapping: true,
        current: false,
        selectable: false,
        state: 'disabled',
        reason: '账号已禁用',
      },
    ],
  }

  beforeEach(() => {
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    window.wbI18n = {
      t: (key, params) => (params ? key.replace(/\{(\w+)\}/g, (_, k) => String(params[k] ?? '')) : key),
      locale: () => 'zh-Hans',
      rawLocale: () => 'zh-Hans',
      setLocale: vi.fn(),
      sweep: vi.fn(),
      LOCALES: [],
    }
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    delete (window as unknown as RoutingHost).workbuddyDesktop
    delete (window as unknown as RoutingHost).wbShell
    delete window.wbI18n
    vi.clearAllMocks()
  })

  it('展示会话归属网关 Key，并支持通过强制改绑弹窗选择映射兼容账号后提交', async () => {
    const getRoutingSticky = vi.fn().mockResolvedValue({
      entries: [sampleEntry],
      now,
      sticky: 'session',
    })
    const getRoutingStickyCandidates = vi.fn().mockResolvedValue(sampleCandidates)
    const rebindRoutingSticky = vi.fn().mockResolvedValue({
      success: true,
      id: sampleEntry.id,
      model: sampleEntry.model,
      candidateId: 'acc-2',
      accountId: 'acc-2',
      accountName: '备用号 B',
      provider: 'openrouter',
      providerLabel: 'OpenRouter',
      targetModel: 'anthropic/claude-sonnet-4.6',
      viaMapping: true,
    })
    const toast = vi.fn()

    const win = window as unknown as RoutingHost
    win.workbuddyDesktop = {
      getRoutingWorkspace: vi.fn(),
      getRoutingSticky,
      getRoutingStickyCandidates,
      rebindRoutingSticky,
      clearRoutingSticky: vi.fn(),
    } as unknown as RoutingHost['workbuddyDesktop']
    win.wbShell = { toast }

    await act(async () => {
      root.render(<RoutingStickyDialog model='' onClose={vi.fn()} />)
    })

    expect(document.body.textContent).toContain('Key：团队研发 Key')
    const rebindBtn = Array.from(document.body.querySelectorAll('button')).find(
      btn => btn.textContent?.trim() === '强制改绑',
    )
    expect(rebindBtn).toBeTruthy()

    await act(async () => {
      rebindBtn!.click()
    })

    expect(getRoutingStickyCandidates).toHaveBeenCalledWith(sampleEntry.id)
    expect(document.body.textContent).toContain('映射 → anthropic/claude-sonnet-4.6')

    const disabledCandidateBtn = Array.from(document.body.querySelectorAll('button.routing-rebind-item')).find(
      btn => btn.textContent?.includes('禁用号 C'),
    ) as HTMLButtonElement | undefined
    expect(disabledCandidateBtn?.disabled).toBe(true)

    const targetBtn = Array.from(document.body.querySelectorAll('button.routing-rebind-item')).find(
      btn => btn.textContent?.includes('备用号 B'),
    ) as HTMLButtonElement | undefined
    expect(targetBtn).toBeTruthy()

    await act(async () => {
      targetBtn!.click()
    })

    const confirmBtn = Array.from(document.body.querySelectorAll('button')).find(
      btn => btn.textContent?.trim() === '确认改绑',
    ) as HTMLButtonElement | undefined
    expect(confirmBtn?.disabled).toBe(false)

    await act(async () => {
      confirmBtn!.click()
    })

    expect(rebindRoutingSticky).toHaveBeenCalledWith({
      id: sampleEntry.id,
      candidateId: 'acc-2',
    })
    expect(toast).toHaveBeenCalledWith('已改绑到 OpenRouter · 备用号 B', 'ok')
  })

  it('强制改绑弹窗支持点击折叠/展开提供商分组、一键折叠全部，且搜索时自动展开命中分组', async () => {
    const getRoutingSticky = vi.fn().mockResolvedValue({
      entries: [sampleEntry],
      now,
      sticky: 'session',
    })
    const getRoutingStickyCandidates = vi.fn().mockResolvedValue(sampleCandidates)

    const win = window as unknown as RoutingHost
    win.workbuddyDesktop = {
      getRoutingWorkspace: vi.fn(),
      getRoutingSticky,
      getRoutingStickyCandidates,
      rebindRoutingSticky: vi.fn(),
      clearRoutingSticky: vi.fn(),
    } as unknown as RoutingHost['workbuddyDesktop']
    win.wbShell = { toast: vi.fn() }

    await act(async () => {
      root.render(<RoutingStickyDialog model='' onClose={vi.fn()} />)
    })

    const rebindBtn = Array.from(document.body.querySelectorAll('button')).find(
      btn => btn.textContent?.trim() === '强制改绑',
    )
    await act(async () => {
      rebindBtn!.click()
    })

    const groupHeads = () => Array.from(document.body.querySelectorAll('button.routing-rebind-group-head')) as HTMLButtonElement[]
    expect(groupHeads().length).toBe(2)

    const openRouterHead = groupHeads().find(btn => btn.textContent?.includes('OpenRouter'))!
    expect(openRouterHead.getAttribute('aria-expanded')).toBe('true')
    expect(openRouterHead.textContent).toContain('1 / 2 可选')

    // 点击提供商分组头折叠 OpenRouter
    await act(async () => {
      openRouterHead.click()
    })
    expect(openRouterHead.getAttribute('aria-expanded')).toBe('false')
    expect(document.body.querySelectorAll('button.routing-rebind-item').length).toBe(1)

    // 搜索关键词时，已折叠的命中分组应自动展开
    const searchInput = document.body.querySelector('input[aria-label="搜索提供商、账号或映射目标模型"]') as HTMLInputElement
    expect(searchInput).toBeTruthy()
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(searchInput, '备用号 B')
      searchInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    expect(groupHeads().length).toBe(1)
    expect(groupHeads()[0]!.getAttribute('aria-expanded')).toBe('true')
    expect(document.body.textContent).toContain('备用号 B')

    // 清空搜索后恢复原有折叠状态，再通过一键折叠/展开全部切换
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(searchInput, '')
      searchInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    const toggleAllBtn = () => Array.from(document.body.querySelectorAll('button')).find(
      btn => btn.textContent?.trim() === '折叠全部' || btn.textContent?.trim() === '展开全部',
    ) as HTMLButtonElement | undefined

    expect(toggleAllBtn()?.textContent?.trim()).toBe('折叠全部')
    await act(async () => {
      toggleAllBtn()!.click()
    })
    expect(groupHeads().every(btn => btn.getAttribute('aria-expanded') === 'false')).toBe(true)
    expect(toggleAllBtn()?.textContent?.trim()).toBe('展开全部')

    await act(async () => {
      toggleAllBtn()!.click()
    })
    expect(groupHeads().every(btn => btn.getAttribute('aria-expanded') === 'true')).toBe(true)
  })

  it('page-routing.css 为强制改绑候选列表常驻展示滚动条并正确隐藏折叠分组', () => {
    const css = readFileSync(resolve(import.meta.dirname, '../../../ui/css/page-routing.css'), 'utf8')
    expect(css).toMatch(/\.routing-rebind-list\s*\{[\s\S]*?overflow-y:\s*auto;[\s\S]*?scrollbar-gutter:\s*stable;[\s\S]*?--sb-thumb-alpha:\s*1;/)
    expect(css).toMatch(/\.routing-rebind-group-items\[hidden\]\s*\{\s*display:\s*none;\s*\}/)
  })
})
