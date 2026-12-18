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
})
