import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { draftDirty, editableProfile, useRoutingEditor } from './routing-editor-state'
import { groupDirty, useRouteGroups, type RouteGroupEditor } from './routing-group-state'
import type { RouteGroup, RouteGroups, RouteProfile, RoutingWorkspace } from './routing-types'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function makeProfile(overrides: Partial<RouteProfile> = {}): RouteProfile {
  return {
    providerScope: 'all',
    providers: ['workbuddy', 'codex'],
    disabledProviders: [],
    accountOrder: { workbuddy: ['a1', 'a2'], codex: ['c1'] },
    excludedAccounts: [],
    strategy: 'priority',
    sticky: 'auto',
    priority: 'sticky',
    ...overrides,
  }
}

function makeWorkspace(overrides: Partial<RoutingWorkspace> = {}): RoutingWorkspace {
  return {
    model: null,
    customized: false,
    globalCustomized: false,
    configuredModels: ['gpt-5'],
    models: ['gpt-5', 'claude-4'],
    profile: makeProfile(),
    providers: [
      { id: 'workbuddy', label: 'WorkBuddy', accountCount: 2, custom: false, available: true },
      { id: 'codex', label: 'Codex', accountCount: 1, custom: false, available: true },
    ],
    accounts: [],
    sorting: {
      updatedAt: 100,
      rules: {},
      configured: {},
      creditExpiresAt: {},
      providerOrder: ['workbuddy', 'codex'],
      accountOrder: { workbuddy: ['a1', 'a2'], codex: ['c1'] },
    },
    queue: { strategy: 'priority', sticky: 'auto', pickedId: 'a1', ordered: [], blocked: [] },
    settings: {
      routingStrategy: 'round-robin',
      routingSticky: 'session',
      routingPriority: 'consumption',
      routingFailoverBackoff: true,
      routingSink: true,
      routingBreakerEnabled: false,
      routingBreakerThreshold: 3,
      routingBreakerTimeoutSeconds: 60,
      routingBreakerSuccessThreshold: 1,
    },
    revision: 'rev-1',
    updatedAt: 100,
    gateway: { port: 3065, host: '127.0.0.1' },
    stickyCount: 0,
    metrics: {},
    ...overrides,
  }
}

function makeGroup(overrides: Partial<RouteGroup> = {}): RouteGroup {
  return {
    id: 'grp-fast',
    name: '极速组',
    model: 'fast-auto',
    description: '高并发优先',
    strategy: 'round-robin',
    sticky: 'auto',
    priority: 'sticky',
    members: [
      { id: 'm1', provider: 'workbuddy', model: 'gpt-5', included: true, accounts: ['a1'] },
    ],
    ...overrides,
  }
}

describe('路由编排与分组切换：纯函数校验', () => {
  it('editableProfile 对全局工作区同步 settings 路由字段，对模型工作区保留独立配置', () => {
    const globalWs = makeWorkspace({ model: null })
    const globalEditable = editableProfile(globalWs)
    expect(globalEditable.strategy).toBe('round-robin')
    expect(globalEditable.sticky).toBe('session')
    expect(globalEditable.priority).toBe('consumption')

    const modelWs = makeWorkspace({
      model: 'gpt-5',
      customized: true,
      profile: makeProfile({ strategy: 'priority', sticky: 'off', priority: 'sticky' }),
    })
    const modelEditable = editableProfile(modelWs)
    expect(modelEditable.strategy).toBe('priority')
    expect(modelEditable.sticky).toBe('off')
    expect(modelEditable.priority).toBe('sticky')
  })

  it('draftDirty 与 groupDirty 准确识别草稿变更', () => {
    const ws = makeWorkspace({ model: 'gpt-5', customized: false })
    const profile = makeProfile()
    expect(draftDirty({ mode: 'inherit', profile, baseline: null, revision: 'r1', workspace: ws })).toBe(false)
    expect(draftDirty({ mode: 'custom', profile, baseline: null, revision: 'r1', workspace: ws })).toBe(true)
    expect(draftDirty({ mode: 'custom', profile, baseline: structuredClone(profile), revision: 'r1', workspace: ws })).toBe(false)

    const g = makeGroup()
    expect(groupDirty({ group: g, baseline: structuredClone(g), revision: 'g1' })).toBe(false)
    expect(groupDirty({ group: { ...g, name: '新名称' }, baseline: g, revision: 'g1' })).toBe(true)
    expect(groupDirty({ group: g, baseline: null, revision: 'new-1' })).toBe(true)
  })
})

describe('路由编排与分组切换：useRoutingEditor 与 useRouteGroups 状态流', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbApp?: unknown }).wbApp
  })

  it('useRoutingEditor 支持跨范围切换保留未保存草稿、修改、放弃与保存', async () => {
    const globalWs = makeWorkspace({ model: null, revision: 'rev-global-1' })
    const modelWs = makeWorkspace({
      model: 'gpt-5',
      customized: true,
      revision: 'rev-gpt5-1',
      profile: makeProfile({ strategy: 'priority', sticky: 'turn' }),
    })
    const savedGlobalWs = makeWorkspace({
      model: null,
      revision: 'rev-global-2',
      settings: { ...globalWs.settings, routingStrategy: 'priority' },
      profile: makeProfile({ strategy: 'priority', sticky: 'session', priority: 'consumption' }),
    })

    const getRoutingWorkspace = vi.fn(async (model?: string) => (model === 'gpt-5' ? modelWs : globalWs))
    const saveRoutingProfile = vi.fn(async () => savedGlobalWs)
    const onSaved = vi.fn()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      getRoutingWorkspace,
      saveRoutingProfile,
    }
    ;(window as unknown as { wbApp?: unknown }).wbApp = { toast: vi.fn(), refresh: vi.fn() }

    let latest!: ReturnType<typeof useRoutingEditor>
    function Harness() {
      latest = useRoutingEditor(onSaved)
      return null
    }

    await act(async () => {
      root.render(<Harness />)
    })
    await act(async () => {
      await latest.load('')
    })
    expect(latest.scope).toBe('')
    expect(latest.draft?.revision).toBe('rev-global-1')
    expect(latest.dirtyCount).toBe(0)

    // 修改全局草稿
    await act(async () => {
      latest.update(d => ({ ...d, profile: { ...d.profile, strategy: 'priority' } }))
    })
    expect(latest.dirtyCount).toBe(1)

    // 切换到 gpt-5 模型再切回全局，全局未保存草稿应原样保留且不重复请求
    await act(async () => {
      await latest.load('gpt-5')
    })
    expect(latest.scope).toBe('gpt-5')
    expect(latest.draft?.profile.sticky).toBe('turn')

    await act(async () => {
      await latest.load('')
    })
    expect(latest.scope).toBe('')
    expect(latest.draft?.profile.strategy).toBe('priority')
    expect(getRoutingWorkspace).toHaveBeenCalledTimes(2)

    // 保存全局草稿
    await act(async () => {
      await latest.save()
    })
    expect(saveRoutingProfile).toHaveBeenCalledTimes(1)
    expect(onSaved).toHaveBeenCalledTimes(1)
    expect(latest.draft?.revision).toBe('rev-global-2')
    expect(latest.dirtyCount).toBe(0)

    // 修改后再 discard 应回退至 baseline
    await act(async () => {
      latest.update(d => ({ ...d, profile: { ...d.profile, sticky: 'off' } }))
    })
    expect(latest.dirtyCount).toBe(1)
    await act(async () => {
      latest.discard()
    })
    expect(latest.dirtyCount).toBe(0)
    expect(latest.draft?.profile.sticky).toBe('session')
  })

  it('useRouteGroups 支持加载分组、创建新组、切换分组保留草稿、保存与放弃', async () => {
    const existing = makeGroup({ id: 'grp-existing', name: '主力组', model: 'main-auto' })
    const initialGroups: RouteGroups = {
      groups: [{ group: existing, revision: 'g-rev-1' }],
      newRevision: 'new-rev-1',
      catalog: [],
    }
    const createdGroup = makeGroup({ id: 'grp-new', name: '备用组', model: 'backup-auto' })
    const afterSave: RouteGroups = {
      groups: [
        { group: existing, revision: 'g-rev-1' },
        { group: { ...createdGroup, name: '备用组 V2' }, revision: 'g-rev-2' },
      ],
      newRevision: 'new-rev-2',
      catalog: [],
    }

    const getRoutingGroups = vi.fn().mockResolvedValue(initialGroups)
    const saveRoutingGroup = vi.fn().mockResolvedValue(afterSave)
    const onSaved = vi.fn()
    const onRemoved = vi.fn()
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      getRoutingWorkspace: vi.fn(),
      getRoutingGroups,
      saveRoutingGroup,
    }
    ;(window as unknown as { wbApp?: unknown }).wbApp = { toast: vi.fn(), refresh: vi.fn() }

    let latest!: RouteGroupEditor
    function Harness() {
      latest = useRouteGroups(onSaved, onRemoved)
      return null
    }

    await act(async () => {
      root.render(<Harness />)
    })
    await act(async () => {
      await Promise.resolve()
    })

    expect(getRoutingGroups).toHaveBeenCalledTimes(1)
    expect(Object.keys(latest.drafts)).toEqual(['grp-existing'])

    // 新建分组草稿并编辑
    await act(async () => {
      expect(latest.create(createdGroup)).toBe(true)
    })
    expect(latest.selected).toBe('grp-new')
    expect(latest.dirtyCount).toBe(1)

    await act(async () => {
      latest.update(g => {
        g.name = '备用组 V2'
      })
    })
    expect(latest.draft?.group.name).toBe('备用组 V2')

    // 切到已有分组修改后再切回，两份草稿互不干扰
    await act(async () => {
      latest.select('grp-existing')
    })
    await act(async () => {
      latest.update(g => {
        g.description = '临时修改'
      })
    })
    expect(latest.dirtyCount).toBe(2)

    // 放弃已有分组修改，恢复 baseline
    await act(async () => {
      latest.discard()
    })
    expect(latest.draft?.group.description).toBe('高并发优先')
    expect(latest.dirtyCount).toBe(1)

    // 切回新分组并保存
    await act(async () => {
      latest.select('grp-new')
    })
    await act(async () => {
      await latest.save()
    })
    expect(saveRoutingGroup).toHaveBeenCalledWith({
      id: 'grp-new',
      group: expect.objectContaining({ id: 'grp-new', name: '备用组 V2' }),
      revision: 'new-rev-1',
    })
    expect(onSaved).toHaveBeenCalledTimes(1)
    expect(latest.dirtyCount).toBe(0)
    expect(latest.draft?.revision).toBe('g-rev-2')

    // 新建一个未保存草稿后直接 discard，应移除并触发 onRemoved
    const tempGroup = makeGroup({ id: 'grp-temp', name: '临时草稿' })
    await act(async () => {
      latest.create(tempGroup)
    })
    await act(async () => {
      latest.discard()
    })
    expect(latest.drafts['grp-temp']).toBeUndefined()
    expect(onRemoved).toHaveBeenCalledTimes(1)
  })
})
