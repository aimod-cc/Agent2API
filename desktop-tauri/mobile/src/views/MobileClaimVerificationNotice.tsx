import { useEffect, useSyncExternalStore } from 'react'
import {
  cancelClaimVerification,
  configureClaimVerificationHost,
  getClaimVerificationStatus,
  subscribeClaimVerification,
} from '../core/claim-verification'
import { t } from '../core/i18n'
import { store } from '../core/store'

export function MobileClaimVerificationNotice() {
  const state = useSyncExternalStore(subscribeClaimVerification, getClaimVerificationStatus)

  useEffect(() => {
    configureClaimVerificationHost({
      getAccounts: () => store.getState().session?.accounts?.accounts || [],
      getProviders: () => store.getState().session?.claimVerificationProviders,
      toast: (text, tone) => store.toast(text, tone),
    })
    return () => configureClaimVerificationHost(null)
  }, [])

  if (!state) return null
  const submitting = state.phase === 'submitting'
  const isZcode = state.provider === 'zcode' || state.provider === 'zcode-intl'
  const heading = isZcode
    ? t('ZCode 自动领取验证')
    : t('{provider} 领取人机验证', { provider: state.providerLabel || state.provider })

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
