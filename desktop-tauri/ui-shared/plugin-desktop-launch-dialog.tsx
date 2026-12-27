import * as React from 'react'
import { Alert, Button, Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Spinner, Switch } from '@ui'
import { launchMessage, launchPending, launchPhaseText, readLaunchResult, readLaunchSettings, type LaunchClient, type LaunchHostStatus, type LaunchLocalProxyOption, type LaunchMode, type LaunchRequest, type LaunchResult, type LaunchSelection, type LaunchSettings, type LaunchTarget, type LaunchTranslate } from './plugin-desktop-launch'

const LOCAL_BASE = '/api/plugins/desktop-launch'
const REMOTE_BASE = '/api/plugins/remote-desktop-launch'
const TARGET_STORAGE_KEY = 'agent2api.desktopLaunchTarget'
const NO_LOCAL_PROXY = '__none__'
let managementGeneration = 0
if (typeof window !== 'undefined') window.addEventListener('wb:management-session-changed', () => { managementGeneration++ })

function localProxyAddress(item: LaunchLocalProxyOption): string {
  const host = item.resolved?.host || item.host || ''
  const port = item.resolved?.port ?? item.port
  if (!host || !port) return ''
  return host.includes(':') && !host.startsWith('[') ? `[${host}]:${port}` : `${host}:${port}`
}

function localProxyHint(item: LaunchLocalProxyOption, t: LaunchTranslate): string {
  if (item.enabled === false) return t('已禁用')
  if (item.resolveError) return t('不可用')
  const proto = (item.resolved?.protocol || item.protocol || '').toLowerCase()
  if (item.nonDirect) return t('非直连')
  if (item.username || item.password) return t('需认证')
  if (proto && proto !== 'http') return proto.toUpperCase()
  return ''
}

function localProxyOptionLabel(item: LaunchLocalProxyOption, t: LaunchTranslate): string {
  const base = item.name || item.id
  const addr = localProxyAddress(item)
  const hint = localProxyHint(item, t)
  const parts = [base]
  if (addr && !base.includes(addr)) parts.push(`(${addr})`)
  if (hint) parts.push(`· ${hint}`)
  return parts.join(' ')
}

function baseFor(target: LaunchTarget): string {
  return target === 'remote' ? REMOTE_BASE : LOCAL_BASE
}

function readSavedTarget(): LaunchTarget | null {
  try {
    const saved = window.localStorage.getItem(TARGET_STORAGE_KEY)
    return saved === 'local' || saved === 'remote' ? saved : null
  } catch {
    return null
  }
}

function saveTarget(target: LaunchTarget): void {
  try { window.localStorage.setItem(TARGET_STORAGE_KEY, target) } catch { /* 忽略 */ }
}

function launchTargetLabel(target: LaunchTarget, t: LaunchTranslate): string {
  return target === 'remote' ? t('远程服务器') : t('本机')
}

function launchPlatformLabel(platform: string): string {
  switch (platform.trim().toLowerCase()) {
    case 'windows': return 'Windows'
    case 'linux': return 'Linux'
    case 'macos':
    case 'darwin': return 'macOS'
    default: return platform.trim()
  }
}

function launchModeLabel(mode: LaunchMode, t: LaunchTranslate): string {
  switch (mode) {
    case 'switch_only': return t('仅更换凭证')
    case 'restart_only': return t('仅重启')
    case 'isolated_instance': return t('独立窗口打开（多开）')
    default: return t('更换凭证并重启')
  }
}

export function PluginDesktopLaunchDialog({
  provider, account, name, clients, request, pickProgram, onClose, onChanged, onRelogin, recoveryBackup, t,
  remoteMode = false, target: initialTargetProp, localClients: localClientsProp, remoteClients: remoteClientsProp, remoteHost = null,
  loadLocalProxies, openLocalProxies,
}: {
  provider: string
  account: string
  name: string
  clients: LaunchClient[]
  request: LaunchRequest
  pickProgram(path?: string): Promise<{ canceled: boolean; path?: string }>
  onClose(): void
  onChanged(): Promise<unknown> | void
  onRelogin?: () => void
  recoveryBackup?: string
  t: LaunchTranslate
  remoteMode?: boolean
  target?: LaunchTarget
  localClients?: LaunchClient[]
  remoteClients?: LaunchClient[]
  remoteHost?: LaunchHostStatus | null
  loadLocalProxies?: () => Promise<LaunchLocalProxyOption[]>
  openLocalProxies?: () => void
}) {
  const localList = localClientsProp ?? (initialTargetProp === 'remote' ? [] : clients)
  const remoteList = remoteClientsProp ?? (initialTargetProp === 'remote' ? clients : [])
  const hasLocal = localList.length > 0
  const hasRemote = Boolean(remoteMode && (recoveryBackup ? initialTargetProp === 'remote' : (remoteHost?.supported && remoteList.length > 0)))
  const [target, setTarget] = React.useState<LaunchTarget>(() => {
    if (initialTargetProp) return initialTargetProp
    if (!remoteMode) return 'local'
    const saved = readSavedTarget()
    if (saved === 'remote' && hasRemote) return 'remote'
    if (saved === 'local' && hasLocal) return 'local'
    return hasLocal ? 'local' : 'remote'
  })
  const activeClients = remoteMode ? (target === 'remote' ? remoteList : localList) : clients
  const basePath = remoteMode ? baseFor(target) : LOCAL_BASE
  const isRemoteTarget = remoteMode && target === 'remote'
  const isRemoteLocalTarget = remoteMode && !isRemoteTarget && !recoveryBackup
  const [client, setClient] = React.useState(() => activeClients[0]?.id || '')
  const [settings, setSettings] = React.useState<LaunchSettings | null>(null)
  const [path, setPath] = React.useState('')
  const [args, setArgs] = React.useState('')
  const [result, setResult] = React.useState<LaunchResult | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [notice, setNotice] = React.useState('')
  const [unknown, setUnknown] = React.useState(false)
  const [showPath, setShowPath] = React.useState(false)
  const [localProxies, setLocalProxies] = React.useState<LaunchLocalProxyOption[]>([])
  const [localProxiesLoading, setLocalProxiesLoading] = React.useState(false)
  const [localProxiesError, setLocalProxiesError] = React.useState('')
  const alive = React.useRef(true)
  const sent = React.useRef(new Set<string>())
  const generation = React.useRef(0)
  const session = React.useRef(managementGeneration)
  const resultRef = React.useRef<LaunchResult | null>(null)
  const resultBaseRef = React.useRef<string>(basePath)
  const useProxyRef = React.useRef<boolean | undefined>(undefined)
  const localProxyIdRef = React.useRef<string | undefined>(undefined)
  const [mode, setMode] = React.useState<LaunchMode>('switch_and_restart')
  const modeRef = React.useRef<LaunchMode>('switch_and_restart')
  const pending = React.useRef(false)
  const [restoreConfirm, setRestoreConfirm] = React.useState(false)
  const [restartConfirm, setRestartConfirm] = React.useState(false)
  const selection: LaunchSelection = { provider, account, client }
  const [queuedClient, setQueuedClient] = React.useState('')
  const [queuedTarget, setQueuedTarget] = React.useState<LaunchTarget | null>(null)
  const selected = activeClients.find(item => item.id === client)
  const processing = !!result && launchPending(result.phase)
  const locked = busy || processing
  const switchOnly = result ? result.switchOnly : !!settings?.switchOnly
  const effectiveMode: LaunchMode = switchOnly ? 'switch_only' : (result?.mode || mode)
  const isSwitchOnlyMode = switchOnly || effectiveMode === 'switch_only'
  const isRestartOnlyMode = !switchOnly && effectiveMode === 'restart_only'
  const isIsolatedMode = !switchOnly && effectiveMode === 'isolated_instance'
  const canUseIsolated = !isRemoteTarget && !recoveryBackup && !!settings?.isolatedSupported
  const canChangeTarget = remoteMode && !recoveryBackup && !locked && !result?.committed && !result?.started && !result?.restored
  const canChangeMode = !recoveryBackup && !!settings && !settings.switchOnly && !locked && !result?.committed && !result?.started && !result?.restored
  const canChangeLocalProxy = isRemoteLocalTarget && !locked && result?.phase === 'awaiting_confirmation' && !result.committed && !result.started && !result.restored
  const selectedLocalProxyId = isRemoteLocalTarget ? (result?.proxy.proxyId ?? localProxyIdRef.current ?? '') : ''
  const enabledLocalProxies = React.useMemo(() => localProxies.filter(item => item.enabled !== false), [localProxies])
  const selectedLocalProxyItem = selectedLocalProxyId
    ? localProxies.find(item => item.id === selectedLocalProxyId) || null
    : null
  const currentLocalProxyLabel = !selectedLocalProxyId
    ? t('不使用代理')
    : selectedLocalProxyItem
      ? localProxyOptionLabel(selectedLocalProxyItem, t)
      : result?.proxy.label && result.proxy.label !== '解析失败'
        ? `${launchMessage(result.proxy.label, t)}${result.proxy.address && !result.proxy.label.includes(result.proxy.address) ? ` (${result.proxy.address})` : ''}`
        : `${selectedLocalProxyId} · ${t('已删除')}`
  const activeClient = result?.client.label || selected?.label
  const launchWarnings = result && !recoveryBackup && !isRestartOnlyMode ? result.warnings : []
  const hasReloginWarning = result?.phase === 'awaiting_confirmation' && launchWarnings.some(item => item.action === 'relogin')
  const argsDirty = !!settings && !settings.switchOnly && !isSwitchOnlyMode && args.trim() !== settings.args
  const pathInput = React.useId()
  const argsInput = React.useId()
  const remotePlatform = remoteHost ? launchPlatformLabel(remoteHost.platform) : ''
  const remoteUnavailableReason = !remoteMode || hasRemote
    ? ''
    : !remoteHost
      ? t('远程服务器版本较旧，请升级服务端后即可支持切远程服务器')
      : !remoteHost.supported
        ? launchMessage(remoteHost.reason || t('远程服务器当前环境不支持切号'), t)
        : remotePlatform
          ? t('远程服务器暂不可选：插件需更新或暂未适配 {platform}', { platform: remotePlatform })
          : t('远程服务器暂不可选：插件需更新或暂未适配该系统')

  React.useEffect(() => {
    alive.current = true
    const changed = () => {
      generation.current++
      setUnknown(true)
      setNotice(t('本机管理会话已变化，本次确认已失效；不会自动重发操作'))
    }
    window.addEventListener('wb:management-session-changed', changed)
    return () => {
      alive.current = false
      generation.current++
      window.removeEventListener('wb:management-session-changed', changed)
      const value = resultRef.current
      if (value && (!value.committed || launchPending(value.phase)) && session.current === managementGeneration) {
        void request('POST', `${resultBaseRef.current}/cancel`, { intent: value.intent }, { retry: 'never' }).catch(() => {})
      }
    }
  }, [])

  React.useEffect(() => {
    if (!isRemoteLocalTarget || !loadLocalProxies) return
    let cancelled = false
    setLocalProxiesLoading(true)
    setLocalProxiesError('')
    void loadLocalProxies()
      .then(items => {
        if (cancelled) return
        setLocalProxies(Array.isArray(items) ? items : [])
      })
      .catch(error => {
        if (cancelled) return
        setLocalProxiesError(launchMessage(error instanceof Error ? error.message : String(error), t))
      })
      .finally(() => {
        if (!cancelled) setLocalProxiesLoading(false)
      })
    return () => { cancelled = true }
  }, [isRemoteLocalTarget])

  async function action(work: () => Promise<void>) {
    if (pending.current || session.current !== managementGeneration) return
    pending.current = true
    setBusy(true)
    setNotice('')
    const current = generation.current
    try { await work() }
    catch (error) {
      if (alive.current && current === generation.current) setNotice(launchMessage(error instanceof Error ? error.message : String(error), t))
    } finally {
      pending.current = false
      if (alive.current) setBusy(false)
    }
  }

  function accept(raw: unknown, requestBase = basePath) {
    const value = readLaunchResult(raw)
    if (value.provider !== provider || value.account !== account || value.client.id !== client
      || resultRef.current && resultRef.current.intent !== value.intent) throw new Error(t('本机启动响应不属于当前账号'))
    if (!alive.current || session.current !== managementGeneration) return
    const previous = resultRef.current
    const changed = !previous || previous.phase !== value.phase || previous.message !== value.message
    resultRef.current = value
    resultBaseRef.current = requestBase
    if (isRemoteLocalTarget && value.mode !== 'switch_only' && value.proxy.supported && typeof value.proxy.proxyId === 'string') {
      localProxyIdRef.current = value.proxy.proxyId
      useProxyRef.current = value.proxy.enabled
    }
    setResult(value)
    setUnknown(false)
    if (changed) {
      if (value.started || value.restored || value.phase === 'switched') void Promise.resolve(onChanged()).catch(() => {})
      window.dispatchEvent(new Event('wb:desktop-launch-changed'))
    }
  }

  async function cancelPending(clearView: boolean) {
    const previous = resultRef.current
    if (previous?.phase === 'awaiting_confirmation') {
      await request('POST', `${resultBaseRef.current}/cancel`, { intent: previous.intent }, { retry: 'never' })
    }
    if (clearView) setResult(null)
    resultRef.current = null
    sent.current.clear()
    setUnknown(false)
    setRestoreConfirm(false)
    setRestartConfirm(false)
  }

  async function prepareLaunch(
    nextUseProxy = useProxyRef.current,
    nextMode = modeRef.current,
    clientSwitchOnly = !!settings?.switchOnly,
    nextLocalProxyId = localProxyIdRef.current,
    saveLocalProxy = false,
  ): Promise<LaunchResult> {
    const resolvedMode: LaunchMode = clientSwitchOnly ? 'switch_only' : nextMode
    const payload = {
      ...selection,
      ...(resolvedMode !== 'switch_only' && nextUseProxy !== undefined ? { useProxy: nextUseProxy } : {}),
      ...(isRemoteLocalTarget && resolvedMode !== 'switch_only'
        ? {
            ...(nextLocalProxyId !== undefined ? { localProxyId: nextLocalProxyId } : {}),
            ...(saveLocalProxy ? { saveLocalProxy: true } : {}),
            accountName: name,
          }
        : {}),
      mode: resolvedMode,
    }
    const value = readLaunchResult(await request('POST', `${basePath}/prepare`, payload, { retry: 'never' }))
    accept(value, basePath)
    return value
  }

  async function load(resetMode = false): Promise<LaunchSettings | null> {
    useProxyRef.current = undefined
    localProxyIdRef.current = undefined
    if (resetMode) {
      modeRef.current = 'switch_and_restart'
      setMode('switch_and_restart')
    }
    setSettings(null)
    await cancelPending(true)
    setShowPath(false)
    if (recoveryBackup) {
      accept(await request('POST', `${basePath}/recovery-prepare`, { backup: recoveryBackup }, { retry: 'never' }), basePath)
      return null
    }
    const value = readLaunchSettings(await request('POST', `${basePath}/settings`, selection, { retry: 'never' }), selection)
    if (!alive.current || session.current !== managementGeneration) return null
    setSettings(value)
    setPath(value.path || value.detected || '')
    setArgs(value.args || '')
    setShowPath(!value.detected || !!value.error)
    if (!value.detected || value.error) return value
    await prepareLaunch(undefined, value.switchOnly ? 'switch_only' : modeRef.current, value.switchOnly, undefined)
    return value
  }

  async function toggleProxy(nextEnabled: boolean) {
    if (!result || result.phase !== 'awaiting_confirmation' || locked) return
    useProxyRef.current = nextEnabled
    await action(async () => {
      try {
        await cancelPending(false)
        await prepareLaunch(nextEnabled, modeRef.current)
      } catch (error) {
        if (alive.current) setResult(null)
        throw error
      }
    })
  }

  async function selectLocalProxy(nextValue: string) {
    if (!result || result.phase !== 'awaiting_confirmation' || locked) return
    const normalized = nextValue === NO_LOCAL_PROXY ? '' : nextValue
    const current = result.proxy.proxyId || ''
    if (normalized === current) return
    localProxyIdRef.current = normalized
    useProxyRef.current = normalized !== ''
    await action(async () => {
      try {
        await cancelPending(false)
        await prepareLaunch(normalized !== '', modeRef.current, false, normalized, true)
      } catch (error) {
        if (alive.current) setResult(null)
        throw error
      }
    })
  }

  async function changeMode(nextMode: LaunchMode) {
    if (nextMode === modeRef.current || locked || recoveryBackup || settings?.switchOnly) return
    modeRef.current = nextMode
    setMode(nextMode)
    if (!settings?.detected || settings.error) return
    await action(async () => {
      try {
        await cancelPending(false)
        await prepareLaunch(useProxyRef.current, nextMode, false)
      } catch (error) {
        if (alive.current) setResult(null)
        throw error
      }
    })
  }

  function applyTarget(nextTarget: LaunchTarget) {
    if (nextTarget === target) return
    saveTarget(nextTarget)
    const nextList = nextTarget === 'remote' ? remoteList : localList
    setTarget(nextTarget)
    setClient(nextList[0]?.id || '')
  }

  React.useEffect(() => { if (client) void action(async () => { await load(true) }) }, [target, client])
  React.useEffect(() => {
    if (queuedTarget && !pending.current && !busy && !processing) {
      applyTarget(queuedTarget)
      setQueuedTarget(null)
      return
    }
    if (queuedClient && !pending.current && !busy && !processing) {
      setClient(queuedClient)
      setQueuedClient('')
    }
  }, [queuedTarget, queuedClient, busy, processing])

  React.useEffect(() => {
    if (!result || !processing || unknown) return
    const intent = result.intent
    const pollBase = resultBaseRef.current
    let checking = false
    const timer = window.setInterval(() => {
      if (checking || pending.current || !alive.current || session.current !== managementGeneration) return
      checking = true
      void request('GET', `${pollBase}/status?intent=${encodeURIComponent(intent)}`, undefined, { retry: 'never' })
        .then(value => accept(value, pollBase)).catch(error => {
          if (!alive.current || session.current !== managementGeneration) return
          setUnknown(true)
          setNotice(launchMessage(error instanceof Error ? error.message : String(error), t))
        }).finally(() => { checking = false })
    }, 700)
    return () => window.clearInterval(timer)
  }, [result?.intent, processing, unknown])

  async function savePath() {
    if (!settings) return
    await action(async () => {
      const payload = settings.switchOnly
        ? { selection, path: path.trim(), revision: settings.revision }
        : { selection, path: path.trim(), args: args.trim(), revision: settings.revision }
      await request('PATCH', `${basePath}/settings`, payload, { retry: 'never' })
      await load()
    })
  }

  async function persistArgs(): Promise<LaunchResult | null> {
    if (!settings) return null
    const next = readLaunchSettings(
      await request('PATCH', `${basePath}/settings`, { selection, args: args.trim(), revision: settings.revision }, { retry: 'never' }),
      selection
    )
    if (!alive.current || session.current !== managementGeneration) return null
    setSettings(next)
    setArgs(next.args || '')
    if (!next.detected || next.error) {
      await cancelPending(true)
      return null
    }
    try {
      await cancelPending(false)
      return await prepareLaunch()
    } catch (error) {
      if (alive.current) setResult(null)
      throw error
    }
  }

  async function saveArgs() {
    if (!settings || !argsDirty) return
    await action(async () => { await persistArgs() })
  }

  async function execute(kind: 'confirm' | 'restore' | 'retry-start') {
    if (!result || pending.current || session.current !== managementGeneration) return
    const activeBase = resultBaseRef.current
    if (kind === 'confirm' && argsDirty) {
      const prevRequiresRestart = result.requiresRestart
      const prevHotSwitch = result.hotSwitch
      await action(async () => {
        const fresh = await persistArgs()
        if (!fresh || fresh.phase !== 'awaiting_confirmation' || fresh.pendingBackup
          || fresh.remainingMs === 0 || (fresh.proxy.enabled && !fresh.proxy.available)) return
        if (fresh.requiresRestart && (!prevRequiresRestart || prevHotSwitch)) return
        const freshKey = `confirm:${fresh.intent}`
        if (sent.current.has(freshKey)) return
        sent.current.add(freshKey)
        try {
          const value = await request('POST', `${resultBaseRef.current}/confirm`, {
            intent: fresh.intent,
            confirmed: true,
            restartConfirmed: fresh.requiresRestart,
          }, { retry: 'never' })
          accept(value, resultBaseRef.current)
        } catch (error) {
          setUnknown(true)
          throw error
        }
      })
      return
    }
    const key = `${kind}:${result.intent}`
    if (sent.current.has(key)) return
    sent.current.add(key)
    await action(async () => {
      try {
        const value = await request('POST', `${activeBase}/${kind}`, { intent: result.intent,
          ...(kind === 'confirm' ? { confirmed: true, restartConfirmed: result.requiresRestart }
            : kind === 'restore' ? { confirmed: true }
            : result.running ? { restartConfirmed: true } : {}) }, { retry: 'never' })
        accept(value, activeBase)
        if (kind !== 'confirm') sent.current.delete(key)
      } catch (error) {
        setUnknown(true)
        throw error
      }
    })
  }

  async function readStatus() {
    if (!result) return
    const activeBase = resultBaseRef.current
    await action(async () => {
      accept(await request('GET', `${activeBase}/status?intent=${encodeURIComponent(result.intent)}`, undefined, { retry: 'never' }), activeBase)
      if (resultRef.current && !launchPending(resultRef.current.phase)) {
        sent.current.delete(`retry-start:${result.intent}`)
        sent.current.delete(`restore:${result.intent}`)
      }
    })
  }

  async function cancel() {
    if (!result || pending.current || session.current !== managementGeneration || sent.current.has(`cancel:${result.intent}`)) return
    const activeBase = resultBaseRef.current
    sent.current.add(`cancel:${result.intent}`)
    await action(async () => {
      try { accept(await request('POST', `${activeBase}/cancel`, { intent: result.intent }, { retry: 'never' }), activeBase) }
      catch (error) { setUnknown(true); throw error }
    })
  }

  return <Dialog open onOpenChange={open => { if (!open) onClose() }}>
    <DialogContent className='desktop-launch-dialog w-[min(560px,calc(100vw-32px))]'>
      <DialogHeader className='py-4'><DialogTitle>{recoveryBackup ? t('恢复原凭证') : isRestartOnlyMode ? t('重启客户端') : isIsolatedMode ? t('独立窗口打开') : (result?.hotSwitch || isSwitchOnlyMode) ? t('切换客户端账号') : t('启动客户端')}</DialogTitle></DialogHeader>
      <DialogBody className='gap-4 py-4'>
        <DialogDescription>{recoveryBackup
          ? (isRemoteTarget ? t('关闭远程服务器客户端并恢复上次切换前的登录凭证') : t('关闭客户端并恢复上次切换前的登录凭证'))
          : isRestartOnlyMode
            ? (isRemoteTarget ? t('仅重启远程服务器客户端，不修改登录凭证') : t('仅重启本机客户端，不修改登录凭证'))
            : isIsolatedMode
              ? t('在独立窗口中打开此账号，不影响当前主窗口；技能、规则、插件和 MCP 配置与主环境实时共用')
              : effectiveMode === 'switch_only' && !switchOnly
                ? (isRemoteTarget ? t('仅替换远程服务器客户端的登录凭证，不关闭也不重启客户端') : t('仅替换本机客户端的登录凭证，不关闭也不重启客户端'))
                : result?.hotSwitch
                  ? t('在线切换当前客户端的登录账号，无需重启')
                  : switchOnly
                    ? (isRemoteTarget ? t('将远程服务器上的客户端切换到此账号，不自动启动') : t('将本机客户端切换到此账号，不自动启动'))
                    : (isRemoteTarget ? t('将远程服务器上的客户端切换到此账号后启动') : t('将本机客户端切换到此账号后启动'))}</DialogDescription>
        <dl className='grid grid-cols-[84px_minmax(0,1fr)] gap-x-3 gap-y-2 text-sm'>
          <dt className='text-muted-foreground'>{t('账号')}</dt><dd className='break-words'>{name}</dd>
          {remoteMode ? <>
            <dt className='self-center text-muted-foreground'>{t('切换目标')}</dt>
            <dd className='flex flex-col gap-1'>
              {canChangeTarget ? <Select value={target} onValueChange={value => {
                if (value !== 'local' && value !== 'remote') return
                if (value === 'local' && !hasLocal) return
                if (value === 'remote' && !hasRemote) return
                if (pending.current) setQueuedTarget(value)
                else applyTarget(value)
              }}>
                <SelectTrigger className='w-full'><SelectValue>{launchTargetLabel(target, t)}</SelectValue></SelectTrigger>
                <SelectContent>
                  <SelectItem value='local' disabled={!hasLocal}>{t('本机')}</SelectItem>
                  <SelectItem value='remote' disabled={!hasRemote}>{t('远程服务器')}</SelectItem>
                </SelectContent>
              </Select> : launchTargetLabel(target, t)}
              {remoteUnavailableReason && !recoveryBackup ? <span className='text-xs text-muted-foreground'>{remoteUnavailableReason}</span> : null}
            </dd>
          </> : null}
          <dt className='self-center text-muted-foreground'>{t('客户端')}</dt><dd>
            {activeClients.length > 1 && !locked && !result?.committed && !result?.started && !result?.restored ? <Select value={client} onValueChange={value => {
              if (value) { if (pending.current) setQueuedClient(value); else setClient(value) }
            }}>
              <SelectTrigger className='w-full'><SelectValue>{activeClient || t('请选择')}</SelectValue></SelectTrigger>
              <SelectContent>{activeClients.map(item => <SelectItem key={item.id} value={item.id}>{item.label}</SelectItem>)}</SelectContent>
            </Select> : activeClient}
          </dd>
          {!recoveryBackup && settings && !settings.switchOnly ? <>
            <dt className='self-center text-muted-foreground'>{t('操作方式')}</dt>
            <dd>
              {canChangeMode ? <Select value={mode} onValueChange={value => {
                if (value === 'switch_and_restart' || value === 'switch_only' || value === 'restart_only' || (value === 'isolated_instance' && canUseIsolated)) {
                  void changeMode(value)
                }
              }}>
                <SelectTrigger className='w-full'><SelectValue>{launchModeLabel(mode, t)}</SelectValue></SelectTrigger>
                <SelectContent>
                  <SelectItem value='switch_and_restart'>{t('更换凭证并重启')}</SelectItem>
                  {canUseIsolated ? <SelectItem value='isolated_instance'>{t('独立窗口打开（多开）')}</SelectItem> : null}
                  <SelectItem value='switch_only'>{t('仅更换凭证')}</SelectItem>
                  <SelectItem value='restart_only'>{t('仅重启')}</SelectItem>
                </SelectContent>
              </Select> : launchModeLabel(effectiveMode, t)}
            </dd>
          </> : null}
          {!isRemoteLocalTarget && result?.proxy.supported && result.proxy.configured && !recoveryBackup && !isSwitchOnlyMode ? <>
            <dt className='self-center text-muted-foreground'>{t('账号代理')}</dt>
            <dd className='flex min-w-0 items-center justify-between gap-3'>
              <span className='flex min-w-0 items-center gap-1.5'>
                <span className='truncate' title={result.proxy.address ? `${result.proxy.label} (${result.proxy.address})` : result.proxy.label}>{launchMessage(result.proxy.label, t)}</span>
                {result.proxy.address && !result.proxy.label.includes(result.proxy.address)
                  ? <span className='shrink-0 text-xs text-muted-foreground'>{result.proxy.address}</span> : null}
              </span>
              <Switch checked={result.proxy.enabled} disabled={locked || result.phase !== 'awaiting_confirmation'}
                aria-label={t('使用账号代理启动')} onCheckedChange={checked => void toggleProxy(checked === true)} />
            </dd>
          </> : null}
          {isRemoteLocalTarget && result?.proxy.supported && !isSwitchOnlyMode ? <>
            <dt className='self-center text-muted-foreground'>{t('本机代理')}</dt>
            <dd className='flex min-w-0 flex-col gap-1'>
              {canChangeLocalProxy ? <Select value={selectedLocalProxyId || NO_LOCAL_PROXY} onValueChange={value => {
                if (value) void selectLocalProxy(value)
              }}>
                <SelectTrigger className='w-full' aria-label={t('选择本机代理')}>
                  <SelectValue>{currentLocalProxyLabel}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={NO_LOCAL_PROXY}>{t('不使用代理')}</SelectItem>
                  {enabledLocalProxies.map(item => (
                    <SelectItem key={item.id} value={item.id}>{localProxyOptionLabel(item, t)}</SelectItem>
                  ))}
                  {selectedLocalProxyId && !enabledLocalProxies.some(item => item.id === selectedLocalProxyId) ? (
                    <SelectItem value={selectedLocalProxyId}>{currentLocalProxyLabel}</SelectItem>
                  ) : null}
                </SelectContent>
              </Select> : <span className='truncate' title={currentLocalProxyLabel}>{currentLocalProxyLabel}</span>}
              {!localProxiesLoading && ((enabledLocalProxies.length === 0 && !selectedLocalProxyId) || (Boolean(openLocalProxies) && (enabledLocalProxies.length === 0 || (result.proxy.enabled && !result.proxy.available)))) ? (
                <span className='flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground'>
                  {enabledLocalProxies.length === 0 && !selectedLocalProxyId ? <span>{t('尚未配置本机代理')}</span> : null}
                  {openLocalProxies ? (
                    <Button type='button' size='xs' variant='ghost' className='h-auto px-1 py-0 text-xs text-primary' onClick={openLocalProxies}>
                      {t('前往配置')}
                    </Button>
                  ) : null}
                </span>
              ) : null}
              {localProxiesError ? <span className='text-xs text-warning'>{localProxiesError}</span> : null}
            </dd>
          </> : null}
          {!recoveryBackup && settings && !settings.switchOnly && !isSwitchOnlyMode ? <>
            <dt className='self-center text-muted-foreground'><label htmlFor={argsInput}>{t('启动参数')}</label></dt>
            <dd className='flex min-w-0 items-center gap-2'>
              <Input id={argsInput} className='min-w-0 flex-1 font-mono text-xs' value={args}
                disabled={locked || !!result?.committed || !!result?.restored}
                placeholder={t('例如 --remote-debugging-port=0')}
                onChange={event => setArgs(event.currentTarget.value)}
                onKeyDown={event => {
                  if (event.key === 'Enter' && argsDirty && !locked && !result?.committed && !result?.restored) {
                    event.preventDefault()
                    void saveArgs()
                  }
                }} />
              {argsDirty && !result?.committed && !result?.restored ? <Button size='sm' variant='outline' disabled={locked} onClick={() => void saveArgs()}>{t('保存')}</Button> : null}
            </dd>
          </> : null}
        </dl>
        {settings && (showPath || !result) ? <div className='flex flex-col gap-2'>
          <Label htmlFor={pathInput}>{t('程序位置')}</Label>
          <div className='flex items-center gap-2'><Input id={pathInput} className='min-w-0 flex-1' value={path} disabled={locked}
            placeholder={isRemoteTarget ? t('输入远程服务器上的客户端程序路径') : t('选择本机客户端程序')} onChange={event => setPath(event.currentTarget.value)} />
            {!isRemoteTarget ? <Button variant='outline' disabled={locked} onClick={() => void action(async () => {
              const picked = await pickProgram(path)
              if (!picked.canceled && picked.path) setPath(picked.path)
            })}>{t('选择')}</Button> : null}</div>
          <div className='flex items-center gap-2'>
            <Button size='sm' variant='outline' disabled={locked} onClick={() => void savePath()}>{t('保存并继续')}</Button>
            <Button size='sm' variant='ghost' disabled={locked} onClick={() => { setPath(''); void action(async () => {
              const payload = settings.switchOnly
                ? { selection, path: '', revision: settings.revision }
                : { selection, path: '', args: args.trim(), revision: settings.revision }
              await request('PATCH', `${basePath}/settings`, payload, { retry: 'never' })
              const loaded = await load()
              if (alive.current && loaded && !loaded.detected && !loaded.error) {
                setNotice(isRemoteTarget
                  ? t('未在远程服务器上自动探测到客户端程序，请手动输入路径')
                  : t('未在本机自动探测到客户端程序，请手动选择或输入路径'))
              }
            }) }}>{t('自动探测')}</Button>
          </div>
          {settings.error
            ? <p className='text-xs text-warning'>{launchMessage(settings.error, t)}</p>
            : !settings.detected && !notice
              ? <p className='text-xs text-muted-foreground'>{isRemoteTarget
                ? t('未在远程服务器上自动探测到该客户端，请手动输入程序路径')
                : t('未在本机自动探测到该客户端，请手动选择或输入程序路径')}</p>
              : null}
        </div> : null}
        {result ? <>
          {!showPath ? <div className='flex min-w-0 items-start justify-between gap-2 text-xs text-muted-foreground'>
            <span className='break-all'>{result.executable}</span>
            {!locked && !result.committed && !recoveryBackup ? <Button size='xs' variant='ghost' onClick={() => setShowPath(true)}>{t('更改')}</Button> : null}
          </div> : null}
          {result.phase === 'awaiting_confirmation' ? <>
            {!isRestartOnlyMode && result.resources.length > 0 ? <div className='flex flex-col gap-2 border-y border-hairline py-3 text-xs'>
              <span className='font-medium text-foreground'>{t('本次凭证修改范围')}</span>
              {result.resources.map(resource => <div key={resource.id} className='flex flex-col gap-1'>
                <span>{t(resource.label)}</span><span className='break-all text-muted-foreground'>{launchMessage(resource.location, t)}</span>
              </div>)}
            </div> : null}
            <p className='text-xs text-muted-foreground'>{recoveryBackup
              ? t('仅恢复备份中的登录凭证，完成后客户端保持关闭')
              : isRestartOnlyMode
                ? t('确认后将直接重启客户端（未运行时直接启动），不会修改任何登录凭证')
                : isIsolatedMode
                  ? t('确认后仅向该账号的独立隔离目录写入登录凭证，不改动系统凭据库与主窗口账号；不会改变反代优先级')
                  : effectiveMode === 'switch_only' && !result.switchOnly
                    ? t('确认后仅备份并替换上述登录凭证，不会关闭或重启客户端；不会改变反代优先级')
                    : result.hotSwitch
                      ? t('确认后将备份并替换上述登录凭证，仅重载后台服务，已打开的窗口与内容保持不变')
                      : result.switchOnly
                        ? t('确认后将备份并替换上述登录凭证，不会自动启动客户端；不会改变反代优先级')
                        : t('确认后将备份并替换上述登录凭证；不会改变反代优先级')}</p>
            {launchWarnings.map(warning => (
              <Alert key={warning.code} variant='warning'>{launchMessage(warning.message, t)}</Alert>
            ))}
            {result.proxy.enabled && !result.proxy.available && result.proxy.error && !recoveryBackup && !isSwitchOnlyMode
              ? <Alert variant='warning'>{launchMessage(result.proxy.error, t)}</Alert> : null}
            {result.requiresRestart && !result.hotSwitch && !recoveryBackup ? <Alert variant='warning'>{isIsolatedMode
              ? t('该账号的独立窗口正在运行，继续将关闭并重启该独立窗口（不影响主窗口和其他窗口），请先保存未完成的内容')
              : result.switchOnly
                ? t('客户端正在运行，继续会关闭客户端后切换，请先保存未完成的内容')
                : t('客户端正在运行，继续会关闭并重启，请先保存未完成的内容')}</Alert> : null}
            {result.pendingBackup && !recoveryBackup && !isRestartOnlyMode ? <Alert variant='warning'>{t('上次切换未完整结束，请先恢复原凭证')}</Alert> : null}
          </> : <div role='status' className='flex flex-col gap-2'>
            <p className='flex items-center gap-2 text-sm'>{processing ? <Spinner className='size-4' /> : null}{launchPhaseText(result.phase, t, isSwitchOnlyMode)}</p>
            {result.message && launchMessage(result.message, t) !== launchPhaseText(result.phase, t, isSwitchOnlyMode)
              ? <p className={`text-xs ${result.error ? 'text-warning' : 'text-muted-foreground'}`}>{launchMessage(result.message, t)}</p> : null}
          </div>}
        </> : null}
        {busy && !processing ? <p role='status' className='flex items-center gap-2 text-xs text-muted-foreground'><Spinner />{t('正在读取客户端状态')}</p> : null}
        {restoreConfirm ? <Alert variant='warning'>{t('恢复会关闭客户端，请先保存未完成的内容；恢复完成后不会自动启动')}</Alert> : null}
        {restartConfirm ? <Alert variant='warning'>{t('重启会关闭当前客户端，请先保存未完成的内容')}</Alert> : null}
        {notice ? <Alert variant='warning'>{notice}</Alert> : null}
        {unknown && result ? <Button size='sm' variant='outline' className='self-start' disabled={busy} onClick={() => void readStatus()}>{t('查询本次状态')}</Button> : null}
      </DialogBody>
      <DialogFooter className='flex-wrap gap-2 py-4'>
        {processing && !busy ? <Button variant='outline' onClick={() => void cancel()}>{t('取消')}</Button> : null}
        {restoreConfirm && !locked ? <Button variant='outline' onClick={() => setRestoreConfirm(false)}>{t('取消')}</Button> : null}
        {restartConfirm && !locked ? <Button variant='outline' onClick={() => setRestartConfirm(false)}>{t('取消')}</Button> : null}
        <Button variant='outline' onClick={onClose}>{t('关闭')}</Button>
        {result && !locked && !unknown && result.canRestore && !restoreConfirm && !restartConfirm ? <Button variant='outline'
          onClick={() => setRestoreConfirm(true)}>{t('恢复原凭证')}</Button> : null}
        {restoreConfirm && !locked && !unknown ? <Button onClick={() => { setRestoreConfirm(false); void execute('restore') }}>
          {t('关闭客户端并恢复原凭证')}</Button> : null}
        {result?.canRetryStart && !locked && !unknown && !restoreConfirm && !restartConfirm ? (
          result.running ? <Button onClick={() => setRestartConfirm(true)}>{t('关闭并重启客户端')}</Button>
            : <Button onClick={() => void execute('retry-start')}>{t('重试启动')}</Button>
        ) : null}
        {restartConfirm && !locked && !unknown ? <Button onClick={() => { setRestartConfirm(false); void execute('retry-start') }}>
          {t('确认关闭并重启')}</Button> : null}
        {result?.phase === 'awaiting_confirmation' && !result.pendingBackup && !showPath && !restoreConfirm && !restartConfirm ? <>
          <Button
            variant={hasReloginWarning && onRelogin ? 'outline' : 'default'}
            disabled={locked || unknown || sent.current.has(`confirm:${result.intent}`) || result.remainingMs === 0 || (result.proxy.enabled && !result.proxy.available)}
            onClick={() => void execute('confirm')}>{isRestartOnlyMode
              ? (result.requiresRestart ? t('重启客户端') : t('启动客户端'))
              : isIsolatedMode
                ? (hasReloginWarning && onRelogin
                    ? (result.requiresRestart ? t('仍要重启独立窗口') : t('仍要打开独立窗口'))
                    : (result.requiresRestart ? t('重启独立窗口') : t('打开独立窗口')))
                : hasReloginWarning && onRelogin
                  ? (effectiveMode === 'switch_only' && !result.switchOnly
                      ? t('仍要仅更换凭证')
                      : result.hotSwitch || result.switchOnly
                        ? t('仍要切换')
                        : result.requiresRestart
                          ? t('仍要切换并重启')
                          : t('仍要切换并启动'))
                  : effectiveMode === 'switch_only' && !result.switchOnly
                    ? t('仅更换凭证')
                    : result.hotSwitch
                      ? t('立即切换')
                      : result.switchOnly
                        ? (result.requiresRestart ? t('关闭并切换') : t('立即切换'))
                        : result.requiresRestart
                          ? t('切换并重启')
                          : t('切换并启动')}</Button>
          {hasReloginWarning && onRelogin ? <Button disabled={locked} onClick={onRelogin}>{t('重新登录')}</Button> : null}
        </> : null}
      </DialogFooter>
    </DialogContent>
  </Dialog>
}
