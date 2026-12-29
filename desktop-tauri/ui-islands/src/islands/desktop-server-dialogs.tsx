import * as React from 'react'
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
  Input,
  SegmentedControl,
  Spinner,
  Verification,
} from '@ui'
import { TurnstileWidget } from '../../../ui-shared/turnstile-widget'
import { t } from '../i18n'
import {
  action,
  displayName,
  insecurePublic,
  message,
  type Probe,
  type ServerEntry,
  type ServerState,
} from './desktop-connection'
import { shared } from './settings-model'
import { solve, type Challenge } from '../../../ui-shared/altcha'

type Saved = { id: string; state: ServerState; page: string }
const SAFE_ENTRY_RE = /^[A-Za-z0-9_-]{6,64}$/
function cleanEntry(raw: string) {
  return raw.trim().replace(/^\/+|\/+$/g, '').trim()
}
function parseInput(rawAddress: string, rawEntry: string): { base: string; entryPath: string } {
  const text = rawAddress.trim().replace(/\/+$/, '')
  const explicit = cleanEntry(rawEntry)
  if (!text || /[\s\\@?#]/.test(text)) return { base: '', entryPath: explicit }
  try {
    const url = new URL(text.includes('://') ? text : `http://${text}`)
    if (!['http:', 'https:'].includes(url.protocol) || url.port === '0') {
      return { base: '', entryPath: explicit }
    }
    const seg = url.pathname.replace(/^\/+|\/+$/g, '')
    let detectedEntry = ''
    if (seg) {
      if (seg.includes('/') || !SAFE_ENTRY_RE.test(seg)) {
        return { base: '', entryPath: explicit }
      }
      detectedEntry = seg
    }
    const origin = url.protocol === 'http:' && !url.port
      ? `http://${url.hostname}:${/:80(?:\/|$)/.test(text) ? 80 : 3065}`
      : url.origin
    return { base: origin, entryPath: explicit || detectedEntry }
  } catch {
    return { base: '', entryPath: explicit }
  }
}

export function ServerForm({
  entry,
  close,
  saved,
}: {
  entry: ServerEntry | null
  close(): void
  saved(value: Saved, connect: boolean, probe?: Probe): void
}) {
  const [name, setName] = React.useState(entry?.name || '')
  const [address, setAddress] = React.useState(entry?.base || '')
  const [entryPath, setEntryPath] = React.useState(entry?.entryPath || '')
  const [result, setResult] = React.useState<Probe>()
  const [error, setError] = React.useState('')
  const [busy, setBusy] = React.useState(false)
  const parsed = parseInput(address, entryPath)
  const base = parsed.base
  const effectiveEntry = parsed.entryPath
  async function submit(mode: 'probe' | 'save' | 'connect') {
    if (!base) {
      setError(t('请输入有效的 IP 或域名'))
      return
    }
    setBusy(true)
    setError('')
    try {
      if (mode === 'probe') setResult(await action<Probe>('probe', { base: address, entryPath: effectiveEntry }))
      else saved(await action<Saved>('save', { id: entry?.id, name, base: address, entryPath: effectiveEntry }), mode === 'connect', result)
    } catch (e) {
      setError(message(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) close()
      }}
    >
      <DialogContent className='w-[min(480px,calc(100vw-40px))]'>
        <DialogHeader>
          <div className='min-w-0 flex-1'>
            <DialogTitle>{entry ? t('编辑服务器') : t('添加远端服务器')}</DialogTitle>
            <DialogDescription className='mt-0.5 text-[12px] leading-relaxed text-subtle'>
              {t('填写 Docker 或其他主机上运行的 Agent2API 地址。')}
            </DialogDescription>
          </div>
        </DialogHeader>
        <DialogBody>
          <form
            id='desktop-server-form'
            className='flex flex-col gap-3.5'
            onSubmit={(e) => {
              e.preventDefault()
              void submit('connect')
            }}
          >
            <Field>
              <FieldLabel htmlFor='server-name'>{t('名称（选填）')}</FieldLabel>
              <Input
                id='server-name'
                value={name}
                maxLength={100}
                disabled={busy}
                onChange={(e) => setName(e.target.value)}
                placeholder={t('例如：家里 NAS')}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor='server-address'>{t('服务器地址')}</FieldLabel>
              <Input
                id='server-address'
                className='font-mono'
                value={address}
                disabled={busy}
                autoComplete='off'
                spellCheck={false}
                onChange={(e) => {
                  setAddress(e.target.value)
                  setResult(undefined)
                  setError('')
                }}
                placeholder={t('192.168.1.10:3065 或 https://gw.example.com')}
              />
              {base && (base !== address.trim() || effectiveEntry !== cleanEntry(entryPath)) && (
                <FieldDescription>
                  {effectiveEntry
                    ? t('将连接至 {base}（安全入口：/{entry}）', { base, entry: effectiveEntry })
                    : t('将连接至 {base}', { base })}
                </FieldDescription>
              )}
            </Field>
            <Field>
              <FieldLabel htmlFor='server-entry-path'>{t('安全入口（选填）')}</FieldLabel>
              <div className='relative'>
                <span className='pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 font-mono text-[13px] text-muted-foreground'>
                  /
                </span>
                <Input
                  id='server-entry-path'
                  className='pl-6 font-mono'
                  value={entryPath}
                  maxLength={64}
                  disabled={busy}
                  autoComplete='off'
                  spellCheck={false}
                  onChange={(e) => {
                    setEntryPath(e.target.value)
                    setResult(undefined)
                    setError('')
                  }}
                  placeholder={t('若服务器启用登录安全入口可填写，也可直接粘贴完整地址')}
                />
              </div>
            </Field>
            <div className='flex flex-wrap items-center gap-2'>
              <Button
                type='button'
                size='sm'
                variant='outline'
                disabled={busy || !address.trim()}
                onClick={() => void submit('probe')}
              >
                {busy && <Spinner />}
                {t('测试连接')}
              </Button>
              {result && (
                <span className='text-xs text-success'>
                  {t('连接正常 · {ms} ms', { ms: result.latencyMs })}
                  {result.version ? ` · v${result.version}` : ''}
                </span>
              )}
            </div>
            {base && insecurePublic(base) && <HttpWarning />}
            {entry && base && entry.base !== base && <Alert>{t('修改地址后需要重新登录，不会把原来的凭证发给新地址。')}</Alert>}
            {error && <FieldError role='alert'>{error}</FieldError>}
          </form>
        </DialogBody>
        <DialogFooter>
          <Button variant='outline' disabled={busy} onClick={close}>
            {t('取消')}
          </Button>
          <Button variant='secondary' disabled={busy} onClick={() => void submit('save')}>
            {t('仅保存')}
          </Button>
          <Button type='submit' form='desktop-server-form' disabled={busy}>
            {entry ? t('保存并连接') : t('添加并连接')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
function HttpWarning() {
  return (
    <Alert variant='warning'>
      <AlertDescription>{t('此地址使用公网明文 HTTP。建议改用 HTTPS，以免密码或密钥在传输中泄露。')}</AlertDescription>
    </Alert>
  )
}

function LoginCaptcha({ base, entryPath, panel, onToken }: { base: string; entryPath?: string; panel: Probe['panel']; onToken(value: string | null): void }) {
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
      expiry = setTimeout(() => setRetry((n) => n + 1), 9.5 * 60_000)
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
    return <TurnstileWidget url={widgetUrl} t={t} onToken={onToken} />
  }
  if (provider !== 'altcha') return <Alert variant='warning'>{t('当前版本不支持此服务器的验证方式')}</Alert>
  return (
    <Verification
      state={state}
      onClick={() => {
        if (state === 'error') setRetry((n) => n + 1)
      }}
    >
      {state === 'verified' ? t('验证成功') : state === 'verifying' ? t('验证中…') : t('验证失败，请重试')}
    </Verification>
  )
}
export function RemoteLogin({
  entry,
  panel,
  close,
  done,
}: {
  entry: ServerEntry
  panel: Probe['panel']
  close(): void
  done(): void
}) {
  const [mode, setMode] = React.useState<'admin' | 'key'>('admin')
  const [username, setUsername] = React.useState(entry.authKind === 'admin' ? entry.authLabel || 'admin' : 'admin')
  const [password, setPassword] = React.useState(''),
    [key, setKey] = React.useState(''),
    [captcha, setCaptcha] = React.useState<string | null>(null)
  const [reset, setReset] = React.useState(0),
    [busy, setBusy] = React.useState(''),
    [error, setError] = React.useState('')
  const alive = React.useRef(true)
  React.useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])
  async function submit(e: React.FormEvent) {
    e.preventDefault()
    if (busy) return
    setBusy('login')
    setError('')
    try {
      await action(
        mode === 'key' ? 'key' : panel.registered ? 'login' : 'setup',
        mode === 'key' ? { key } : { username, password, captcha },
      )
      if (alive.current) done()
    } catch (e) {
      if (alive.current) {
        setError(message(e))
        setCaptcha(null)
        setReset((i) => i + 1)
      }
    } finally {
      if (alive.current) setBusy('')
    }
  }
  async function oauth(provider: 'github' | 'google') {
    setBusy(provider)
    setError('')
    try {
      const { state, authorizeUrl } = await action<{ state: string; authorizeUrl: string }>('oauthStart', { provider })
      const url = new URL(authorizeUrl)
      if (!state || url.protocol !== 'https:' || url.hostname !== (provider === 'github' ? 'github.com' : 'accounts.google.com'))
        throw new Error(t('授权地址无效'))
      const open = shared().workbuddyDesktop?.openReleasePage
      if (!open) throw new Error(t('桌面运行时不可用'))
      await open(url.href)
      const end = Date.now() + 180_000
      while (alive.current && Date.now() < end) {
        await new Promise((r) => setTimeout(r, 1400))
        if (!alive.current) return
        const res = await action<{ status: string; ticket?: string; identity?: string; error?: string }>('oauthPoll', { state })
        if (!alive.current) return
        if (res.status === 'error') throw new Error(res.error || t('授权失败'))
        if (res.status === 'done' && res.ticket) {
          await action('exchange', { ticket: res.ticket, label: res.identity || provider })
          if (alive.current) done()
          return
        }
      }
      if (alive.current) throw new Error(t('授权超时，请重试'))
    } catch (e) {
      if (alive.current) setError(message(e))
    } finally {
      if (alive.current) setBusy('')
    }
  }
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && busy !== 'login') close()
      }}
    >
      <DialogContent className='w-[min(460px,calc(100vw-40px))]'>
        <DialogHeader>
          <div className='min-w-0 flex-1'>
            <DialogTitle>{t('登录到「{name}」', { name: displayName(entry) })}</DialogTitle>
            <DialogDescription className='mt-0.5 truncate font-mono text-[12px] text-subtle'>
              {entry.base}
            </DialogDescription>
          </div>
        </DialogHeader>
        <DialogBody>
          <div className='flex flex-col gap-3'>
            <SegmentedControl
              value={mode}
              aria-label={t('登录方式')}
              options={[
                { value: 'admin', label: t('管理员账号') },
                { value: 'key', label: t('网关 API Key') },
              ]}
              onValueChange={(value) => {
                if (!busy) {
                  setMode(value)
                  setError('')
                  setCaptcha(null)
                }
              }}
            />
            <form id='desktop-remote-login' className='flex flex-col gap-3' onSubmit={(e) => void submit(e)}>
              {mode === 'key' ? (
                <Field>
                  <FieldLabel htmlFor='server-key'>{t('网关 API Key')}</FieldLabel>
                  <Input
                    id='server-key'
                    type='password'
                    autoComplete='off'
                    value={key}
                    onChange={(e) => setKey(e.target.value)}
                  />
                  <FieldDescription>{t('使用有管理权限的 Key；受限模型 Key 不能登录面板。')}</FieldDescription>
                </Field>
              ) : (
                <>
                  <Field>
                    <FieldLabel htmlFor='server-user'>{t('管理员账号')}</FieldLabel>
                    <Input
                      id='server-user'
                      autoComplete='username'
                      value={username}
                      onChange={(e) => setUsername(e.target.value)}
                    />
                  </Field>
                  <Field>
                    <FieldLabel htmlFor='server-password'>{t('密码')}</FieldLabel>
                    <Input
                      id='server-password'
                      type='password'
                      autoComplete={panel.registered ? 'current-password' : 'new-password'}
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                    />
                    {!panel.registered && (
                      <FieldDescription>{t('这台服务器尚未注册管理员。请设置至少 8 位密码。')}</FieldDescription>
                    )}
                  </Field>
                  {panel.captchaError ? (
                    <Alert variant='destructive'>{panel.captchaError}</Alert>
                  ) : (
                    panel.captchaEnabled && <LoginCaptcha key={reset} base={entry.base} entryPath={entry.entryPath} panel={panel} onToken={setCaptcha} />
                  )}
                  <div className='flex flex-wrap gap-2'>
                    {(['github', 'google'] as const)
                      .filter((p) => panel.oauth?.[p])
                      .map((p) => (
                        <Button type='button' size='sm' variant='outline' key={p} disabled={!!busy} onClick={() => void oauth(p)}>
                          {p === 'github' ? t('使用 GitHub 登录') : t('使用 Google 登录')}
                        </Button>
                      ))}
                  </div>
                </>
              )}
              {insecurePublic(entry.base) && <HttpWarning />}
              {error && <FieldError role='alert'>{error}</FieldError>}
            </form>
          </div>
        </DialogBody>
        <DialogFooter>
          <Button variant='outline' disabled={busy === 'login'} onClick={close}>
            {t('取消')}
          </Button>
          <Button
            type='submit'
            form='desktop-remote-login'
            disabled={
              !!busy ||
              (mode === 'key'
                ? !key.trim()
                : !username.trim() || !password || !!panel.captchaError || (panel.captchaEnabled && !captcha))
            }
          >
            {busy && <Spinner />}
            {busy && busy !== 'login'
              ? t('等待浏览器授权…')
              : mode === 'admin' && !panel.registered
                ? t('注册并连接')
                : t('登录并连接')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
