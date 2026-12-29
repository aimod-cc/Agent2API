import * as React from 'react'
import {
  Alert,
  AlertDescription,
  Button,
  Card,
  Field,
  FieldDescription,
  FieldLabel,
  Input,
  SegmentedControl,
  Spinner,
  Verification,
} from '@ui'
import { TurnstileWidget } from '../../../ui-shared/turnstile-widget'
import { solve, type Challenge } from '../../../ui-shared/altcha'
import { t } from '../i18n'
import {
  action,
  connectionBridge,
  displayName,
  insecurePublic,
  message,
  type DesktopTarget,
  type Probe,
} from './desktop-connection'

function GoogleIcon() {
  return (
    <svg width='16' height='16' viewBox='0 0 24 24' aria-hidden='true'>
      <path fill='#4285F4' d='M23.745 12.27c0-.7-.06-1.4-.19-2.07H12v4.51h6.6c-.29 1.52-1.14 2.82-2.4 3.68v3.05h3.88c2.27-2.09 3.665-5.17 3.665-9.17Z' />
      <path fill='#34A853' d='M12 24c3.24 0 5.95-1.08 7.93-2.91l-3.88-3.05c-1.08.72-2.45 1.16-4.05 1.16-3.12 0-5.77-2.11-6.72-4.96H1.29v3.14C3.26 21.3 7.31 24 12 24Z' />
      <path fill='#FBBC05' d='M5.28 14.24c-.24-.72-.38-1.49-.38-2.24s.14-1.52.38-2.24V6.62H1.29C.47 8.24 0 10.06 0 12s.47 3.76 1.29 5.38l3.99-3.14Z' />
      <path fill='#EA4335' d='M12 4.75c1.77 0 3.35.61 4.6 1.8l3.42-3.42C17.95 1.19 15.24 0 12 0 7.31 0 3.26 2.7 1.29 6.62l3.99 3.14c.95-2.85 3.6-4.96 6.72-4.96Z' />
    </svg>
  )
}

function GithubIcon() {
  return (
    <svg width='16' height='16' viewBox='0 0 24 24' fill='currentColor' aria-hidden='true'>
      <path d='M12 .297c-6.63 0-12 5.373-12 12 0 5.303 3.438 9.8 8.205 11.385.6.113.82-.258.82-.577 0-.285-.01-1.04-.015-2.04-3.338.724-4.042-1.61-4.042-1.61C4.422 18.07 3.633 17.7 3.633 17.7c-1.087-.744.084-.729.084-.729 1.205.084 1.838 1.236 1.838 1.236 1.07 1.835 2.809 1.305 3.495.998.108-.776.417-1.305.76-1.605-2.665-.3-5.466-1.332-5.466-5.93 0-1.31.465-2.38 1.235-3.22-.135-.303-.54-1.523.105-3.176 0 0 1.005-.322 3.3 1.23.96-.267 1.98-.399 3-.405 1.02.006 2.04.138 3 .405 2.28-1.552 3.285-1.23 3.285-1.23.645 1.653.24 2.873.12 3.176.765.84 1.23 1.91 1.23 3.22 0 4.61-2.805 5.625-5.475 5.92.42.36.81 1.096.81 2.22 0 1.606-.015 2.896-.015 3.286 0 .315.21.69.825.57C20.565 22.092 24 17.592 24 12.297c0-6.627-5.373-12-12-12' />
    </svg>
  )
}

function OidcIcon() {
  return (
    <svg width='16' height='16' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path stroke='#F7931E' d='M12 3v17' />
      <path d='M8.5 8.2a6.5 6.5 0 1 0 7 0' />
      <path d='M15.5 8.2V4.5' />
      <path d='M15.5 8.2h3.5' />
    </svg>
  )
}

function RemoteLoginCaptcha({
  base,
  entryPath,
  panel,
  onToken,
}: {
  base: string
  entryPath?: string
  panel: Probe['panel']
  onToken(value: string | null): void
}) {
  const [state, setState] = React.useState<'verifying' | 'verified' | 'error'>('verifying')
  const [retry, setRetry] = React.useState(0)
  const provider = panel.captchaProvider || 'altcha'
  React.useEffect(() => {
    if (provider !== 'altcha') return
    const controller = new AbortController()
    let expiry: ReturnType<typeof setTimeout> | undefined
    onToken(null)
    setState('verifying')
    void (async () => {
      const challenge = await action<Challenge>('challenge')
      const number = await solve(challenge, undefined, controller.signal)
      if (controller.signal.aborted) return
      const { algorithm, salt, signature } = challenge
      onToken(btoa(JSON.stringify({ algorithm, challenge: challenge.challenge, number, salt, signature })))
      setState('verified')
      expiry = setTimeout(() => setRetry(n => n + 1), 9.5 * 60_000)
    })().catch(() => {
      if (!controller.signal.aborted) setState('error')
    })
    return () => {
      controller.abort()
      clearTimeout(expiry)
    }
  }, [base, provider, retry, onToken])

  if (provider === 'turnstile') {
    const clean = (entryPath || '').trim().replace(/^\/+|\/+$/g, '')
    const widgetUrl = clean
      ? `${base}/api/panel/turnstile?entry=${encodeURIComponent(clean)}`
      : `${base}/api/panel/turnstile`
    return (
      <div className='mt-2 w-full'>
        <TurnstileWidget url={widgetUrl} t={t} onToken={onToken} />
      </div>
    )
  }
  if (provider !== 'altcha') {
    return <Alert variant='warning'>{t('当前版本不支持此服务器的验证方式')}</Alert>
  }
  return (
    <div className='mt-2 flex justify-center'>
      <Verification
        state={state}
        onClick={() => {
          if (state === 'error') setRetry(n => n + 1)
        }}
      >
        {state === 'verified' ? t('验证成功') : state === 'verifying' ? t('验证中…') : t('验证失败，请重试')}
      </Verification>
    </div>
  )
}

function enterPanel() {
  window.location.replace(`index.html${window.location.search}`)
}

export function RemoteLoginPage({
  entry,
  brand,
}: {
  entry: DesktopTarget
  brand: React.ReactNode
}) {
  const [loading, setLoading] = React.useState(true)
  const [panel, setPanel] = React.useState<Probe['panel'] | null>(null)
  const [probeError, setProbeError] = React.useState('')
  const [mode, setMode] = React.useState<'admin' | 'key'>('admin')
  const [username, setUsername] = React.useState('admin')
  const [password, setPassword] = React.useState('')
  const [apiKey, setApiKey] = React.useState('')
  const [captcha, setCaptcha] = React.useState<string | null>(null)
  const [captchaReset, setCaptchaReset] = React.useState(0)
  const [busy, setBusy] = React.useState('')
  const [error, setError] = React.useState('')
  const alive = React.useRef(true)
  const panelRef = React.useRef<Probe['panel'] | null>(null)
  panelRef.current = panel

  const loadStatus = React.useCallback(async () => {
    setLoading(true)
    setProbeError('')
    try {
      const status = await connectionBridge()?.getBackendStatus?.()
      if (!alive.current) return
      if (status?.ready) {
        enterPanel()
        return
      }
      if (status?.probe?.panel) {
        setPanel(status.probe.panel)
        if (status.detail && status.phase === 'login') setError(status.detail)
        return
      }
      setPanel(null)
      setProbeError(status?.detail || t('无法连接到「{name}」', { name: displayName(entry) }))
    } catch (err) {
      if (!alive.current) return
      setPanel(null)
      setProbeError(message(err))
    } finally {
      if (alive.current) setLoading(false)
    }
  }, [entry])

  React.useEffect(() => {
    alive.current = true
    void loadStatus()
    const onReconnected = () => {
      if (!panelRef.current) void loadStatus()
    }
    window.addEventListener('wb:backend-reconnected', onReconnected)
    return () => {
      alive.current = false
      window.removeEventListener('wb:backend-reconnected', onReconnected)
    }
  }, [loadStatus])

  async function submit(event: React.FormEvent) {
    event.preventDefault()
    if (busy || !panel) return
    setBusy('login')
    setError('')
    try {
      await action(
        mode === 'key' ? 'key' : panel.registered ? 'login' : 'setup',
        mode === 'key' ? { key: apiKey } : { username, password, captcha },
      )
      if (alive.current) enterPanel()
    } catch (err) {
      if (alive.current) {
        setError(message(err))
        setCaptcha(null)
        setCaptchaReset(n => n + 1)
      }
    } finally {
      if (alive.current) setBusy('')
    }
  }

  async function startOauth(provider: 'google' | 'github' | 'oidc') {
    if (busy) return
    setBusy(provider)
    setError('')
    try {
      const { state, authorizeUrl } = await action<{ state: string; authorizeUrl: string }>('oauthStart', { provider })
      const url = new URL(authorizeUrl)
      const validProtocol = provider === 'oidc'
        ? (url.protocol === 'https:' || url.protocol === 'http:')
        : url.protocol === 'https:'
      const validHost = provider === 'oidc'
        ? Boolean(url.hostname)
        : url.hostname === (provider === 'github' ? 'github.com' : 'accounts.google.com')
      if (!state || !validProtocol || !validHost) {
        throw new Error(t('授权地址无效'))
      }
      const open = connectionBridge()?.openReleasePage
      if (!open) throw new Error(t('桌面运行时不可用'))
      await open(url.href)
      const deadline = Date.now() + 180_000
      while (alive.current && Date.now() < deadline) {
        await new Promise(resolve => setTimeout(resolve, 1400))
        if (!alive.current) return
        const res = await action<{ status: string; ticket?: string; identity?: string; error?: string }>('oauthPoll', { state })
        if (!alive.current) return
        if (res.status === 'error') throw new Error(res.error || t('授权失败'))
        if (res.status === 'done' && res.ticket) {
          await action('exchange', { ticket: res.ticket, label: res.identity || provider })
          if (alive.current) enterPanel()
          return
        }
      }
      if (alive.current) throw new Error(t('授权超时，请重试'))
    } catch (err) {
      if (alive.current) setError(message(err))
    } finally {
      if (alive.current) setBusy('')
    }
  }

  async function switchToLocal() {
    if (busy) return
    setBusy('local')
    setError('')
    try {
      const res = await action<{ restart: boolean; page: string }>('select', { id: 'local' })
      if (!res.restart && alive.current) window.location.replace(res.page || 'index.html')
    } catch (err) {
      if (alive.current) {
        setError(message(err))
        setBusy('')
      }
    }
  }

  const label = displayName(entry)
  const hasCustomName = Boolean(entry.name.trim())
  const oauthProviders = (['google', 'github', 'oidc'] as const).filter(provider => panel?.registered && panel.oauth?.[provider])
  const oidcName = panel?.oauth?.oidcName?.trim() || ''
  const oidcLabel = oidcName && oidcName !== 'OIDC'
    ? t('使用 {name} 登录', { name: oidcName })
    : t('使用 OIDC 账号登录')
  const submitDisabled =
    Boolean(busy) ||
    !panel ||
    (mode === 'key'
      ? !apiKey.trim()
      : !username.trim() || !password || Boolean(panel.captchaError) || (panel.captchaEnabled && !captcha))

  return (
    <Card className='w-[min(420px,100%)] p-[34px_32px_28px] shadow-3'>
      {brand}

      <div className='mb-5 rounded-md border border-border bg-surface-2/70 px-3 py-2 text-center'>
        {hasCustomName && <div className='truncate text-[13px] font-medium text-foreground'>{label}</div>}
        <div className='truncate font-mono text-[12px] text-muted-foreground'>
          {entry.entryPath ? `${entry.base}/${entry.entryPath}` : entry.base}
        </div>
      </div>

      {loading ? (
        <div className='flex flex-col items-center justify-center gap-2.5 py-6 text-[13px] text-muted-foreground'>
          <Spinner />
          <span>{t('正在连接服务器…')}</span>
        </div>
      ) : !panel ? (
        <div className='flex flex-col gap-3'>
          <Alert variant='destructive'>
            <AlertDescription>{probeError || t('无法连接到「{name}」', { name: label })}</AlertDescription>
          </Alert>
          <Button type='button' size='lg' className='w-full' disabled={Boolean(busy)} onClick={() => void loadStatus()}>
            {t('重试连接')}
          </Button>
        </div>
      ) : (
        <div className='flex flex-col gap-3.5'>
          <SegmentedControl
            className='w-full'
            value={mode}
            aria-label={t('登录方式')}
            options={[
              { value: 'admin', label: t('管理员账号') },
              { value: 'key', label: t('网关 API Key') },
            ]}
            onValueChange={value => {
              if (busy) return
              setMode(value)
              setError('')
              setCaptcha(null)
            }}
          />

          <form className='flex flex-col gap-3' autoComplete='on' onSubmit={event => void submit(event)}>
            {mode === 'key' ? (
              <Field>
                <FieldLabel htmlFor='remote-key'>{t('网关 API Key')}</FieldLabel>
                <Input
                  id='remote-key'
                  type='password'
                  autoComplete='off'
                  disabled={Boolean(busy)}
                  value={apiKey}
                  onChange={event => setApiKey(event.target.value)}
                />
                <FieldDescription>
                  {panel.registered
                    ? t('管理员登录已开启，推荐使用管理员账号登录；若需使用 Key 登录，请先在「设置 → 安全 → 管理接口访问控制」中开启允许。受限模型 Key 不能登录面板。')
                    : t('使用有管理权限的 Key；受限模型 Key 不能登录面板。')}
                </FieldDescription>
              </Field>
            ) : (
              <>
                <Field>
                  <FieldLabel htmlFor='remote-username'>{t('账号')}</FieldLabel>
                  <Input
                    id='remote-username'
                    autoComplete='username'
                    placeholder={t('管理员账号')}
                    disabled={Boolean(busy)}
                    value={username}
                    onChange={event => setUsername(event.target.value)}
                  />
                </Field>
                <Field>
                  <FieldLabel htmlFor='remote-password'>{t('密码')}</FieldLabel>
                  <Input
                    id='remote-password'
                    type='password'
                    autoComplete={panel.registered ? 'current-password' : 'new-password'}
                    placeholder={panel.registered ? t('密码') : t('设置密码（至少 8 位）')}
                    disabled={Boolean(busy)}
                    value={password}
                    onChange={event => setPassword(event.target.value)}
                  />
                  {!panel.registered && (
                    <FieldDescription>{t('这台服务器尚未注册管理员。请设置至少 8 位密码。')}</FieldDescription>
                  )}
                </Field>
                {panel.captchaError ? (
                  <Alert variant='destructive'>{panel.captchaError}</Alert>
                ) : (
                  panel.captchaEnabled && (
                    <RemoteLoginCaptcha key={captchaReset} base={entry.base} entryPath={entry.entryPath} panel={panel} onToken={setCaptcha} />
                  )
                )}
              </>
            )}

            {insecurePublic(entry.base) && (
              <Alert variant='warning'>
                <AlertDescription>{t('此地址使用公网明文 HTTP。建议改用 HTTPS，以免密码或密钥在传输中泄露。')}</AlertDescription>
              </Alert>
            )}

            <Button type='submit' size='lg' className='mt-1 w-full' disabled={submitDisabled}>
              {busy === 'login' && <Spinner />}
              {busy === 'google' || busy === 'github' || busy === 'oidc'
                ? t('等待浏览器授权…')
                : mode === 'admin' && !panel.registered
                  ? t('创建账号并进入面板')
                  : t('登录')}
            </Button>

            {error && (
              <div role='alert' className='text-center text-[13px] whitespace-pre-wrap text-destructive'>
                {error}
              </div>
            )}
          </form>

          {mode === 'admin' && oauthProviders.length > 0 && (
            <div className='mt-1'>
              <div className='relative mb-3 flex items-center justify-center'>
                <div className='w-full border-t border-border' />
                <span className='bg-card px-2.5 text-[12px] text-muted-foreground whitespace-nowrap'>
                  {t('或使用第三方账号登录')}
                </span>
                <div className='w-full border-t border-border' />
              </div>
              <div className='flex flex-col gap-2.5'>
                {oauthProviders.map(provider => (
                  <Button
                    key={provider}
                    type='button'
                    variant='outline'
                    size='lg'
                    className='w-full justify-center gap-2'
                    disabled={Boolean(busy)}
                    onClick={() => void startOauth(provider)}
                  >
                    {provider === 'google' ? <GoogleIcon /> : provider === 'github' ? <GithubIcon /> : <OidcIcon />}
                    <span>
                      {provider === 'google'
                        ? t('使用 Google 账号登录')
                        : provider === 'github'
                          ? t('使用 GitHub 账号登录')
                          : oidcLabel}
                    </span>
                  </Button>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {!panel && error && (
        <div role='alert' className='mt-3 text-center text-[13px] whitespace-pre-wrap text-destructive'>
          {error}
        </div>
      )}

      <div className='mt-5 border-t border-hairline pt-4'>
        <Button
          type='button'
          variant='outline'
          size='lg'
          className='w-full'
          disabled={Boolean(busy)}
          onClick={() => void switchToLocal()}
        >
          {busy === 'local' && <Spinner />}
          {busy === 'local' ? t('正在切回本地模式…') : t('切回本地模式')}
        </Button>
      </div>
    </Card>
  )
}
