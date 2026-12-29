import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  buildView,
  normalizeCustomServiceTier,
  setBinding,
  type CustomProviderRecord,
} from './models-custom-source'

function installBridge(initial: CustomProviderRecord) {
  let current: CustomProviderRecord = structuredClone(initial)
  const requests: Array<{ method: string; path: string; body: unknown }> = []
  const win = window as unknown as Record<string, unknown>
  win.wbProviders = {
    customList: () => [current],
    absorbCustom: (next: CustomProviderRecord) => {
      current = structuredClone(next)
    },
    customRequest: vi.fn(async (method: string, path: string, body: unknown) => {
      requests.push({ method, path, body })
      const payload = body as { models: CustomProviderRecord['models']; mappings: CustomProviderRecord['mappings'] }
      current = {
        ...current,
        models: structuredClone(payload.models),
        mappings: structuredClone(payload.mappings),
      }
      return { provider: structuredClone(current) }
    }),
  }
  return {
    getCurrent: () => current,
    requests,
  }
}

afterEach(() => {
  delete (window as unknown as Record<string, unknown>).wbProviders
})

describe('自定义提供商模型与映射 serviceTier', () => {
  it('归一化支持 fast/priority/ultrafast 并丢弃非法值', () => {
    expect(normalizeCustomServiceTier('fast')).toBe('priority')
    expect(normalizeCustomServiceTier('PRIORITY')).toBe('priority')
    expect(normalizeCustomServiceTier('ultra-fast')).toBe('ultrafast')
    expect(normalizeCustomServiceTier('ultra_fast')).toBe('ultrafast')
    expect(normalizeCustomServiceTier('default')).toBe('')
    expect(normalizeCustomServiceTier('flex')).toBe('')
    expect(normalizeCustomServiceTier('')).toBe('')
    expect(normalizeCustomServiceTier(null)).toBe('')
  })

  it('buildView 透出默认模型与别名各自独立的 serviceTier，setBinding 保留/修改/清除不串味', async () => {
    const bridge = installBridge({
      id: 'custom-tier01',
      name: 'OpenAI Relay',
      protocol: 'responses',
      baseUrl: 'https://api.openai.com/v1',
      models: [
        { id: 'gpt-6', enabled: true, reasoning: 'high', serviceTier: 'fast' },
      ],
      mappings: [
        { alias: 'gpt-6-plain', target: 'gpt-6', enabled: true, reasoning: '' },
      ],
    })

    const initialView = buildView('custom-tier01')
    expect(initialView?.mappings.find(m => m.alias === 'gpt-6')?.serviceTier).toBe('priority')
    expect(initialView?.mappings.find(m => m.alias === 'gpt-6-plain')?.serviceTier).toBe('')

    // 切换开关或改思考等级时不能把默认模型的 serviceTier 丢掉
    await setBinding('custom-tier01', 'gpt-6', 'gpt-6', { reasoning: 'medium' })
    expect(bridge.getCurrent().models?.[0].serviceTier).toBe('priority')

    await setBinding('custom-tier01', 'gpt-6', 'gpt-6', { enabled: false })
    expect(bridge.getCurrent().models?.[0].serviceTier).toBe('priority')

    // 新增带 ultrafast 的别名，并清空默认模型的 serviceTier
    await setBinding('custom-tier01', 'gpt-6-ultra', 'gpt-6', {
      reasoning: '',
      serviceTier: 'ultrafast',
      create: true,
    })
    await setBinding('custom-tier01', 'gpt-6', 'gpt-6', { serviceTier: '' })

  const updated = bridge.getCurrent()
    expect('serviceTier' in (updated.models?.[0] || {})).toBe(false)
    expect(updated.mappings?.find(m => m.alias === 'gpt-6-ultra')?.serviceTier).toBe('ultrafast')
    expect('serviceTier' in (updated.mappings?.find(m => m.alias === 'gpt-6-plain') || {})).toBe(false)
  })
})

describe('Gemini 与 Vertex AI 极速模式地址规范化', () => {
  it('Vertex AI 带版本前缀不再误拼 /v1beta，AI Studio 仍补齐 /v1beta', async () => {
    const { geminiVersionedBase, previewCustomEndpointUrl } = await import('./models-custom-source')
    expect(geminiVersionedBase('https://generativelanguage.googleapis.com')).toBe(
      'https://generativelanguage.googleapis.com/v1beta',
    )
    expect(geminiVersionedBase('https://aiplatform.googleapis.com/v1/publishers/google')).toBe(
      'https://aiplatform.googleapis.com/v1/publishers/google',
    )
    expect(geminiVersionedBase('https://aiplatform.googleapis.com/v1/publishers/google/models/')).toBe(
      'https://aiplatform.googleapis.com/v1/publishers/google',
    )
    expect(
      previewCustomEndpointUrl('https://aiplatform.googleapis.com/v1/publishers/google', 'gemini'),
    ).toBe('https://aiplatform.googleapis.com/v1/publishers/google/models/{model}:generateContent')
    expect(
      previewCustomEndpointUrl('https://aiplatform.googleapis.com/v1beta1/projects/p1/locations/us-central1/publishers/google', 'gemini'),
    ).toBe('https://aiplatform.googleapis.com/v1beta1/projects/p1/locations/us-central1/publishers/google/models/{model}:generateContent')
  })
})
