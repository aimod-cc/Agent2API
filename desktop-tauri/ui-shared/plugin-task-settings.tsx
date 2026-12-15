import * as React from 'react'
import {
  Alert, Button, Card, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Input, Popover, PopoverContent, PopoverTrigger, SegmentedControl, Spinner,
  StatusDot, Switch, cn,
} from '@ui'
import { pluginTaskRunning, type PluginTaskRequest, type PluginTaskRow } from './plugin-task-types'

type Translator = (key: string, params?: Record<string, string | number>) => string

function ClockIcon() {
  return (
    <svg viewBox='0 0 24 24' width={12} height={12} fill='none' stroke='currentColor' strokeWidth={1.8} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx={12} cy={12} r={9} />
      <path d='M12 7v5l3 2' />
    </svg>
  )
}

function RepeatIcon() {
  return (
    <svg viewBox='0 0 24 24' width={12} height={12} fill='none' stroke='currentColor' strokeWidth={1.8} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='m17 2 4 4-4 4' />
      <path d='M3 11V9a4 4 0 0 1 4-4h14' />
      <path d='m7 22-4-4 4-4' />
      <path d='M21 13v2a4 4 0 0 1-4 4H3' />
    </svg>
  )
}

function PencilIcon({ className }: { className?: string }) {
  return (
    <svg viewBox='0 0 24 24' width={11} height={11} fill='none' stroke='currentColor' strokeWidth={1.8} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className={className}>
      <path d='M17 3a2.85 2.85 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z' />
    </svg>
  )
}

function ChevronIcon({ open }: { open: boolean }) {
  return (
    <svg
      viewBox='0 0 24 24'
      width={12}
      height={12}
      fill='none'
      stroke='currentColor'
      strokeWidth={1.9}
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={cn('transition-transform duration-150', open && 'rotate-180')}
    >
      <path d='m6 9 6 6 6-6' />
    </svg>
  )
}

function splitTaskTitle(raw: string): { title: string; subtitle: string } {
  const match = raw.match(/^(.+?)\s*[（(]([^()（）]+)[）)]\s*$/)
  if (!match) return { title: raw, subtitle: '' }
  return { title: match[1].trim(), subtitle: match[2].trim() }
}

function formatShortStamp(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return ''
  const date = new Date(ms)
  if (Number.isNaN(date.getTime())) return ''
  const pad = (n: number) => String(n).padStart(2, '0')
  const now = new Date()
  const sameDay = date.getFullYear() === now.getFullYear()
    && date.getMonth() === now.getMonth()
    && date.getDate() === now.getDate()
  if (sameDay) return `${pad(date.getHours())}:${pad(date.getMinutes())}`
  return `${pad(date.getMonth() + 1)}/${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

function formatInterval(ms: number, t: Translator): string {
  const seconds = Math.max(1, Math.round(ms / 1000))
  if (seconds >= 3600 && seconds % 3600 === 0) return t('每 {n} 小时', { n: seconds / 3600 })
  if (seconds >= 60 && seconds % 60 === 0) return t('每 {n} 分钟', { n: seconds / 60 })
  return t('每 {n} 秒', { n: seconds })
}

function tzLabel(offsetMinutes: number, t: Translator): string {
  if (offsetMinutes === 480) return t('北京时间')
  const hours = offsetMinutes / 60
  return `UTC${hours >= 0 ? '+' : ''}${hours}`
}

function TimeEditorPopover({
  times,
  offsetMinutes,
  disabled,
  t,
  onSave,
}: {
  times: string[]
  offsetMinutes: number
  disabled: boolean
  t: Translator
  onSave: (next: string[]) => void
}) {
  const [open, setOpen] = React.useState(false)
  const [draft, setDraft] = React.useState<string[]>(times)
  const [newTime, setNewTime] = React.useState(times[0] || '09:00')

  React.useEffect(() => {
    if (open) setDraft(times)
  }, [open, times])

  const addTime = () => {
    if (!newTime || draft.includes(newTime) || draft.length >= 6) return
    setDraft([...draft, newTime].sort())
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <button
            type='button'
            disabled={disabled}
            className='ck-ptask-time-btn'
            title={t('点击调整执行时刻（{tz}）', { tz: tzLabel(offsetMinutes, t) })}
          />
        }
      >
        <ClockIcon />
        <span>{times.join(' / ')}</span>
        <PencilIcon className='ck-ptask-edit-ico' />
      </PopoverTrigger>
      <PopoverContent align='end' className='ck-ptask-time-pop'>
        <div className='flex items-center justify-between gap-2'>
          <span className='text-xs font-semibold'>{t('执行时刻')}</span>
          <span className='text-[11px] text-muted-foreground'>{`${tzLabel(offsetMinutes, t)} · ${t('最多 6 个')}`}</span>
        </div>

        <div className='ck-ptask-time-chips'>
          {draft.map(value => (
            <span key={value} className='ck-ptask-time-chip'>
              {value}
              <button
                type='button'
                aria-label={t('移除 {time}', { time: value })}
                disabled={draft.length <= 1}
                title={draft.length <= 1 ? t('至少保留 1 个时刻') : t('移除 {time}', { time: value })}
                onClick={() => setDraft(draft.filter(item => item !== value))}
              >
                ×
              </button>
            </span>
          ))}
        </div>

        <div className='flex items-center gap-1.5'>
          <Input
            type='time'
            value={newTime}
            className='w-[116px] font-mono tabular-nums'
            aria-label={t('执行时刻')}
            onChange={event => setNewTime(event.currentTarget.value)}
          />
          <Button
            size='sm'
            variant='outline'
            disabled={!newTime || draft.includes(newTime) || draft.length >= 6}
            onClick={addTime}
          >
            {t('添加')}
          </Button>
        </div>

        <div className='flex items-center justify-end gap-1.5 border-t border-hairline pt-2'>
          <Button size='xs' variant='ghost' onClick={() => setOpen(false)}>{t('取消')}</Button>
          <Button
            size='xs'
            variant='default'
            disabled={draft.length === 0}
            onClick={() => {
              onSave(draft)
              setOpen(false)
            }}
          >
            {t('保存')}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

function PluginTaskItemRow({
  row,
  title,
  subtitle,
  running,
  blocked,
  busyKey,
  actionsLocked,
  t,
  onToggle,
  onSaveTimes,
  onRunNow,
  onRunAccount,
}: {
  row: PluginTaskRow
  title: string
  subtitle: string
  running: boolean
  blocked: boolean
  busyKey: string
  actionsLocked: boolean
  t: Translator
  onToggle: (enabled: boolean) => void
  onSaveTimes: (times: string[]) => void
  onRunNow: () => void
  onRunAccount: (account: string) => void
}) {
  const [expanded, setExpanded] = React.useState(false)
  const last = row.runs.reduce((at, run) => Math.max(at, run.lastRunAt || 0), row.operation?.at || 0)
  const shortTime = formatShortStamp(last)
  const hasTopError = Boolean(row.unavailable || row.operation?.error)
  const runErrors = row.runs.filter(run => Boolean(run.error)).length
  const runDone = row.runs.filter(run => !run.error && !run.running && Boolean(run.result || run.lastRunAt)).length

  const summary = (() => {
    if (running) return { dot: 'success' as const, pulse: true, text: t('执行中…'), isError: false }
    if (hasTopError) return { dot: 'destructive' as const, pulse: false, text: shortTime ? `${t('异常')} · ${shortTime}` : t('异常'), isError: true }
    if (!row.runs.length) return { dot: 'muted' as const, pulse: false, text: t('尚未执行'), isError: false }
    if (runErrors > 0) return { dot: 'warning' as const, pulse: false, text: `${runDone}/${row.runs.length} ${t('完成')}`, isError: false }
    if (shortTime) return { dot: 'success' as const, pulse: false, text: shortTime, isError: false }
    return { dot: 'muted' as const, pulse: false, text: t('尚未执行'), isError: false }
  })()

  const hasDetails = row.runs.length > 0

  return (
    <Collapsible open={expanded} onOpenChange={setExpanded} className={cn('ck-ptask-item', !row.task.enabled && 'is-off')}>
      <div className='ck-ptask-main'>
        <div className='ck-ptask-left'>
          <Switch
            checked={row.task.enabled}
            disabled={blocked}
            aria-label={title}
            onCheckedChange={enabled => onToggle(enabled === true)}
          />
          <div className='min-w-0'>
            <div className='ck-ptask-name'>{title}</div>
            {subtitle ? <div className='ck-ptask-sub' title={subtitle}>{subtitle}</div> : null}
          </div>
        </div>

        <div className='flex items-center justify-end'>
          {row.task.times.length > 0 ? (
            <TimeEditorPopover
              times={row.task.times}
              offsetMinutes={row.task.utc_offset_minutes}
              disabled={blocked}
              t={t}
              onSave={onSaveTimes}
            />
          ) : row.task.interval_ms ? (
            <span className='ck-ptask-interval'>
              <RepeatIcon />
              <span>{formatInterval(row.task.interval_ms, t)}</span>
            </span>
          ) : null}
        </div>

        <div className='flex items-center justify-end'>
          {hasDetails ? (
            <button
              type='button'
              className={cn('ck-ptask-status-btn', summary.isError && 'is-error')}
              aria-expanded={expanded}
              title={last > 0 ? new Date(last).toLocaleString() : undefined}
              onClick={() => setExpanded(prev => !prev)}
            >
              <StatusDot variant={summary.dot} pulse={summary.pulse} />
              <span>{summary.text}</span>
              <ChevronIcon open={expanded} />
            </button>
          ) : (
            <span className={cn('inline-flex items-center gap-1.5 px-1.5 text-[11.5px]', summary.isError ? 'text-destructive' : 'text-muted-foreground')}>
              <StatusDot variant={summary.dot} pulse={summary.pulse} />
              <span>{summary.text}</span>
            </span>
          )}
        </div>

        <div className='flex items-center justify-end'>
          <Button size='xs' variant='ghost' disabled={blocked || running} onClick={onRunNow}>
            {running ? (
              <>
                <Spinner className='size-3' />
                <span>{t('运行中')}</span>
              </>
            ) : t('立即执行')}
          </Button>
        </div>
      </div>

      {row.unavailable ? <div role='status' className='ck-ptask-err-line'>{row.unavailable}</div> : null}
      {row.operation?.error ? <div role='status' className='ck-ptask-err-line'>{row.operation.error}</div> : null}

      {hasDetails ? (
        <CollapsibleContent>
          <div className='ck-ptask-runs'>
            {row.runs.map(run => {
              const accountKey = `${row.provider}:${row.task.id}:${run.account}`
              const accountRunning = run.running || busyKey === accountKey
              const isIssue = Boolean(run.error || run.interrupted)
              return (
                <div key={run.account} className='ck-ptask-run-row'>
                  <StatusDot variant={run.running ? 'success' : run.error ? 'destructive' : run.result || run.lastRunAt ? 'success' : 'muted'} pulse={run.running} />
                  <span className='w-[140px] shrink-0 truncate font-medium text-foreground' title={run.name || run.account}>
                    {run.name || run.account}
                  </span>
                  <span className={cn('min-w-0 flex-1 break-words', run.error ? 'text-destructive' : 'text-muted-foreground')}>
                    {run.running ? t('执行中…') : run.error || run.result || t('尚未执行')}
                  </span>
                  {run.lastRunAt > 0 ? (
                    <span className='shrink-0 text-[11px] tabular-nums text-muted-foreground'>{formatShortStamp(run.lastRunAt)}</span>
                  ) : null}
                  <Button
                    size='xs'
                    variant={isIssue || accountRunning ? 'outline' : 'ghost'}
                    className={cn('h-6 shrink-0 px-2 text-[11px]', !isIssue && !accountRunning && 'ck-ptask-run-retry-hover')}
                    disabled={actionsLocked || accountRunning}
                    onClick={() => onRunAccount(run.account)}
                  >
                    {accountRunning ? (
                      <>
                        <Spinner className='size-2.5' />
                        <span>{t('运行中')}</span>
                      </>
                    ) : t('重试')}
                  </Button>
                </div>
              )
            })}
          </div>
        </CollapsibleContent>
      ) : null}
    </Collapsible>
  )
}

export function PluginTaskSettings({
  rows,
  request,
  refresh,
  t,
  disabled = false,
  title,
  description,
  expanded = false,
  variant = 'collapsible',
  renderProviderBadge,
}: {
  rows: PluginTaskRow[]
  request: PluginTaskRequest
  refresh: () => Promise<unknown> | void
  t: Translator
  disabled?: boolean
  title: string
  description?: string
  expanded?: boolean
  variant?: 'collapsible' | 'section'
  renderProviderBadge?: (provider: string, label: string) => React.ReactNode
}) {
  const [busy, setBusy] = React.useState('')
  const [error, setError] = React.useState('')
  const [notice, setNotice] = React.useState('')
  const [filter, setFilter] = React.useState<'all' | 'enabled' | 'error'>('all')
  const alive = React.useRef(true)
  const locked = React.useRef(false)
  const latest = React.useRef({ request, refresh })
  latest.current = { request, refresh }

  React.useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  async function change(row: PluginTaskRow, settings?: { enabled?: boolean; times?: string[] }, account?: string) {
    const taskKey = `${row.provider}:${row.task.id}`
    const key = account ? `${taskKey}:${account}` : taskKey
    const alreadyRunning = account
      ? row.runs.some(item => item.account === account && item.running)
      : pluginTaskRunning(row)
    if (disabled || row.unavailable || locked.current || (!settings && alreadyRunning)) return
    locked.current = true
    setBusy(key)
    setError('')
    setNotice('')
    try {
      const result = await latest.current.request<{ accepted?: boolean }>(
        settings ? 'PATCH' : 'POST',
        settings ? '/api/plugins/tasks' : '/api/plugins/tasks/run',
        {
          provider: row.provider,
          task: row.task.id,
          ...(settings ? { settings } : account ? { account, background: true } : { background: true }),
        },
      )
      if (!alive.current) return
      if (result?.accepted === true) setNotice(t('任务已交给网关，结果会自动更新；请勿重复执行。'))
      try { await latest.current.refresh() }
      catch (cause) {
        if (alive.current) {
          setError(`${t('状态刷新失败，请手动刷新；不要重复提交执行。')} ${cause instanceof Error ? cause.message : String(cause)}`)
        }
      }
    } catch (cause) {
      if (alive.current) setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      locked.current = false
      if (alive.current) setBusy('')
    }
  }

  const labels: Record<string, string> = {
    '猫猫旅行巡检': t('猫猫旅行巡检'),
    '成长中心每日活跃': t('成长中心每日活跃'),
    '连登补签与档位奖励': t('连登补签与档位奖励'),
    'OfficeAce 模型可用性探测': t('OfficeAce 模型可用性探测'),
  }

  if (!rows.length) return null

  const enabledCount = rows.filter(row => row.task.enabled).length
  const errorCount = rows.filter(row => Boolean(row.unavailable || row.operation?.error)).length
  const activeFilter = filter === 'error' && errorCount === 0 ? 'all' : filter

  const visibleRows = variant === 'section'
    ? rows.filter(row => (
      activeFilter === 'enabled' ? row.task.enabled
        : activeFilter === 'error' ? Boolean(row.unavailable || row.operation?.error)
          : true
    ))
    : rows

  const groups = new Map<string, PluginTaskRow[]>()
  for (const row of visibleRows) {
    groups.set(row.provider, [...(groups.get(row.provider) ?? []), row])
  }

  const renderGroupList = () => (
    <>
      {error ? <Alert variant='destructive' className='mx-4 my-3 whitespace-pre-wrap break-words'>{error}</Alert> : null}
      {notice ? <p role='status' className='m-0 border-b border-hairline bg-surface-2 px-4 py-2 text-xs text-muted-foreground'>{notice}</p> : null}
      {groups.size === 0 ? (
        <div className='px-4 py-8 text-center text-xs text-muted-foreground'>{t('当前筛选条件下没有自动任务')}</div>
      ) : (
        [...groups].map(([provider, tasks]) => {
          const providerLabel = t(tasks[0].providerLabel || provider)
          return (
            <div key={provider} className='ck-ptask-group'>
              <div className='ck-ptask-group-head'>
                {renderProviderBadge ? renderProviderBadge(provider, providerLabel) : null}
                <span>{providerLabel}</span>
              </div>
              <div>
                {tasks.map(row => {
                  const key = `${row.provider}:${row.task.id}`
                  const running = pluginTaskRunning(row) || busy === key
                  const blocked = disabled || Boolean(busy) || Boolean(row.unavailable)
                  const rawLabel = labels[row.task.label] || t(row.task.label)
                  const parsed = splitTaskTitle(rawLabel)
                  return (
                    <PluginTaskItemRow
                      key={key}
                      row={row}
                      title={parsed.title}
                      subtitle={parsed.subtitle}
                      running={running}
                      blocked={blocked}
                      busyKey={busy}
                      actionsLocked={blocked}
                      t={t}
                      onToggle={enabled => void change(row, { enabled })}
                      onSaveTimes={times => void change(row, { times })}
                      onRunNow={() => void change(row)}
                      onRunAccount={account => void change(row, undefined, account)}
                    />
                  )
                })}
              </div>
            </div>
          )
        })
      )}
    </>
  )

  if (variant === 'section') {
    return (
      <section>
        <div className='ck-sched-sec-head'>
          <h3 className='ck-sched-sec-title'>
            <span>{title}</span>
            <span className='ck-sched-sec-count'>
              {t('{enabled} / {total} 已开启', { enabled: enabledCount, total: rows.length })}
              {errorCount > 0 ? ` · ${t('{n} 项异常', { n: errorCount })}` : ''}
            </span>
          </h3>
          {rows.length > 1 ? (
            <SegmentedControl<'all' | 'enabled' | 'error'>
              value={activeFilter}
              onValueChange={setFilter}
              aria-label={t('筛选插件自动任务')}
              options={[
                { value: 'all', label: t('全部') },
                { value: 'enabled', label: t('已开启') },
                ...(errorCount > 0 ? [{ value: 'error' as const, label: t('异常 ({n})', { n: errorCount }) }] : []),
              ]}
            />
          ) : null}
        </div>
        <Card>{renderGroupList()}</Card>
      </section>
    )
  }

  return (
    <Collapsible defaultOpen={expanded} className='min-w-0 overflow-hidden rounded-lg border border-border bg-surface'>
      <CollapsibleTrigger className='h-auto w-full justify-between gap-3 px-4 py-2.5 text-left'>
        <span className='text-[13px] font-medium'>{title}</span>
        <span className='text-xs text-muted-foreground'>{t('{n} 项任务', { n: rows.length })}</span>
      </CollapsibleTrigger>
      <CollapsibleContent className='border-t border-hairline'>
        {description ? <p className='m-0 border-b border-hairline bg-surface-2 px-4 py-2 text-xs leading-relaxed text-muted-foreground'>{description}</p> : null}
        {renderGroupList()}
      </CollapsibleContent>
    </Collapsible>
  )
}
