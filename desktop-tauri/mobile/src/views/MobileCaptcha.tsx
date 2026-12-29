import { useEffect, useRef, useState } from 'react'
import {
  buildAlicom4Page,
  buildGeetest4Page,
  buildGeetestPage,
  detectCaptchaEngine,
  formatHostedCaptchaError,
  isHostedFrameCaptchaEngine,
  isValidAlicom4Config,
  isValidAliyunConfig,
  isValidPluginCaptchaConfig,
  loadAliyunCaptchaApi,
  parseAlicom4Result,
  parseGeetestResult,
  parsePluginCaptchaResult,
  type Alicom4Config,
  type AliyunLoginConfig,
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
  type PluginCaptchaConfig,
} from '../../../ui-shared/plugin-captcha-frames'
import { useCaptchaPopupSession, useHostedCaptchaPopupSession } from '../../../ui-shared/plugin-login-captcha-session'
import { resolveUrl } from '../core/client'
import { t } from '../core/i18n'
import { activeEntryPath } from '../core/servers'
import { BottomSheet } from '../ui/components'

export function mobileHostedCaptchaFrameUrl(engine: HostedCaptchaEngine): string {
  const base = resolveUrl(`/api/plugin-captcha/frame/${engine}`)
  const entry = activeEntryPath().trim().replace(/^\/+|\/+$/g, '')
  return entry ? `${base}?entry=${encodeURIComponent(entry)}` : base
}

function MobileCaptchaSheet({
  buildPage,
  parseResult,
  disabled = false,
  onChange,
}: {
  buildPage: (nonce: string) => string
  parseResult: (value: unknown) => unknown
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  const {
    frame,
    nonce,
    open,
    ready,
    verified,
    failed,
    attempt,
    start,
    dismiss,
  } = useCaptchaPopupSession({ onChange, parseResult })

  const page = open ? buildPage(nonce) : ''

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      <button
        type='button'
        className={`fc-btn ${verified ? 'is-tonal' : ''}`}
        disabled={disabled}
        style={verified ? { color: 'var(--fc-success)', width: '100%' } : { width: '100%' }}
        onClick={start}
      >
        {verified ? t('人机验证已通过') : t('打开人机验证')}
      </button>
      {failed ? (
        <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
          {t('登录步骤读取失败，请刷新当前步骤或重新发起登录。')}
        </div>
      ) : null}
      <BottomSheet open={open} title={t('人机验证')} onClose={dismiss}>
        <div
          style={{
            position: 'relative',
            width: '100%',
            height: 'min(480px, 68dvh)',
            borderRadius: 12,
            overflow: 'hidden',
          }}
        >
          {!ready ? (
            <div
              style={{
                position: 'absolute',
                inset: 0,
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
                fontSize: 12.5,
                color: 'var(--fc-text-secondary)',
                background: 'var(--fc-block)',
                pointerEvents: 'none',
              }}
            >
              {t('正在进行人机验证…')}
            </div>
          ) : null}
          {open ? (
            <iframe
              key={attempt}
              ref={frame}
              title={t('人机验证')}
              sandbox='allow-scripts'
              referrerPolicy='no-referrer'
              style={{ display: 'block', width: '100%', height: '100%', border: 0, background: 'transparent' }}
              srcDoc={page}
            />
          ) : null}
        </div>
      </BottomSheet>
    </div>
  )
}

export function MobileAlicom4Captcha({
  config,
  disabled = false,
  onChange,
}: {
  config: Alicom4Config
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  if (!isValidAlicom4Config(config)) {
    return (
      <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
        {t('人机验证地址无效，请重新发起登录')}
      </div>
    )
  }

  return (
    <MobileCaptchaSheet
      buildPage={nonce => buildAlicom4Page(config.captchaId, nonce)}
      parseResult={parseAlicom4Result}
      disabled={disabled}
      onChange={onChange}
    />
  )
}

export function MobileGeetestCaptcha({
  config,
  disabled = false,
  onChange,
}: {
  config: GeetestConfig
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  return (
    <MobileCaptchaSheet
      buildPage={nonce => buildGeetestPage(config, nonce)}
      parseResult={parseGeetestResult}
      disabled={disabled}
      onChange={onChange}
    />
  )
}

export function MobileAliyunCaptcha({
  config,
  disabled = false,
  onChange,
}: {
  config: AliyunLoginConfig
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  const [busy, setBusy] = useState(false)
  const [verified, setVerified] = useState(false)
  const [error, setError] = useState('')
  const controller = useRef<AbortController | null>(null)
  const alive = useRef(true)

  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
      controller.current?.abort()
      controller.current = null
    }
  }, [])

  if (!isValidAliyunConfig(config)) {
    return (
      <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
        {t('人机验证地址无效，请重新发起登录')}
      </div>
    )
  }

  const start = async () => {
    if (disabled || busy) return
    const abort = new AbortController()
    controller.current = abort
    setBusy(true)
    setError('')
    setVerified(false)
    onChange(null)
    try {
      const api = await loadAliyunCaptchaApi()
      if (abort.signal.aborted || !alive.current) return
      if (api.isBusy()) throw new Error(t('已有验证码流程正在进行，请先完成或取消'))
      const protocol = config.protocol === 'v3' ? 'v3' : 'v2'
      const result = await api.requestToken(
        { prefix: config.prefix, sceneId: config.sceneId, region: config.region, protocol },
        abort.signal,
        { protocol },
      )
      if (abort.signal.aborted || !alive.current) return
      const param = typeof result?.param === 'string' ? result.param.trim() : ''
      if (!param || param.length > 32768 || /[\u0000-\u001f\u007f]/.test(param)) {
        throw new Error(t('人机验证未完成，请重试'))
      }
      setVerified(true)
      onChange({ engine: 'aliyun', param })
    } catch (cause) {
      if (!alive.current || abort.signal.aborted) return
      if (cause instanceof Error && (cause.name === 'CaptchaCancelledError' || cause.name === 'AbortError')) {
        setError('')
      } else {
        setError(cause instanceof Error && cause.message ? t(cause.message) : t('人机验证未完成，请重试'))
      }
    } finally {
      if (controller.current === abort) controller.current = null
      if (alive.current) setBusy(false)
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      <button
        type='button'
        className={`fc-btn ${verified ? 'is-tonal' : ''}`}
        disabled={disabled || busy}
        style={verified ? { color: 'var(--fc-success)', width: '100%' } : { width: '100%' }}
        onClick={() => void start()}
      >
        {busy ? t('正在进行人机验证…') : verified ? t('人机验证已通过') : t('打开人机验证')}
      </button>
      {error ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{error}</div> : null}
    </div>
  )
}

function MobileHostedCaptchaButton({
  engine,
  config,
  disabled = false,
  onChange,
}: {
  engine: HostedCaptchaEngine
  config: Record<string, unknown>
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  const frameUrl = mobileHostedCaptchaFrameUrl(engine)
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
  })

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      <button
        type='button'
        className={`fc-btn ${verified ? 'is-tonal' : ''}`}
        disabled={disabled}
        style={verified ? { color: 'var(--fc-success)', width: '100%' } : { width: '100%' }}
        onClick={start}
      >
        {verified ? t('人机验证已通过') : t('打开人机验证')}
      </button>
      {failed ? (
        <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
          {formatHostedCaptchaError(engine, errorCode, t)}
        </div>
      ) : null}
      <BottomSheet open={open} title={t('人机验证')} onClose={dismiss}>
        <div
          style={{
            position: 'relative',
            width: '100%',
            height: 'min(480px, 68dvh)',
            borderRadius: 12,
            overflow: 'hidden',
          }}
        >
          {!ready ? (
            <div
              style={{
                position: 'absolute',
                inset: 0,
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
                fontSize: 12.5,
                color: 'var(--fc-text-secondary)',
                background: 'var(--fc-block)',
                pointerEvents: 'none',
              }}
            >
              {t('正在进行人机验证…')}
            </div>
          ) : null}
          {open && src ? (
            <iframe
              key={attempt}
              ref={frame}
              title={t('人机验证')}
              referrerPolicy='no-referrer'
              style={{ display: 'block', width: '100%', height: '100%', border: 0, background: 'transparent' }}
              src={src}
              onLoad={onFrameLoad}
              onError={onFrameError}
            />
          ) : null}
        </div>
      </BottomSheet>
    </div>
  )
}

export function MobilePluginCaptcha({
  config,
  disabled = false,
  onChange,
}: {
  config: PluginCaptchaConfig
  disabled?: boolean
  onChange: (value: unknown) => void
}) {
  const engine = detectCaptchaEngine(config)
  if (!engine || !isValidPluginCaptchaConfig(config)) {
    return (
      <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
        {t('人机验证地址无效，请重新发起登录')}
      </div>
    )
  }
  if (engine === 'aliyun') {
    return <MobileAliyunCaptcha config={config as AliyunLoginConfig} disabled={disabled} onChange={onChange} />
  }
  if (isHostedFrameCaptchaEngine(engine)) {
    return (
      <MobileHostedCaptchaButton
        engine={engine}
        config={config as unknown as Record<string, unknown>}
        disabled={disabled}
        onChange={onChange}
      />
    )
  }
  if (engine === 'alicom4') {
    return <MobileAlicom4Captcha config={config as Alicom4Config} disabled={disabled} onChange={onChange} />
  }
  if (engine === 'geetest4') {
    const cfg = config as Geetest4Config
    return (
      <MobileCaptchaSheet
        buildPage={nonce => buildGeetest4Page(cfg, nonce)}
        parseResult={value => parsePluginCaptchaResult('geetest4', value)}
        disabled={disabled}
        onChange={onChange}
      />
    )
  }
  return <MobileGeetestCaptcha config={config as GeetestConfig} disabled={disabled} onChange={onChange} />
}
