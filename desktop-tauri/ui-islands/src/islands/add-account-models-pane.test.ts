import { describe, expect, it } from 'vitest'
import {
  effectiveBuiltinEnabled,
  mergeUniqueModelIds,
  normalizeModelKey,
} from './add-account-models-pane'
import {
  consumeProviderModelsConfigured,
  markProviderModelsConfigured,
} from './add-account-bridge'

describe('add-account-models-pane helpers', () => {
  it('normalizes model keys by trimming and lowercasing', () => {
    expect(normalizeModelKey('  GPT-4o  ')).toBe('gpt-4o')
    expect(normalizeModelKey('Claude-3.7-Sonnet')).toBe('claude-3.7-sonnet')
    expect(normalizeModelKey('   ')).toBe('')
  })

  it('merges unique model ids preserving first casing and order', () => {
    const merged = mergeUniqueModelIds(
      ['gpt-4o', 'Claude-3.7-Sonnet'],
      [' GPT-4O ', 'deepseek-r1', '', '  ', 'claude-3.7-sonnet', 'gemini-2.5-pro'],
    )
    expect(merged).toEqual([
      'gpt-4o',
      'Claude-3.7-Sonnet',
      'deepseek-r1',
      'gemini-2.5-pro',
    ])
  })

  it('computes effective builtin enabled state with staged overrides', () => {
    const enabledModel = { id: 'gpt-4o', enabled: true }
    const disabledModel = { id: 'o3-mini', enabled: false }

    expect(effectiveBuiltinEnabled(enabledModel, {})).toBe(true)
    expect(effectiveBuiltinEnabled(disabledModel, {})).toBe(false)
    expect(effectiveBuiltinEnabled(enabledModel, { 'gpt-4o': false })).toBe(false)
    expect(effectiveBuiltinEnabled(disabledModel, { 'o3-mini': true })).toBe(true)
  })

  it('marks and consumes provider model configuration flag once', () => {
    expect(consumeProviderModelsConfigured('qwen')).toBe(false)
    markProviderModelsConfigured('qwen')
    expect(consumeProviderModelsConfigured('qwen')).toBe(true)
    expect(consumeProviderModelsConfigured('qwen')).toBe(false)
  })
})
