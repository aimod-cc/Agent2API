import { describe, expect, it, vi } from 'vitest'
import { resolveScriptPluginIconSrc } from '../../../ui-shared/provider-icons'
import {
  applicablePluginItems,
  collectorBatchItems,
  pluginBatchItems,
  taskBatchItems,
  type CollectorBatchPayload,
} from '../../../ui-shared/plugins-batch-items'
import {
  PluginOperationUnconfirmed,
  prepareAndConfirmThirdPartyUpdate,
  type PluginRequest,
} from '../../../ui-shared/plugins-batch-runner'
import type { PluginsPayload } from '../../../ui-shared/plugins'
import type { TaskPluginsPayload } from '../../../ui-shared/task-plugins-types'

const identityT = (key: string) => key

describe('plugins batch update inclusion for community and custom sources', () => {
  it('marks community_wasm and custom_source provider packs as updatable with thirdPartyUpdate targets', () => {
    const payload = {
      packs: [
        {
          id: 'workswarm',
          name: 'WorkSwarm',
          version: '0.1.3',
          enabled: true,
          signed: false,
          installedAt: 1,
          entryPresent: true,
          protocol: 1,
          source: { kind: 'community_wasm', repository: '1720609125/workswarm-agent2api' },
          providers: [{ id: 'workswarm', label: 'WorkSwarm', enabled: true, loaded: true }],
        },
        {
          id: 'custom-pack',
          name: 'Custom Pack',
          version: '1.0.0',
          enabled: true,
          signed: false,
          installedAt: 1,
          entryPresent: true,
          protocol: 1,
          source: { kind: 'custom_source', source_id: 'src-1', source_name: 'Team Source', catalog_url: 'https://example.com/catalog.json' },
          providers: [{ id: 'custom-pack', label: 'Custom Pack', enabled: true, loaded: true }],
        },
        {
          id: 'custom-pack-no-source-id',
          name: 'Broken Custom Pack',
          version: '1.0.0',
          enabled: true,
          signed: false,
          installedAt: 1,
          entryPresent: true,
          protocol: 1,
          providers: [{ id: 'broken', label: 'Broken', enabled: true, loaded: true }],
        },
        {
          id: 'official-pack',
          name: 'Official Pack',
          version: '2.0.0',
          enabled: true,
          signed: true,
          installedAt: 1,
          entryPresent: true,
          protocol: 1,
          source: { kind: 'official' },
          providers: [{ id: 'official-pack', label: 'Official', enabled: true, loaded: true }],
        },
      ],
      updates: [
        {
          id: 'workswarm',
          available: true,
          checked: true,
          current: '0.1.3',
          latest: '0.1.5',
          asset: null,
          reason: null,
          error: false,
          sourceKind: 'community_wasm',
        },
        {
          id: 'custom-pack',
          available: true,
          checked: true,
          current: '1.0.0',
          latest: '1.1.0',
          asset: null,
          reason: null,
          error: false,
          sourceKind: 'custom_source',
          sourceId: 'src-1',
        },
        {
          id: 'custom-pack-no-source-id',
          available: true,
          checked: true,
          current: '1.0.0',
          latest: '1.1.0',
          asset: null,
          reason: null,
          error: false,
          sourceKind: 'custom_source',
        },
        {
          id: 'official-pack',
          available: true,
          checked: true,
          current: '2.0.0',
          latest: '2.1.0',
          asset: null,
          reason: null,
          error: false,
          sourceKind: 'official',
        },
      ],
      operations: [],
    } as unknown as PluginsPayload

    const items = pluginBatchItems(payload, identityT)
    const updates = applicablePluginItems(items, 'update')

    expect(updates.map(item => item.id)).toEqual(['workswarm', 'custom-pack', 'official-pack'])
    expect(updates[0].thirdPartyUpdate).toEqual({ sourceKind: 'community_wasm', id: 'workswarm' })
    expect(updates[1].thirdPartyUpdate).toEqual({ sourceKind: 'custom_source', id: 'custom-pack', sourceId: 'src-1' })
    expect(updates[2].thirdPartyUpdate).toBeNull()
  })

  it('marks community_wasm and custom_source task plugins as updatable', () => {
    const payload = {
      plugins: [
        {
          id: 'community-task',
          name: 'Community Task',
          description: '',
          version: '1.0.0',
          source: 'third-party',
          sourceInfo: { kind: 'community_wasm', repository: 'owner/repo' },
          signed: false,
          enabled: true,
          icon: '',
          defaultCron: '0 0 * * *',
          defaultTimezone: 'UTC',
          defaultTimeout: 30,
          domains: [],
          declaresNotify: false,
          notifyAllowed: false,
          fields: [],
          actions: [],
          statusFields: [],
          scriptBody: '',
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      store: [],
      updates: [
        {
          id: 'community-task',
          current: '1.0.0',
          latest: '1.1.0',
          sourceKind: 'community_wasm',
        },
      ],
    } as unknown as TaskPluginsPayload

    const items = taskBatchItems(payload, identityT)
    const updates = applicablePluginItems(items, 'update')
    expect(updates).toHaveLength(1)
    expect(updates[0].thirdPartyUpdate).toEqual({
      sourceKind: 'community_wasm',
      id: 'community-task',
      category: 'scheduled_task',
    })
  })

  it('marks community_wasm and custom_source collector plugins as updatable', () => {
    const payload: CollectorBatchPayload = {
      packs: [
        {
          packId: 'custom-collector',
          name: 'Custom Collector',
          version: '0.2.0',
          signed: false,
          sourceInfo: {
            kind: 'custom_source',
            source_id: 'src-2',
            source_name: 'My Source',
            catalog_url: 'https://example.com/catalog.json',
          },
          enabled: true,
        },
      ],
      store: [],
      updates: [
        {
          id: 'custom-collector',
          latest: '0.3.0',
          sourceKind: 'custom_source',
          sourceId: 'src-2',
        },
      ],
    }

    const items = collectorBatchItems(payload, 'client', '/api/client-collectors', identityT)
    const updates = applicablePluginItems(items, 'update')
    expect(updates).toHaveLength(1)
    expect(updates[0].thirdPartyUpdate).toEqual({
      sourceKind: 'custom_source',
      id: 'custom-collector',
      sourceId: 'src-2',
      category: 'local_collector',
    })
  })
})

describe('prepareAndConfirmThirdPartyUpdate', () => {
  it('prepares and confirms when permissions are not expanded', async () => {
    const stages: string[] = []
    const req = vi.fn<PluginRequest>()
      .mockResolvedValueOnce({
        token: 'tok-123',
        pack: { sha256: 'abc123', permissionsExpanded: false },
      })
      .mockResolvedValueOnce({
        kind: 'provider',
        operation: { id: 'workswarm', active: false, done: true },
      })

    const result = await prepareAndConfirmThirdPartyUpdate(
      '/api/plugins/third-party',
      { sourceKind: 'community_wasm', id: 'workswarm' },
      req as unknown as PluginRequest,
      identityT,
      stage => stages.push(stage),
    )

    expect(stages).toEqual(['正在下载…', '正在安装…'])
    expect(req).toHaveBeenNthCalledWith(
      1,
      'POST',
      '/api/plugins/third-party/prepare',
      { sourceKind: 'community_wasm', id: 'workswarm' },
      { retry: 'never' },
    )
    expect(req).toHaveBeenNthCalledWith(
      2,
      'POST',
      '/api/plugins/third-party/confirm',
      { token: 'tok-123', sha256: 'abc123' },
      { retry: 'never' },
    )
    expect(result).toEqual({
      kind: 'provider',
      operation: { id: 'workswarm', active: false, done: true },
    })
  })

  it('refuses auto-confirm when permissionsExpanded is true', async () => {
    const req = vi.fn<PluginRequest>().mockResolvedValueOnce({
      token: 'tok-123',
      pack: { sha256: 'abc123', permissionsExpanded: true },
    })

    await expect(
      prepareAndConfirmThirdPartyUpdate(
        '/api/plugins/third-party',
        { sourceKind: 'community_wasm', id: 'workswarm' },
        req as unknown as PluginRequest,
        identityT,
      ),
    ).rejects.toThrow('新版本新增了权限，请单独点击更新确认')

    expect(req).toHaveBeenCalledTimes(1)
  })

  it('throws PluginOperationUnconfirmed when prepare response is incomplete', async () => {
    const req = vi.fn<PluginRequest>().mockResolvedValueOnce({ token: '', pack: {} })

    await expect(
      prepareAndConfirmThirdPartyUpdate(
        '/api/client-collectors/third-party',
        { sourceKind: 'community_wasm', id: 'col-1', category: 'local_collector' },
        req as unknown as PluginRequest,
        identityT,
      ),
    ).rejects.toBeInstanceOf(PluginOperationUnconfirmed)
  })
})

describe('resolveScriptPluginIconSrc', () => {
  const resolvePath = (path: string) => `http://127.0.0.1:3065${path}`
  const cachedPath = `/plugins/script-icons/${'a'.repeat(64)}.png`

  it('prefers cached gateway icon and falls back to builtin provider icons', () => {
    expect(resolveScriptPluginIconSrc(cachedPath, ['zcode-plugin'], resolvePath))
      .toBe(`http://127.0.0.1:3065${cachedPath}`)
    expect(resolveScriptPluginIconSrc('', ['minimax-code', 'minimax-code-global'], resolvePath))
      .toBe('assets/providers/minimax-code.svg')
    expect(resolveScriptPluginIconSrc(null, [{ id: 'zcode-plugin' }], resolvePath))
      .toBe('assets/providers/zcode.png')
    expect(resolveScriptPluginIconSrc(undefined, ['trae-cn', 'trae-global'], resolvePath))
      .toBe('assets/providers/trae.png')
    expect(resolveScriptPluginIconSrc('', [{ id: 'workbuddy-ai' }], resolvePath))
      .toBe('assets/providers/workbuddy.png')
    expect(resolveScriptPluginIconSrc('', [{ id: 'unknown-provider-xyz' }], resolvePath))
      .toBeUndefined()
  })
})
