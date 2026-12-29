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
import { providerAccountOrder } from './model-test-shared'
import type { AccountRecord, AccountSorting } from './accounts-shared'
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

  it('defaults both connectivity and fingerprint timeout to 360s', () => {
    expect(DEFAULT_TIMEOUT_SECS).toBe(360)
    expect(DEFAULT_FINGERPRINT_TIMEOUT_SECS).toBe(360)
    expect(defaultTestTimeoutSecs('connectivity')).toBe(360)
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

describe('providerAccountOrder 组内实际序号口径', () => {
  const mkAccount = (id: string, provider: string, priority: number, enabled = true, extra: Partial<AccountRecord> = {}): AccountRecord => ({
    id,
    provider,
    priority,
    enabled,
    available: enabled,
    name: id,
    ...extra,
  })

  it('多提供商场景下目标提供商从 #1 起算，而不是跨组全局累加序号', () => {
    const accounts: AccountRecord[] = [
      ...Array.from({ length: 10 }, (_, idx) => mkAccount(`other-${idx + 1}`, 'workbuddy', idx + 1)),
      mkAccount('rac-1', 'raccoon', 11),
      mkAccount('rac-2', 'raccoon', 12),
      mkAccount('rac-3', 'raccoon', 13),
    ]
    const order = providerAccountOrder(accounts, 'raccoon')
    expect(order.members.map(item => item.id)).toEqual(['rac-1', 'rac-2', 'rac-3'])
    expect(order.ranks.get('rac-1')).toBe(1)
    expect(order.ranks.get('rac-2')).toBe(2)
    expect(order.ranks.get('rac-3')).toBe(3)
  })

  it('遵循服务端 sorting.accountOrder，并在含禁用账号时保留真实占位序号', () => {
    const accounts: AccountRecord[] = [
      mkAccount('other-1', 'workbuddy', 1),
      mkAccount('rac-a', 'raccoon', 2, true),
      mkAccount('rac-b', 'raccoon', 3, false),
      mkAccount('rac-c', 'raccoon', 4, true),
    ]
    const sorting: AccountSorting = {
      updatedAt: 0,
      providerOrder: ['workbuddy', 'raccoon'],
      accountOrder: {
        workbuddy: ['other-1'],
        raccoon: ['rac-c', 'rac-b', 'rac-a'],
      },
      rules: {},
      configured: {},
      creditExpiresAt: {},
    }
    const order = providerAccountOrder(accounts, 'raccoon', sorting)
    expect(order.members.map(item => item.id)).toEqual(['rac-c', 'rac-b', 'rac-a'])
    expect(order.ranks.get('rac-c')).toBe(1)
    expect(order.ranks.get('rac-b')).toBe(2)
    expect(order.ranks.get('rac-a')).toBe(3)

    const usable = order.members.filter(item => item.available !== false && item.enabled !== false)
    expect(usable.map(item => [item.id, order.ranks.get(item.id)])).toEqual([
      ['rac-c', 1],
      ['rac-a', 3],
    ])
  })

  it('无 sorting 时回落到分组排序规则与手动顺位', () => {
    const accounts: AccountRecord[] = [
      mkAccount('rac-old', 'raccoon', 1, true, { addedAt: 100 }),
      mkAccount('rac-new', 'raccoon', 2, true, { addedAt: 200 }),
    ]
    const byAddedDesc = providerAccountOrder(
      accounts,
      'raccoon',
      null,
      () => [{ key: 'added', on: true, dir: 'new' }],
    )
    expect(byAddedDesc.members.map(item => item.id)).toEqual(['rac-new', 'rac-old'])
    expect(byAddedDesc.ranks.get('rac-new')).toBe(1)
    expect(byAddedDesc.ranks.get('rac-old')).toBe(2)

    const byManual = providerAccountOrder(accounts, 'raccoon', null, () => [])
    expect(byManual.members.map(item => item.id)).toEqual(['rac-old', 'rac-new'])
    expect(byManual.ranks.get('rac-old')).toBe(1)
    expect(byManual.ranks.get('rac-new')).toBe(2)
  })
})
