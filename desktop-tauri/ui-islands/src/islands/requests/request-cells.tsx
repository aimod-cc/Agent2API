import * as React from 'react'
import { Button, HtmlContent } from '@ui'
import { t } from '../../i18n'
import { NameEyeButton } from '../accounts-panels'
import { maskName } from '../accounts-store'
import { numberText } from '../accounts-shared'
import { apiKeyRequestLabel, clientRequestLabel } from './source-filters'
import { ClientBrand, ProviderBrand } from './request-brand'
import { visionDetail } from '../../../../ui-shared/request-vision-detail'
import { describeRequestProtocol } from '../../../../ui-shared/request-protocol'
import { formatCost, pricingSourceLabel, type PricingDisplay, type ModelPricingInfo } from '../model-pricing'
import {
  SPEED_HEADER_TIP,
  measureRequestSpeed,
  resolveStreamState,
  speedCellTooltip,
  speedTone,
} from './request-speed'
import {
  phaseElapsedMsOf,
  phaseElapsedText,
  phaseLabelOf,
  phaseOf,
  phaseTitleOf,
} from './request-phase'
import { ProcessSignalIcon, UpwardMapArrowIcon, type SignalIconKind } from './request-signal-icons'
import { describeLocalDirectSource, type ClientDeviceIdentity } from './local-direct-device'

export type RequestEntry = {
  rowId?: number
  id?: string; ts?: number; status?: number; error?: string | null
  provider?: string; providerLabel?: string; accountId?: string; accountName?: string
  model?: string; clientModel?: string; upstreamModel?: string
  downstreamRequestId?: string; upstreamRequestId?: string
  clientReasoning?: string; upstreamReasoning?: string
  clientProtocol?: string; upstreamProtocol?: string
  durationMs?: number; firstResponseMs?: number | null
  isStream?: boolean | null; reasoningTokens?: number; decodeTokens?: number | null; decodeMs?: number | null
  decodeStatus?: string | null
  promptTokens?: number; completionTokens?: number; totalTokens?: number; cacheReadTokens?: number
  cacheCreationTokens?: number; cacheCreation1hTokens?: number
  costUsd?: number | null; costPriced?: boolean; priceSource?: ModelPricingInfo['source']
  requestedServiceTier?: string; outboundServiceTier?: string; responseServiceTier?: string
  effectiveServiceTier?: string; serviceTierAdaptation?: string
  credit?: number | null
  route?: unknown
  attempts?: number; attemptDetails?: unknown[]; sensitiveHits?: unknown[]; privacyHits?: unknown[]
  detailsLoaded?: boolean
  hasRoute?: boolean
  visionMode?: string
  hasProcessFacts?: boolean
  internalRetries?: number
  hasSensitiveHits?: boolean
  sensitiveHitCount?: number
  hasPrivacyHits?: boolean
  privacyHitCount?: number
  privacyAction?: string
  hasClientEvidence?: boolean
  clientUserAgent?: string
  isTest?: boolean
  phase?: string; phaseElapsedMs?: number | null; phaseStartedAt?: number | null
  queueKind?: string; queuePosition?: number | null; queueTotal?: number | null
  queueWaitMs?: number | null; queueReason?: string
  client?: string
  clientIp?: string
  clientLabel?: string
  clientEvidence?: import('../../../../ui-shared/client-identification').ClientEvidence
  apiKeyId?: string; apiKeyName?: string; apiKeySource?: string
  origin?: string
  deviceId?: string; deviceName?: string
}

export type VisibleColumn = {
  key: string
  label: string
  sel: string
  track: string
  align: 'left' | 'center' | 'right'
}

function shared() {
  return window as unknown as {
    wbProviders?: { labelOf?: (id: string) => string }
    wbUnits?: { formatTokens?: (value: unknown) => string }
    wbRequestHover?: { hasProcessFacts?: (entry: unknown) => boolean }
  }
}

/* ─── 读数格式化 ───────────────────────────── */

function formatDurationExact(ms: unknown): string {
  const rounded = Math.round(Number(ms) || 0)
  if (rounded < 1000) return `${rounded}ms`
  const seconds = Math.floor(rounded / 1000)
  if (seconds >= 60) return t('{m}分{s}秒', { m: Math.floor(seconds / 60), s: seconds % 60 })
  const millis = rounded % 1000
  return millis > 0 ? t('{s}秒{ms}ms', { s: seconds, ms: millis }) : t('{n}秒', { n: seconds })
}

/** 列表用紧凑耗时：小于 1s 给 ms，10s 内保留两位小数，10~60s 保留一位小数，分钟以上给分秒 */
function formatDurationCompact(ms: unknown): string {
  const rounded = Math.round(Number(ms) || 0)
  if (rounded < 1000) return `${rounded}ms`
  if (rounded < 10_000) return `${(rounded / 1000).toFixed(2)}s`
  if (rounded < 60_000) return `${(rounded / 1000).toFixed(1)}s`
  const seconds = Math.floor(rounded / 1000)
  return `${Math.floor(seconds / 60)}m ${seconds % 60}s`
}

type MetricTone = 'good' | 'info' | 'warn' | 'bad' | ''

function ttftTone(ms: unknown): MetricTone {
  const value = Number(ms)
  if (!Number.isFinite(value) || value <= 0) return ''
  if (value < 2000) return 'good'
  if (value < 5000) return 'info'
  if (value < 10_000) return 'warn'
  return 'bad'
}

function cacheTone(prompt: number, cacheRead: number, cacheWrite: number): MetricTone {
  if (cacheRead > 0) {
    if (prompt <= 0) return 'good'
    const pct = (cacheRead / prompt) * 100
    if (pct >= 70) return 'good'
    if (pct >= 30) return 'info'
    return 'warn'
  }
  return cacheWrite > 0 ? 'info' : ''
}

const toneClass = (tone: MetricTone): string => (tone ? ` is-tone-${tone}` : '')

function formatFirstResponseCompact(ms: unknown): string {
  const value = Number(ms)
  if (!Number.isFinite(value) || value <= 0) return ''
  return formatDurationCompact(value)
}

function formatTokens(value: unknown): string {
  return shared().wbUnits?.formatTokens?.(value) ?? (Number(value) || 0).toLocaleString('zh-CN')
}

function formatElapsed(ts: unknown): string {
  const elapsed = Math.max(0, Date.now() - (Number(ts) || 0))
  const seconds = Math.max(1, Math.floor(elapsed / 1000))
  if (seconds < 60) return `${seconds}s`
  return `${Math.floor(seconds / 60)}m ${seconds % 60}s`
}

function cacheRateText(entry: RequestEntry): string {
  const prompt = Number(entry.promptTokens) || 0
  if (prompt <= 0) return ''
  return `${((Number(entry.cacheReadTokens) || 0) / prompt * 100).toFixed(1)}%`
}

export function isOk(entry: RequestEntry): boolean {
  const status = Number(entry.status) || 0
  return status >= 200 && status < 300 && !entry.error
}

export function isRunning(entry: RequestEntry): boolean {
  return (Number(entry?.status) || 0) === 0 && !entry?.error
}

export const rowIdentity = (entry: RequestEntry): string => String(entry?.id || entry?.rowId || entry?.ts || '')

function countRetries(entry: RequestEntry): number {
  const details = Array.isArray(entry?.attemptDetails) ? entry.attemptDetails : []
  return details.reduce<number>((sum, item) => {
    const retries = (item as { retries?: unknown[] } | null)?.retries
    return sum + (Array.isArray(retries) ? retries.length : 0)
  }, 0)
}

export function formatModelWithReasoning(name: string, level: string, origin?: string): string {
  if (!level) return name
  const lowerName = name.toLowerCase()
  const lowerLevel = level.toLowerCase()
  if (lowerName.endsWith(`(${lowerLevel})`) || lowerName.endsWith(`（${lowerLevel}）`)) {
    return name
  }
  if (
    origin === 'local_direct'
    && lowerLevel !== 'max'
    && (lowerName.endsWith(`-${lowerLevel}`) || lowerName.endsWith(`_${lowerLevel}`))
    && name.length > level.length + 1
  ) {
    return `${name.slice(0, -(level.length + 1))}(${level})`
  }
  return `${name}(${level})`
}

export function providerLabelOf(id: string): string {
  return t(shared().wbProviders?.labelOf?.(id) || id)
}

export function uniqueRowKeys(rows: RequestEntry[]): string[] {
  const seen = new Set<string>()
  return rows.map((entry, index) => {
    const base = rowIdentity(entry) || `i${index}`
    let key = base
    let n = 1
    while (seen.has(key)) key = `${base}#${n++}`
    seen.add(key)
    return key
  })
}

function stopRowClick(event: React.MouseEvent): void {
  event.stopPropagation()
}

function QueueClockIcon({ size = 11 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.7'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='req-sig-ico'
    >
      <circle cx='8' cy='8' r='5.6' />
      <path d='M8 4.9V8l2.2 1.4' />
    </svg>
  )
}

type ProcessSignalItem = {
  key: 'retry' | 'queue' | 'privacy' | 'sensitive'
  hoverKind: 'chain' | 'privacy' | 'sensitive'
  iconKind?: SignalIconKind
  iconNode?: React.ReactNode
  shortWord: string
  displayCount: number
  compactCount: number
  ariaLabel: string
  toneClass: string
}

function resolvePrivacyAction(entry: RequestEntry, privacyHits: { action?: unknown }[]): 'block' | 'warn' | 'mask' {
  const raw = String(
    entry.privacyAction
      || (privacyHits.some(hit => hit?.action === 'block')
        ? 'block'
        : privacyHits.some(hit => hit?.action === 'warn')
          ? 'warn'
          : 'mask'),
  )
  if (raw === 'block') return 'block'
  if (raw === 'warn') return 'warn'
  return 'mask'
}

/** 统一「状态 / 处理」双行定轨单元格：第 1 行放状态圆点与码/阶段，第 2 行放永不折行的分段图标信号条 */
function UnifiedStatusProcessCell({ entry }: { entry: RequestEntry }) {
  const running = isRunning(entry)
  const ok = isOk(entry)
  const status = Number(entry.status) || 0
  const identity = rowIdentity(entry)

  const attempts = Number(entry.attempts) || 1
  const showRetry = Boolean(entry.hasProcessFacts ?? shared().wbRequestHover?.hasProcessFacts?.(entry) ?? attempts > 1)
  const retryCount = attempts > 1 ? attempts : (Number(entry.internalRetries) || countRetries(entry))
  const queueMs = Number(entry.queueWaitMs) || 0
  const hasQueueWait = Number.isFinite(queueMs) && queueMs > 0

  const sensHits = Array.isArray(entry.sensitiveHits) ? entry.sensitiveHits : []
  const hasSensitive = Boolean(entry.hasSensitiveHits ?? sensHits.length > 0)
  const sensCount = Number(entry.sensitiveHitCount) || sensHits.length

  const privacyHits = Array.isArray(entry.privacyHits) ? entry.privacyHits as { action?: unknown }[] : []
  const hasPrivacy = Boolean(entry.hasPrivacyHits ?? privacyHits.length > 0)
  const privCount = Number(entry.privacyHitCount) || privacyHits.length
  const privAction = hasPrivacy ? resolvePrivacyAction(entry, privacyHits) : null

  const phaseKey = running ? phaseOf(entry) : ''
  const mergeRetryIntoStatus = running && phaseKey === 'retrying' && showRetry
  const mergeBlockIntoStatus = !running && !ok && hasPrivacy && privAction === 'block'

  let statusNode: React.ReactNode
  if (running) {
    const elapsed = phaseElapsedText(phaseElapsedMsOf(entry))
    const baseTip = phaseTitleOf(entry)
    const tip = elapsed ? t('{tip}（当前阶段已持续 {time}）', { tip: baseTip, time: elapsed }) : baseTip
    const label = mergeRetryIntoStatus
      ? (retryCount > 1 ? t('重试中 · 第{n}轮', { n: retryCount }) : t('重试中'))
      : phaseLabelOf(entry)
    const tone = phaseKey === 'waiting'
      ? 'is-info'
      : phaseKey === 'retrying' || phaseKey === 'queued'
        ? 'is-warn'
        : 'is-ok'

    statusNode = mergeRetryIntoStatus ? (
      <button
        type='button'
        className={`req-dot-status req-dot-btn ${tone} req-hover-tag`}
        data-req-hover='chain'
        data-req-id={identity}
        title={tip}
        onClick={stopRowClick}
      >
        <span className='req-dot is-pulse' aria-hidden='true' />
        <span className='req-dot-label'>{label}</span>
      </button>
    ) : (
      <span className={`req-dot-status ${tone}`} title={tip}>
        <span className='req-dot is-pulse' aria-hidden='true' />
        <span className='req-dot-label'>{label}</span>
      </span>
    )
  } else if (ok) {
    statusNode = (
      <span className='req-dot-status is-ok' title={t('HTTP {status} 成功', { status: String(status) })}>
        <span className='req-dot' aria-hidden='true' />
        <span className='req-dot-label is-mono'>{status}</span>
      </span>
    )
  } else if (mergeBlockIntoStatus) {
    statusNode = (
      <button
        type='button'
        className='req-dot-status req-dot-btn is-bad req-hover-tag'
        data-req-hover='privacy'
        data-req-id={identity}
        onClick={stopRowClick}
      >
        <span className='req-dot' aria-hidden='true' />
        <span className='req-dot-label is-mono'>{status || 400} · {t('已拦截')}</span>
      </button>
    )
  } else {
    const bodyStageError = status >= 200 && status < 300
    const errText = bodyStageError ? t('{status} 中断', { status: String(status) }) : String(status || t('失败'))
    const errTip = bodyStageError
      ? t('HTTP {status}，但响应体阶段出错', { status })
      : status > 0
        ? t('HTTP {status} 请求失败', { status: String(status) })
        : t('请求未拿到上游状态码即失败')
    statusNode = (
      <span className='req-dot-status is-bad' title={errTip}>
        <span className='req-dot' aria-hidden='true' />
        <span className='req-dot-label is-mono'>{errText}</span>
      </span>
    )
  }

  const actions: ProcessSignalItem[] = []
  if (showRetry && !mergeRetryIntoStatus) {
    actions.push({
      key: 'retry',
      hoverKind: 'chain',
      iconKind: 'retry',
      shortWord: t('重试'),
      displayCount: retryCount,
      compactCount: Math.max(1, retryCount),
      ariaLabel: retryCount > 1 ? t('重试 {n} 轮', { n: retryCount }) : t('触发重试'),
      toneClass: 'is-warn',
    })
  } else if (!running && hasQueueWait && !showRetry) {
    actions.push({
      key: 'queue',
      hoverKind: 'chain',
      iconNode: <QueueClockIcon size={11} />,
      shortWord: t('排队'),
      displayCount: 1,
      compactCount: 1,
      ariaLabel: t('排队 {time}', { time: formatDurationCompact(queueMs) }),
      toneClass: 'is-info',
    })
  }
  if (hasPrivacy && !mergeBlockIntoStatus && privAction) {
    const isWarn = privAction === 'warn'
    const isBlock = privAction === 'block'
    const count = Math.max(1, privCount)
    actions.push({
      key: 'privacy',
      hoverKind: 'privacy',
      iconKind: isWarn || isBlock ? 'privacy_warn' : 'privacy_mask',
      shortWord: isBlock ? t('拦截') : isWarn ? t('告警') : t('脱敏'),
      displayCount: isBlock ? 1 : privCount,
      compactCount: count,
      ariaLabel: isWarn ? t('隐私告警 {n} 处', { n: count }) : t('隐私脱敏 {n} 处', { n: count }),
      toneClass: isBlock ? 'is-privacy-block' : isWarn ? 'is-privacy-warn' : 'is-privacy',
    })
  }
  if (hasSensitive) {
    const count = Math.max(1, sensCount)
    actions.push({
      key: 'sensitive',
      hoverKind: 'sensitive',
      iconKind: 'sensitive',
      shortWord: t('替换'),
      displayCount: sensCount,
      compactCount: count,
      ariaLabel: t('关键词替换 {n} 处', { n: count }),
      toneClass: 'is-sens',
    })
  }

  return (
    <span className='req-proc-cell'>
      {statusNode}
      {actions.length === 1 ? (
        <span className='req-signal-strip is-single'>
          <button
            type='button'
            className={`req-signal-seg is-labeled ${actions[0].toneClass} req-hover-tag`}
            data-req-hover={actions[0].hoverKind}
            data-req-id={identity}
            aria-label={actions[0].ariaLabel}
            onClick={stopRowClick}
          >
            {actions[0].iconNode ?? (actions[0].iconKind ? <ProcessSignalIcon kind={actions[0].iconKind} size={11} /> : null)}
            <span className='req-sig-word'>{actions[0].shortWord}</span>
            {actions[0].displayCount > 1 ? <span className='req-sig-num'>{actions[0].displayCount}</span> : null}
          </button>
        </span>
      ) : actions.length > 1 ? (
        <span className='req-signal-strip is-multi' role='group' aria-label={t('网关处理动作')}>
          {actions.map(item => (
            <button
              key={item.key}
              type='button'
              className={`req-signal-seg is-compact ${item.toneClass} req-hover-tag`}
              data-req-hover={item.hoverKind}
              data-req-id={identity}
              aria-label={item.ariaLabel}
              onClick={stopRowClick}
            >
              {item.iconNode ?? (item.iconKind ? <ProcessSignalIcon kind={item.iconKind} size={11} /> : null)}
              <span className='req-sig-num'>{item.compactCount}</span>
            </button>
          ))}
        </span>
      ) : null}
    </span>
  )
}

function RunningStatusInline({ entry }: { entry: RequestEntry }) {
  const phase = window.wbRequestPhase
  if (!phase?.badgeHtml) {
    return (
      <span className='req-tag-run' title={t('请求正在转发中，耗时列显示的是已用时')}>
        <span className='req-live-dot' aria-hidden='true' />
        {t('进行中')}
      </span>
    )
  }
  return <HtmlContent className='req-status-badge' html={phase.badgeHtml(entry)} render={<span />} />
}

/* ─── 单元格渲染 ───────────────────────────── */

export const RequestCell = React.memo(function RequestCell({
  entry,
  column,
  namesHidden,
  statusHidden,
  pricing,
  currentDevice,
  onOpenDetail,
}: {
  entry: RequestEntry
  column: VisibleColumn
  namesHidden: boolean
  statusHidden: boolean
  pricing: PricingDisplay
  currentDevice: ClientDeviceIdentity | null
  onOpenDetail: (entry: RequestEntry) => void
}): React.ReactNode {
  const { align, key } = column
  const base = column.sel.slice(1) + (key === 'dur' || key === 'speed' || key === 'billing' ? ' req-num' : '')
  const className = `${base} ta-${align}`
  const running = isRunning(entry)
  const ok = isOk(entry)
  const failed = !running && !ok
  const assistCall = !ok && (entry.visionMode === 'assist_call' || visionDetail(entry.route)?.mode === 'assist_call')

  switch (key) {
    case 'time': {
      if (!entry.ts) return <span key={key} className={className}>—</span>
      const d = new Date(entry.ts)
      const nowYear = new Date().getFullYear()
      const pad = (n: number) => String(n).padStart(2, '0')
      const fullDate = `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
      const shortDate = d.getFullYear() === nowYear ? `${pad(d.getMonth() + 1)}-${pad(d.getDate())}` : fullDate
      const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
      const status = Number(entry.status) || 0
      const bodyStageErr = !running && !ok && status >= 200 && status < 300
      const errTitle = bodyStageErr
        ? t('HTTP {status}，但响应体阶段出错', { status })
        : undefined
      return (
        <span key={key} className={className} title={`${fullDate} ${clock}`}>
          <span className='req-ts-top'>
            <span className='req-time-clock'>{clock}</span>
            {statusHidden && !running && !ok ? (
              <span className='req-tag-err' title={errTitle}>
                {bodyStageErr ? t('{status} 中断', { status: String(status) }) : (status || t('失败'))}
              </span>
            ) : null}
          </span>
          <span className='req-ts-sub'>
            <span>{shortDate}</span>
            {statusHidden && running ? <RunningStatusInline entry={entry} /> : null}
          </span>
        </span>
      )
    }

    case 'source': {
      const clientLabel = clientRequestLabel(entry)
      const keyLabel = apiKeyRequestLabel(entry)
      const clientTitle = entry.clientEvidence?.userAgent || entry.clientUserAgent || t('来源客户端：{client}', { client: clientLabel })
      const testSub = keyLabel && keyLabel !== clientLabel ? keyLabel : t('面板内置')
      const showKeySub = keyLabel && keyLabel !== clientLabel
      const localDirectInfo = entry.origin === 'local_direct'
        ? describeLocalDirectSource(entry, currentDevice, t)
        : null
      return (
        <span key={key} className={className}>
          <ClientBrand entry={entry} label={clientLabel} title={clientTitle} />
          {localDirectInfo ? (
            <span
              className='req-sub-indent'
              title={localDirectInfo.tooltip}
            >
              {localDirectInfo.shortLabel}
            </span>
          ) : entry.isTest ? (
            <span
              className='req-sub-indent req-sub-internal'
              title={t('面板内发起的模型调用，消耗额度并记录 Key，不计入生产报表')}
            >
              {testSub}
            </span>
          ) : showKeySub ? (
            <span className='req-sub-indent' title={entry.apiKeyId || keyLabel}>{keyLabel}</span>
          ) : null}
        </span>
      )
    }

    case 'target': {
      const id = String(entry.provider ?? '').trim()
      const fromBackend = String(entry.providerLabel ?? '').trim()
      const provider = fromBackend ? t(fromBackend) : (id ? providerLabelOf(id) : '')
      const providerTitle = id && id !== provider ? t('{name}（{id}）', { name: provider, id }) : provider
      const rawAccountId = String(entry.accountId ?? '')
      const localDirectTail = rawAccountId.startsWith('local-direct:')
        ? rawAccountId.split(':').slice(2).join(':')
        : ''
      const accountTitle = localDirectTail
        ? (localDirectTail.includes('@') ? localDirectTail : entry.accountName)
        : (entry.accountId || entry.accountName)
      return (
        <span key={key} className={className}>
          {provider ? (
            <ProviderBrand providerId={id} label={provider} title={providerTitle} />
          ) : (
            <span className='req-provider is-empty'
              title={t('这条明细没有记录提供商（旧数据或请求未走到转发）')}>—</span>
          )}
          {entry.accountName ? (
            <span className='req-acct req-sub-indent' title={namesHidden ? undefined : accountTitle}>
              {namesHidden ? maskName(entry.accountName) : entry.accountName}
            </span>
          ) : (
            <span className='req-acct req-sub-indent is-empty'
              title={t('请求在任何账号接手之前就失败了')}>—</span>
          )}
        </span>
      )
    }

    case 'clientIp': {
      const ip = String(entry.clientIp ?? '').trim()
      return (
        <span
          key={key}
          className={`${className} font-mono text-[11px] truncate${ip ? '' : ' text-muted-foreground'}`}
          title={ip || t('未记录 IP')}
        >
          {ip || '—'}
        </span>
      )
    }

    case 'id': {
      const upstream = String(entry.upstreamRequestId ?? '').trim()
      const downstream = String(entry.downstreamRequestId ?? '').trim()
      const shorten = (value: string) => value.length > 22 ? `${value.slice(0, 22)}…` : value
      if (!upstream && !downstream) {
        return <span key={key} className={`${className} font-mono text-[11px]`}>—</span>
      }
      return (
        <span key={key} className={`${className} flex flex-col gap-0.5 font-mono text-[10.5px]`}>
          {upstream ? <span title={`${t('上游 Request ID')} ${upstream}`}>⬆ {shorten(upstream)}</span> : null}
          {downstream ? <span className='text-muted-foreground' title={`${t('下游 Request ID')} ${downstream}`}>⬇ {shorten(downstream)}</span> : null}
        </span>
      )
    }

    case 'model': {
      const client = String(entry.clientModel ?? '').trim()
      const upstream = String(entry.upstreamModel ?? '').trim()
      const shown = String(entry.model ?? '').trim()
      const clientLevel = String(entry.clientReasoning ?? '').trim()
      const upstreamLevel = String(entry.upstreamReasoning ?? '').trim()
      const tag = (name: string, level: string) => formatModelWithReasoning(name, level, entry.origin)
      const isMapped = Boolean(client && upstream && upstream.toLowerCase() !== client.toLowerCase())
      const mainText = isMapped ? tag(upstream, upstreamLevel) : tag(shown, upstreamLevel || clientLevel)
      const subText = isMapped ? tag(client, clientLevel) : ''
      const tipLines = [
        isMapped ? t('转发到上游的模型：{model}', { model: mainText }) : mainText,
        subText ? t('下游请求的模型：{model}', { model: subText }) : '',
      ].filter(Boolean)
      return (
        <span key={key} className={`${className} req-model-stack`} title={tipLines.join('\n')}>
          <span className='req-model-line'>{mainText || '—'}</span>
          {subText ? (
            <span className='req-model-sub req-map-sub'>
              <UpwardMapArrowIcon />
              <span className='req-map-sub-text'>{subText}</span>
            </span>
          ) : null}
        </span>
      )
    }

    case 'protocol': {
      const proto = describeRequestProtocol(entry.clientProtocol, entry.upstreamProtocol, t, {
        provider: entry.provider,
        isStream: entry.isStream,
      })
      const protoTip = proto.converted
        ? t('协议转换：{from} → {to}', { from: proto.subFullLabel, to: proto.mainFullLabel })
        : proto.mainFullLabel
          ? t('请求端点：{endpoint}', { endpoint: proto.mainFullLabel })
          : undefined
      return (
        <span key={key} className={className} title={protoTip}>
          <span className='req-proto-main'>{proto.mainLabel || '—'}</span>
          {proto.converted && proto.subLabel ? (
            <span className='req-proto-sub req-map-sub'>
              <UpwardMapArrowIcon />
              <span className='req-map-sub-text'>{proto.subLabel}</span>
            </span>
          ) : null}
        </span>
      )
    }

    case 'dur': {
      const streamState = resolveStreamState(entry)
      const first = formatFirstResponseCompact(entry.firstResponseMs)
      if (running) {
        const firstTone = ttftTone(entry.firstResponseMs)
        const showFirst = streamState === 'stream' || Boolean(first)
        const tipLines = [
          `${t('已用时')}：${formatElapsed(entry.ts)}`,
          first ? `${t('首字响应')}：${formatDurationExact(entry.firstResponseMs)}` : '',
        ].filter(Boolean)
        return (
          <span key={key} className={className} title={tipLines.join('\n')}>
            <span className='req-dur-main is-run'>{formatElapsed(entry.ts)}</span>
            {showFirst ? (
              <span className={`req-dur-sub${toneClass(firstTone)}`}>
                {first ? t('首字 {time}', { time: first }) : t('首字 等待中')}
              </span>
            ) : null}
          </span>
        )
      }

      const totalMs = Math.max(0, Number(entry.durationMs) || 0)
      const firstTone = !failed ? ttftTone(entry.firstResponseMs) : ''
      const showFirst = !failed && (streamState === 'stream' || Boolean(first))
      const queueMs = Number(entry.queueWaitMs) || 0
      const hasQueueWait = Number.isFinite(queueMs) && queueMs > 0
      const tipLines = [
        `${t('总耗时')}：${formatDurationExact(entry.durationMs)}`,
        hasQueueWait ? `${t('本地排队')}：${formatDurationExact(queueMs)}` : '',
        first ? `${t('首字响应')}：${formatDurationExact(entry.firstResponseMs)}` : '',
      ].filter(Boolean)
      return (
        <span key={key} className={className} title={tipLines.join('\n')}>
          <span className={`req-dur-main${failed ? ' is-bad' : ''}`}>
            {formatDurationCompact(totalMs)}
          </span>
          {showFirst ? (
            <span className={`req-dur-sub${toneClass(firstTone)}`}>
              {first ? t('首字 {time}', { time: first }) : `${t('首字')} —`}
            </span>
          ) : null}
        </span>
      )
    }

    case 'speed': {
      const streamState = resolveStreamState(entry)
      const speedInfo = !running && !failed ? measureRequestSpeed(entry) : null
      const showRate = Boolean(speedInfo?.text) && streamState !== 'non_stream'
      const tip = running
        ? t('请求仍在转发中')
        : failed
          ? t('失败请求不计算生成速度')
          : speedCellTooltip(speedInfo!, formatDurationExact, formatTokens)
      const modePill = streamState === 'stream' ? (
        <span className='req-mode-stream'>{t('流式')}</span>
      ) : streamState === 'non_stream' ? (
        <span className='req-mode-sync'>{t('非流式')}</span>
      ) : null
      const speedCls = !showRate
        ? ' is-dim'
        : toneClass(speedTone(speedInfo!.rate))
      const tier = entry.effectiveServiceTier || entry.outboundServiceTier || entry.requestedServiceTier
      const tierBadge = tier === 'ultrafast' ? (
        <span
          className='inline-flex items-center rounded px-1 py-0 text-[10px] font-semibold bg-amber-500/20 text-amber-600 dark:text-amber-400'
          title={t('超高速档位 (Ultrafast) · 客户端：{req} / 出站：{out} / 上游回传：{resp}', {
            req: entry.requestedServiceTier || 'default',
            out: entry.outboundServiceTier || 'default',
            resp: entry.responseServiceTier || '—',
          })}
        >
          ⚡⚡ Ultrafast
        </span>
      ) : tier === 'priority' ? (
        <span
          className='inline-flex items-center rounded px-1 py-0 text-[10px] font-semibold bg-amber-500/15 text-amber-600 dark:text-amber-400'
          title={t('快速档位 (Fast) · 客户端：{req} / 出站：{out} / 上游回传：{resp}', {
            req: entry.requestedServiceTier || 'default',
            out: entry.outboundServiceTier || 'default',
            resp: entry.responseServiceTier || '—',
          })}
        >
          ⚡ Fast
        </span>
      ) : null
      return (
        <span key={key} className={className} title={tip}>
          {modePill}
          {tierBadge}
          <span className={`req-speed-val${speedCls}`}>
            {showRate ? speedInfo!.text : '—'}
          </span>
        </span>
      )
    }

    case 'usage': {
      if (running) return <span key={key} className={className}><span className='req-usage-line is-dim'>—</span></span>
      if (!ok && !assistCall) {
        return (
          <span key={key} className={className} title={t('失败请求不记录用量')}>
            <span className='req-usage-line is-dim'>—</span>
          </span>
        )
      }
      const prompt = Number(entry.promptTokens) || 0
      const completion = Number(entry.completionTokens) || 0
      const total = Number(entry.totalTokens) || 0
      const cacheRead = Number(entry.cacheReadTokens) || 0
      const cacheWrite = Number(entry.cacheCreationTokens) || 0
      const rate = cacheRateText(entry)
      const isZero = prompt === 0 && completion === 0 && total === 0
      const cacheCls = `req-usage-line sub${toneClass(cacheTone(prompt, cacheRead, cacheWrite))}`
      const tipLines = [
        `in: ${formatTokens(prompt)} / out: ${formatTokens(completion)} / all: ${formatTokens(total)}`,
        t('缓存读取: {cache} / 命中率: {rate}', { cache: formatTokens(cacheRead), rate: rate || '-' }),
        cacheWrite > 0 ? t('缓存写入: {cw}', { cw: formatTokens(cacheWrite) }) : '',
      ].filter(Boolean)
      return (
        <span key={key} className={className} title={tipLines.join('\n')}>
          {isZero ? (
            <span className='req-usage-line is-dim'>0</span>
          ) : (
            <span className='req-usage-line'>
              <span className='req-tok-arrow'>↑</span>{formatTokens(prompt)}
              <span className='req-sep-dot'>·</span>
              <span className='req-tok-arrow'>↓</span>{formatTokens(completion)}
            </span>
          )}
          {cacheRead > 0 ? (
            <span className={cacheCls}>
              {t('缓存 {cache}', { cache: formatTokens(cacheRead) })}{rate ? ` (${rate})` : ''}
            </span>
          ) : cacheWrite > 0 ? (
            <span className={cacheCls}>
              {t('缓存写 {cw}', { cw: formatTokens(cacheWrite) })}
            </span>
          ) : !isZero ? (
            <span className='req-usage-line sub'>{t('共 {total}', { total: formatTokens(total) })}</span>
          ) : null}
        </span>
      )
    }

    case 'billing': {
      if (running) return <span key={key} className={className}><span className='req-billing-line is-dim'>—</span></span>
      if (!ok && !assistCall) {
        return <span key={key} className={className} title={t('失败请求不记录用量')}><span className='req-billing-line is-dim'>—</span></span>
      }
      const usd = entry.costUsd
      const hasCost = usd !== null && usd !== undefined && Number.isFinite(Number(usd))
      const credit = entry.credit
      const hasCredit = credit !== null && credit !== undefined && Number.isFinite(Number(credit))
      if (!hasCost && !hasCredit) {
        return <span key={key} className={className} title={t('未匹配到定价或无积分读数')}><span className='req-billing-line is-dim'>—</span></span>
      }
      const costText = hasCost ? formatCost(Number(usd), pricing.currency, pricing.exchangeRate) : ''
      const isZeroCost = hasCost && Number(usd) === 0
      const tipLines = [
        hasCost ? `${t('预估费用')}：${costText}` : '',
        hasCost && pricing.currency === 'cny' ? `USD: $${Number(usd).toFixed(5)}` : '',
        hasCost && entry.priceSource ? `${t('计价依据')}：${pricingSourceLabel(entry.priceSource)}` : '',
        hasCredit ? t('本次请求消耗 {credit} 积分', { credit: numberText(credit) }) : '',
      ].filter(Boolean)
      return (
        <span key={key} className={className} title={tipLines.join('\n')}>
          {hasCost ? (
            <span className={`req-billing-line${isZeroCost ? ' is-dim' : ' is-strong'}`}>{costText}</span>
          ) : (
            <span className='req-billing-line is-strong'>{t('{credit} 积分', { credit: numberText(credit) })}</span>
          )}
          {hasCost && hasCredit ? (
            <span className='req-billing-line sub'>{t('{credit} 积分', { credit: numberText(credit) })}</span>
          ) : null}
        </span>
      )
    }

    case 'process': {
      return (
        <span key={key} className={className}>
          <UnifiedStatusProcessCell entry={entry} />
        </span>
      )
    }

    case 'error': {
      if (running) return <span key={key} className={className} />
      if (entry.error) {
        return <span key={key} className={className} title={String(entry.error)}>{String(entry.error)}</span>
      }
      return <span key={key} className={`req-none ${base} ta-${align}`}>—</span>
    }

    case 'detail': {
      const id = entry.id ? String(entry.id) : ''
      if (!id && !entry.hasClientEvidence && !entry.clientEvidence && !entry.rowId) {
        return <span key={key} className={`req-none ${base} ta-${align}`}>—</span>
      }
      return (
        <span key={key} className={className}>
          <Button size='xs' variant='outline' className='req-detail-btn' title={t('请求详情')}
            onClick={event => {
              event.stopPropagation()
              onOpenDetail(entry)
            }}>{t('详情')}</Button>
        </span>
      )
    }

    default:
      return null
  }
})

export function headRow(columns: VisibleColumn[], namesHidden: boolean, headerAlign: 'left' | 'center' | 'right' = 'center'): React.ReactNode {
  return (
    <div className='req-head' key='__head'>
      {columns.map(column => (
        <span key={column.key} data-col={column.key}
          className={`${column.sel.slice(1)}${column.key === 'dur' || column.key === 'speed' || column.key === 'billing' ? ' req-num' : ''} ta-${headerAlign}`}
          title={column.key === 'speed' ? SPEED_HEADER_TIP : undefined}>
          {column.key === 'target' ? (
            <span className='req-target-label'>
              {column.label}
              <NameEyeButton hidden={namesHidden} />
            </span>
          ) : column.label}
        </span>
      ))}
    </div>
  )
}
