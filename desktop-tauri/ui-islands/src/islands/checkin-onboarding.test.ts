import { afterEach, describe, expect, it, vi } from 'vitest'
import { queryOnboardingBatch } from './checkin-onboarding'
import { patch } from './checkin-store'

type Host = {
  workbuddyDesktop?: {
    getOnboardingTasks?: (id: string, refresh?: boolean) => Promise<unknown>
    getCheckinCenter?: () => Promise<unknown>
  }
}

const tick = () => new Promise<void>(resolve => { setTimeout(resolve, 0) })

describe('queryOnboardingBatch', () => {
  afterEach(() => {
    delete (window as unknown as Host).workbuddyDesktop
    patch({ onboarding: new Map(), onboardingBatch: null })
  })

  it('keeps only a few status queries in flight at once', async () => {
    // 一组有二十个账号：以前一次全发出去，后端每条都要把整份账号库加载一遍，
    // 同时来十几条就把内存顶穿
    let inFlight = 0
    let peak = 0
    const asked: string[] = []
    let pending: Array<() => void> = []
    const getOnboardingTasks = vi.fn((id: string) => {
      asked.push(id)
      inFlight += 1
      peak = Math.max(peak, inFlight)
      return new Promise(resolve => {
        pending.push(() => { inFlight -= 1; resolve({ tasks: [], earned: 0, total: 0, settled: false }) })
      })
    })
    Object.assign(window, { workbuddyDesktop: { getOnboardingTasks, getCheckinCenter: async () => null } })

    const done = queryOnboardingBatch(Array.from({ length: 20 }, (_, index) => `acct-${index}`))
    // 每一轮放掉已经发出去的那一批，后端「处理完」之后才会有下一批
    for (let round = 0; round < 50; round += 1) {
      await tick()
      const wave = pending
      pending = []
      if (wave.length === 0) break
      for (const open of wave) open()
    }
    await done

    expect(peak).toBeLessThanOrEqual(3)
    expect(new Set(asked).size).toBe(20)
  })
})
