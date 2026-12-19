import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RawPane } from '../request-raw-panes'
import {
  buildRawTrafficExport,
  buildRawTrafficExportFilename,
  isSsePayload,
} from './request-raw-export'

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

describe('request-raw-export', () => {
  it('解析 JSON 请求/响应体并保留脱敏、截断、网关错误和下游报文', () => {
    const fixedNow = new Date(2026, 11, 19, 14, 5, 30)
    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-abc-123',
        ts: 1766124330000,
        url: 'https://api.example.com/v1/chat/completions',
        provider: 'openai',
        status: 502,
        requestHeaders: { authorization: '[redacted]', 'content-type': 'application/json' },
        requestBody: '{"model":"gpt-5","messages":[{"role":"user","content":"hi"}]}',
        responseHeaders: { 'content-type': 'application/json' },
        responseBody: '{"error":{"message":"bad gateway"}}',
        truncated: true,
      },
      row: {
        id: 'req-abc-123',
        status: 502,
        error: 'upstream 502',
        model: 'gpt-5',
        clientModel: 'gpt-5',
        upstreamModel: 'gpt-5-2026',
        accountName: 'acct-1',
        clientProtocol: 'openai-chat',
        upstreamProtocol: 'openai-responses',
        isStream: false,
        durationMs: 1234,
        firstResponseMs: 321,
        attempts: 2,
        attemptDetails: [{ provider: 'openai', status: 502, error: 'upstream 502' }],
      },
      raw: {
        body: {
          requestBody: '{"messages":[{"role":"user","content":"hi"}]}',
          responseBody: '{"error":"bad gateway"}',
          truncated: false,
        },
        truncated: false,
      },
      now: fixedNow,
    })

    expect(payload.schema_version).toBe(1)
    expect(payload.request_id).toBe('req-abc-123')
    expect(payload.redacted).toBe(true)
    expect(payload.truncated).toBe(true)
    expect(payload.truncated_sources).toEqual(['upstream'])
    expect(payload.request.url).toBe('https://api.example.com/v1/chat/completions')
    expect(payload.request.headers).toEqual({
      authorization: '[redacted]',
      'content-type': 'application/json',
    })
    expect(payload.request.body).toEqual({
      model: 'gpt-5',
      messages: [{ role: 'user', content: 'hi' }],
    })
    expect(payload.response.status).toBe(502)
    expect(payload.response.body).toEqual({ error: { message: 'bad gateway' } })
    expect(payload.response.stream_raw).toBeNull()
    expect(payload.gateway_error).toEqual({
      status: 502,
      error: 'upstream 502',
      attempts: 2,
      attempt_details: [{ provider: 'openai', status: 502, error: 'upstream 502' }],
    })
    expect(payload.downstream).toEqual({
      request_body: { messages: [{ role: 'user', content: 'hi' }] },
      response_body: { error: 'bad gateway' },
      truncated: false,
    })
    expect(payload.meta.model).toBe('gpt-5')
    expect(payload.meta.duration_ms).toBe(1234)
  })

  it('SSE 流式响应原样写入 stream_raw 且不破坏换行', () => {
    const sse = 'event: message\ndata: {"delta":"hel"}\n\ndata: {"delta":"lo"}\n\ndata: [DONE]\n\n'
    expect(isSsePayload(sse, { 'content-type': 'text/event-stream; charset=utf-8' })).toBe(true)
    expect(isSsePayload(sse, {})).toBe(true)
    expect(isSsePayload('{"ok":true}', { 'content-type': 'application/json' })).toBe(false)

    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-sse',
        status: 200,
        responseHeaders: { 'Content-Type': 'text/event-stream' },
        responseBody: sse,
        truncated: false,
      },
    })

    expect(payload.response.body).toBeNull()
    expect(payload.response.stream_raw).toBe(sse)
    expect(payload.truncated).toBe(false)
    expect(payload.truncated_sources).toBeUndefined()
    expect(payload.gateway_error).toBeNull()
  })

  it('生成带请求 ID 和本地时间戳的安全文件名', () => {
    const dt = new Date(2026, 3, 9, 8, 7, 6)
    expect(buildRawTrafficExportFilename('req/01:foo bar', dt.getTime())).toBe(
      'req_01_foo_bar_20260409-080706_raw.json',
    )
    expect(buildRawTrafficExportFilename('', undefined, dt)).toBe(
      'request_20260409-080706_raw.json',
    )
  })
})

describe('RawPane 导出 JSON 按钮', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    act(() => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
    delete (window as unknown as { wbApp?: unknown }).wbApp
    vi.restoreAllMocks()
  })

  it('点击导出 JSON 按钮会触发合并 JSON 下载并给出提示', async () => {
    const toastSpy = vi.fn()
    ;(window as unknown as { wbApp?: { toast?: typeof toastSpy } }).wbApp = { toast: toastSpy }

    let capturedBlob: Blob | null = null
    const createObjectURLSpy = vi.spyOn(URL, 'createObjectURL').mockImplementation((obj: Blob | MediaSource) => {
      capturedBlob = obj as Blob
      return 'blob:mock-raw-json'
    })
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})

    const ts = new Date(2026, 11, 19, 10, 20, 30).getTime()
    act(() => {
      root.render(
        <RawPane
          state={{
            data: {
              id: 'req-ui-001',
              ts,
              url: 'https://api.example.com/v1/messages',
              provider: 'anthropic',
              status: 200,
              requestHeaders: { 'x-api-key': '[redacted]' },
              requestBody: '{"model":"claude-sonnet"}',
              responseHeaders: { 'content-type': 'application/json' },
              responseBody: '{"id":"msg_1"}',
              truncated: false,
            },
          }}
        />,
      )
    })

    const btn = Array.from(container.querySelectorAll('button')).find(b => b.textContent?.includes('导出 JSON'))
    expect(btn).toBeTruthy()

    act(() => {
      btn!.click()
    })

    expect(createObjectURLSpy).toHaveBeenCalledTimes(1)
    expect(clickSpy).toHaveBeenCalledTimes(1)
    expect(toastSpy).toHaveBeenCalledWith('已导出 req-ui-001_20261219-102030_raw.json', 'ok')
    expect(capturedBlob).not.toBeNull()

    const parsed = JSON.parse(await capturedBlob!.text())
    expect(parsed.schema_version).toBe(1)
    expect(parsed.request_id).toBe('req-ui-001')
    expect(parsed.request.body).toEqual({ model: 'claude-sonnet' })
    expect(parsed.response.body).toEqual({ id: 'msg_1' })
    expect(revokeSpy).not.toHaveBeenCalled()
  })
})
