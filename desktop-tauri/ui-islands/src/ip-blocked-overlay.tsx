import * as React from 'react'
import { Alert, Button, Card, Progress, Spinner, cn, toastManager } from '@ui'
import { t } from './i18n'

export type IpBlockedInfo = {
  ip?: string
  source?: 'auto' | 'manual' | string
  reason?: string
  permanent?: boolean
  bannedAt?: number
  expiresAt?: number | null
  remainingSeconds?: number | null
  totalSeconds?: number | null
  strikes?: number
  isPrivateIp?: boolean
}

export type IpBlockedState = {
  message: string
  blocked: IpBlockedInfo | null
  receivedAt: number
}

type RecheckResult = {
  blocked?: boolean
  ok?: boolean
  redirected?: boolean
  networkError?: boolean
  message?: string
  blockedInfo?: IpBlockedInfo | null
}

type HostWindow = Window & {
  __wbIpBlocked?: { message?: string; blocked?: IpBlockedInfo | null } | null
  __wbIsIpBlocked?: boolean
  workbuddyDesktop?: {
    platform?: string
    target?: { id: string; base: string; name: string } | null
    recheckIpBlocked?: () => Promise<RecheckResult>
  }
  wbApp?: {
    refresh?: (opts?: { force?: boolean }) => Promise<unknown> | void
  }
}

function host(): HostWindow {
  return window as unknown as HostWindow
}

function readInitialState(): IpBlockedState | null {
  if (typeof window === 'undefined') return null
  const seed = host().__wbIpBlocked
  if (!seed || !host().__wbIsIpBlocked) return null
  return {
    message: typeof seed.message === 'string' ? seed.message : '',
    blocked: seed.blocked ?? null,
    receivedAt: Date.now(),
  }
}

let currentState: IpBlockedState | null = readInitialState()
const listeners = new Set<() => void>()
let listenersBound = false

function emit(): void {
  for (const listener of listeners) listener()
}

function setBlockedState(next: IpBlockedState | null): void {
  currentState = next
  emit()
}

function bindEvents(): void {
  if (listenersBound || typeof window === 'undefined') return
  listenersBound = true
  window.addEventListener('wb:ip-blocked', (event) => {
    const detail = (event as CustomEvent<{ message?: string; blocked?: IpBlockedInfo | null }>).detail
    setBlockedState({
      message: typeof detail?.message === 'string' ? detail.message : '',
      blocked: detail?.blocked ?? null,
      receivedAt: Date.now(),
    })
  })
  window.addEventListener('wb:ip-unblocked', () => {
    if (currentState !== null) setBlockedState(null)
  })
}

function subscribe(listener: () => void): () => void {
  bindEvents()
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function getSnapshot(): IpBlockedState | null {
  bindEvents()
  return currentState
}

export function useIpBlockedActive(): boolean {
  return React.useSyncExternalStore(subscribe, () => getSnapshot() !== null, () => false)
}

function computeRemainingSeconds(state: IpBlockedState, nowMs: number): number | null {
  const info = state.blocked
  if (info?.permanent === true) return null
  if (typeof info?.expiresAt === 'number' && Number.isFinite(info.expiresAt) && info.expiresAt > 0) {
    return Math.max(0, Math.ceil((info.expiresAt - nowMs) / 1000))
  }
  if (typeof info?.remainingSeconds === 'number' && Number.isFinite(info.remainingSeconds)) {
    const elapsed = Math.max(0, Math.floor((nowMs - state.receivedAt) / 1000))
    return Math.max(0, Math.ceil(info.remainingSeconds) - elapsed)
  }
  if (state.message.includes('永久封禁')) return null
  return null
}

function formatCountdown(seconds: number): string {
  const safe = Math.max(0, Math.floor(seconds))
  const mins = Math.floor(safe / 60)
  const secs = safe % 60
  if (mins >= 60) {
    const hrs = Math.floor(mins / 60)
    const remMins = mins % 60
    return t('{h} 小时 {m} 分', { h: hrs, m: String(remMins).padStart(2, '0') })
  }
  if (mins > 0) {
    return t('{m} 分 {s} 秒', { m: mins, s: String(secs).padStart(2, '0') })
  }
  return t('{s} 秒', { s: secs })
}

function ShieldBanIcon() {
  return (
    <svg
      width={22}
      height={22}
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth={1.9}
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z' />
      <path d='m9 9 6 6' />
      <path d='m15 9-6 6' />
    </svg>
  )
}

function RefreshIcon() {
  return (
    <svg
      width={14}
      height={14}
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth={1.8}
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8' />
      <path d='M3 3v5h5' />
      <path d='M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16' />
      <path d='M16 16h5v5' />
    </svg>
  )
}

export function IpBlockedOverlay() {
  const blockedState = React.useSyncExternalStore(subscribe, getSnapshot, () => null)
  const [nowMs, setNowMs] = React.useState(() => Date.now())
  const [checking, setChecking] = React.useState(false)
  const [feedback, setFeedback] = React.useState('')

  React.useEffect(() => {
    setFeedback('')
    setChecking(false)
    setNowMs(Date.now())
  }, [blockedState?.receivedAt])

  const permanent = blockedState
    ? (blockedState.blocked?.permanent === true
      || (blockedState.blocked?.expiresAt == null && blockedState.blocked?.remainingSeconds == null && blockedState.message.includes('永久封禁')))
    : false
  const remainingSeconds = blockedState && !permanent ? computeRemainingSeconds(blockedState, nowMs) : null
  const hasCountdown = !permanent && remainingSeconds !== null
  const expired = hasCountdown && remainingSeconds <= 0

  React.useEffect(() => {
    if (!blockedState || !hasCountdown || expired) return
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [blockedState, hasCountdown, expired])

  if (!blockedState) return null

  const info = blockedState.blocked
  const totalSeconds = typeof info?.totalSeconds === 'number' && info.totalSeconds > 0 ? info.totalSeconds : null
  const progressValue = hasCountdown && totalSeconds
    ? Math.min(100, Math.max(0, Math.round(((totalSeconds - remainingSeconds) / totalSeconds) * 100)))
    : expired ? 100 : null

  const reason = (typeof info?.reason === 'string' && info.reason.trim())
    || (blockedState.message.trim() || t('触发安全防护'))
  const clientIp = typeof info?.ip === 'string' ? info.ip.trim() : ''
  const showProxyHint = info?.isPrivateIp === true && clientIp.length > 0

  async function handleRecheck(): Promise<void> {
    if (checking) return
    setChecking(true)
    setFeedback('')
    try {
      const api = host().workbuddyDesktop
      const result: RecheckResult = api?.recheckIpBlocked
        ? await api.recheckIpBlocked()
        : await fetch('/api/session?accounts=index&models=0', { cache: 'no-store' }).then(resp => ({
          blocked: resp.status === 429,
          ok: resp.ok,
        }))

      if (result.redirected) return
      if (!result.blocked && result.ok) {
        setBlockedState(null)
        toastManager.add({
          id: 'ip-blocked-recovered',
          title: t('封禁已解除，已恢复访问'),
          type: 'success',
          timeout: 3000,
        })
        void host().wbApp?.refresh?.({ force: true })
        return
      }
      if (result.networkError) {
        setFeedback(t('无法连接服务器，请稍后重试'))
        return
      }
      if (permanent || result.blockedInfo?.permanent === true) {
        setFeedback(t('该 IP 仍在永久封禁列表中，暂无法访问。'))
        return
      }
      const nextSecs = typeof result.blockedInfo?.remainingSeconds === 'number'
        ? result.blockedInfo.remainingSeconds
        : remainingSeconds
      if (typeof nextSecs === 'number' && nextSecs > 0) {
        setFeedback(t('仍在封禁中，预计还需 {time}。', { time: formatCountdown(nextSecs) }))
      } else {
        setFeedback(result.message || t('当前 IP 仍在封禁中，请稍后再试。'))
      }
    } catch {
      setFeedback(t('无法连接服务器，请稍后重试'))
    } finally {
      setChecking(false)
    }
  }

  function handleGoLogin(): void {
    const api = host().workbuddyDesktop
    const isDesktop = Boolean(api?.platform && api.platform !== 'web')
    window.location.href = isDesktop ? `login.html${window.location.search}` : '/login'
  }

  return (
    <div
      className='ip-blocked-overlay'
      role='dialog'
      aria-modal='true'
      aria-labelledby='ip-blocked-title'
    >
      <Card className='ip-blocked-card flex flex-col gap-5'>
        <div className='flex flex-col items-center gap-3 text-center'>
          <div className='ip-blocked-icon-ring'>
            <ShieldBanIcon />
          </div>
          <div className='flex flex-col gap-1.5'>
            <h2 id='ip-blocked-title' className='m-0 text-[17px] font-semibold leading-snug text-foreground'>
              {permanent ? t('当前 IP 已被永久封禁') : t('当前 IP 已被暂时封禁')}
            </h2>
            <p className='m-0 text-[13px] leading-relaxed text-muted-foreground'>
              {permanent
                ? t('管理面板访问已暂停。如需恢复，请联系管理员解封或更换访问网络。')
                : expired
                  ? t('封禁时长已结束，点击下方按钮即可原地恢复当前页面，无需重新登录。')
                  : t('管理面板访问已暂停，封禁解除后刷新即可恢复当前页面，无需重新登录。')}
            </p>
          </div>
        </div>

        <div className='ip-blocked-info-box'>
          {hasCountdown ? (
            <div className='flex flex-col gap-2'>
              <div className='ip-blocked-countdown-row'>
                <span className='text-[12px] text-muted-foreground'>{t('预计解除倒计时')}</span>
                <span className={cn('ip-blocked-countdown-value', expired && 'is-ready')}>
                  {expired ? t('已到期') : formatCountdown(remainingSeconds)}
                </span>
              </div>
              {progressValue !== null ? (
                <Progress value={progressValue} aria-label={t('封禁剩余进度')} />
              ) : null}
            </div>
          ) : null}

          <div className={cn('ip-blocked-meta-list', hasCountdown && 'has-divider')}>
            <div className='ip-blocked-meta-row'>
              <span className='ip-blocked-meta-key'>{t('封禁原因')}</span>
              <span className='ip-blocked-meta-val'>{reason}</span>
            </div>
            {clientIp ? (
              <div className='ip-blocked-meta-row'>
                <span className='ip-blocked-meta-key'>{t('当前识别 IP')}</span>
                <span className='ip-blocked-meta-val font-mono'>{clientIp}</span>
              </div>
            ) : null}
          </div>
        </div>

        {showProxyHint ? (
          <Alert variant='warning' className='text-[12px]'>
            {t('当前识别为内网网桥地址（{ip}）。若通过 Nginx 等反向代理访问 Docker 容器，请配置可信反向代理透传真实访客 IP，避免触发封禁时全员连坐。', {
              ip: clientIp,
            })}
          </Alert>
        ) : null}

        <div className='flex flex-col gap-2.5'>
          <div className='flex items-center gap-2.5'>
            <Button
              type='button'
              size='lg'
              className='flex-1 gap-2'
              disabled={checking}
              onClick={() => { void handleRecheck() }}
            >
              {checking ? <Spinner className='size-3.5' /> : <RefreshIcon />}
              {checking ? t('正在检查…') : expired ? t('立即恢复访问') : t('重新检查')}
            </Button>
            <Button
              type='button'
              variant='outline'
              size='lg'
              className='flex-1'
              disabled={checking}
              onClick={handleGoLogin}
            >
              {t('前往登录页')}
            </Button>
          </div>
          {feedback ? (
            <div className='text-center text-[12px] text-muted-foreground' role='status'>
              {feedback}
            </div>
          ) : null}
        </div>
      </Card>
    </div>
  )
}
