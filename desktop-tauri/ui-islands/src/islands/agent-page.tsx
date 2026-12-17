import * as React from 'react'
import { createRoot } from 'react-dom/client'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import '../styles/agent-redesign.css'
import { Alert, Button, Card, Collapsible, CollapsibleContent, CollapsibleTrigger, Empty, EmptyDescription, EmptyTitle, NavItem, NavList, SearchInput, SegmentedControl, Sidebar, Skeleton, Spinner, StatusDot, cn } from '@ui'
import { t } from '../i18n'
import { clearFilters, counts, getAgentStore, isLocalTarget, isRemoteDesktop, loadPanel, selectClient, selectedClient, setAgentScope, setFilter, setQuery, subscribeAgentStore, visibleClients, type AgentScope, type LoadOptions } from './agent-state'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from './desktop-connection'
import { blankProfile, detectionLabel } from './agent-model'
import { ProfileEditor } from './agent-editor'
import { LocalDirectDockItem, LocalDirectPanel, useLocalDirect, type LocalDirectScope } from './agent-local-direct-card'
import { PathDialog } from './agent-path-dialog'
import { ApplyDialog } from './agent-preview'
import { ProfileDialog } from './agent-profile-dialog'
import { CodexContextDialog } from './agent-codex-context-dialog'
import { AgentActions, AgentIcon } from './agent-actions'
import { dshTargetLabel } from './agent-dsh'
import type { AgentClient, AgentOperation, AgentProfile } from './agent-types'
import { AgentResourcesPanel } from '../../../ui-shared/agent-resources-panel'
import type { ResourceKind } from '../../../ui-shared/agent-resources'
import { callJson, toast } from './assistant-state'

function ClientAvatar({client,size = 'md'}:{client:AgentClient;size?:'md'|'lg'}) {
  const [broken,setBroken] = React.useState(false)
  const icon = Boolean(client.icon)&&!broken
  return <span className={cn('agent-avatar',size==='lg'&&'is-lg',icon&&'has-icon',icon&&client.iconFull&&'is-full')}
    style={{'--av-h':String(client.hue)} as React.CSSProperties} aria-hidden='true'>
    {icon?<img src={client.icon} alt='' loading='lazy' onError={()=>setBroken(true)}/>:client.letter}
  </span>
}

function formatDetectedTime(detectedAt: number): string {
  if (!detectedAt) return ''
  try {
    return new Date(detectedAt).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

export function AgentPage() {
  const store = React.useSyncExternalStore(subscribeAgentStore,getAgentStore,getAgentStore)
  const [tab, setTab] = React.useState<string>('config')
  const [directSelected, setDirectSelected] = React.useState(false)
  const [editorTarget, setEditorTarget] = React.useState<{ clientId: string; profile: AgentProfile; creating: boolean } | null>(null)
  React.useEffect(() => {
    setEditorTarget(null)
  }, [store.scope])
  const localDirect = useLocalDirect()
  React.useEffect(() => {
    currentOpenLocalDirect = (scope?: LocalDirectScope) => {
      if (scope) localDirect.setScope(scope)
      setDirectSelected(true)
      void localDirect.refresh(scope)
    }
    currentRefreshLocalDirect = localDirect.refresh
    if (pendingOpenLocalDirect) {
      const pending = pendingOpenLocalDirect
      pendingOpenLocalDirect = null
      currentOpenLocalDirect(pending === 'default' ? undefined : pending)
    }
    return () => {
      currentOpenLocalDirect = null
      currentRefreshLocalDirect = null
    }
  }, [localDirect.refresh, localDirect.setScope])
  const client = selectedClient()
  const list = visibleClients(store)
  const stats = counts(store)
  const detected = list.filter(item=>item.detected)
  const missing = list.filter(item=>!item.detected)
  const initialLoading = store.loading && store.clients.length === 0
  const isDetecting = store.loading || store.refreshing
  const detectedTime = formatDetectedTime(store.detectedAt)
  const statusHint = store.refreshing && !initialLoading
    ? t('后台更新中…')
    : detectedTime
      ? t('上次检测 {time}', { time: detectedTime })
      : ''
  const remoteTarget = desktopRemoteTarget()
  const remoteMode = isRemoteDesktop()
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const isClientScope = remoteMode && store.scope === 'client'
  const remoteScopeLabel = remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')
  const showDirectPanel = directSelected && Boolean(localDirect.status)
  const editingClient = editorTarget
    ? store.clients.find(item => item.id === editorTarget.clientId) ?? null
    : null

  if (editorTarget && editingClient) {
    return (
      <ProfileDialog
        key={`${store.scope}:${editingClient.id}:${editorTarget.creating ? 'new' : editorTarget.profile.id}`}
        client={editingClient}
        profile={editorTarget.profile}
        creating={editorTarget.creating}
        onClose={() => setEditorTarget(null)}
      />
    )
  }

  return <>
    {remoteMode ? <div className='mb-3 flex shrink-0 flex-wrap items-center gap-3'>
      <SegmentedControl<AgentScope>
        aria-label={t('配置目标机器')}
        value={store.scope}
        disabled={Boolean(store.busy)}
        onValueChange={next => {
          setAgentScope(next)
          if (showDirectPanel) localDirect.setScope(next)
        }}
        options={[
          { value: 'client', label: t('当前电脑') },
          { value: 'server', label: remoteScopeLabel },
        ]}
      />
      <span className='text-xs text-subtle'>
        {isClientScope
          ? t('检测并配置当前电脑上的客户端，接入远程服务器「{name}」', { name: remoteServerName || t('远程服务器') })
          : t('检测并配置远程服务器「{name}」本机上的客户端', { name: remoteServerName || t('远程服务器') })}
      </span>
    </div> : null}
    <Card render={<section/>} className='panel agent-panel'>
    <div className='toolbar agent-toolbar'>
      <SearchInput
        className='agent-search'
        placeholder={t('搜索客户端 / 配置文件…')}
        aria-label={t('搜索客户端')}
        value={store.query}
        onValueChange={setQuery}
      />
      <SegmentedControl value={store.filter} onValueChange={setFilter} aria-label={t('按状态筛选')} options={[
        {value:'all',label:t('全部'),count:initialLoading?undefined:stats.all},
        {value:'via',label:t('接入本网关'),count:initialLoading?undefined:stats.via},
        {value:'direct',label:t('未接入'),count:initialLoading?undefined:stats.direct},
        {value:'missing',label:t('未检测到'),count:initialLoading?undefined:stats.missing},
      ]}/>
      <div className='agent-toolbar-right'>
        {statusHint && <span className='agent-toolbar-hint'>{statusHint}</span>}
        <Button variant='outline' size='sm' disabled={isDetecting || Boolean(store.busy)} onClick={() => void loadPanel({ force: true })}>
          {isDetecting ? <Spinner className='size-3.5' /> : <AgentIcon name='refresh' />}
          {isDetecting ? t('正在检测…') : t('重新检测')}
        </Button>
      </div>
    </div>
    {store.error && <Alert variant='destructive' className='mx-4 mt-3 flex flex-wrap items-center justify-between gap-3'>
      <span className='min-w-0 flex-1'>{store.error}</span>
      <Button variant='outline' size='sm' disabled={isDetecting || Boolean(store.busy)} onClick={() => void loadPanel({ force: true })}>{t('重新检测')}</Button>
    </Alert>}
    <div className='agent-body'>
      <Sidebar className='agent-rail p-0 gap-0' aria-label={t('客户端清单')}><NavList className='agent-rail-scroll'>
        {initialLoading ? Array.from({ length: 8 }, (_, index) => (
          <div key={index} className='agent-skeleton-row' aria-hidden='true'>
            <Skeleton className='size-7 shrink-0 rounded-[7px]' />
            <div className='flex min-w-0 flex-1 flex-col gap-1.5'>
              <Skeleton className='h-3 w-24' />
              <Skeleton className='h-2.5 w-32' />
            </div>
            <Skeleton className='size-2 shrink-0 rounded-full' />
          </div>
        )) : <>
          {detected.length>0&&<><div className='agent-rail-label'>{t('已检测到')}（{detected.length}）</div>{detected.map(item=><ClientRow key={item.id} client={item} active={!showDirectPanel && item.id===store.selected} onPick={() => { setDirectSelected(false); selectClient(item.id) }} />)}</>}
          {missing.length>0&&<><div className='agent-rail-label'>{t('未检测到')}（{missing.length}）</div>{missing.map(item=><ClientRow key={item.id} client={item} active={!showDirectPanel && item.id===store.selected} onPick={() => { setDirectSelected(false); selectClient(item.id) }} />)}</>}
          {!list.length&&<Empty>
            <span>{t('没有匹配的客户端')}</span>
            {(store.query || store.filter !== 'all') && <Button variant='outline' size='sm' onClick={clearFilters}>{t('清除筛选')}</Button>}
          </Empty>}
        </>}
      </NavList>
      {localDirect.dockStatus ? <LocalDirectDockItem status={localDirect.dockStatus} active={showDirectPanel} onSelect={() => setDirectSelected(true)} /> : null}
      </Sidebar>
      <div className='agent-detail'>
        {showDirectPanel ? <LocalDirectPanel controller={localDirect} />
        : initialLoading ? <div className='agent-detail-center'>
          <Spinner className='size-6 text-primary' />
          <p className='text-sm text-subtle'>{remoteMode && store.scope === 'server' ? t('正在检测远程服务器客户端与配置文件…') : t('正在检测本机客户端与配置文件…')}</p>
        </div> : store.clients.length > 0 && !list.length ? <Empty className='agent-detail-center'>
          <EmptyTitle>{t('没有找到匹配的客户端')}</EmptyTitle>
          <EmptyDescription>{t('试试调整搜索关键词，或切换到其他筛选分类')}</EmptyDescription>
          <Button variant='outline' size='sm' onClick={clearFilters}>{t('清除筛选')}</Button>
        </Empty> : client ? <ClientDetail key={`${store.scope}:${client.id}`} client={client} tab={tab} onTabChange={setTab} onOpenEditor={(profile, creating) => setEditorTarget({ clientId: client.id, profile, creating })} /> : <Empty className='agent-detail-center'>
          <EmptyTitle>{t('暂无客户端数据')}</EmptyTitle>
          <Button variant='outline' size='sm' disabled={isDetecting || Boolean(store.busy)} onClick={() => void loadPanel({ force: true })}>{t('重新检测')}</Button>
        </Empty>}
      </div>
    </div>
  </Card>
  </>
}

function ClientRow({client,active,onPick}:{client:AgentClient;active:boolean;onPick:()=>void}) {
  const live = client.configurations.find(profile => profile.status === 'active' || profile.status === 'enabled')
  const dotVariant = client.readError
    ? 'destructive'
    : client.applied.pendingRecovery
      ? 'warning'
      : client.viaGateway
        ? 'success'
        : 'muted'
  const subtitle = client.readError
    ? t('读取配置失败')
    : client.applied.pendingRecovery
      ? t('上次应用待恢复')
      : live
        ? (client.viaGateway ? `${live.name} · ${t('接入中')}` : live.name)
        : client.configurations.length > 0
          ? t('尚未启用配置')
          : detectionLabel(client)
  return <NavItem active={active} icon={<ClientAvatar client={client}/>} trailing={<StatusDot variant={dotVariant} className={cn(active && 'agent-status-active')}/>}
    className={cn('agent-client',active&&'is-active',!client.detected&&'is-missing')} onClick={onPick}>
    <span className='agent-client-main'><span className='agent-client-name'>{client.name}{client.version&&<span className='agent-client-ver'>{client.version}</span>}</span>
      <span className='agent-client-sub'>{subtitle}</span></span>
  </NavItem>
}

function ClientDetail({client, tab, onTabChange, onOpenEditor}:{client:AgentClient; tab:string; onTabChange:(next:string)=>void; onOpenEditor:(profile:AgentProfile, creating:boolean)=>void}) {
  const store = React.useSyncExternalStore(subscribeAgentStore,getAgentStore,getAgentStore)
  const [pathOpen,setPathOpen] = React.useState(false)
  const [restore,setRestore] = React.useState<AgentOperation|null>(null)
  const [detailsOpen, setDetailsOpen] = React.useState(false)
  const [dismissedConflicts, setDismissedConflicts] = React.useState<string[]>([])
  const [dismissedCodexContext, setDismissedCodexContext] = React.useState(false)
  const [codexContextDialog, setCodexContextDialog] = React.useState<'edit' | 'remove' | null>(null)
  React.useEffect(() => {
    setCodexContextDialog(null)
    setDismissedCodexContext(false)
  }, [client.id, store.scope])
  const dshTarget = client.configTargets?.find(target => target.path === (client.pathOverride || client.configPath)) || client.configTargets?.[0]
  const busy = Boolean(store.busy)
  const localTarget = isLocalTarget(store.scope)
  const remoteMode = isRemoteDesktop()
  const isClientLocal = remoteMode && store.scope === 'client'
  const addReason = client.readError || client.storeError || (!client.writable ? client.supportNote : '')
  const add = () => {
    onTabChange('config')
    onOpenEditor({ ...blankProfile(client, store.gateway), name: client.supportsGateway ? 'Agent2API' : '', gatewayKeyId: store.gatewayKeys[0]?.id || '' }, true)
  }
  return <>
    <div className='agent-dhead'><ClientAvatar client={client} size='lg'/><div className='agent-dtitle'><h3>{client.name}</h3>
      <div className='agent-meta'><span>{client.vendor}</span>{client.version ? <span>{client.version}</span> : client.id === 'dsh' ? <span>{t('版本未识别')}</span> : null}
        {!client.writable && <span>{detectionLabel(client)}</span>}
        {dshTarget && <span>{client.id === 'dsh' ? dshTargetLabel(dshTarget.profile, dshTarget.label) : dshTarget.label}</span>}</div></div>
      <div className='agent-dhead-actions'>
        <Button size='sm' variant='default' disabled={busy || Boolean(addReason)} title={addReason || undefined} onClick={add}><AgentIcon name='plus' />{t('新增配置')}</Button>
        <AgentActions label={t('客户端选项')} disabled={busy} actions={[
          { label: t('重新检测'), onClick: () => void loadPanel({ force: true }) },
          { label: (client.id === 'dsh' || Boolean(client.configTargets?.length)) ? t('选择配置目标') : t('指定配置路径'), onClick: () => setPathOpen(true) },
          ...(client.id === 'codex' && client.writable ? [{ label: t('全局上下文与压缩设置'), onClick: () => setCodexContextDialog('edit') }] : []),
          ...(client.applied.canUndo ? [{ label: t('撤销上次应用'), onClick: () => setRestore('restore') }] : []),
          ...(client.applied.canDisconnect ? [{ label: t('解除接入本网关'), onClick: () => setRestore('disconnect') }] : []),
        ]} /></div></div>
    <SegmentedControl className='mt-3' value={tab} onValueChange={onTabChange} aria-label={t('客户端管理分类')} options={[
      { value: 'config', label: t('模型配置') }, { value: 'prompt', label: t('提示词') }, { value: 'skills', label: 'Skill' }, { value: 'mcp', label: 'MCP' },
    ]} />
    {tab !== 'config' ? <>
      {!localTarget && <p className='agent-machine-note'>{remoteMode ? t('操作目标：远程服务器') : t('操作目标：网关所在机器')}{store.hostName?` · ${store.hostName}`:''}</p>}
      <AgentResourcesPanel key={`${store.scope}:${tab}:${client.pathOverride}:${client.configPath}`} clientId={client.id} kind={tab as ResourceKind} capabilities={client.resources}
        request={callJson} t={t} notify={(text, bad) => toast(text, bad ? 'err' : 'ok')} clientLocal={isClientLocal} />
    </> : <>
      {!client.detected && <p className='agent-detection-hint'>{t('未找到客户端程序或配置文件')}{client.writable ? ` · ${t('可先新增配置，安装后再使用')}` : ''}</p>}
      {!client.writable && !client.readError && <Alert variant='warning' className='mt-4'>{client.supportNote}</Alert>}
      {client.id === 'codex' && client.codexContext?.hasOverride && !dismissedCodexContext ? (
        <Alert variant='warning' className='mt-4'>
          <div className='agent-codex-ctx-alert'>
            <div className='min-w-0 flex-1'>
              <div className='text-xs font-medium leading-relaxed'>
                {t('检测到 Codex 存在全局上下文或压缩上限设置，会覆盖下方多模型目录的逐模型配置。')}
              </div>
              <div className='agent-codex-ctx-tags'>
                {client.codexContext.hasContextWindow ? (
                  <span className='agent-codex-ctx-pill'>
                    model_context_window = {client.codexContext.modelContextWindow !== null ? client.codexContext.modelContextWindow.toLocaleString('en-US') : t('已设置')}
                  </span>
                ) : null}
                {client.codexContext.hasAutoCompactTokenLimit ? (
                  <span className='agent-codex-ctx-pill'>
                    model_auto_compact_token_limit = {client.codexContext.modelAutoCompactTokenLimit !== null ? client.codexContext.modelAutoCompactTokenLimit.toLocaleString('en-US') : t('已设置')}
                  </span>
                ) : null}
                {client.codexContext.profile ? (
                  <span className='agent-codex-ctx-pill'>profile: {client.codexContext.profile}</span>
                ) : null}
              </div>
            </div>
            <div className='agent-codex-ctx-actions'>
              {client.writable ? (
                <>
                  <Button variant='default' size='xs' disabled={busy} onClick={() => setCodexContextDialog('remove')}>
                    {t('一键移除全局覆盖')}
                  </Button>
                  <Button variant='outline' size='xs' disabled={busy} onClick={() => setCodexContextDialog('edit')}>
                    {t('调整设置')}
                  </Button>
                </>
              ) : null}
              <Button variant='ghost' size='xs' onClick={() => setDismissedCodexContext(true)}>
                {t('知道了')}
              </Button>
            </div>
          </div>
        </Alert>
      ) : null}
      {(client.conflicts || [])
        .filter(msg => !dismissedConflicts.includes(msg))
        .filter(msg => !(client.id === 'codex' && client.codexContext?.hasOverride && msg.includes('全局上下文')))
        .map((msg, index) => (
          <Alert key={index} variant='warning' className='mt-4 flex flex-wrap items-center justify-between gap-3'>
            <span className='min-w-0 flex-1 text-xs leading-relaxed'>{msg}</span>
            <Button variant='ghost' size='xs' className='shrink-0' onClick={() => setDismissedConflicts(prev => [...prev, msg])}>
              {t('知道了')}
            </Button>
          </Alert>
        ))}
      <ProfileEditor client={client} onAdd={add} onEdit={profile => onOpenEditor(profile, false)} onOpenPath={() => setPathOpen(true)} />
      {client.applied.error && <Alert variant='warning' className='mt-4'>{client.applied.error}</Alert>}
      {client.applied.pendingRecovery && <Alert variant='warning' className='mt-4 flex flex-wrap items-center justify-between gap-3'><span>{t('上次应用未完整结束，请先查看恢复预览。')}</span>
        <Button variant='outline' size='sm' disabled={busy} onClick={() => setRestore('restore')}>{t('撤销上次应用')}</Button></Alert>}
      <Collapsible className='agent-client-details' open={detailsOpen} onOpenChange={setDetailsOpen}>
        <CollapsibleTrigger render={<Button variant='ghost' size='sm' />}><span className={cn('agent-chevron', detailsOpen && 'is-open')}><AgentIcon name='chevron' /></span>{t('配置位置与说明')}</CollapsibleTrigger>
        <CollapsibleContent>
          {!localTarget && <p className='agent-machine-note'>{remoteMode ? t('操作目标：远程服务器') : t('操作目标：网关所在机器')}{store.hostName?` · ${store.hostName}`:''}</p>}
          {isClientLocal && <p className='agent-machine-note'>{t('操作目标：当前电脑')}{store.hostName?` · ${store.hostName}`:''}</p>}
          <code className='agent-resolved-path'>{client.resolvedPath}</code>
          {client.evidence.length > 0 && <ul className='agent-evidence'>{client.evidence.map((evidence, index) => <li key={index}>{evidence}</li>)}</ul>}
          <p className='agent-details-note'>{client.supportNote}</p>
          <p className='agent-details-note'>{t('状态来自配置文件，已打开的会话可能需要重新加载')}</p>
          {client.applied.modifiedExternally && <p className='agent-details-note text-warning'>{t('客户端文件已有外部修改，自动恢复会拒绝覆盖。')}</p>}
        </CollapsibleContent>
      </Collapsible>
    </>}
    {pathOpen&&<PathDialog client={client} onClose={()=>setPathOpen(false)}/>}
    {restore&&<ApplyDialog client={client} operation={restore} onClose={()=>setRestore(null)}/>}
    {codexContextDialog&&<CodexContextDialog client={client} initialAction={codexContextDialog} onClose={()=>setCodexContextDialog(null)}/>}
  </>
}

export default AgentPage

const PAGE_SELECTOR = '.page[data-page="agent"]'
let mounted = false
let currentOpenLocalDirect: ((scope?: LocalDirectScope) => void) | null = null
let pendingOpenLocalDirect: LocalDirectScope | 'default' | null = null
let currentRefreshLocalDirect: (() => Promise<void>) | null = null
function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  mounted = true; section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='AgentPage'>
      <AgentPage />
    </IslandErrorBoundary>,
  )
}
mountOnPage('agent', PAGE_SELECTOR, mount)
declare global {
  interface Window {
    wbAgentPanel?: {
      load: (optionsOrSilent?: boolean | LoadOptions) => Promise<void>
      openLocalDirect?: (scope?: LocalDirectScope) => void
      refreshLocalDirect?: () => Promise<void>
    }
  }
}
window.wbAgentPanel = {
  load: loadPanel,
  openLocalDirect: (scope?: LocalDirectScope) => {
    if (currentOpenLocalDirect) currentOpenLocalDirect(scope)
    else pendingOpenLocalDirect = scope ?? 'default'
  },
  refreshLocalDirect: async () => { await currentRefreshLocalDirect?.() },
}
