import * as React from 'react'
import {
  Alert,
  AlertDescription,
  Badge,
  BadgeDot,
  Button,
  Card,
  CardContent,
  Field,
  FieldError,
  FieldLabel,
  Input,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemTitle,
  Spinner,
  Switch,
  cn,
} from '@ui'
import { t } from '../i18n'
import { action, insecurePublic, message, target, type Probe } from '../islands/desktop-connection'
import { errorMessage, normalizeApp, shared, toast, type AppSettings } from '../islands/settings-model'
import { completeWizard, setWizardStep } from './onboarding-state'

export interface ServerStepHandle {
  submit(): Promise<void>
}

interface BackendInfo {
  ready?: boolean
  port?: number
  portFromEnv?: boolean
  failure?: { label?: string; message?: string } | null
}

type DesktopPortBridge = {
  getBackendStatus?(): Promise<BackendInfo | null | undefined>
  checkPort?(port: number): Promise<{ ok?: boolean; message?: string; same?: boolean } | null | undefined>
  changePort?(port: number): Promise<{ changed?: boolean } | null | undefined>
  restartApp?(): Promise<unknown>
  getAppSettings?(): Promise<unknown>
  saveAppSettings?(patch: AppSettings): Promise<unknown>
  panelAdminStatus?(): Promise<{ registered?: boolean } | null | undefined>
  panelRegister?(username: string, password: string): Promise<unknown>
  changeLanAccess?(enabled: boolean, panel: boolean): Promise<{ createdKey?: unknown } | null | undefined>
}

const DEFAULT_APP: AppSettings = {
  closeToTray: true,
  autostart: false,
  lanAccess: false,
  lanPanel: false,
  lightweightMode: false,
  hardwareAcceleration: true,
}

function previewRemoteBase(raw: string): string {
  const text = raw.trim().replace(/\/+$/, '')
  if (!text || /[\s\\@?#]/.test(text)) return ''
  try {
    const url = new URL(text.includes('://') ? text : `http://${text}`)
    if (!['http:', 'https:'].includes(url.protocol) || url.pathname !== '/' || url.port === '0') return ''
    if (url.protocol === 'http:' && !url.port) {
      return `http://${url.hostname}:${/:80$/.test(text) ? 80 : 3065}`
    }
    return url.origin
  } catch {
    return ''
  }
}

function CheckMark() {
  return (
    <svg
      width='11'
      height='11'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2.2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function LaptopGlyph() {
  return (
    <svg
      width='18'
      height='18'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.85'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <rect x='3' y='4' width='18' height='12' rx='2' />
      <path d='M2 20h20' />
    </svg>
  )
}

function ServerGlyph() {
  return (
    <svg
      width='18'
      height='18'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.85'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <rect x='3' y='4' width='18' height='6.5' rx='1.8' />
      <rect x='3' y='13.5' width='18' height='6.5' rx='1.8' />
      <path d='M7 7.25h.01M7 16.75h.01' strokeWidth='2.4' />
    </svg>
  )
}

export const OnboardingServerStep = React.forwardRef<
  ServerStepHandle,
  { onBusyChange?: (busy: boolean) => void }
>(function OnboardingServerStep({ onBusyChange }, ref) {
  const currentRemote = target()
  const [mode, setMode] = React.useState<'local' | 'remote'>(currentRemote ? 'remote' : 'local')

  const [initialPort, setInitialPort] = React.useState<number>(3065)
  const [portInput, setPortInput] = React.useState<string>('3065')
  const [portFromEnv, setPortFromEnv] = React.useState<boolean>(false)
  const [backendReady, setBackendReady] = React.useState<boolean | null>(null)
  const [backendFailure, setBackendFailure] = React.useState<{ label?: string; message?: string } | null>(null)
  const [portCheckNote, setPortCheckNote] = React.useState<{ ok: boolean; text: string } | null>(null)

  const [initialApp, setInitialApp] = React.useState<AppSettings>(DEFAULT_APP)
  const [appDraft, setAppDraft] = React.useState<AppSettings>(DEFAULT_APP)
  const [adminRegistered, setAdminRegistered] = React.useState<boolean>(false)
  const [adminUser, setAdminUser] = React.useState<string>('admin')
  const [adminPassword, setAdminPassword] = React.useState<string>('')

  const [remoteName, setRemoteName] = React.useState<string>(currentRemote?.name || '')
  const [remoteAddress, setRemoteAddress] = React.useState<string>(currentRemote?.base || '')
  const [probeResult, setProbeResult] = React.useState<Probe | null>(null)
  const [probing, setProbing] = React.useState<boolean>(false)

  const [submitting, setSubmitting] = React.useState<boolean>(false)
  const [formError, setFormError] = React.useState<string>('')

  const api = shared().workbuddyDesktop as DesktopPortBridge | undefined

  React.useEffect(() => {
    onBusyChange?.(submitting)
  }, [submitting, onBusyChange])

  React.useEffect(() => {
    let alive = true
    void (async () => {
      try {
        const status = await api?.getBackendStatus?.()
        if (!alive || !status) return
        const p = Number(status.port) || 3065
        setInitialPort(p)
        setPortInput(String(p))
        setPortFromEnv(Boolean(status.portFromEnv))
        setBackendReady(Boolean(status.ready))
        setBackendFailure(status.failure ?? null)
      } catch {
        /* 保持默认端口显示 */
      }
    })()

    void (async () => {
      try {
        const raw = await api?.getAppSettings?.()
        if (!alive || !raw || typeof raw !== 'object') return
        const normalized = normalizeApp(raw, DEFAULT_APP)
        setInitialApp(normalized)
        setAppDraft(normalized)
      } catch {
        /* 保持默认启动开关 */
      }
    })()

    void (async () => {
      try {
        const status = await api?.panelAdminStatus?.()
        if (alive && status?.registered) setAdminRegistered(true)
      } catch {
        /* 未注册或暂不可查 */
      }
    })()

    return () => {
      alive = false
    }
  }, [api])

  const parsedPort = Number(portInput)
  const portValid = Number.isInteger(parsedPort) && parsedPort >= 1024 && parsedPort <= 65535
  const normalizedRemote = previewRemoteBase(remoteAddress)

  async function handleCheckPort(targetPort: number) {
    if (!api?.checkPort) return
    setFormError('')
    try {
      const res = await api.checkPort(targetPort)
      if (res?.ok) {
        setPortCheckNote({ ok: true, text: res.message || t('端口可用') })
      } else {
        setPortCheckNote({ ok: false, text: res?.message || t('该端口不可用') })
      }
    } catch (e) {
      setPortCheckNote({ ok: false, text: errorMessage(e) })
    }
  }

  async function handleProbeRemote() {
    if (!normalizedRemote) {
      setFormError(t('请输入有效的 IP 或域名'))
      return
    }
    setProbing(true)
    setFormError('')
    setProbeResult(null)
    try {
      const probe = await action<Probe>('probe', { base: remoteAddress.trim() })
      setProbeResult(probe)
    } catch (e) {
      setFormError(message(e))
    } finally {
      setProbing(false)
    }
  }

  async function handleSubmit(): Promise<void> {
    if (submitting) return
    setFormError('')

    if (mode === 'local') {
      if (!portValid) {
        setFormError(t('端口需在 1024-65535 之间'))
        return
      }
      const needSwitchFromRemote = Boolean(currentRemote)
      const portChanged = !portFromEnv && parsedPort !== initialPort
      const lanChanged =
        appDraft.lanAccess !== initialApp.lanAccess ||
        (appDraft.lanAccess && appDraft.lanPanel !== initialApp.lanPanel)

      if (!portChanged && backendFailure && !needSwitchFromRemote) {
        setFormError(t('当前端口不可用，请更换一个空闲端口后再继续'))
        return
      }

      if (appDraft.lanAccess && !adminRegistered) {
        const cleanUser = adminUser.trim()
        if (!cleanUser || cleanUser.length > 64) {
          setFormError(t('请填写管理员账号（64 字符以内）'))
          return
        }
        if (adminPassword.length < 8) {
          setFormError(t('密码至少 8 位'))
          return
        }
      }

      setSubmitting(true)
      try {
        if (portChanged && api?.checkPort) {
          const check = await api.checkPort(parsedPort)
          if (!check?.ok) {
            setPortCheckNote({ ok: false, text: check?.message || t('该端口不可用') })
            setFormError(check?.message || t('该端口不可用'))
            return
          }
        }

        // 先保存托盘与开机自启偏好
        if (
          api?.saveAppSettings &&
          (appDraft.closeToTray !== initialApp.closeToTray || appDraft.autostart !== initialApp.autostart)
        ) {
          await api.saveAppSettings({
            ...initialApp,
            closeToTray: appDraft.closeToTray,
            autostart: appDraft.autostart,
          })
        }

        // 从远端模式切回本机服务
        if (needSwitchFromRemote) {
          completeWizard({ willRestart: true })
          const res = await action<{ restart: boolean; page: string }>('select', { id: 'local' })
          if (!res.restart) window.location.replace(res.page)
          return
        }

        // 需要开启或变更局域网访问（自带重启）
        if (lanChanged && api?.changeLanAccess) {
          if (appDraft.lanAccess && !adminRegistered && api.panelRegister) {
            await api.panelRegister(adminUser.trim(), adminPassword)
            setAdminRegistered(true)
          }
          if (portChanged && api.changePort) {
            await api.changePort(parsedPort)
          }
          completeWizard({ willRestart: true })
          const res = await api.changeLanAccess(appDraft.lanAccess, appDraft.lanAccess ? appDraft.lanPanel : false)
          if (res?.createdKey) {
            toast(t('✅ 已自动创建网关 Key「默认」（可在「网关 Key」页查看）'))
          }
          toast(t('✅ 设置已保存，应用正在重启…'))
          return
        }

        // 仅修改了本机端口（需重启生效）
        if (portChanged && api?.changePort) {
          const changed = await api.changePort(parsedPort)
          if (changed?.changed !== false) {
            completeWizard({ willRestart: true })
            toast(t('端口已改为 {port}，正在重启…', { port: parsedPort }))
            await api.restartApp?.()
            return
          }
        }

        // 默认本机就绪路径：无需重启，直接进入主界面并弹出分步悬浮导览
        completeWizard({ startTourNow: true })
      } catch (e) {
        setWizardStep('server')
        setFormError(errorMessage(e))
      } finally {
        setSubmitting(false)
      }
      return
    }

    // 连接远端服务器路径
    if (!normalizedRemote) {
      setFormError(t('请输入有效的 IP 或域名'))
      return
    }
    setSubmitting(true)
    try {
      const saved = await action<{ id: string; page: string }>('save', {
        id: currentRemote?.id,
        name: remoteName.trim(),
        base: remoteAddress.trim(),
      })
      if (currentRemote && currentRemote.id === saved.id && currentRemote.base === normalizedRemote) {
        completeWizard({ startTourNow: true })
        return
      }
      completeWizard({ willRestart: true })
      try {
        const res = await action<{ restart: boolean; page: string }>('select', { id: saved.id })
        if (!res.restart) window.location.replace(res.page)
      } catch (selectErr) {
        setWizardStep('server')
        throw selectErr
      }
    } catch (e) {
      setFormError(message(e))
    } finally {
      setSubmitting(false)
    }
  }

  React.useImperativeHandle(ref, () => ({ submit: handleSubmit }))

  const sameAsInitialPort = parsedPort === initialPort
  const showConflict = sameAsInitialPort && Boolean(backendFailure)

  return (
    <div className='flex flex-col gap-4'>
      <div className='grid grid-cols-1 gap-3 sm:grid-cols-2' role='radiogroup' aria-label={t('网关运行方式')}>
        <button
          type='button'
          role='radio'
          aria-checked={mode === 'local'}
          disabled={submitting}
          onClick={() => {
            setMode('local')
            setFormError('')
          }}
          className={cn('ob-choice-card text-left', mode === 'local' && 'is-selected')}
        >
          <div className='flex items-start justify-between gap-2'>
            <span
              className={cn(
                'flex size-9 items-center justify-center rounded-md border',
                mode === 'local'
                  ? 'border-primary/40 bg-primary-soft text-primary'
                  : 'border-hairline bg-surface-2 text-subtle',
              )}
            >
              <LaptopGlyph />
            </span>
            <div className='flex items-center gap-1.5'>
              <Badge variant='brand' shape='tag'>
                {t('推荐')}
              </Badge>
              <span className={cn('ob-radio-dot', mode === 'local' && 'is-checked')}>
                {mode === 'local' && <CheckMark />}
              </span>
            </div>
          </div>
          <div className='mt-3 text-[13.5px] font-semibold text-foreground'>{t('使用本机内置服务')}</div>
          <div className='mt-1 text-[12px] leading-relaxed text-muted-foreground'>
            {t('在这台电脑上直接运行网关，统一管理账号并接管本机客户端')}
          </div>
        </button>

        <button
          type='button'
          role='radio'
          aria-checked={mode === 'remote'}
          disabled={submitting}
          onClick={() => {
            setMode('remote')
            setFormError('')
          }}
          className={cn('ob-choice-card text-left', mode === 'remote' && 'is-selected')}
        >
          <div className='flex items-start justify-between gap-2'>
            <span
              className={cn(
                'flex size-9 items-center justify-center rounded-md border',
                mode === 'remote'
                  ? 'border-primary/40 bg-primary-soft text-primary'
                  : 'border-hairline bg-surface-2 text-subtle',
              )}
            >
              <ServerGlyph />
            </span>
            <span className={cn('ob-radio-dot', mode === 'remote' && 'is-checked')}>
              {mode === 'remote' && <CheckMark />}
            </span>
          </div>
          <div className='mt-3 text-[13.5px] font-semibold text-foreground'>{t('连接远端服务器')}</div>
          <div className='mt-1 text-[12px] leading-relaxed text-muted-foreground'>
            {t('连接已在 NAS、Docker 或云主机部署的网关，本机不启动后台服务')}
          </div>
        </button>
      </div>

      {mode === 'local' ? (
        <Card className='overflow-hidden'>
          <CardContent className='divide-y divide-hairline p-0'>
            {/* 监听端口 */}
            <div className='flex flex-col gap-2.5 px-4 py-3.5'>
              <div className='flex flex-wrap items-center justify-between gap-3'>
                <div>
                  <div className='text-[13px] font-medium text-foreground'>{t('网关监听端口')}</div>
                  <div className='text-[12px] text-muted-foreground'>
                    <code>{`http://127.0.0.1:${portValid ? parsedPort : initialPort}/v1`}</code>
                  </div>
                </div>
                <div className='flex items-center gap-2'>
                  <Input
                    type='number'
                    min={1024}
                    max={65535}
                    value={portInput}
                    disabled={submitting || portFromEnv}
                    aria-label={t('网关监听端口')}
                    onChange={e => {
                      setPortInput(e.target.value)
                      setPortCheckNote(null)
                      setFormError('')
                    }}
                    onBlur={() => {
                      if (portValid && parsedPort !== initialPort) {
                        void handleCheckPort(parsedPort)
                      }
                    }}
                    className='w-[104px] text-center font-mono tabular-nums'
                  />
                  {!portValid ? (
                    <Badge variant='destructive'>1024–65535</Badge>
                  ) : showConflict ? (
                    <Badge variant='destructive'>
                      <BadgeDot />
                      {backendFailure?.label || t('端口被占用')}
                    </Badge>
                  ) : portCheckNote ? (
                    <Badge variant={portCheckNote.ok ? 'success' : 'destructive'}>
                      <BadgeDot />
                      {portCheckNote.ok ? t('端口可用') : t('不可用')}
                    </Badge>
                  ) : backendReady ? (
                    <Badge variant='success'>
                      <BadgeDot />
                      {t('运行中')}
                    </Badge>
                  ) : (
                    <Badge variant='outline'>{t('默认端口')}</Badge>
                  )}
                </div>
              </div>

              {showConflict && (
                <Alert variant='warning' className='flex flex-wrap items-center justify-between gap-2 py-2'>
                  <AlertDescription>
                    {backendFailure?.message || t('当前端口已被其他程序占用，请更换空闲端口。')}
                  </AlertDescription>
                  <Button
                    size='xs'
                    variant='outline'
                    disabled={submitting}
                    onClick={() => {
                      const nextPort = initialPort === 3065 ? 3066 : 3065
                      setPortInput(String(nextPort))
                      void handleCheckPort(nextPort)
                    }}
                  >
                    {t('换用空闲端口')}
                  </Button>
                </Alert>
              )}

              {portCheckNote && !portCheckNote.ok && (
                <div className='text-[12px] text-destructive'>{portCheckNote.text}</div>
              )}
            </div>

            {/* 网络访问 */}
            <div className='px-4 py-3.5'>
              <div className='flex items-center justify-between gap-3'>
                <label htmlFor='ob-lan-access' className='min-w-0 cursor-pointer'>
                  <div className='flex items-center gap-2 text-[13px] font-medium text-foreground'>
                    <span>{t('允许其他设备访问网关')}</span>
                    <Badge variant={appDraft.lanAccess ? 'brand' : 'outline'} shape='tag'>
                      {appDraft.lanAccess ? '0.0.0.0' : '127.0.0.1'}
                    </Badge>
                  </div>
                  <div className='mt-0.5 text-[12px] text-muted-foreground'>
                    {t('开启后监听所有网卡，并需使用管理员密码保护管理面板')}
                  </div>
                </label>
                <Switch
                  id='ob-lan-access'
                  checked={appDraft.lanAccess}
                  disabled={submitting}
                  onCheckedChange={checked => {
                    setAppDraft(prev => ({
                      ...prev,
                      lanAccess: checked,
                      lanPanel: checked ? prev.lanPanel : false,
                    }))
                    setFormError('')
                  }}
                />
              </div>

              {appDraft.lanAccess && (
                <div className='mt-3 rounded-md border border-border bg-surface-2/70 p-3'>
                  {!adminRegistered && (
                    <div className='mb-3 grid grid-cols-1 gap-3 sm:grid-cols-2'>
                      <Field>
                        <FieldLabel htmlFor='ob-lan-admin-user'>{t('账号')}</FieldLabel>
                        <Input
                          id='ob-lan-admin-user'
                          autoComplete='username'
                          disabled={submitting}
                          value={adminUser}
                          onChange={e => setAdminUser(e.target.value)}
                          placeholder={t('管理员账号')}
                        />
                      </Field>
                      <Field>
                        <FieldLabel htmlFor='ob-lan-admin-pass'>{t('密码')}</FieldLabel>
                        <Input
                          id='ob-lan-admin-pass'
                          type='password'
                          autoComplete='new-password'
                          disabled={submitting}
                          value={adminPassword}
                          onChange={e => setAdminPassword(e.target.value)}
                          placeholder={t('至少 8 位')}
                        />
                      </Field>
                    </div>
                  )}

                  <label
                    htmlFor='ob-lan-panel'
                    className='flex cursor-pointer items-center justify-between gap-3'
                  >
                    <span className='text-[12.5px] text-subtle'>{t('同时开放网页管理面板')}</span>
                    <Switch
                      id='ob-lan-panel'
                      size='sm'
                      checked={appDraft.lanPanel}
                      disabled={submitting}
                      onCheckedChange={checked =>
                        setAppDraft(prev => ({ ...prev, lanPanel: checked }))
                      }
                    />
                  </label>
                </div>
              )}
            </div>

            {/* 托盘与开机自启 */}
            <Item className='rounded-none px-4 py-2.5'>
              <ItemContent>
                <label htmlFor='ob-close-tray' className='cursor-pointer'>
                  <ItemTitle>{t('关闭窗口时最小化到托盘')}</ItemTitle>
                  <ItemDescription>{t('关窗后保持后台网关不中断')}</ItemDescription>
                </label>
              </ItemContent>
              <ItemActions>
                <Switch
                  id='ob-close-tray'
                  checked={appDraft.closeToTray}
                  disabled={submitting}
                  onCheckedChange={checked =>
                    setAppDraft(prev => ({ ...prev, closeToTray: checked }))
                  }
                />
              </ItemActions>
            </Item>

            <Item className='rounded-none px-4 py-2.5'>
              <ItemContent>
                <label htmlFor='ob-autostart' className='cursor-pointer'>
                  <ItemTitle>{t('开机自动启动')}</ItemTitle>
                </label>
              </ItemContent>
              <ItemActions>
                <Switch
                  id='ob-autostart'
                  checked={appDraft.autostart}
                  disabled={submitting}
                  onCheckedChange={checked =>
                    setAppDraft(prev => ({ ...prev, autostart: checked }))
                  }
                />
              </ItemActions>
            </Item>
          </CardContent>
        </Card>
      ) : (
        <Card>
          <CardContent className='flex flex-col gap-3.5 p-4'>
            <div className='grid grid-cols-1 gap-3 sm:grid-cols-[1fr_180px]'>
              <Field>
                <FieldLabel htmlFor='ob-remote-address'>{t('服务器地址')}</FieldLabel>
                <Input
                  id='ob-remote-address'
                  className='font-mono'
                  spellCheck={false}
                  autoComplete='off'
                  disabled={submitting}
                  value={remoteAddress}
                  onChange={e => {
                    setRemoteAddress(e.target.value)
                    setProbeResult(null)
                    setFormError('')
                  }}
                  placeholder={t('192.168.1.10:3065 或 https://gw.example.com')}
                />
              </Field>
              <Field>
                <FieldLabel htmlFor='ob-remote-name'>{t('名称（选填）')}</FieldLabel>
                <Input
                  id='ob-remote-name'
                  maxLength={100}
                  disabled={submitting}
                  value={remoteName}
                  onChange={e => setRemoteName(e.target.value)}
                  placeholder={t('例如：家里 NAS')}
                />
              </Field>
            </div>

            <div className='flex flex-wrap items-center justify-between gap-2'>
              <div className='text-[12px] text-muted-foreground'>
                {normalizedRemote ? (
                  <span>{t('将连接至 {base}', { base: normalizedRemote })}</span>
                ) : (
                  <span>{t('未填写端口时默认使用 3065')}</span>
                )}
              </div>
              <div className='flex items-center gap-2'>
                {probeResult ? (
                  <span className='text-[12px] text-success'>
                    {t('连接正常 · {ms} ms', { ms: probeResult.latencyMs })}
                    {probeResult.version ? ` · v${probeResult.version}` : ''}
                  </span>
                ) : null}
                <Button
                  type='button'
                  size='sm'
                  variant='outline'
                  disabled={submitting || probing || !remoteAddress.trim()}
                  onClick={() => void handleProbeRemote()}
                >
                  {probing ? <Spinner className='size-3.5' /> : null}
                  {t('测试连接')}
                </Button>
              </div>
            </div>

            {normalizedRemote && insecurePublic(normalizedRemote) ? (
              <Alert variant='warning'>
                <AlertDescription>
                  {t('此地址使用公网明文 HTTP。建议改用 HTTPS，以免密码或密钥在传输中泄露。')}
                </AlertDescription>
              </Alert>
            ) : null}
          </CardContent>
        </Card>
      )}

      {formError ? <FieldError role='alert'>{formError}</FieldError> : null}
    </div>
  )
})
