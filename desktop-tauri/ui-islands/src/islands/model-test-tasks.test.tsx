import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ManageModel } from './models-custom-source'
import { clearConnectivityTests, getLastConnectivityTest } from './model-test-store'
import {
  MAX_CONCURRENT_SINGLE_TASKS,
  computeTaskProgress,
  findRunningBatchTask,
  findRunningSingleTaskForModel,
  focusModelTestTask,
  getModelFingerprintRunningHint,
  getModelTestTask,
  getModelTestTasksSnapshot,
  minimizeModelTestTask,
  resetModelTestTasksForTest,
  useModelTestTasksSnapshot,
  type BatchModelTestTask,
  type SingleModelTestParams,
} from './model-test-tasks-store'
import {
  abortModelTestTask,
  startBatchModelTest,
  startSingleModelTest,
} from './model-test-runner'
import { TopbarModelTestCapsule } from './topbar-model-test-capsule'
import { ModelTestResultDialog } from './model-test-result-dialog'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

type Deferred<T> = {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (err: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (err: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeModel(id: string, provider = 'demo'): ManageModel {
  return {
    id,
    name: id,
    provider,
    providerLabel: 'Demo',
    source: 'remote',
    enabled: true,
    aliases: [],
  }
}

function makeSingleParams(patch: Partial<SingleModelTestParams> = {}): SingleModelTestParams {
  return {
    provider: 'demo',
    modelId: 'model-a',
    providerLabel: 'Demo',
    mode: 'connectivity',
    isImage: false,
    isImageEdit: false,
    isNonChat: false,
    protocol: 'chat_completions',
    proxy: '',
    prompt: '你好',
    systemPrompt: '',
    reasoning: '',
    stream: true,
    imageSize: '',
    refImages: [],
    timeoutSecs: 180,
    probeRounds: 1,
    referenceModel: null,
    apiKey: 'sk-test',
    accounts: [{ accountId: 'acc-1', label: 'Account 1', position: 1 }],
    ...patch,
  }
}

const allowAllKeyScope = {
  id: 'key-1',
  name: 'default',
  enabled: true,
  allowedProviders: [],
  allowedRoutingGroups: [],
  allowedModels: [],
  providerListMode: 'allow' as const,
  routingGroupListMode: 'allow' as const,
  modelListMode: 'allow' as const,
}

function SmokeHost() {
  const { tasks, focusedTaskId } = useModelTestTasksSnapshot()
  const focused = tasks.find(item => item.id === focusedTaskId)
  return (
    <div>
      <TopbarModelTestCapsule />
      {focused?.kind === 'single' ? (
        <ModelTestResultDialog task={focused} onEditParams={() => {}} />
      ) : null}
    </div>
  )
}

describe('model-test background tasks (Plan A)', () => {
  let root: Root | null = null
  let hostEl: HTMLDivElement | null = null

  afterEach(() => {
    if (root) {
      act(() => { root?.unmount() })
      root = null
    }
    if (hostEl) {
      hostEl.remove()
      hostEl = null
    }
    const snap = getModelTestTasksSnapshot()
    for (const task of snap.tasks) {
      abortModelTestTask(task.id, { removeAfterAbort: true, quiet: true })
    }
    resetModelTestTasksForTest()
    clearConnectivityTests()
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbShell?: unknown }).wbShell
    delete (window as unknown as { wbApp?: unknown }).wbApp
  })

  it('keeps running after minimize, notifies globally on finish, and updates list badge', async () => {
    const req = deferred<{ status: number; reply: string; ttfb_ms: number; duration_ms: number }>()
    const toastSpy = vi.fn()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      testModel: vi.fn(() => req.promise),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }
    ;(window as unknown as { wbShell?: unknown }).wbShell = { toast: toastSpy }

    const started = startSingleModelTest(makeSingleParams({ modelId: 'model-bg' }))
    expect(started.ok).toBe(true)
    if (!started.ok) return

    expect(getModelTestTasksSnapshot().focusedTaskId).toBe(started.taskId)
    minimizeModelTestTask(started.taskId)
    expect(getModelTestTasksSnapshot().focusedTaskId).toBeNull()
    expect(getModelTestTask(started.taskId)?.minimized).toBe(true)
    expect(getModelTestTask(started.taskId)?.status).toBe('running')

    req.resolve({ status: 200, reply: 'hi', ttfb_ms: 120, duration_ms: 260 })
    await Promise.resolve()
    await Promise.resolve()

    const finished = getModelTestTask(started.taskId)
    expect(finished?.status).toBe('done')
    expect(finished?.minimized).toBe(true)
    expect(finished?.outcome).toBe('ok')
    expect(getLastConnectivityTest('demo', 'model-bg')?.status).toBe('ok')
    expect(toastSpy).toHaveBeenCalledTimes(1)
  })

  it('prevents duplicate runs for the same model and enforces single-model concurrency limit', () => {
    const pending = deferred<{ status: number; reply: string }>()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      testModel: vi.fn(() => pending.promise),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    const first = startSingleModelTest(makeSingleParams({ modelId: 'm-0' }))
    expect(first.ok).toBe(true)
    if (!first.ok) return

    const dup = startSingleModelTest(makeSingleParams({ modelId: 'm-0', mode: 'fingerprint' }))
    expect(dup.ok).toBe(false)
    if (!dup.ok) {
      expect(dup.existingTaskId).toBe(first.taskId)
    }

    for (let i = 1; i < MAX_CONCURRENT_SINGLE_TASKS; i += 1) {
      const res = startSingleModelTest(makeSingleParams({ modelId: `m-${i}` }))
      expect(res.ok).toBe(true)
    }
    expect(findRunningSingleTaskForModel('demo', 'm-0')?.minimized).toBe(true)

    const overflow = startSingleModelTest(makeSingleParams({ modelId: 'm-overflow' }))
    expect(overflow.ok).toBe(false)
    if (!overflow.ok) {
      expect(overflow.existingTaskId).toBeUndefined()
    }
  })

  it('switches focus between concurrent tasks without aborting the previous running task', () => {
    const pending = deferred<{ status: number; reply: string }>()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      testModel: vi.fn(() => pending.promise),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    const t1 = startSingleModelTest(makeSingleParams({ modelId: 'alpha' }))
    const t2 = startSingleModelTest(makeSingleParams({ modelId: 'beta' }))
    expect(t1.ok && t2.ok).toBe(true)
    if (!t1.ok || !t2.ok) return

    expect(getModelTestTasksSnapshot().focusedTaskId).toBe(t2.taskId)
    expect(getModelTestTask(t1.taskId)?.minimized).toBe(true)
    expect(getModelTestTask(t1.taskId)?.status).toBe('running')

    focusModelTestTask(t1.taskId)
    expect(getModelTestTasksSnapshot().focusedTaskId).toBe(t1.taskId)
    expect(getModelTestTask(t1.taskId)?.minimized).toBe(false)
    expect(getModelTestTask(t2.taskId)?.minimized).toBe(true)
    expect(getModelTestTask(t2.taskId)?.status).toBe('running')
  })

  it('tracks live fingerprint progress hint for model cells and aborts inflight requests cleanly', async () => {
    const probeDeferred = deferred<{ status: number; reply: string }>()
    const terminateSpy = vi.fn(() => Promise.resolve())
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      generateFingerprintChallenges: vi.fn(() => Promise.resolve({
        challenges: [{ id: 'c1', expected_count: 100, lang: 'ZH', prompt: 'test' }],
      })),
      testModel: vi.fn(() => probeDeferred.promise),
      analyzeFingerprint: vi.fn(),
      terminateStatsRequest: terminateSpy,
    }

    const res = startSingleModelTest(makeSingleParams({
      modelId: 'fp-model',
      mode: 'fingerprint',
      probeRounds: 1,
      accounts: [
        { accountId: 'a1', label: 'A1', position: 1 },
        { accountId: 'a2', label: 'A2', position: 2 },
      ],
    }))
    expect(res.ok).toBe(true)
    if (!res.ok) return

    await Promise.resolve()
    await Promise.resolve()

    const hint = getModelFingerprintRunningHint('demo', 'fp-model')
    expect(hint?.taskId).toBe(res.taskId)
    expect(hint?.kind).toBe('single')

    const progress = computeTaskProgress(getModelTestTask(res.taskId)!)
    expect(progress.total).toBe(2)
    expect(progress.done).toBe(0)

    abortModelTestTask(res.taskId, { removeAfterAbort: true, quiet: true })
    expect(terminateSpy).toHaveBeenCalledTimes(2)
    expect(getModelTestTask(res.taskId)).toBeUndefined()
    expect(getModelFingerprintRunningHint('demo', 'fp-model')).toBeNull()
  })

  it('enforces single batch concurrency and preserves completed rows when aborted inside modal', async () => {
    const firstModel = deferred<{ status: number; reply: string; ttfb_ms: number; duration_ms: number }>()
    const secondModel = deferred<{ status: number; reply: string }>()
    let call = 0
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      getState: () => ({
        accounts: {
          accounts: [{ id: 'acc-1', provider: 'demo', enabled: true, available: true }],
        },
      }),
    }
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      testModel: vi.fn(() => {
        call += 1
        return call === 1 ? firstModel.promise : secondModel.promise
      }),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    const m1 = makeModel('b1')
    const m2 = makeModel('b2')
    const batch = startBatchModelTest({
      mode: 'connectivity',
      models: [m1, m2],
      apiKeyId: 'key-1',
      apiKey: 'sk-test',
      apiKeyScope: allowAllKeyScope,
      concurrency: 1,
      timeoutSecs: 180,
      stream: true,
      fpRounds: 3,
      skipNonChat: true,
    })
    expect(batch.ok).toBe(true)
    if (!batch.ok) return

    const secondBatch = startBatchModelTest({
      mode: 'fingerprint',
      models: [m1],
      apiKeyId: 'key-1',
      apiKey: 'sk-test',
      apiKeyScope: allowAllKeyScope,
      concurrency: 1,
      timeoutSecs: 360,
      stream: true,
      fpRounds: 3,
      skipNonChat: true,
    })
    expect(secondBatch.ok).toBe(false)
    if (!secondBatch.ok) {
      expect(secondBatch.existingTaskId).toBe(batch.taskId)
    }
    expect(findRunningBatchTask()?.id).toBe(batch.taskId)

    firstModel.resolve({ status: 200, reply: 'ok', ttfb_ms: 80, duration_ms: 140 })
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()

    const midProgress = computeTaskProgress(getModelTestTask(batch.taskId)!)
    expect(midProgress.done).toBe(1)
    expect(midProgress.total).toBe(2)

    abortModelTestTask(batch.taskId, { removeAfterAbort: false, quiet: true })
    const afterAbort = getModelTestTask(batch.taskId) as BatchModelTestTask | undefined
    expect(afterAbort).toBeDefined()
    expect(afterAbort?.status).toBe('done')
    expect(afterAbort?.connMap['demo:b1']?.status).toBe('ok')
    expect(afterAbort?.connMap['demo:b2']?.status).toBe('idle')
  })

  it('tracks live batch fingerprint hint per model row', async () => {
    const probeDeferred = deferred<{ status: number; reply: string }>()
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      getState: () => ({
        accounts: {
          accounts: [{ id: 'acc-1', provider: 'demo', enabled: true, available: true }],
        },
      }),
    }
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      generateFingerprintChallenges: vi.fn(() => Promise.resolve({
        challenges: [{ id: 'c1', expected_count: 100, lang: 'ZH', prompt: 'test' }],
      })),
      testModel: vi.fn(() => probeDeferred.promise),
      analyzeFingerprint: vi.fn(),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    const batch = startBatchModelTest({
      mode: 'fingerprint',
      models: [makeModel('fp-1'), makeModel('fp-2')],
      apiKeyId: 'key-1',
      apiKey: 'sk-test',
      apiKeyScope: allowAllKeyScope,
      concurrency: 1,
      timeoutSecs: 360,
      stream: true,
      fpRounds: 1,
      skipNonChat: true,
    })
    expect(batch.ok).toBe(true)
    if (!batch.ok) return

    await Promise.resolve()
    await Promise.resolve()

    const runningHint = getModelFingerprintRunningHint('demo', 'fp-1')
    const queuedHint = getModelFingerprintRunningHint('demo', 'fp-2')
    expect(runningHint?.taskId).toBe(batch.taskId)
    expect(runningHint?.kind).toBe('batch')
    expect(queuedHint?.taskId).toBe(batch.taskId)
    expect(queuedHint?.kind).toBe('batch')
  })

  it('UI smoke: minimizes active result dialog into topbar capsule, finishes in background, and restores on click', async () => {
    const req = deferred<{ status: number; reply: string; ttfb_ms: number; duration_ms: number }>()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      testModel: vi.fn(() => req.promise),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    hostEl = document.createElement('div')
    document.body.appendChild(hostEl)
    root = createRoot(hostEl)

    act(() => {
      root?.render(<SmokeHost />)
    })

    act(() => {
      startSingleModelTest(makeSingleParams({ modelId: 'ui-smoke-model' }))
    })

    // 初始在前台打开，顶栏尚无胶囊
    expect(document.getElementById('topbar-model-test-capsule')).toBeNull()
    const bgBtn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.includes('后台运行'))
    expect(bgBtn).toBeDefined()

    // 点击「后台运行」后弹窗关闭，顶栏胶囊出现
    act(() => {
      bgBtn?.click()
    })
    const capsule = document.getElementById('topbar-model-test-capsule')
    expect(capsule).not.toBeNull()
    expect(capsule?.classList.contains('is-running')).toBe(true)

    // 后台完成，胶囊切换为完成态
    await act(async () => {
      req.resolve({ status: 200, reply: 'pong', ttfb_ms: 95, duration_ms: 210 })
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(document.getElementById('topbar-model-test-capsule')?.classList.contains('is-done-ok')).toBe(true)

    // 点击顶栏胶囊一步还原结果弹窗
    const mainBtn = document.querySelector<HTMLButtonElement>('#topbar-model-test-capsule .mt-capsule-main')
    act(() => {
      mainBtn?.click()
    })
    expect(document.getElementById('topbar-model-test-capsule')).toBeNull()
    expect(document.body.textContent).toContain('ui-smoke-model')
    expect(document.body.textContent).toContain('再测一次')

    // 点击关闭后清理已完成任务
    const closeBtn = Array.from(document.querySelectorAll('button')).find(b => b.textContent?.trim() === '关闭')
    act(() => {
      closeBtn?.click()
    })
    expect(getModelTestTasksSnapshot().tasks.length).toBe(0)
  })

  it('renders live SSE reasoning and reply deltas incrementally before settling on done frame', async () => {
    const encoder = new TextEncoder()
    let streamController: ReadableStreamDefaultController<Uint8Array> | null = null
    const sseStream = new ReadableStream<Uint8Array>({
      start(controller) {
        streamController = controller
      },
    })
    const fetchSpy = vi.fn(() => Promise.resolve(new Response(sseStream, {
      status: 200,
      headers: { 'Content-Type': 'text/event-stream; charset=utf-8' },
    })))
    vi.stubGlobal('fetch', fetchSpy)
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      platform: 'web',
      testModel: vi.fn(),
      terminateStatsRequest: vi.fn(() => Promise.resolve()),
    }

    const prevI18n = (window as unknown as { wbI18n?: unknown }).wbI18n
    ;(window as unknown as { wbI18n?: unknown }).wbI18n = {
      t: (key: string, params?: Record<string, string | number>) =>
        key.replace(/\{(\w+)\}/g, (_, name: string) =>
          params && name in params ? String(params[name]) : `{${name}}`,
        ),
    }

    try {
      hostEl = document.createElement('div')
      document.body.appendChild(hostEl)
      root = createRoot(hostEl)

      act(() => {
        root?.render(<SmokeHost />)
      })

      act(() => {
        startSingleModelTest(makeSingleParams({ modelId: 'live-stream-model', stream: true }))
      })

      await act(async () => {
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(fetchSpy).toHaveBeenCalledTimes(1)
      const [, init] = fetchSpy.mock.calls[0] as unknown as [string, RequestInit]
      expect(JSON.parse(String(init.body)).live_stream).toBe(true)

      await act(async () => {
        streamController?.enqueue(encoder.encode('data: {"type":"delta","reasoning":"先思考","ttfb_ms":42}\n\n'))
        await new Promise(resolve => setTimeout(resolve, 20))
      })
      expect(document.body.textContent).toContain('流式接收中')
      expect(document.body.textContent).toContain('先思考')
      expect(document.body.textContent).toContain('正在思考，等待正文输出…')

      await act(async () => {
        streamController?.enqueue(encoder.encode('data: {"type":"delta","content":"你好世界"}\n\n'))
        await new Promise(resolve => setTimeout(resolve, 70))
      })
      expect(document.body.textContent).toContain('你好世界')
      expect(document.body.textContent).toContain('已收 7 字')

      await act(async () => {
        streamController?.enqueue(encoder.encode(
          'data: {"type":"done","result":{"success":true,"status":200,"reply":"你好世界","reasoning":"先思考","ttfb_ms":42,"duration_ms":180}}\n\n',
        ))
        streamController?.close()
        await new Promise(resolve => setTimeout(resolve, 20))
      })
      expect(document.body.textContent).not.toContain('流式接收中')
      expect(document.body.textContent).toContain('你好世界')
      expect(document.body.textContent).toContain('再测一次')
    } finally {
      if (prevI18n === undefined) {
        delete (window as unknown as { wbI18n?: unknown }).wbI18n
      } else {
        ;(window as unknown as { wbI18n?: unknown }).wbI18n = prevI18n
      }
      vi.unstubAllGlobals()
    }
  })
})
