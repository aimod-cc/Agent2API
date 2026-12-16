import type { RequestEntry } from './request-cells'

type Sample = {
  key: string
  provider: string
  model: string
  account: string
  missing: number
  missingTokens: number
  zero: number
  count: number
  credits: number
  tokens: number
  charges: { credit: number; tokens: number }[]
  prompt: number
  cached: number
  output: number
  complete: boolean
}

// 只使用同一条请求上的实扣和总量。快照差额可能包含过期、充值或其他客户端的消费。
export function creditSamples(entries: RequestEntry[]) {
  const groups = new Map<string, Sample>()
  const seen = new Set<string>()
  for (const row of entries) {
    const provider = row.provider?.trim()
    const account = row.accountId?.trim()
    const model = row.upstreamModel?.trim()
    const { status, credit, totalTokens } = row
    if (!provider || !account || !model || row.isTest || row.error != null ||
        !(status != null && status >= 200 && status < 300) || (row.attempts ?? 1) > 1 ||
        (row.internalRetries ?? 0) > 0 || (row.attemptDetails?.length ?? 0) > 1) continue
    const key = JSON.stringify([provider, account, model])
    const id = row.rowId || row.id
    if (id) {
      const identity = JSON.stringify([key, id])
      if (seen.has(identity)) continue
      seen.add(identity)
    }
    const sample: Sample = groups.get(key) ?? {
      key, provider, model, account: row.accountName?.trim() ? `${row.accountName.trim()} · …${account.slice(-6)}` : account,
      missing: 0, missingTokens: 0, zero: 0, count: 0, credits: 0, tokens: 0, charges: [],
      prompt: 0, cached: 0, output: 0, complete: true,
    }
    groups.set(key, sample)
    // 明确零扣费不属于付费样本；缺读数的请求则必须保留在覆盖率分母内。
    if (credit === 0) {
      sample.zero++
      continue
    }
    if (totalTokens == null || !Number.isSafeInteger(totalTokens) || totalTokens <= 0) {
      sample.missing++
      continue
    }
    if (credit == null || !Number.isFinite(credit) || credit < 0) {
      sample.missing++
      sample.missingTokens += totalTokens
      continue
    }
    const { promptTokens: prompt, completionTokens: output, cacheReadTokens: cached } = row
    if (prompt == null || output == null || cached == null || ![prompt, output, cached].every(Number.isSafeInteger) ||
        prompt < 0 || output < 0 || cached < 0 || cached > prompt || prompt + output !== totalTokens) {
      sample.complete = false
    } else {
      sample.prompt += prompt
      sample.cached += cached
      sample.output += output
    }
    sample.charges.push({ credit, tokens: totalTokens })
    sample.count++
    sample.credits += credit
    sample.tokens += totalTokens
  }
  return Array.from(groups.values()).flatMap(sample => {
    const rate = sample.credits / sample.tokens * 1e6
    if (!Number.isSafeInteger(sample.tokens) || !Number.isFinite(rate) || rate <= 0) return []
    const sparse = sample.count < 3 || sample.tokens < 10000
    // 去掉任一笔后单价变化超过一半，说明结果过于依赖单笔，不外推。
    const unstable = !sparse && sample.charges.some(({ credit, tokens }) => {
      const rest = (sample.credits - credit) / (sample.tokens - tokens) * 1e6
      return Math.abs(rest - rate) > rate / 2
    })
    // 少数长请求也可能占用量的大头。请求数和已知 Token 量都要覆盖至少 80%。
    const coverage = sample.count / (sample.count + sample.missing)
    const tokenCoverage = sample.tokens / (sample.tokens + sample.missingTokens)
    const lowCoverage = Math.min(coverage, tokenCoverage) < 0.8
    return [{ ...sample, rate, sparse, unstable, coverage, tokenCoverage, lowCoverage }]
  })
}

export function remainingTokens(sample: ReturnType<typeof creditSamples>[number], input: string): number | null {
  if (sample.lowCoverage || sample.sparse || sample.unstable || !input.trim()) return null
  const balance = Number(input)
  const tokens = Math.floor(balance / sample.credits * sample.tokens)
  return balance >= 0 && Number.isSafeInteger(tokens) ? tokens : null
}
