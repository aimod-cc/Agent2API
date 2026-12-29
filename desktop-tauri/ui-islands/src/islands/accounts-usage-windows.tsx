import * as React from 'react'
import {
  Badge, BadgeDot, Meter, Popover, PopoverContent, PopoverDescription,
  PopoverHeader, PopoverTitle, PopoverTrigger, SegmentedControl, Spinner,
  Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, cn,
} from '@ui'
import { t } from '../i18n'
import { isFreePlan, planBadgeLabel } from './accounts-domain'
import { formatTime, numberText, type UsageEntry } from './accounts-shared'
import { usageWarningsOf } from '../../../ui-shared/usage-readings'
import {
  CheckCircleSmallIcon, ClockSmallIcon, UsageFailurePopover, type UsageFeedbackState,
} from './accounts-usage-feedback'
import {
  compactDurationText, exactResetLabel, formatResetCountdown, groupWindows,
  hasActiveWindowCountdown, isExhaustedRow, isLongWindowCode, isShortWindowCode, pickTopResetSummary,
  supplementaryReadings, usageModelQuotas,
  type ModelQuotaReading, type UsageWindowReading, type WindowGroup,
} from './accounts-usage-windows-data'
import { splitUsageRows } from './accounts-usage-folds-data'
import { UsageFoldLine, UsageFoldSection, UsageHeroReading, UsageMoreWindows, UsagePopRow } from './accounts-usage-folds'
import '../styles/accounts-usage-windows.css'

export { usageModelQuotas, usageWindows, type ModelQuotaReading, type UsageWindowReading } from './accounts-usage-windows-data'

function ResetIcon({ size = 9.5, className }: { size?: number; className?: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.75'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={className ? `usage-window-reset-ico ${className}` : 'usage-window-reset-ico'}
    >
      <path d='M13.5 8a5.5 5.5 0 1 1-1.4-3.65' />
      <path d='M13.5 2.75v2.9h-2.9' />
    </svg>
  )
}

function WindowResetRow({
  resetsAt,
  now,
  tone,
  layout,
}: {
  resetsAt: number
  now: number
  tone: 'ok' | 'warn' | 'muted'
  layout: 'tip' | 'pop'
}) {
  const reset = formatResetCountdown(resetsAt, now)
  const exact = exactResetLabel(resetsAt)
  const toneClass = reset.overdue ? 'muted' : tone
  if (layout === 'pop') {
    return (
      <div className='usage-window-pop-win-time'>
        <span className={`usage-window-pop-cd ${toneClass}`}>
          <ResetIcon size={10} />
          <span>{reset.verbose}</span>
        </span>
        <time dateTime={new Date(resetsAt).toISOString()} className='usage-window-pop-at'>
          {t('预计 {time}', { time: exact })}
        </time>
      </div>
    )
  }
  return (
    <div className='usage-window-tip-reset'>
      <span className={`usage-window-tip-cd ${toneClass}`}>
        <ResetIcon size={10} />
        <span>{reset.verbose}</span>
      </span>
      <span className='usage-window-tip-at'>{t('预计 {time}', { time: exact })}</span>
    </div>
  )
}

function effectiveWindowResetAt(row: UsageWindowReading, referenceNow: number): number | null {
  if (row.constrainedByModel && isLongWindowCode(row.windowCode)) return null
  if (row.constrainedByModel && isShortWindowCode(row.windowCode)) return row.modelResetsAt
  return hasActiveWindowCountdown(row, referenceNow) ? row.resetsAt : null
}

function WindowTooltipBody({
  row,
  models,
  now,
  referenceNow,
}: {
  row: UsageWindowReading
  models: ModelQuotaReading[]
  now: number
  referenceNow: number
}) {
  const value = row.percentText || row.view
  const isFull = row.unlimited || (row.percent !== null && row.percent >= 100)
  const ownResetAt = hasActiveWindowCountdown(row, referenceNow) ? row.resetsAt : null
  const isConstrainedLong = row.constrainedByModel && isLongWindowCode(row.windowCode)
  const isConstrainedShort = row.constrainedByModel && isShortWindowCode(row.windowCode)
  const lowModels = isConstrainedShort && row.group
    ? models.filter(model => model.group === row.group && model.percent !== null && model.percent < 20)
    : []
  return (
    <div className='usage-window-tip-card'>
      <div className='usage-window-tip-head'>
        <span className='usage-window-tip-title'>{row.label}</span>
        <span className={`usage-window-tip-val ${row.tone}`}>{value}</span>
      </div>
      {isConstrainedLong ? (
        <>
          <div className='usage-window-tip-muted'>
            {t('上游汇总返回 {value}，但该组所有模型当前受限', { value })}
          </div>
          {row.modelResetsAt !== null ? <WindowResetRow resetsAt={row.modelResetsAt} now={now} tone='warn' layout='tip' /> : null}
          {ownResetAt !== null ? (
            <div className='usage-window-tip-muted'>
              {formatResetCountdown(ownResetAt, now).verbose} · {t('预计 {time}', { time: exactResetLabel(ownResetAt) })}
            </div>
          ) : null}
        </>
      ) : isConstrainedShort ? (
        <>
          {row.modelResetsAt !== null ? (
            <>
              <WindowResetRow resetsAt={row.modelResetsAt} now={now} tone={row.tone} layout='tip' />
              <div className='usage-window-tip-muted'>{t('受模型配额限制')}</div>
              {row.modelResetsAt <= now ? (
                <div className='usage-window-tip-muted'>{t('可刷新余额查看最新额度')}</div>
              ) : null}
            </>
          ) : (
            <div className='usage-window-tip-muted'>{t('受模型配额限制，未返回重置时间')}</div>
          )}
          {lowModels.length ? (
            <div className='usage-window-tip-models'>
              {lowModels.map(model => (
                <div key={model.id} className='usage-window-tip-model-row'>
                  <span>{model.name}</span>
                  <span className='usage-window-tip-val warn'>{model.percentText || model.view}</span>
                </div>
              ))}
            </div>
          ) : null}
        </>
      ) : ownResetAt !== null ? (
        <>
          <WindowResetRow resetsAt={ownResetAt} now={now} tone={row.tone} layout='tip' />
          {ownResetAt <= now ? (
            <div className='usage-window-tip-muted'>{t('可刷新余额查看最新额度')}</div>
          ) : null}
        </>
      ) : row.expiresAt !== null ? (
        <div className='usage-window-tip-muted'>{t('到期 {date}', { date: formatTime(row.expiresAt) })}</div>
      ) : isFull ? (
        <div className='usage-window-tip-muted'>{t('当前满额，无需等待恢复')}</div>
      ) : row.aside ? (
        <div className='usage-window-tip-muted'>{t('仅供展示，不参与路由')}</div>
      ) : (
        <div className='usage-window-tip-muted'>{t('未返回重置时间')}</div>
      )}
    </div>
  )
}

function AllWindowsTooltipBoard({
  groups,
  models,
  now,
  referenceNow,
}: {
  groups: WindowGroup[]
  models: ModelQuotaReading[]
  now: number
  referenceNow: number
}) {
  const lowModels = models.filter(model => model.percent !== null && model.percent < 20)
  return (
    <div className='usage-window-board'>
      <div className='usage-window-board-title'>{t('各窗口恢复时间')}</div>
      <div className='usage-window-board-groups'>
        {groups.map(group => (
          <div key={group.id} className='usage-window-board-group'>
            {group.name ? <div className='usage-window-board-gname'>{group.name}</div> : null}
            {group.rows.map(row => {
              const value = row.percentText || row.view
              const isFull = row.unlimited || (row.percent !== null && row.percent >= 100)
              const isConstrainedLong = row.constrainedByModel && isLongWindowCode(row.windowCode)
              const effectiveResetAt = effectiveWindowResetAt(row, referenceNow)
              const reset = effectiveResetAt !== null ? formatResetCountdown(effectiveResetAt, now) : null
              const exact = reset && effectiveResetAt !== null ? exactResetLabel(effectiveResetAt) : ''
              return (
                <div key={row.id} className='usage-window-board-row'>
                  <span className='usage-window-board-win'>{row.window}</span>
                  <span className={`usage-window-board-val ${row.tone}`}>{value}</span>
                  <span className={`usage-window-board-cd ${!reset ? 'muted' : reset.overdue ? 'muted' : row.tone}`}>
                    {reset ? reset.short : isConstrainedLong ? t('受限') : isFull ? t('满额') : '—'}
                  </span>
                  <span className='usage-window-board-at'>{exact || '—'}</span>
                </div>
              )
            })}
          </div>
        ))}
        {lowModels.length ? (
          <div className='usage-window-board-models'>
            <div className='usage-window-board-gname'>{t('受限模型')}</div>
            {lowModels.map(model => {
              const reset = model.resetsAt !== null ? formatResetCountdown(model.resetsAt, now) : null
              const exact = model.resetsAt !== null ? exactResetLabel(model.resetsAt) : ''
              return (
                <div key={model.id} className='usage-window-board-model-row'>
                  <span className='usage-window-board-mname' title={model.name}>{model.name}</span>
                  <span className={`usage-window-board-val ${model.tone}`}>{model.percentText || model.view}</span>
                  <span className={`usage-window-board-cd ${!reset ? 'muted' : reset.overdue ? 'muted' : model.tone}`}>
                    {reset ? reset.short : '—'}
                  </span>
                  <span className='usage-window-board-at'>{exact || '—'}</span>
                </div>
              )
            })}
          </div>
        ) : null}
      </div>
    </div>
  )
}

function WindowReading({
  row,
  models,
  now,
  referenceNow,
  showCaret,
}: {
  row: UsageWindowReading
  models: ModelQuotaReading[]
  now: number
  referenceNow: number
  showCaret?: boolean
}) {
  const value = row.percentText || row.view
  const remaining = row.percent === null ? row.view : t('剩余 {percent}%', { percent: numberText(row.percent) })
  const effectiveResetAt = effectiveWindowResetAt(row, referenceNow)
  const reset = effectiveResetAt !== null ? formatResetCountdown(effectiveResetAt, now) : null
  const isZero = isExhaustedRow(row)
  const cdTone = reset?.overdue ? 'muted' : row.tone

  return (
    <Tooltip>
      <TooltipTrigger
        render={<span className={`usage-window-item usage-window-hoverable ${row.tone}`} />}
      >
        <span className='usage-window-line'>
          <span className='usage-window-label'>{row.window}</span>
          <span className='usage-window-reading'>
            <span className='usage-window-value'>{value}</span>
            {reset ? (
              <span className={`usage-window-reset-inline ${cdTone}${isZero && !reset.overdue ? ' is-zero' : ''}`}>
                <span className='usage-window-sep' aria-hidden='true'>·</span>
                <span className='usage-window-reset-text'>{reset.inline}</span>
              </span>
            ) : null}
            {showCaret ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
          </span>
        </span>
        {row.percent !== null && !row.unlimited ? (
          <Meter value={row.percent} variant={row.tone === 'warn' ? 'warning' : row.tone === 'muted' ? 'muted' : 'success'}
            className='mt-[4px]' trackClassName='h-[3px]'
            indicatorClassName={row.tone === 'muted' ? 'opacity-45' : row.tone === 'ok' ? 'opacity-85' : undefined}
            aria-label={`${row.label} · ${remaining}${reset ? ` · ${reset.inline}` : ''}`} />
        ) : null}
      </TooltipTrigger>
      <TooltipContent variant='plain' side='top' sideOffset={6} className='p-2'>
        <WindowTooltipBody row={row} models={models} now={now} referenceNow={referenceNow} />
      </TooltipContent>
    </Tooltip>
  )
}

function ModelQuotaCard({ row, now }: { row: ModelQuotaReading; now: number }) {
  const value = row.percentText || row.view
  const remaining = row.percent === null ? row.view : t('剩余 {percent}%', { percent: numberText(row.percent) })
  const isFull = row.percent !== null && row.percent >= 100
  const reset = row.resetsAt !== null && !isFull ? formatResetCountdown(row.resetsAt, now) : null
  const exact = row.resetsAt !== null && !isFull ? exactResetLabel(row.resetsAt) : ''
  const subMeta = [row.window, exact].filter(Boolean).join(' · ')
  return (
    <div className='usage-window-model-card'>
      <div className='usage-window-model-head'>
        <span className='usage-window-model-name' title={`${row.name} (${row.id})`}>{row.name}</span>
        <span className='usage-window-model-right'>
          <span className={`usage-window-model-val ${row.tone}`}>{value}</span>
          {reset && row.resetsAt !== null ? (
            <time dateTime={new Date(row.resetsAt).toISOString()} className={`usage-window-model-reset-inline${!reset.overdue && row.tone === 'warn' ? ' warn' : ''}`}>
              <span className='usage-window-sep' aria-hidden='true'>·</span>
              <span>{reset.inline}</span>
            </time>
          ) : null}
        </span>
      </div>
      <div className='usage-window-model-sub'>
        <span className='usage-window-model-id' title={row.id}>{row.id}</span>
        {subMeta ? <span className='usage-window-model-win'>{subMeta}</span> : null}
      </div>
      {row.percent !== null ? (
        <Meter value={row.percent} variant={row.tone === 'warn' ? 'warning' : 'success'}
          className='mt-1.5' trackClassName='h-[3.5px]' indicatorClassName={row.tone === 'ok' ? 'opacity-85' : undefined}
          aria-label={`${row.name} · ${remaining}${reset ? ` · ${reset.inline}` : ''}`} />
      ) : null}
    </div>
  )
}

function groupTitleFor(groupName: string, models: ModelQuotaReading[]): string | undefined {
  if (!groupName || !models.length) return undefined
  const matched = models.filter(model => model.group === groupName)
  if (!matched.length) return undefined
  const list = matched.map(model => `${model.name} ${model.percentText || model.view}`).join('\n')
  return `${t('{group}（{count} 个模型）', { group: groupName, count: matched.length })}\n${list}`
}

export function UsageWindowsCell({ entry, rows, updatedAt, now: nowProp, creditDetail, topBadge, feedback, children }: {
  entry: UsageEntry
  rows: UsageWindowReading[]
  updatedAt: number
  now?: number
  creditDetail?: React.ReactNode
  topBadge?: React.ReactNode
  feedback?: UsageFeedbackState
  children?: React.ReactNode
}) {
  const [detailTab, setDetailTab] = React.useState<'models' | 'windows'>('models')
  const [popOpen, setPopOpen] = React.useState(false)
  const headToggleGuard = React.useRef(false)
  const now = nowProp ?? Date.now()
  const referenceNow = updatedAt > 0 ? updatedAt : now
  const data = entry && typeof entry === 'object' ? entry : {}
  const subscription = data.subscription && typeof data.subscription === 'object'
    ? data.subscription as Record<string, unknown> : {}
  const planName = typeof subscription.planName === 'string' ? subscription.planName.trim() : ''
  const models = React.useMemo(() => usageModelQuotas(entry), [entry])
  // 同名多笔的附加读数折成一行、无分组主读数超过 4 条的收进弹层：主框只画剩下的行，顺序不变
  const split = splitUsageRows(rows)
  const visible = rows.filter(row => !split.hiddenIds.has(row.id))
  const groups = groupWindows(visible)
  const grouped = visible.some(row => row.group)
  const activeTab = models.length > 0 ? detailTab : 'windows'
  const warnings = usageWarningsOf(data)
  const supplementary = supplementaryReadings(data, rows)
  const measured = rows.filter(row => !row.aside && !row.unlimited)
  const low = measured.some(row => row.percent !== null ? row.percent < 20 : row.remaining !== null && row.remaining <= 0)
    || models.some(model => model.percent !== null && model.percent < 20)
  const unknown = measured.some(row => row.percent === null && row.remaining === null) || warnings.length > 0
  const informational = measured.length === 0 && rows.every(row => !row.unlimited)
  const status = informational ? t('额度详情') : low ? t('部分窗口偏低') : unknown ? t('部分读数未知') : t('额度充足')
  const tone = low ? 'warn' : unknown || informational ? 'muted' : 'ok'
  const topReset = low ? pickTopResetSummary(rows, models, now) : null
  const topResetText = (() => {
    if (!topReset) return ''
    const diff = topReset.resetsAt - now
    if (diff < 60_000) return t('即将恢复')
    const duration = compactDurationText(diff)
    return topReset.multiple
      ? t('最快 {time}后恢复', { time: duration })
      : t('{time}后恢复', { time: duration })
  })()
  const hasAnyReset = rows.some(row => row.resetsAt !== null || row.modelResetsAt !== null)
    || models.some(model => model.percent !== null && model.percent < 20)
  const updateTitle = updatedAt ? t('上次成功查询：{time}', { time: formatTime(updatedAt) }) : ''
  const maxCols = grouped ? Math.min(2, groups.length) : 1
  const multiCol = grouped && groups.length >= 2
  // 弹层新版式（总额块 + 到期时间轴）只给带附加读数的账号 —— Magpie 插件那一类；其它账号维持原样
  const detailSections = split.supplement.length > 0
  const detailGroups = groupWindows(split.primary)
  const detailTitle = models.length > 0 ? t('模型与窗口额度') : detailSections ? t('额度明细') : t('窗口额度与时间')
  const detailHero = detailSections && split.primary.length === 1 && !split.grouped
  // 总额块已经把余额写在大字上，补充读数里那句同样的余额不再重复一遍
  const supplementaryLines = detailHero
    ? supplementary.filter(line => line !== String(data.balanceView ?? '').trim())
    : supplementary

  const alertStatusNode = topReset ? (
    <Tooltip>
      <TooltipTrigger
        render={
          <span className='usage-window-status warn usage-window-top-reset'>
            <BadgeDot />
            <ResetIcon size={9.5} />
            <span>{topResetText}</span>
          </span>
        }
      />
      <TooltipContent variant='plain' side='top' sideOffset={6} className='p-2.5'>
        <AllWindowsTooltipBoard groups={groups} models={models} now={now} referenceNow={referenceNow} />
      </TooltipContent>
    </Tooltip>
  ) : (low || unknown) ? (
    hasAnyReset ? (
      <Tooltip>
        <TooltipTrigger
          render={
            <span className={`usage-window-status ${tone}`}>
              <BadgeDot />
              <span>{status}</span>
            </span>
          }
        />
        <TooltipContent variant='plain' side='top' sideOffset={6} className='p-2.5'>
          <AllWindowsTooltipBoard groups={groups} models={models} now={now} referenceNow={referenceNow} />
        </TooltipContent>
      </Tooltip>
    ) : (
      <span className={`usage-window-status ${tone}`} title={status}>
        <BadgeDot /><span>{status}</span>
      </span>
    )
  ) : null

  const isRunning = feedback?.phase === 'running' || feedback?.phase === 'starting'
  const isQueued = feedback?.phase === 'queued'

  const liveStatusNode = (() => {
    if (!feedback) return null
    if (isRunning) {
      return (
        <span className='uq-win-foot-status is-running' role='status'>
          <Spinner className='size-2.5' />
          <span>
            {feedback.phase === 'starting'
              ? t('启动中…')
              : t('查询中 {sec}s', { sec: feedback.elapsedSeconds.toFixed(1) })}
          </span>
        </span>
      )
    }
    if (isQueued) {
      return (
        <span className='uq-win-foot-status is-queued' role='status'>
          <ClockSmallIcon size={10} />
          <span>
            {feedback.queuePosition
              ? t('排队 · 前{n}', { n: feedback.queuePosition })
              : t('排队中')}
          </span>
        </span>
      )
    }
    if (feedback.configChanged) {
      return <span className='uq-win-foot-status is-warn'>{t('配置已变')}</span>
    }
    if (feedback.cancelled) {
      return <span className='uq-win-foot-status'>{t('已取消')}</span>
    }
    if (feedback.flashOk && feedback.settlement?.outcome === 'updated') {
      return (
        <span className='uq-win-foot-status is-just-ok' role='status'>
          <CheckCircleSmallIcon size={10.5} />
          <span>{t('刚刚更新')}</span>
        </span>
      )
    }
    if (feedback.flashOk && feedback.settlement?.outcome === 'unchanged') {
      return (
        <span className='uq-win-foot-status is-just-ok' role='status'>
          <CheckCircleSmallIcon size={10.5} />
          <span>{t('已核对 · 未变')}</span>
        </span>
      )
    }
    return null
  })()

  const showHead = Boolean(planName || topBadge || liveStatusNode || alertStatusNode || models.length > 0)
  const triggerTitle = [detailTitle, updateTitle].filter(Boolean).join('\n')

  return (
    <TooltipProvider delay={150}>
      <span className='usage-cell usage-window-cell'>
        <span className={cn('usage-window-quota', multiCol && 'is-multi-col')}>
          <div className={cn(
            'usage-window-card',
            popOpen && 'is-open',
            isRunning && 'is-running',
            isQueued && 'is-queued',
            feedback?.hasFailure && 'is-failed',
            feedback?.flashOk && 'is-flash-ok',
            feedback?.flashErr && 'is-flash-err',
          )}>
            <Popover open={popOpen} onOpenChange={setPopOpen}>
              {showHead ? (
                <div
                  className='usage-window-top'
                  title={triggerTitle}
                  onPointerDown={event => {
                    if ((event.target as Element | null)?.closest?.('button, a')) return
                    headToggleGuard.current = popOpen
                  }}
                  onClick={event => {
                    if ((event.target as Element | null)?.closest?.('button, a')) return
                    const wasOpen = headToggleGuard.current
                    headToggleGuard.current = false
                    setPopOpen(!wasOpen)
                  }}
                >
                  <div className='usage-window-top-badges'>
                    {planName ? <Badge variant={isFreePlan(planName) ? 'secondary' : 'brand'} shape='tag'
                      className='usage-window-plan' title={planName}>{planBadgeLabel(planName)}</Badge> : null}
                    {topBadge}
                  </div>
                  <span className='usage-window-top-right'>
                    {liveStatusNode ?? alertStatusNode}
                    {!liveStatusNode && models.length > 0 ? (
                      <span className='usage-window-model-count'>{t('{count} 模型', { count: models.length })}</span>
                    ) : null}
                    <span className='uq-pill-caret' aria-hidden='true'>▾</span>
                  </span>
                </div>
              ) : null}
              <PopoverTrigger
                render={
                  <button
                    type='button'
                    className='usage-window-trigger'
                    title={triggerTitle}
                    aria-label={detailTitle}
                  />
                }
              >
                <span
                  className={`usage-window-grid${grouped ? ' grouped' : ' ungrouped'}${grouped && groups.length > 2 ? ' has-overflow-row' : ''}`}
                  style={{ '--quota-columns': maxCols } as React.CSSProperties}
                >
                  {grouped ? (
                    groups.map((group, idx) => {
                      const title = groupTitleFor(group.name, models)
                      const spanFull = groups.length > 2 && groups.length % 2 === 1 && idx === groups.length - 1
                      return (
                        <span className={`usage-window-group${spanFull ? ' is-span-full' : ''}`} key={group.id}>
                          {group.name ? (
                            <span className='usage-window-group-name' title={title || group.name}>
                              <span>{group.name}</span>
                              {!showHead && idx === groups.length - 1 ? <span className='uq-pill-caret' aria-hidden='true'>▾</span> : null}
                            </span>
                          ) : null}
                          <span className='usage-window-rows'>
                            {group.rows.map((row, rowIdx) => (
                              <WindowReading
                                key={row.id}
                                row={row}
                                models={models}
                                now={now}
                                referenceNow={referenceNow}
                                showCaret={!showHead && !group.name && idx === groups.length - 1 && rowIdx === 0}
                              />
                            ))}
                          </span>
                        </span>
                      )
                    })
                  ) : (
                    <span className='usage-window-group'>
                      <span className='usage-window-rows'>
                        {visible.map((row, rowIdx) => (
                          <WindowReading
                            key={row.id}
                            row={row}
                            models={models}
                            now={now}
                            referenceNow={referenceNow}
                            showCaret={!showHead && rowIdx === 0}
                          />
                        ))}
                        {split.hiddenPrimary.length ? <UsageMoreWindows rows={split.hiddenPrimary} now={now} referenceNow={referenceNow} /> : null}
                      </span>
                    </span>
                  )}
                </span>
              </PopoverTrigger>
              <PopoverContent align='center' sideOffset={6}
                className={cn('usage-window-pop', models.length > 0 && 'usage-window-pop-wide', detailSections && 'usage-window-pop-sections')}>
                <PopoverHeader className={cn(detailSections && planName && 'usage-pop-head')}>
                  <PopoverTitle>{detailTitle}</PopoverTitle>
                  {detailSections && planName ? (
                    <Badge variant={isFreePlan(planName) ? 'secondary' : 'brand'} shape='tag'
                      className='usage-window-plan' title={planName}>{planBadgeLabel(planName)}</Badge>
                  ) : null}
                </PopoverHeader>
                <div className='usage-window-pop-body'>
                  {models.length > 0 ? (
                    <div className='usage-window-pop-tabs'>
                      <SegmentedControl
                        aria-label={t('额度详情视图')}
                        value={activeTab}
                        onValueChange={setDetailTab}
                        options={[
                          { value: 'models', label: t('模型配额'), count: models.length },
                          { value: 'windows', label: t('分组窗口'), count: rows.length },
                        ]}
                      />
                    </div>
                  ) : null}
                  {activeTab === 'models' ? (
                    <div className='usage-window-model-grid'>
                      {models.map(model => <ModelQuotaCard key={model.id} row={model} now={now} />)}
                    </div>
                  ) : detailSections ? (
                    <>
                      {detailHero ? (
                        <UsageHeroReading row={split.primary[0]} statusLabel={status} statusTone={tone} now={now} />
                      ) : detailGroups.map(group => (
                        <React.Fragment key={group.id}>
                          {group.name ? <div className='usage-pop-group'>{group.name}</div> : null}
                          {group.rows.map(row => <UsagePopRow key={row.id} row={row} now={now} referenceNow={referenceNow} />)}
                        </React.Fragment>
                      ))}
                      {detailHero && split.inlineSupplement.length ? <div className='usage-pop-divider' /> : null}
                      {split.inlineSupplement.map(row => <UsagePopRow key={row.id} row={row} now={now} referenceNow={referenceNow} />)}
                      {split.folds.map(fold => <UsageFoldSection key={fold.name} fold={fold} split={split} now={now} />)}
                    </>
                  ) : (
                    rows.map(row => {
                      const isFull = row.unlimited || (row.percent !== null && row.percent >= 100)
                      const value = row.percentText || row.view
                      const isConstrainedShort = row.constrainedByModel && isShortWindowCode(row.windowCode)
                      const isConstrainedLong = row.constrainedByModel && isLongWindowCode(row.windowCode)
                      const effectiveResetAt = effectiveWindowResetAt(row, referenceNow)
                      const inlineReset = effectiveResetAt !== null ? formatResetCountdown(effectiveResetAt, now) : null
                      return (
                        <div className='usage-window-reset' key={row.id}>
                          <div className='usage-window-reset-head'>
                            <span title={row.label}>{row.label}</span>
                            <span className='usage-window-reset-cluster'>
                              <span className={`usage-window-reset-value ${row.tone}`}>{value}</span>
                              {inlineReset ? (
                                <span className={`usage-window-pop-reset-short${!inlineReset.overdue && row.tone === 'warn' ? ' warn' : ''}`}>
                                  <span className='usage-window-sep' aria-hidden='true'>·</span>
                                  <span>{inlineReset.inline}</span>
                                </span>
                              ) : null}
                            </span>
                          </div>
                          {isConstrainedShort ? (
                            row.modelResetsAt !== null ? (
                              <>
                                <WindowResetRow resetsAt={row.modelResetsAt} now={now} tone={row.tone} layout='pop' />
                                <span className='usage-window-reset-unknown'>{t('受模型配额限制')}</span>
                              </>
                            ) : (
                              <span className='usage-window-reset-unknown'>{t('受模型配额限制，未返回重置时间')}</span>
                            )
                          ) : (
                            <>
                              {hasActiveWindowCountdown(row, referenceNow) && row.resetsAt !== null ? (
                                <WindowResetRow resetsAt={row.resetsAt} now={now} tone={row.tone} layout='pop' />
                              ) : !isConstrainedLong && row.expiresAt === null ? (
                                <span className='usage-window-reset-unknown'>
                                  {isFull ? t('当前满额，无需等待恢复') : t('未返回重置时间')}
                                </span>
                              ) : null}
                              {isConstrainedLong ? (
                                <span className='usage-window-reset-unknown'>
                                  {t('上游汇总返回 {value}，但该组所有模型当前受限', { value })}
                                </span>
                              ) : null}
                            </>
                          )}
                          {row.expiresAt !== null ? <time dateTime={new Date(row.expiresAt).toISOString()}>
                            {t('到期 {date}', { date: formatTime(row.expiresAt) })}
                          </time> : null}
                        </div>
                      )
                    })
                  )}
                  {supplementaryLines.length ? <div className='usage-window-supplementary'>
                    {supplementaryLines.map(line => <p key={line}>{line}</p>)}
                  </div> : null}
                  {warnings.map(line => <p className='usage-window-warning' key={line}>{t(line)}</p>)}
                  <PopoverDescription className='usage-window-explanation'>
                    {t('各窗口独立限制请求，不相加为总余额。')}
                  </PopoverDescription>
                  {updatedAt ? (
                    <div className='usage-window-pop-updated'>
                      {t('上次成功查询：{time}', { time: formatTime(updatedAt) })}
                    </div>
                  ) : null}
                </div>
              </PopoverContent>
            </Popover>
            {feedback?.hasFailure ? (
              <UsageFailurePopover feedback={feedback} variant='window-foot' hasReading />
            ) : null}
            {isRunning ? (
              <div className='uq-shimmer-track' aria-hidden='true'>
                <div className='uq-shimmer-bar' />
              </div>
            ) : null}
          </div>
          {split.folds.map(fold => <UsageFoldLine key={fold.name} fold={fold} split={split} now={now} />)}
          {creditDetail || children ? (
            <span className='usage-window-extras'>
              {creditDetail ? <span className='usage-window-credit'>{creditDetail}</span> : null}
              {children}
            </span>
          ) : null}
        </span>
      </span>
    </TooltipProvider>
  )
}
