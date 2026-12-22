import * as React from 'react'
import { Button, Card, Spinner } from '@ui'
import { t } from '../i18n'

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

type VerificationWindow = {
  wbZcodeClaimVerification?: { cancel(): void; status(): Verification | null }
  wbApp?: { toast?: (message: string, tone?: string) => void }
  workbuddyDesktop?: {
    getCheckinStatus?: () => Promise<CheckinJobStatus | null | undefined>
    stopCheckinAll?: () => Promise<{ cancelled?: boolean } | null | undefined>
  }
}

/** 常驻提示不抢焦点，阿里云弹出的滑块继续由用户本人操作。 */
export function CheckinVerificationNotice() {
  const host = () => window as unknown as VerificationWindow
  const api = () => host().wbZcodeClaimVerification
  const bridge = () => host().workbuddyDesktop
  const [state, setState] = React.useState<Verification | null>(() => api()?.status() || null)
  const [batchJob, setBatchJob] = React.useState<CheckinJobStatus | null>(null)
  const [stoppingBatch, setStoppingBatch] = React.useState(false)
  const [batchStopRequested, setBatchStopRequested] = React.useState(false)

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

  React.useEffect(() => {
    if (!state) {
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
  }, [state?.requestId])

  if (!state) return null
  const submitting = state.phase === 'submitting'
  const isZcode = !state.provider || state.provider === 'zcode' || state.provider === 'zcode-intl'
  const heading = isZcode
    ? t('ZCode 自动领取验证')
    : t('{provider} 领取人机验证', { provider: state.providerLabel || state.provider || '' })

  const total = Math.max(0, Number(batchJob?.total) || 0)
  const done = Math.min(total, Math.max(0, Number(batchJob?.done) || 0))
  const remaining = Math.max(0, total - done)
  const showBatch = batchJob?.running === true && total > 0

  const stopDisabled = stoppingBatch || batchStopRequested
  const stopBatch = async () => {
    if (stopDisabled) return
    setStoppingBatch(true)
    try {
      await bridge()?.stopCheckinAll?.()
      setBatchStopRequested(true)
      api()?.cancel()
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error)
      host().wbApp?.toast?.(`${t('停止失败')}：${msg}`, 'err')
    } finally {
      setStoppingBatch(false)
    }
  }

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
