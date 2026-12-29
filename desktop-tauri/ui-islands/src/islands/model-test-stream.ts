import { t } from '../i18n'
import { requestDirect, requestError } from './assistant-api'
import type { TestModelResponse } from './model-test-result'
import type { TestModelRequest } from './model-test-shared'

export type LiveModelTestDelta = {
  content: string
  reasoning: string
  ttfbMs?: number | null
}

type StreamBridgeProbe = {
  workbuddyDesktop?: {
    platform?: string
    directCredentials?: unknown
    remoteFetch?: unknown
  }
}

/** 只有具备直连 SSE 能力（网页端 / 桌面直连凭证 / 远端流式桥）时才启用逐字流式测试。 */
export function canUseLiveModelTestStream(): boolean {
  if (typeof window === 'undefined' || typeof fetch !== 'function') return false
  const api = (window as unknown as StreamBridgeProbe).workbuddyDesktop
  if (!api) return false
  return (
    api.platform === 'web'
    || typeof api.directCredentials === 'function'
    || typeof api.remoteFetch === 'function'
  )
}

function isTestModelResponse(value: unknown): value is TestModelResponse {
  if (!value || typeof value !== 'object') return false
  const obj = value as Record<string, unknown>
  return typeof obj.status === 'number' || typeof obj.success === 'boolean'
}

/**
 * 以 SSE 方式调用 `POST /api/models/test`（`live_stream: true`）。
 * 若后端返回普通 JSON（如旧版服务端或前置校验失败），自动按原口径兼容返回或抛出可读错误。
 */
export async function runLiveModelTestStream(
  body: TestModelRequest,
  apiKey: string,
  options: {
    signal?: AbortSignal
    onDelta: (delta: LiveModelTestDelta) => void
  },
): Promise<TestModelResponse | null> {
  const response = await requestDirect('/api/models/test', {
    method: 'POST',
    body: { ...body, live_stream: true },
    signal: options.signal,
    apiKey,
  })
  const contentType = (response.headers.get('content-type') || '').toLowerCase()
  if (!contentType.includes('text/event-stream')) {
    const raw = await response.text()
    let parsed: unknown = null
    try { parsed = raw ? JSON.parse(raw) : null } catch { parsed = null }
    if (isTestModelResponse(parsed)) {
      return parsed
    }
    const envelope = parsed && typeof parsed === 'object'
      ? parsed as { data?: unknown; success?: boolean }
      : null
    if (response.ok && envelope?.success !== false && envelope && isTestModelResponse(envelope.data)) {
      return envelope.data
    }
    if (!response.ok || envelope?.success === false) {
      throw requestError(parsed, response.status, 'POST', '/api/models/test')
    }
    return null
  }

  if (!response.body) {
    return {
      success: false,
      status: 502,
      error: t('流式测试响应为空'),
    }
  }

  const reader = response.body.getReader()
  const decoder = new TextDecoder()
  let buffer = ''
  let finalResult: TestModelResponse | null = null

  const consumeLine = (rawLine: string) => {
    const line = rawLine.trim()
    if (!line.startsWith('data:')) return
    const payloadText = line.slice(5).trim()
    if (!payloadText || payloadText === '[DONE]') return
    let event: unknown
    try { event = JSON.parse(payloadText) } catch { return }
    if (!event || typeof event !== 'object') return
    const obj = event as Record<string, unknown>
    if (obj.type === 'delta') {
      const content = typeof obj.content === 'string' ? obj.content : ''
      const reasoning = typeof obj.reasoning === 'string' ? obj.reasoning : ''
      const ttfbMs = typeof obj.ttfb_ms === 'number' && Number.isFinite(obj.ttfb_ms)
        ? obj.ttfb_ms
        : undefined
      if (content || reasoning) {
        options.onDelta({ content, reasoning, ttfbMs })
      }
      return
    }
    if (obj.type === 'done' && obj.result && typeof obj.result === 'object') {
      finalResult = obj.result as TestModelResponse
    }
  }

  try {
    while (true) {
      const { value, done } = await reader.read()
      if (done) break
      if (value) {
        buffer += decoder.decode(value, { stream: true })
        let newlineIndex = buffer.indexOf('\n')
        while (newlineIndex !== -1) {
          consumeLine(buffer.slice(0, newlineIndex))
          buffer = buffer.slice(newlineIndex + 1)
          newlineIndex = buffer.indexOf('\n')
        }
      }
    }
    buffer += decoder.decode()
    if (buffer.trim()) consumeLine(buffer)
  } catch (error) {
    if (options.signal?.aborted) return null
    throw error
  } finally {
    try { reader.releaseLock() } catch { /* ignore */ }
  }

  if (options.signal?.aborted) return null
  if (finalResult) return finalResult
  return {
    success: false,
    status: 502,
    error: t('流式测试连接提前中断，未收到最终结果'),
  }
}
