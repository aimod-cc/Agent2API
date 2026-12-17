import { describe, expect, it } from 'vitest'
import { DEFAULT_FINGERPRINT_PROBE_ROUNDS, highestReasoningLevel } from './model-test-dialog'

describe('model-test-dialog defaults', () => {
  it('defaults fingerprint probe rounds to 3', () => {
    expect(DEFAULT_FINGERPRINT_PROBE_ROUNDS).toBe('3')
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
})
