import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  batchAccountsAction,
  buildInitialModelProfile,
  editableRoutingProfile,
  fetchRoutingGroups,
  fetchRoutingQueue,
  fetchRoutingWorkspace,
  normalizeRoutingModel,
  saveRoutingConfig,
  saveRoutingGroup,
  saveRoutingProfile,
  type RouteGroup,
  type RouteGroupsPayload,
  type RouteProfile,
  type RouteQueuePayload,
  type RouteSettings,
  type RoutingWorkspace,
} from '../core/api'
import { t } from '../core/i18n'
import {
  getCachedRoutingQueue,
  invalidateRoutingQueueCache,
  loadCachedRouting,
  subscribePageCache,
  updateCachedRoutingConfig,
  updateCachedRoutingQueue,
} from '../core/page-cache'
import { serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import {
  CommonScaffold,
  EmptyBlock,
  SearchField,
  SegmentedControl,
  TonalChip,
  TonalIconButton,
} from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { RoutingErrorsPanel } from './RoutingErrorsPanel'
import { RoutingGroupMobilePanel } from './RoutingGroupMobilePanel'
import { RoutingParallelPanel } from './RoutingParallelPanel'
import { RoutingProfilePanel } from './RoutingProfilePanel'
import { buildOrderedQueueProviders, RoutingQueuePanel } from './RoutingQueuePanel'
import {
  RoutingCreateModelSheet,
  RoutingScopeSheet,
  type RoutingActiveScope,
} from './RoutingScopeSheet'
import { RoutingStickySheet } from './RoutingStickySheet'

type RoutingTab = 'config' | 'queue' | 'parallel' | 'errors'

type ProfileDraft = {
  workspace: RoutingWorkspace
  mode: 'inherit' | 'custom'
  profile: RouteProfile
  baseline: RouteProfile | null
  revision: string
}

type GroupDraft = {
  group: RouteGroup
  baseline: RouteGroup
  revision: string
}

const QUEUE_COLLAPSED_KEY = 'agent2api.mobile.routing.queue.collapsed'

function loadCollapsedQueueKeys(): Set<string> {
  try {
    const raw = localStorage.getItem(QUEUE_COLLAPSED_KEY)
    if (!raw) return new Set()
    const parsed = JSON.parse(raw)
    if (!Array.isArray(parsed)) return new Set()
    return new Set(parsed.filter((item): item is string => typeof item === 'string' && item.trim().length > 0))
  } catch {
    return new Set()
  }
}

function persistCollapsedQueueKeys(next: ReadonlySet<string>): void {
  try {
    localStorage.setItem(QUEUE_COLLAPSED_KEY, JSON.stringify([...next]))
  } catch {
    /* ignore storage failures */
  }
}

function isProfileDirty(draft?: ProfileDraft): boolean {
  if (!draft) return false
  return JSON.stringify(draft.mode === 'inherit' ? null : draft.profile) !== JSON.stringify(draft.baseline)
}

function isGroupDirty(draft?: GroupDraft): boolean {
  if (!draft) return false
  return JSON.stringify(draft.group) !== JSON.stringify(draft.baseline)
}

function draftFromWorkspace(workspace: RoutingWorkspace, scopeKey: string, forceMode?: 'inherit' | 'custom'): ProfileDraft {
  const profile = editableRoutingProfile(workspace)
  const independent = forceMode === 'custom' ? true : forceMode === 'inherit' ? false : !scopeKey || workspace.customized
  return {
    workspace,
    mode: independent ? 'custom' : 'inherit',
    profile,
    baseline: independent ? structuredClone(profile) : null,
    revision: workspace.revision || '',
  }
}

export function RoutingView({ active = true }: { active?: boolean }) {
  const { server, refreshSeq, navTabs } = useStore()
  const [tab, setTab] = useState<RoutingTab>('config')
  const [activeScope, setActiveScope] = useState<RoutingActiveScope>({ kind: 'global' })
  const [profileDrafts, setProfileDrafts] = useState<Record<string, ProfileDraft>>({})
  const [groupsData, setGroupsData] = useState<RouteGroupsPayload | null>(null)
  const [groupDrafts, setGroupDrafts] = useState<Record<string, GroupDraft>>({})
  const [queue, setQueue] = useState<RouteQueuePayload | null>(() => getCachedRoutingQueue(''))
  const [queueModel, setQueueModel] = useState('')
  const [queueSearch, setQueueSearch] = useState('')
  const [queueCollapsed, setQueueCollapsed] = useState<Set<string>>(() => loadCollapsedQueueKeys())

  const [loadingConfig, setLoadingConfig] = useState(() => Boolean(server?.base))
  const [loadingQueue, setLoadingQueue] = useState(false)
  const [busy, setBusy] = useState(false)
  const [savingSettings, setSavingSettings] = useState(false)
  const [configError, setConfigError] = useState('')
  const [scopeSheetOpen, setScopeSheetOpen] = useState(false)
  const [createModelOpen, setCreateModelOpen] = useState(false)
  const [stickySheetOpen, setStickySheetOpen] = useState(false)
  const [errorsNonce, setErrorsNonce] = useState(0)
  const [parallelNonce, setParallelNonce] = useState(0)

  const serverKeyRef = useRef(serverIdentity())
  const seqRef = useRef(0)

  useEffect(() => {
    const id = serverIdentity()
    if (serverKeyRef.current !== id) {
      serverKeyRef.current = id
      setProfileDrafts({})
      setGroupsData(null)
      setGroupDrafts({})
      setActiveScope({ kind: 'global' })
      setConfigError('')
    }
  }, [server?.base])

  useEffect(() => {
    return subscribePageCache(() => {
      const q = getCachedRoutingQueue(queueModel)
      if (q) setQueue(q)
    })
  }, [queueModel])

  const applyGroupsPayload = useCallback((next: RouteGroupsPayload, savedId?: string) => {
    setGroupsData(next)
    setGroupDrafts(prev => {
      const updated: Record<string, GroupDraft> = {}
      for (const row of next.groups) {
        const old = prev[row.group.id]
        updated[row.group.id] =
          old && isGroupDirty(old) && row.group.id !== savedId
            ? old
            : {
                group: structuredClone(row.group),
                baseline: structuredClone(row.group),
                revision: row.revision,
              }
      }
      return updated
    })
  }, [])

  const applyWorkspace = useCallback((ws: RoutingWorkspace, scopeKey: string, forceReplace = false) => {
    setProfileDrafts(prev => {
      const existing = prev[scopeKey]
      const keepDirty = !forceReplace && existing && isProfileDirty(existing)
      const nextMap: Record<string, ProfileDraft> = { ...prev }
      if (!keepDirty) {
        nextMap[scopeKey] = draftFromWorkspace(ws, scopeKey)
      } else if (existing) {
        nextMap[scopeKey] = {
          ...existing,
          workspace: {
            ...existing.workspace,
            accounts: ws.accounts,
            sorting: ws.sorting,
            configuredModels: ws.configuredModels,
            models: ws.models,
            globalSettings: ws.globalSettings,
            settings: ws.settings,
            legacyGlobalParticipation: ws.legacyGlobalParticipation,
            globalAccountControl: ws.globalAccountControl,
          },
        }
      }
      // 同步其他已缓存作用域的公共元数据
      for (const [key, item] of Object.entries(nextMap)) {
        if (key === scopeKey) continue
        nextMap[key] = {
          ...item,
          workspace: {
            ...item.workspace,
            configuredModels: ws.configuredModels,
            models: ws.models,
            globalSettings: ws.globalSettings || item.workspace.globalSettings,
            sorting: ws.sorting || item.workspace.sorting,
          },
        }
      }
      return nextMap
    })
    if (!scopeKey && ws.settings) {
      updateCachedRoutingConfig(ws.settings)
    }
  }, [])

  const loadQueue = useCallback(async (force = false) => {
    const id = serverIdentity()
    if (!server?.base) return
    setLoadingQueue(true)
    try {
      const { queue: q } = await loadCachedRouting(queueModel, { force })
      if (serverIdentity() !== id) return
      setQueue(q)
    } catch (err) {
      if (serverIdentity() === id) {
        store.toast(err instanceof Error ? err.message : t('加载候选队列失败'), 'danger')
      }
    } finally {
      if (serverIdentity() === id) setLoadingQueue(false)
    }
  }, [queueModel, server?.base])

  const loadWorkspaceAndGroups = useCallback(async (scopeKey = '', force = false) => {
    const id = serverIdentity()
    if (!server?.base) {
      setLoadingConfig(false)
      return
    }
    const seq = ++seqRef.current
    if (!force && profileDrafts[scopeKey] && isProfileDirty(profileDrafts[scopeKey])) {
      setConfigError('')
      return
    }
    setLoadingConfig(true)
    setConfigError('')
    try {
      const [ws, groups] = await Promise.all([
        fetchRoutingWorkspace(scopeKey || undefined),
        fetchRoutingGroups().catch(() => null),
      ])
      if (serverIdentity() !== id || seq !== seqRef.current) return
      applyWorkspace(ws, scopeKey, force)
      if (groups) applyGroupsPayload(groups)
      if (!scopeKey && ws.queue) {
        setQueue(prev => (queueModel ? prev : ws.queue))
        updateCachedRoutingQueue('', ws.queue)
      }
    } catch (err) {
      if (serverIdentity() === id && seq === seqRef.current) {
        const msg = err instanceof Error ? err.message : t('加载路由配置失败')
        setConfigError(msg)
        store.toast(msg, 'danger')
      }
    } finally {
      if (serverIdentity() === id && seq === seqRef.current) setLoadingConfig(false)
    }
  }, [server?.base, applyWorkspace, applyGroupsPayload, queueModel, profileDrafts])

  const currentScopeKey = activeScope.kind === 'model' ? normalizeRoutingModel(activeScope.model) : ''

  useEffect(() => {
    if (!active || !server?.base) return
    if (tab === 'queue') {
      void loadQueue(false)
      return
    }
    if (tab === 'config') {
      const targetKey = activeScope.kind === 'group' ? '' : currentScopeKey
      if (!profileDrafts[targetKey]) {
        void loadWorkspaceAndGroups(targetKey, false)
      }
    }
  }, [active, tab, activeScope.kind, currentScopeKey, refreshSeq, server?.base])

  const refreshAfterMutation = useCallback(async (modelForQueue?: string) => {
    invalidateRoutingQueueCache()
    const target = (modelForQueue ?? queueModel).trim()
    const fresh = await fetchRoutingQueue(target || undefined).catch(() => null)
    if (fresh) {
      updateCachedRoutingQueue(target, fresh)
      if (target === queueModel.trim()) setQueue(fresh)
    }
  }, [queueModel])

  const mutateProfile = (scopeKey: string, fn: (draft: RouteProfile) => void) => {
    setProfileDrafts(prev => {
      const current = prev[scopeKey]
      if (!current) return prev
      const nextProfile = structuredClone(current.profile)
      fn(nextProfile)
      return { ...prev, [scopeKey]: { ...current, profile: nextProfile } }
    })
  }

  const handleSaveProfile = async (scopeKey: string) => {
    const draft = profileDrafts[scopeKey]
    if (!draft || busy || !isProfileDirty(draft)) return
    setBusy(true)
    setConfigError('')
    try {
      const saved = await saveRoutingProfile({
        model: scopeKey || null,
        profile: draft.mode === 'inherit' ? null : draft.profile,
        revision: draft.revision,
      })
      applyWorkspace(saved, scopeKey, true)
      await refreshAfterMutation(scopeKey || undefined)
      store.toast(t('路由配置已保存，仅影响后续选路'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('保存路由配置失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleDiscardProfile = (scopeKey: string) => {
    setConfigError('')
    setProfileDrafts(prev => {
      const current = prev[scopeKey]
      if (!current) return prev
      return {
        ...prev,
        [scopeKey]: {
          ...current,
          mode: current.baseline ? 'custom' : 'inherit',
          profile: current.baseline ? structuredClone(current.baseline) : editableRoutingProfile(current.workspace),
        },
      }
    })
  }

  const handleCreateModel = async (rawModel: string): Promise<boolean> => {
    const target = normalizeRoutingModel(rawModel)
    if (!target || busy) return false
    setBusy(true)
    setConfigError('')
    try {
      const ws = await fetchRoutingWorkspace(target)
      if (!ws.revision) throw new Error(t('路由配置版本不可用，请更新网关后重试'))
      const profile = buildInitialModelProfile(ws)
      const saved = await saveRoutingProfile({
        model: target,
        profile,
        revision: ws.revision,
      })
      applyWorkspace(saved, target, true)
      setActiveScope({ kind: 'model', model: target })
      setTab('config')
      await refreshAfterMutation(target)
      store.toast(t('路由配置已保存，仅影响后续选路'), 'success')
      return true
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('创建独立配置失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
      return false
    } finally {
      setBusy(false)
    }
  }

  const handleDeleteModel = async (scopeKey: string) => {
    const draft = profileDrafts[scopeKey]
    if (!scopeKey || !draft || busy) return
    setBusy(true)
    setConfigError('')
    try {
      const saved = await saveRoutingProfile({
        model: scopeKey,
        profile: null,
        revision: draft.revision,
      })
      setProfileDrafts(prev => {
        const next = { ...prev }
        delete next[scopeKey]
        for (const [k, item] of Object.entries(next)) {
          next[k] = {
            ...item,
            workspace: { ...item.workspace, configuredModels: saved.configuredModels },
          }
        }
        return next
      })
      setActiveScope({ kind: 'global' })
      await refreshAfterMutation('')
      store.toast(t('已删除独立配置，改为跟随全局'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('删除独立配置失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleToggleGlobalAccounts = async (ids: string[], enabled: boolean) => {
    if (busy || !ids.length) return
    setBusy(true)
    setConfigError('')
    try {
      const res = await batchAccountsAction({ action: enabled ? 'enable' : 'disable', ids })
      const failed = res.failed || []
      const skipped = res.skipped || []
      const fresh = await fetchRoutingWorkspace('')
      applyWorkspace(fresh, '', false)
      await refreshAfterMutation()
      if (failed.length || skipped.length) {
        store.toast(
          t('账号启停部分完成：成功 {ok} 个，失败 {fail} 个，跳过 {skip} 个。', {
            ok: res.ok?.length || 0,
            fail: failed.length,
            skip: skipped.length,
          }),
          'info',
        )
      } else {
        store.toast(enabled ? t('已启用 {n} 个账号', { n: ids.length }) : t('已禁用 {n} 个账号', { n: ids.length }), 'success')
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('操作失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleMigrateLegacy = async (revision: string) => {
    if (busy) return
    setBusy(true)
    setConfigError('')
    try {
      const ws = await saveRoutingProfile({ migrateGlobalAccounts: revision })
      applyWorkspace(ws, '', true)
      await refreshAfterMutation('')
      store.toast(t('已转换为账号启停，独立路由参与名单保持不变'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('转换失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handlePatchGlobalSettings = async (patch: Partial<RouteSettings>, okMsg = t('路由策略已保存')) => {
    if (savingSettings) return
    setSavingSettings(true)
    try {
      const saved = await saveRoutingConfig(patch)
      updateCachedRoutingConfig(saved)
      setProfileDrafts(prev => {
        const global = prev['']
        if (!global) return prev
        return {
          ...prev,
          '': {
            ...global,
            workspace: {
              ...global.workspace,
              settings: { ...global.workspace.settings, ...saved },
              globalSettings: { ...(global.workspace.globalSettings || global.workspace.settings), ...saved },
            },
          },
        }
      })
      await refreshAfterMutation()
      store.toast(okMsg, 'success')
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('保存策略失败'), 'danger')
    } finally {
      setSavingSettings(false)
    }
  }

  const mutateGroup = (groupId: string, fn: (draft: RouteGroup) => void) => {
    setGroupDrafts(prev => {
      const current = prev[groupId]
      if (!current) return prev
      const next = structuredClone(current.group)
      fn(next)
      return { ...prev, [groupId]: { ...current, group: next } }
    })
  }

  const handleSaveGroup = async (groupId: string) => {
    const draft = groupDrafts[groupId]
    if (!draft || busy || !isGroupDirty(draft)) return
    setBusy(true)
    setConfigError('')
    try {
      const res = await saveRoutingGroup({
        id: groupId,
        group: draft.group,
        revision: draft.revision,
      })
      applyGroupsPayload(res, groupId)
      await refreshAfterMutation(draft.group.model)
      store.toast(t('路由配置已保存，仅影响后续选路'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('保存路由组失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleDeleteGroup = async (groupId: string) => {
    const draft = groupDrafts[groupId]
    if (!draft || busy) return
    setBusy(true)
    setConfigError('')
    try {
      const res = await saveRoutingGroup({
        id: groupId,
        group: null,
        revision: draft.revision,
      })
      applyGroupsPayload(res, groupId)
      setActiveScope({ kind: 'global' })
      await refreshAfterMutation('')
      store.toast(t('路由组已删除'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('删除路由组失败')
      setConfigError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const handleDiscardGroup = (groupId: string) => {
    setConfigError('')
    setGroupDrafts(prev => {
      const current = prev[groupId]
      if (!current) return prev
      return { ...prev, [groupId]: { ...current, group: structuredClone(current.baseline) } }
    })
  }

  const globalDraft = profileDrafts['']
  const configuredModels = globalDraft?.workspace.configuredModels || []
  const groupList = useMemo(() => Object.values(groupDrafts).map(d => d.group), [groupDrafts])
  const dirtyModels = useMemo(
    () => new Set(Object.entries(profileDrafts).filter(([, d]) => isProfileDirty(d)).map(([k]) => k)),
    [profileDrafts],
  )
  const dirtyGroups = useMemo(
    () => new Set(Object.entries(groupDrafts).filter(([, d]) => isGroupDirty(d)).map(([k]) => k)),
    [groupDrafts],
  )
  const extraModels = useMemo(() => Object.keys(profileDrafts).filter(Boolean), [profileDrafts])
  const totalScopes = 1 + new Set([...configuredModels.map(normalizeRoutingModel), ...extraModels]).size + groupList.length

  const queueGroupKeys = useMemo(() => buildOrderedQueueProviders(queue), [queue])
  const allQueueCollapsed = queueGroupKeys.length > 0 && queueGroupKeys.every(k => queueCollapsed.has(k))

  const toggleQueueGroup = (key: string) => {
    setQueueCollapsed(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      persistCollapsedQueueKeys(next)
      return next
    })
  }

  const toggleAllQueueGroups = () => {
    if (!queueGroupKeys.length) return
    const next = new Set(queueCollapsed)
    if (allQueueCollapsed) {
      for (const k of queueGroupKeys) next.delete(k)
    } else {
      for (const k of queueGroupKeys) next.add(k)
    }
    persistCollapsedQueueKeys(next)
    setQueueCollapsed(next)
  }

  const activeProfileDraft = activeScope.kind === 'group' ? undefined : profileDrafts[currentScopeKey]
  const activeGroupDraft = activeScope.kind === 'group' ? groupDrafts[activeScope.id] : undefined

  const activeScopeTitle =
    activeScope.kind === 'global'
      ? t('全局默认')
      : activeScope.kind === 'group'
        ? activeGroupDraft?.group.name || activeScope.id
        : currentScopeKey
  const activeScopeBadge =
    activeScope.kind === 'global'
      ? t('默认规则')
      : activeScope.kind === 'group'
        ? t('自定义路由组')
        : activeProfileDraft?.mode === 'inherit'
          ? t('继承全局')
          : t('独立配置')
  const activeScopeDirty =
    activeScope.kind === 'group' ? isGroupDirty(activeGroupDraft) : isProfileDirty(activeProfileDraft)

  const stickyModel =
    activeScope.kind === 'model'
      ? currentScopeKey
      : activeScope.kind === 'group'
        ? activeGroupDraft?.group.model || ''
        : queueModel

  const stickyHeader = (
    <>
      <SegmentedControl<RoutingTab>
        value={tab}
        onChange={setTab}
        options={[
          { id: 'config', label: t('路由配置') },
          { id: 'queue', label: t('候选队列') },
          { id: 'parallel', label: t('并发请求') },
          { id: 'errors', label: t('错误处理') },
        ]}
      />

      {tab === 'config' ? (
        <button
          type='button'
          className={`fc-routing-scope-bar ${activeScopeDirty ? 'is-dirty' : ''}`}
          onClick={() => setScopeSheetOpen(true)}
        >
          <div className='fc-routing-scope-left'>
            <span className='fc-icon-badge' style={{ width: 32, height: 32 }}>
              <GlyphIcon
                name={activeScope.kind === 'global' ? 'globe' : activeScope.kind === 'group' ? 'cube' : 'route'}
                size={16}
              />
            </span>
            <div style={{ minWidth: 0, flex: 1 }}>
              <div className={`fc-routing-scope-title ${activeScope.kind === 'model' ? 'fc-mono' : ''}`}>
                {activeScopeTitle}
              </div>
              <div className='fc-routing-scope-sub'>
                {activeScopeBadge}
                {activeScopeDirty ? ` · ${t('未保存')}` : ''}
              </div>
            </div>
          </div>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
            <TonalChip tone={activeScopeDirty ? 'warning' : 'primary'}>{totalScopes}</TonalChip>
            <GlyphIcon name='chevron-down' size={16} />
          </div>
        </button>
      ) : null}

      {tab === 'queue' ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ display: 'flex', gap: 8 }}>
            <input
              type='text'
              className='fc-input fc-mono'
              style={{ height: 38 }}
              value={queueModel}
              onChange={e => setQueueModel(e.target.value)}
              placeholder={t('输入模型名预演候选队列（留空查全局）')}
            />
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              style={{ height: 38, flex: 'none' }}
              onClick={() => void loadQueue(true)}
            >
              {t('预演')}
            </button>
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
            <div style={{ flex: 1, minWidth: 0 }}>
              <SearchField
                value={queueSearch}
                onChange={setQueueSearch}
                placeholder={t('搜索提供商或账号')}
              />
            </div>
            {queueGroupKeys.length > 0 && !queueSearch.trim() ? (
              <button
                type='button'
                className={`fc-filter-pill ${allQueueCollapsed ? 'is-active' : ''}`}
                style={{ flex: 'none', height: 38 }}
                onClick={toggleAllQueueGroups}
              >
                <GlyphIcon name={allQueueCollapsed ? 'chevron-down' : 'chevron-right'} size={14} />
                <span>{allQueueCollapsed ? t('展开') : t('折叠')}</span>
              </button>
            ) : null}
          </div>
          {queue?.lastRequestModel && !queueModel ? (
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '0 4px' }}>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                {t('最近请求模型')}：<span className='fc-mono'>{queue.lastRequestModel}</span>
              </span>
              <button
                type='button'
                style={{
                  border: 'none',
                  background: 'transparent',
                  color: 'var(--fc-primary)',
                  fontSize: 12,
                  fontWeight: 600,
                  cursor: 'pointer',
                  padding: 0,
                }}
                onClick={() => setQueueModel(queue.lastRequestModel || '')}
              >
                {t('按此模型预演')}
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </>
  )

  return (
    <CommonScaffold
      title={t('路由')}
      onBack={navTabs.includes('routing') ? undefined : () => store.returnFromSubPage()}
      stickyHeader={stickyHeader}
      actions={
        <>
          {tab === 'config' ? (
            <TonalIconButton
              icon='plus'
              label={t('新增')}
              primary
              disabled={busy || !globalDraft}
              onClick={() => setCreateModelOpen(true)}
            />
          ) : null}
          <TonalIconButton
            icon='sliders'
            label={t('参数')}
            onClick={() => store.openSheet({ kind: 'forwarding-config' })}
          />
          <TonalIconButton
            icon='refresh'
            disabled={loadingConfig || loadingQueue}
            spinning={loadingConfig || loadingQueue}
            onClick={() => {
              if (tab === 'errors') setErrorsNonce(n => n + 1)
              else if (tab === 'parallel') setParallelNonce(n => n + 1)
              else if (tab === 'queue') void loadQueue(true)
              else void loadWorkspaceAndGroups(activeScope.kind === 'group' ? '' : currentScopeKey, true)
            }}
            title={t('刷新')}
          />
        </>
      }
    >
      {tab === 'config' ? (
        activeScope.kind === 'group' ? (
          activeGroupDraft ? (
            <RoutingGroupMobilePanel
              group={activeGroupDraft.group}
              accounts={globalDraft?.workspace.accounts || []}
              catalog={groupsData?.catalog || []}
              sorting={globalDraft?.workspace.sorting}
              globalPriority={globalDraft?.workspace.globalSettings?.routingPriority || globalDraft?.workspace.settings.routingPriority}
              globalBusyPolicy={globalDraft?.workspace.globalSettings?.routingBusyPolicy || globalDraft?.workspace.settings.routingBusyPolicy}
              dirty={isGroupDirty(activeGroupDraft)}
              busy={busy}
              error={configError}
              onMutate={fn => mutateGroup(activeGroupDraft.group.id, fn)}
              onSave={() => void handleSaveGroup(activeGroupDraft.group.id)}
              onDiscard={() => handleDiscardGroup(activeGroupDraft.group.id)}
              onDelete={() => void handleDeleteGroup(activeGroupDraft.group.id)}
              onOpenSticky={() => setStickySheetOpen(true)}
            />
          ) : (
            <EmptyBlock icon='route' title={t('未找到该路由组')} />
          )
        ) : activeProfileDraft ? (
          <RoutingProfilePanel
            scope={currentScopeKey}
            workspace={activeProfileDraft.workspace}
            profile={activeProfileDraft.profile}
            mode={activeProfileDraft.mode}
            dirty={isProfileDirty(activeProfileDraft)}
            busy={busy || loadingConfig}
            savingSettings={savingSettings}
            error={configError}
            onMutate={fn => mutateProfile(currentScopeKey, fn)}
            onSave={() => void handleSaveProfile(currentScopeKey)}
            onDiscard={() => handleDiscardProfile(currentScopeKey)}
            onCreateIndependent={() => void handleCreateModel(currentScopeKey)}
            onDeleteIndependent={() => void handleDeleteModel(currentScopeKey)}
            onToggleGlobalAccounts={handleToggleGlobalAccounts}
            onMigrateLegacy={rev => void handleMigrateLegacy(rev)}
            onPatchGlobalSettings={(patch, msg) => void handlePatchGlobalSettings(patch, msg)}
            onOpenSticky={() => setStickySheetOpen(true)}
          />
        ) : (
          <EmptyBlock
            icon='route'
            title={loadingConfig ? t('正在加载路由设置…') : configError || t('暂未读取到路由配置')}
          />
        )
      ) : tab === 'queue' ? (
        <RoutingQueuePanel
          queue={queue}
          loading={loadingQueue}
          search={queueSearch}
          collapsed={queueCollapsed}
          onToggleGroup={toggleQueueGroup}
        />
      ) : tab === 'parallel' ? (
        <RoutingParallelPanel refreshNonce={parallelNonce} />
      ) : (
        <RoutingErrorsPanel refreshNonce={errorsNonce} />
      )}

      <RoutingScopeSheet
        open={scopeSheetOpen}
        activeScope={activeScope}
        configuredModels={configuredModels}
        dirtyModels={dirtyModels}
        extraModels={extraModels}
        groups={groupList}
        dirtyGroups={dirtyGroups}
        onSelect={next => {
          setConfigError('')
          setActiveScope(next)
          setTab('config')
          if (next.kind === 'model') {
            const k = normalizeRoutingModel(next.model)
            if (!profileDrafts[k]) void loadWorkspaceAndGroups(k, false)
          }
        }}
        onCreateModel={() => setCreateModelOpen(true)}
        onClose={() => setScopeSheetOpen(false)}
      />

      <RoutingCreateModelSheet
        open={createModelOpen}
        workspace={globalDraft?.workspace || null}
        groups={groupList}
        busy={busy}
        onOpenExisting={model => {
          setConfigError('')
          setActiveScope({ kind: 'model', model })
          setTab('config')
          if (!profileDrafts[model]) void loadWorkspaceAndGroups(model, false)
        }}
        onCreate={handleCreateModel}
        onClose={() => setCreateModelOpen(false)}
      />

      <RoutingStickySheet
        open={stickySheetOpen}
        model={stickyModel}
        onClose={() => setStickySheetOpen(false)}
        onChanged={() => void refreshAfterMutation(stickyModel)}
      />
    </CommonScaffold>
  )
}
