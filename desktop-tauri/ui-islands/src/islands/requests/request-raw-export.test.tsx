import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { RawExportButton, RawPane } from '../request-raw-panes'
import '../request-detail'
import {
  PRETTY_JSON_LIMIT_BYTES,
  REVOKE_OBJECT_URL_DELAY_MS,
  buildRawTrafficExport,
  buildRawTrafficExportFilename,
  isSsePayload,
  serializeRawTrafficJson,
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
  it('解析 JSON 请求/响应体并如实分模块标注脱敏、截断、网关错误和下游报文', () => {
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
    expect('redacted' in payload).toBe(false)
    expect(payload.redaction).toMatchObject({
      upstream: 'host_redacted',
      upstream_redacted: true,
      downstream: 'not_forced',
      downstream_headers_redacted: true,
      downstream_body_redacted: false,
      gateway_error_redacted: false,
    })
    expect(payload.redaction.note).toContain('外发前请人工核查')
    expect(payload.downstream_loaded).toBe(true)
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

  it('未加载 downstream（raw === idle）时显式标记 downstream_loaded: false', () => {
    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-no-downstream',
        status: 200,
        responseBody: '{"ok":true}',
      },
      raw: 'idle',
    })

    expect(payload.downstream_loaded).toBe(false)
    expect(payload.downstream).toBeUndefined()
    expect(payload.redaction).toMatchObject({
      upstream: 'host_redacted',
      upstream_redacted: true,
      downstream: 'not_loaded',
      downstream_headers_redacted: false,
      downstream_body_redacted: false,
      gateway_error_redacted: false,
    })
  })

  it('对下游常见敏感头做大小写不敏感兜底脱敏且保留普通字段', () => {
    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-ds-headers',
        status: 200,
        responseBody: '{"ok":true}',
      },
      raw: {
        body: {
          requestHeaders: {
            Authorization: 'Bearer sk-secret',
            'X-API-Key': 'key-123',
            Cookie: 'sid=abc',
            'Proxy-Authorization': 'Basic xyz',
            'Content-Type': 'application/json',
          },
          responseHeaders: {
            'Set-Cookie': 'session=secret; HttpOnly',
            'X-Request-Id': 'rid-1',
          },
          requestBody: JSON.stringify({
            headers: { authorization: 'Bearer nested-secret', accept: 'text/event-stream' },
            messages: [{ role: 'user', content: 'hello' }],
          }),
          responseBody: 'plain text response',
          truncated: false,
        },
        truncated: false,
      },
    })

    expect(payload.downstream).toEqual({
      request_headers: {
        Authorization: '[redacted]',
        'X-API-Key': '[redacted]',
        Cookie: '[redacted]',
        'Proxy-Authorization': '[redacted]',
        'Content-Type': 'application/json',
      },
      response_headers: {
        'Set-Cookie': '[redacted]',
        'X-Request-Id': 'rid-1',
      },
      request_body: {
        headers: { authorization: '[redacted]', accept: 'text/event-stream' },
        messages: [{ role: 'user', content: 'hello' }],
      },
      response_body: 'plain text response',
      truncated: false,
    })
  })

  it('保护对象类型的 requestBody 与 responseBody 不被转成 [object Object]', () => {
    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-obj-body',
        status: 200,
        requestBody: { model: 'gpt-5', stream: false },
        responseHeaders: { 'content-type': 'application/json' },
        responseBody: { id: 'resp_1', choices: [{ message: { content: 'ok' } }] },
      },
    })

    expect(payload.request.body).toEqual({ model: 'gpt-5', stream: false })
    expect(payload.response.body).toEqual({ id: 'resp_1', choices: [{ message: { content: 'ok' } }] })
    expect(payload.response.stream_raw).toBeNull()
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

  it('生成带请求 ID 和本地时间戳的安全文件名并过滤控制字符', () => {
    const dt = new Date(2026, 3, 9, 8, 7, 6)
    expect(buildRawTrafficExportFilename('req/01:foo bar', dt.getTime())).toBe(
      'req_01_foo_bar_20260409-080706_raw.json',
    )
    expect(buildRawTrafficExportFilename('req\x00\x0a\x1f\x7fbad', dt.getTime())).toBe(
      'req_bad_20260409-080706_raw.json',
    )
    expect(buildRawTrafficExportFilename('\x00\x1f\x7f', undefined, dt)).toBe(
      'request_20260409-080706_raw.json',
    )
    expect(buildRawTrafficExportFilename('', undefined, dt)).toBe(
      'request_20260409-080706_raw.json',
    )
  })

  it('大报文超过 1MB 时跳过缩进格式化，小报文保持缩进', () => {
    const small = buildRawTrafficExport({
      traffic: { id: 'req-small', status: 200, responseBody: '{"ok":true}' },
    })
    const smallJson = serializeRawTrafficJson(small)
    expect(smallJson).toContain('\n  "schema_version": 1,')

    const largeText = 'x'.repeat(PRETTY_JSON_LIMIT_BYTES + 128)
    const large = buildRawTrafficExport({
      traffic: { id: 'req-large', status: 200, responseBody: largeText },
    })
    const largeJson = serializeRawTrafficJson(large)
    expect(largeJson.startsWith('{"schema_version":1,')).toBe(true)
    expect(largeJson.trimEnd().includes('\n')).toBe(false)
    expect(JSON.parse(largeJson).response.body).toBe(largeText)
  })
})

describe('RawExportButton 与固定底栏位置', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(() => {
    vi.useRealTimers()
    act(() => {
      window.wbRequestDetail?.close()
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
    delete (window as unknown as { wbApp?: unknown }).wbApp
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    vi.restoreAllMocks()
  })

  it('RawPane 可滚动正文不再包含导出 JSON 按钮', () => {
    act(() => {
      root.render(
        <RawPane
          state={{
            data: {
              id: 'req-ui-001',
              url: 'https://api.example.com/v1/messages',
              provider: 'anthropic',
              status: 200,
              requestBody: '{"model":"claude-sonnet"}',
              responseBody: '{"id":"msg_1"}',
            },
          }}
        />,
      )
    })

    const btn = Array.from(container.querySelectorAll('button')).find(b => b.textContent?.includes('导出 JSON'))
    expect(btn).toBeUndefined()
  })

  it('点击导出 JSON 按钮会触发合并 JSON 下载、提示核查下游正文并在 5s 后释放 ObjectURL', async () => {
    vi.useFakeTimers()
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
        <RawExportButton
          data={{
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
          }}
          raw='idle'
        />,
      )
    })

    const btn = Array.from(container.querySelectorAll('button')).find(b => b.textContent?.includes('导出 JSON'))
    expect(btn).toBeTruthy()
    expect(btn?.getAttribute('title')).toContain('外发前请核查下游正文')

    act(() => {
      btn!.click()
    })

    expect(createObjectURLSpy).toHaveBeenCalledTimes(1)
    expect(clickSpy).toHaveBeenCalledTimes(1)
    expect(toastSpy).toHaveBeenCalledWith(
      '已导出 req-ui-001_20261219-102030_raw.json（外发前请核查下游正文）',
      'ok',
    )
    expect(capturedBlob).not.toBeNull()

    const parsed = JSON.parse(await capturedBlob!.text())
    expect(parsed.schema_version).toBe(1)
    expect(parsed.request_id).toBe('req-ui-001')
    expect('redacted' in parsed).toBe(false)
    expect(parsed.downstream_loaded).toBe(false)
    expect(parsed.request.body).toEqual({ model: 'claude-sonnet' })
    expect(parsed.response.body).toEqual({ id: 'msg_1' })

    expect(revokeSpy).not.toHaveBeenCalled()
    act(() => {
      vi.advanceTimersByTime(REVOKE_OBJECT_URL_DELAY_MS - 1)
    })
    expect(revokeSpy).not.toHaveBeenCalled()
    act(() => {
      vi.advanceTimersByTime(1)
    })
    expect(revokeSpy).toHaveBeenCalledTimes(1)
    expect(revokeSpy).toHaveBeenCalledWith('blob:mock-raw-json')
  })

  it('RequestDetail 将导出 JSON 按钮渲染在固定的 DialogFooter 内而非 DialogBody 内', async () => {
    const getDebugTraffic = vi.fn().mockResolvedValue({
      id: 'req-modal-1',
      url: 'https://api.example.com/v1/chat/completions',
      provider: 'openai',
      status: 200,
      requestHeaders: { authorization: '[redacted]' },
      requestBody: '{"model":"gpt-5"}',
      responseHeaders: { 'content-type': 'application/json' },
      responseBody: '{"ok":true}',
      truncated: false,
    })
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      getDebug: vi.fn().mockResolvedValue({ debugMode: true }),
      getDebugTraffic,
      getStatsRequestRaw: vi.fn(),
      terminateStatsRequest: vi.fn(),
    }

    await act(async () => {
      window.wbRequestDetail?.open('req-modal-1', {
        id: 'req-modal-1',
        status: 200,
        detailsLoaded: true,
      })
    })

    const rawTab = Array.from(document.body.querySelectorAll('button, [role="radio"]'))
      .find(el => el.textContent?.trim() === '原始报文') as HTMLElement | undefined
    expect(rawTab).toBeTruthy()

    await act(async () => {
      rawTab!.click()
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(getDebugTraffic).toHaveBeenCalledWith('req-modal-1')
    const footer = document.body.querySelector('[data-slot="dialog-footer"]')
    const body = document.body.querySelector('[data-slot="dialog-body"]')
    const footerBtn = Array.from(footer?.querySelectorAll('button') ?? [])
      .find(b => b.textContent?.includes('导出 JSON'))
    const bodyBtn = Array.from(body?.querySelectorAll('button') ?? [])
      .find(b => b.textContent?.includes('导出 JSON'))

    expect(footerBtn).toBeTruthy()
    expect(bodyBtn).toBeUndefined()
  })

  it('仅错误模式捕获的 errorAttempts 会随现有 raw 导出入口合并输出', () => {
    const payload = buildRawTrafficExport({
      traffic: {
        id: 'req-err-only',
        ts: 1700000000000,
        captureMode: 'errors_only',
        url: 'https://api.example.com/v1/chat',
        provider: 'codex',
        status: 400,
        requestHeaders: { authorization: '[redacted]' },
        requestBody: { model: 'gpt-5', tools: [{ bad: true }] },
        responseHeaders: { 'content-type': 'application/json' },
        responseBody: '{"error":{"message":"invalid tool schema"}}',
        errorAttempts: [
          {
            attempt: 1,
            ts: 1700000000000,
            lastTs: 1700000001000,
            occurrences: 2,
            category: 'upstream_4xx',
            reason: 'invalid tool schema',
            provider: 'codex',
            account: 'acc-1',
            url: 'https://api.example.com/v1/chat',
            requestHeaders: { authorization: '[redacted]' },
            requestBody: { model: 'gpt-5', tools: [{ bad: true }] },
            status: 400,
            responseHeaders: { 'content-type': 'application/json' },
            responseBody: '{"error":{"message":"invalid tool schema"}}',
          },
        ],
      },
      row: { id: 'req-err-only', status: 200 },
      raw: 'gone',
    })

    expect(payload.capture_mode).toBe('errors_only')
    expect(payload.downstream_loaded).toBe(false)
    expect(payload.error_attempts).toHaveLength(1)
    expect(payload.error_attempts?.[0].occurrences).toBe(2)
    expect(payload.error_attempts?.[0].category).toBe('upstream_4xx')
    expect(payload.error_attempts?.[0].response.body).toEqual({ error: { message: 'invalid tool schema' } })
  })
})
