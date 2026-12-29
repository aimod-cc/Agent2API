import * as React from 'react'
import { act } from 'react'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { CheckinVerificationNotice } from './checkin-verification-notice'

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

function makeTask(overrides: {
  requestId: string
  configId: string
  config: Record<string, unknown>
}) {
  return {
    requestId: overrides.requestId,
    provider: 'notrat',
    accountId: 'acc-1',
    planId: 'daily',
    planName: '每日签到',
    remainingMs: 30_000,
    expiresAt: Date.now() + 30_000,
    configId: overrides.configId,
    config: {
      enabled: true,
      provider: 'notrat',
      accountId: 'acc-1',
      configId: overrides.configId,
      ...overrides.config,
    },
  }
}

async function flushMicrotasks(ms = 30) {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, ms))
  })
}

describe('CheckinVerificationNotice 与 zcode-claim-verification 多引擎联动', () => {
  let container: HTMLDivElement
  let root: Root
  let claimCalls: Array<Record<string, unknown>>
  let pendingTask: ReturnType<typeof makeTask> | null
  let nextDynamicTask: ReturnType<typeof makeTask> | null
  let origMessageChannel: typeof MessageChannel | undefined
  let capturedPort2: MessagePort | null

  beforeEach(() => {
    installI18nStub()
    claimCalls = []
    pendingTask = null
    nextDynamicTask = null
    capturedPort2 = null

    origMessageChannel = globalThis.MessageChannel
    class FakePort {
      onmessage: ((event: MessageEvent) => void) | null = null
      peer: FakePort | null = null
      postMessage(data: unknown) {
        this.peer?.onmessage?.({ data } as MessageEvent)
      }
      close() {}
    }
    class FakeMessageChannel {
      port1: FakePort
      port2: FakePort
      constructor() {
        this.port1 = new FakePort()
        this.port2 = new FakePort()
        this.port1.peer = this.port2
        this.port2.peer = this.port1
      }
    }
    globalThis.MessageChannel = FakeMessageChannel as unknown as typeof MessageChannel

    const bridge = {
      platform: 'desktop',
      zcodeClaimVerification: vi.fn(async (payload: Record<string, unknown>) => {
        claimCalls.push(payload)
        if (payload.action === 'pending') {
          return {
            targets: pendingTask ? [{ provider: 'notrat', accountId: 'acc-1' }] : [],
          }
        }
        if (payload.action === 'poll') {
          const task = pendingTask
          pendingTask = null
          return { supported: true, active: Boolean(task), task }
        }
        if (payload.action === 'complete') {
          if (nextDynamicTask) {
            pendingTask = nextDynamicTask
            nextDynamicTask = null
          }
          return { accepted: true }
        }
        return {}
      }),
    }
    Object.defineProperty(window, 'workbuddyDesktop', {
      configurable: true,
      writable: true,
      value: bridge,
    })
    Object.defineProperty(window, 'wbApp', {
      configurable: true,
      writable: true,
      value: {
        getState: () => ({
          claimVerificationProviders: ['zcode', 'zcode-intl', 'notrat'],
          accounts: {
            accounts: [{ id: 'acc-1', provider: 'notrat', displayName: 'Notrat测试号', available: true }],
          },
        }),
        subscribeRefresh: () => () => {},
        toast: vi.fn(),
      },
    })
    Object.defineProperty(window, 'wbProviders', {
      configurable: true,
      writable: true,
      value: { labelOf: (id: string) => (id === 'notrat' ? 'Notrat' : id) },
    })

    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(async () => {
    window.dispatchEvent(new Event('pagehide'))
    await act(async () => {
      root.unmount()
    })
    container.remove()
    if (origMessageChannel) globalThis.MessageChannel = origMessageChannel
    delete window.wbI18n
    delete (window as unknown as { wbClaimCaptcha?: unknown }).wbClaimCaptcha
    delete (window as unknown as { wbZcodeClaimVerification?: unknown }).wbZcodeClaimVerification
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbApp?: unknown }).wbApp
    delete (window as unknown as { wbProviders?: unknown }).wbProviders
    vi.restoreAllMocks()
  })

  async function mountNoticeAndScript() {
    await act(async () => {
      root.render(<CheckinVerificationNotice />)
    })
    const scriptSrc = readFileSync(resolve(process.cwd(), '../ui/zcode-claim-verification.js'), 'utf-8')
    new Function(scriptSrc)()
  }

  function connectHostedIframe(iframe: HTMLIFrameElement) {
    const fakeWin = {
      postMessage: (_msg: unknown, _origin: string, ports?: MessagePort[]) => {
        capturedPort2 = ports?.[0] || null
      },
    }
    Object.defineProperty(iframe, 'contentWindow', { configurable: true, value: fakeWin })
    iframe.dispatchEvent(new Event('load'))
  }

  it('tcaptcha 弹出宿主承载页并通过 MessageChannel 回传 JSON 凭据', async () => {
    pendingTask = makeTask({
      requestId: 'req-tc-1',
      configId: 'cfg-tc-1',
      config: { engine: 'tcaptcha', appId: '190012345', region: 'cn' },
    })
    await mountNoticeAndScript()

    const claimApi = (window as unknown as { wbZcodeClaimVerification?: { wake: (t?: unknown[]) => void } }).wbZcodeClaimVerification
    await act(async () => {
      claimApi?.wake([{ provider: 'notrat', accountId: 'acc-1' }])
    })
    await flushMicrotasks(80)

    const iframe = document.querySelector<HTMLIFrameElement>('iframe')
    expect(iframe).not.toBeNull()
    expect(iframe?.getAttribute('src')).toContain('/api/plugin-captcha/frame/tcaptcha')

    await act(async () => {
      connectHostedIframe(iframe!)
      capturedPort2?.postMessage({ type: 'ready' })
      capturedPort2?.postMessage({ type: 'verified', value: { ticket: 't03_abc', randstr: '@xyz' } })
    })
    await flushMicrotasks(80)

    const completed = claimCalls.find(call => call.action === 'complete')
    expect(completed).toMatchObject({
      provider: 'notrat',
      accountId: 'acc-1',
      requestId: 'req-tc-1',
      configId: 'cfg-tc-1',
      status: 'verified',
      param: JSON.stringify({ ticket: 't03_abc', randstr: '@xyz' }),
    })
    expect(document.querySelector('iframe')).toBeNull()
  })

  it('geetest4 弹出 gt4.js srcDoc 并在回传后自动衔接第二轮动态挑战', async () => {
    pendingTask = makeTask({
      requestId: 'req-g4-1',
      configId: 'cfg-g4-1',
      config: { engine: 'geetest4', captchaId: 'g4_id_1', riskType: 'slide' },
    })
    nextDynamicTask = makeTask({
      requestId: 'req-g4-2',
      configId: 'cfg-g4-2',
      config: { engine: 'geetest4', captchaId: 'g4_id_2' },
    })
    await mountNoticeAndScript()

    const claimApi = (window as unknown as { wbZcodeClaimVerification?: { wake: (t?: unknown[]) => void } }).wbZcodeClaimVerification
    await act(async () => {
      claimApi?.wake([{ provider: 'notrat', accountId: 'acc-1' }])
    })
    await flushMicrotasks(80)

    const iframe1 = document.querySelector<HTMLIFrameElement>('iframe')
    expect(iframe1).not.toBeNull()
    const srcDoc1 = iframe1?.getAttribute('srcdoc') || ''
    expect(srcDoc1).toContain('https://static.geetest.com/v4/gt4.js')
    const nonce1 = JSON.parse(srcDoc1.match(/const c=(\{.*?\});/)?.[1] || '{}').nonce
    const fakeWin1 = { postMessage: vi.fn() }
    Object.defineProperty(iframe1!, 'contentWindow', { configurable: true, value: fakeWin1 })

    await act(async () => {
      window.dispatchEvent(new MessageEvent('message', {
        source: fakeWin1 as unknown as Window,
        origin: 'null',
        data: {
          nonce: nonce1,
          type: 'verified',
          value: { lot_number: 'l1', captcha_output: 'o1', pass_token: 'p1', gen_time: 'g1' },
        },
      }))
    })
    await flushMicrotasks(600)

    const firstComplete = claimCalls.find(call => call.action === 'complete' && call.requestId === 'req-g4-1')
    expect(firstComplete).toMatchObject({
      status: 'verified',
      param: JSON.stringify({ lot_number: 'l1', captcha_output: 'o1', pass_token: 'p1', gen_time: 'g1' }),
    })

    // 第二轮动态挑战应已被唤醒并重新打开弹窗
    const iframe2 = document.querySelector<HTMLIFrameElement>('iframe')
    expect(iframe2).not.toBeNull()
    const srcDoc2 = iframe2?.getAttribute('srcdoc') || ''
    expect(srcDoc2).toContain('g4_id_2')
    const nonce2 = JSON.parse(srcDoc2.match(/const c=(\{.*?\});/)?.[1] || '{}').nonce
    const fakeWin2 = { postMessage: vi.fn() }
    Object.defineProperty(iframe2!, 'contentWindow', { configurable: true, value: fakeWin2 })

    await act(async () => {
      window.dispatchEvent(new MessageEvent('message', {
        source: fakeWin2 as unknown as Window,
        origin: 'null',
        data: {
          nonce: nonce2,
          type: 'verified',
          value: { lot_number: 'l2', captcha_output: 'o2', pass_token: 'p2', gen_time: 'g2' },
        },
      }))
    })
    await flushMicrotasks(80)

    const secondComplete = claimCalls.find(call => call.action === 'complete' && call.requestId === 'req-g4-2')
    expect(secondComplete).toMatchObject({
      configId: 'cfg-g4-2',
      status: 'verified',
      param: JSON.stringify({ lot_number: 'l2', captcha_output: 'o2', pass_token: 'p2', gen_time: 'g2' }),
    })
  })

  it('非法配置直接拒收不弹窗', async () => {
    pendingTask = makeTask({
      requestId: 'req-bad-1',
      configId: 'cfg-bad-1',
      config: { engine: 'tcaptcha', appId: '190012345', region: 'invalid-region' },
    })
    await mountNoticeAndScript()

    const claimApi = (window as unknown as { wbZcodeClaimVerification?: { wake: (t?: unknown[]) => void } }).wbZcodeClaimVerification
    await act(async () => {
      claimApi?.wake([{ provider: 'notrat', accountId: 'acc-1' }])
    })
    await flushMicrotasks(80)
    expect(document.querySelector('iframe')).toBeNull()
    expect(claimCalls.some(call => call.action === 'complete')).toBe(false)
  })

  it('取消弹窗回传 cancelled 且不带凭据', async () => {
    pendingTask = makeTask({
      requestId: 'req-cancel-1',
      configId: 'cfg-cancel-1',
      config: { engine: 'tcaptcha', appId: '190012345', region: 'global' },
    })
    await mountNoticeAndScript()

    const claimApi = (window as unknown as { wbZcodeClaimVerification?: { wake: (t?: unknown[]) => void } }).wbZcodeClaimVerification
    await act(async () => {
      claimApi?.wake([{ provider: 'notrat', accountId: 'acc-1' }])
    })
    await flushMicrotasks(80)
    expect(document.querySelector('iframe')).not.toBeNull()

    const cancelBtn = Array.from(document.querySelectorAll('button')).find(btn => btn.textContent?.trim() === '取消验证')
    expect(cancelBtn).toBeTruthy()
    await act(async () => {
      cancelBtn?.click()
    })
    await flushMicrotasks(80)

    const cancelled = claimCalls.find(call => call.action === 'complete' && call.requestId === 'req-cancel-1')
    expect(cancelled).toMatchObject({ status: 'cancelled' })
    expect(Object.prototype.hasOwnProperty.call(cancelled || {}, 'param')).toBe(false)
  })
})
