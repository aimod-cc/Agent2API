import { describe, expect, it, vi } from 'vitest'
import type { TestModelResponse } from '../model-test-result'
import { batchTestPassed, runBatchTest, type BatchTestRequest } from './batch-test'

const items = Array.from({ length: 5 }, (_, i) => ({ provider: 'example', id: String(i) }))

describe('batch model tests', () => {
  it('keeps at most three requests active and reports skipped and failed models independently', async () => {
    const replies: Array<(value: TestModelResponse) => void> = []
    const test = vi.fn((_request: BatchTestRequest) => new Promise<TestModelResponse>(resolve => replies.push(resolve)))
    const update = vi.fn()
    const batch = runBatchTest([...items, { ...items[0], skip: 'no permission' }], test, vi.fn(), update)
    await vi.waitFor(() => expect(test).toHaveBeenCalledTimes(3))
    expect(test.mock.calls.map(([request]) => request.model)).toEqual(['0', '1', '2'])
    replies[1]({ success: false, status: 429, error: 'rate limit' })
    await vi.waitFor(() => expect(test).toHaveBeenCalledTimes(4))
    replies[0]({ status: 200 })
    await vi.waitFor(() => expect(test).toHaveBeenCalledTimes(5))
    for (const reply of replies.slice(2)) reply({ status: 200 })
    await batch.done
    expect(update).toHaveBeenCalledWith(1, { state: 'done', response: { success: false, status: 429, error: 'rate limit' } })
    expect(update).toHaveBeenCalledWith(5, { state: 'skipped', reason: 'no permission' })
    expect(batchTestPassed({ status: 200, success: false })).toBe(false)
    expect(batchTestPassed({ status: 200 })).toBe(true)
  })

  it('stops the queue, retries an early termination, and preserves in-flight outcomes', async () => {
    const replies: Record<string, (value: TestModelResponse) => void> = {}
    const test = vi.fn((request: BatchTestRequest) => new Promise<TestModelResponse>(resolve => { replies[request.test_id] = resolve }))
    const terminate = vi.fn(async (id: string) => {
      if (terminate.mock.calls.length === 1) throw new Error('not registered')
      if (id === test.mock.calls[0][0].test_id) replies[id]({ status: 408, error: '请求已被手动终止' })
      else replies[id]({ status: 200 })
      return { terminated: true }
    })
    const update = vi.fn()
    const batch = runBatchTest(items, test, terminate, update)
    await vi.waitFor(() => expect(test).toHaveBeenCalledTimes(3))
    batch.cancel()
    batch.cancel()
    await batch.done
    expect(test).toHaveBeenCalledTimes(3)
    expect(terminate).toHaveBeenCalledTimes(4)
    expect(update).toHaveBeenCalledWith(0, { state: 'cancelled' })
    expect(update).toHaveBeenCalledWith(1, { state: 'done', response: { status: 200 } })
    expect(update).toHaveBeenCalledWith(3, { state: 'cancelled' })
    expect(update).toHaveBeenCalledWith(4, { state: 'cancelled' })
  })
})
