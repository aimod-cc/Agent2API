import * as React from 'react'
import { Alert, Button, Spinner } from '@ui'
import {
  isValidAliyunConfig,
  loadAliyunCaptchaApi,
  type AliyunLoginConfig,
} from './plugin-captcha-frames'
import { isCaptchaBusy, setCaptchaBusy } from './plugin-captcha-busy'

export type { AliyunLoginConfig }

export function AliyunCaptcha({
  config,
  onChange,
  disabled = false,
  t,
}: {
  config: AliyunLoginConfig
  onChange: (value: unknown) => void
  disabled?: boolean
  t: (key: string) => string
}) {
  const [busy, setBusy] = React.useState(false)
  const [verified, setVerified] = React.useState(false)
  const [error, setError] = React.useState('')
  const controller = React.useRef<AbortController | null>(null)
  const owner = React.useRef(Symbol('aliyun-login-captcha'))
  const alive = React.useRef(true)

  React.useEffect(() => {
    alive.current = true
    const ownerKey = owner.current
    return () => {
      alive.current = false
      controller.current?.abort()
      controller.current = null
      setCaptchaBusy(ownerKey, false)
    }
  }, [])

  if (!isValidAliyunConfig(config)) {
    return <Alert variant='destructive'>{t('人机验证地址无效，请重新发起登录')}</Alert>
  }

  async function start() {
    if (disabled || busy) return
    if (isCaptchaBusy()) {
      setError(t('已有验证码流程正在进行，请先完成或取消'))
      return
    }
    const abort = new AbortController()
    controller.current = abort
    setBusy(true)
    setError('')
    setVerified(false)
    onChange(null)
    setCaptchaBusy(owner.current, true)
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
      setCaptchaBusy(owner.current, false)
      if (controller.current === abort) controller.current = null
      if (alive.current) setBusy(false)
    }
  }

  return (
    <div className='flex flex-col gap-2'>
      <Button type='button' variant={verified ? 'outline' : 'default'} disabled={disabled || busy} onClick={() => void start()}>
        {busy ? <Spinner className='size-3.5' /> : null}
        {busy ? t('正在进行人机验证…') : verified ? t('人机验证已通过') : t('打开人机验证')}
      </Button>
      {error ? <Alert variant='destructive'>{error}</Alert> : null}
    </div>
  )
}
