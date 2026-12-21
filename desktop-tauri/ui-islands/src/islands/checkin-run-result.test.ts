import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  CHECKIN_JOB_POLL_MS, cancelAllCheckin, reportRunResult, runAllCheckin, store, subscribe,
} from './checkin-store'

type Toasted = { message: string; tone?: string }

const toasts: Toasted[] = []

/**
 * 装一个最小的壳：只有签到这条链用得到的桥、toast 和词典。
 * 词典按壳的规则把 `{name}` 换成参数值 —— 不装的话 `t()` 原样返回键名，断言就测不到文案。
 */
function installHost(checkin: Record<string, unknown>) {
  const host = window as unknown as Record<string, unknown>
  host.workbuddyDesktop = checkin
  host.wbApp = {
    toast: (message: string, tone?: string) => toasts.push({ message, tone }),
  }
  host.wbI18n = {
    t: (key: string, params?: Record<string, unknown>) =>
      params ? key.replace(/\{(\w+)\}/g, (_match, name: string) => String(params[name])) : key,
  }
}

describe('批量签到的结果提示', () => {
  beforeEach(() => {
    toasts.length = 0
    store.runningAll = false
    store.checkinJob = null
    installHost({})
  })

  afterEach(() => {
    const host = window as unknown as Record<string, unknown>
    delete host.workbuddyDesktop
    delete host.wbApp
    delete host.wbI18n
  })

  it('时间预算用完先停下时，说清还有多少没轮到、再点一次接着签', () => {
    reportRunResult({ results: [], succeeded: 3, total: 4, stopped: 'deadline', remaining: 10 })
    expect(toasts).toEqual([
      { message: '签到没跑完：3/4 个成功，还有 10 个没轮到。再点一次接着签', tone: 'warn' },
    ])
  })

  it('被叫停时，说清签到哪了、还剩多少', () => {
    reportRunResult({ results: [], succeeded: 1, active: 2, total: 5, stopped: 'cancelled', remaining: 7 })
    expect(toasts).toEqual([
      { message: '已停止签到：1/5 个成功，日活保活 2 个，还有 7 个没轮到', tone: 'warn' },
    ])
  })

  it('签完的结果还是原来的提示，不多出「没跑完」', () => {
    reportRunResult({ results: [], succeeded: 3, total: 3 })
    expect(toasts).toEqual([{ message: '✅ 签到完成：3/3 个账号成功领取', tone: 'ok' }])
  })

  it('正在跑的时候按钮转为「停止」：叫停走桥的 stopCheckinAll，这一轮的应答照常提示', async () => {
    let release: (value: unknown) => void = () => {}
    const checkinAllAccounts = vi.fn(
      () => new Promise((resolve) => { release = resolve }),
    )
    const stopCheckinAll = vi.fn(async () => ({ cancelled: true }))
    installHost({ checkinAllAccounts, stopCheckinAll, getCheckinCenter: async () => null })

    const running = runAllCheckin()
    await Promise.resolve()
    expect(store.runningAll).toBe(true)

    await cancelAllCheckin()
    expect(stopCheckinAll).toHaveBeenCalledTimes(1)

    release({ results: [], succeeded: 2, total: 6, stopped: 'cancelled', remaining: 4 })
    await running
    expect(store.runningAll).toBe(false)
    expect(toasts).toEqual([
      { message: '已停止签到：2/6 个成功，还有 4 个没轮到', tone: 'warn' },
    ])
  })

  it('有后台接口的网关：起一轮后台批量，轮询到跑完，进度写进 store，按结果提示', async () => {
    vi.useFakeTimers()
    try {
      const statuses: Array<Record<string, unknown>> = [
        { running: true, done: 1, total: 3, failed: 0, result: null },
        { running: true, done: 3, total: 3, failed: 1, result: null },
        {
          running: false, done: 3, total: 3, failed: 1,
          result: { results: [], succeeded: 2, total: 3, failedCount: 1, failed: ['a2（boom）'] },
        },
      ]
      const getCheckinStatus = vi.fn(async () => statuses.shift())
      const startCheckinAll = vi.fn(async () => ({ running: true, done: 0, total: 0, failed: 0, result: null }))
      const checkinAllAccounts = vi.fn()
      installHost({ startCheckinAll, getCheckinStatus, checkinAllAccounts, getCheckinCenter: async () => null })
      const progress: number[] = []
      const unsubscribe = subscribe(() => progress.push(store.checkinJob?.done ?? -1))

      const running = runAllCheckin()
      await vi.advanceTimersByTimeAsync(10 * CHECKIN_JOB_POLL_MS)
      await running
      unsubscribe()

      expect(startCheckinAll).toHaveBeenCalledTimes(1)
      expect(checkinAllAccounts).not.toHaveBeenCalled()
      expect(getCheckinStatus).toHaveBeenCalledTimes(3)
      expect(progress).toContain(3)
      expect(store.runningAll).toBe(false)
      expect(toasts).toEqual([{ message: '签到完成：2/3 成功，1 个失败（a2（boom））', tone: 'err' }])
    } finally {
      vi.useRealTimers()
    }
  })

  it('后台那一轮出错时提示错误', async () => {
    vi.useFakeTimers()
    try {
      installHost({
        startCheckinAll: async () => ({ running: true, done: 0, total: 0, failed: 0, result: null }),
        getCheckinStatus: async () => ({
          running: false, done: 0, total: 0, failed: 0, result: { error: '上游连不上', status: 502 },
        }),
        getCheckinCenter: async () => null,
      })
      const running = runAllCheckin()
      await vi.advanceTimersByTimeAsync(10 * CHECKIN_JOB_POLL_MS)
      await running
      expect(toasts).toEqual([{ message: '签到失败：上游连不上', tone: 'err' }])
    } finally {
      vi.useRealTimers()
    }
  })

  it('旧网关没有后台接口：照旧走同步接口', async () => {
    const checkinAllAccounts = vi.fn(async () => ({ results: [], succeeded: 1, total: 1 }))
    installHost({ checkinAllAccounts, getCheckinCenter: async () => null })
    await runAllCheckin()
    expect(checkinAllAccounts).toHaveBeenCalledTimes(1)
    expect(toasts).toEqual([{ message: '✅ 签到完成：1/1 个账号成功领取', tone: 'ok' }])
  })

  it('后台批量进度变化时会广播 wb:checkin-job 事件供验证浮窗同步进度', async () => {
    vi.useFakeTimers()
    try {
      const dispatched: Array<unknown> = []
      const statuses: Array<Record<string, unknown>> = [
        { running: true, done: 2, total: 5, failed: 0, result: null },
        { running: false, done: 5, total: 5, failed: 0, result: { results: [], succeeded: 5, total: 5 } },
      ]
      installHost({
        startCheckinAll: async () => ({ running: true, done: 0, total: 5, failed: 0, result: null }),
        getCheckinStatus: async () => statuses.shift(),
        getCheckinCenter: async () => null,
      })
      const win = (globalThis as unknown as { window: Record<string, unknown> }).window
      win.dispatchEvent = (event: { type?: string; detail?: unknown }) => {
        if (event?.type === 'wb:checkin-job') dispatched.push(event.detail)
        return true
      }

      const running = runAllCheckin()
      await vi.advanceTimersByTimeAsync(5 * CHECKIN_JOB_POLL_MS)
      await running

      expect(dispatched).toEqual([
        { running: true, done: 0, total: 5, failed: 0, result: null },
        { running: true, done: 2, total: 5, failed: 0, result: null },
        { running: false, done: 5, total: 5, failed: 0, result: { results: [], succeeded: 5, total: 5 } },
      ])
    } finally {
      vi.useRealTimers()
    }
  })
})
