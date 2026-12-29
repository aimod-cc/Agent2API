import * as React from 'react'
import { Button, Card, Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle, Spinner } from '@ui'
import { t } from '../i18n'
import { setCaptchaBusy } from '../../../ui-shared/plugin-captcha-busy'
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
  type Geetest4Config,
  type GeetestConfig,
  type HostedCaptchaEngine,
  type PluginCaptchaEngine,
} from '../../../ui-shared/plugin-captcha-frames'
import { useCaptchaPopupSession, useHostedCaptchaPopupSession } from '../../../ui-shared/plugin-login-captcha-session'

type Verification = {
  requestId: string
  provider?: string
  providerLabel?: string
  accountId: string
  accountName: string
  planName: string
  phase: string
}

type CheckinJobStatus = {
  running?: boolean
  done?: number
  total?: number
  failed?: number
}

export type ClaimCaptchaRequest = {
  requestId: string
  provider: string
  providerLabel?: string
  accountName: string
  planName: string
  config: Record<string, unknown>
}

type ActiveClaimChallenge = {
  request: ClaimCaptchaRequest
  engine: Exclude<PluginCaptchaEngine, 'aliyun'>
  resolve: (value: { param: string }) => void
  reject: (reason?: unknown) => void
  signal?: AbortSignal
  onAbort?: () => void
  settled: boolean
}

type ClaimCaptchaBridge = {
  solve: (
    request: ClaimCaptchaRequest,
    signal?: AbortSignal,
    options?: { onPhase?: (phase: string) => void },
  ) => Promise<{ param: string }>
  isBusy: () => boolean
  cancel: () => boolean
}

type VerificationWindow = {
  wbZcodeClaimVerification?: { cancel(): void; status(): Verification | null }
  wbClaimCaptcha?: ClaimCaptchaBridge
  wbApp?: { toast?: (message: string, tone?: string) => void }
  workbuddyDesktop?: {
    getCheckinStatus?: () => Promise<CheckinJobStatus | null | undefined>
    stopCheckinAll?: () => Promise<{ cancelled?: boolean } | null | undefined>
  }
}

const cancelledError = () => new DOMException('请求已取消', 'AbortError')

function headingFor(provider?: string, providerLabel?: string): string {
  const isZcode = !provider || provider === 'zcode' || provider === 'zcode-intl'
  return isZcode
    ? t('ZCode 自动领取验证')
    : t('{provider} 领取人机验证', { provider: providerLabel || provider || '' })
}

function FrameClaimCaptchaDialog({
  challenge,
  batchJob,
  stopDisabled,
  onStopBatch,
  onVerified,
  onCancel,
}: {
  challenge: ActiveClaimChallenge
  batchJob: CheckinJobStatus | null
  stopDisabled: boolean
  onStopBatch: () => void
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = React.useRef(false)
  const { frame, nonce, open, ready, failed, attempt, start, dismiss } = useCaptchaPopupSession({
    parseResult: value => parsePluginCaptchaResult(challenge.engine, value),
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
  }, [challenge.request.requestId, start])

  const page = open
    ? challenge.engine === 'alicom4'
      ? buildAlicom4Page(String((challenge.request.config as unknown as Alicom4Config).captchaId || ''), nonce)
      : challenge.engine === 'geetest4'
        ? buildGeetest4Page(challenge.request.config as unknown as Geetest4Config, nonce)
        : buildGeetestPage(challenge.request.config as unknown as GeetestConfig, nonce)
    : ''

  const total = Math.max(0, Number(batchJob?.total) || 0)
  const done = Math.min(total, Math.max(0, Number(batchJob?.done) || 0))
  const showBatch = batchJob?.running === true && total > 0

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
          <DialogTitle>{headingFor(challenge.request.provider, challenge.request.providerLabel)}</DialogTitle>
        </DialogHeader>
        <DialogBody className='space-y-3'>
          <div className='flex items-center justify-between gap-2 text-xs text-muted-foreground'>
            <span className='min-w-0 truncate'>
              {challenge.request.accountName} · {challenge.request.planName}
            </span>
            {showBatch ? (
              <span className='shrink-0 rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground'>
                {done}/{total}
              </span>
            ) : null}
          </div>
          {failed ? (
            <div className='space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive'>
              <p className='m-0'>{t('人机验证加载或验证失败，请检查网络或浏览器拦截后重试。')}</p>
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
              {open ? (
                <iframe
                  key={attempt}
                  ref={frame}
                  title={headingFor(challenge.request.provider, challenge.request.providerLabel)}
                  sandbox='allow-scripts'
                  referrerPolicy='no-referrer'
                  className='block h-full w-full border-0 bg-transparent'
                  srcDoc={page}
                />
              ) : null}
            </div>
          )}
          <div className='flex flex-wrap items-center justify-end gap-2'>
            {showBatch ? (
              <Button variant='ghost' size='sm' disabled={stopDisabled} onClick={onStopBatch}>
                {stopDisabled ? t('停止中…') : t('停止批量')}
              </Button>
            ) : null}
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

function HostedClaimCaptchaDialog({
  challenge,
  batchJob,
  stopDisabled,
  onStopBatch,
  onVerified,
  onCancel,
}: {
  challenge: ActiveClaimChallenge & { engine: HostedCaptchaEngine }
  batchJob: CheckinJobStatus | null
  stopDisabled: boolean
  onStopBatch: () => void
  onVerified: (result: Record<string, string>) => void
  onCancel: () => void
}) {
  const doneRef = React.useRef(false)
  const frameUrl = resolveHostedCaptchaFrameUrl(challenge.engine)
  const { frame, src, open, ready, failed, errorCode, attempt, start, dismiss, onFrameLoad, onFrameError } =
    useHostedCaptchaPopupSession({
      engine: challenge.engine,
      config: challenge.request.config,
      frameUrl,
      parseResult: value => parsePluginCaptchaResult(challenge.engine, value),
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
  }, [challenge.request.requestId, start])

  const total = Math.max(0, Number(batchJob?.total) || 0)
  const done = Math.min(total, Math.max(0, Number(batchJob?.done) || 0))
  const showBatch = batchJob?.running === true && total > 0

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
          <DialogTitle>{headingFor(challenge.request.provider, challenge.request.providerLabel)}</DialogTitle>
        </DialogHeader>
        <DialogBody className='space-y-3'>
          <div className='flex items-center justify-between gap-2 text-xs text-muted-foreground'>
            <span className='min-w-0 truncate'>
              {challenge.request.accountName} · {challenge.request.planName}
            </span>
            {showBatch ? (
              <span className='shrink-0 rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground'>
                {done}/{total}
              </span>
            ) : null}
          </div>
          {failed ? (
            <div className='space-y-2 rounded-md border border-destructive/40 bg-destructive/5 p-3 text-xs text-destructive'>
              <p className='m-0'>{formatHostedCaptchaError(challenge.engine, errorCode, t)}</p>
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
                  title={headingFor(challenge.request.provider, challenge.request.providerLabel)}
                  referrerPolicy='no-referrer'
                  className='block h-full w-full border-0 bg-transparent'
                  src={src}
                  onLoad={onFrameLoad}
                  onError={onFrameError}
                />
              ) : null}
            </div>
          )}
          <div className='flex flex-wrap items-center justify-end gap-2'>
            {showBatch ? (
              <Button variant='ghost' size='sm' disabled={stopDisabled} onClick={onStopBatch}>
                {stopDisabled ? t('停止中…') : t('停止批量')}
              </Button>
            ) : null}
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

/** 常驻提示不抢焦点；非阿里云引擎通过统一弹窗桥复用登录页十引擎承载组件。 */
export function CheckinVerificationNotice() {
  const host = () => window as unknown as VerificationWindow
  const api = () => host().wbZcodeClaimVerification
  const bridge = () => host().workbuddyDesktop
  const [state, setState] = React.useState<Verification | null>(() => api()?.status() || null)
  const [challenge, setChallenge] = React.useState<ActiveClaimChallenge | null>(null)
  const [batchJob, setBatchJob] = React.useState<CheckinJobStatus | null>(null)
  const [stoppingBatch, setStoppingBatch] = React.useState(false)
  const [batchStopRequested, setBatchStopRequested] = React.useState(false)
  const challengeRef = React.useRef<ActiveClaimChallenge | null>(null)
  const busyOwnerRef = React.useRef(Symbol('claim-verification-captcha'))

  const settleChallenge = React.useCallback((
    target: ActiveClaimChallenge | null,
    outcome: { ok: true; param: string } | { ok: false; error: unknown },
  ) => {
    if (!target || target.settled) return
    target.settled = true
    if (target.signal && target.onAbort) {
      target.signal.removeEventListener('abort', target.onAbort)
    }
    if (challengeRef.current === target) {
      challengeRef.current = null
      setChallenge(null)
    }
    if (outcome.ok) target.resolve({ param: outcome.param })
    else target.reject(outcome.error)
  }, [])

  React.useEffect(() => {
    const busy = Boolean(state || challenge)
    setCaptchaBusy(busyOwnerRef.current, busy)
  }, [state, challenge])

  React.useEffect(() => {
    const claimBridge: ClaimCaptchaBridge = {
      solve(request, signal, options) {
        if (signal?.aborted) return Promise.reject(cancelledError())
        if (challengeRef.current) return Promise.reject(new Error('captcha_busy'))
        const engine = detectCaptchaEngine(request?.config)
        if (!engine || engine === 'aliyun' || !isValidPluginCaptchaConfig(request?.config)) {
          return Promise.reject(new Error('invalid_claim_config'))
        }
        return new Promise<{ param: string }>((resolve, reject) => {
          const entry: ActiveClaimChallenge = {
            request,
            engine,
            resolve,
            reject,
            signal,
            settled: false,
          }
          const onAbort = () => settleChallenge(entry, { ok: false, error: cancelledError() })
          entry.onAbort = onAbort
          if (signal) signal.addEventListener('abort', onAbort, { once: true })
          challengeRef.current = entry
          options?.onPhase?.('verifying')
          setChallenge(entry)
        })
      },
      isBusy: () => challengeRef.current !== null,
      cancel() {
        const current = challengeRef.current
        if (!current) return false
        settleChallenge(current, { ok: false, error: cancelledError() })
        return true
      },
    }
    const win = host()
    win.wbClaimCaptcha = claimBridge
    return () => {
      if (win.wbClaimCaptcha === claimBridge) delete win.wbClaimCaptcha
      settleChallenge(challengeRef.current, { ok: false, error: cancelledError() })
      setCaptchaBusy(busyOwnerRef.current, false)
    }
  }, [settleChallenge])

  React.useEffect(() => {
    const update = () => setState(api()?.status() || null)
    const onJob = (event: Event) => {
      const detail = (event as CustomEvent<CheckinJobStatus | null>).detail ?? null
      setBatchJob(detail?.running ? detail : null)
      if (!detail?.running) setBatchStopRequested(false)
    }
    window.addEventListener('zcode-claim-verification', update)
    window.addEventListener('wb:checkin-job', onJob)
    update()
    return () => {
      window.removeEventListener('zcode-claim-verification', update)
      window.removeEventListener('wb:checkin-job', onJob)
    }
  }, [])

  const activeRequestId = challenge?.request.requestId || state?.requestId || ''
  React.useEffect(() => {
    if (!activeRequestId) {
      setStoppingBatch(false)
      setBatchStopRequested(false)
      return
    }
    let active = true
    const syncStatus = () => {
      const getStatus = bridge()?.getCheckinStatus
      if (!getStatus) return
      void Promise.resolve(getStatus())
        .then(status => {
          if (!active) return
          setBatchJob(status?.running ? status : null)
          if (!status?.running) setBatchStopRequested(false)
        })
        .catch(() => {})
    }
    syncStatus()
    return () => { active = false }
  }, [activeRequestId])

  const stopDisabled = stoppingBatch || batchStopRequested
  const stopBatch = async () => {
    if (stopDisabled) return
    setStoppingBatch(true)
    try {
      await bridge()?.stopCheckinAll?.()
      setBatchStopRequested(true)
      api()?.cancel()
      settleChallenge(challengeRef.current, { ok: false, error: cancelledError() })
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      host().wbApp?.toast?.(`${t('停止失败')}：${msg}`, 'err')
    } finally {
      setStoppingBatch(false)
    }
  }

  if (challenge) {
    const onVerified = (result: Record<string, string>) => {
      settleChallenge(challenge, { ok: true, param: JSON.stringify(result) })
    }
    const onCancel = () => {
      settleChallenge(challenge, { ok: false, error: cancelledError() })
    }
    if (isHostedFrameCaptchaEngine(challenge.engine)) {
      return (
        <HostedClaimCaptchaDialog
          challenge={challenge as ActiveClaimChallenge & { engine: HostedCaptchaEngine }}
          batchJob={batchJob}
          stopDisabled={stopDisabled}
          onStopBatch={() => void stopBatch()}
          onVerified={onVerified}
          onCancel={onCancel}
        />
      )
    }
    return (
      <FrameClaimCaptchaDialog
        challenge={challenge}
        batchJob={batchJob}
        stopDisabled={stopDisabled}
        onStopBatch={() => void stopBatch()}
        onVerified={onVerified}
        onCancel={onCancel}
      />
    )
  }

  if (!state) return null
  const submitting = state.phase === 'submitting'
  const heading = headingFor(state.provider, state.providerLabel)

  const total = Math.max(0, Number(batchJob?.total) || 0)
  const done = Math.min(total, Math.max(0, Number(batchJob?.done) || 0))
  const remaining = Math.max(0, total - done)
  const showBatch = batchJob?.running === true && total > 0

  return <Card className='fixed bottom-5 right-5 z-[2147482900] w-[min(380px,calc(100vw-40px))] space-y-2 p-4 shadow-lg' role='status' aria-live='polite'>
    <div className='flex items-center justify-between gap-2 text-sm font-semibold'>
      <span className='flex min-w-0 items-center gap-2'>
        <Spinner className='size-4 shrink-0' />
        <span className='truncate'>{heading}</span>
      </span>
      {showBatch ? (
        <span className='shrink-0 rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground'>
          {done}/{total}
        </span>
      ) : null}
    </div>
    <p className='break-words text-xs text-muted-foreground'>{state.accountName} · {state.planName}</p>
    {showBatch ? (
      <p className='text-xs tabular-nums text-muted-foreground'>
        {t('批量签到进度：已完成 {done} / {total}，剩余 {remaining} 个', { done, total, remaining })}
      </p>
    ) : null}
    <p className='text-xs text-muted-foreground'>{submitting
      ? t('验证凭据正在提交，领取结果请查看签到记录')
      : t('正在为本次领取验证；若出现滑块，请手动完成')}</p>
    <div className='flex flex-wrap items-center gap-2'>
      <Button variant='outline' size='xs' disabled={submitting} onClick={() => api()?.cancel()}>{t('取消验证')}</Button>
      {showBatch && bridge()?.stopCheckinAll ? (
        <Button variant='ghost' size='xs' disabled={stopDisabled} onClick={() => void stopBatch()}>
          {stopDisabled ? t('停止中…') : t('停止批量')}
        </Button>
      ) : null}
    </div>
  </Card>
}
