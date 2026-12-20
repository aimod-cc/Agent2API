import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import {
  MAX_EXTEND_DAYS,
  MAX_EXTEND_HOURS,
  buildBatchExecutionPlan,
  computeExpiryUpdateForKey,
  computeScopeUpdateForKey,
  parseExtendDurationMs,
  previewExpiry,
  previewScopeDimension,
  type BatchDraft,
} from './keys-batch-logic'
import type { KeyEntry } from './keys-types'

function installI18nStub() {
  window.wbI18n = {
    t(key: string, params?: Record<string, string | number>) {
      if (!params) return key
      return key.replace(/\{(\w+)\}/g, (_, k: string) =>
        Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
      )
    },
    locale: () => 'zh-CN',
    rawLocale: () => 'zh-CN',
    setLocale: () => {},
    sweep: () => {},
    LOCALES: [],
  }
}

function emptyDraft(): BatchDraft {
  return {
    expiry: { op: 'keep', overwriteInput: '', extendAmount: '7', extendUnit: 'days' },
    scopes: {
      providers: { op: 'keep', listMode: 'allow', values: [] },
      accounts: { op: 'keep', listMode: 'allow', values: [] },
      routingGroups: { op: 'keep', listMode: 'allow', values: [] },
      models: { op: 'keep', listMode: 'allow', values: [] },
    },
    maxConcurrent: { dirty: false, input: '' },
    usageLimit: {
      mode: 'keep',
      fields: {
        daily: { amount: '', unit: 'wan' },
        weekly: { amount: '', unit: 'wan' },
        monthly: { amount: '', unit: 'wan' },
        total: { amount: '', unit: 'wan' },
      },
    },
  }
}

describe('网关 Key 批量编辑增量模式与安全防护逻辑', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    delete window.wbI18n
  })

  it('parseExtendDurationMs 校验正整数与天/小时上限', () => {
    expect(parseExtendDurationMs('7', 'days')).toEqual({
      ok: true,
      ms: 7 * 24 * 60 * 60 * 1000,
      amount: 7,
      unit: 'days',
    })
    expect(parseExtendDurationMs('12', 'hours')).toEqual({
      ok: true,
      ms: 12 * 60 * 60 * 1000,
      amount: 12,
      unit: 'hours',
    })
    expect(parseExtendDurationMs('', 'days').ok).toBe(false)
    expect(parseExtendDurationMs('0', 'days').ok).toBe(false)
    expect(parseExtendDurationMs('-3', 'days').ok).toBe(false)
    expect(parseExtendDurationMs('1.5', 'days').ok).toBe(false)
    expect(parseExtendDurationMs(String(MAX_EXTEND_DAYS + 1), 'days').ok).toBe(false)
    expect(parseExtendDurationMs(String(MAX_EXTEND_HOURS + 1), 'hours').ok).toBe(false)
  })

  it('访问范围「追加」仅对白名单 Key 生效并去重，跳过不限/黑名单/已包含', () => {
    const kAllow: KeyEntry = { id: 'k1', allowedModels: ['gpt-5'], modelListMode: 'allow' }
    const kDup: KeyEntry = { id: 'k2', allowedModels: ['gpt-5', 'claude-4'], modelListMode: 'allow' }
    const kUnlimited: KeyEntry = { id: 'k3', allowedModels: [] }
    const kDeny: KeyEntry = { id: 'k4', allowedModels: ['o1'], modelListMode: 'deny' }

    const draft = { op: 'add' as const, listMode: 'allow' as const, values: ['claude-4', 'gpt-5'] }
    expect(computeScopeUpdateForKey(kAllow, 'models', draft)).toEqual({
      kind: 'apply',
      list: ['gpt-5', 'claude-4'],
      listMode: 'allow',
    })
    expect(computeScopeUpdateForKey(kDup, 'models', draft)).toEqual({
      kind: 'skip',
      reason: 'no_change',
    })
    expect(computeScopeUpdateForKey(kUnlimited, 'models', draft)).toEqual({
      kind: 'skip',
      reason: 'unlimited',
    })
    expect(computeScopeUpdateForKey(kDeny, 'models', draft)).toEqual({
      kind: 'skip',
      reason: 'deny',
    })

    expect(previewScopeDimension([kAllow, kDup, kUnlimited, kDeny], 'models', draft)).toEqual({
      applicable: 1,
      skippedUnlimited: 1,
      skippedDeny: 1,
      skippedWouldEmpty: 0,
      skippedNoChange: 1,
    })
  })

  it('访问范围「移除」在会清空最后一个白名单项时跳过以防误变不限', () => {
    const kTwo: KeyEntry = { id: 'k1', allowedProviders: ['openai', 'anthropic'], providerListMode: 'allow' }
    const kOne: KeyEntry = { id: 'k2', allowedProviders: ['openai'], providerListMode: 'allow' }
    const kMiss: KeyEntry = { id: 'k3', allowedProviders: ['gemini'], providerListMode: 'allow' }
    const kUnlimited: KeyEntry = { id: 'k4' }
    const kDeny: KeyEntry = { id: 'k5', allowedProviders: ['openai'], providerListMode: 'deny' }

    const draft = { op: 'remove' as const, listMode: 'allow' as const, values: ['openai'] }
    expect(computeScopeUpdateForKey(kTwo, 'providers', draft)).toEqual({
      kind: 'apply',
      list: ['anthropic'],
      listMode: 'allow',
    })
    expect(computeScopeUpdateForKey(kOne, 'providers', draft)).toEqual({
      kind: 'skip',
      reason: 'would_empty',
    })
    expect(computeScopeUpdateForKey(kMiss, 'providers', draft)).toEqual({
      kind: 'skip',
      reason: 'no_change',
    })
    expect(computeScopeUpdateForKey(kUnlimited, 'providers', draft)).toEqual({
      kind: 'skip',
      reason: 'unlimited',
    })
    expect(computeScopeUpdateForKey(kDeny, 'providers', draft)).toEqual({
      kind: 'skip',
      reason: 'deny',
    })

    expect(previewScopeDimension([kTwo, kOne, kMiss, kUnlimited, kDeny], 'providers', draft)).toEqual({
      applicable: 1,
      skippedUnlimited: 1,
      skippedDeny: 1,
      skippedWouldEmpty: 1,
      skippedNoChange: 1,
    })
  })

  it('有效期「顺延」保留永久 Key 不变、未过期按原到期日顺延、已过期从当前时间起算', () => {
    const now = 1_700_000_000_000
    const day = 24 * 60 * 60 * 1000
    const kPerm: KeyEntry = { id: 'k-perm', expiresAt: null }
    const kFuture: KeyEntry = { id: 'k-future', expiresAt: now + 3 * day }
    const kExpired: KeyEntry = { id: 'k-expired', expiresAt: now - 2 * day }

    const draft = { op: 'extend' as const, overwriteInput: '', extendAmount: '7', extendUnit: 'days' as const }

    expect(computeExpiryUpdateForKey(kPerm, draft, now)).toEqual({
      kind: 'skip',
      reason: 'permanent',
    })
    expect(computeExpiryUpdateForKey(kFuture, draft, now)).toEqual({
      kind: 'apply',
      expiresAt: now + 10 * day,
      extendedFromNow: false,
    })
    expect(computeExpiryUpdateForKey(kExpired, draft, now)).toEqual({
      kind: 'apply',
      expiresAt: now + 7 * day,
      extendedFromNow: true,
    })

    expect(previewExpiry([kPerm, kFuture, kExpired], draft, now)).toEqual({
      applicable: 2,
      skippedPermanent: 1,
      expiredFromNow: 1,
    })
  })

  it('buildBatchExecutionPlan 按 Key 独立拼装补丁并跳过完全无变更的 Key', () => {
    const now = 1_700_000_000_000
    const day = 24 * 60 * 60 * 1000
    const k1: KeyEntry = {
      id: 'k1',
      expiresAt: now + 2 * day,
      allowedModels: ['gpt-5'],
      modelListMode: 'allow',
    }
    const k2: KeyEntry = {
      id: 'k2',
      expiresAt: null,
      allowedModels: [],
    }
    const k3: KeyEntry = {
      id: 'k3',
      expiresAt: null,
      allowedModels: ['gpt-5'],
      modelListMode: 'allow',
    }

    const draft = emptyDraft()
    draft.expiry = { op: 'extend', overwriteInput: '', extendAmount: '5', extendUnit: 'days' }
    draft.scopes.models = { op: 'add', listMode: 'allow', values: ['claude-4'] }

    const plan = buildBatchExecutionPlan([k1, k2, k3], draft, now)
    expect(plan.ok).toBe(true)
    if (!plan.ok) return

    expect(plan.activeFields).toEqual(['expiry', 'models'])
    expect(plan.skippedKeysCount).toBe(1) // k2 被跳过（永久且不限）
    expect(plan.operations).toHaveLength(2)

    expect(plan.operations[0]).toEqual({
      entry: k1,
      patch: {
        expiresAt: now + 7 * day,
        allowedModels: ['gpt-5', 'claude-4'],
        modelListMode: 'allow',
      },
    })
    // k3 永久 Key 跳过 expiry，但仍应用 models 追加
    expect(plan.operations[1]).toEqual({
      entry: k3,
      patch: {
        allowedModels: ['gpt-5', 'claude-4'],
        modelListMode: 'allow',
      },
    })
  })

  it('增量模式未选择任何项时校验失败并返回明确提示', () => {
    const draft = emptyDraft()
    draft.scopes.accounts = { op: 'add', listMode: 'allow', values: [] }
    const plan = buildBatchExecutionPlan([{ id: 'k1' }], draft)
    expect(plan.ok).toBe(false)
    if (!plan.ok) expect(plan.error).toContain('追加')

    draft.scopes.accounts = { op: 'remove', listMode: 'allow', values: [] }
    const plan2 = buildBatchExecutionPlan([{ id: 'k1' }], draft)
    expect(plan2.ok).toBe(false)
    if (!plan2.ok) expect(plan2.error).toContain('移除')
  })
})
