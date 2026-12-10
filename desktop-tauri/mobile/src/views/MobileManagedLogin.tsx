import { useEffect, useRef, useState } from 'react'
import { loadAliyunCaptchaApi, safeHttpsUrl } from '../../../ui-shared/plugin-captcha-frames'
import { submitLoginInteraction, type ManagedInteractionStep } from '../core/api'
import { copyText } from '../core/format'
import { t } from '../core/i18n'
import { openExternalUrl } from '../core/servers'
import { store } from '../core/store'

export function MobileManagedStep({
  step,
  stateToken,
  onBusyChange,
  onRefresh,
}: {
  step: ManagedInteractionStep
  stateToken: string
  onBusyChange: (busy: boolean) => void
  onRefresh: () => Promise<void>
}) {
  const [callbackUrl, setCallbackUrl] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const controller = useRef<AbortController | null>(null)
  const alive = useRef(true)

  useEffect(() => {
    alive.current = true
    setCallbackUrl('')
    setError('')
    setNotice('')
    return () => {
      alive.current = false
      controller.current?.abort()
      controller.current = null
    }
  }, [step.id])

  const browserUrl = step.browser ? safeHttpsUrl(step.browser.url) : ''

  const handleCaptcha = async () => {
    if (!step.captcha || busy || step.status !== 'ready') return
    const abort = new AbortController()
    controller.current = abort
    setBusy(true)
    onBusyChange(true)
    setError('')
    setNotice('')
    try {
      const api = await loadAliyunCaptchaApi()
      if (abort.signal.aborted || !alive.current) return
      if (api.isBusy()) throw new Error(t('已有验证码流程正在进行，请先完成或取消'))
      const result = await api.requestToken(
        {
          prefix: step.captcha.prefix,
          sceneId: step.captcha.sceneId,
          region: step.captcha.region,
          protocol: 'v2',
        },
        abort.signal,
        { protocol: 'v2' },
      )
      if (abort.signal.aborted || !alive.current) return
      const param = typeof result?.param === 'string' ? result.param.trim() : ''
      if (!param) throw new Error(t('登录验证未完成，请刷新当前步骤后重试。'))
      await submitLoginInteraction({
        state: stateToken,
        interaction: step.id,
        inputs: {},
        captcha: { engine: 'aliyun', configId: step.captcha.configId, param },
      })
      if (alive.current) await onRefresh()
    } catch (cause) {
      if (!alive.current || abort.signal.aborted) return
      if (cause instanceof Error && ['CaptchaCancelledError', 'AbortError'].includes(cause.name)) {
        setNotice(t('已取消人机验证，可点击下方按钮重新开始。'))
      } else {
        setError(cause instanceof Error && cause.message ? t(cause.message) : t('登录验证未完成，请刷新当前步骤后重试。'))
      }
    } finally {
      if (controller.current === abort) controller.current = null
      if (alive.current) setBusy(false)
      onBusyChange(false)
    }
  }

  const handleSubmitCallback = async () => {
    const trimmed = callbackUrl.trim()
    if (!trimmed || busy || step.status !== 'ready') return
    setBusy(true)
    onBusyChange(true)
    setError('')
    setNotice('')
    try {
      await submitLoginInteraction({
        state: stateToken,
        interaction: step.id,
        inputs: { callbackUrl: trimmed },
        captcha: null,
      })
      if (alive.current) {
        setCallbackUrl('')
        setNotice(t('回调已提交，仍需等待网关确认账号登录完成。'))
        await onRefresh()
      }
    } catch (cause) {
      if (alive.current) {
        setError(cause instanceof Error && cause.message ? t(cause.message) : t('回调提交失败'))
      }
    } finally {
      if (alive.current) setBusy(false)
      onBusyChange(false)
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {step.message ? (
        <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', lineHeight: 1.5, whiteSpace: 'pre-wrap' }}>
          {step.message}
        </div>
      ) : null}

      {step.status !== 'ready' ? (
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {step.status === 'preparing' ? t('正在准备安全登录，请稍候…') : t('正在处理本次登录，请勿重复提交。')}
        </div>
      ) : null}

      {step.captcha ? (
        <button
          type='button'
          className='fc-btn is-primary'
          style={{ width: '100%' }}
          disabled={busy || step.status !== 'ready'}
          onClick={() => void handleCaptcha()}
        >
          {busy ? t('正在进行人机验证…') : t('开始登录验证')}
        </button>
      ) : null}

      {step.browser && browserUrl ? (
        <>
          <div style={{ display: 'flex', gap: 8 }}>
            <button
              type='button'
              className='fc-btn is-primary'
              style={{ flex: 1 }}
              disabled={busy || step.status !== 'ready'}
              onClick={() => void openExternalUrl(browserUrl)}
            >
              {t('打开授权页面')}
            </button>
            <button
              type='button'
              className='fc-btn is-tonal'
              disabled={busy}
              onClick={() => {
                void copyText(browserUrl).then(ok => {
                  store.toast(ok ? t('已复制授权链接') : t('复制失败'), ok ? 'success' : 'danger')
                })
              }}
            >
              {t('复制链接')}
            </button>
          </div>
          {step.browser.manualCallback ? (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                {t('授权完成后如未自动返回，请粘贴本次完整回调地址。')}
              </span>
              <input
                type='password'
                autoComplete='off'
                className='fc-input'
                disabled={busy || step.status !== 'ready'}
                placeholder={t('粘贴完整回调地址（http://127.0.0.1:... 或 http://localhost:...）')}
                value={callbackUrl}
                onChange={e => {
                  setCallbackUrl(e.currentTarget.value)
                  setError('')
                }}
              />
              <button
                type='button'
                className='fc-btn is-primary'
                style={{ width: '100%' }}
                disabled={busy || step.status !== 'ready' || !callbackUrl.trim()}
                onClick={() => void handleSubmitCallback()}
              >
                {busy ? t('提交中…') : t('提交授权回调')}
              </button>
            </div>
          ) : null}
        </>
      ) : null}

      {notice ? <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{notice}</div> : null}
      {error ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{error}</div> : null}
    </div>
  )
}
