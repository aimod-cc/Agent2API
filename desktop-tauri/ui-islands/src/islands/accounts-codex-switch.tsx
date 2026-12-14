import * as React from 'react'
import {
  Badge, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogDescription,
  DialogFooter, DialogHeader, DialogTitle, Field, FieldDescription, FieldLabel,
  Input, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Spinner,
} from '@ui'
import { t } from '../i18n'
import { api } from './plugins-shared'
import { displayNameOf, providerOf } from './accounts-domain'
import { errorMessage, toast, type AccountRecord } from './accounts-shared'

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
}

type SwitchResult = {
  ok: boolean
  codexHome?: string
  restarted?: boolean
  warnings?: string[]
  status?: CodexClientStatus | null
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
  const [loading, setLoading] = React.useState(true)
  const [submitting, setSubmitting] = React.useState(false)
  const [status, setStatus] = React.useState<CodexClientStatus | null>(cachedStatus)
  const [error, setError] = React.useState('')
  const [codexHome, setCodexHome] = React.useState(cachedStatus?.codexHome || '')
  const [mode, setMode] = React.useState<'switch_only' | 'switch_and_restart'>('switch_only')
  const [serviceTier, setServiceTier] = React.useState<string>(() => account.codexServiceTier || '')
  const [ensureFileStore, setEnsureFileStore] = React.useState(true)
  const [switchToOfficialAuth, setSwitchToOfficialAuth] = React.useState(false)

  const inspect = React.useCallback(async (dir?: string) => {
    setLoading(true)
    setError('')
    try {
      const q = dir && dir.trim() ? `?codexHome=${encodeURIComponent(dir.trim())}` : ''
      const data = await api<CodexClientStatus>('GET', `/api/accounts/codex-switch/status${q}`, undefined, { retry: 'never' })
      setStatus(data)
      if (!dir) setCodexHome(data.codexHome)
      if (data.gatewayTakeoverActive) setSwitchToOfficialAuth(false)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setLoading(false)
    }
  }, [])

  React.useEffect(() => {
    void inspect()
  }, [inspect])

  const handleSubmit = async () => {
    if (submitting) return
    setSubmitting(true)
    try {
      const res = await api<SwitchResult>(
        'POST',
        `/api/accounts/${encodeURIComponent(account.id)}/codex-switch`,
        {
          mode,
          codexHome: codexHome.trim() || undefined,
          serviceTier: serviceTier || undefined,
          ensureFileStore,
          switchToOfficialAuth,
        },
        { retry: 'never' },
      )
      if (res.status) {
        cachedStatus = res.status
        publishStatus()
      } else {
        refreshCodexStatus(true)
      }
      const warnText = Array.isArray(res.warnings) && res.warnings.length ? `（${res.warnings.join('；')}）` : ''
      toast(t('已切换 Codex 客户端登录态到「{name}」{warn}', {
        name: displayNameOf(account) || account.id,
        warn: warnText,
      }), 'ok')
      onClose()
    } catch (err) {
      toast(t('切换 Codex 账号失败：{message}', { message: errorMessage(err) }), 'err')
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open onOpenChange={next => { if (!next && !submitting) onClose() }}>
      <DialogContent className='max-w-[520px]'>
        <DialogHeader>
          <DialogTitle>{t('切换 Codex 账号 · {name}', { name: displayNameOf(account) || account.id })}</DialogTitle>
          <DialogDescription>
            {t('将此账号的官方 OAuth 凭证写入 Codex 客户端（切号前先校验刷新令牌，写入失败自动回滚）。')}
          </DialogDescription>
        </DialogHeader>

        <DialogBody className='max-h-[62vh] overflow-y-auto space-y-4'>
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
          <Button variant='default' size='sm' disabled={loading || submitting} onClick={() => void handleSubmit()}>
            {submitting ? <Spinner className='size-3.5' /> : null}
            <span>{t('确认切号')}</span>
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
