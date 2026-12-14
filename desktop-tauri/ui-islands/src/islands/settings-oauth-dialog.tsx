import * as React from 'react'
import {
  Alert,
  Badge,
  BadgeDot,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldDescription,
  FieldLabel,
  Input,
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  Label,
  Switch,
  Textarea,
} from '@ui'
import { errorMessage, toast } from './settings-model'
import {
  CheckIcon,
  CopyIcon,
  ExternalLinkIcon,
  GitHubMark,
  GoogleMark,
  OidcMark,
  SecretInput,
} from './settings-account-ui'
import type { BoundOauthAccount, PanelOauthSettingsData } from './settings-oauth'
import { t } from '../i18n'

export type OauthProvider = 'google' | 'github' | 'oidc'

function splitAllowList(raw: string): string[] {
  return raw
    .split(/[\n,，;；]/)
    .map(item => item.trim())
    .filter(Boolean)
}

export function OauthProviderDialog({
  provider,
  open,
  forceEnable = false,
  saved,
  busy,
  bindingProvider,
  resolveBaseOrigin,
  onOpenChange,
  onSave,
  onBind,
  onUnbind,
}: {
  provider: OauthProvider | null
  open: boolean
  forceEnable?: boolean
  saved: PanelOauthSettingsData | null
  busy: boolean
  bindingProvider: OauthProvider | null
  resolveBaseOrigin: (publicBaseUrl: string) => string
  onOpenChange: (next: boolean) => void
  onSave: (patch: Record<string, unknown>) => Promise<boolean>
  onBind: (provider: OauthProvider, origin: string, patch: Record<string, unknown>) => Promise<void>
  onUnbind: (provider: OauthProvider, accountId: string) => Promise<void>
}) {
  const prefix = React.useId()
  const [baseUrl, setBaseUrl] = React.useState('')
  const [enabled, setEnabled] = React.useState(false)
  const [displayName, setDisplayName] = React.useState('')
  const [issuerUrl, setIssuerUrl] = React.useState('')
  const [scopes, setScopes] = React.useState('openid email profile')
  const [clientId, setClientId] = React.useState('')
  const [clientSecret, setClientSecret] = React.useState('')
  const [clearSecret, setClearSecret] = React.useState(false)
  const [allowList, setAllowList] = React.useState('')
  const [copied, setCopied] = React.useState(false)
  const [dialogError, setDialogError] = React.useState('')

  React.useEffect(() => {
    if (!open || !provider || !saved) return
    setBaseUrl(saved.publicBaseUrl || '')
    setClientSecret('')
    setClearSecret(false)
    setCopied(false)
    setDialogError('')
    if (provider === 'oidc') {
      const item = saved.oidc
      setEnabled(forceEnable ? true : item?.enabled === true)
      setDisplayName(item?.displayName || '')
      setIssuerUrl(item?.issuerUrl || '')
      setScopes(item?.scopes || 'openid email profile')
      setClientId(item?.clientId || '')
      setAllowList((item?.allowedUsers || []).join('\n'))
      return
    }
    const item = saved[provider]
    setEnabled(forceEnable ? true : item.enabled === true)
    setDisplayName('')
    setIssuerUrl('')
    setScopes('openid email profile')
    setClientId(item.clientId || '')
    const entries = provider === 'google' ? saved.google.allowedEmails : saved.github.allowedUsers
    setAllowList((entries || []).join('\n'))
  }, [open, provider, saved, forceEnable])

  if (!provider || !saved) return null
  const activeProvider = provider
  const isGoogle = activeProvider === 'google'
  const isGithub = activeProvider === 'github'
  const isOidc = activeProvider === 'oidc'
  const providerData = isOidc
    ? (saved.oidc ?? {
        enabled: false,
        displayName: '',
        issuerUrl: '',
        clientId: '',
        clientSecretSet: false,
        scopes: 'openid email profile',
        allowedUsers: [],
        boundAccounts: [],
      })
    : saved[activeProvider]
  const boundAccounts: BoundOauthAccount[] = providerData.boundAccounts || []
  const hasSecret = (!clearSecret && providerData.clientSecretSet) || Boolean(clientSecret.trim())
  const canBind = !busy && bindingProvider === null && Boolean(clientId.trim()) && (isOidc ? Boolean(issuerUrl.trim()) : hasSecret)

  const baseOrigin = resolveBaseOrigin(baseUrl)
  const callbackUrl = `${baseOrigin}/api/panel/oauth/callback`

  function buildPatch(): Record<string, unknown> {
    if (isOidc) {
      return {
        publicBaseUrl: baseUrl.trim(),
        oidc: {
          enabled,
          displayName: displayName.trim(),
          issuerUrl: issuerUrl.trim(),
          clientId: clientId.trim(),
          scopes: scopes.trim() || 'openid email profile',
          allowedUsers: splitAllowList(allowList),
          ...(clearSecret
            ? { clearClientSecret: true }
            : clientSecret.trim()
              ? { clientSecret: clientSecret.trim() }
              : {}),
        },
      }
    }
    const allowField = isGoogle ? 'allowedEmails' : 'allowedUsers'
    return {
      publicBaseUrl: baseUrl.trim(),
      [activeProvider]: {
        enabled,
        clientId: clientId.trim(),
        [allowField]: splitAllowList(allowList),
        ...(clientSecret.trim() ? { clientSecret: clientSecret.trim() } : {}),
      },
    }
  }

  async function copyCallback() {
    try {
      await navigator.clipboard.writeText(callbackUrl)
      toast(t('回调地址已复制'), 'ok')
    } catch {
      toast(callbackUrl, 'warn')
    }
    setCopied(true)
    window.setTimeout(() => setCopied(false), 1800)
  }

  async function handleBind() {
    if (!canBind) return
    setDialogError('')
    try {
      await onBind(activeProvider, baseOrigin, buildPatch())
    } catch (failure) {
      setDialogError(errorMessage(failure))
    }
  }

  async function handleUnbind(id: string) {
    if (busy) return
    setDialogError('')
    try {
      await onUnbind(activeProvider, id)
    } catch (failure) {
      setDialogError(errorMessage(failure))
    }
  }

  async function handleSubmit(event: React.FormEvent) {
    event.preventDefault()
    if (busy) return
    setDialogError('')
    try {
      const ok = await onSave(buildPatch())
      if (ok) onOpenChange(false)
    } catch (failure) {
      setDialogError(errorMessage(failure))
    }
  }

  return (
    <Dialog open={open} onOpenChange={next => { if (!busy) onOpenChange(next) }}>
      <DialogContent className='w-[min(580px,calc(100vw-48px))]'>
        <DialogHeader className='shrink-0'>
          <div className='flex min-w-0 flex-1 items-center gap-2.5'>
            <div className='flex size-7 shrink-0 items-center justify-center rounded-sm border border-hairline bg-surface-2'>
              {isGoogle ? <GoogleMark size={15} /> : isGithub ? <GitHubMark size={15} /> : <OidcMark size={15} />}
            </div>
            <DialogTitle>
              {isGoogle ? t('配置 Google 登录') : isGithub ? t('配置 GitHub 登录') : t('配置 OIDC 登录')}
            </DialogTitle>
          </div>
        </DialogHeader>

        <form className='flex min-h-0 flex-1 flex-col' onSubmit={event => { void handleSubmit(event) }}>
          <DialogBody className='min-h-0 flex-1 gap-4'>
            <div className='flex flex-col gap-3 rounded-md border border-border bg-surface-2/60 p-3'>
              <Field>
                <FieldLabel htmlFor={`${prefix}-base`} className='text-[12px] font-medium text-foreground'>
                  {t('面板外部访问地址')}
                </FieldLabel>
                <Input
                  id={`${prefix}-base`}
                  value={baseUrl}
                  disabled={busy}
                  placeholder='https://panel.example.com'
                  onChange={event => setBaseUrl(event.target.value)}
                />
                <FieldDescription>
                  {t('反代或自定义域名时填写，各第三方登录共用；留空使用当前地址。')}
                </FieldDescription>
              </Field>

              <Field>
                <FieldLabel htmlFor={`${prefix}-callback`} className='text-[12px] font-medium text-foreground'>
                  {isGoogle
                    ? t('回调地址（登记到 Google 应用）')
                    : isGithub
                      ? t('回调地址（登记到 GitHub 应用）')
                      : t('回调地址（登记到 OIDC 应用）')}
                </FieldLabel>
                <InputGroup className='bg-surface'>
                  <InputGroupInput
                    id={`${prefix}-callback`}
                    readOnly
                    value={callbackUrl}
                    className='font-mono text-[12px] text-subtle select-all'
                  />
                  <InputGroupAddon align='inline-end'>
                    <InputGroupButton variant='ghost' size='xs' onClick={() => void copyCallback()}>
                      {copied ? <CheckIcon /> : <CopyIcon />}
                      <span>{copied ? t('已复制') : t('复制')}</span>
                    </InputGroupButton>
                  </InputGroupAddon>
                </InputGroup>
              </Field>
            </div>

            {isOidc ? (
              <div className='grid grid-cols-1 gap-3.5 sm:grid-cols-2'>
                <Field>
                  <FieldLabel htmlFor={`${prefix}-issuer`} className='text-[12.5px] font-medium text-foreground'>
                    {t('Issuer 地址')}
                  </FieldLabel>
                  <Input
                    id={`${prefix}-issuer`}
                    value={issuerUrl}
                    disabled={busy}
                    placeholder='https://auth.example.com/application/o/agent2api/'
                    onChange={event => setIssuerUrl(event.target.value)}
                  />
                  <FieldDescription>
                    {t('将自动读取 /.well-known/openid-configuration 发现端点')}
                  </FieldDescription>
                </Field>

                <Field>
                  <FieldLabel htmlFor={`${prefix}-display-name`} className='text-[12.5px] font-medium text-foreground'>
                    {t('显示名称（选填）')}
                  </FieldLabel>
                  <Input
                    id={`${prefix}-display-name`}
                    value={displayName}
                    disabled={busy}
                    maxLength={64}
                    placeholder={t('例如 Authentik / Keycloak')}
                    onChange={event => setDisplayName(event.target.value)}
                  />
                  <FieldDescription>
                    {t('登录页按钮展示名称，留空默认显示 OIDC')}
                  </FieldDescription>
                </Field>
              </div>
            ) : null}

            <div className='grid grid-cols-1 gap-3.5 sm:grid-cols-2'>
              <Field>
                <FieldLabel htmlFor={`${prefix}-id`} className='text-[12.5px] font-medium text-foreground'>
                  Client ID
                </FieldLabel>
                <Input
                  id={`${prefix}-id`}
                  value={clientId}
                  disabled={busy}
                  placeholder={isGoogle ? 'xxxx.apps.googleusercontent.com' : isGithub ? 'Iv1.xxxx / Ov23li...' : 'agent2api'}
                  onChange={event => setClientId(event.target.value)}
                />
              </Field>

              <Field>
                <div className='flex items-center justify-between gap-2'>
                  <FieldLabel htmlFor={`${prefix}-secret`} className='text-[12.5px] font-medium text-foreground'>
                    Client Secret
                  </FieldLabel>
                  {isOidc && providerData.clientSecretSet && !clearSecret ? (
                    <button
                      type='button'
                      disabled={busy}
                      className='cursor-pointer border-0 bg-transparent p-0 text-[11.5px] text-muted-foreground underline hover:text-destructive'
                      onClick={() => {
                        setClearSecret(true)
                        setClientSecret('')
                      }}
                    >
                      {t('清空密钥')}
                    </button>
                  ) : null}
                </div>
                <SecretInput
                  id={`${prefix}-secret`}
                  value={clientSecret}
                  disabled={busy}
                  placeholder={
                    !clearSecret && providerData.clientSecretSet
                      ? t('已保存，留空则不修改')
                      : isGoogle
                        ? t('输入 Google Client Secret')
                        : isGithub
                          ? t('输入 GitHub Client Secret')
                          : t('输入 Client Secret（公开客户端可留空）')
                  }
                  onChange={value => {
                    setClientSecret(value)
                    if (value.trim() && clearSecret) setClearSecret(false)
                  }}
                />
              </Field>
            </div>

            {isOidc ? (
              <Field>
                <FieldLabel htmlFor={`${prefix}-scopes`} className='text-[12.5px] font-medium text-foreground'>
                  {t('权限范围（Scopes）')}
                </FieldLabel>
                <Input
                  id={`${prefix}-scopes`}
                  value={scopes}
                  disabled={busy}
                  placeholder='openid email profile'
                  onChange={event => setScopes(event.target.value)}
                />
                <FieldDescription>
                  {t('空格分隔且必须包含 openid，通常保持默认值即可。')}
                </FieldDescription>
              </Field>
            ) : null}

            <div className='flex flex-col gap-2'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <Label htmlFor={`${prefix}-allow`} className='text-[12.5px] font-medium text-foreground'>
                  {isGoogle
                    ? t('允许登录的 Google 邮箱')
                    : isGithub
                      ? t('允许登录的 GitHub 用户名')
                      : t('允许登录的 OIDC 账号')}
                </Label>
                <Button type='button' variant='outline' size='sm' disabled={!canBind} onClick={() => void handleBind()}>
                  <ExternalLinkIcon />
                  {bindingProvider === activeProvider
                    ? t('等待授权绑定…')
                    : isGoogle
                      ? t('绑定当前 Google 账号')
                      : isGithub
                        ? t('绑定当前 GitHub 账号')
                        : t('绑定当前 OIDC 账号')}
                </Button>
              </div>

              {boundAccounts.length > 0 ? (
                <div className='flex flex-wrap items-center gap-1.5'>
                  <span className='text-[11.5px] text-muted-foreground'>{t('已绑定：')}</span>
                  {boundAccounts.map(acc => {
                    const display = isGoogle
                      ? (acc.email || acc.name || acc.id)
                      : isGithub
                        ? (acc.login || acc.email || acc.id)
                        : (acc.email || acc.login || acc.name || acc.id)
                    return (
                      <Badge key={acc.id} variant='outline' className='gap-1.5 pr-1.5'>
                        <BadgeDot className='text-success' />
                        <span>{display}</span>
                        <button
                          type='button'
                          aria-label={t('解除绑定 {name}', { name: display })}
                          className='ml-0.5 inline-flex size-4 cursor-pointer items-center justify-center rounded-full border-0 bg-transparent p-0 text-muted-foreground transition-colors hover:bg-destructive-soft hover:text-destructive'
                          disabled={busy}
                          onClick={() => void handleUnbind(acc.id)}
                        >
                          ×
                        </button>
                      </Badge>
                    )
                  })}
                </div>
              ) : null}

              <Textarea
                id={`${prefix}-allow`}
                rows={2}
                value={allowList}
                disabled={busy}
                placeholder={isGoogle ? 'yourname@gmail.com' : isGithub ? 'octocat' : 'admin@example.com'}
                onChange={event => setAllowList(event.target.value)}
              />
              <p className='m-0 text-[11.5px] leading-relaxed text-subtle'>
                {isGoogle
                  ? t('每行填写一个；留空且未绑定账号时将拒绝通过 Google 登录。')
                  : isGithub
                    ? t('每行填写一个；留空且未绑定账号时将拒绝通过 GitHub 登录。')
                    : t('每行填写一个（支持已验证邮箱、用户名或用户 ID sub）；留空且未绑定账号时将拒绝通过 OIDC 登录。')}
              </p>
            </div>

            {dialogError ? (
              <Alert variant='destructive' className='whitespace-pre-wrap break-words'>
                {dialogError}
              </Alert>
            ) : null}
          </DialogBody>

          <DialogFooter className='shrink-0 justify-between gap-3'>
            <label htmlFor={`${prefix}-enable`} className='flex cursor-pointer items-center gap-2 text-[12.5px] text-foreground select-none'>
              <Switch
                id={`${prefix}-enable`}
                size='sm'
                checked={enabled}
                disabled={busy}
                onCheckedChange={setEnabled}
              />
              <span>
                {isGoogle ? t('启用 Google 登录') : isGithub ? t('启用 GitHub 登录') : t('启用 OIDC 登录')}
              </span>
            </label>
            <div className='flex items-center gap-2'>
              <Button type='button' variant='outline' disabled={busy} onClick={() => onOpenChange(false)}>
                {t('取消')}
              </Button>
              <Button type='submit' disabled={busy}>
                {busy ? t('保存中…') : t('保存')}
              </Button>
            </div>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
