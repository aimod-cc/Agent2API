import * as React from 'react'
import {
  Alert,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogHeader,
  DialogTitle,
  Spinner,
} from '@ui'
import { setCaptchaBusy } from './plugin-captcha-busy'
import {
  buildAlicom4Page,
  buildGeetest4Page,
  buildGeetestPage,
  detectCaptchaEngine,
  formatHostedCaptchaError,
  isHostedFrameCaptchaEngine,
  isValidPluginCaptchaConfig,
  parsePluginCaptchaResult,
  resolveHostedCaptchaFrameUrl,
  type Alicom4Config,
  type AliyunLoginConfig,
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
  type PluginCaptchaConfig,
} from './plugin-captcha-frames'
import { useHostedCaptchaPopupSession } from './plugin-login-captcha-session'
import { PluginCaptchaDialog } from './plugin-login-captcha-dialog'
import { AliyunCaptcha } from './plugin-login-aliyun'

function HostedPluginCaptchaDialog({
  engine,
  config,
  onChange,
  disabled = false,
  resolveFrameUrl,
  t,
}: {
  engine: HostedCaptchaEngine
  config: Record<string, unknown>
  onChange: (value: unknown) => void
  disabled?: boolean
  resolveFrameUrl?: (engine: HostedCaptchaEngine) => string
  t: (key: string) => string
}) {
  const owner = React.useMemo(() => Symbol(`hosted-captcha-${engine}`), [engine])
  const onBusyChange = React.useCallback((busy: boolean) => {
    setCaptchaBusy(owner, busy)
  }, [owner])

  const frameUrl = resolveHostedCaptchaFrameUrl(engine, resolveFrameUrl)
  const {
    frame,
    src,
    open,
    ready,
    verified,
    failed,
    errorCode,
    attempt,
    start,
    dismiss,
    onFrameLoad,
    onFrameError,
  } = useHostedCaptchaPopupSession({
    engine,
    config,
    frameUrl,
    parseResult: value => parsePluginCaptchaResult(engine, value),
    onChange,
    onBusyChange,
  })

  return (
    <div className='flex flex-col gap-2'>
      <Button
        type='button'
        variant={verified ? 'secondary' : 'outline'}
        disabled={disabled}
        onClick={start}
      >
        {verified ? t('人机验证已通过') : t('打开人机验证')}
      </Button>
      {failed ? (
        <Alert variant='destructive'>
          {formatHostedCaptchaError(engine, errorCode, t)}
        </Alert>
      ) : null}
      <Dialog
        open={open}
        onOpenChange={(next, details) => {
          if (!next && details.reason === 'focus-out') {
            details.cancel()
            return
          }
          if (!next) dismiss()
        }}
      >
        <DialogContent overlayForceRender className='w-[min(460px,calc(100vw-24px))] gap-0'>
          <DialogHeader>
            <DialogTitle>{t('人机验证')}</DialogTitle>
          </DialogHeader>
          <DialogBody className='relative overflow-hidden p-0'>
            {!ready ? (
              <div className='pointer-events-none absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 bg-surface text-xs text-muted-foreground'>
                <Spinner />
                <span>{t('正在进行人机验证…')}</span>
              </div>
            ) : null}
            {open && src ? (
              <iframe
                key={attempt}
                ref={frame}
                title={t('人机验证')}
                referrerPolicy='no-referrer'
                className='block h-[min(480px,calc(100vh-140px))] w-full border-0 bg-transparent'
                src={src}
                onLoad={onFrameLoad}
                onError={onFrameError}
              />
            ) : null}
          </DialogBody>
        </DialogContent>
      </Dialog>
    </div>
  )
}

export function PluginLoginCaptcha({
  config,
  onChange,
  disabled = false,
  resolveFrameUrl,
  t,
}: {
  config: PluginCaptchaConfig
  onChange: (value: unknown) => void
  disabled?: boolean
  resolveFrameUrl?: (engine: HostedCaptchaEngine) => string
  t: (key: string) => string
}) {
  const engine = detectCaptchaEngine(config)
  if (!engine || !isValidPluginCaptchaConfig(config)) {
    return <Alert variant='destructive'>{t('人机验证地址无效，请重新发起登录')}</Alert>
  }
  if (engine === 'aliyun') {
    return <AliyunCaptcha config={config as AliyunLoginConfig} onChange={onChange} disabled={disabled} t={t} />
  }
  if (isHostedFrameCaptchaEngine(engine)) {
    return (
      <HostedPluginCaptchaDialog
        engine={engine}
        config={config as unknown as Record<string, unknown>}
        onChange={onChange}
        disabled={disabled}
        resolveFrameUrl={resolveFrameUrl}
        t={t}
      />
    )
  }
  if (engine === 'alicom4') {
    const cfg = config as Alicom4Config
    return (
      <PluginCaptchaDialog
        buildPage={nonce => buildAlicom4Page(cfg.captchaId, nonce)}
        parseResult={value => parsePluginCaptchaResult('alicom4', value)}
        onChange={onChange}
        disabled={disabled}
        t={t}
      />
    )
  }
  if (engine === 'geetest4') {
    const cfg = config as Geetest4Config
    return (
      <PluginCaptchaDialog
        buildPage={nonce => buildGeetest4Page(cfg, nonce)}
        parseResult={value => parsePluginCaptchaResult('geetest4', value)}
        onChange={onChange}
        disabled={disabled}
        t={t}
      />
    )
  }
  const cfg = config as GeetestConfig
  return (
    <PluginCaptchaDialog
      buildPage={nonce => buildGeetestPage(cfg, nonce)}
      parseResult={value => parsePluginCaptchaResult('geetest', value)}
      onChange={onChange}
      disabled={disabled}
      t={t}
    />
  )
}
