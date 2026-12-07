import * as React from 'react'
import {
  Badge, BadgeDot, Button, Popover, PopoverContent, PopoverHeader, PopoverTitle, PopoverTrigger,
  Progress, ProgressIndicator, ProgressTrack, Spinner, cn,
} from '@ui'
import { t } from '../i18n'
import { formatTime, numberText, type AccountRecord } from './accounts-shared'
import { getStore, subscribe, type UsageBatchTracker } from './accounts-store'
import {
  usageAttemptAtOf, usageEntryOf, usageFailureOf, usageRowOf, usageSettlementOf, usageUpdatedAtOf,
  type UsageSettlement,
} from './accounts-usage-cache'
import { usageQueuePositionOf } from './accounts-usage-tasks'
import {
  isUsageVerificationRequiredCode, usageCompactAgeText, usageFailureMessage,
  usageQueryNoticeOf, usageRouteText, usageStopText,
  type UsageQueryRow,
} from '../../../ui-shared/usage-query-state'
import { usageTaskPending, type UsageQueryTask } from '../../../ui-shared/usage-query-task'
import { useDisplayClock } from '../../../ui-shared/use-display-clock'
import '../styles/accounts-usage-feedback.css'

/** 落地确认态保持时长（ms）：足够看清结果，随后自然回归安静状态 */
export const USAGE_SETTLED_FLASH_MS = 4500

/** 按钮内完成绿勾/短提示保持时长（ms）：确认即可，随后回归原按钮文案 */
export const USAGE_BUTTON_FLASH_MS = 1800

/* ─── 共享轻量级快速时钟（仅在有查询进行中或 4.5s 落地提示期内启动 250ms 节拍，静止时零定时器） ─── */

let fastNow = Date.now()
let fastTimer: ReturnType<typeof setInterval> | null = null
const fastListeners = new Set<() => void>()

function subscribeFastClock(listener: () => void): () => void {
  fastListeners.add(listener)
  if (fastListeners.size === 1) {
    fastNow = Date.now()
    fastTimer = setInterval(() => {
      if (document.hidden) return
      fastNow = Date.now()
      fastListeners.forEach(fn => fn())
    }, 250)
  }
  return () => {
    fastListeners.delete(listener)
    if (fastListeners.size === 0 && fastTimer !== null) {
      clearInterval(fastTimer)
      fastTimer = null
    }
  }
}

function subscribeNoop(): () => void {
  return () => {}
}

export function useUsageLiveClock(fast: boolean): number {
  const slowNow = useDisplayClock()
  const ticked = React.useSyncExternalStore(
    fast ? subscribeFastClock : subscribeNoop,
    () => fastNow,
    () => 0,
  )
  return fast ? Math.max(slowNow, ticked) : slowNow
}

/* ─── 图标（极简内联描边 SVG，跟随 currentColor） ─── */

export function CheckMarkSmallIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2.1'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='m3.4 8.3 3 3 6.2-6.6' />
    </svg>
  )
}

export function CheckCircleSmallIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.8'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <circle cx='8' cy='8' r='6' />
      <path d='m5.5 8.1 1.7 1.7 3.3-3.5' />
    </svg>
  )
}

export function AlertCircleSmallIcon({ size = 11.5 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.7'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <circle cx='8' cy='8' r='6' />
      <path d='M8 4.8v3.6' />
      <circle cx='8' cy='11' r='.6' fill='currentColor' stroke='none' />
    </svg>
  )
}

export function ClockSmallIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.65'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <circle cx='8' cy='8' r='5.8' />
      <path d='M8 4.8V8l2.2 1.4' />
    </svg>
  )
}

export function CloseSmallIcon({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.9'
      strokeLinecap='round' aria-hidden='true' className='shrink-0'>
      <path d='M4.5 4.5 11.5 11.5M11.5 4.5 4.5 11.5' />
    </svg>
  )
}

function EmptyCircleSmallIcon({ size = 11.5 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.65'
      strokeLinecap='round' aria-hidden='true' className='shrink-0'>
      <circle cx='8' cy='8' r='5.6' />
      <path d='M5.3 8h5.4' />
    </svg>
  )
}

function WarnSmallIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.7'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M8 2.4 14 13H2L8 2.4Z' />
      <path d='M8 6.3v3' />
      <circle cx='8' cy='11.2' r='.65' fill='currentColor' stroke='none' />
    </svg>
  )
}

/* ─── 单账号余额查询反馈快照 ─── */

export type UsageFeedbackPhase = 'idle' | 'starting' | 'queued' | 'running'

export type UsageFeedbackState = {
  accountId: string
  phase: UsageFeedbackPhase
  startedAt: number
  elapsedSeconds: number
  queuePosition: number | null
  configChanged: boolean
  cancelled: boolean
  isTimeout: boolean
  hasFailure: boolean
  recentlySettled: boolean
  flashOk: boolean
  flashErr: boolean
  settlement: UsageSettlement | undefined
  lastSuccessAt: number
  attemptAt: number
  row: UsageQueryRow | undefined
  task: UsageQueryTask | undefined
  now: number
  onRetry: () => void
}

export function useUsageFeedbackState(account: AccountRecord, onRetry: () => void): UsageFeedbackState {
  const store = getStore()
  const task = store.usageTasks.get(account.id)
  const starting = store.usageStarting.has(account.id)
  const row = usageRowOf(account.id)
  const entry = usageEntryOf(account)
  const failure = usageFailureOf(entry)
  const settlement = usageSettlementOf(account.id)

  const hasStoredReading = Boolean(entry && typeof entry === 'object' && (!failure || entry.lastUsage))
  const silentAuto = !starting && Boolean(task && task.manual === false) && hasStoredReading

  const phase: UsageFeedbackPhase = starting
    ? 'starting'
    : silentAuto
      ? 'idle'
      : task?.status === 'running'
        ? 'running'
        : task?.status === 'queued'
          ? 'queued'
          : 'idle'

  const needsFastClock = phase === 'running' || phase === 'starting'
    || Boolean(settlement && Date.now() - settlement.settledAt < USAGE_SETTLED_FLASH_MS + 350)
  const now = useUsageLiveClock(needsFastClock)

  const recentlySettled = Boolean(settlement && now - settlement.settledAt < USAGE_SETTLED_FLASH_MS)
  const configChanged = phase === 'idle' && (task?.status === 'config_changed' || Boolean(row?.stale && !task))
  const cancelled = phase === 'idle' && (task?.status === 'cancelled' || (recentlySettled && settlement?.outcome === 'cancelled'))
  const isTimeout = phase === 'idle' && !configChanged && (
    task?.status === 'timeout'
    || row?.code === 'usage_timeout'
    || row?.code === 'usage_queue_timeout'
  )
  const hasFailure = phase === 'idle' && !configChanged && (
    isTimeout
    || Boolean(failure && !failure.notice)
    || (task?.status === 'failed' && !failure?.notice)
  )
  const flashOk = phase === 'idle' && !hasFailure && !configChanged && recentlySettled
    && (settlement?.outcome === 'updated' || settlement?.outcome === 'unchanged')
  const flashErr = hasFailure && recentlySettled
    && (settlement?.outcome === 'failed' || settlement?.outcome === 'timeout')

  const startedAt = phase === 'running'
    ? (typeof task?.runningAt === 'number' && Number.isFinite(task.runningAt) ? task.runningAt : (task?.startedAt || now))
    : (task?.startedAt || now)
  const elapsedSeconds = phase === 'running'
    ? Math.max(0.1, (now - startedAt) / 1000)
    : 0

  return {
    accountId: account.id,
    phase,
    startedAt,
    elapsedSeconds,
    queuePosition: phase === 'queued' ? usageQueuePositionOf(account.id) : null,
    configChanged,
    cancelled,
    isTimeout,
    hasFailure,
    recentlySettled,
    flashOk,
    flashErr,
    settlement,
    lastSuccessAt: usageUpdatedAtOf(account),
    attemptAt: usageAttemptAtOf(account) || (task?.startedAt ?? 0),
    row,
    task,
    now,
    onRetry,
  }
}

function extractDiagFacts(feedback: UsageFeedbackState, fallbackMessage: string) {
  const row = feedback.row
  const task = feedback.task
  const diagnostics = row?.diagnostics ?? task?.diagnostics ?? null
  const lastRequest = Array.isArray(diagnostics?.requests) ? diagnostics.requests.at(-1) : undefined
  const message = row?.error
    ? usageFailureMessage(row, t)
    : task?.error
      ? usageFailureMessage(task, t)
      : fallbackMessage
  const stopNote = usageStopText(diagnostics, t)
  const route = lastRequest ? usageRouteText(lastRequest.route, lastRequest.proxy, t) : ''
  const endpoint = lastRequest?.url ? String(lastRequest.url) : ''
  const durationMs = typeof diagnostics?.durationMs === 'number' && Number.isFinite(diagnostics.durationMs) && diagnostics.durationMs > 0
    ? diagnostics.durationMs
    : (typeof lastRequest?.durationMs === 'number' && Number.isFinite(lastRequest.durationMs) && lastRequest.durationMs > 0
      ? lastRequest.durationMs
      : 0)
  const code = row?.code ?? task?.code
  const attemptAt = feedback.attemptAt
  const ageText = attemptAt ? usageCompactAgeText(attemptAt, t, feedback.now) : ''
  return { message, stopNote, route, endpoint, durationMs, code, attemptAt, ageText }
}

function noticeFooterHint(code: unknown): string {
  if (isUsageVerificationRequiredCode(code)) return t('完成官方验证后可重试')
  if (code === 'antigravity_eligibility') return t('调整账号地区或代理后可重试')
  if (code === 'antigravity_scope_relogin') return t('重新登录账号后可重试')
  return t('处理完成后可重试')
}

function UsageDiagPopoverBody({
  tone,
  titleText,
  code,
  message,
  stopNote,
  attemptAt,
  ageText,
  route,
  durationMs,
  endpoint,
  hasReading,
  lastSuccessAt,
  footerHint,
  onRetry,
}: {
  tone: 'danger' | 'warn' | 'muted'
  titleText: string
  code: unknown
  message: string
  stopNote: string
  attemptAt: number
  ageText: string
  route: string
  durationMs: number
  endpoint: string
  hasReading: boolean
  lastSuccessAt: number
  footerHint: string
  onRetry: () => void
}) {
  const badgeVariant = tone === 'danger' ? 'destructive' : tone === 'warn' ? 'warning' : 'secondary'
  const toneClass = tone === 'warn' ? 'is-warn' : tone === 'muted' ? 'is-muted' : ''
  return (
    <PopoverContent align='center' sideOffset={6} className='uq-diag-pop'>
      <PopoverHeader className='p-0'>
        <div className='uq-diag-head'>
          <PopoverTitle className={cn('uq-diag-title', toneClass)}>
            {tone === 'warn' ? <WarnSmallIcon /> : <AlertCircleSmallIcon size={13} />}
            <span>{titleText}</span>
          </PopoverTitle>
          {code !== null && code !== undefined && String(code) !== '' ? (
            <Badge variant={badgeVariant} shape='tag'>{String(code)}</Badge>
          ) : null}
        </div>
      </PopoverHeader>

      <div className={cn('uq-diag-summary', toneClass)}>
        {message}
        {stopNote ? <div className='mt-1 text-[11px] text-subtle'>{stopNote}</div> : null}
      </div>

      {(attemptAt || route || durationMs > 0 || endpoint || (hasReading && lastSuccessAt)) ? (
        <dl className='uq-diag-kv'>
          {attemptAt ? (
            <>
              <dt>{t('本次尝试')}</dt>
              <dd>{t('{time}（{ago}）', { time: formatTime(attemptAt), ago: ageText || t('刚刚') })}</dd>
            </>
          ) : null}
          {route ? (
            <>
              <dt>{t('连接方式')}</dt>
              <dd>{route}</dd>
            </>
          ) : null}
          {durationMs > 0 ? (
            <>
              <dt>{t('本次耗时')}</dt>
              <dd>{t('{sec} 秒', { sec: (durationMs / 1000).toFixed(1) })}</dd>
            </>
          ) : null}
          {endpoint ? (
            <>
              <dt>{t('查询地址')}</dt>
              <dd>{endpoint}</dd>
            </>
          ) : null}
          {hasReading && lastSuccessAt ? (
            <>
              <dt>{t('历史读数')}</dt>
              <dd>{t('{time}（保留显示，未被清空）', { time: formatTime(lastSuccessAt) })}</dd>
            </>
          ) : null}
        </dl>
      ) : null}

      <div className='uq-diag-foot'>
        <span className='text-[11px] text-subtle'>{footerHint}</span>
        <Button type='button' size='xs' variant='default' onClick={onRetry}>
          {t('立即重试')}
        </Button>
      </div>
    </PopoverContent>
  )
}

/* ─── 失败诊断弹层（单行右侧独立分栏 / 分窗口底部共用） ─── */

export function UsageFailurePopover({
  feedback,
  variant,
  hasReading,
}: {
  feedback: UsageFeedbackState
  variant: 'segment' | 'window-foot'
  hasReading: boolean
}) {
  const [open, setOpen] = React.useState(false)
  const fallback = feedback.isTimeout ? t('查询超时，可重新查询') : t('余额查询失败')
  const { message, stopNote, route, endpoint, durationMs, code, attemptAt, ageText } = extractDiagFacts(feedback, fallback)
  const shortLabel = feedback.isTimeout
    ? (ageText ? t('超时 · {ago}', { ago: ageText }) : t('超时'))
    : (ageText ? t('失败 · {ago}', { ago: ageText }) : t('失败'))

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <button
            type='button'
            className={
              variant === 'segment'
                ? cn('uq-pill-fail-seg', feedback.flashErr && 'is-fresh')
                : cn('uq-win-fail-btn', feedback.flashErr && 'is-fresh')
            }
            title={t('点击查看失败原因：{message}', { message })}
          />
        }
      >
        <AlertCircleSmallIcon size={variant === 'segment' ? 11 : 10} />
        <span>{shortLabel}</span>
      </PopoverTrigger>
      <UsageDiagPopoverBody
        tone='danger'
        titleText={feedback.isTimeout ? t('余额查询超时') : t('余额查询失败')}
        code={code}
        message={message}
        stopNote={stopNote}
        attemptAt={attemptAt}
        ageText={ageText}
        route={route}
        durationMs={durationMs}
        endpoint={endpoint}
        hasReading={hasReading}
        lastSuccessAt={feedback.lastSuccessAt}
        footerHint={hasReading ? t('左侧余额仍可点击查看历史明细') : t('可检查代理或凭证后重试')}
        onRetry={() => {
          setOpen(false)
          feedback.onRetry()
        }}
      />
    </Popover>
  )
}

/* ─── 非失败提示弹层（待验证 / 资格受限 / 需重登 / 待授权 / 需直连等） ─── */

function UsageNoticePopover({
  text,
  kind,
  fallbackMessage,
  feedback,
}: {
  text: string
  kind: string
  fallbackMessage: string
  feedback: UsageFeedbackState
}) {
  const [open, setOpen] = React.useState(false)
  const { message, stopNote, route, endpoint, durationMs, code, attemptAt, ageText } = extractDiagFacts(feedback, fallbackMessage || text)
  const tone: 'warn' | 'muted' = kind === 'warn' ? 'warn' : 'muted'

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <button
            type='button'
            className={cn('uq-empty-inner uq-empty-btn', kind === 'warn' && 'is-warn')}
            title={t('点击查看说明：{message}', { message })}
          />
        }
      >
        <span>{text}</span>
      </PopoverTrigger>
      <UsageDiagPopoverBody
        tone={tone}
        titleText={text}
        code={code}
        message={message}
        stopNote={stopNote}
        attemptAt={attemptAt}
        ageText={ageText}
        route={route}
        durationMs={durationMs}
        endpoint={endpoint}
        hasReading={false}
        lastSuccessAt={0}
        footerHint={noticeFooterHint(code)}
        onRetry={() => {
          setOpen(false)
          feedback.onRetry()
        }}
      />
    </Popover>
  )
}

/* ─── 单行内嵌右侧状态槽（空闲时间 / 查询中 / 排队中 / 刚核对） ─── */

export function UsageInlineRightStatus({
  feedback,
  showCaret,
  separator = false,
}: {
  feedback: UsageFeedbackState
  showCaret: boolean
  separator?: boolean
}) {
  const sep = separator ? <span className='uq-pill-sep' aria-hidden='true'>·</span> : null
  if (feedback.phase === 'running' || feedback.phase === 'starting') {
    return (
      <>
        {sep}
        <span className='uq-pill-status is-running' role='status'>
          <Spinner className='size-3' />
          <span>
            {feedback.phase === 'starting'
              ? t('启动中…')
              : t('查询中 {sec}s', { sec: feedback.elapsedSeconds.toFixed(1) })}
          </span>
        </span>
      </>
    )
  }
  if (feedback.phase === 'queued') {
    return (
      <>
        {sep}
        <span className='uq-pill-status is-queued' role='status'>
          <ClockSmallIcon size={11} />
          <span>
            {feedback.queuePosition
              ? t('排队 · 前{n}', { n: feedback.queuePosition })
              : t('排队中')}
          </span>
        </span>
      </>
    )
  }
  if (feedback.hasFailure) {
    return showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null
  }
  if (feedback.configChanged) {
    return (
      <>
        {sep}
        <span className='uq-pill-status is-warn'>
          <span>{t('配置已变')}</span>
          {showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
        </span>
      </>
    )
  }
  if (feedback.cancelled) {
    return (
      <>
        {sep}
        <span className='uq-pill-status'>
          <span>{t('已取消')}</span>
          {showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
        </span>
      </>
    )
  }
  if (feedback.flashOk && feedback.settlement?.outcome === 'updated') {
    return (
      <>
        {sep}
        <span className='uq-pill-status is-just-ok' role='status'>
          <CheckCircleSmallIcon size={11} />
          <span>{t('刚刚更新')}</span>
          {showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
        </span>
      </>
    )
  }
  if (feedback.flashOk && feedback.settlement?.outcome === 'unchanged') {
    return (
      <>
        {sep}
        <span className='uq-pill-status is-just-ok' role='status'>
          <CheckCircleSmallIcon size={11} />
          <span>{t('已核对 · 未变')}</span>
          {showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
        </span>
      </>
    )
  }
  // 静息态不在列表主界面常驻显示「xx 秒前」以免持续跳动；精确核对时间保留在悬停提示与明细弹层底部。
  return showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null
}

/** 余额变化差额徽标（仅在刚更新且拿到有效差额时短暂亮出） */
export function UsageDeltaChip({ feedback }: { feedback: UsageFeedbackState }) {
  if (!feedback.flashOk || feedback.settlement?.outcome !== 'updated') return null
  const delta = feedback.settlement.delta
  if (delta === null || !Number.isFinite(delta) || delta === 0) return null
  const text = delta > 0 ? `+${numberText(delta)}` : numberText(delta)
  return <span className={cn('uq-delta-pill', delta < 0 && 'is-neg')}>{text}</span>
}

/** 单行无弹窗读数 / 无额度 / 空态 / 纯提示（统一 36px 高度，绝不跳动） */
export function UsagePlainInlinePill({
  text,
  kind,
  title,
  empty,
  noQuota = false,
  notice = false,
  feedback,
}: {
  text: string
  kind: string
  title: string
  empty: boolean
  noQuota?: boolean
  notice?: boolean
  feedback: UsageFeedbackState
}) {
  const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
  const isQueued = feedback.phase === 'queued'

  if (empty) {
    const idleNotice = notice && !isRunning && !isQueued && !feedback.hasFailure && !feedback.configChanged && !feedback.cancelled
    const emptyToneClass = !isRunning && !isQueued && !feedback.hasFailure && !feedback.configChanged && !feedback.cancelled
      ? (kind === 'warn' ? 'is-warn-pill' : kind === 'bad' ? 'is-bad-pill' : '')
      : ''
    return (
      <div
        className={cn(
          'uq-pill-shell is-empty',
          !idleNotice && 'is-readonly',
          idleNotice && 'is-clickable',
          emptyToneClass,
          isRunning && 'is-running',
          isQueued && 'is-queued',
          feedback.hasFailure && 'is-failed',
          feedback.flashErr && 'is-flash-err',
        )}
        title={idleNotice ? undefined : title}
      >
        {idleNotice ? (
          <UsageNoticePopover text={text} kind={kind} fallbackMessage={title} feedback={feedback} />
        ) : (
          <div
            className={cn(
              'uq-empty-inner',
              isRunning && 'is-running',
              isQueued && 'is-queued',
              !isRunning && !isQueued && kind === 'warn' && 'is-warn',
              !isRunning && !isQueued && kind === 'bad' && 'is-bad',
            )}
          >
            {isRunning ? (
              <>
                <Spinner className='size-3' />
                <span>
                  {feedback.phase === 'starting'
                    ? t('正在启动查询…')
                    : t('正在查询余额… {sec}s', { sec: feedback.elapsedSeconds.toFixed(1) })}
                </span>
              </>
            ) : isQueued ? (
              <>
                <ClockSmallIcon size={11} />
                <span>
                  {feedback.queuePosition
                    ? t('排队中 · 前方 {n} 个', { n: feedback.queuePosition })
                    : t('排队等待查询…')}
                </span>
              </>
            ) : feedback.configChanged ? (
              <span>{t('配置已变更，请重查')}</span>
            ) : feedback.cancelled ? (
              <span>{t('已取消查询')}</span>
            ) : (
              <span>{text}</span>
            )}
          </div>
        )}
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading={false} />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  const fullTitle = feedback.lastSuccessAt
    ? [title, t('上次成功查询：{time}', { time: formatTime(feedback.lastSuccessAt) })].filter(Boolean).join('\n')
    : title

  if (noQuota) {
    const statusLabel = isRunning
      ? (feedback.phase === 'starting' ? t('启动中…') : t('查询中 {sec}s', { sec: feedback.elapsedSeconds.toFixed(1) }))
      : isQueued
        ? (feedback.queuePosition ? t('排队 · 前{n}', { n: feedback.queuePosition }) : t('排队中'))
        : feedback.hasFailure
          ? ''
          : feedback.configChanged
            ? t('配置已变')
            : feedback.cancelled
              ? t('已取消')
              : feedback.flashOk && feedback.settlement?.outcome === 'updated'
                ? t('刚刚更新')
                : feedback.flashOk && feedback.settlement?.outcome === 'unchanged'
                  ? t('已核对 · 未变')
                  : ''
    const statusToneClass = isRunning
      ? 'is-running'
      : isQueued
        ? 'is-queued'
        : feedback.configChanged
          ? 'is-warn'
          : feedback.flashOk
            ? 'is-just-ok'
            : ''

    return (
      <div
        className={cn(
          'uq-pill-shell is-readonly is-no-quota',
          isRunning && 'is-running',
          isQueued && 'is-queued',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
        title={fullTitle}
      >
        <div className='uq-pill-main is-no-quota'>
          {isRunning ? <Spinner className='size-3 text-primary' /> : isQueued ? <ClockSmallIcon size={11} /> : <EmptyCircleSmallIcon size={11.5} />}
          <span className={cn('uq-no-quota-label', kind === 'warn' && 'warn')}>{text}</span>
          {statusLabel ? (
            <>
              <span className='uq-no-quota-sep' aria-hidden='true'>·</span>
              <span className={cn('uq-no-quota-age', statusToneClass)} role={isRunning || isQueued || feedback.flashOk ? 'status' : undefined}>
                {statusLabel}
              </span>
            </>
          ) : null}
        </div>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <div
      className={cn(
        'uq-pill-shell is-readonly',
        isRunning && 'is-running',
        isQueued && 'is-queued',
        feedback.hasFailure && 'is-failed',
        feedback.flashOk && 'is-flash-ok',
        feedback.flashErr && 'is-flash-err',
      )}
      title={fullTitle}
    >
      <div className='uq-pill-main'>
        <span className={cn('uq-pill-val', kind)}>{text}</span>
        <UsageDeltaChip feedback={feedback} />
        <UsageInlineRightStatus feedback={feedback} showCaret={false} separator />
      </div>
      {feedback.hasFailure ? (
        <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
      ) : null}
      {isRunning ? (
        <div className='uq-shimmer-track' aria-hidden='true'>
          <div className='uq-shimmer-bar' />
        </div>
      ) : null}
    </div>
  )
}

/* ─── 顶部批量查询进度与结果汇总横幅 ─── */

export type BatchMetrics = {
  total: number
  done: number
  succeeded: number
  failed: number
  cancelled: number
  running: number
  queued: number
  active: boolean
}

export function computeBatchMetrics(
  batch: UsageBatchTracker,
  tasks: ReadonlyMap<string, UsageQueryTask>,
): BatchMetrics {
  let succeeded = 0
  let failed = 0
  let cancelled = 0
  let running = 0
  let queued = 0
  for (const [id, requestId] of batch.entries) {
    const task = tasks.get(id)
    const row = usageRowOf(id)
    const isNotice = Boolean(row?.requestId === requestId && row.error && usageQueryNoticeOf(row.code, t))
    if (task && task.requestId === requestId) {
      if (task.status === 'running') { running++; continue }
      if (task.status === 'queued') { queued++; continue }
      if (task.status === 'success' || (task.status === 'failed' && isNotice)) { succeeded++; continue }
      if (task.status === 'failed' || task.status === 'timeout') { failed++; continue }
      if (task.status === 'cancelled' || task.status === 'superseded' || task.status === 'config_changed') {
        cancelled++
        continue
      }
    }
    if (row?.requestId === requestId) {
      if (row.error && !isNotice) failed++
      else succeeded++
    } else if (task && usageTaskPending(task)) {
      if (task.status === 'running') running++
      else queued++
    } else {
      cancelled++
    }
  }
  const total = batch.entries.size
  const done = succeeded + failed + cancelled
  return { total, done, succeeded, failed, cancelled, running, queued, active: done < total }
}

export function UsageBatchBanner({
  onlyFailed,
  onToggleOnlyFailed,
  onCancelAll,
  onRetryFailed,
  onDismiss,
}: {
  onlyFailed: boolean
  onToggleOnlyFailed: () => void
  onCancelAll: () => void
  onRetryFailed: () => void
  onDismiss: () => void
}) {
  const batch = React.useSyncExternalStore(subscribe, () => getStore().usageBatch)
  const tasks = React.useSyncExternalStore(subscribe, () => getStore().usageTasks)
  const metrics = batch && !batch.dismissed ? computeBatchMetrics(batch, tasks) : null
  const now = useUsageLiveClock(Boolean(metrics?.active))

  if (!batch || batch.dismissed || !metrics || metrics.total === 0) return null

  const isDone = !metrics.active
  const pct = metrics.total > 0 ? Math.round((metrics.done / metrics.total) * 100) : 0
  const durationSec = Math.max(0.1, (((batch.finishedAt ?? now) - batch.startedAt) / 1000)).toFixed(1)

  const toneClass = !isDone
    ? ''
    : metrics.failed > 0
      ? 'is-done-warn'
      : metrics.succeeded > 0
        ? 'is-done-ok'
        : 'is-done-muted'

  return (
    <div className={cn('uq-batch-strip', toneClass)} role='status' aria-live='polite'>
      {!isDone ? (
        <span className='uq-batch-lead primary'>
          <Spinner className='size-3.5' />
          <span>{t('正在查询{scope}余额', { scope: batch.scopeLabel })}</span>
        </span>
      ) : metrics.failed > 0 ? (
        <span className='uq-batch-lead warn'>
          <WarnSmallIcon />
          <span>{t('{scope}余额查询完成（有 {n} 个失败）', { scope: batch.scopeLabel, n: metrics.failed })}</span>
        </span>
      ) : metrics.succeeded > 0 ? (
        <span className='uq-batch-lead ok'>
          <CheckCircleSmallIcon size={13} />
          <span>{t('{scope}余额已全部更新', { scope: batch.scopeLabel })}</span>
        </span>
      ) : (
        <span className='uq-batch-lead'>
          <span>{t('{scope}余额查询已取消', { scope: batch.scopeLabel })}</span>
        </span>
      )}

      <div className='uq-batch-progress'>
        <Progress value={pct} className='gap-0'>
          <ProgressTrack className='h-[5px]'>
            <ProgressIndicator
              className={cn(
                isDone && metrics.failed === 0 && metrics.succeeded > 0 && 'bg-success',
                isDone && metrics.failed > 0 && 'bg-warning',
              )}
            />
          </ProgressTrack>
        </Progress>
        <span className='uq-batch-fraction'>{`${metrics.done} / ${metrics.total}`}</span>
      </div>

      <div className='uq-batch-stats'>
        <span className='uq-stat-chip ok'>
          <BadgeDot />
          <span>{t('成功 {n}', { n: metrics.succeeded })}</span>
        </span>
        {metrics.failed > 0 ? (
          <span className='uq-stat-chip bad'>
            <BadgeDot />
            <span>{t('失败 {n}', { n: metrics.failed })}</span>
          </span>
        ) : null}
        {metrics.running > 0 ? (
          <span className='uq-stat-chip primary'>{t('查询中 {n}', { n: metrics.running })}</span>
        ) : null}
        {metrics.queued > 0 ? (
          <span className='uq-stat-chip muted'>{t('排队 {n}', { n: metrics.queued })}</span>
        ) : null}
        {metrics.cancelled > 0 ? (
          <span className='uq-stat-chip muted'>{t('已取消 {n}', { n: metrics.cancelled })}</span>
        ) : null}
        <span className='uq-stat-chip muted'>{t('耗时 {sec}s', { sec: durationSec })}</span>
      </div>

      <div className='uq-batch-ops'>
        {metrics.failed > 0 ? (
          <Button
            type='button'
            variant='outline'
            size='xs'
            className={cn(onlyFailed && 'uq-filter-pill-on')}
            onClick={onToggleOnlyFailed}
          >
            {onlyFailed
              ? t('已仅看失败 ({n})', { n: metrics.failed })
              : t('仅看失败 ({n})', { n: metrics.failed })}
          </Button>
        ) : null}
        {isDone && metrics.failed > 0 ? (
          <Button type='button' variant='default' size='xs' onClick={onRetryFailed}>
            {t('重试失败 ({n})', { n: metrics.failed })}
          </Button>
        ) : null}
        {!isDone ? (
          <Button type='button' variant='outline' size='xs' onClick={onCancelAll}>
            {t('取消全部')}
          </Button>
        ) : (
          <Button type='button' variant='ghost' size='xs' onClick={onDismiss} aria-label={t('收起汇总条')}>
            {t('关闭')}
          </Button>
        )}
      </div>
    </div>
  )
}
