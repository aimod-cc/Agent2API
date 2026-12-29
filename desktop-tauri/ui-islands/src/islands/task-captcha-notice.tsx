import * as React from 'react'
import { Button, Card, Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle, Spinner } from '@ui'
import { t } from '../i18n'
import { api } from './plugins-shared'
import { isCaptchaBusy, setCaptchaBusy } from '../../../ui-shared/plugin-captcha-busy'
import {
  buildAlicom4Page,
  buildGeetest4Page,
  buildGeetestPage,
  formatHostedCaptchaError,
  isHostedFrameCaptchaEngine,
  loadAliyunCaptchaApi,
  parsePluginCaptchaResult,
  resolveHostedCaptchaFrameUrl,
  type Alicom4Config,
  type AliyunLoginConfig,
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
  type PluginCaptchaEngine,
} from '../../../ui-shared/plugin-captcha-frames'
import { useCaptchaPopupSession, useHostedCaptchaPopupSession } from '../../../ui-shared/plugin-login-captcha-session'

type TaskCaptchaTask = {
  requestId: string
  pluginId: string
  pluginName: string
  jobId: string
  jobName: string
  title: string
  engine: PluginCaptchaEngine
  config: Record<string, unknown>
  expiresAt: number
  remainingMs: number
}

type PollResponse = {
  active?: boolean
  task?: TaskCaptchaTask | null
  pollIntervalMs?: number
}

function nextPollDelay(raw: unknown): number {
  if (typeof raw === 'number' && Number.isFinite(raw)) {
    return Math.min(30_000, Math.max(2_000, Math.round(raw)))
  }
  return 10_000
}

const CLIENT_ID = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
  ? `desk-tcap-${crypto.randomUUID()}`
  : `desk-tcap-${Date.now()}-${Math.random().toString(36).slice(2)}`

function FrameCaptchaModal({
  task,
  onVerified,
  onCancel,
}: {
  task: TaskCaptchaTask
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = React.useRef(false)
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

  React.useEffect(() => {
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
    <Dialog
      open
      onOpenChange={next => {
        if (!next && !doneRef.current) {
          doneRef.current = true
          dismiss()
          onCancel()
        }
      }}
    >
      <DialogContent className='w-[min(560px,calc(100vw-32px))]'>
        <DialogHeader>
          <DialogTitle>{task.title || t('定时任务人机验证')}</DialogTitle>
        </DialogHeader>
        <DialogBody className='space-y-3'>
          <p className='m-0 text-xs text-muted-foreground'>
            {task.pluginName}{task.jobName ? ` · ${task.jobName}` : ''}
          </p>
          <div className='relative h-[min(520px,68vh)] w-full overflow-hidden rounded-md border border-hairline bg-surface-2'>
            {!ready ? (
              <div className='pointer-events-none absolute inset-0 flex items-center justify-center gap-2 text-xs text-muted-foreground'>
                <Spinner className='size-4' />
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
                className='block h-full w-full border-0 bg-transparent'
                srcDoc={page}
              />
            ) : null}
          </div>
          <div className='flex justify-end'>
            <Button
              variant='outline'
              size='sm'
              onClick={() => {
                if (!doneRef.current) {
                  doneRef.current = true
                  dismiss()
                  onCancel()
                }
              }}
            >
              {t('取消验证')}
            </Button>
          </div>
        </DialogBody>
      </DialogContent>
    </Dialog>
  )
}

function HostedTaskCaptchaModal({
  task,
  onVerified,
  onCancel,
}: {
  task: TaskCaptchaTask & { engine: HostedCaptchaEngine }
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = React.useRef(false)
  const frameUrl = resolveHostedCaptchaFrameUrl(task.engine)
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

  React.useEffect(() => {
    doneRef.current = false
    start()
  }, [task.requestId, start])

  return (
    <Dialog
      open
      onOpenChange={(next, details) => {
        if (!next && details.reason === 'focus-out') {
          details.cancel()
          return
        }
        if (!next && !doneRef.current) {
          doneRef.current = true
          dismiss()
          onCancel()
        }
      }}
    >
      <DialogContent className='w-[min(560px,calc(100vw-32px))]'>
        <DialogHeader>
          <DialogTitle>{task.title || t('定时任务人机验证')}</DialogTitle>
        </DialogHeader>
        <DialogBody className='space-y-3'>
          <p className='m-0 text-xs text-muted-foreground'>
            {task.pluginName}{task.jobName ? ` · ${task.jobName}` : ''}
          </p>
          {failed ? (
            <div className='space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive'>
              <p className='m-0'>{formatHostedCaptchaError(task.engine, errorCode, t)}</p>
              <Button variant='outline' size='sm' onClick={start}>{t('重新验证')}</Button>
            </div>
          ) : (
            <div className='relative h-[min(520px,68vh)] w-full overflow-hidden rounded-md border border-hairline bg-surface-2'>
              {!ready ? (
                <div className='pointer-events-none absolute inset-0 flex items-center justify-center gap-2 text-xs text-muted-foreground'>
                  <Spinner className='size-4' />
                  {t('正在加载人机验证…')}
                </div>
              ) : null}
              {open && src ? (
                <iframe
                  key={attempt}
                  ref={frame}
                  title={task.title || t('人机验证')}
                  referrerPolicy='no-referrer'
                  className='block h-full w-full border-0 bg-transparent'
                  src={src}
                  onLoad={onFrameLoad}
                  onError={onFrameError}
                />
              ) : null}
            </div>
          )}
          <div className='flex justify-end'>
            <Button
              variant='outline'
              size='sm'
              onClick={() => {
                if (!doneRef.current) {
                  doneRef.current = true
                  dismiss()
                  onCancel()
                }
              }}
            >
              {t('取消验证')}
            </Button>
          </div>
        </DialogBody>
      </DialogContent>
    </Dialog>
  )
}

export function TaskCaptchaNotice() {
  const [active, setActive] = React.useState<TaskCaptchaTask | null>(null)
  const [phase, setPhase] = React.useState<'preparing' | 'verifying' | 'submitting'>('preparing')
  const activeRef = React.useRef<TaskCaptchaTask | null>(null)
  const abortRef = React.useRef<AbortController | null>(null)
  const ownerRef = React.useRef(Symbol('task-plugin-captcha'))
  const handledRef = React.useRef(new Map<string, number>())
  const pollingRef = React.useRef(false)

  const finishTask = React.useCallback(async (
    task: TaskCaptchaTask,
    status: 'verified' | 'cancelled' | 'timeout' | 'failed',
    result?: Record<string, unknown>,
  ) => {
    try {
      await api('POST', '/api/task-plugins/captcha/complete', {
        clientId: CLIENT_ID,
        requestId: task.requestId,
        status,
        ...(status === 'verified' && result ? { result } : {}),
      })
    } catch {
      /* 后端可能已超时清理 */
    } finally {
      if (activeRef.current?.requestId === task.requestId) {
        activeRef.current = null
        setActive(null)
        setCaptchaBusy(ownerRef.current, false)
      }
    }
  }, [])

  const runAliyun = React.useCallback(async (task: TaskCaptchaTask) => {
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

  React.useEffect(() => {
    let stopped = false
    let timer = 0

    const pollOnce = async () => {
      if (stopped || pollingRef.current) return
      if (document.visibilityState !== 'visible') {
        window.clearTimeout(timer)
        return
      }
      if (activeRef.current) {
        schedule(2000)
        return
      }
      const ready = !isCaptchaBusy()
      pollingRef.current = true
      let nextDelay = 10_000
      try {
        const res = await api<PollResponse>('POST', '/api/task-plugins/captcha/poll', {
          clientId: CLIENT_ID,
          ready,
        })
        if (stopped) return
        nextDelay = nextPollDelay(res?.pollIntervalMs)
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
        /* 面板未登录或断连时静默跳过 */
      } finally {
        pollingRef.current = false
        if (!stopped && document.visibilityState === 'visible') schedule(nextDelay)
      }
    }

    const schedule = (ms: number) => {
      window.clearTimeout(timer)
      if (!stopped) timer = window.setTimeout(() => void pollOnce(), ms)
    }

    const wake = () => {
      if (stopped) return
      if (document.visibilityState !== 'visible') {
        window.clearTimeout(timer)
        return
      }
      schedule(300)
    }

    schedule(1800)
    window.addEventListener('wb:task-captcha-wake', wake)
    window.addEventListener('visibilitychange', wake)
    return () => {
      stopped = true
      window.clearTimeout(timer)
      window.removeEventListener('wb:task-captcha-wake', wake)
      window.removeEventListener('visibilitychange', wake)
      abortRef.current?.abort()
      setCaptchaBusy(ownerRef.current, false)
    }
  }, [runAliyun])

  if (!active) return null
  if (isHostedFrameCaptchaEngine(active.engine)) {
    return (
      <HostedTaskCaptchaModal
        task={active as TaskCaptchaTask & { engine: HostedCaptchaEngine }}
        onVerified={result => void finishTask(active, 'verified', result)}
        onCancel={() => void finishTask(active, 'cancelled')}
      />
    )
  }
  if (active.engine === 'geetest' || active.engine === 'alicom4' || active.engine === 'geetest4') {
    return (
      <FrameCaptchaModal
        task={active}
        onVerified={result => void finishTask(active, 'verified', result)}
        onCancel={() => void finishTask(active, 'cancelled')}
      />
    )
  }

  const submitting = phase === 'submitting'
  return (
    <Card className='fixed bottom-5 right-5 z-[2147482901] w-[min(380px,calc(100vw-40px))] space-y-2 p-4 shadow-lg' role='status' aria-live='polite'>
      <div className='flex items-center gap-2 text-sm font-semibold'>
        <Spinner className='size-4 shrink-0' />
        {active.title || t('定时任务人机验证')}
      </div>
      <p className='break-words text-xs text-muted-foreground'>
        {active.pluginName}{active.jobName ? ` · ${active.jobName}` : ''}
      </p>
      <p className='text-xs text-muted-foreground'>
        {submitting ? t('验证凭据正在提交，请稍候…') : t('正在等待完成人机验证；若出现滑块，请手动完成')}
      </p>
      <Button
        variant='outline'
        size='xs'
        disabled={submitting}
        onClick={() => abortRef.current?.abort()}
      >
        {t('取消验证')}
      </Button>
    </Card>
  )
}
