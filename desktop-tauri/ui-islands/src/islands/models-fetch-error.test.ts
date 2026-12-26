import { describe, expect, it } from 'vitest'
import { parseModelFetchError } from './models-fetch-error'

const marker = '\n\n[AGENT2API_MODEL_UPSTREAM_RESPONSE_V1]:'

describe('模型获取原始响应', () => {
  it('分开保留模型接口说明和脱敏的真实上游原文', () => {
    const body = '<!doctype html>\n<h1>Login required</h1>'
    const error = parseModelFetchError(`上游返回了 HTML 网页（请求地址：https://api.example.com/v1/models）：请检查 Base URL${marker}{"status":200,"contentType":"text/html","body":${JSON.stringify(body)},"bodyBytes":${body.length},"truncated":false}`)
    expect(error.message).toContain('请检查 Base URL')
    expect(error.status).toBe('200')
    expect(error.bodyKind).toBe('upstream')
    expect(error.body).toBe(body)
    expect(error.upstream?.contentType).toBe('text/html')
  })

  it('连接失败时说明没有收到上游响应', () => {
    const error = parseModelFetchError('上游请求失败（请求地址：https://api.example.com/v1/models）: connection timed out')
    expect(error.bodyKind).toBe('request')
    expect(error.message).toContain('connection timed out')
    expect(error.upstream).toBeUndefined()
  })

  it('兼容旧版报错与损坏的封装', () => {
    expect(parseModelFetchError('上游返回 401: invalid_api_key').body).toBe('invalid_api_key')
    const damaged = parseModelFetchError(`请求失败${marker}{damaged}`)
    expect(damaged.message).toContain(marker)
  })
})
