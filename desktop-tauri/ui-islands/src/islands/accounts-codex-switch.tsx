import * as React from 'react'
import {
  Alert, Badge, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogDescription,
  DialogFooter, DialogHeader, DialogTitle, Field, FieldDescription, FieldLabel,
  Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Spinner,
} from '@ui'
import { t } from '../i18n'
import { api } from './plugins-shared'
import { displayNameOf, providerOf } from './accounts-domain'
import { errorMessage, toast, type AccountRecord } from './accounts-shared'

type DetectedDesktopClient = {
  found: boolean
  kind: string
  label: string
  executable?: string | null
  packageFamilyName?: string | null
  appId?: string | null
  executionAlias?: string | null
  packageVersion?: string | null
  running: boolean
  supportsProxyLaunch: boolean
}

type CodexAccountProxyState = {
  supported: boolean
  configured: boolean
  enabled: boolean
  available: boolean
  direct: boolean
  label: string
  address: string
  error?: string | null
}

type CodexClientStatus = {
  codexHome: string
  authFileExists: boolean
  configFileExists: boolean
  activeAccountId?: string | null
  activeEmail?: string | null
  credentialsStore: string
  keyringMayOverride: boolean
  gatewayTakeoverActive: boolean
  activeModelProvider?: string | null
  currentServiceTier?: string | null
  platform?: string
  desktopClient?: DetectedDesktopClient | null
  accountProxy?: CodexAccountProxyState | null
}

type PoolProxyItem = {
  id: string
  name?: string
  enabled?: boolean
  protocol?: string
  host?: string
  port?: number | null
  username?: string
  password?: string
  nonDirect?: boolean
  resolveError?: string | null
  resolved?: {
    protocol?: string
    host?: string
    port?: number | null
  } | null
}

type SwitchResult = {
  ok: boolean
  codexHome?: string
  restarted?: boolean
  launchMethod?: string | null
  proxyApplied?: {
    mode?: string
    label?: string
    address?: string
  } | null
  warnings?: string[]
  status?: CodexClientStatus | null
}

type NativeDesktopWindow = {
  wbServerConnection?: string
  workbuddyDesktop?: {
    pickDesktopClient?: (path?: string) => Promise<{ canceled: boolean; path?: string }>
  }
}

const PROXY_FOLLOW_ACCOUNT = '__account__'
const PROXY_DIRECT = '__direct__'
const STORAGE_KEY_DESKTOP_EXE = 'agent2api.codexSwitch.desktopExecutable'
const STORAGE_KEY_LAUNCH_ARGS = 'agent2api.codexSwitch.launchArgs'

function readStorage(key: string): string {
  try {
    return window.localStorage.getItem(key) || ''
  } catch {
    return ''
  }
}

function writeStorage(key: string, value: string): void {
  try {
    if (value) window.localStorage.setItem(key, value)
    else window.localStorage.removeItem(key)
  } catch {
    // 忽略受限存储环境
  }
}

function poolProxyAddress(item: PoolProxyItem): string {
  const host = item.resolved?.host || item.host || ''
  const port = item.resolved?.port ?? item.port
  if (!host || !port) return ''
  return host.includes(':') && !host.startsWith('[') ? `[${host}]:${port}` : `${host}:${port}`
}

function poolProxyUnavailableReason(item: PoolProxyItem): string {
  if (item.enabled === false) return t('所选代理已禁用，请先启用或改用其他代理')
  if (item.resolveError) return item.resolveError
  if (item.nonDirect) return t('非直连链式代理不支持带入客户端启动，请关闭代理开关或改用普通 HTTP 代理')
  if (item.username || item.password) return t('带账号密码的代理不支持带入客户端启动，请关闭代理开关或改用无认证 HTTP 代理')
  const proto = (item.resolved?.protocol || item.protocol || '').toLowerCase()
  if (proto && proto !== 'http') return t('SOCKS5 代理不支持带入客户端启动，请关闭代理开关或改用 HTTP 代理')
  if (!poolProxyAddress(item)) return t('所选代理地址或端口配置无效')
  return ''
}

function poolProxyOptionLabel(item: PoolProxyItem): string {
  const base = item.name || item.id
  const addr = poolProxyAddress(item)
  const parts = [base]
  if (addr && !base.includes(addr)) parts.push(`(${addr})`)
  if (item.resolveError) parts.push(`· ${t('不可用')}`)
  else if (item.nonDirect) parts.push(`· ${t('非直连')}`)
  else if (item.username || item.password) parts.push(`· ${t('需认证')}`)
  else {
    const proto = (item.resolved?.protocol || item.protocol || '').toLowerCase()
    if (proto && proto !== 'http') parts.push(`· ${proto.toUpperCase()}`)
  }
  return parts.join(' ')
}

let cachedStatus: CodexClientStatus | null = null
let statusFetched = false
let statusInflight: Promise<void> | null = null
const statusListeners = new Set<() => void>()
const publishStatus = () => statusListeners.forEach(fn => fn())

function refreshCodexStatus(force = false) {
  if (statusInflight && !force) return
  statusInflight = api<CodexClientStatus>('GET', '/api/accounts/codex-switch/status', undefined, { retry: 'never' })
    .then(data => {
      cachedStatus = data
      statusFetched = true
      publishStatus()
    })
    .catch(() => {
      statusFetched = true
    })
    .finally(() => {
      statusInflight = null
    })
}

export function useCodexLocalActive(account: AccountRecord): boolean {
  const isCodex = providerOf(account) === 'codex-subscription'
  const status = React.useSyncExternalStore(
    listener => {
      statusListeners.add(listener)
      return () => statusListeners.delete(listener)
    },
    () => cachedStatus,
  )
  React.useEffect(() => {
    if (isCodex && !statusFetched) refreshCodexStatus()
  }, [isCodex])

  if (!isCodex || !status) return false
  const activeEmail = (status.activeEmail || '').trim().toLowerCase()
  const activeAccountId = (status.activeAccountId || '').trim().toLowerCase()
  const candidates = [account.email, account.uid, account.userId, account.account]
    .map(v => (typeof v === 'string' ? v.trim().toLowerCase() : ''))
    .filter(Boolean)
  if (activeEmail && candidates.includes(activeEmail)) return true
  if (activeAccountId && candidates.includes(activeAccountId)) return true
  return false
}

export function CodexSwitchButton({ account }: { account: AccountRecord }) {
  const [open, setOpen] = React.useState(false)
  if (providerOf(account) !== 'codex-subscription') return null
  const unavailable = account.hasCredentials === false || account.needsRelogin === true || account.available === false
  return (
    <>
      <Button
        variant='outline'
        size='xs'
        disabled={unavailable}
        title={unavailable
          ? t('该账号凭证不完整或需要重新登录，无法切号')
          : t('将该 Codex 账号的官方登录态切换到本机客户端（支持备份回滚）')}
        onClick={() => setOpen(true)}
      >
        {t('切号')}
      </Button>
      {open ? <CodexSwitchDialog account={account} onClose={() => setOpen(false)} /> : null}
    </>
  )
}

function CodexSwitchDialog({ account, onClose }: { account: AccountRecord; onClose: () => void }) {
  const native = window as unknown as NativeDesktopWindow
  const canPickLocalExe = Boolean(!native.wbServerConnection && native.workbuddyDesktop?.pickDesktopClient)

  const [loading, setLoading] = React.useState(true)
  const [submitting, setSubmitting] = React.useState(false)
  const [status, setStatus] = React.useState<CodexClientStatus | null>(cachedStatus)
  const [error, setError] = React.useState('')
  const [codexHome, setCodexHome] = React.useState(cachedStatus?.codexHome || '')
  const [mode, setMode] = React.useState<'switch_only' | 'switch_and_restart'>('switch_only')
  const [serviceTier, setServiceTier] = React.useState<string>(() => account.codexServiceTier || '')
  const [ensureFileStore, setEnsureFileStore] = React.useState(true)
  const [switchToOfficialAuth, setSwitchToOfficialAuth] = React.useState(false)

  const [proxyChoice, setProxyChoice] = React.useState<string>(PROXY_FOLLOW_ACCOUNT)
  const [poolProxies, setPoolProxies] = React.useState<PoolProxyItem[]>([])
  const [desktopExe, setDesktopExe] = React.useState<string>(() => readStorage(STORAGE_KEY_DESKTOP_EXE))
  const desktopExeRef = React.useRef(desktopExe)
  desktopExeRef.current = desktopExe
  const [showCustomExe, setShowCustomExe] = React.useState<boolean>(() => Boolean(readStorage(STORAGE_KEY_DESKTOP_EXE)))
  const [launchArgs, setLaunchArgs] = React.useState<string>(() => readStorage(STORAGE_KEY_LAUNCH_ARGS))

  const inspect = React.useCallback(async (dir?: string, exeOverride?: string) => {
    setLoading(true)
    setError('')
    try {
      const params = new URLSearchParams()
      const trimmedDir = dir?.trim()
      const trimmedExe = exeOverride !== undefined ? exeOverride.trim() : desktopExeRef.current.trim()
      if (trimmedDir) params.set('codexHome', trimmedDir)
      params.set('accountId', account.id)
      if (trimmedExe) params.set('desktopExecutable', trimmedExe)
      const q = params.toString() ? `?${params.toString()}` : ''
      const data = await api<CodexClientStatus>('GET', `/api/accounts/codex-switch/status${q}`, undefined, { retry: 'never' })
      setStatus(data)
      if (!trimmedDir) setCodexHome(data.codexHome)
      if (data.gatewayTakeoverActive) setSwitchToOfficialAuth(false)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setLoading(false)
    }
  }, [account.id])

  React.useEffect(() => {
    void inspect()
  }, [inspect])

  React.useEffect(() => {
    if (mode !== 'switch_and_restart') return
    let cancelled = false
    void api<{ items?: PoolProxyItem[] }>('GET', '/api/proxies/pool', undefined, { retry: 'never' })
      .then(data => {
        if (cancelled) return
        const items = Array.isArray(data?.items) ? data.items : []
        setPoolProxies(items.filter(item => item.enabled !== false))
      })
      .catch(() => {
        // 代理池加载失败时不阻断基本切号
      })
    return () => { cancelled = true }
  }, [mode])

  const desktopClient = status?.desktopClient || null
  const accountProxy = status?.accountProxy || null
  const supportsProxyLaunch = desktopClient ? desktopClient.supportsProxyLaunch : status?.platform === 'windows' || status?.platform === 'macos'
  const selectedPoolProxy = proxyChoice !== PROXY_FOLLOW_ACCOUNT && proxyChoice !== PROXY_DIRECT
    ? poolProxies.find(item => item.id === proxyChoice) || null
    : null

  const proxyWarning = React.useMemo(() => {
    if (mode !== 'switch_and_restart' || !supportsProxyLaunch) return ''
    if (proxyChoice === PROXY_DIRECT) return ''
    if (proxyChoice === PROXY_FOLLOW_ACCOUNT) {
      if (accountProxy?.configured && !accountProxy.available) {
        return accountProxy.error || t('当前账号代理不支持带入客户端启动，请改选「不使用代理（直连）」或无认证 HTTP 代理')
      }
      return ''
    }
    if (selectedPoolProxy) return poolProxyUnavailableReason(selectedPoolProxy)
    return t('所选代理不存在或已禁用，请重新选择')
  }, [mode, supportsProxyLaunch, proxyChoice, accountProxy, selectedPoolProxy])

  const followAccountLabel = React.useMemo(() => {
    if (!accountProxy) return t('跟随账号代理 / 系统默认')
    if (accountProxy.direct) return t('跟随账号设置 · 不使用代理（直连）')
    if (accountProxy.configured) {
      const addr = accountProxy.address && !accountProxy.label.includes(accountProxy.address)
        ? ` (${accountProxy.address})`
        : ''
      const suffix = accountProxy.available ? '' : ` · ${t('不支持')}`
      return t('跟随账号代理 · {label}{addr}{suffix}', {
        label: accountProxy.label || t('账号代理'),
        addr,
        suffix,
      })
    }
    return t('跟随系统默认网络（账号未配置代理）')
  }, [accountProxy])

  const selectedProxyLabel = React.useMemo(() => {
    if (proxyChoice === PROXY_FOLLOW_ACCOUNT) return followAccountLabel
    if (proxyChoice === PROXY_DIRECT) return t('不使用代理（直连）')
    if (selectedPoolProxy) return poolProxyOptionLabel(selectedPoolProxy)
    return proxyChoice
  }, [proxyChoice, followAccountLabel, selectedPoolProxy])

  const handlePickExe = async () => {
    const pick = native.workbuddyDesktop?.pickDesktopClient
    if (!pick) return
    try {
      const picked = await pick(desktopExe.trim() || desktopClient?.executable || undefined)
      if (!picked.canceled && picked.path) {
        const next = picked.path.trim()
        setDesktopExe(next)
        writeStorage(STORAGE_KEY_DESKTOP_EXE, next)
        void inspect(codexHome, next)
      }
    } catch (err) {
      toast(errorMessage(err), 'err')
    }
  }

  const handleSubmit = async () => {
    if (submitting || Boolean(proxyWarning)) return
    setSubmitting(true)
    const trimmedExe = desktopExe.trim()
    const trimmedArgs = launchArgs.trim()
    writeStorage(STORAGE_KEY_DESKTOP_EXE, trimmedExe)
    writeStorage(STORAGE_KEY_LAUNCH_ARGS, trimmedArgs)

    const payload: Record<string, unknown> = {
      mode,
      codexHome: codexHome.trim() || undefined,
      serviceTier: serviceTier || undefined,
      ensureFileStore,
      switchToOfficialAuth,
    }
    if (mode === 'switch_and_restart') {
      if (trimmedExe) payload.desktopExecutable = trimmedExe
      if (trimmedArgs) payload.launchArgs = trimmedArgs
      if (supportsProxyLaunch) {
        if (proxyChoice === PROXY_DIRECT) {
          payload.useProxy = false
        } else if (proxyChoice === PROXY_FOLLOW_ACCOUNT) {
          if (accountProxy?.configured) payload.useProxy = true
        } else {
          payload.useProxy = true
          payload.proxyId = proxyChoice
        }
      }
    }

    try {
      const res = await api<SwitchResult>(
        'POST',
        `/api/accounts/${encodeURIComponent(account.id)}/codex-switch`,
        payload,
        { retry: 'never' },
      )
      if (res.status) {
        cachedStatus = res.status
        publishStatus()
      } else {
        refreshCodexStatus(true)
      }
      const warnText = Array.isArray(res.warnings) && res.warnings.length ? `（${res.warnings.join('；')}）` : ''
      if (mode === 'switch_and_restart') {
        if (res.restarted) {
          const proxyNote = res.proxyApplied?.mode === 'proxy' && res.proxyApplied.address
            ? t('，已注入代理 {address}', { address: res.proxyApplied.address })
            : res.proxyApplied?.mode === 'direct'
              ? t('，已使用直连启动')
              : ''
          toast(t('已切换 Codex 客户端登录态到「{name}」并重启客户端{proxy}{warn}', {
            name: displayNameOf(account) || account.id,
            proxy: proxyNote,
            warn: warnText,
          }), 'ok')
        } else {
          toast(t('已切换 Codex 登录态到「{name}」，但客户端未自动重启{warn}', {
            name: displayNameOf(account) || account.id,
            warn: warnText,
          }), 'warn')
        }
      } else {
        toast(t('已切换 Codex 客户端登录态到「{name}」{warn}', {
          name: displayNameOf(account) || account.id,
          warn: warnText,
        }), 'ok')
      }
      onClose()
    } catch (err) {
      toast(t('切换 Codex 账号失败：{message}', { message: errorMessage(err) }), 'err')
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open onOpenChange={next => { if (!next && !submitting) onClose() }}>
      <DialogContent className='max-w-[540px]'>
        <DialogHeader>
          <DialogTitle>{t('切换 Codex 账号 · {name}', { name: displayNameOf(account) || account.id })}</DialogTitle>
          <DialogDescription>
            {t('将此账号的官方 OAuth 凭证写入 Codex 客户端（切号前先校验刷新令牌，写入失败自动回滚）。')}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='max-h-[65vh] overflow-y-auto space-y-4'>
          {loading ? (
            <div className='flex items-center gap-2 py-4 text-sm text-muted-foreground'>
              <Spinner className='size-4' />
              <span>{t('正在检测本机 Codex 配置状态…')}</span>
            </div>
          ) : error ? (
            <div className='rounded-lg border border-destructive-bd bg-destructive-bg/40 p-3 text-xs text-destructive'>
              {error}
            </div>
          ) : status ? (
            <div className='rounded-lg border border-hairline bg-surface px-3 py-2.5 text-xs space-y-1.5'>
              <div className='flex items-center justify-between gap-2'>
                <span className='text-muted-foreground'>{t('当前客户端登录')}</span>
                <span className='font-medium text-foreground'>
                  {status.activeEmail || status.activeAccountId || t('未检测到登录态')}
                </span>
              </div>
              <div className='flex items-center justify-between gap-2'>
                <span className='text-muted-foreground'>{t('凭据存储模式')}</span>
                <Badge variant={status.keyringMayOverride ? 'warning' : 'secondary'} shape='tag'>
                  {status.credentialsStore || 'auto'}
                </Badge>
              </div>
              {desktopClient ? (
                <div className='flex items-center justify-between gap-2'>
                  <span className='text-muted-foreground'>{t('桌面客户端')}</span>
                  <span className='flex min-w-0 items-center gap-1.5'>
                    <span className='truncate font-medium text-foreground' title={desktopClient.executable || undefined}>
                      {desktopClient.found
                        ? `${desktopClient.label}${desktopClient.packageVersion ? ` v${desktopClient.packageVersion}` : ''}`
                        : t('未自动检测到')}
                    </span>
                    {desktopClient.found ? (
                      <Badge variant={desktopClient.running ? 'warning' : 'secondary'} shape='tag'>
                        {desktopClient.running ? t('运行中') : t('未运行')}
                      </Badge>
                    ) : null}
                  </span>
                </div>
              ) : null}
              {status.gatewayTakeoverActive ? (
                <div className='mt-1.5 rounded border border-warning-bd bg-warning-bg/40 px-2.5 py-2 text-[11px] text-warning'>
                  {t('检测到当前 config.toml 处于网关接管状态（指向 {provider}）。若要直接使用官方登录态，请勾选下方「同时切回官方登录模式」。', {
                    provider: status.activeModelProvider || 'gateway',
                  })}
                </div>
              ) : null}
              {status.keyringMayOverride ? (
                <div className='mt-1.5 rounded border border-warning-bd bg-warning-bg/30 px-2.5 py-2 text-[11px] text-muted-foreground'>
                  {t('当前配置允许从系统凭据库读取旧账号，建议保留下方「切换为文件存储」以确保新写入的 auth.json 立即生效。')}
                </div>
              ) : null}
            </div>
          ) : null}

          <Field>
            <FieldLabel>{t('目标 Codex 配置目录')}</FieldLabel>
            <FieldDescription>{t('留空默认使用本机 ~/.codex 目录，也可指定其他目录。')}</FieldDescription>
            <div className='flex items-center gap-2'>
              <Input value={codexHome} onChange={e => setCodexHome(e.currentTarget.value)} placeholder='~/.codex' />
              <Button variant='outline' size='sm' disabled={loading || submitting} onClick={() => void inspect(codexHome)}>
                {t('检测')}
              </Button>
            </div>
          </Field>

          <Field>
            <FieldLabel>{t('切换模式')}</FieldLabel>
            <Select value={mode} onValueChange={v => setMode(v as 'switch_only' | 'switch_and_restart')}>
              <SelectTrigger className='w-full'>
                <SelectValue>
                  {mode === 'switch_and_restart'
                    ? t('切换凭证并重启客户端（适合 Codex Desktop App）')
                    : t('仅切换凭证（不中断运行中的 Codex CLI）')}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value='switch_only'>{t('仅切换凭证（不中断运行中的 Codex CLI）')}</SelectItem>
                <SelectItem value='switch_and_restart'>{t('切换凭证并重启客户端（适合 Codex Desktop App）')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>

          {mode === 'switch_and_restart' ? (
            <div className='space-y-3 rounded-lg border border-hairline bg-surface/60 p-3'>
              {desktopClient?.running ? (
                <Alert variant='warning'>
                  {t('桌面客户端正在运行，确认后将先彻底关闭客户端再写入新凭证并重启，请先保存未完成的内容。')}
                </Alert>
              ) : null}

              {supportsProxyLaunch ? (
                <Field>
                  <FieldLabel>{t('重启时客户端代理')}</FieldLabel>
                  <Select value={proxyChoice} onValueChange={v => { if (v) setProxyChoice(v) }}>
                    <SelectTrigger className='w-full'>
                      <SelectValue>{selectedProxyLabel}</SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value={PROXY_FOLLOW_ACCOUNT}>{followAccountLabel}</SelectItem>
                      <SelectItem value={PROXY_DIRECT}>{t('不使用代理（直连）')}</SelectItem>
                      {poolProxies.map(item => (
                        <SelectItem key={item.id} value={item.id}>{poolProxyOptionLabel(item)}</SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  {proxyWarning ? (
                    <Alert variant='warning' className='mt-2'>{proxyWarning}</Alert>
                  ) : null}
                </Field>
              ) : null}

              {desktopClient?.found && !showCustomExe ? (
                <div className='flex items-start justify-between gap-2 text-xs text-muted-foreground'>
                  <span className='break-all'>{desktopClient.executable}</span>
                  <Button
                    type='button'
                    size='xs'
                    variant='ghost'
                    disabled={submitting}
                    onClick={() => setShowCustomExe(true)}
                  >
                    {t('更改')}
                  </Button>
                </div>
              ) : (
                <Field>
                  <FieldLabel>{t('客户端程序路径（可选）')}</FieldLabel>
                  <FieldDescription>
                    {t('留空自动探测微软商店版 ChatGPT / Codex 桌面端；非商店版或自定义安装时可手动指定。')}
                  </FieldDescription>
                  <div className='flex items-center gap-2'>
                    <Input
                      value={desktopExe}
                      onChange={e => setDesktopExe(e.currentTarget.value)}
                      placeholder={t('留空自动探测，或填写客户端可执行文件路径')}
                    />
                    {canPickLocalExe ? (
                      <Button type='button' variant='outline' size='sm' disabled={submitting} onClick={() => void handlePickExe()}>
                        {t('选择')}
                      </Button>
                    ) : null}
                    {desktopExe.trim() ? (
                      <Button
                        type='button'
                        variant='ghost'
                        size='sm'
                        disabled={submitting}
                        onClick={() => {
                          setDesktopExe('')
                          writeStorage(STORAGE_KEY_DESKTOP_EXE, '')
                          setShowCustomExe(false)
                          void inspect(codexHome, '')
                        }}
                      >
                        {t('自动探测')}
                      </Button>
                    ) : null}
                  </div>
                </Field>
              )}

              <Field>
                <FieldLabel>{t('附加启动参数（可选）')}</FieldLabel>
                <Input
                  className='font-mono text-xs'
                  value={launchArgs}
                  onChange={e => setLaunchArgs(e.currentTarget.value)}
                  placeholder={t('例如 --remote-debugging-port=0')}
                />
              </Field>
            </div>
          ) : null}

          <Field>
            <FieldLabel>{t('同步推理速度偏好')}</FieldLabel>
            <Select value={serviceTier || '__keep__'} onValueChange={v => setServiceTier(!v || v === '__keep__' ? '' : v)}>
              <SelectTrigger className='w-full'>
                <SelectValue>
                  {serviceTier === 'priority' ? t('快速 (Fast)')
                    : serviceTier === 'ultrafast' ? t('超高速 (Ultrafast)')
                      : serviceTier === 'default' ? t('标准 (Standard)')
                        : t('保持客户端原设置不变')}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value='__keep__'>{t('保持客户端原设置不变')}</SelectItem>
                <SelectItem value='default'>{t('标准 (Standard)')}</SelectItem>
                <SelectItem value='priority'>{t('快速 (Fast)')}</SelectItem>
                <SelectItem value='ultrafast'>{t('超高速 (Ultrafast)')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>

          <div className='space-y-2.5 pt-1'>
            <label className='flex items-start gap-2 text-xs cursor-pointer'>
              <Checkbox checked={ensureFileStore} onCheckedChange={v => setEnsureFileStore(Boolean(v))} />
              <span className='text-foreground'>
                {t('写入 cli_auth_credentials_store = "file"，避免系统凭据库里的旧号覆盖本次切号')}
              </span>
            </label>
            {status?.gatewayTakeoverActive ? (
              <label className='flex items-start gap-2 text-xs cursor-pointer'>
                <Checkbox checked={switchToOfficialAuth} onCheckedChange={v => setSwitchToOfficialAuth(Boolean(v))} />
                <span className='text-foreground'>
                  {t('同时切回官方登录模式（取消网关接管指向，直接用官方客户端订阅额度）')}
                </span>
              </label>
            ) : null}
          </div>
        </DialogBody>

        <DialogFooter>
          <Button variant='outline' size='sm' disabled={submitting} onClick={onClose}>
            {t('取消')}
          </Button>
          <Button
            variant='default'
            size='sm'
            disabled={loading || submitting || Boolean(proxyWarning)}
            onClick={() => void handleSubmit()}
          >
            {submitting ? <Spinner className='size-3.5' /> : null}
            <span>{mode === 'switch_and_restart' ? t('切号并重启') : t('确认切号')}</span>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
