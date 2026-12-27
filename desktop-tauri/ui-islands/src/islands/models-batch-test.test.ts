import { modelApiKeyAllows, modelApiKeyAllowsTest, parseModelApiKeys } from '../../../ui-shared/model-api-key'
import { afterEach, describe, expect, it } from 'vitest'
import type { ManageModel } from './models-custom-source'
import { rowKeyOf } from './models-panel-state'
import {
  beginConnectivityTest,
  cancelConnectivityRun,
  clearConnectivityTests,
  finishConnectivityTest,
  getLastConnectivityTest,
  setLastConnectivityTest,
  updateConnectivityRunning,
} from './model-test-store'
import {
  batchConnectivityBlockReason,
  batchTestReasoningFor,
  computeConnStats,
  computeFpStats,
  failedDisableTargets,
  isNonChatModel,
  resetAbortedConnMap,
  resetAbortedFpMap,
  resolvedModelProtocol,
} from './models/models-batch-test-helpers'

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

describe('model-test-store lifecycle & cancellation', () => {
  afterEach(() => {
    clearConnectivityTests()
    delete (window as unknown as { wbApp?: unknown }).wbApp
    delete (window as unknown as { wbProviders?: unknown }).wbProviders
  })

  it('clears running status on cancel when no prior result existed', () => {
    beginConnectivityTest('demo', 'm1', 'run-1', '测试中…')
    expect(getLastConnectivityTest('demo', 'm1')?.status).toBe('running')

    cancelConnectivityRun('run-1')
    expect(getLastConnectivityTest('demo', 'm1')).toBeUndefined()

    // 已中止的旧批次晚到回写必须被丢弃
    finishConnectivityTest('demo', 'm1', 'run-1', {
      status: 'ok',
      summary: 'HTTP 200',
    })
    expect(getLastConnectivityTest('demo', 'm1')).toBeUndefined()
  })

  it('restores prior completed badge when an in-flight test is aborted', () => {
    setLastConnectivityTest('demo', 'm1', { status: 'ok', summary: '连通正常（HTTP 200）', httpStatus: 200 })
    beginConnectivityTest('demo', 'm1', 'run-2', '测试中…')
    updateConnectivityRunning('demo', 'm1', 'run-2', '测试中（1/2）…')
    expect(getLastConnectivityTest('demo', 'm1')?.status).toBe('running')

    cancelConnectivityRun('run-2')
    expect(getLastConnectivityTest('demo', 'm1')?.status).toBe('ok')
    expect(getLastConnectivityTest('demo', 'm1')?.summary).toBe('连通正常（HTTP 200）')
  })
})

describe('models-batch-test helpers', () => {
  afterEach(() => {
    delete (window as unknown as { wbApp?: unknown }).wbApp
    delete (window as unknown as { wbProviders?: unknown }).wbProviders
  })

  it('resolves custom provider per-model protocols instead of forcing chat_completions', () => {
    ;(window as unknown as { wbProviders?: unknown }).wbProviders = {
      customList: () => [
        {
          id: 'custom-mix',
          name: 'Mix',
          protocol: 'chat_completions',
          models: [
            { id: 'claude-sonnet', protocol: 'anthropic', enabled: true },
            { id: 'text-embed-3', protocol: 'embeddings', enabled: true },
            { id: 'whisper-1', protocol: 'transcription', enabled: true },
            { id: 'tts-1', protocol: 'tts', enabled: true },
          ],
        },
      ],
    }
    const anthropicModel = makeModel({ provider: 'custom-mix', id: 'claude-sonnet', protocol: 'anthropic', effectiveProtocol: 'anthropic' })
    const embedModel = makeModel({ provider: 'custom-mix', id: 'text-embed-3', protocol: 'embeddings', effectiveProtocol: 'embeddings' })
    const asrModel = makeModel({ provider: 'custom-mix', id: 'whisper-1', kind: 'transcription', protocol: 'transcription', effectiveProtocol: 'transcription' })
    const ttsModel = makeModel({ provider: 'custom-mix', id: 'tts-1', kind: 'speech', protocol: 'tts', effectiveProtocol: 'tts' })
    expect(resolvedModelProtocol(anthropicModel)).toBe('anthropic')
    expect(isNonChatModel(anthropicModel)).toBe(false)
    expect(resolvedModelProtocol(embedModel)).toBe('embeddings')
    expect(isNonChatModel(embedModel)).toBe(true)
    expect(resolvedModelProtocol(asrModel)).toBe('transcription')
    expect(isNonChatModel(asrModel)).toBe(true)
    expect(resolvedModelProtocol(ttsModel)).toBe('tts')
    expect(isNonChatModel(ttsModel)).toBe(true)
  })

  it('blocks image-edit-only and accountless models before sending connectivity requests', () => {
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      getState: () => ({
        accounts: {
          accounts: [{ id: 'acc-1', provider: 'demo', enabled: true, available: true }],
        },
      }),
    }
    const editOnly = makeModel({
      provider: 'demo',
      kind: 'image',
      supports_image_generation: false,
      supports_image_editing: true,
    })
    expect(batchConnectivityBlockReason(editOnly)).toContain('图片编辑')

    const noAccount = makeModel({ provider: 'empty-provider', id: 'gpt-5' })
    expect(batchConnectivityBlockReason(noAccount)).toContain('没有可用账号')

    const ready = makeModel({ provider: 'demo', id: 'gpt-5' })
    expect(batchConnectivityBlockReason(ready)).toBe('')
  })

  it('aligns connectivity batch reasoning with PR #972 rules', () => {
    const declared = makeModel({ reasoningLevels: ['off', 'low', 'high', 'xhigh'] })
    expect(batchTestReasoningFor(declared)).toBe('xhigh')

    const undeclared = makeModel({ id: 'plain-model' })
    expect(batchTestReasoningFor(undeclared)).toBe('')
  })

  it('counts blind, not_model, unscorable, skipped, and fail in fpStats to 100%', () => {
    const models = [
      makeModel({ id: 'm1' }),
      makeModel({ id: 'm2' }),
      makeModel({ id: 'm3' }),
      makeModel({ id: 'm4' }),
      makeModel({ id: 'm5' }),
    ]
    const stats = computeFpStats(models, {
      [rowKeyOf(models[0])]: { status: 'done', verdict: 'blind', topModel: 'gpt-5' },
      [rowKeyOf(models[1])]: { status: 'done', verdict: 'not_model' },
      [rowKeyOf(models[2])]: { status: 'done', verdict: 'unscorable' },
      [rowKeyOf(models[3])]: { status: 'skipped' },
      [rowKeyOf(models[4])]: { status: 'fail', verdict: 'error' },
    })
    expect(stats.blind).toBe(1)
    expect(stats.notModel).toBe(1)
    expect(stats.unscorable).toBe(1)
    expect(stats.skipped).toBe(1)
    expect(stats.fail).toBe(1)
    expect(stats.finished).toBe(5)
    expect(stats.pct).toBe(100)
  })

  it('resets queued and running items on abort without losing completed items', () => {
    const conn = resetAbortedConnMap({
      a: { status: 'ok', detail: 'HTTP 200' },
      b: { status: 'running' },
      c: { status: 'queued' },
    })
    expect(conn).toEqual({
      a: { status: 'ok', detail: 'HTTP 200' },
      b: { status: 'idle' },
      c: { status: 'idle' },
    })
    const fp = resetAbortedFpMap({
      a: { status: 'done', verdict: 'blind' },
      b: { status: 'running', round: 2, totalRounds: 3 },
      c: { status: 'queued', round: 0, totalRounds: 3 },
    })
    expect(fp).toEqual({
      a: { status: 'done', verdict: 'blind' },
      b: { status: 'idle' },
      c: { status: 'idle' },
    })
    const modelA = makeModel({ id: 'a' })
    expect(computeConnStats([modelA], { [rowKeyOf(modelA)]: { status: 'skipped' } }).pct).toBe(100)
  })

  it('selects only currently enabled failed models for batch disable', () => {
    const mOk = makeModel({ id: 'm-ok', enabled: true })
    const mFailEnabled = makeModel({ id: 'm-fail-on', enabled: true })
    const mFailDisabled = makeModel({ id: 'm-fail-off', enabled: false })
    const mSkipped = makeModel({ id: 'm-skip', enabled: true })
    const models = [mOk, mFailEnabled, mFailDisabled, mSkipped]

    const connTargets = failedDisableTargets(
      models,
      'connectivity',
      {
        [rowKeyOf(mOk)]: { status: 'ok' },
        [rowKeyOf(mFailEnabled)]: { status: 'fail', detail: 'HTTP 502' },
        [rowKeyOf(mFailDisabled)]: { status: 'fail', detail: 'HTTP 404' },
        [rowKeyOf(mSkipped)]: { status: 'skipped' },
      },
      {},
    )
    expect(connTargets.map(m => m.id)).toEqual(['m-fail-on'])

    const fpTargets = failedDisableTargets(
      models,
      'fingerprint',
      {},
      {
        [rowKeyOf(mOk)]: { status: 'done', verdict: 'mismatch' },
        [rowKeyOf(mFailEnabled)]: { status: 'fail', verdict: 'error' },
        [rowKeyOf(mFailDisabled)]: { status: 'fail', verdict: 'error' },
      },
    )
    expect(fpTargets.map(m => m.id)).toEqual(['m-fail-on'])
  })
})

describe('routing group key scope for model test', () => {
  const parsed = parseModelApiKeys({
    keys: [
      {
        id: 'k-rg',
        name: 'ds4.1-flash',
        key: 'sk-rg',
        masked: 'sk-rg***',
        enabled: true,
        allowedProviders: [],
        allowedRoutingGroups: ['deepseek-v4.1-flash'],
        allowedModels: [],
        providerListMode: 'allow',
        routingGroupListMode: 'allow',
        modelListMode: 'allow',
      },
      {
        id: 'k-deny',
        name: 'deny-member',
        key: 'sk-deny',
        masked: 'sk-deny***',
        enabled: true,
        allowedProviders: [],
        allowedRoutingGroups: [],
        allowedModels: ['sn-deepseek-v4-1-flash-1214'],
        providerListMode: 'allow',
        routingGroupListMode: 'allow',
        modelListMode: 'deny',
      },
    ],
    routingGroups: [
      {
        id: 'deepseek-v4.1-flash',
        model: 'ds-v4.1-flash',
        members: [
          { provider: 'raccoon', model: 'sn-deepseek-v4-1-flash-1214' },
          { provider: 'marvis', model: 'deepseek-v4.1-flash-official' },
        ],
      },
    ],
  })

  it('allows testing member models of a whitelisted routing group while denying unrelated models', () => {
    const rgKey = parsed[0]
    expect(modelApiKeyAllowsTest(rgKey, 'sn-deepseek-v4-1-flash-1214', 'raccoon')).toBe(true)
    expect(modelApiKeyAllowsTest(rgKey, 'SN-DEEPSEEK-V4-1-FLASH-1214', 'RACCOON')).toBe(true)
    expect(modelApiKeyAllowsTest(rgKey, 'sn-deepseek-v4-1-flash-1214', 'marvis')).toBe(false)
    expect(modelApiKeyAllowsTest(rgKey, 'unrelated-model', 'raccoon')).toBe(false)
    // Normal model call allows the routing group public model ID, not raw member IDs
    expect(modelApiKeyAllows(rgKey, 'ds-v4.1-flash')).toBe(true)
    expect(modelApiKeyAllows(rgKey, 'sn-deepseek-v4-1-flash-1214')).toBe(false)
  })

  it('does not bypass explicit model denylist via routing group membership', () => {
    const denyKey = parsed[1]
    expect(modelApiKeyAllowsTest(denyKey, 'sn-deepseek-v4-1-flash-1214', 'raccoon')).toBe(false)
    expect(modelApiKeyAllowsTest(denyKey, 'deepseek-v4.1-flash-official', 'marvis')).toBe(true)
  })

  it('unblocks routing group members in batchConnectivityBlockReason', () => {
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      getState: () => ({
        accounts: {
          accounts: [{ id: 'acc-1', provider: 'raccoon', enabled: true, available: true }],
        },
      }),
    }
    const rgKey = parsed[0]
    const member = makeModel({ provider: 'raccoon', id: 'sn-deepseek-v4-1-flash-1214' })
    const unrelated = makeModel({ provider: 'raccoon', id: 'other-model' })
    expect(batchConnectivityBlockReason(member, rgKey)).toBe('')
    expect(batchConnectivityBlockReason(unrelated, rgKey)).toContain('无权访问')
  })
})
