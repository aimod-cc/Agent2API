import * as React from 'react'
import { Alert, Badge, Button, Empty, EmptyDescription, EmptyTitle, Input, NavItem, SegmentedControl, Spinner, StatusDot, Switch, cn } from '@ui'
import { t } from '../i18n'
import { AgentIcon } from './agent-actions'
import { errorMessage, isDesktopEnvironment, toast } from './agent-state'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from './desktop-connection'
import { useGatewayBase } from './port-panel'
import { LocalDirectPathDialog, type LocalDirectAgentStatus } from './agent-local-direct-dialog'
import { notifyClientDeviceRenamed } from './requests/local-direct-device'
import { resolveInstalledSourceMeta } from '../../../ui-shared/plugins-store'

export type LocalDirectScope = 'client' | 'server'

export type LocalDirectStatusPayload = {
  scope?: LocalDirectScope
  deviceId?: string
  deviceName?: string
  serverName?: string
  serverSupported?: boolean
  enabled: boolean
  pollIntervalSecs: number
  syncing: boolean
  lastSyncAt: number | null
  lastInserted: number
  lastDedupedExisting: number
  lastDedupedGateway: number
  lastError: string | null
  agents: LocalDirectAgentStatus[]
}

export type LocalDirectController = {
  remoteMode: boolean
  remoteServerName: string
  scope: LocalDirectScope
  setScope: (next: LocalDirectScope) => void
  status: LocalDirectStatusPayload | null
  dockStatus: LocalDirectStatusPayload | null
  busy: boolean
  refresh: (targetScope?: LocalDirectScope) => Promise<void>
  saveGlobalEnabled: (enabled: boolean) => Promise<void>
  toggleAgentEnabled: (agent: LocalDirectAgentStatus, enabled: boolean) => Promise<void>
  saveCustomPaths: (agentId: string, customPaths: string[]) => Promise<void>
  runSync: (forceRescan: boolean) => Promise<void>
  renameDeviceName: (deviceName: string) => Promise<boolean>
}

type LocalDirectBridge = {
  workbuddyDesktop?: {
    getLocalDirectStatus?: () => Promise<LocalDirectStatusPayload>
    saveLocalDirectSettings?: (payload: Record<string, unknown>) => Promise<LocalDirectStatusPayload>
    syncLocalDirect?: (payload?: Record<string, unknown>) => Promise<{
      success?: boolean
      report?: { inserted?: number; dedupedGateway?: number }
      status?: LocalDirectStatusPayload
    }>
    getClientLocalDirectStatus?: () => Promise<LocalDirectStatusPayload>
    saveClientLocalDirectSettings?: (payload: Record<string, unknown>) => Promise<LocalDirectStatusPayload>
    syncClientLocalDirect?: (payload?: Record<string, unknown>) => Promise<{
      success?: boolean
      report?: { inserted?: number; dedupedGateway?: number }
      status?: LocalDirectStatusPayload
    }>
    renameClientLocalDirectDevice?: (payload: { deviceName: string }) => Promise<{
      success?: boolean
      deviceId?: string
      deviceName?: string
      remoteSynced?: boolean
      remoteUpdated?: number
      status?: LocalDirectStatusPayload
    }>
  }
  wbApp?: {
    showPage?: (page: string) => void
  }
  wbPluginsPage?: {
    load?: () => Promise<void>
    openRail?: (rail: 'local-collectors' | 'client-collectors') => void
  }
}

function bridge() {
  return window as unknown as LocalDirectBridge
}

function formatSyncTime(ts: number | null): string {
  if (!ts) return ''
  try {
    return new Date(ts).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

type UnitsBridge = { formatTokens?: (value: unknown) => string }

function formatTokens(tokens: number): string {
  if (!tokens || tokens <= 0) return ''
  const api = (window as unknown as { wbUnits?: UnitsBridge }).wbUnits
  const text = api?.formatTokens ? api.formatTokens(Math.round(tokens)) : Math.round(tokens).toLocaleString()
  return `${text} Tokens`
}

function fallbackAgentIcon(id: string): { src: string; full: boolean } {
  const key = id.toLowerCase()
  if (key.includes('antigravity')) return { src: 'assets/providers/antigravity.png', full: false }
  if (key.includes('claude')) return { src: 'assets/agents/claude-code.svg', full: false }
  if (key.includes('codex')) return { src: 'assets/agents/codex.png', full: true }
  if (key.includes('cursor')) return { src: 'assets/providers/cursor.svg', full: true }
  if (key.includes('gemini')) return { src: 'assets/agents/gemini-cli.svg', full: true }
  if (key.includes('opencode')) return { src: 'assets/agents/opencode.svg', full: true }
  if (key.includes('cline')) return { src: 'assets/agents/cline.png', full: true }
  if (key.includes('copilot') || key.includes('vscode')) return { src: 'assets/agents/vscode-copilot.svg', full: true }
  return { src: '', full: false }
}

function DirectAgentAvatar({ agent, gatewayBase }: { agent: LocalDirectAgentStatus; gatewayBase: string }) {
  const [pluginBroken, setPluginBroken] = React.useState(false)
  const [fallbackBroken, setFallbackBroken] = React.useState(false)
  React.useEffect(() => {
    setPluginBroken(false)
    setFallbackBroken(false)
  }, [agent.iconUrl, agent.id])

  const pluginSrc = agent.iconUrl
    ? (agent.iconUrl.startsWith('http') || agent.iconUrl.startsWith('data:')
      ? agent.iconUrl
      : `${gatewayBase.replace(/\/+$/, '')}${agent.iconUrl}`)
    : ''
  const usePluginIcon = Boolean(pluginSrc) && !pluginBroken
  const fallback = fallbackAgentIcon(agent.id)
  const useFallback = !usePluginIcon && Boolean(fallback.src) && !fallbackBroken
  const hasImg = usePluginIcon || useFallback
  return (
    <span className={cn('agent-avatar', hasImg && 'has-icon', useFallback && fallback.full && 'is-full')} aria-hidden='true'>
      {usePluginIcon ? (
        <img src={pluginSrc} alt='' onError={() => setPluginBroken(true)} />
      ) : useFallback ? (
        <img src={fallback.src} alt='' onError={() => setFallbackBroken(true)} />
      ) : (
        (agent.name || agent.id).slice(0, 2).toUpperCase()
      )}
    </span>
  )
}

export function useLocalDirect(): LocalDirectController {
  const remoteTarget = desktopRemoteTarget()
  const remoteMode = Boolean(remoteTarget)
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const [scope, setScopeState] = React.useState<LocalDirectScope>(remoteMode ? 'client' : 'server')
  const [clientStatus, setClientStatus] = React.useState<LocalDirectStatusPayload | null>(null)
  const [serverStatus, setServerStatus] = React.useState<LocalDirectStatusPayload | null>(null)
  const [busy, setBusy] = React.useState(false)

  const activeScope: LocalDirectScope = remoteMode ? scope : 'server'
  const status = activeScope === 'client' ? clientStatus : serverStatus
  const dockStatus = remoteMode ? (clientStatus ?? serverStatus) : serverStatus

  const refreshScope = React.useCallback(async (targetScope: LocalDirectScope) => {
    const desk = bridge().workbuddyDesktop
    const get = targetScope === 'client'
      ? desk?.getClientLocalDirectStatus
      : desk?.getLocalDirectStatus
    if (!get) return
    try {
      const next = await get()
      if (next && typeof next === 'object') {
        if (targetScope === 'client') setClientStatus(next)
        else setServerStatus(next)
      }
    } catch {
      // 不阻塞主客户端配置页面
    }
  }, [])

  const refresh = React.useCallback(async (targetScope?: LocalDirectScope) => {
    if (targetScope) {
      await refreshScope(remoteMode ? targetScope : 'server')
      return
    }
    if (remoteMode) {
      await Promise.all([refreshScope('client'), refreshScope('server')])
    } else {
      await refreshScope('server')
    }
  }, [remoteMode, refreshScope])

  const setScope = React.useCallback((next: LocalDirectScope) => {
    const resolved: LocalDirectScope = remoteMode ? next : 'server'
    setScopeState(resolved)
    void refreshScope(resolved)
  }, [remoteMode, refreshScope])

  React.useEffect(() => {
    void refresh()
  }, [refresh])

  // 若进入页面时后台正在同步，定时轮询直至同步结束，避免按钮一直停在转圈状态。
  React.useEffect(() => {
    if (!status?.syncing || busy) return
    const timer = window.setInterval(() => {
      void refreshScope(activeScope)
    }, 1500)
    return () => window.clearInterval(timer)
  }, [status?.syncing, busy, activeScope, refreshScope])

  function getSaver() {
    const desk = bridge().workbuddyDesktop
    return activeScope === 'client'
      ? desk?.saveClientLocalDirectSettings
      : desk?.saveLocalDirectSettings
  }

  function applyNextStatus(next: LocalDirectStatusPayload) {
    if (activeScope === 'client') setClientStatus(next)
    else setServerStatus(next)
  }

  async function saveGlobalEnabled(enabled: boolean) {
    const save = getSaver()
    if (!save || busy) return
    setBusy(true)
    try {
      const next = await save({ enabled })
      applyNextStatus(next)
    } catch (err) {
      toast(errorMessage(err), 'err')
    } finally {
      setBusy(false)
    }
  }

  async function toggleAgentEnabled(agent: LocalDirectAgentStatus, enabled: boolean) {
    const save = getSaver()
    if (!save || busy) return
    setBusy(true)
    try {
      const next = await save({ agents: { [agent.id]: { enabled } } })
      applyNextStatus(next)
    } catch (err) {
      toast(errorMessage(err), 'err')
    } finally {
      setBusy(false)
    }
  }

  async function saveCustomPaths(agentId: string, customPaths: string[]) {
    const save = getSaver()
    if (!save) throw new Error(t('后端桥不可用'))
    const next = await save({ agents: { [agentId]: { customPaths } } })
    applyNextStatus(next)
    toast(t('目录已保存，正在扫描历史记录'))
  }

  async function runSync(forceRescan: boolean) {
    const desk = bridge().workbuddyDesktop
    const sync = activeScope === 'client'
      ? desk?.syncClientLocalDirect
      : desk?.syncLocalDirect
    if (!sync || busy) return
    setBusy(true)
    try {
      const result = await sync({ forceRescan })
      if (result?.status) applyNextStatus(result.status)
      else await refreshScope(activeScope)
      const inserted = Number(result?.report?.inserted) || 0
      const deduped = Number(result?.report?.dedupedGateway) || 0
      if (inserted > 0) {
        toast(deduped > 0
          ? t('已导入 {n} 条本机直连请求（去重网关同源 {d} 条）', { n: inserted, d: deduped })
          : t('已导入 {n} 条本机直连请求', { n: inserted }))
      } else {
        toast(forceRescan ? t('重扫完成，暂无新增记录') : t('已是最新，暂无新增记录'))
      }
    } catch (err) {
      toast(errorMessage(err), 'err')
    } finally {
      setBusy(false)
    }
  }

  async function renameDeviceName(deviceName: string): Promise<boolean> {
    const rename = bridge().workbuddyDesktop?.renameClientLocalDirectDevice
    if (!rename || busy) return false
    const trimmed = deviceName.trim()
    if (!trimmed) {
      toast(t('设备名称不能为空'), 'err')
      return false
    }
    setBusy(true)
    try {
      const result = await rename({ deviceName: trimmed })
      if (result?.status) setClientStatus(result.status)
      else await refreshScope('client')
      const resolvedId = String(result?.deviceId || clientStatus?.deviceId || '').trim()
      const resolvedName = String(result?.deviceName || trimmed).trim()
      if (resolvedId) {
        notifyClientDeviceRenamed({ deviceId: resolvedId, deviceName: resolvedName })
      }
      if (result?.remoteSynced === false) {
        toast(t('本机设备名称已保存（远端服务器暂未同步改名，后续新记录将使用新名称）'))
      } else {
        toast(t('设备名称已更新为「{name}」', { name: resolvedName }))
      }
      return true
    } catch (err) {
      toast(errorMessage(err), 'err')
      return false
    } finally {
      setBusy(false)
    }
  }

  return {
    remoteMode,
    remoteServerName,
    scope: activeScope,
    setScope,
    status,
    dockStatus,
    busy,
    refresh,
    saveGlobalEnabled,
    toggleAgentEnabled,
    saveCustomPaths,
    runSync,
    renameDeviceName,
  }
}

function openCollectorPluginsPage(scope: LocalDirectScope = 'server') {
  bridge().wbApp?.showPage?.('plugins')
  window.setTimeout(() => {
    bridge().wbPluginsPage?.openRail?.(scope === 'client' ? 'client-collectors' : 'local-collectors')
  }, 40)
}

export function LocalDirectDockItem({
  status,
  active,
  onSelect,
}: {
  status: LocalDirectStatusPayload
  active: boolean
  onSelect: () => void
}) {
  const agents = status.agents || []
  const enabledCount = agents.filter(a => a.enabled).length
  const totalRequests = agents.reduce((sum, a) => sum + (Number(a.requests) || 0), 0)
  const subtitle = !status.enabled
    ? t('已关闭')
    : agents.length === 0
      ? t('未安装采集插件')
      : totalRequests > 0
        ? t('{c} 个插件 · {n} 条', { c: enabledCount, n: totalRequests.toLocaleString() })
        : t('已开启 · {c} 个插件', { c: enabledCount })

  return (
    <div className='agent-rail-dock'>
      <NavItem
        active={active}
        icon={<span className='agent-direct-dock-icon' aria-hidden='true'><AgentIcon name='radar' size={15} /></span>}
        trailing={<StatusDot variant={status.enabled && agents.length > 0 ? 'success' : 'muted'} className={cn(active && 'agent-status-active')} />}
        className={cn('agent-client', active && 'is-active')}
        onClick={onSelect}
      >
        <span className='agent-client-main'>
          <span className='agent-client-name'>{t('本机直连采集')}</span>
          <span className='agent-client-sub tabular-nums'>{subtitle}</span>
        </span>
      </NavItem>
    </div>
  )
}

export function LocalDirectPanel({ controller }: { controller: LocalDirectController }) {
  const { remoteMode, remoteServerName, scope, setScope, status, busy, saveGlobalEnabled, toggleAgentEnabled, saveCustomPaths, runSync, renameDeviceName } = controller
  const [editingAgent, setEditingAgent] = React.useState<LocalDirectAgentStatus | null>(null)
  const [editingDevice, setEditingDevice] = React.useState(false)
  const [deviceDraft, setDeviceDraft] = React.useState('')
  const [, setUnitsTick] = React.useState(0)
  const gatewayBase = useGatewayBase()
  React.useEffect(() => {
    const onChange = () => setUnitsTick(tick => tick + 1)
    window.addEventListener('wb-units-changed', onChange)
    return () => window.removeEventListener('wb-units-changed', onChange)
  }, [])
  React.useEffect(() => {
    if (scope !== 'client') setEditingDevice(false)
  }, [scope])

  if (!status) return null

  const agents = status.agents || []
  const isWorking = busy || status.syncing
  const lastSync = formatSyncTime(status.lastSyncAt)
  const enabledCount = agents.filter(a => a.enabled).length
  const totalRequests = agents.reduce((sum, a) => sum + (Number(a.requests) || 0), 0)
  const isClientScope = remoteMode && scope === 'client'
  const remoteLabel = remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')

  async function commitDeviceName(): Promise<void> {
    const trimmed = deviceDraft.trim()
    if (!trimmed) {
      toast(t('设备名称不能为空'), 'err')
      return
    }
    if (trimmed === (status?.deviceName || '').trim()) {
      setEditingDevice(false)
      return
    }
    const ok = await renameDeviceName(trimmed)
    if (ok) setEditingDevice(false)
  }

  return (
    <div className='agent-direct-view'>
      <div className='agent-dhead'>
        <span className='agent-direct-hero-icon' aria-hidden='true'>
          <AgentIcon name='radar' size={20} />
        </span>
        <div className='agent-dtitle'>
          <h3>
            {isClientScope ? t('本机直连采集') : remoteMode ? t('服务器直连采集') : t('本机直连采集')}
            <Badge variant={status.enabled ? 'success' : 'secondary'} shape='tag'>
              {status.enabled ? t('已开启 · {c} 个插件', { c: enabledCount }) : t('已关闭')}
            </Badge>
          </h3>
          <div className='agent-meta'>
            <span>
              {isClientScope
                ? t('在当前电脑离线只读扫描未走网关的客户端记录，自动同步到「{server}」的报表与请求日志', {
                  server: remoteServerName || t('远程服务器'),
                })
                : remoteMode
                  ? t('扫描远程服务器本机的客户端记录，汇总到服务器报表与请求日志')
                  : t('通过离线只读插件读取未走本网关的客户端本地记录，自动汇总到「报表」与「请求日志」')}
            </span>
          </div>
        </div>
        <div className='agent-dhead-actions'>
          <Button type='button' variant='outline' size='sm' onClick={() => openCollectorPluginsPage(scope)}>
            {t('管理采集插件')}
          </Button>
          <Switch
            checked={status.enabled}
            disabled={isWorking}
            aria-label={t('本机直连采集')}
            onCheckedChange={checked => void saveGlobalEnabled(checked)}
          />
        </div>
      </div>

      {remoteMode ? (
        <div className='mt-3 flex flex-wrap items-center justify-between gap-2'>
          <SegmentedControl<LocalDirectScope>
            aria-label={t('选择采集位置')}
            value={scope}
            onValueChange={next => {
              if (!isWorking) setScope(next)
            }}
            options={[
              { value: 'client', label: t('当前电脑') },
              { value: 'server', label: remoteLabel },
            ]}
          />
          {isClientScope && status.deviceName ? (
            editingDevice ? (
              <div className='flex flex-wrap items-center gap-1.5'>
                <Input
                  value={deviceDraft}
                  maxLength={48}
                  autoFocus
                  disabled={busy}
                  aria-label={t('设备名称')}
                  placeholder={t('例如：家里电脑 / 公司电脑')}
                  className='h-7 w-[170px] px-2 text-xs'
                  onChange={event => setDeviceDraft(event.currentTarget.value)}
                  onKeyDown={event => {
                    if (event.key === 'Enter') {
                      event.preventDefault()
                      void commitDeviceName()
                    } else if (event.key === 'Escape') {
                      event.preventDefault()
                      setEditingDevice(false)
                    }
                  }}
                />
                <Button type='button' size='xs' disabled={busy || !deviceDraft.trim()} onClick={() => void commitDeviceName()}>
                  {t('保存')}
                </Button>
                <Button type='button' variant='ghost' size='xs' disabled={busy} onClick={() => setEditingDevice(false)}>
                  {t('取消')}
                </Button>
              </div>
            ) : (
              <div className='inline-flex items-center gap-1 text-xs text-muted-foreground'>
                <span>{t('设备：{name}', { name: status.deviceName })}</span>
                <Button
                  type='button'
                  variant='ghost'
                  size='icon-xs'
                  disabled={busy}
                  title={t('修改设备别名（用于请求日志区分多台电脑）')}
                  aria-label={t('修改设备名称')}
                  onClick={() => {
                    setDeviceDraft(status.deviceName || '')
                    setEditingDevice(true)
                  }}
                >
                  <svg
                    aria-hidden='true'
                    width='12'
                    height='12'
                    viewBox='0 0 24 24'
                    fill='none'
                    stroke='currentColor'
                    strokeWidth='1.9'
                    strokeLinecap='round'
                    strokeLinejoin='round'
                  >
                    <path d='m15.5 4.5 4 4M4 20l4.7-1 12-12a2.8 2.8 0 0 0-4-4l-12 12z' />
                  </svg>
                </Button>
              </div>
            )
          ) : null}
        </div>
      ) : null}

      {isClientScope && status.serverSupported === false ? (
        <Alert variant='warning' className='mt-3'>
          {t('当前远程服务器版本过低，请将服务端升级后再上报本机采集用量。')}
        </Alert>
      ) : null}

      <div className='agent-direct-syncbar'>
        <div className='flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-subtle'>
          <span className='inline-flex items-center gap-1.5 text-foreground'>
            <StatusDot variant={status.enabled && agents.length > 0 ? 'success' : 'muted'} />
            {t('已汇总 {n} 条本机直连记录', { n: totalRequests.toLocaleString() })}
          </span>
          {lastSync ? (
            <span className='tabular-nums text-muted-foreground'>{t('上次同步 {time}', { time: lastSync })}</span>
          ) : null}
        </div>
        <div className='ml-auto flex flex-wrap items-center gap-2'>
          <Button
            type='button'
            variant='outline'
            size='sm'
            disabled={isWorking || !status.enabled || agents.length === 0}
            onClick={() => void runSync(false)}
          >
            {isWorking ? <Spinner className='size-3.5' /> : <AgentIcon name='refresh' size={13} />}
            {t('立即同步')}
          </Button>
          <Button
            type='button'
            variant='ghost'
            size='sm'
            disabled={isWorking || !status.enabled || agents.length === 0}
            onClick={() => void runSync(true)}
            title={t('忽略文件缓存标记，重新扫描全部历史并补导')}
          >
            {t('重扫全部历史')}
          </Button>
        </div>
      </div>

      {status.lastError ? (
        <Alert variant='destructive' className='mt-4'>{status.lastError}</Alert>
      ) : null}

      <div className='mt-5 flex flex-col gap-2.5'>
        <div className='flex flex-wrap items-center justify-between gap-2'>
          <h4 className='m-0 text-[13px] font-semibold text-foreground'>{t('已安装的采集插件')}</h4>
          <span className='text-[11.5px] text-muted-foreground'>
            {t('对话原文不落库，预览时按需实时读取')}
          </span>
        </div>

        {agents.length === 0 ? (
          <Empty className='rounded-lg border border-dashed border-border py-10'>
            <EmptyTitle>{t('尚未安装本机采集插件')}</EmptyTitle>
            <EmptyDescription>
              {isClientScope
                ? t('前往「插件 → 当前电脑 · 本机采集」安装采集插件后，即可自动统计当前电脑的直连用量并同步到远程服务器。')
                : t('前往「插件 → 本机采集」安装 Antigravity、Claude Code、Codex 等采集插件后，即可自动统计本机直连用量。')}
            </EmptyDescription>
            <Button type='button' size='sm' className='mt-2' onClick={() => openCollectorPluginsPage(scope)}>
              {t('前往安装采集插件')}
            </Button>
          </Empty>
        ) : (
          <div className='flex flex-col gap-2.5'>
            {agents.map(agent => {
              const rootCount = (agent.detectedRoots || []).filter(r => r.exists).length
              const tokenText = formatTokens(agent.totalTokens)
              const active = status.enabled && agent.enabled
              const sourceMeta = resolveInstalledSourceMeta(agent.sourceInfo, agent.signed !== false, t, {
                officialLabel: t('官方'),
                localLabel: t('本地导入'),
              })
              return (
                <div
                  key={agent.id}
                  className={cn('agent-direct-row', active && 'is-on', !status.enabled && 'is-muted')}
                >
                  <DirectAgentAvatar agent={agent} gatewayBase={gatewayBase} />
                  <div className='min-w-0 flex-1'>
                    <div className='flex flex-wrap items-center gap-2'>
                      <span className='truncate text-[13.5px] font-semibold text-foreground'>{agent.name}</span>
                      {agent.version ? (
                        <Badge variant='outline' shape='tag' className='tabular-nums'>v{agent.version}</Badge>
                      ) : null}
                      {sourceMeta.bucket !== 'official' ? (
                        <Badge variant={sourceMeta.variant} shape='tag'>{sourceMeta.label}</Badge>
                      ) : null}
                      {agent.requests > 0 ? (
                        <Badge variant='info' shape='tag' className='tabular-nums'>
                          {t('{n} 条', { n: agent.requests.toLocaleString() })}
                        </Badge>
                      ) : (
                        <Badge variant={agent.detected || rootCount > 0 ? 'outline' : 'secondary'} shape='tag'>
                          {agent.detected || rootCount > 0 ? t('已检测到') : t('未检测到')}
                        </Badge>
                      )}
                    </div>
                    {agent.description ? (
                      <p className='m-0 mt-1 text-xs leading-relaxed text-muted-foreground'>{agent.description}</p>
                    ) : null}
                    <div className='mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11.5px] text-subtle'>
                      <span>{rootCount > 0 ? t('已识别 {n} 个目录', { n: rootCount }) : t('未检测到默认目录')}</span>
                      {tokenText ? <span>· {tokenText}</span> : null}
                      {agent.customPaths.length > 0 ? (
                        <span className='text-primary-fg'>· {t('自定义路径 ({n})', { n: agent.customPaths.length })}</span>
                      ) : null}
                    </div>
                    {agent.lastError ? (
                      <p className='m-0 mt-1.5 text-xs text-destructive'>{agent.lastError}</p>
                    ) : null}
                  </div>
                  <div className='flex shrink-0 items-center gap-2'>
                    <Button
                      type='button'
                      variant='outline'
                      size='xs'
                      disabled={isWorking}
                      onClick={() => setEditingAgent(agent)}
                    >
                      <AgentIcon name='folder' size={12} />
                      {agent.customPaths.length > 0
                        ? t('目录 ({n})', { n: agent.customPaths.length })
                        : t('数据目录')}
                    </Button>
                    <Switch
                      checked={agent.enabled}
                      disabled={isWorking || !status.enabled}
                      aria-label={t('采集 {name}', { name: agent.name })}
                      onCheckedChange={checked => void toggleAgentEnabled(agent, Boolean(checked))}
                    />
                  </div>
                </div>
              )
            })}
          </div>
        )}
      </div>

      {editingAgent ? (
        <LocalDirectPathDialog
          agent={editingAgent}
          allowFolderPicker={isClientScope || isDesktopEnvironment()}
          onSave={saveCustomPaths}
          onClose={() => setEditingAgent(null)}
        />
      ) : null}
    </div>
  )
}
