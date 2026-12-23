import { describe, expect, it } from 'vitest'
import {
  DEFAULT_FINGERPRINT_PROBE_ROUNDS,
  DEFAULT_FINGERPRINT_TIMEOUT_SECS,
  DEFAULT_TIMEOUT_SECS,
  defaultTestReasoning,
  defaultTestTimeoutSecs,
  highestReasoningLevel,
  matchesFingerprintRefModel,
} from './model-test-dialog'
import type { ManageModel } from './models-custom-source'

function makeModel(patch: Partial<ManageModel> = {}): ManageModel {
  return {
    id: 'demo-model',
    name: 'Demo Model',
    provider: 'demo',
    providerLabel: 'Demo',
    source: 'remote',
    enabled: true,
    aliases: [],
    ...patch,
  }
}

describe('model-test-dialog defaults', () => {
  it('defaults fingerprint probe rounds to 3', () => {
    expect(DEFAULT_FINGERPRINT_PROBE_ROUNDS).toBe('3')
  })

  it('defaults fingerprint timeout to 360s while keeping connectivity timeout at 180s', () => {
    expect(DEFAULT_TIMEOUT_SECS).toBe(180)
    expect(DEFAULT_FINGERPRINT_TIMEOUT_SECS).toBe(360)
    expect(defaultTestTimeoutSecs('connectivity')).toBe(180)
    expect(defaultTestTimeoutSecs('fingerprint')).toBe(360)
  })

  it('picks the highest standard reasoning level regardless of ordering', () => {
    expect(highestReasoningLevel(['minimal', 'low', 'medium', 'high', 'xhigh', 'max'])).toBe('max')
    expect(highestReasoningLevel(['low', 'medium', 'high'])).toBe('high')
    expect(highestReasoningLevel(['high', 'medium', 'low'])).toBe('high')
    expect(highestReasoningLevel(['low', 'xhigh', 'high'])).toBe('xhigh')
    expect(highestReasoningLevel(['HIGH', 'low'])).toBe('HIGH')
  })

  it('falls back to the last entry for custom level names and empty string when none exist', () => {
    expect(highestReasoningLevel(['fast', 'deep'])).toBe('deep')
    expect(highestReasoningLevel([])).toBe('')
  })

  it('defaults connectivity test reasoning to highest declared level only when safe', () => {
    const declared = makeModel({ reasoningLevels: ['off', 'low', 'medium', 'high', 'xhigh'] })
    expect(defaultTestReasoning({ mode: 'connectivity', isNonChat: false, model: declared })).toBe('xhigh')

    // 指纹检测默认保持跟随映射，避免高思考档拖慢探针或造成得分漂移
    expect(defaultTestReasoning({ mode: 'fingerprint', isNonChat: false, model: declared })).toBe('')

    // 已启用且映射绑定思考等级时保持跟随映射，避免界面展示与实际覆盖冲突
    expect(defaultTestReasoning({
      mode: 'connectivity',
      isNonChat: false,
      model: declared,
      hasActiveBoundLevel: true,
    })).toBe('')

    // 未声明思考档位的普通/自定义模型不回落注入通用最高档
    const undeclared = makeModel()
    expect(defaultTestReasoning({ mode: 'connectivity', isNonChat: false, model: undeclared })).toBe('')

    // 明确声明不支持思考或禁止绑定、以及非对话模型时回落跟随映射
    const nonReasoning = makeModel({ reasoningLevels: ['off', 'none'] })
    expect(defaultTestReasoning({ mode: 'connectivity', isNonChat: false, model: nonReasoning })).toBe('')
    const bindingDisabled = makeModel({ reasoningLevels: ['low', 'high'], reasoningBindingSupported: false })
    expect(defaultTestReasoning({ mode: 'connectivity', isNonChat: false, model: bindingDisabled })).toBe('')
    expect(defaultTestReasoning({ mode: 'connectivity', isNonChat: true, model: declared })).toBe('')
  })
})

describe('matchesFingerprintRefModel fuzzy matching', () => {
  const claudeSonnet = {
    value: 'claude-sonnet-4-5-20250929',
    label: 'Claude Sonnet 4.5',
    searchText: 'claude-sonnet-4-5-20250929 Claude Sonnet 4.5 claude Claude (Anthropic)',
  }
  const gpt5Mini = {
    value: 'gpt-5-mini',
    label: 'GPT-5 Mini',
    searchText: 'gpt-5-mini GPT-5 Mini openai OpenAI',
  }

  it('matches empty query, direct substring, and case-insensitive text', () => {
    expect(matchesFingerprintRefModel(claudeSonnet, '')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, '   ')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, 'sonnet')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, 'ANTHROPIC')).toBe(true)
  })

  it('matches across punctuation/separator differences', () => {
    expect(matchesFingerprintRefModel(gpt5Mini, 'gpt5')).toBe(true)
    expect(matchesFingerprintRefModel(gpt5Mini, 'gpt5mini')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, 'sonnet45')).toBe(true)
  })

  it('matches multiple space-separated tokens in any order', () => {
    expect(matchesFingerprintRefModel(claudeSonnet, 'claude 4.5')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, '4.5 anthropic')).toBe(true)
    expect(matchesFingerprintRefModel(claudeSonnet, 'claude 45')).toBe(true)
    expect(matchesFingerprintRefModel(gpt5Mini, 'openai mini')).toBe(true)
  })

  it('rejects non-matching queries', () => {
    expect(matchesFingerprintRefModel(claudeSonnet, 'opus')).toBe(false)
    expect(matchesFingerprintRefModel(claudeSonnet, 'claude 3.5')).toBe(false)
    expect(matchesFingerprintRefModel(gpt5Mini, 'gpt-4')).toBe(false)
  })
})
