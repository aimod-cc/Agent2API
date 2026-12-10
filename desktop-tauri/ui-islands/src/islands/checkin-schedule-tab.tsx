import * as React from 'react'
import {
  Button, Card, Collapsible, CollapsibleContent, Popover, PopoverContent, PopoverTrigger,
  StatusDot, Switch, cn, confirmDialog,
} from '@ui'
import { t } from '../i18n'
import { patch, removeScheduleEntry, runScheduleEntry, saveScheduleEntry, store } from './checkin-store'
import type { CheckinCenter, ScheduleEntry } from './checkin-types'
import { ProviderLogo } from './checkin-row'
import { CheckinScheduleEditor } from './checkin-schedule-editor'
import { CheckinScheduleAside, hasScheduleAside } from './checkin-schedule-extras'
import { CheckinPluginTasks } from './checkin-plugin-tasks'
import { toggleMaster } from './checkin-store'
import {
  beijingScheduleTime, checkinRangeText, goCheckinTab, groupScheduleRows,
  scheduleName, scheduleOptions, schedulePayload, scheduleRows, scheduleTargetLabel,
  scheduleTargetProvider, type ScheduleOption,
} from './checkin-schedule-model'

function RulesPopover(): React.ReactElement {
  return (
    <Popover>
      <PopoverTrigger
        render={<Button size='xs' variant='link' className='h-auto p-0 text-xs font-normal text-muted-foreground hover:text-foreground' />}
      >
        {t('查看执行规则')}
      </PopoverTrigger>
      <PopoverContent align='start' className='w-[330px] gap-2 p-3 text-xs leading-relaxed text-muted-foreground'>
        <div className='font-semibold text-foreground'>{t('执行规则')}</div>
        <p className='m-0'>{t('所有时间按北京时间计算。每个账号每天随机安排一次，重启保留当天安排；错过区间时会补跑未执行账号。')}</p>
        <p className='m-0'>{t('主签到已执行不等于每个账号都已领取成功；账号结果请查看签到记录。')}</p>
        <div className='pt-1'>
          <Button size='xs' variant='link' className='h-auto p-0 text-xs' onClick={() => goCheckinTab('records')}>
            {t('查看签到记录')}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

function SchedulePlanBlock({ entry, masterOn, options }: {
  entry: ScheduleEntry
  masterOn: boolean
  options: ScheduleOption[]
}): React.ReactElement {
  const [open, setOpen] = React.useState(false)
  const rows = scheduleRows(entry, options)
  const groups = groupScheduleRows(rows)
  const accounts = rows.reduce((sum, row) => sum + (row.accountCount || 0), 0)
  const name = scheduleName(entry)
  const result = entry.lastResult
  const running = store.runningScheduleId === entry.id
  const active = masterOn && entry.enabled

  const remove = async () => {
    if (!await confirmDialog(t('确定删除「{name}」？对应的定时补签与活动重试也会一并移除，签到记录保留。', { name }))) return
    void removeScheduleEntry(entry.id)
  }

  const run = async () => {
    if (!await confirmDialog(t('立即执行「{name}」会手动签到整个计划范围，不等待平台时点。窗口未开的平台可能仍无法领取。', { name }), { destructive: false })) return
    void runScheduleEntry(entry.id)
  }

  const metaParts: string[] = []
  if (entry.enabled) {
    metaParts.push(t('{n} 项', { n: rows.length }))
    if (accounts > 0) metaParts.push(t('{n} 个账号', { n: accounts }))
    if (result?.at) metaParts.push(t('最近 {time}', { time: beijingScheduleTime(result.at) }))
  } else {
    metaParts.push(t('已停用'))
  }

  return (
    <Collapsible open={open} onOpenChange={setOpen} className='ck-sched-plan-block'>
      <div className='ck-sched-plan-head'>
        <Switch
          checked={entry.enabled}
          disabled={store.saving}
          aria-label={t('启用签到计划 {name}', { name })}
          onCheckedChange={enabled => void saveScheduleEntry(schedulePayload(entry, { enabled: enabled === true }), { closeEditor: false, silent: true })}
        />
        <div className='min-w-0 flex-1'>
          <div className='flex flex-wrap items-baseline gap-2'>
            <span className='ck-sched-plan-title'>{name}</span>
            <span className='ck-sched-plan-sub'>{metaParts.join(' · ')}</span>
          </div>
        </div>
        <div className='flex shrink-0 flex-wrap items-center gap-1'>
          <Button size='xs' variant='ghost' onClick={() => setOpen(prev => !prev)}>
            {open ? t('收起') : t('明细')}
          </Button>
          <Button
            size='xs'
            variant='ghost'
            disabled={store.runningScheduleId !== null || store.center?.auto.running}
            onClick={() => void run()}
          >
            {running ? t('执行中…') : t('立即执行')}
          </Button>
          <Button size='xs' variant='outline' disabled={store.saving} onClick={() => patch({ editingId: entry.id })}>
            {t('编辑')}
          </Button>
          <Button
            size='xs'
            variant='ghost'
            className='text-muted-foreground hover:text-destructive'
            disabled={store.saving}
            onClick={() => void remove()}
          >
            {t('删除')}
          </Button>
        </div>
      </div>

      <div className='ck-slot-grid'>
        {groups.map(group => {
          const fired = group.rows.filter(row => row.firedToday).length
          const overdue = group.rows.some(row => !row.firedToday && row.overdue)
          const completed = fired === group.rows.length
          const gAccounts = group.rows.reduce((sum, row) => sum + (row.accountCount || 0), 0)
          const gAttempted = group.rows.reduce((sum, row) => sum + (row.attemptedCount || 0), 0)
          const partial = gAttempted > 0 && !completed
          const nextAccountAt = group.rows
            .filter(row => !row.firedToday)
            .map(row => Number(row.nextAccountAt))
            .filter(at => Number.isFinite(at) && at > 0)
            .sort((a, b) => a - b)[0]

          const dot = gAccounts === 0 || !active
            ? 'muted' as const
            : completed ? 'success' as const : 'warning' as const

          const statusText = gAccounts === 0
            ? t('没有可执行账号')
            : !active ? t('已暂停')
              : completed ? t('已完成 {n}/{total}', { n: gAttempted, total: gAccounts })
                : partial ? t('执行中 {n}/{total}', { n: gAttempted, total: gAccounts })
                  : overdue ? t('待执行 {n}/{total}', { n: gAttempted, total: gAccounts })
                    : t('待执行 {n}/{total}', { n: gAttempted, total: gAccounts })

          const providerText = group.rows.map(row => scheduleTargetLabel(row)).join(' · ')
          return (
            <div key={checkinRangeText(group.time, group.timeEnd)} className='ck-slot-tile'>
              <div className='ck-slot-tile-top'>
                <span className='ck-slot-clock'>{checkinRangeText(group.time, group.timeEnd)}</span>
                <span className='ck-slot-status'>
                  <StatusDot variant={dot} />
                  <span>{statusText}</span>
                </span>
              </div>
              <div className='ck-slot-providers' title={providerText}>{providerText}</div>
              {nextAccountAt && active && !completed ? (
                <div className='text-[11px] text-muted-foreground tabular-nums'>
                  {t('下一账号：{time}', { time: beijingScheduleTime(nextAccountAt) })}
                </div>
              ) : null}
            </div>
          )
        })}
      </div>

      <CollapsibleContent>
        <div className='ck-sched-detail-list'>
          {rows.map(row => {
            const available = options.find(option => option.id === row.id)?.available
            const provider = scheduleTargetProvider(row)
            const label = scheduleTargetLabel(row)
            const status = !available ? t('插件未就绪')
              : row.accountCount === 0 ? t('无账号')
                : row.firedToday ? t('{n}/{total} 账号', { n: row.attemptedCount || 0, total: row.accountCount || 0 })
                  : !active ? t('已暂停')
                    : t('待签 · {n} 账号', { n: row.accountCount || 0 })
            return (
              <div key={row.id} className='ck-sched-detail-row'>
                <ProviderLogo id={provider} label={label} />
                <span className='min-w-0 flex-1 truncate text-foreground' title={label}>{label}</span>
                <span className='font-mono text-[11px] text-muted-foreground tabular-nums'>
                  {checkinRangeText(row.time, row.timeEnd)}
                </span>
                <span className='text-[11px] tabular-nums text-muted-foreground'>{status}</span>
              </div>
            )
          })}
        </div>

        <div className='ck-sched-detail-foot'>
          <span>
            {result
              ? t('最近结果：成功 {n} · 保活 {active} · 失败 {failed}', {
                n: Number(result.succeeded) || 0,
                active: Number(result.active) || 0,
                failed: Number(result.failedCount) || 0,
              })
              : t('计划按平台同步全部已启用账号；取消某平台请点「编辑」。')}
          </span>
          <div className='flex flex-wrap items-center gap-3'>
            <Button size='xs' variant='link' className='h-auto p-0 text-[11.5px]' onClick={() => window.wbApp?.showPage?.('accounts')}>
              {t('去「账号」页管理')}
            </Button>
            <Button size='xs' variant='link' className='h-auto p-0 text-[11.5px]' onClick={() => goCheckinTab('makeup')}>
              {t('定时补签')}
            </Button>
            <Button size='xs' variant='link' className='h-auto p-0 text-[11.5px]' onClick={() => goCheckinTab('records')}>
              {t('签到记录')}
            </Button>
          </div>
        </div>
      </CollapsibleContent>
    </Collapsible>
  )
}

export function ScheduleTab({ center }: { center: CheckinCenter }): React.ReactElement {
  const auto = center.auto
  const options = scheduleOptions(auto)
  const entries = auto.schedules ?? []
  const asideVisible = hasScheduleAside(center)

  const nextRun = entries
    .filter(entry => entry.enabled)
    .map(entry => Number(entry.nextRunAt))
    .filter(value => Number.isFinite(value) && value > 0)
    .sort((a, b) => a - b)[0]

  const totalAccounts = entries.reduce(
    (sum, entry) => sum + scheduleRows(entry, options).reduce((rs, row) => rs + (row.accountCount || 0), 0),
    0,
  )
  const doneAccounts = entries.reduce(
    (sum, entry) => sum + scheduleRows(entry, options).reduce((rs, row) => rs + (row.attemptedCount || 0), 0),
    0,
  )

  return (
    <div className='ck-sched-page'>
      {/* L1 顶层总控：落在页面浅灰底色上 */}
      <div className='ck-sched-page-bar'>
        <div>
          <h2 className='ck-sched-page-title'>{t('定时签到与自动任务')}</h2>
          <div className='ck-sched-page-sub'>
            <span>{t('北京时间 UTC+8 · 按平台自动同步已启用账号并错峰执行')}</span>
            <span aria-hidden='true'>·</span>
            <RulesPopover />
          </div>
        </div>

        <div className='flex flex-wrap items-center gap-2.5'>
          <div className='ck-sched-master-pill'>
            <Switch
              checked={auto.enabled}
              disabled={store.saving}
              aria-label={t('自动执行总开关')}
              onCheckedChange={enabled => void toggleMaster(enabled === true)}
            />
            <div className='ck-sched-master-meta'>
              <StatusDot variant={auto.enabled ? 'success' : 'muted'} />
              <strong>{auto.enabled ? t('自动执行已开启') : t('已暂停')}</strong>
              {auto.enabled && nextRun ? (
                <span className='text-muted-foreground'>{`· ${t('下次 {time}', { time: beijingScheduleTime(nextRun) })}`}</span>
              ) : null}
            </div>
          </div>

          <Button
            size='sm'
            disabled={store.saving || entries.length >= 10 || !options.some(option => option.available)}
            onClick={() => patch({ editingId: 'new' })}
          >
            {t('新建签到计划')}
          </Button>
        </div>
      </div>

      {/* L2 主次双栏（有右侧保活/旅行配置时双栏，否则自然满宽） */}
      <div className={cn('ck-sched-workspace', !asideVisible && 'is-single')}>
        <div className='ck-sched-primary-col'>
          <section>
            <div className='ck-sched-sec-head'>
              <h3 className='ck-sched-sec-title'>
                <span>{t('每日签到计划')}</span>
                <span className='ck-sched-sec-count'>
                  {entries.length > 0
                    ? (totalAccounts > 0
                      ? t('{n} 个计划 · 今日已完成 {done}/{total}', { n: entries.length, done: doneAccounts, total: totalAccounts })
                      : t('{n} 个计划', { n: entries.length }))
                    : t('暂无计划')}
                </span>
              </h3>
            </div>

            <Card>
              {!auto.enabled && entries.length > 0 ? (
                <div className='border-b border-hairline bg-surface-2 px-4 py-2 text-xs text-muted-foreground'>
                  {t('签到与补签计划已暂停，配置仍保留；手动执行与插件自动任务不受总开关影响。')}
                </div>
              ) : null}

              {entries.length > 0 ? (
                entries.map(entry => (
                  <SchedulePlanBlock key={entry.id} entry={entry} options={options} masterOn={auto.enabled} />
                ))
              ) : (
                <div className='flex flex-wrap items-center justify-between gap-3 px-4 py-6'>
                  <div>
                    <div className='text-[13px] font-medium text-foreground'>{t('还没有签到计划')}</div>
                    <p className='m-0 mt-0.5 text-xs text-muted-foreground'>{t('新建计划并勾选参与签到的平台和默认时间即可自动执行。')}</p>
                  </div>
                  {!options.some(option => option.available) ? (
                    <Button variant='outline' size='sm' onClick={() => window.wbApp?.showPage?.('plugins')}>
                      {t('去插件页安装签到能力')}
                    </Button>
                  ) : (
                    <Button variant='outline' size='sm' disabled={store.saving} onClick={() => patch({ editingId: 'new' })}>
                      {t('新建签到计划')}
                    </Button>
                  )}
                </div>
              )}
            </Card>
          </section>

          <CheckinPluginTasks center={center} variant='section' expanded />
        </div>

        {asideVisible ? <CheckinScheduleAside center={center} /> : null}
      </div>

      <CheckinScheduleEditor entries={entries} options={options} defaultRetryTime={auto.defaultRetryTime || '00:10'} />
    </div>
  )
}
