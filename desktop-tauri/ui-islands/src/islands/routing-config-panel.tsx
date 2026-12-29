import * as React from 'react'
import { Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger, Empty, Label, SearchInput, Spinner, Switch, Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, confirmDialog } from '@ui'
import { t } from '../i18n'
import { displayNameOf, providerOf } from './accounts-domain'
import { RoutingDragOverlay, reorderRoute, useRoutingDrag, type RoutingDrop } from './routing-drag'
import { RoutingModelFilter, useRoutingModelFilter } from './routing-model-filter'
import { RoutingSelect } from './routing-select'
import { RoutingActions } from './routing-canvas-controls'
import { RoutingCanvasLayout, RoutingDraftFooter, RoutingRefreshError } from './routing-canvas-layout'
import { useRoutingCanvasActivity } from './routing-canvas-activity'
import { RoutingProviderCard } from './routing-provider-card'
import { RoutingPriorityDialog, RoutingPriorityRow } from './routing-priority-dialog'
import { routingAccountSections, routingCollapsedSections, useRoutingExpansion } from './routing-account-sections'
import { RouteIcon, busyPolicyLabel, stickyLabel, strategyLabel } from './routing-ui'
import { draftDirty, type RoutingEditorState } from './routing-editor-state'
import { RoutingLegacyAccountsDialog, type useRoutingAccounts } from './routing-accounts'
import { bridge, errorMessage, host, notify, type RouteAccountOrderMode, type RouteProfile, type RoutingWorkspace } from './routing-types'
import { RoutingParallelTargetDialog } from '../../../ui-shared/routing-parallel-dialog'
import {
  effectiveParallelFor,
  isTargetEnabled,
  modelTargetId,
  type ParallelOverride,
  type ParallelSettings,
} from '../../../ui-shared/routing-parallel-types'

export type RoutingConfigProps = {
  editor: RoutingEditorState; scope: string; now: number; accountControl: ReturnType<typeof useRoutingAccounts>
  onAccount(id: string): void; onSort(provider: string): void
  parallelSettings?: ParallelSettings | null; onOpenParallel?(): void
  onSaveParallel?(targetId: string, enabled: boolean, override: ParallelOverride | null): Promise<void>
  refreshToken: number; paused?: boolean; onWorkspace(workspace: RoutingWorkspace): void
}

/** 账号启停即时保存；独立路由的参与名单、策略与顺序保留草稿。 */
export function RoutingConfigPanel({ editor, scope, now, accountControl, refreshToken, paused = false, onWorkspace, onAccount, onSort, parallelSettings, onOpenParallel, onSaveParallel }: RoutingConfigProps) {
  const { setOpened, sectionOpen, setSectionOpen, search, setSearch, query, isOpen } = useRoutingExpansion()
  const [legacyDialog, setLegacyDialog] = React.useState<RoutingWorkspace['legacyGlobalParticipation']>(null)
  const [priorityOpen, setPriorityOpen] = React.useState(false)
  const [parallelDialogOpen, setParallelDialogOpen] = React.useState(false)
  const [parallelBusy, setParallelBusy] = React.useState(false)
  const [parallelError, setParallelError] = React.useState('')
  const [prefixBusy, setPrefixBusy] = React.useState(false)
  const draft = editor.draft
  const globalAccounts = !scope
  const legacy = draft?.workspace.legacyGlobalParticipation
  const globalBlocked = globalAccounts && (!draft?.workspace.globalAccountControl || Boolean(legacy))
  const modelFilter = useRoutingModelFilter(draft?.workspace, scope)
  const freshWorkspace = Boolean(draft?.workspace?.updatedAt && Date.now() - draft.workspace.updatedAt < 3000)
  const live = useRoutingCanvasActivity(Boolean(draft), modelFilter.model, {
    workspaceModel: scope, paused: paused || editor.busy || editor.loading, refreshToken, skipInitialWorkspace: freshWorkspace, onWorkspace,
  })
  const { activity } = live
  const disabled = editor.busy || editor.loading
  const mutate = React.useCallback((fn: (profile: RouteProfile, workspace: RoutingWorkspace) => void) => {
    editor.update(current => { const profile = structuredClone(current.profile); fn(profile, current.workspace); return { ...current, profile } })
  }, [editor])
  const drop = React.useCallback(({ kind, provider, id, target, after }: RoutingDrop) => mutate((profile, workspace) => {
    if (kind === 'provider' && profile.providerScope === 'all') {
      for (const item of workspace.providers) if (!profile.providers.includes(item.id)) profile.providers.push(item.id)
    }
    if (kind === 'account') {
      profile.accountOrder[provider] = [...new Set([...(profile.accountOrder[provider] || []), ...workspace.accounts.filter(account => providerOf(account) === provider).map(account => account.id)])]
    }
    reorderRoute(kind === 'provider' ? profile.providers : profile.accountOrder[provider] || [], id, target, after)
  }), [mutate])
  const drag = useRoutingDrag(!disabled && !globalBlocked && !modelFilter.loading && draft?.mode !== 'inherit' && !search.trim(), `${scope}:${modelFilter.model}:${search}`, drop)
  if (!draft) return <div className='routing-config-loading'>
    <Empty>{editor.loading ? <Spinner /> : editor.error || t('选择作用范围后配置路由')}</Empty>
  </div>
  const workspace = live.workspace && live.workspace.updatedAt >= draft.workspace.updatedAt ? live.workspace : draft.workspace
  const inherited = draft.mode === 'inherit'
  const profile = inherited ? draft.workspace.inheritedProfile || draft.profile : draft.profile
  const locked = disabled || inherited || globalBlocked
  const dirty = draftDirty(draft)
  const label = (id: string) => workspace.providers.find(item => item.id === id)?.label || id
  const allProviders = [...new Set([...profile.providers, ...workspace.providers.map(provider => provider.id)])]
  const enabledProviders = new Set(workspace.accounts.filter(account => account.enabled !== false).map(providerOf))
  const included = (id: string) => globalAccounts ? enabledProviders.has(id)
    : (profile.providerScope === 'all' || profile.providers.includes(id)) && !profile.disabledProviders.includes(id)
  const participating = allProviders.filter(included)
  const excluded = allProviders.filter(id => !included(id))
  const participants = workspace.accounts.filter(account => globalAccounts ? account.enabled !== false
    : included(providerOf(account)) && !profile.excludedAccounts.includes(account.id))
  const accountProviders = new Set(workspace.accounts.map(providerOf))
  const displayedProviders = allProviders.filter(id => accountProviders.has(id) && (!modelFilter.providers || modelFilter.providers.has(id)))
  const displayedParticipating = displayedProviders.filter(included)
  const displayedAccounts = workspace.accounts.filter(account => displayedProviders.includes(providerOf(account))
    && (!query || label(providerOf(account)).toLowerCase().includes(query) || displayNameOf(account).toLowerCase().includes(query)))
  const sections = routingAccountSections(displayedProviders, workspace.accounts, id => id, included)
  const orderingPeers = (id: string) => (Object.values(sections).find(ids => ids.includes(id)) || []).filter(included)
  const matches = (id: string) => !query || label(id).toLowerCase().includes(query)
    || workspace.accounts.some(account => providerOf(account) === id && displayNameOf(account).toLowerCase().includes(query))
  const visible = sections.active.filter(matches)
  const expandable = [...sections.active, ...routingCollapsedSections.flatMap(({ key }) => sectionOpen[key] ? sections[key] : [])].filter(matches)
  const allOpen = expandable.length > 0 && expandable.every(isOpen)
  const ensure = (next: RouteProfile, id: string) => {
    if (!next.providers.includes(id)) next.providers.push(id)
    next.accountOrder[id] = [...new Set([...(next.accountOrder[id] || []), ...workspace.accounts.filter(account => providerOf(account) === id).map(account => account.id)])]
  }
  const enableGroup = (id: string, on: boolean) => {
    void accountControl.setEnabled(workspace.accounts.filter(account => providerOf(account) === id).map(account => account.id), on, true)
  }
  const join = (id: string, on: boolean) => {
    if (globalAccounts) { enableGroup(id, on); return }
    mutate(next => {
      ensure(next, id)
      next.disabledProviders = on ? next.disabledProviders.filter(value => value !== id) : [...new Set([...next.disabledProviders, id])]
    })
  }
  const moveProvider = (id: string, direction: number) => mutate(next => {
    participating.forEach(provider => ensure(next, provider))
    const peers = orderingPeers(id), target = peers[peers.indexOf(id) + direction]
    if (target) reorderRoute(next.providers, id, target, direction > 0)
  })
  const moveAccount = (provider: string, id: string, direction: number) => mutate(next => {
    ensure(next, provider)
    const order = next.accountOrder[provider].filter(key => globalAccounts
      ? (workspace.accounts.find(account => account.id === key)?.enabled !== false) === (workspace.accounts.find(account => account.id === id)?.enabled !== false)
      : profile.excludedAccounts.includes(key) === profile.excludedAccounts.includes(id))
    const target = order[order.indexOf(id) + direction]
    if (target) reorderRoute(next.accountOrder[provider], id, target, direction > 0)
  })
  const setOrderMode = (provider: string, mode: RouteAccountOrderMode) => mutate((next, currentWorkspace) => {
    ensure(next, provider)
    next.accountOrderMode = { ...(next.accountOrderMode || {}), [provider]: mode }
    if (mode === 'manual') {
      const liveOrder = currentWorkspace.sorting?.accountOrder?.[provider] || []
      const providerAccounts = currentWorkspace.accounts.filter(account => providerOf(account) === provider).map(account => account.id)
      next.accountOrder[provider] = [...new Set([...liveOrder, ...(next.accountOrder[provider] || []), ...providerAccounts])]
    }
  })
  const removeAll = async () => {
    if (!await confirmDialog(t('只移出本路由，账号状态和其他路由不变；保存后此入口将没有可用路由。'), {
      title: t('全部移出本路由'), confirmText: t('全部移出'),
    })) return
    mutate(next => { next.providerScope = 'selected'; next.providers = allProviders; next.disabledProviders = [...allProviders] })
  }
  const save = async () => {
    if (!globalAccounts && !participants.length && !await confirmDialog(t('此入口没有参与路由的账号。保存后请求将明确失败，不会回退全局或自动恢复参与名单。'), {
      title: t('保存空路由'), confirmText: t('仍然保存'), destructive: true,
    })) return
    await editor.save()
  }
  const removeIndependent = async () => {
    if (!await confirmDialog(t('删除后这个模型会重新跟随全局配置，已保存的独立设置和当前未保存修改都会被移除。'), {
      title: t('删除独立配置'), confirmText: t('删除'), destructive: true,
    })) return
    await editor.remove()
  }
  const renderProvider = (id: string) => <RoutingProviderCard key={id} id={id} profile={profile} workspace={workspace} scope={scope} now={now}
    index={participating.indexOf(id)} first={orderingPeers(id)[0] === id} last={orderingPeers(id).at(-1) === id}
    included={included(id)} open={isOpen(id)} locked={locked} busy={editor.busy} query={query} drag={drag} activity={activity}
    onOpen={open => setOpened(current => ({ ...current, [id]: open }))} onJoin={on => join(id, on)} onMove={direction => moveProvider(id, direction)}
    onMoveAccount={(key, direction) => moveAccount(id, key, direction)} onToggleAccount={key => {
      if (globalAccounts) {
        const account = workspace.accounts.find(account => account.id === key)
        if (account) void accountControl.setEnabled([key], account.enabled === false)
        return
      }
      mutate(next => { next.excludedAccounts = next.excludedAccounts.includes(key) ? next.excludedAccounts.filter(value => value !== key) : [...next.excludedAccounts, key] })
    }} onOrderMode={scope && workspace.customized ? mode => setOrderMode(id, mode) : undefined}
    onAccount={onAccount} onSort={() => onSort(id)} onEnableGroup={globalAccounts ? on => enableGroup(id, on) : undefined} />
  const groups = <section className='routing-groups-column'>
    <div className='routing-column-head'><RouteIcon name='accounts' size={14} /><b>{t('账号组')}</b><span>{globalAccounts
      ? t('{n} 个账号启用', { n: displayedAccounts.filter(account => account.enabled !== false).length })
      : t('{n} 项参与', { n: displayedParticipating.length })}</span>
      <div className='right'><Button variant='ghost' size='sm' disabled={!expandable.length || Boolean(query)} onClick={() => setOpened(current => ({ ...current, ...Object.fromEntries(expandable.map(id => [id, !allOpen])) }))}>
        {allOpen ? t('折叠全部') : t('展开全部')}</Button>
        <RoutingActions label={globalAccounts ? t('账号启停操作') : t('路由参与操作')} actions={globalAccounts ? [
          { label: t('启用当前列表账号'), disabled: locked || !displayedAccounts.some(account => account.enabled === false),
            onClick: () => void accountControl.setEnabled(displayedAccounts.map(account => account.id), true, true) },
          { label: t('禁用当前列表账号'), disabled: locked || !displayedAccounts.some(account => account.enabled !== false),
            onClick: () => void accountControl.setEnabled(displayedAccounts.map(account => account.id), false, true) },
        ] : [{ label: t('全部移出'), disabled: locked || !participating.length, onClick: () => void removeAll() }]} />
      </div>
    </div>
    <SearchInput
      className='routing-config-search'
      value={search}
      placeholder={t('搜索提供商或账号')}
      aria-label={t('搜索提供商或账号')}
      onValueChange={setSearch}
    />
    <p className='routing-groups-hint'>{t('拖动把手或按 Alt + 方向键调整顺序，更多操作在右侧菜单。')}</p>
    <RoutingRefreshError error={live.error} onRetry={live.refresh} />
    <div className='routing-config-listcol' data-route-scroll aria-busy={modelFilter.loading}>
      {modelFilter.loading ? <Empty><Spinner />{t('加载中…')}</Empty> : modelFilter.error ? <Empty>
        <p className='routing-config-error' role='alert'>{modelFilter.error}</p><Button variant='outline' size='sm' onClick={modelFilter.retry}>{t('重试')}</Button>
      </Empty> : <>
        <div className='routing-config-participants' data-route-list>{visible.map(renderProvider)}</div>
        {!globalAccounts && !participating.length && displayedProviders.length ? <Empty>{t('此入口没有参与路由的提供商，保存后请求将明确失败。')}</Empty> : null}
        {routingCollapsedSections.map(({ key, label }) => {
          const ids = sections[key].filter(matches)
          return ids.length ? <Collapsible key={key} open={Boolean(sectionOpen[key]) || Boolean(query)}
            onOpenChange={open => setSectionOpen(current => ({ ...current, [key]: open }))} className='routing-config-excluded'>
            <CollapsibleTrigger className='routing-excluded-trigger'><RouteIcon name='chevronDown' size={13} />{label} · {ids.length}</CollapsibleTrigger>
            <CollapsibleContent data-route-list>{ids.map(renderProvider)}</CollapsibleContent>
          </Collapsible> : null
        })}
        {query && displayedProviders.length && !displayedProviders.some(matches) ? <Empty>{t('没有匹配的提供商或账号')}</Empty> : null}
        {!displayedProviders.length ? <Empty><span>{modelFilter.model ? t('当前模型没有对应的账号，请先添加账号或检查模型绑定。') : t('还没有账号，先在账号页添加；有账号的提供商才会出现在这里')}</span>
          <Button variant='link' onClick={() => host().wbApp?.showPage('accounts')}>{t('去账号页添加')}</Button></Empty> : null}
      </>}
    </div>
  </section>
  return <>
    <RoutingCanvasLayout title={scope ? t('模型路由') : t('全局默认')} groups={groups} globalAccounts={globalAccounts}
      note={scope ? t('仅影响此路由的后续请求') : t('账号启停与账号页同步，立即影响所有路由；策略与排序需保存。')}>
      <div className='routing-config-card' data-route-source data-route-running={activity.running > 0 ? '' : undefined}>
        <div className='routing-config-card-scroll'>
          <header className='routing-config-head'><div><span className='routing-config-eyebrow'>{inherited ? t('继承全局') : scope ? t('独立配置') : t('默认规则')}</span><h2>{scope || t('全局默认')}</h2></div>
            {scope && workspace.customized ? <Button variant='ghost' size='sm' className='routing-delete-action' disabled={disabled}
              title={t('删除独立配置')} onClick={() => void removeIndependent()}>
              <RouteIcon name='trash' size={14} />{t('删除')}
            </Button> : null}
          </header>
          {globalAccounts && !workspace.globalAccountControl ? <div className='routing-inherited-note' role='alert'>{t('当前网关尚不支持全局账号启停，请更新网关后重新读取。')}</div> : null}
          {globalAccounts && legacy ? <div className='routing-inherited-note'><p>{t('检测到旧版全局参与设置，请先确认转换，再管理账号启停。')}</p>
            <Button variant='outline' disabled={disabled} onClick={() => setLegacyDialog(legacy)}>{t('转换旧版设置')}</Button></div> : null}
          {inherited ? <div className='routing-inherited-note'><p>{t('没有独立配置的模型沿用全局路由。')}</p><Button variant='outline' disabled={disabled} onClick={() => void editor.create(scope)}>{t('创建独立配置')}</Button></div> : null}
          <div className='routing-config-rules'>
            <div className='routing-rule-field'><Label>{t('路由策略')}</Label><RoutingSelect label={t('路由策略')} value={profile.strategy || '__inherit'} disabled={locked}
              options={[...(scope ? [['__inherit', t('继承全局：{value}', { value: strategyLabel(workspace.globalSettings?.routingStrategy) })] as [string, string]] : []),
                ['order', t('顺序优先')], ['rotate', t('负载均衡')], ['provider', t('家内轮询')]]}
              onChange={value => mutate(next => { next.strategy = value === '__inherit' ? undefined : value })} /></div>
            <div className='routing-rule-field'><Label>{t('会话粘滞')}</Label><RoutingSelect label={t('会话粘滞')} value={profile.sticky || '__inherit'} disabled={locked}
              options={[...(scope ? [['__inherit', t('继承全局：{value}', { value: stickyLabel(workspace.globalSettings?.routingSticky) })] as [string, string]] : []),
                ['auto', t('自动')], ['session', t('会话内')], ['turn', t('每轮')], ['off', t('已停用')]]}
              onChange={value => mutate(next => { next.sticky = value === '__inherit' ? undefined : value })} /></div>
            <div className='routing-rule-field routing-rule-wide'><Label>{t('主力满载')}</Label><RoutingSelect label={t('主力满载')} value={profile.busyPolicy || '__inherit'} disabled={locked}
              options={[...(scope ? [['__inherit', t('继承全局：{value}', { value: busyPolicyLabel(workspace.globalSettings?.routingBusyPolicy) })] as [string, string]] : []),
                ['switch', t('立即切换空闲')], ['queue_primary', t('优先主力排队')]]}
              onChange={value => mutate(next => { next.busyPolicy = value === '__inherit' ? undefined : value })} /></div>
            {!globalAccounts ? <div className='routing-rule-field routing-rule-wide'><Label>{t('参与方式')}</Label><RoutingSelect label={t('参与方式')} value={profile.providerScope || 'all'} disabled={locked}
              options={[['all', t('全部自动参与')], ['selected', t('仅加入的参与')]]} onChange={value => mutate(next => {
                next.providerScope = value === 'all' ? 'all' : 'selected'; next.providers = allProviders; next.disabledProviders = excluded
              })} /></div> : null}
          </div>
          {(() => {
            const effectiveBusy = profile.busyPolicy || workspace.globalSettings?.routingBusyPolicy || workspace.settings.routingBusyPolicy || 'switch'
            const effectiveStrategy = profile.strategy || workspace.globalSettings?.routingStrategy || workspace.settings.routingStrategy || 'order'
            if (effectiveBusy !== 'queue_primary') return null
            return <p className='routing-config-note'>{effectiveStrategy === 'rotate'
              ? t('当前为负载均衡，优先主力排队仅在顺序优先或家内轮询下生效。')
              : t('主力并发或速率满载时先按到达顺序排队，队满、超时或故障时再切换备用。')}</p>
          })()}
          {!globalAccounts ? <p className='routing-config-note'>{profile.providerScope === 'all' ? t('新增提供商自动参与；移出本路由的不会自动加回。') : t('只有加入的提供商参与，新增提供商需要手动加入。')}</p> : null}
          {!scope ? <RoutingModelFilter value={modelFilter.model} models={workspace.models} lastUsed={workspace.modelLastUsed} disabled={disabled} onChange={modelFilter.setModel} /> : null}
          <RoutingPriorityRow
            priority={profile.priority}
            globalPriority={scope ? (workspace.globalSettings?.routingPriority || 'sticky') : undefined}
            sticky={profile.sticky || workspace.globalSettings?.routingSticky || workspace.settings.routingSticky}
            disabled={locked}
            onOpen={() => setPriorityOpen(true)}
          />
          {globalAccounts ? <TooltipProvider delay={180}><div className='routing-protection-summary routing-prefix-row'>
            <RouteIcon name='plugins' size={14} />
            <span className='routing-prefix-label'>{t('供应商后缀模型名')}</span>
            <Tooltip>
              <TooltipTrigger render={<button type='button' className='routing-help-trigger' aria-label={t('供应商后缀模型名')} />}>
                <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
                  <circle cx='12' cy='12' r='9' />
                  <path d='M9.5 9.2a2.5 2.5 0 0 1 4.8.8c0 1.6-2.3 2-2.3 3.2' />
                  <path d='M12 16.7h.01' />
                </svg>
              </TooltipTrigger>
              <TooltipContent variant='plain' side='top' sideOffset={6}>
                <p className='routing-prefix-tip'>{t('开启后，模型列表会额外输出「模型名/供应商名」格式并按模型名排序，用于按供应商定向调用（原有不带后缀的模型名仍保留，并兼容旧的「供应商名/模型名」调用）。')}</p>
              </TooltipContent>
            </Tooltip>
            <Switch
              className='routing-prefix-switch'
              checked={Boolean(workspace.settings.providerPrefixedModels)}
              disabled={editor.busy || prefixBusy}
              aria-label={t('供应商后缀模型名')}
              onCheckedChange={async checked => {
                setPrefixBusy(true)
                try {
                  const updated = await bridge().setRoutingConfig({ providerPrefixedModels: checked })
                  onWorkspace({
                    ...workspace,
                    settings: { ...workspace.settings, ...updated },
                    globalSettings: workspace.globalSettings ? { ...workspace.globalSettings, ...updated } : workspace.globalSettings,
                  })
                  live.refresh()
                } catch (error) {
                  notify(errorMessage(error), 'error')
                } finally {
                  setPrefixBusy(false)
                }
              }}
            />
          </div></TooltipProvider> : null}
          {parallelSettings ? (() => {
            const targetId = scope ? modelTargetId(scope) : ''
            const eff = targetId ? effectiveParallelFor(parallelSettings, targetId) : null
            const listed = targetId ? isTargetEnabled(parallelSettings, targetId) : false
            const summaryText = globalAccounts
              ? parallelSettings.enabled
                ? t('已开启 · {n} 个模型启用', { n: parallelSettings.enabledTargets.length })
                : t('未开启')
              : eff?.enabled
                ? t('{n} 路并发 · 补位 {m}{mode}', { n: eff.concurrency, m: eff.refillAttempts, mode: eff.isOverride ? t(' · 单独配置') : '' })
                : listed && !parallelSettings.enabled
                  ? t('已勾选 · 待开启总开关')
                  : t('未开启')
            return <div className='routing-protection-summary'><RouteIcon name='parallel' size={14} /><span>{t('并发请求')}</span>
              <Badge variant={eff?.enabled ? 'brand' : 'ghost'} shape='tag'>{summaryText}</Badge>
              <Button variant='link' size='sm' disabled={editor.busy} onClick={() => {
                if (globalAccounts || !onSaveParallel) { onOpenParallel?.(); return }
                setParallelError(''); setParallelDialogOpen(true)
              }}>{globalAccounts ? t('管理') : t('配置')}</Button>
            </div>
          })() : null}
        </div>
        <RoutingDraftFooter dirty={dirty} inherited={inherited} busy={editor.busy} disabled={disabled || globalBlocked}
          error={[editor.error, globalAccounts && accountControl.error].filter(Boolean).join('；')} onDiscard={editor.discard} onSave={() => void save()} />
      </div>
    </RoutingCanvasLayout>
    <RoutingDragOverlay state={drag.state} />
    {parallelDialogOpen && scope && parallelSettings && onSaveParallel ? <RoutingParallelTargetDialog
      target={{ id: modelTargetId(scope), kind: 'model', label: scope, providerCount: participating.length, accountCount: participants.length }}
      settings={parallelSettings}
      busy={parallelBusy}
      error={parallelError}
      t={t}
      onOpenOverview={onOpenParallel ? () => { setParallelDialogOpen(false); onOpenParallel() } : undefined}
      onClose={() => { if (!parallelBusy) setParallelDialogOpen(false) }}
      onSave={async (enabled, override) => {
        setParallelBusy(true); setParallelError('')
        try {
          await onSaveParallel(modelTargetId(scope), enabled, override)
          setParallelDialogOpen(false)
        } catch (err) {
          setParallelError(errorMessage(err))
        } finally {
          setParallelBusy(false)
        }
      }}
    /> : null}
    {priorityOpen ? <RoutingPriorityDialog
      title={scope || t('全局默认')}
      value={profile.priority}
      globalValue={scope ? (workspace.globalSettings?.routingPriority || 'sticky') : undefined}
      sticky={profile.sticky || workspace.globalSettings?.routingSticky || workspace.settings.routingSticky}
      onChange={next => mutate(target => { target.priority = next })}
      onClose={() => setPriorityOpen(false)}
    /> : null}
    {legacyDialog ? <RoutingLegacyAccountsDialog legacy={legacyDialog} busy={accountControl.busy} error={accountControl.error}
      onClose={() => setLegacyDialog(null)} onConfirm={() => { void accountControl.convert(legacyDialog.revision).then(done => { if (done) setLegacyDialog(null) }) }} /> : null}
  </>
}
