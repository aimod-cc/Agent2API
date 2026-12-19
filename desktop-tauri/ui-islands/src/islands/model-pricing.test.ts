import { describe, expect, it } from 'vitest'
import {
  costModeOf,
  creditSourceLabel,
  effectiveCreditRateOf,
  formatCreditMultiplier,
  parseUpstreamCreditRate,
  validateCreditRateInput,
} from './model-pricing'

describe('model-pricing credit rate and cost mode helpers', () => {
  it('defaults costModeOf to auto and preserves price/credit', () => {
    expect(costModeOf(null)).toBe('auto')
    expect(costModeOf(undefined)).toBe('auto')
    expect(costModeOf({ priced: false, source: null })).toBe('auto')
    expect(costModeOf({ priced: false, source: null, costMode: 'price' })).toBe('price')
    expect(costModeOf({ priced: false, source: null, costMode: 'credit' })).toBe('credit')
  })

  it('parses upstream credits strings and formats multipliers', () => {
    expect(parseUpstreamCreditRate('x1.5')).toBe(1.5)
    expect(parseUpstreamCreditRate('X 0')).toBe(0)
    expect(parseUpstreamCreditRate('—')).toBeNull()
    expect(formatCreditMultiplier(0)).toBe('限免')
    expect(formatCreditMultiplier(1.5)).toBe('1.5×')
    expect(formatCreditMultiplier(0.25)).toBe('0.25×')
  })

  it('prefers custom creditRate over upstream credits and handles 0 (free)', () => {
    const customFree = effectiveCreditRateOf(
      { priced: false, source: null, creditRate: 0, creditSource: 'custom' },
      'x2',
    )
    expect(customFree).toEqual({
      rate: 0,
      text: '限免',
      isFree: true,
      isCustom: true,
      source: 'custom',
    })

    const upstreamOnly = effectiveCreditRateOf({ priced: false, source: null }, 'x1.5')
    expect(upstreamOnly).toEqual({
      rate: 1.5,
      text: '1.5×',
      isFree: false,
      isCustom: false,
      source: 'upstream',
    })

    const empty = effectiveCreditRateOf({ priced: false, source: null }, '')
    expect(empty).toEqual({
      rate: null,
      text: null,
      isFree: false,
      isCustom: false,
      source: null,
    })
  })

  it('validates credit rate input bounds and precision', () => {
    expect(validateCreditRateInput('')).toEqual({ ok: true, value: null })
    expect(validateCreditRateInput('0')).toEqual({ ok: true, value: 0 })
    expect(validateCreditRateInput('1.255')).toEqual({ ok: true, value: 1.255 })
    expect(validateCreditRateInput('-0.5').ok).toBe(false)
    expect(validateCreditRateInput('1000.1').ok).toBe(false)
    expect(validateCreditRateInput('1.2345').ok).toBe(false)
    expect(validateCreditRateInput('abc').ok).toBe(false)
  })

  it('returns readable labels for credit sources', () => {
    expect(creditSourceLabel('custom')).toBe('自定义积分')
    expect(creditSourceLabel('provider_wildcard')).toBe('提供商默认积分')
    expect(creditSourceLabel('model_wildcard')).toBe('全局积分覆盖')
    expect(creditSourceLabel('upstream')).toBe('上游积分')
    expect(creditSourceLabel(null)).toBe('未设积分')
  })
})
