import { useEffect } from 'react'
import type { Account, AccountQueryGroup, DailyBurnSummary, UsageRow } from '../core/api'
import { providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import {
  formatGroupQuota,
  parseMobileQuota,
  type MobileWindowItem,
  type QuotaTone,
} from '../core/usage-model'
import {
  cancelAccountUsage,
  cancelAllUsageQueries,
  computeBatchMetrics,
  dismissUsageBatch,
  failedBatchAccountIds,
  queryBatchUsage,
  querySingleAccountUsage,
  queuePositionOf,
  type MobileUsageBatch,
} from '../core/usage-controller'
import { store } from '../core/store'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { usageTaskPending, type UsageQueryTask } from '../../../ui-shared/usage-query-task'

const AUTO_DISMISS_OK_MS = 2_600
const AUTO_DISMISS_CANCEL_MS = 1_500

/* ─── 批量查询吸顶进度条 ─────────────────────────────────── */

export function BatchQuotaBanner({
  batch,
  tasks,
  rows,
  onlyFailedActive,
  onToggleOnlyFailed,
}: {
  batch: MobileUsageBatch | null
  tasks: Record<string, UsageQueryTask>
  rows: Record<string, UsageRow>
  onlyFailedActive: boolean
  onToggleOnlyFailed: () => void
}) {
  const metrics = computeBatchMetrics(batch, tasks, rows)

  useEffect(() => {
    if (!batch || batch.dismissed || !metrics || metrics.active || metrics.failed > 0) return
    const delay = metrics.succeeded > 0 ? AUTO_DISMISS_OK_MS : AUTO_DISMISS_CANCEL_MS
    const timer = window.setTimeout(() => dismissUsageBatch(), delay)
    return () => window.clearTimeout(timer)
  }, [batch, metrics])

  if (!batch || batch.dismissed || !metrics) return null

  const isDone = !metrics.active
  const hasFailed = metrics.failed > 0
  const fillClass = isDone ? (hasFailed ? 'is-warn' : 'is-ok') : ''
  const numClass = isDone ? (hasFailed ? 'is-warn' : 'is-ok') : ''

  return (
    <div className='fc-batch-quota' role='status' aria-live='polite'>
      <div className='fc-batch-quota-top'>
        <div className='fc-batch-quota-info'>
          {metrics.active ? (
            <GlyphIcon name='refresh' size={14} className='fc-spin' />
          ) : hasFailed ? (
            <GlyphIcon name='alert' size={14} />
          ) : (
            <GlyphIcon name='check' size={14} />
          )}
          <span className='fc-batch-quota-scope'>
            {metrics.active
              ? t('正在查额度 · {scope}', { scope: batch.scopeLabel })
              : hasFailed
                ? t('额度查询完成 · {scope}', { scope: batch.scopeLabel })
                : t('已更新 {n} 个账号额度', { n: metrics.succeeded })}
          </span>
          <span className={`fc-batch-quota-num ${numClass}`}>
            {metrics.done}/{metrics.total}
          </span>
        </div>

        <div className='fc-batch-quota-actions'>
          {metrics.active ? (
            <button
              type='button'
              className='fc-batch-pill-btn is-danger'
              onClick={() => void cancelAllUsageQueries()}
            >
              {t('取消')}
            </button>
          ) : hasFailed ? (
            <>
              <button
                type='button'
                className={`fc-batch-pill-btn ${onlyFailedActive ? 'is-primary' : ''}`}
                onClick={onToggleOnlyFailed}
              >
                {onlyFailedActive ? t('看全部') : t('失败 {n}', { n: metrics.failed })}
              </button>
              <button
                type='button'
                className='fc-batch-pill-btn is-primary'
                onClick={() => {
                  const ids = failedBatchAccountIds()
                  if (ids.length) void queryBatchUsage(ids, t('失败重试'))
                }}
              >
                {t('重试')}
              </button>
              <button
                type='button'
                className='fc-batch-pill-btn is-icon'
                aria-label={t('关闭')}
                onClick={dismissUsageBatch}
              >
                <GlyphIcon name='close' size={13} />
              </button>
            </>
          ) : (
            <button
              type='button'
              className='fc-batch-pill-btn is-icon'
              aria-label={t('关闭')}
              onClick={dismissUsageBatch}
            >
              <GlyphIcon name='close' size={13} />
            </button>
          )}
        </div>
      </div>

      <div className='fc-batch-track'>
        <div
          className={`fc-batch-fill ${fillClass}`}
          style={{ width: `${Math.max(metrics.active ? 8 : 0, metrics.percent)}%` }}
        />
      </div>

      {metrics.active && (metrics.queued > 0 || metrics.failed > 0) ? (
        <div className='fc-batch-sub'>
          <span>
            {[
              metrics.running > 0 ? t('查询中 {n}', { n: metrics.running }) : '',
              metrics.queued > 0 ? t('排队 {n}', { n: metrics.queued }) : '',
              metrics.failed > 0 ? t('失败 {n}', { n: metrics.failed }) : '',
            ].filter(Boolean).join(' · ')}
          </span>
        </div>
      ) : null}
    </div>
  )
}

/* ─── 提供商分组头（折叠 + 组余额汇总 + 单组刷新） ────────── */

export function GroupQuotaHeader({
  provider,
  label,
  group,
  shownCount,
  matchedCount,
  hasMore,
  isCollapsed,
  queryableIds,
  busyCount,
  onToggle,
}: {
  provider: string
  label?: string
  group?: AccountQueryGroup
  shownCount: number
  matchedCount: number
  hasMore: boolean
  isCollapsed: boolean
  queryableIds: string[]
  busyCount: number
  onToggle: () => void
}) {
  const displayName = providerDisplayName(provider, label)
  const quota = group ? formatGroupQuota(group) : null
  const isBusy = busyCount > 0

  return (
    <div className='fc-group-card'>
      <div className='fc-group-main-row'>
        <button
          type='button'
          className='fc-group-toggle-btn'
          aria-expanded={!isCollapsed}
          onClick={onToggle}
        >
          <GlyphIcon name={isCollapsed ? 'chevron-right' : 'chevron-down'} size={15} />
          <ProviderAvatar provider={provider} size={22} />
          <span className='fc-group-name'>{displayName}</span>
          <span className='fc-group-count'>
            {!isCollapsed && hasMore && matchedCount > shownCount
              ? `${shownCount}/${matchedCount}`
              : t('{n} 个', { n: matchedCount })}
          </span>
        </button>

        {queryableIds.length > 0 ? (
          <button
            type='button'
            className={`fc-group-refresh-btn ${isBusy ? 'is-busy' : ''}`}
            disabled={isBusy}
            title={isBusy ? t('正在查询本组额度…') : t('查询「{name}」本组额度', { name: displayName })}
            aria-label={t('查询「{name}」本组额度', { name: displayName })}
            onClick={e => {
              e.stopPropagation()
              void queryBatchUsage(queryableIds, displayName)
            }}
          >
            <GlyphIcon name='refresh' size={14} className={isBusy ? 'fc-spin' : undefined} />
          </button>
        ) : null}
      </div>

      {quota ? (
        <div className='fc-group-quota-row' onClick={onToggle} role='button' tabIndex={-1}>
          <span>{quota.primaryLabel}</span>
          {quota.ratioItems.length > 0 ? (
            quota.ratioItems.map((item, idx) => (
              <span key={`${item.label}-${idx}`} style={{ display: 'inline-flex', alignItems: 'center', gap: 3 }}>
                {idx > 0 ? <span style={{ opacity: 0.45 }}>·</span> : null}
                {item.label ? <span>{item.label}</span> : null}
                <span className={`fc-group-quota-val tone-${item.tone}`}>{item.value}</span>
              </span>
            ))
          ) : (
            <span className={`fc-group-quota-val tone-${quota.tone}`}>{quota.primaryValue}</span>
          )}
          {quota.note ? <span style={{ opacity: 0.7 }}>{quota.note}</span> : null}
          {quota.expiryBadge ? (
            <span className='fc-group-quota-pill tone-warning'>{quota.expiryBadge}</span>
          ) : null}
          {quota.burnText ? (
            <span className='fc-group-quota-pill'>{quota.burnText}</span>
          ) : null}
          {quota.failedCount > 0 ? (
            <span className='fc-group-quota-pill tone-danger'>
              {t('失败 {n}', { n: quota.failedCount })}
            </span>
          ) : null}
          {quota.verificationCount > 0 ? (
            <span className='fc-group-quota-pill tone-warning'>
              {t('待验证 {n}', { n: quota.verificationCount })}
            </span>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/* ─── 账号卡片内嵌额度块 ─────────────────────────────────── */

function MeterBar({ percent, tone, large = false }: { percent: number; tone: QuotaTone; large?: boolean }) {
  const clamped = Math.max(0, Math.min(100, percent))
  return (
    <div className={`fc-quota-meter ${large ? 'is-lg' : ''}`}>
      <div className={`fc-quota-meter-fill tone-${tone}`} style={{ width: `${clamped}%` }} />
    </div>
  )
}

function WindowRowCompact({ row }: { row: MobileWindowItem }) {
  const cdClass = row.resetOverdue ? '' : row.tone === 'danger' ? 'is-danger' : row.tone === 'warning' ? 'is-warn' : ''
  return (
    <div className='fc-quota-wrow'>
      <div className='fc-quota-wrow-top'>
        <span className='fc-quota-wrow-label'>{row.window}</span>
        <span className='fc-quota-wrow-reading'>
          <span className={`fc-quota-wrow-val tone-${row.tone}`}>{row.value}</span>
          {row.resetInline ? (
            <span className={`fc-quota-wrow-cd ${cdClass}`}>·{row.resetInline}</span>
          ) : null}
        </span>
      </div>
      {row.percent !== null && !row.unlimited ? (
        <MeterBar percent={row.percent} tone={row.tone} />
      ) : null}
    </div>
  )
}

export function AccountQuotaSection({
  account,
  row,
  task,
  allTasks,
  starting,
  dailyBurn,
  supportsUsage,
  now,
}: {
  account: Account
  row: UsageRow | undefined
  task: UsageQueryTask | undefined
  allTasks: Record<string, UsageQueryTask>
  starting: boolean
  dailyBurn: DailyBurnSummary | undefined
  supportsUsage: boolean
  now: number
}) {
  if (!supportsUsage && !row) return null

  const quota = parseMobileQuota(row, dailyBurn, now)
  const pending = usageTaskPending(task)
  const isRunning = starting || task?.status === 'running'
  const isQueued = !starting && task?.status === 'queued'
  const queuePos = isQueued ? queuePositionOf(account.id, allTasks) : null
  const elapsedSec = task?.status === 'running' && task.runningAt
    ? Math.max(0, (now - task.runningAt) / 1000)
    : 0
  const canQuery = supportsUsage && account.available !== false

  const liveStatusText = starting
    ? t('启动中…')
    : task?.status === 'running'
      ? (elapsedSec >= 0.5 ? t('查询中 {s}s', { s: elapsedSec.toFixed(1) }) : t('查询中…'))
      : isQueued
        ? (queuePos ? t('排队 #{n}', { n: queuePos }) : t('排队中'))
        : ''

  const handleActionClick = (e: React.MouseEvent) => {
    e.stopPropagation()
    if (pending) {
      void cancelAccountUsage(account.id)
    } else if (canQuery) {
      void querySingleAccountUsage(account.id)
    }
  }

  // 未查询过且不在查询中：紧凑单行入口，避免占空间
  if (!quota.hasReading && !quota.failure && !isRunning && !isQueued) {
    if (!canQuery) return null
    return (
      <div className='fc-quota-box is-compact'>
        <div className='fc-quota-inline-empty'>
          <span>{t('尚未查询额度')}</span>
          <button
            type='button'
            className='fc-batch-pill-btn is-primary'
            onClick={handleActionClick}
          >
            <GlyphIcon name='gauge' size={13} />
            <span>{t('查额度')}</span>
          </button>
        </div>
      </div>
    )
  }

  // 尚无任何历史读数但有失败 / 提示态 / 正在首次查询
  if (!quota.hasReading) {
    const errClass = quota.failure?.notice
      ? (quota.tone === 'warning' ? 'is-notice' : 'is-muted')
      : ''
    return (
      <div className='fc-quota-box is-compact'>
        {isRunning ? <div className='fc-quota-shimmer' aria-hidden='true' /> : null}
        {liveStatusText ? (
          <div className='fc-quota-inline-empty'>
            <span className='fc-quota-live'>
              <GlyphIcon name={isQueued ? 'clock' : 'refresh'} size={13} className={isRunning ? 'fc-spin' : undefined} />
              <span>{liveStatusText}</span>
            </span>
            {pending ? (
              <button type='button' className='fc-batch-pill-btn' onClick={handleActionClick}>
                {t('取消')}
              </button>
            ) : null}
          </div>
        ) : quota.failure ? (
          <div className={`fc-quota-err-strip ${errClass}`}>
            <span className='fc-quota-err-text'>
              {quota.failure.summary}
              {quota.failure.detail && quota.failure.detail !== quota.failure.summary
                ? ` · ${quota.failure.detail.split('\n')[0]}`
                : ''}
            </span>
            {canQuery ? (
              <button
                type='button'
                className='fc-batch-pill-btn'
                style={{ height: 22, padding: '0 8px', fontSize: 11 }}
                onClick={handleActionClick}
              >
                {t('重试')}
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    )
  }

  const grouped = quota.windowGroups.some(g => Boolean(g.name))
  const totalFlatWindows = quota.windowGroups.reduce((s, g) => s + g.rows.length, 0)
  const hasFooterLink = quota.models.length > 0 || quota.hiddenPrimaryCount > 0 || Boolean(quota.credits && quota.credits.active.length > 0)

  return (
    <div className='fc-quota-box'>
      {isRunning ? <div className='fc-quota-shimmer' aria-hidden='true' /> : null}

      {/* 分窗口形态 */}
      {quota.kind === 'windows' ? (
        <>
          <div className='fc-quota-head'>
            <div className='fc-quota-head-left'>
              {quota.planBadge ? (
                <span className={`fc-quota-plan ${quota.planIsFree ? 'is-free' : ''}`}>
                  {quota.planBadge}
                </span>
              ) : null}
              {liveStatusText ? (
                <span className='fc-quota-live'>
                  <GlyphIcon name={isQueued ? 'clock' : 'refresh'} size={12} className={isRunning ? 'fc-spin' : undefined} />
                  <span>{liveStatusText}</span>
                </span>
              ) : quota.topResetText ? (
                <span className='fc-quota-reset-tag'>
                  <GlyphIcon name='clock' size={12} />
                  <span>{quota.topResetText}</span>
                </span>
              ) : quota.headline && quota.headline.value ? (
                <span style={{ fontSize: 12.5, fontWeight: 700, fontVariantNumeric: 'tabular-nums' }}>
                  {quota.headline.value}{quota.headline.unit ? ` ${quota.headline.unit}` : ''}
                </span>
              ) : null}
            </div>
            <div className='fc-quota-head-right'>
              {quota.freshnessCompact && !liveStatusText ? (
                <span className='fc-quota-age'>{quota.freshnessCompact}</span>
              ) : null}
              {canQuery ? (
                <button
                  type='button'
                  className={`fc-quota-act-btn ${pending || isRunning ? 'is-running' : ''}`}
                  title={pending ? t('取消查询') : t('刷新额度')}
                  aria-label={pending ? t('取消查询') : t('刷新额度')}
                  onClick={handleActionClick}
                >
                  <GlyphIcon
                    name={pending ? 'stop' : 'refresh'}
                    size={13}
                    className={!pending && isRunning ? 'fc-spin' : undefined}
                  />
                </button>
              ) : null}
            </div>
          </div>

          {grouped ? (
            <div className={`fc-quota-wgroup-grid ${quota.windowGroups.length === 1 ? 'is-single' : ''}`}>
              {quota.windowGroups.map((group, idx) => {
                const spanFull = quota.windowGroups.length > 2
                  && quota.windowGroups.length % 2 === 1
                  && idx === quota.windowGroups.length - 1
                return (
                  <div key={group.id} className={`fc-quota-wgroup ${spanFull ? 'is-span-full' : ''}`}>
                    {group.name ? <div className='fc-quota-wgroup-name'>{group.name}</div> : null}
                    {group.rows.map(item => <WindowRowCompact key={item.id} row={item} />)}
                  </div>
                )
              })}
            </div>
          ) : (
            <div className={`fc-quota-wgrid ${totalFlatWindows <= 1 ? 'is-single' : ''}`}>
              {quota.windowGroups.flatMap(g => g.rows).map(item => (
                <WindowRowCompact key={item.id} row={item} />
              ))}
            </div>
          )}

          {quota.folds.map(fold => (
            <div key={fold.name} className={`fc-quota-fold-line ${fold.soon ? 'is-soon' : ''}`}>
              <GlyphIcon name='clock' size={12} />
              <span>
                {fold.name} · {t('{n} 笔', { n: fold.count })}
                {fold.earliestText ? ` · ${fold.earliestText}` : ''}
              </span>
            </div>
          ))}
        </>
      ) : (
        /* 余额 / 积分池 / 套餐形态 */
        <>
          <div className='fc-quota-bal-row'>
            <div className='fc-quota-bal-main'>
              {quota.planBadge ? (
                <span className={`fc-quota-plan ${quota.planIsFree ? 'is-free' : ''}`} style={{ marginRight: 2 }}>
                  {quota.planBadge}
                </span>
              ) : null}
              <span className={`fc-quota-bal-num tone-${quota.tone}`}>
                {quota.headline ? quota.headline.value : quota.summary}
              </span>
              {quota.headline?.unit ? (
                <span className='fc-quota-bal-unit'>{quota.headline.unit}</span>
              ) : null}
              {quota.headline?.total ? (
                <span className='fc-quota-bal-total'>/ {quota.headline.total}</span>
              ) : null}
            </div>

            <div className='fc-quota-head-right'>
              {liveStatusText ? (
                <span className='fc-quota-live'>
                  <GlyphIcon name={isQueued ? 'clock' : 'refresh'} size={12} className={isRunning ? 'fc-spin' : undefined} />
                  <span>{liveStatusText}</span>
                </span>
              ) : quota.freshnessCompact ? (
                <span className='fc-quota-age'>{quota.freshnessCompact}</span>
              ) : null}
              {canQuery ? (
                <button
                  type='button'
                  className={`fc-quota-act-btn ${pending || isRunning ? 'is-running' : ''}`}
                  title={pending ? t('取消查询') : t('刷新额度')}
                  aria-label={pending ? t('取消查询') : t('刷新额度')}
                  onClick={handleActionClick}
                >
                  <GlyphIcon
                    name={pending ? 'stop' : 'refresh'}
                    size={13}
                    className={!pending && isRunning ? 'fc-spin' : undefined}
                  />
                </button>
              ) : null}
            </div>
          </div>

          {quota.headline?.percent !== null && quota.headline?.percent !== undefined && !quota.headline.unlimited ? (
            <MeterBar percent={quota.headline.percent} tone={quota.tone} />
          ) : null}

          {(quota.headline?.sub || quota.credits?.expiryBadge || quota.dailyBurn || quota.resetDate) ? (
            <div className='fc-quota-bal-meta'>
              {quota.headline?.sub ? <span>{quota.headline.sub}</span> : null}
              {quota.credits?.expiryBadge ? (
                <span className='fc-group-quota-pill tone-warning'>{quota.credits.expiryBadge}</span>
              ) : null}
              {quota.dailyBurn && !quota.dailyBurn.sampling ? (
                <span className='fc-group-quota-pill'>{quota.dailyBurn.compact}</span>
              ) : null}
              {quota.resetDate ? (
                <span>{t('重置 {date}', { date: quota.resetDate })}</span>
              ) : null}
            </div>
          ) : null}
        </>
      )}

      {/* 保留历史读数时的更新失败提示条 */}
      {quota.failure ? (
        <div className={`fc-quota-err-strip ${quota.failure.notice ? 'is-notice' : ''}`}>
          <span className='fc-quota-err-text'>
            {t('更新失败')} · {quota.failure.detail.split('\n')[0] || quota.failure.summary}
          </span>
          {canQuery && !pending ? (
            <button
              type='button'
              className='fc-batch-pill-btn'
              style={{ height: 22, padding: '0 8px', fontSize: 11 }}
              onClick={handleActionClick}
            >
              {t('重试')}
            </button>
          ) : null}
        </div>
      ) : null}

      {/* 有更多维度（模型配额 / 折叠窗口 / 积分包）时的轻量跳转条 */}
      {hasFooterLink ? (
        <div className='fc-quota-foot'>
          <span style={{ fontSize: 11, color: 'var(--fc-text-tertiary)' }}>
            {quota.hiddenPrimaryCount > 0
              ? t('另有 {n} 个窗口', { n: quota.hiddenPrimaryCount })
              : quota.credits && quota.credits.active.length > 0
                ? (quota.credits.isPureLedger
                  ? t('近 {n} 条流水', { n: quota.credits.active.length })
                  : t('{n} 项积分明细', { n: quota.credits.active.length }))
                : quota.dailyBurn && !quota.dailyBurn.sampling
                  ? quota.dailyBurn.compact
                  : ''}
          </span>
          {quota.models.length > 0 ? (
            <button
              type='button'
              className='fc-quota-link-btn'
              onClick={e => {
                e.stopPropagation()
                store.openSheet({ kind: 'account-detail', account, initialQuotaTab: 'models' })
              }}
            >
              <span>{t('模型配额 ({n})', { n: quota.models.length })}</span>
              <GlyphIcon name='chevron-right' size={13} />
            </button>
          ) : (
            <span className='fc-quota-link-btn' style={{ pointerEvents: 'none' }}>
              <span>{t('查看详情')}</span>
              <GlyphIcon name='chevron-right' size={13} />
            </span>
          )}
        </div>
      ) : null}
    </div>
  )
}
