import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ModelTestSheet } from '../../mobile/src/views/ForwardingSheets'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const keys = [
  { id: 'disabled', key: 'sk-disabled', enabled: false },
  { id: 'first', name: 'First', key: 'sk-first', masked: 'sk-***1', enabled: true },
  { id: 'second', name: 'Second', key: 'sk-second', masked: 'sk-***2', enabled: true },
]

let root: Root

async function openSheet(kind: string, availableKeys = keys) {
  const requests: RequestInit[] = []
  vi.spyOn(globalThis, 'fetch').mockImplementation(async (url, init) => {
    if (url === '/api/model-access/keys') return Response.json({ keys: availableKeys })
    if (url === '/api/models/test' && init?.method === 'POST') {
      requests.push(init)
      return Response.json({ ok: true })
    }
    throw new Error(`Unexpected request: ${url}`)
  })
  root = createRoot(document.createElement('div'))
  await act(async () => {
    root.render(<ModelTestSheet model={{ id: 'demo', provider: 'test', kind }} onClose={() => {}} />)
  })
  const send = Array.from(document.querySelectorAll('button')).find(b => b.textContent === '发送测试请求')!
  return { requests, send }
}

afterEach(() => {
  act(() => root.unmount())
})

describe('移动端在线模型连通测试', () => {
  it.each([['chat', 'chat_completions'], ['image', 'images_generations']])(
    '%s 默认使用第一把启用的 Key，切换后只在请求头携带所选 Key',
    async (kind, protocol) => {
      const { requests, send } = await openSheet(kind)
      await act(async () => send.click())
      expect(new Headers(requests[0].headers).get('x-api-key')).toBe('sk-first')

      const select = document.querySelector('select')!
      expect(Array.from(select.options, option => option.value)).toEqual(['first', 'second'])
      expect(select.value).toBe('first')
      expect(select.textContent).not.toContain('sk-first')
      act(() => {
        select.value = 'second'
        select.dispatchEvent(new Event('change', { bubbles: true }))
      })
      await act(async () => send.click())
      const headers = new Headers(requests[1].headers)
      expect(headers.get('x-api-key')).toBe('sk-second')
      expect(headers.get('Authorization')).toBe('Bearer sk-second')
      expect(JSON.parse(String(requests[1].body))).toEqual({
        provider: 'test', model: 'demo', protocol, prompt: expect.any(String),
      })
    },
  )

  it('没有可用 Key 时提示创建并启用，禁止发送', async () => {
    const { send, requests } = await openSheet('chat', [])
    expect(send.disabled).toBe(true)
    expect(document.body.textContent).toContain('创建并启用')
    await act(async () => send.click())
    expect(requests).toHaveLength(0)
  })
})
