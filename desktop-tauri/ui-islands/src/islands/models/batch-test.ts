import type { TestModelResponse } from '../model-test-result'

export type BatchTestRequest = {
  provider: string
  model: string
  test_id: string
  timeout_secs: number
}

export type BatchTestResult =
  | { state: 'queued' | 'running' | 'cancelled' }
  | { state: 'skipped'; reason: string }
  | { state: 'done'; response: TestModelResponse }
  | { state: 'error'; error: unknown }

export type BatchTestItem = { provider: string; id: string; skip?: string }

export function runBatchTest(
  items: BatchTestItem[],
  test: (request: BatchTestRequest) => Promise<TestModelResponse | null | undefined>,
  terminate: (id: string) => Promise<unknown>,
  update: (index: number, result: BatchTestResult) => void,
) {
  const active = new Set<string>()
  let next = 0
  let cancelled = false

  async function worker() {
    while (!cancelled && next < items.length) {
      const index = next++
      const item = items[index]
      if (item.skip) {
        update(index, { state: 'skipped', reason: item.skip })
        continue
      }
      const id = Array.from(globalThis.crypto.getRandomValues(new Uint8Array(16)),
        byte => byte.toString(16).padStart(2, '0')).join('')
      active.add(id)
      update(index, { state: 'running' })
      try {
        const response = await test({ provider: item.provider, model: item.id, test_id: id, timeout_secs: 60 })
        if (cancelled && response?.status === 408 && response.error === '请求已被手动终止') {
          update(index, { state: 'cancelled' })
        } else if (response) {
          update(index, { state: 'done', response })
        } else {
          update(index, { state: 'error', error: null })
        }
      } catch (error) {
        update(index, { state: 'error', error })
      } finally {
        active.delete(id)
      }
    }
  }

  async function terminateActive(id: string) {
    // The stop request can arrive before the model test registers its ID.
    for (let attempt = 0; attempt < 5 && active.has(id); attempt++) {
      try {
        const result = await terminate(id)
        if ((result as { terminated?: boolean } | null)?.terminated === true) return
      } catch { /* The test may still be registering, or may already have finished. */ }
      if (attempt < 4 && active.has(id)) await new Promise(resolve => setTimeout(resolve, 250))
    }
  }

  const done = Promise.resolve().then(() => Promise.all(Array.from({ length: Math.min(3, items.length) }, worker)))
  return {
    done,
    cancel() {
      if (cancelled) return
      cancelled = true
      while (next < items.length) {
        const index = next++
        const skip = items[index].skip
        update(index, skip ? { state: 'skipped', reason: skip } : { state: 'cancelled' })
      }
      for (const id of active) void terminateActive(id)
    },
  }
}

export function batchTestPassed(response: TestModelResponse): boolean {
  const status = Number(response.status) || 0
  return response.success !== false && !response.error && status >= 200 && status < 300
}
