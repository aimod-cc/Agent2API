import { useState } from 'react'
import type { Account, DailyBurnSummary, UsageRow } from '../core/api'
import { formatDateTime, formatUsageNumber } from '../core/format'
import { t } from '../core/i18n'
import {
  parseMobileQuota,
  shortDateLabel,
  type MobileCreditPackItem,
  type MobileWindowGroup,
  type MobileWindowItem,
  type QuotaTone,
} from '../core/usage-model'
import {
  cancelAccountUsage,
  querySingleAccountUsage,
  queuePositionOf,
} from '../core/usage-controller'
import { CommonCard, SegmentedControl } from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { usageTaskPending, type UsageQueryTask } from '../../../ui-shared/usage-query-task'

function DetailMeter({ percent, tone }: { percent: number; tone: QuotaTone }) {
  const clamped = Math.max(0, Math.min(100, percent))
  return (
    <div className='fc-quota-meter is-lg'>
      <div className={`fc-quota-meter-fill tone-${tone}`} style={{ width: `${clamped}%` }} />
    </div>
  )
}

function WindowDetailItem({ row, now }: { row: MobileWindowItem; now: number }) {
  const isFull = row.unlimited || (row.percent !== null && row.percent >= 100)
  return (
    <div className='fc-qd-win-item'>
      <div className='fc-quota-wrow-top'>
        <span style={{ fontSize: 13, fontWeight: 600, color: 'var(--fc-text)' }}>
          {row.window || row.label}
        </span>
        <span className='fc-quota-wrow-reading'>
          <span className={`fc-quota-wrow-val tone-${row.tone}`} style={{ fontSize: 13.5 }}>
            {row.value}
          </span>
        </span>
      </div>
      {row.percent !== null && !row.unlimited ? (
        <DetailMeter percent={row.percent} tone={row.tone} />
      ) : null}
      <div className='fc-qd-win-meta'>
        <span>
          {row.effectiveResetAt !== null
            ? row.resetVerbose
            : row.constrainedByModel
              ? t('受模型配额限制')
              : row.expiresAt !== null
                ? (row.expiresAmount !== null
                  ? t('{date} 到期 · 减少 {amount}', {
                      date: shortDateLabel(row.expiresAt, now),
                      amount: formatUsageNumber(row.expiresAmount),
                    })
                  : t('{date} 到期', { date: shortDateLabel(row.expiresAt, now) }))
                : isFull
                  ? t('当前满额')
                  : row.aside
                    ? t('附加读数')
                    : t('未返回重置时间')}
        </span>
        {row.resetExact ? (
          <span className='fc-mono'>{t('预计 {time}', { time: row.resetExact })}</span>
        ) : null}
      </div>
    </div>
  )
}

function CreditPackCard({ pack }: { pack: MobileCreditPackItem }) {
  return (
    <div className={`fc-qd-pack-item ${pack.spent ? 'is-spent' : ''}`}>
      <div className='fc-qd-pack-head'>
        <div className='fc-qd-pack-title'>
          {pack.category ? (
            <span className={`fc-qd-cat-pill ${pack.amount !== null && pack.amount < 0 ? 'is-out' : ''}`}>
              {pack.category}
            </span>
          ) : null}
          <span className='fc-qd-pack-title-txt'>{pack.title}</span>
          {pack.expiryTag ? (
            <span className={`fc-qd-expiry-tag ${pack.expiringToday ? 'is-today' : ''}`}>
              {pack.expiryTag}
            </span>
          ) : null}
        </div>
        <span
          className={`fc-mono fc-quota-wrow-val tone-${pack.tone}`}
          style={{ fontSize: 12.5, flexShrink: 0 }}
        >
          {pack.view}
        </span>
      </div>
      {pack.percent !== null ? (
        <DetailMeter percent={pack.percent} tone={pack.tone} />
      ) : null}
      {(pack.shortTime || pack.shortExpire || pack.note) ? (
        <div className='fc-qd-win-meta'>
          <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
            {[pack.shortTime, pack.note].filter(Boolean).join(' · ')}
          </span>
          {pack.shortExpire ? <span style={{ flexShrink: 0 }}>{pack.shortExpire}</span> : null}
        </div>
      ) : null}
    </div>
  )
}

export function AccountQuotaDetailCard({
  account,
  row,
  task,
  allTasks,
  starting,
  dailyBurn,
  supportsUsage,
  initialTab = 'windows',
  now,
}: {
  account: Account
  row: UsageRow | undefined
  task: UsageQueryTask | undefined
  allTasks: Record<string, UsageQueryTask>
  starting: boolean
  dailyBurn: DailyBurnSummary | undefined
  supportsUsage: boolean
  initialTab?: 'windows' | 'models'
  now: number
}) {
  const [viewTab, setViewTab] = useState<'windows' | 'models'>(initialTab)
  const [spentOpen, setSpentOpen] = useState(false)
  const [diagOpen, setDiagOpen] = useState(false)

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

  const activeTab = quota.models.length > 0 && quota.allWindows.length > 0
    ? viewTab
    : quota.models.length > 0
      ? 'models'
      : 'windows'

  // 详情页里展示完整主窗口（不截断前 4 条），折叠附加批次走时间轴
  const fullWindowGroups: MobileWindowGroup[] = (() => {
    const foldNames = new Set(quota.folds.map(f => f.name))
    const rows = quota.allWindows.filter(w => !(w.aside && foldNames.has(w.window)))
    const map = new Map<string, MobileWindowGroup>()
    for (const r of rows) {
      const key = r.group || '__ungrouped__'
      let grp = map.get(key)
      if (!grp) {
        grp = { id: key, name: r.group, rows: [] }
        map.set(key, grp)
      }
      grp.rows.push(r)
    }
    return [...map.values()]
  })()

  return (
    <CommonCard>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 7, minWidth: 0 }}>
          <span style={{ fontSize: 14, fontWeight: 700 }}>{t('额度与余额')}</span>
          {quota.planBadge ? (
            <span className={`fc-quota-plan ${quota.planIsFree ? 'is-free' : ''}`}>
              {quota.planBadge}
            </span>
          ) : null}
        </div>

        {canQuery ? (
          <button
            type='button'
            className={`fc-btn is-sm is-pill ${pending ? 'is-danger' : 'is-tonal'}`}
            disabled={starting}
            onClick={() => {
              if (pending) void cancelAccountUsage(account.id)
              else void querySingleAccountUsage(account.id)
            }}
          >
            <GlyphIcon
              name={pending ? 'stop' : 'refresh'}
              size={13}
              className={!pending && isRunning ? 'fc-spin' : undefined}
            />
            <span>
              {starting
                ? t('启动中…')
                : task?.status === 'running'
                  ? (elapsedSec >= 0.5 ? t('取消 ({s}s)', { s: elapsedSec.toFixed(1) }) : t('取消'))
                  : isQueued
                    ? (queuePos ? t('排队 #{n} · 取消', { n: queuePos }) : t('排队中 · 取消'))
                    : quota.hasReading
                      ? t('刷新额度')
                      : t('查额度')}
            </span>
          </button>
        ) : null}
      </div>

      {/* 主余额 Hero 或状态概览 */}
      {quota.hasReading ? (
        <>
          {(quota.headline || quota.topResetText || quota.dailyBurn || quota.credits?.expirySummary) ? (
            <div className='fc-qd-hero'>
              {isRunning ? <div className='fc-quota-shimmer' aria-hidden='true' /> : null}
              <div className='fc-qd-hero-top'>
                <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                  {quota.kind === 'windows' ? t('额度概览') : t('当前可用')}
                </span>
                {quota.freshnessFull ? (
                  <span style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
                    {quota.freshnessFull}
                  </span>
                ) : null}
              </div>

              {quota.headline ? (
                <div className='fc-qd-hero-val'>
                  <span className={`fc-qd-hero-num tone-${quota.tone}`}>
                    {quota.headline.value}
                  </span>
                  {quota.headline.unit ? (
                    <span className='fc-qd-hero-unit'>{quota.headline.unit}</span>
                  ) : null}
                  {quota.headline.total ? (
                    <span className='fc-quota-bal-total'>/ {quota.headline.total}</span>
                  ) : null}
                </div>
              ) : quota.topResetText ? (
                <div style={{ display: 'flex', alignItems: 'center', gap: 6, color: 'var(--fc-warning)', fontSize: 13.5, fontWeight: 700 }}>
                  <GlyphIcon name='clock' size={15} />
                  <span>{quota.topResetText}</span>
                </div>
              ) : null}

              {quota.headline?.percent !== null && quota.headline?.percent !== undefined && !quota.headline.unlimited ? (
                <DetailMeter percent={quota.headline.percent} tone={quota.tone} />
              ) : null}

              {quota.headline?.sub ? (
                <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{quota.headline.sub}</div>
              ) : null}

              {(quota.dailyBurn || quota.resetDate) ? (
                <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6, alignItems: 'center' }}>
                  {quota.dailyBurn ? (
                    <span className='fc-group-quota-pill'>{quota.dailyBurn.detail}</span>
                  ) : null}
                  {quota.resetDate ? (
                    <span className='fc-group-quota-pill'>{t('套餐重置 {date}', { date: quota.resetDate })}</span>
                  ) : null}
                </div>
              ) : null}

              {quota.credits?.expirySummary ? (
                <div className='fc-quota-err-strip is-notice' style={{ marginTop: 2 }}>
                  <span style={{ fontWeight: 600 }}>
                    {quota.credits.expirySummary}
                    {quota.credits.expiryToday ? ` · ${quota.credits.expiryToday}` : ''}
                  </span>
                </div>
              ) : null}
            </div>
          ) : null}

          {/* 窗口与模型配额切换 */}
          {quota.models.length > 0 && quota.allWindows.length > 0 ? (
            <SegmentedControl
              inCard
              options={[
                { id: 'windows', label: t('分组窗口 ({n})', { n: quota.allWindows.length }) },
                { id: 'models', label: t('模型配额 ({n})', { n: quota.models.length }) },
              ]}
              value={activeTab}
              onChange={next => setViewTab(next)}
            />
          ) : null}

          {activeTab === 'windows' && fullWindowGroups.length > 0 ? (
            <div className='fc-qd-section'>
              {fullWindowGroups.map(group => (
                <div key={group.id} className='fc-qd-win-card'>
                  {group.name ? (
                    <div className='fc-qd-section-head'>
                      <span>{group.name}</span>
                    </div>
                  ) : null}
                  {group.rows.map(item => <WindowDetailItem key={item.id} row={item} now={now} />)}
                </div>
              ))}
            </div>
          ) : null}

          {activeTab === 'models' && quota.models.length > 0 ? (
            <div className='fc-qd-model-list'>
              {quota.models.map(model => (
                <div key={model.id} className='fc-qd-model-item'>
                  <div className='fc-quota-wrow-top'>
                    <span style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {model.name}
                    </span>
                    <span className='fc-quota-wrow-reading'>
                      <span className={`fc-quota-wrow-val tone-${model.tone}`}>{model.value}</span>
                      {model.resetInline ? (
                        <span className={`fc-quota-wrow-cd ${!model.resetOverdue && model.tone !== 'ok' ? 'is-warn' : ''}`}>
                          ·{model.resetInline}
                        </span>
                      ) : null}
                    </span>
                  </div>
                  <div className='fc-qd-model-sub'>
                    <span className='fc-qd-model-id'>{model.id}</span>
                    <span style={{ flexShrink: 0 }}>
                      {[model.window, model.resetExact].filter(Boolean).join(' · ')}
                    </span>
                  </div>
                  {model.percent !== null ? (
                    <DetailMeter percent={model.percent} tone={model.tone} />
                  ) : null}
                </div>
              ))}
            </div>
          ) : null}

          {/* 折叠的同名附加赠送批次（如临时积分到期时间轴） */}
          {quota.folds.map(fold => (
            <div key={fold.name} className='fc-qd-win-card'>
              <div className='fc-qd-section-head'>
                <span>{fold.name} · {t('{n} 笔', { n: fold.count })}</span>
                {fold.earliestText ? (
                  <span style={{ color: fold.soon ? 'var(--fc-warning)' : 'var(--fc-text-tertiary)', fontWeight: 600 }}>
                    {fold.earliestText}
                  </span>
                ) : null}
              </div>
              {fold.timeline ? (
                <ol className='fc-qd-timeline'>
                  {fold.timeline.map((g, idx) => (
                    <li
                      key={`${g.date}-${idx}`}
                      className={`fc-qd-tl-item ${idx === 0 ? 'is-first' : ''} ${idx === 0 && fold.soon ? 'is-soon' : ''}`}
                    >
                      <span className='fc-qd-tl-dot' aria-hidden='true' />
                      <span style={{ color: 'var(--fc-text-secondary)' }}>
                        {t('到期 {date}', { date: g.date })}
                      </span>
                      <span className='fc-mono' style={{ fontWeight: 600 }}>
                        {g.values.join(' · ')}{g.unit ? ` ${g.unit}` : ''}
                      </span>
                    </li>
                  ))}
                </ol>
              ) : (
                <div style={{ display: 'flex', flexDirection: 'column', gap: 4, fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                  {fold.fallbackLines.map((line, idx) => <div key={idx}>{line}</div>)}
                </div>
              )}
            </div>
          ))}

          {/* 积分包与收支流水 */}
          {quota.credits ? (
            <div className='fc-qd-section'>
              <div className='fc-qd-section-head'>
                <span>{quota.credits.isPureLedger ? t('收支流水') : t('积分明细')}</span>
                <span className='fc-mono' style={{ fontWeight: 600 }}>
                  {quota.credits.isPureLedger && (quota.credits.incomeSum > 0 || quota.credits.outSum > 0)
                    ? `+${formatUsageNumber(quota.credits.incomeSum)} / -${formatUsageNumber(quota.credits.outSum)}`
                    : t('{n} 项', { n: quota.credits.active.length })}
                </span>
              </div>
              <div className='fc-qd-pack-list'>
                {quota.credits.active.map(pack => <CreditPackCard key={pack.key} pack={pack} />)}
              </div>
              {quota.credits.spent.length > 0 ? (
                <div>
                  <button
                    type='button'
                    className='fc-qd-spent-toggle'
                    aria-expanded={spentOpen}
                    onClick={() => setSpentOpen(v => !v)}
                  >
                    <GlyphIcon name={spentOpen ? 'chevron-down' : 'chevron-right'} size={14} />
                    <span>{t('已用完 / 已过期（{n} 份）', { n: quota.credits.spent.length })}</span>
                  </button>
                  {spentOpen ? (
                    <div className='fc-qd-pack-list' style={{ marginTop: 6 }}>
                      {quota.credits.spent.map(pack => <CreditPackCard key={pack.key} pack={pack} />)}
                    </div>
                  ) : null}
                </div>
              ) : null}
            </div>
          ) : null}

          {/* 其他钱包 / 订阅计划 / 来源读数 */}
          {quota.rows.length > 0 ? (
            <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 7 }}>
              {quota.rows.map((item, idx) => (
                <div
                  key={`${item.label}-${idx}`}
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    gap: 12,
                    fontSize: 12.5,
                    color: 'var(--fc-text-secondary)',
                  }}
                >
                  <span style={{ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis' }}>{item.label}</span>
                  <span className='fc-mono' style={{ textAlign: 'right', color: 'var(--fc-text)', fontWeight: 600 }}>
                    {item.value}
                  </span>
                </div>
              ))}
            </div>
          ) : null}

          {/* 警告与补充信息 */}
          {quota.warnings.length > 0 || quota.messages.length > 0 ? (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
              {quota.warnings.map((msg, idx) => (
                <div key={`w-${idx}`} style={{ fontSize: 12, color: 'var(--fc-warning)', lineHeight: 1.45 }}>
                  {msg}
                </div>
              ))}
              {quota.messages.map((msg, idx) => (
                <div key={`m-${idx}`} style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.45 }}>
                  {msg}
                </div>
              ))}
            </div>
          ) : null}

          {quota.updatedAt > 0 ? (
            <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
              {t('上次成功查询：{time}', { time: formatDateTime(quota.updatedAt) })}
            </div>
          ) : null}
        </>
      ) : (
        <div className='fc-qd-hero'>
          {isRunning ? <div className='fc-quota-shimmer' aria-hidden='true' /> : null}
          <div style={{ fontSize: 13, color: 'var(--fc-text-secondary)' }}>
            {isRunning
              ? t('正在向上游查询最新额度…')
              : isQueued
                ? t('正在排队等待查询…')
                : quota.failure
                  ? quota.failure.summary
                  : t('尚未查询过该账号额度，点击右上角「刷新额度」即可获取')}
          </div>
        </div>
      )}

      {/* 失败或特殊提示诊断详情 */}
      {quota.failure ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div
            className={`fc-qd-diag ${
              quota.failure.notice
                ? (quota.tone === 'warning' ? 'is-notice' : 'is-muted')
                : ''
            }`}
          >
            <div style={{ fontWeight: 700, marginBottom: quota.failure.detail ? 4 : 0 }}>
              {quota.hasReading ? t('最近一次刷新失败') : quota.failure.summary}
            </div>
            {quota.failure.detail ? (
              <div>
                {diagOpen || quota.failure.detail.length <= 120
                  ? quota.failure.detail
                  : `${quota.failure.detail.slice(0, 120)}…`}
              </div>
            ) : null}
            {quota.failure.detail.length > 120 ? (
              <button
                type='button'
                className='fc-quota-link-btn'
                style={{ marginTop: 4, color: 'inherit', textDecoration: 'underline' }}
                onClick={() => setDiagOpen(v => !v)}
              >
                {diagOpen ? t('收起详情') : t('展开完整诊断')}
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
    </CommonCard>
  )
}
