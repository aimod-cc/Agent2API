import { describe, expect, it, vi } from 'vitest'
import { runBounded } from './bounded-run'

const tick = () => new Promise<void>(resolve => { setTimeout(resolve, 0) })

describe('runBounded', () => {
  it('runs everything but never more than the limit at once', async () => {
    let inFlight = 0
    let peak = 0
    let pending: Array<() => void> = []
    const task = vi.fn((item: number) => {
      inFlight += 1
      peak = Math.max(peak, inFlight)
      return new Promise<void>(resolve => {
        pending.push(() => { inFlight -= 1; resolve() })
      })
    })

    const done = runBounded([1, 2, 3, 4, 5, 6, 7], 2, task)
    for (let round = 0; round < 20; round += 1) {
      await tick()
      const wave = pending
      pending = []
      if (wave.length === 0) break
      for (const open of wave) open()
    }
    await done

    expect(peak).toBe(2)
    expect(task.mock.calls.map(call => call[0])).toEqual([1, 2, 3, 4, 5, 6, 7])
  })

  it('stops starting new ones after a failure and rejects once the running ones finish', async () => {
    let finished = false
    const started: number[] = []
    const task = vi.fn(async (item: number) => {
      started.push(item)
      if (item === 2) throw new Error('第 2 条失败')
      if (item === 1) {
        await new Promise<void>(resolve => { setTimeout(resolve, 5) })
        finished = true
      }
    })

    await expect(runBounded([1, 2, 3, 4], 2, task)).rejects.toThrow('第 2 条失败')

    expect(started).toEqual([1, 2]) // 3、4 不再起
    expect(finished).toBe(true) // 已经在途的 1 跑完了才抛
  })

  it('does nothing for an empty batch', async () => {
    const task = vi.fn(async () => {})
    await runBounded([], 3, task)
    expect(task).not.toHaveBeenCalled()
  })
})
