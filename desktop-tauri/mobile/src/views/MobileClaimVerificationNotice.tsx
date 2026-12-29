import { useEffect, useRef, useSyncExternalStore } from 'react'
import {
  buildAlicom4Page,
  buildGeetest4Page,
  buildGeetestPage,
  formatHostedCaptchaError,
  isHostedFrameCaptchaEngine,
  parsePluginCaptchaResult,
  type Alicom4Config,
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
} from '../../../ui-shared/plugin-captcha-frames'
import { useCaptchaPopupSession, useHostedCaptchaPopupSession } from '../../../ui-shared/plugin-login-captcha-session'
import {
  cancelClaimCaptchaRequest,
  cancelClaimVerification,
  configureClaimVerificationHost,
  getClaimCaptchaRequest,
  getClaimVerificationStatus,
  resolveClaimCaptchaRequest,
  subscribeClaimVerification,
  type MobileClaimCaptchaRequest,
} from '../core/claim-verification'
import { t } from '../core/i18n'
import { store } from '../core/store'
import { BottomSheet } from '../ui/components'
import { mobileHostedCaptchaFrameUrl } from './MobileCaptcha'

function headingFor(provider: string, providerLabel: string): string {
  const isZcode = provider === 'zcode' || provider === 'zcode-intl'
  return isZcode
    ? t('ZCode 自动领取验证')
    : t('{provider} 领取人机验证', { provider: providerLabel || provider })
}

function MobileFrameClaimCaptchaSheet({ request }: { request: MobileClaimCaptchaRequest }) {
  const doneRef = useRef(false)
  const { frame, nonce, open, ready, failed, attempt, start, dismiss } = useCaptchaPopupSession({
    parseResult: value => parsePluginCaptchaResult(request.engine, value),
    onChange: value => {
      if (doneRef.current || !value || typeof value !== 'object') return
      doneRef.current = true
      resolveClaimCaptchaRequest(request.requestId, value as Record<string, string>)
    },
    onDismiss: () => {
      if (doneRef.current) return
      doneRef.current = true
      cancelClaimCaptchaRequest(request.requestId)
    },
  })

  useEffect(() => {
    doneRef.current = false
    start()
  }, [request.requestId, start])

  const page = open
    ? request.engine === 'alicom4'
      ? buildAlicom4Page(String((request.config as unknown as Alicom4Config).captchaId || ''), nonce)
      : request.engine === 'geetest4'
        ? buildGeetest4Page(request.config as unknown as Geetest4Config, nonce)
        : buildGeetestPage(request.config as unknown as GeetestConfig, nonce)
    : ''

  return (
    <BottomSheet
      open
      title={headingFor(request.provider, request.providerLabel)}
      onClose={() => {
        if (!doneRef.current) {
          doneRef.current = true
          dismiss()
          cancelClaimCaptchaRequest(request.requestId)
        }
      }}
    >
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', wordBreak: 'break-word' }}>
          {request.accountName} · {request.planName}
        </div>
        {failed ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
              {t('人机验证加载或验证失败，请检查网络或浏览器拦截后重试。')}
            </div>
            <button type='button' className='fc-btn is-tonal' onClick={start}>
              {t('重新验证')}
            </button>
          </div>
        ) : (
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
                {t('正在加载人机验证…')}
              </div>
            ) : null}
            {open ? (
              <iframe
                key={attempt}
                ref={frame}
                title={headingFor(request.provider, request.providerLabel)}
                sandbox='allow-scripts'
                referrerPolicy='no-referrer'
                style={{ display: 'block', width: '100%', height: '100%', border: 0, background: 'transparent' }}
                srcDoc={page}
              />
            ) : null}
          </div>
        )}
      </div>
    </BottomSheet>
  )
}

function MobileHostedClaimCaptchaSheet({
  request,
}: {
  request: MobileClaimCaptchaRequest & { engine: HostedCaptchaEngine }
}) {
  const doneRef = useRef(false)
  const frameUrl = mobileHostedCaptchaFrameUrl(request.engine)
  const { frame, src, open, ready, failed, errorCode, attempt, start, dismiss, onFrameLoad, onFrameError } =
    useHostedCaptchaPopupSession({
      engine: request.engine,
      config: request.config,
      frameUrl,
      parseResult: value => parsePluginCaptchaResult(request.engine, value),
      onChange: value => {
        if (doneRef.current || !value || typeof value !== 'object') return
        doneRef.current = true
        resolveClaimCaptchaRequest(request.requestId, value as Record<string, string>)
      },
      onDismiss: () => {
        if (doneRef.current) return
        doneRef.current = true
        cancelClaimCaptchaRequest(request.requestId)
      },
    })

  useEffect(() => {
    doneRef.current = false
    start()
  }, [request.requestId, start])

  return (
    <BottomSheet
      open
      title={headingFor(request.provider, request.providerLabel)}
      onClose={() => {
        if (!doneRef.current) {
          doneRef.current = true
          dismiss()
          cancelClaimCaptchaRequest(request.requestId)
        }
      }}
    >
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', wordBreak: 'break-word' }}>
          {request.accountName} · {request.planName}
        </div>
        {failed ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
              {formatHostedCaptchaError(request.engine, errorCode, t)}
            </div>
            <button type='button' className='fc-btn is-tonal' onClick={start}>
              {t('重新验证')}
            </button>
          </div>
        ) : (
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
                {t('正在加载人机验证…')}
              </div>
            ) : null}
            {open && src ? (
              <iframe
                key={attempt}
                ref={frame}
                title={headingFor(request.provider, request.providerLabel)}
                referrerPolicy='no-referrer'
                style={{ display: 'block', width: '100%', height: '100%', border: 0, background: 'transparent' }}
                src={src}
                onLoad={onFrameLoad}
                onError={onFrameError}
              />
            ) : null}
          </div>
        )}
      </div>
    </BottomSheet>
  )
}

export function MobileClaimVerificationNotice() {
  const state = useSyncExternalStore(subscribeClaimVerification, getClaimVerificationStatus)
  const captchaRequest = useSyncExternalStore(subscribeClaimVerification, getClaimCaptchaRequest)

  useEffect(() => {
    configureClaimVerificationHost({
      getAccounts: () => store.getState().session?.accounts?.accounts || [],
      getProviders: () => store.getState().session?.claimVerificationProviders,
      toast: (text, tone) => store.toast(text, tone),
    })
    return () => configureClaimVerificationHost(null)
  }, [])

  if (captchaRequest) {
    if (isHostedFrameCaptchaEngine(captchaRequest.engine)) {
      return (
        <MobileHostedClaimCaptchaSheet
          request={captchaRequest as MobileClaimCaptchaRequest & { engine: HostedCaptchaEngine }}
        />
      )
    }
    return <MobileFrameClaimCaptchaSheet request={captchaRequest} />
  }

  if (!state) return null
  const submitting = state.phase === 'submitting'
  const heading = headingFor(state.provider, state.providerLabel)

  return (
    <div
      role='status'
      aria-live='polite'
      style={{
        position: 'fixed',
        left: 16,
        right: 16,
        bottom: 'calc(env(safe-area-inset-bottom, 0px) + 76px)',
        zIndex: 2147482900,
        background: 'var(--fc-card)',
        border: '1px solid var(--fc-border)',
        borderRadius: 14,
        padding: '12px 14px',
        boxShadow: '0 10px 30px rgba(0, 0, 0, 0.22)',
        display: 'flex',
        flexDirection: 'column',
        gap: 6,
      }}
    >
      <div style={{ fontSize: 13.5, fontWeight: 700 }}>{heading}</div>
      <div style={{ fontSize: 12, color: 'var(--fc-text-muted)', wordBreak: 'break-word' }}>
        {state.accountName} · {state.planName}
      </div>
      <div style={{ fontSize: 12, color: 'var(--fc-text-muted)' }}>
        {submitting
          ? t('验证凭据正在提交，领取结果请查看签到记录')
          : t('正在为本次领取验证；若出现滑块，请手动完成')}
      </div>
      <div>
        <button
          type='button'
          className='fc-btn is-sm'
          disabled={submitting}
          onClick={() => cancelClaimVerification()}
        >
          {t('取消验证')}
        </button>
      </div>
    </div>
  )
}
