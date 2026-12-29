import { useCallback, useEffect, useRef, useState } from 'react'
import { isCaptchaBusy, setCaptchaBusy } from '../../../ui-shared/plugin-captcha-busy'
import {
  buildAlicom4Page,
  buildGeetest4Page,
  buildGeetestPage,
  formatHostedCaptchaError,
  isHostedFrameCaptchaEngine,
  loadAliyunCaptchaApi,
  parsePluginCaptchaResult,
  type Alicom4Config,
  type AliyunLoginConfig,
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
} from '../../../ui-shared/plugin-captcha-frames'
import { useCaptchaPopupSession, useHostedCaptchaPopupSession } from '../../../ui-shared/plugin-login-captcha-session'
import { completeTaskCaptcha, pollTaskCaptcha, type MobileTaskCaptchaTask } from '../core/api-task-plugins'
import { t } from '../core/i18n'
import { BottomSheet } from '../ui/components'
import { mobileHostedCaptchaFrameUrl } from './MobileCaptcha'

const CLIENT_ID = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
  ? `mob-tcap-${crypto.randomUUID()}`
  : `mob-tcap-${Date.now()}-${Math.random().toString(36).slice(2)}`

function MobileFrameCaptchaSheet({
  task,
  onVerified,
  onCancel,
}: {
  task: MobileTaskCaptchaTask
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = useRef(false)
  const { frame, nonce, open, ready, attempt, start, dismiss } = useCaptchaPopupSession({
    parseResult: value => parsePluginCaptchaResult(task.engine, value),
    onChange: value => {
      if (doneRef.current || !value || typeof value !== 'object') return
      doneRef.current = true
      onVerified(value as Record<string, string>)
    },
    onDismiss: () => {
      if (doneRef.current) return
      doneRef.current = true
      onCancel()
    },
  })

  useEffect(() => {
    doneRef.current = false
    start()
  }, [task.requestId])

  const page = open
    ? task.engine === 'alicom4'
      ? buildAlicom4Page(String((task.config as Alicom4Config).captchaId || ''), nonce)
      : task.engine === 'geetest4'
        ? buildGeetest4Page(task.config as unknown as Geetest4Config, nonce)
        : buildGeetestPage(task.config as unknown as GeetestConfig, nonce)
    : ''

  return (
    <BottomSheet
      open
      title={task.title || t('定时任务人机验证')}
      onClose={() => {
        if (!doneRef.current) {
          doneRef.current = true
          dismiss()
          onCancel()
        }
      }}
    >
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {task.pluginName}{task.jobName ? ` · ${task.jobName}` : ''}
        </div>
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
              title={task.title || t('人机验证')}
              sandbox='allow-scripts'
              referrerPolicy='no-referrer'
              style={{ display: 'block', width: '100%', height: '100%', border: 0, background: 'transparent' }}
              srcDoc={page}
            />
          ) : null}
        </div>
      </div>
    </BottomSheet>
  )
}

function MobileHostedTaskCaptchaSheet({
  task,
  onVerified,
  onCancel,
}: {
  task: MobileTaskCaptchaTask & { engine: HostedCaptchaEngine }
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = useRef(false)
  const frameUrl = mobileHostedCaptchaFrameUrl(task.engine)
  const { frame, src, open, ready, failed, errorCode, attempt, start, dismiss, onFrameLoad, onFrameError } =
    useHostedCaptchaPopupSession({
      engine: task.engine,
      config: task.config,
      frameUrl,
      parseResult: value => parsePluginCaptchaResult(task.engine, value),
      onChange: value => {
        if (doneRef.current || !value || typeof value !== 'object') return
        doneRef.current = true
        onVerified(value as Record<string, string>)
      },
      onDismiss: () => {
        if (doneRef.current) return
        doneRef.current = true
        onCancel()
      },
    })

  useEffect(() => {
    doneRef.current = false
    start()
  }, [task.requestId, start])

  return (
    <BottomSheet
      open
      title={task.title || t('定时任务人机验证')}
      onClose={() => {
        if (!doneRef.current) {
          doneRef.current = true
          dismiss()
          onCancel()
        }
      }}
    >
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {task.pluginName}{task.jobName ? ` · ${task.jobName}` : ''}
        </div>
        {failed ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>
              {formatHostedCaptchaError(task.engine, errorCode, t)}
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
                title={task.title || t('人机验证')}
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

export function MobileTaskCaptchaNotice() {
  const [active, setActive] = useState<MobileTaskCaptchaTask | null>(null)
  const [phase, setPhase] = useState<'preparing' | 'verifying' | 'submitting'>('preparing')
  const activeRef = useRef<MobileTaskCaptchaTask | null>(null)
  const abortRef = useRef<AbortController | null>(null)
  const ownerRef = useRef(Symbol('mobile-task-plugin-captcha'))
  const handledRef = useRef(new Map<string, number>())
  const pollingRef = useRef(false)

  const finishTask = useCallback(async (
    task: MobileTaskCaptchaTask,
    status: 'verified' | 'cancelled' | 'timeout' | 'failed',
    result?: Record<string, unknown>,
  ) => {
    try {
      await completeTaskCaptcha({
        clientId: CLIENT_ID,
        requestId: task.requestId,
        status,
        ...(status === 'verified' && result ? { result } : {}),
      })
    } catch {
      /* ignore */
    } finally {
      if (activeRef.current?.requestId === task.requestId) {
        activeRef.current = null
        setActive(null)
        setCaptchaBusy(ownerRef.current, false)
      }
    }
  }, [])

  const runAliyun = useCallback(async (task: MobileTaskCaptchaTask) => {
    const controller = new AbortController()
    abortRef.current = controller
    const deadlineTimer = window.setTimeout(() => controller.abort(), Math.max(1000, task.remainingMs - 500))
    setPhase('preparing')
    try {
      const runtime = await loadAliyunCaptchaApi()
      if (controller.signal.aborted) {
        await finishTask(task, 'cancelled')
        return
      }
      if (runtime.isBusy()) {
        await finishTask(task, 'failed')
        return
      }
      const cfg = task.config as unknown as AliyunLoginConfig
      const protocol = cfg.protocol === 'v3' ? 'v3' : 'v2'
      const res = await runtime.requestToken(
        { prefix: cfg.prefix, sceneId: cfg.sceneId, region: cfg.region, protocol },
        controller.signal,
        {
          protocol,
          onPhase: next => {
            if (next === 'preparing' || next === 'verifying' || next === 'submitting') setPhase(next)
          },
        },
      )
      if (controller.signal.aborted) {
        await finishTask(task, 'cancelled')
        return
      }
      const param = typeof res?.param === 'string' ? res.param.trim() : ''
      if (!param) {
        await finishTask(task, 'failed')
        return
      }
      setPhase('submitting')
      await finishTask(task, 'verified', { param })
    } catch (cause) {
      const cancelled = controller.signal.aborted
        || (cause instanceof Error && ['AbortError', 'CaptchaCancelledError'].includes(cause.name))
      await finishTask(task, cancelled ? 'cancelled' : 'failed')
    } finally {
      window.clearTimeout(deadlineTimer)
      if (abortRef.current === controller) abortRef.current = null
    }
  }, [finishTask])

  useEffect(() => {
    let stopped = false
    let timer = 0

    const schedule = (ms: number) => {
      window.clearTimeout(timer)
      if (!stopped) timer = window.setTimeout(() => void pollOnce(), ms)
    }

    const pollOnce = async () => {
      if (stopped || pollingRef.current) return
      if (document.visibilityState !== 'visible') {
        window.clearTimeout(timer)
        return
      }
      if (activeRef.current) {
        schedule(3500)
        return
      }
      pollingRef.current = true
      const ready = !isCaptchaBusy()
      let nextDelay = 10_000
      try {
        const res = await pollTaskCaptcha(CLIENT_ID, ready)
        if (stopped) return
        if (typeof res?.pollIntervalMs === 'number' && Number.isFinite(res.pollIntervalMs)) {
          nextDelay = Math.min(30_000, Math.max(2_000, Math.round(res.pollIntervalMs)))
        }
        const task = res?.task
        if (task && !activeRef.current && ready) {
          const now = Date.now()
          for (const [k, exp] of handledRef.current) if (exp <= now) handledRef.current.delete(k)
          if (!handledRef.current.has(task.requestId)) {
            handledRef.current.set(task.requestId, now + 180_000)
            activeRef.current = task
            setCaptchaBusy(ownerRef.current, true)
            setActive(task)
            if (task.engine === 'aliyun') {
              void runAliyun(task)
            }
          }
        }
      } catch {
        nextDelay = 15_000
        /* ignore */
      } finally {
        pollingRef.current = false
        if (!stopped && document.visibilityState === 'visible') schedule(nextDelay)
      }
    }

    const onVisibility = () => {
      if (stopped) return
      if (document.visibilityState === 'visible') schedule(300)
      else window.clearTimeout(timer)
    }

    schedule(2000)
    document.addEventListener('visibilitychange', onVisibility)
    return () => {
      stopped = true
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', onVisibility)
      abortRef.current?.abort()
      setCaptchaBusy(ownerRef.current, false)
    }
  }, [runAliyun])

  if (!active) return null
  if (isHostedFrameCaptchaEngine(active.engine)) {
    return (
      <MobileHostedTaskCaptchaSheet
        task={active as MobileTaskCaptchaTask & { engine: HostedCaptchaEngine }}
        onVerified={result => void finishTask(active, 'verified', result)}
        onCancel={() => void finishTask(active, 'cancelled')}
      />
    )
  }
  if (active.engine === 'geetest' || active.engine === 'alicom4' || active.engine === 'geetest4') {
    return (
      <MobileFrameCaptchaSheet
        task={active}
        onVerified={result => void finishTask(active, 'verified', result)}
        onCancel={() => void finishTask(active, 'cancelled')}
      />
    )
  }

  const submitting = phase === 'submitting'
  return (
    <div
      role='status'
      aria-live='polite'
      style={{
        position: 'fixed',
        left: 12,
        right: 12,
        bottom: 'calc(env(safe-area-inset-bottom, 0px) + 74px)',
        zIndex: 2147482901,
        background: 'var(--fc-card)',
        border: '1px solid var(--fc-hairline)',
        borderRadius: 14,
        padding: '12px 14px',
        boxShadow: '0 8px 24px rgba(0,0,0,0.18)',
        display: 'flex',
        alignItems: 'center',
        gap: 10,
      }}
    >
      <div style={{ flex: 1, minWidth: 0 }}>
        <div style={{ fontSize: 13, fontWeight: 700 }}>{active.title || t('定时任务人机验证')}</div>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
          {submitting ? t('验证凭据正在提交，请稍候…') : `${active.pluginName}${active.jobName ? ` · ${active.jobName}` : ''}`}
        </div>
      </div>
      <button
        type='button'
        className='fc-btn is-sm is-tonal'
        disabled={submitting}
        onClick={() => abortRef.current?.abort()}
      >
        {t('取消验证')}
      </button>
    </div>
  )
}
