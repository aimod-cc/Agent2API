import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { visionLabel, visionPublicModels, VisionSpecialPanel } from './routing-special-panels'
import type { SpecialEditor, VisionConfig, VisionRuleItem, VisionView } from './routing-special-state'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function makeView(rules: VisionRuleItem[], override?: Partial<VisionView>): VisionView {
  return {
    config: {
      enabled: true,
      rules,
      assist: { models: [], source: 'shared', target: null, reuseResults: true },
      reroute: { models: [], preferCurrentRoute: true, fallback: 'stop', targets: [] },
      unknownCapability: 'try_original',
      timeoutSeconds: 30,
    },
    revision: 'rev-1',
    models: [
      { provider: 'deepseek', providerLabel: 'DeepSeek', model: 'deepseek-r1', name: 'DeepSeek R1', capabilities: { supportsImages: false } },
      { provider: 'openai', providerLabel: 'OpenAI', model: 'gpt-4o', name: 'GPT-4o', capabilities: { supportsImages: true } },
      { provider: 'openrouter', providerLabel: 'OpenRouter', model: 'gpt-4o', name: 'GPT-4o', capabilities: { supportsImages: false } },
    ],
    publicModels: [
      {
        id: 'deepseek-r1',
        name: 'DeepSeek R1',
        provider: 'deepseek',
        providerLabel: 'DeepSeek',
        providers: ['deepseek'],
        capabilities: { supportsImages: false },
        supportsVision: false,
      },
      {
        id: 'gpt-4o',
        name: 'GPT-4o',
        provider: 'openai',
        providerLabel: 'OpenAI',
        providers: ['openai', 'openrouter'],
        capabilities: { supportsImages: false },
        supportsVision: true,
      },
      {
        id: 'claude-sonnet-4-6',
        name: 'Claude Sonnet 4.6',
        provider: 'anthropic',
        providerLabel: 'Anthropic',
        providers: ['anthropic'],
        capabilities: { supportsImages: true },
        supportsVision: true,
      },
      {
        id: 'gemini-2.5-pro',
        name: 'Gemini 2.5 Pro',
        provider: 'google',
        providerLabel: 'Google',
        providers: ['google'],
        capabilities: { supportsImages: true },
      },
    ],
    sharedTarget: null,
    maxTargets: 4,
    maxModels: 10,
    legacyExpanded: false,
    ...override,
  }
}

function Harness({ initialView, onSave }: {
  initialView: VisionView
  onSave: (config: VisionConfig) => void
}) {
  const [draft, setDraft] = React.useState<VisionConfig>(() => structuredClone(initialView.config))
  const editor: SpecialEditor<VisionConfig, VisionView> = {
    view: initialView,
    draft,
    loading: false,
    saving: false,
    error: '',
    dirty: JSON.stringify(draft) !== JSON.stringify(initialView.config),
    update: mutate => setDraft(current => mutate(current)),
    save: async () => { onSave(draft); return true },
    reload: async () => {},
    discard: () => setDraft(structuredClone(initialView.config)),
  }
  return <VisionSpecialPanel editor={editor} />
}

const getOptionLabels = () =>
  Array.from(document.body.querySelectorAll('[data-slot="combobox-content"] [data-slot="combobox-item"]'))
    .map(el => el.textContent?.trim() || '')

const clickOption = async (label: string) => {
  const item = Array.from(document.body.querySelectorAll('[data-slot="combobox-content"] [data-slot="combobox-item"]'))
    .find(el => el.textContent?.trim() === label) as HTMLElement | undefined
  expect(item).toBeTruthy()
  await act(async () => {
    item!.click()
    await Promise.resolve()
  })
}

const toggleCombo = async (trigger: HTMLButtonElement) => {
  await act(async () => {
    trigger.click()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
}

const openCombo = async (ariaLabel: string) => {
  const trigger = document.body.querySelector(`button[aria-label="${ariaLabel}"]`) as HTMLButtonElement | null
  expect(trigger).toBeTruthy()
  await toggleCombo(trigger!)
  return trigger!
}

const clickButton = async (text: string) => {
  const button = Array.from(document.body.querySelectorAll('button'))
    .find(el => el.textContent?.trim() === text) as HTMLButtonElement | undefined
  expect(button).toBeTruthy()
  await act(async () => {
    button!.click()
    await Promise.resolve()
  })
}

describe('图片兼容特殊路由面板', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(1024)
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(768)
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.tagName === 'BUTTON') {
        return {
          x: 20, y: 20, top: 20, left: 20, right: 220, bottom: 52, width: 200, height: 32,
          toJSON: () => ({}),
        } as DOMRect
      }
      return {
        x: 0, y: 0, top: 0, left: 0, right: 1024, bottom: 768, width: 1024, height: 768,
        toJSON: () => ({}),
      } as DOMRect
    })
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    window.wbI18n = {
      t: (key, params) => (params ? key.replace(/\{(\w+)\}/g, (_, k) => String(params[k] ?? '')) : key),
      locale: () => 'zh-Hans',
      rawLocale: () => 'zh-Hans',
      setLocale: vi.fn(),
      sweep: vi.fn(),
      LOCALES: [],
    }
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
    vi.restoreAllMocks()
  })

  it('visionLabel 与 visionPublicModels 正确处理对外模型口径、大小写兜底、旧版标签及缺省聚合', () => {
    const view = makeView([])
    expect(visionLabel(view, null)).toBe('')
    expect(visionLabel(view, { provider: '', model: '' })).toBe('')
    expect(visionLabel(view, { provider: '', model: 'CLAUDE-SONNET-4-6' })).toBe('claude-sonnet-4-6')
    expect(visionLabel(view, { provider: '', model: 'custom-unlisted' })).toBe('custom-unlisted')
    expect(visionLabel(view, { provider: 'deepseek', model: 'deepseek-r1' })).toBe('DeepSeek · deepseek-r1')
    expect(visionLabel(view, { provider: 'legacy', model: 'old-model' })).toBe('legacy · old-model')

    const fallback = visionPublicModels({
      models: [
        { provider: 'openai', providerLabel: 'OpenAI', model: 'gpt-4o', name: 'GPT-4o', capabilities: { supportsImages: true } },
        { provider: 'openrouter', providerLabel: 'OpenRouter', model: 'GPT-4o', name: 'GPT-4o', capabilities: { supportsImages: false } },
        { provider: 'anthropic', providerLabel: 'Anthropic', model: 'claude-3-7', name: 'Claude', capabilities: { supportsImages: true } },
        { provider: 'google', providerLabel: 'Google', model: 'gemini-v', name: 'Gemini', capabilities: { supportsImages: true } },
        { provider: 'deepseek', providerLabel: 'DeepSeek', model: 'gemini-v', name: 'Gemini', capabilities: { supportsImages: null } },
      ],
    })
    expect(fallback.map(item => ({
      id: item.id,
      supportsImages: item.capabilities?.supportsImages,
      supportsVision: item.supportsVision,
    }))).toEqual([
      { id: 'gpt-4o', supportsImages: false, supportsVision: true },
      { id: 'claude-3-7', supportsImages: true, supportsVision: true },
      { id: 'gemini-v', supportsImages: null, supportsVision: true },
    ])
  })

  it('弹窗优先展示去重后的对外模型 ID，按视觉能力筛选下拉并以空 provider 保存', async () => {
    const onSave = vi.fn()
    await act(async () => {
      root.render(<Harness initialView={makeView([])} onSave={onSave} />)
    })

    await clickButton('添加规则')

    const listTrigger = await openCombo('哪些模型用这种方式')
    expect(getOptionLabels()).toEqual(['deepseek-r1', 'gpt-4o'])
    await clickOption('deepseek-r1')
    await toggleCombo(listTrigger)

    await openCombo('用哪只模型识图')
    expect(getOptionLabels()).toEqual(['沿用工具服务的视觉模型', 'gpt-4o', 'claude-sonnet-4-6', 'gemini-2.5-pro'])
    await clickOption('claude-sonnet-4-6')

    await clickButton('保存规则')
    await clickButton('保存')

    expect(onSave).toHaveBeenCalledTimes(1)
    const saved = onSave.mock.calls[0]![0] as VisionConfig
    expect(saved.rules).toHaveLength(1)
    expect(saved.rules[0]!.models).toEqual([{ provider: '', model: 'deepseek-r1' }])
    expect(saved.rules[0]!.source).toBe('custom')
    expect(saved.rules[0]!.target).toEqual({ provider: '', model: 'claude-sonnet-4-6', reasoning: '' })
  })

  it('整体接管弹窗仅展示视觉模型并保存为空 provider 目标', async () => {
    const onSave = vi.fn()
    const rerouteRule: VisionRuleItem = {
      enabled: true,
      models: [{ provider: '', model: 'deepseek-r1' }],
      mode: 'reroute',
      source: 'shared',
      target: null,
      reuseResults: true,
      preferCurrentRoute: false,
      fallback: 'stop',
      targets: [],
    }
    await act(async () => {
      root.render(<Harness initialView={makeView([rerouteRule])} onSave={onSave} />)
    })

    const row = container.querySelector('.rp-row') as HTMLElement | null
    expect(row?.textContent).toContain('deepseek-r1 看不了图时')
    await act(async () => {
      row!.click()
      await Promise.resolve()
    })

    await openCombo('接管回答的模型')
    expect(getOptionLabels()).toEqual(['gpt-4o', 'claude-sonnet-4-6', 'gemini-2.5-pro'])
    await clickOption('gemini-2.5-pro')

    await clickButton('保存规则')
    await clickButton('保存')

    expect(onSave).toHaveBeenCalledTimes(1)
    const saved = onSave.mock.calls[0]![0] as VisionConfig
    expect(saved.rules[0]!.targets).toEqual([{ provider: '', model: 'gemini-2.5-pro', reasoning: '' }])
    expect(saved.rules[0]!.fallback).toBe('designated')
  })

  it('已保存的旧版提供商绑定规则在列表与弹窗中保持「提供商 · 上游模型」显示且不丢失', async () => {
    const onSave = vi.fn()
    const legacyRule: VisionRuleItem = {
      enabled: true,
      models: [{ provider: 'deepseek', model: 'deepseek-r1' }],
      mode: 'assist',
      source: 'custom',
      target: { provider: 'openai', model: 'gpt-4o', reasoning: '' },
      reuseResults: true,
      preferCurrentRoute: false,
      fallback: 'stop',
      targets: [],
    }
    await act(async () => {
      root.render(<Harness initialView={makeView([legacyRule])} onSave={onSave} />)
    })

    const row = container.querySelector('.rp-row') as HTMLElement | null
    expect(row?.textContent).toContain('DeepSeek · deepseek-r1 看不了图时')
    expect(row?.textContent).toContain('OpenAI · gpt-4o')

    await act(async () => {
      row!.click()
      await Promise.resolve()
    })

    const listTrigger = document.body.querySelector('button[aria-label="哪些模型用这种方式"]') as HTMLButtonElement
    const targetTrigger = document.body.querySelector('button[aria-label="用哪只模型识图"]') as HTMLButtonElement
    expect(listTrigger.textContent).toContain('DeepSeek · deepseek-r1')
    expect(targetTrigger.textContent).toContain('OpenAI · gpt-4o')

    await openCombo('哪些模型用这种方式')
    expect(getOptionLabels()).toEqual(['deepseek-r1', 'gpt-4o', 'DeepSeek · deepseek-r1'])
    await toggleCombo(listTrigger)

    await openCombo('用哪只模型识图')
    expect(getOptionLabels()).toEqual([
      '沿用工具服务的视觉模型',
      'gpt-4o',
      'claude-sonnet-4-6',
      'gemini-2.5-pro',
      'OpenAI · gpt-4o',
    ])
  })

  it('publicModels 为空数组时提示无可用模型，不回退使用旧 models 长度判断', async () => {
    await act(async () => {
      root.render(<Harness initialView={makeView([], { publicModels: [] })} onSave={vi.fn()} />)
    })
    expect(container.textContent).toContain('还没有可用的模型，请先启用模型和对应账号。')
  })
})
