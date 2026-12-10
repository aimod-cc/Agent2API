import * as React from 'react'
import { Button, Card, Input, Switch } from '@ui'
import { patch, saveTravel, runTravelNow, store } from './checkin-store'
import { formatTime, type CheckinCenter } from './checkin-types'
import { t } from '../i18n'
import { KeepaliveAside } from './checkin-schedule-keepalive'
import { CheckinPluginTasks } from './checkin-plugin-tasks'

/* ─── 猫猫旅行排程（兼容非 WASM 旧引擎）────────────────── */

function TravelPanel({ center }: { center: CheckinCenter }): React.ReactElement {
  const travel = center.travel
  const times = travel.times ?? []
  const fired = travel.firedToday ?? []
  const draft = store.travelTimesDraft
  const text = draft ?? times.join(', ')
  const dirty = draft !== null && draft.replace(/\s+/g, '') !== times.join(',')
  const last = travel.lastResult
  const actions = Array.isArray(last?.actions) ? last.actions : []
  const isPaused = travel.available === false
  const failed = Number(last?.failed) || 0

  const submit = () => {
    const list = String(text)
      .split(/[,，\s]+/)
      .map(item => item.trim())
      .filter(Boolean)
    void saveTravel({ times: list })
  }

  return (
    <section className='ck-ka-aside'>
      <div className='ck-sched-sec-head'>
        <h3 className='ck-sched-sec-title'>{t('猫猫旅行定时排程')}</h3>
        <Button
          size='xs'
          variant='ghost'
          disabled={travel.running || isPaused || store.saving}
          onClick={() => void runTravelNow()}
        >
          {travel.running ? t('巡检中…') : t('立即巡检全部')}
        </Button>
      </div>
      <Card>
        <div className='ck-ka-section'>
          {isPaused ? (
            <div className='mb-3 rounded-sm bg-surface-2 px-2.5 py-2 text-xs text-muted-foreground'>
              {t('自动巡检已暂停：{reason}', { reason: travel.pausedReason ?? '' })}
            </div>
          ) : null}
          <div className='flex items-center justify-between gap-3'>
            <div className='min-w-0'>
              <div className='text-[13px] font-medium'>{t('自动巡检开关')}</div>
              <div className='text-[11.5px] text-muted-foreground'>
                {travel.enabled ? t('按下方时刻自动巡检') : t('未开启自动巡检（仍可手动巡检）')}
              </div>
            </div>
            <Switch
              checked={travel.enabled}
              disabled={store.saving}
              onCheckedChange={checked => void saveTravel({ enabled: checked === true })}
            />
          </div>
        </div>
        <div className='ck-ka-section'>
          <div className='ck-ka-label-row'>
            <span className='ck-ka-label'>{t('巡检时刻')}</span>
            <span className='text-[11px] text-muted-foreground'>{t('北京时间 · 逗号分隔')}</span>
          </div>
          <div className='flex items-center gap-2'>
            <Input
              className='min-w-0 flex-1 font-mono text-xs'
              placeholder='09:00, 21:00'
              value={text}
              disabled={store.saving}
              onChange={event => patch({ travelTimesDraft: event.currentTarget.value })}
            />
            <Button size='sm' variant='outline' disabled={!dirty || store.saving} onClick={submit}>
              {t('保存')}
            </Button>
          </div>
          {fired.length ? (
            <p className='m-0 mt-1.5 text-[11.5px] text-muted-foreground'>
              {t('今天已执行：{times}', { times: fired.join(' / ') })}
            </p>
          ) : null}
          {last && (actions.length > 0 || last.error) ? (
            <p className='m-0 mt-2 text-[11.5px] leading-relaxed text-muted-foreground'>
              {last.error ? t('巡检失败：{reason}', { reason: last.error }) : (
                <>
                  {t('上一轮（{time}）：{n} 个动作，+{credit} 积分', {
                    time: last.at ? formatTime(last.at) : '',
                    n: actions.length,
                    credit: Number(last.credit) || 0,
                  })}
                  {failed > 0 ? ` · ${t('失败 {n}', { n: failed })}` : ''}
                </>
              )}
            </p>
          ) : null}
        </div>
      </Card>
    </section>
  )
}

export function hasScheduleAside(center: CheckinCenter): boolean {
  const panels = new Set(center.adminPanels ?? [])
  return panels.has('daily_keepalive')
    || (panels.has('growth_tasks') && center.travel.engine !== 'wasm_tasks')
}

export function CheckinScheduleAside({ center }: { center: CheckinCenter }): React.ReactElement | null {
  const panels = new Set(center.adminPanels ?? [])
  const showKeepalive = panels.has('daily_keepalive')
  const showTravel = panels.has('growth_tasks') && center.travel.engine !== 'wasm_tasks'
  if (!showKeepalive && !showTravel) return null
  return (
    <aside className='ck-sched-aside-col'>
      {showKeepalive ? <KeepaliveAside center={center} /> : null}
      {showTravel ? <TravelPanel center={center} /> : null}
    </aside>
  )
}

/** 兼容入口：若外部直接渲染附加任务区，复用同一套卡片与列表 */
export function CheckinScheduleExtras({ center }: { center: CheckinCenter }): React.ReactElement | null {
  const aside = CheckinScheduleAside({ center })
  if (!aside && !center.pluginTasks?.length) return null
  return (
    <section className='ck-schedule-extras'>
      {aside}
      <CheckinPluginTasks center={center} variant='section' expanded />
    </section>
  )
}
