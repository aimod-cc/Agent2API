import { expect, it } from 'vitest'
import { creditSamples, remainingTokens } from './credit-estimate'

const row = { provider: 'p', accountId: 'a', accountName: 'same', upstreamModel: 'm', status: 200, credit: 1, totalTokens: 100000 }

it('weights by total tokens, not the average of per-request rates', () => {
  const [sample] = creditSamples([row, row, { ...row, totalTokens: 800000, credit: 2, cacheReadTokens: 700000 }])
  expect(sample.rate).toBe(4)
  expect(sample.unstable).toBe(true)
  expect(remainingTokens(sample, '2.5')).toBeNull()
})

it('distinguishes a zero balance from a missing or invalid balance', () => {
  const [sample] = creditSamples([row, row, row])
  expect(remainingTokens(sample, '2.5')).toBe(250000)
  expect(remainingTokens(sample, '0')).toBe(0)
  for (const value of ['', ' ', '-1', 'Infinity', 'NaN', '1e308']) expect(remainingTokens(sample, value)).toBeNull()
})

it('does not infer the upstream model from an alias or mix providers and same-name accounts', () => {
  const samples = creditSamples([row, { ...row, provider: 'intl' }, { ...row, accountId: 'b' },
    { ...row, upstreamModel: 'other' }, { ...row, upstreamModel: '', model: 'alias' }])
  expect(samples).toHaveLength(4)
  expect(samples.every(sample => remainingTokens(sample, '1') === null)).toBe(true)
})

it('drops incomplete, free, failed, test and retried requests from both sums', () => {
  const invalid = [{ credit: null }, { credit: 0 }, { credit: -1 }, { credit: Infinity }, { credit: NaN },
    { totalTokens: 0 }, { totalTokens: 0.5 }, { status: 500 }, { status: 0 }, { error: 'stream failed' },
    { attempts: 2 }, { internalRetries: 1 }, { attemptDetails: [{}, {}] }, { isTest: true }, { accountId: '' }]
  expect(creditSamples(invalid.map(change => ({ ...row, ...change })))).toEqual([])
})

it('deduplicates a repeated row and suppresses a two-sample forecast', () => {
  const [sample] = creditSamples([1, 2, 1].map(rowId => ({ ...row, rowId })))
  expect(sample.count).toBe(2)
  expect(remainingTokens(sample, '100')).toBeNull()
})

it('counts missing readings, not zero charges or failures, against the 80% boundary', () => {
  const [sample] = creditSamples([row, row, row, row, { ...row, credit: null }, { ...row, credit: 0 },
    { ...row, status: 500, credit: null }, { ...row, accountId: 'b', credit: null }])
  expect(sample).toMatchObject({ count: 4, missing: 1, zero: 1, coverage: 0.8, tokenCoverage: 0.8 })
  expect(remainingTokens(sample, '1')).toBe(100000)
})

it('blocks extrapolation when the longest request has no charge reading', () => {
  const [sample] = creditSamples([...Array(9).fill(row), { ...row, totalTokens: 1100000, credit: null }])
  expect(sample).toMatchObject({ coverage: 0.9, tokenCoverage: 0.45, rate: 10 })
  expect(remainingTokens(sample, '1')).toBeNull()
})

it('counts absent token totals once and ignores duplicate records', () => {
  const missing = { ...row, totalTokens: undefined, rowId: 1 }
  const [sample] = creditSamples([row, row, row, missing, missing])
  expect(sample).toMatchObject({ coverage: 0.75, tokenCoverage: 1, missing: 1 })
  expect(remainingTokens(sample, '1')).toBeNull()
})

it('rejects tiny samples even with many requests', () => {
  const [sample] = creditSamples(Array(20).fill({ ...row, totalTokens: 100 }))
  expect(remainingTokens(sample, '10')).toBeNull()
})

it('omits the breakdown if even one input count is inconsistent', () => {
  const valid = { ...row, promptTokens: 90000, completionTokens: 10000, cacheReadTokens: 80000 }
  const [sample] = creditSamples([valid, valid, valid])
  expect(sample.complete).toBe(true)
  expect(sample.cached).toBe(240000)
  expect(sample.output).toBe(30000)
  expect(creditSamples([valid, { ...valid, cacheReadTokens: 90001 }])[0].complete).toBe(false)
})
