import { useCallback, useEffect, useRef, useState } from 'react'
import {
  cancelPlanCaptcha,
  captchaPoolStats,
  verifyPlanChannel,
  type CaptchaPhase,
  type CaptchaPoolStats,
} from '../core/api-zcode'
import { t } from '../core/i18n'
import { store } from '../core/store'
import { CommonCard } from '../ui/components'

export function MobileAccountCaptchaCard({ accountId }: { accountId: string }) {
  const [stats, setStats] = useState<CaptchaPoolStats | null>(null)
  const [loading, setLoading] = useState(false)
  const [phase, setPhase] = useState<CaptchaPhase | ''>('')
  const [error, setError] = useState('')
  const controller = useRef<AbortController | null>(null)
  const mounted = useRef(true)

  const refresh = useCallback(async () => {
    setLoading(true)
    setError('')
    try {
      const next = await captchaPoolStats(accountId)
      if (mounted.current) setStats(next)
    } catch (cause) {
      if (mounted.current) {
        setError(cause instanceof Error ? cause.message : t('验证码状态读取失败，请刷新后重试'))
      }
    } finally {
      if (mounted.current) setLoading(false)
    }
  }, [accountId])

  useEffect(() => {
    mounted.current = true
    void refresh()
    return () => {
      mounted.current = false
      controller.current?.abort()
      controller.current = null
    }
  }, [refresh])

  const startVerify = async () => {
    if (controller.current) return
    const abort = new AbortController()
    controller.current = abort
    setPhase('preparing')
    setError('')
    try {
      const ok = await verifyPlanChannel(accountId, abort.signal, next => {
        if (mounted.current && !abort.signal.aborted) setPhase(next)
      })
      if (mounted.current && !abort.signal.aborted) {
        if (ok) store.toast(t('人机验证已通过'), 'success')
        void refresh()
      }
    } catch (cause) {
      if (mounted.current && !abort.signal.aborted && !['AbortError', 'CaptchaCancelledError'].includes((cause as Error)?.name)) {
        setError(cause instanceof Error ? cause.message : t('验证码验证未完成，请刷新配置后重试'))
      }
    } finally {
      if (controller.current === abort) controller.current = null
      if (mounted.current) setPhase('')
    }
  }

  const busy = Boolean(phase)
  const statusText = error
    ? error
    : !stats
      ? t('读取中…')
      : stats.required === false
        ? t('当前模型请求免人机验证')
        : t('验证码令牌：{counts}', { counts: `${Number(stats.ready) || 0} / ${Number(stats.target) || 3}` })

  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <div>
          <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('人机验证令牌池')}</div>
          <div style={{ fontSize: 12, color: error ? 'var(--fc-danger)' : 'var(--fc-text-secondary)', marginTop: 2 }}>
            {statusText}
          </div>
        </div>
        <button type='button' className='fc-btn is-sm is-tonal' disabled={loading || busy} onClick={() => void refresh()}>
          {t('刷新')}
        </button>
      </div>
      {stats?.required !== false ? (
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            type='button'
            className='fc-btn is-primary'
            style={{ flex: 1 }}
            disabled={busy || loading || Boolean(error)}
            onClick={() => void startVerify()}
          >
            {busy ? t('正在验证…') : t('开始验证')}
          </button>
          {busy ? (
            <button
              type='button'
              className='fc-btn is-tonal'
              disabled={phase === 'submitting'}
              onClick={() => {
                controller.current?.abort()
                cancelPlanCaptcha()
              }}
            >
              {t('取消验证')}
            </button>
          ) : null}
        </div>
      ) : null}
    </CommonCard>
  )
}
