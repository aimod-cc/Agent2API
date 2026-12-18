import * as React from 'react'
import {
  Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Input, MetricCard, MultiSelect, Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Field, FieldGroup, FieldLabel,
} from '@ui'
import { t } from '../i18n'
import { numberText, type AccountRecord } from './accounts-shared'
import { providerOf } from './accounts-domain'
import type {
  LimiterCondition, LimiterMetric, LimiterTimeRange, LimiterTimeSchedule, LimiterTimeScheduleMode,
  LimiterWindow, QuotaSource,
} from './accounts-limiter-types'
import { metricLabel, modelsOf, sourceIdentity, sourceLabel, sourcesOf } from './accounts-limiter-model'
import { isCreditUnit, usageUnitLabel } from '../../../ui-shared/usage-readings'

const RESET_OPTIONS: Array<{ value: LimiterWindow['reset']; label: () => string }> = [
  { value: 'fixed', label: () => t('固定周期') },
  { value: 'rolling', label: () => t('滚动窗口') },
  { value: 'daily', label: () => t('自然日') },
  { value: 'weekly', label: () => t('自然周') },
  { value: 'monthly', label: () => t('自然月') },
  { value: 'total', label: () => t('生效至到期累计（不自动回满）') },
]

const WEEKDAYS: Array<{ day: number; label: () => string }> = [
  { day: 1, label: () => t('周一') },
  { day: 2, label: () => t('周二') },
  { day: 3, label: () => t('周三') },
  { day: 4, label: () => t('周四') },
  { day: 5, label: () => t('周五') },
  { day: 6, label: () => t('周六') },
  { day: 7, label: () => t('周日') },
]

const START_HHMM_RE = /^([01]\d|2[0-3]):([0-5]\d)$/
const END_HHMM_RE = /^(([01]\d|2[0-3]):([0-5]\d)|24:00)$/

function offsetZoneValue(offset: number | null | undefined): string {
  if (offset === 480) return 'beijing'
  if (offset === 0) return 'utc'
  if (typeof offset === 'number' && Number.isFinite(offset)) return `offset:${offset}`
  return 'local'
}

function formatOffsetLabel(offset: number): string {
  const sign = offset >= 0 ? '+' : '-'
  const abs = Math.abs(offset)
  const h = Math.floor(abs / 60)
  const m = abs % 60
  return m ? `UTC${sign}${h}:${String(m).padStart(2, '0')}` : `UTC${sign}${h}`
}

function offsetZoneLabel(offset: number | null | undefined): string {
  if (offset === 480) return t('北京时间（UTC+8）')
  if (offset === 0) return 'UTC'
  if (typeof offset === 'number' && Number.isFinite(offset)) return formatOffsetLabel(offset)
  return t('服务器本地时区')
}

function parseOffsetZone(zone: string | null): number | null {
  if (zone === 'beijing') return 480
  if (zone === 'utc') return 0
  if (zone && zone.startsWith('offset:')) {
    const parsed = Number(zone.slice(7))
    if (Number.isInteger(parsed) && parsed >= -720 && parsed <= 840) return parsed
  }
  return null
}

type Draft = {
  condition: LimiterCondition
  threshold: string
  unit: 'unit' | 'wan' | 'yi'
  period: string
  anchor: string
  end: string
}

export function defaultSchedule(): LimiterTimeSchedule {
  return {
    mode: 'exclude',
    days: [1, 2, 3, 4, 5],
    ranges: [{ start: '09:00', end: '18:00' }],
    utcOffsetMinutes: null,
  }
}

export function blankCondition(): LimiterCondition {
  return { join: 'or', sourceId: 'local', models: [], metric: 'tokens', comparison: 'gte',
    threshold: 500_000, window: { reset: 'daily', utcOffsetMinutes: null } }
}

export function blankScheduleCondition(): LimiterCondition {
  return {
    join: 'or',
    sourceId: 'schedule',
    models: [],
    metric: 'time_window',
    comparison: 'gte',
    threshold: 0,
    schedule: defaultSchedule(),
  }
}

function dateInput(ms: number | undefined): string {
  if (!ms || !Number.isFinite(ms)) return ''
  const date = new Date(ms)
  return new Date(ms - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16)
}

function draftOf(condition: LimiterCondition): Draft {
  const isTime = condition.metric === 'time_window'
  const unit = condition.metric === 'tokens' && condition.threshold % 100_000_000 === 0 ? 'yi'
    : condition.metric === 'tokens' && condition.threshold % 10_000 === 0 ? 'wan' : 'unit'
  const cloned = structuredClone(condition)
  return {
    condition: {
      ...cloned,
      window: isTime ? null : (cloned.window || cloned.source?.window),
      schedule: isTime ? (cloned.schedule || defaultSchedule()) : cloned.schedule,
      sourceId: isTime
        ? 'schedule'
        : (cloned.sourceId || (cloned.metric === 'tokens' || cloned.metric === 'requests' ? 'local' : 'account')),
    },
    unit,
    threshold: String((condition.threshold || 0) / (unit === 'yi' ? 100_000_000 : unit === 'wan' ? 10_000 : 1)),
    period: String(((condition.window || condition.source?.window)?.seconds || 3600) / 3600),
    anchor: dateInput((condition.window || condition.source?.window)?.startsAt),
    end: dateInput((condition.window || condition.source?.window)?.endsAt),
  }
}

function metricsFor(source: QuotaSource | undefined): LimiterMetric[] {
  if (source?.id === 'schedule') return ['time_window']
  if (!source || source.id === 'local' || source.localOnly) return ['tokens', 'requests']
  if (source.id === 'account') return ['remaining']
  const result: LimiterMetric[] = []
  if (!source.unlimited) {
    if (source.remaining !== null && source.remaining !== undefined) result.push('remaining')
    if (source.used !== null && source.used !== undefined) result.push('used')
    if (source.remainingPercent !== null && source.remainingPercent !== undefined || (source.total || 0) > 0) {
      result.push('remaining_percent', 'used_percent')
    }
  }
  if (source.window) result.push('tokens', 'requests')
  return result.length ? result : ['tokens', 'requests']
}

export function LimiterConditionDialog({ account, provider, value, allowBalance = true, onSave, onClose }: {
  account?: AccountRecord
  provider?: string
  value: LimiterCondition
  allowBalance?: boolean
  onSave: (condition: LimiterCondition) => void
  onClose: () => void
}) {
  const [draft, setDraft] = React.useState(() => draftOf(value))
  const [error, setError] = React.useState('')
  const condition = draft.condition
  const isTime = condition.metric === 'time_window'
  const schedule = condition.schedule || defaultSchedule()
  const providerId = account ? providerOf(account) : String(provider || '')
  const sources = sourcesOf(account, providerId).filter(source =>
    source.id === 'schedule'
    || ((allowBalance || source.id === 'local')
      && (providerId !== 'codearts' || source.id === 'account' || isCreditUnit(source.unit || ''))))
  if (condition.source && !sources.some(source => source.id === condition.sourceId)) sources.push(condition.source)
  const source = sources.find(source => source.id === condition.sourceId)
  const aggregate = !isTime ? sources.find(source => source.id === 'account' && isCreditUnit(source.unit || '')) : undefined
  const plans = [...new Map(sources.filter(source => source.planId).map(source => [source.planId!, source.planName || source.planId!])).entries()]
  const plan = source?.planId || ''
  const options = sources.filter(source => source.id === 'account' || source.id === 'schedule' || (plan ? source.planId === plan : !source.planId))
  const local = condition.metric === 'tokens' || condition.metric === 'requests'
  const convertedThreshold = Number(draft.threshold) * (draft.unit === 'yi' ? 100_000_000 : draft.unit === 'wan' ? 10_000 : 1)
  const thresholdPreview = condition.metric === 'tokens' && draft.unit !== 'unit' && draft.threshold.trim()
    && Number.isSafeInteger(convertedThreshold) && convertedThreshold > 0 ? convertedThreshold.toLocaleString('en-US') : ''
  const aggregateView = aggregate?.unlimited ? t('不限') : aggregate?.remaining == null ? t('暂无读数')
    : `${numberText(aggregate.remaining)} ${t('积分')}`
  const modelOptions = source?.models?.length
    ? source.models.map(model => ({ value: model, label: model })) : modelsOf(account, providerId)
  for (const model of condition.models) if (!modelOptions.some(option => option.value === model)) modelOptions.push({ value: model, label: model })
  const metrics = [...new Set([...metricsFor(source), condition.metric])]
    .filter(metric => providerOf(account) !== 'codearts' || metric !== 'tokens' && metric !== 'requests')
  const update = (next: Partial<LimiterCondition>) => {
    setError('')
    setDraft(current => ({ ...current, condition: { ...current.condition, ...next } }))
  }
  const updateSchedule = (patch: Partial<LimiterTimeSchedule>) => {
    update({ schedule: { ...schedule, ...patch } })
  }
  const toggleDay = (day: number) => {
    const active = schedule.days.length ? schedule.days : [1, 2, 3, 4, 5, 6, 7]
    const next = active.includes(day) ? active.filter(item => item !== day) : [...active, day].sort((a, b) => a - b)
    if (!next.length) return
    updateSchedule({ days: next.length === 7 ? [] : next })
  }
  const updateRange = (index: number, patch: Partial<LimiterTimeRange>) => {
    const ranges = schedule.ranges.map((item, i) => i === index ? { ...item, ...patch } : item)
    updateSchedule({ ranges })
  }
  const addRange = () => {
    if (schedule.ranges.length >= 12) return
    updateSchedule({ ranges: [...schedule.ranges, { start: '19:00', end: '22:00' }] })
  }
  const removeRange = (index: number) => {
    if (schedule.ranges.length <= 1) return
    updateSchedule({ ranges: schedule.ranges.filter((_, i) => i !== index) })
  }
  const selectSource = (id: string) => {
    const nextSource = sources.find(item => item.id === id)
    if (!nextSource) return
    if (id === 'schedule') {
      setDraft(draftOf({
        ...condition,
        sourceId: 'schedule',
        source: null,
        metric: 'time_window',
        comparison: 'gte',
        threshold: 0,
        window: null,
        schedule: condition.schedule || defaultSchedule(),
      }))
      setError('')
      return
    }
    const metric = nextSource.localOnly || nextSource.localEstimate ? 'tokens' : metricsFor(nextSource)[0]
    const threshold = metric === 'tokens' ? nextSource.total || 500_000 : metric.endsWith('percent') ? 5 : 1
    setDraft(draftOf({ ...condition, sourceId: id, source: sourceIdentity(nextSource),
      models: nextSource.models?.length === 1 ? nextSource.models.slice() : [], metric,
      comparison: metric.startsWith('remaining') ? 'lte' : 'gte', threshold,
      window: nextSource.window || { reset: 'daily', utcOffsetMinutes: null },
      schedule: null,
    }))
    setError('')
  }
  const save = () => {
    if (isTime) {
      const ranges = (schedule.ranges || []).map(range => ({ start: range.start.trim(), end: range.end.trim() }))
      if (!ranges.length) {
        setError(t('周期时段至少需要配置 1 个时间段')); return
      }
      if (ranges.length > 12) {
        setError(t('周期时段最多支持 12 个时间段')); return
      }
      for (const range of ranges) {
        if (!START_HHMM_RE.test(range.start) || !END_HHMM_RE.test(range.end)) {
          setError(t('时间格式必须为 HH:MM（结束时间支持 24:00）')); return
        }
        if (range.start === range.end) {
          setError(t('时间段的开始时间与结束时间不能相同')); return
        }
      }
      const days = [...new Set((schedule.days || []).filter(day => day >= 1 && day <= 7))].sort((a, b) => a - b)
      onSave({
        ...condition,
        sourceId: 'schedule',
        source: null,
        metric: 'time_window',
        comparison: 'gte',
        threshold: 0,
        window: null,
        schedule: {
          mode: schedule.mode || 'exclude',
          days: days.length === 7 ? [] : days,
          ranges,
          utcOffsetMinutes: schedule.utcOffsetMinutes ?? null,
        },
      })
      return
    }
    const raw = Number(draft.threshold)
    const threshold = condition.metric === 'tokens'
      ? Math.round(raw * (draft.unit === 'yi' ? 100_000_000 : draft.unit === 'wan' ? 10_000 : 1)) : raw
    if (!draft.threshold.trim() || !Number.isFinite(threshold) || threshold < 0) {
      setError(t('限制阈值必须是非负有限数字')); return
    }
    if (local && (!Number.isSafeInteger(threshold) || threshold <= 0)) {
      setError(t('本地消耗上限必须是大于 0 的安全整数')); return
    }
    if (condition.metric.endsWith('percent') && threshold > 100) {
      setError(t('百分比阈值必须在 0~100 之间')); return
    }
    let window = condition.window
    if (local) {
      window = { ...window, reset: window?.reset || 'daily' }
      if (window.reset === 'fixed' || window.reset === 'rolling') {
        const seconds = Math.round(Number(draft.period) * 3600)
        if (!Number.isFinite(seconds) || seconds < 60 || seconds > 2_678_400) {
          setError(t('统计窗口必须是 1 分钟~31 天')); return
        }
        window.seconds = seconds
      }
      if (window.reset === 'total' || window.reset === 'fixed') {
        window.startsAt = draft.anchor ? new Date(draft.anchor).getTime() : 0
        window.endsAt = draft.end ? new Date(draft.end).getTime() : 0
        if (!Number.isFinite(window.startsAt) || !Number.isFinite(window.endsAt)
          || window.endsAt > 0 && window.endsAt <= window.startsAt) {
          setError(t('统计结束时间必须晚于开始时间')); return
        }
      }
    }
    onSave({ ...condition, threshold, window, schedule: null,
      source: source && source.id !== 'account' && source.id !== 'local' && source.id !== 'schedule' ? sourceIdentity(source) : null,
    })
  }

  const activeDays = schedule.days.length ? schedule.days : [1, 2, 3, 4, 5, 6, 7]

  return <Dialog open onOpenChange={next => { if (!next) onClose() }}>
    <DialogContent className='w-[min(680px,calc(100vw-48px))]' showCloseButton overlayForceRender>
      <DialogHeader><DialogTitle>{t('编辑限制条件')}</DialogTitle></DialogHeader>
      <DialogBody className='space-y-3'>
        {plans.length ? <Field orientation='horizontal' className='field-row'>
          <FieldLabel>{t('套餐')}</FieldLabel>
          <Select value={plan} onValueChange={id => {
            const next = sources.find(source => id ? source.planId === id : !source.planId)
            if (next) selectSource(next.id)
          }}>
            <SelectTrigger className='min-w-0 flex-1'><SelectValue>{plans.find(([id]) => id === plan)?.[1] || t('通用额度／本地保护')}</SelectValue></SelectTrigger>
            <SelectContent>
              <SelectItem value=''>{t('通用额度／本地保护')}</SelectItem>
              {plans.map(([id, label]) => <SelectItem key={id} value={id}>{label}</SelectItem>)}
            </SelectContent>
          </Select>
        </Field> : null}
        <Field orientation='horizontal' className='field-row'>
          <FieldLabel>{t('限制类型')}</FieldLabel>
          <Select value={condition.sourceId || 'account'} onValueChange={id => { if (id) selectSource(id) }}>
            <SelectTrigger className='min-w-0 flex-1'><SelectValue>{sourceLabel(source, condition.sourceId || 'account')}</SelectValue></SelectTrigger>
            <SelectContent>{options.map(item => <SelectItem key={item.id} value={item.id}>
              {sourceLabel(item)}
            </SelectItem>)}</SelectContent>
          </Select>
        </Field>
        {aggregate ? <MetricCard className='space-y-2'>
          <div className='flex flex-wrap items-center gap-2'>
            <span className='text-xs text-subtle'>{t('总积分')}</span>
            <span className='text-[13px] font-semibold tabular-nums'>{aggregateView}</span>
            <Button variant='outline' size='sm' className='ml-auto'
              disabled={source?.id === aggregate.id && condition.metric === 'remaining'}
              onClick={() => selectSource(aggregate.id)}>{t('按总积分设置限制')}</Button>
          </div>
          <p className='detail'>{t('总积分是当前可用积分的汇总，与余额列一致；不重复累加汇总行，不包含 Token、次数或其他单位的额度。')}</p>
        </MetricCard> : null}
        <Field orientation='horizontal' className='field-row'>
          <FieldLabel>{t('模型范围')}</FieldLabel>
          <MultiSelect value={condition.models} options={modelOptions}
            onValueChange={models => update({ models })} placeholder={source?.models?.length ? t('该额度中的全部模型') : t('全部模型')}
            className='min-w-0 flex-1' aria-label={t('模型范围')} />
        </Field>
        {isTime ? <>
          <Field orientation='horizontal' className='field-row'>
            <FieldLabel>{t('时段模式')}</FieldLabel>
            <Select value={schedule.mode} onValueChange={mode => updateSchedule({ mode: mode as LimiterTimeScheduleMode })}>
              <SelectTrigger className='min-w-0 flex-1'><SelectValue>
                {schedule.mode === 'allow' ? t('仅在所选时段可用（其余时段触发限制）') : t('所选时段内触发限制（如避开高峰）')}
              </SelectValue></SelectTrigger>
              <SelectContent>
                <SelectItem value='exclude'>{t('所选时段内触发限制（如避开高峰）')}</SelectItem>
                <SelectItem value='allow'>{t('仅在所选时段可用（其余时段触发限制）')}</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <Field orientation='horizontal' className='field-row items-start'>
            <FieldLabel className='pt-1'>{t('生效星期')}</FieldLabel>
            <div className='min-w-0 flex-1 space-y-2'>
              <div className='flex flex-wrap gap-1.5'>
                <Button type='button' variant={schedule.days.length === 0 ? 'default' : 'outline'} size='xs'
                  onClick={() => updateSchedule({ days: [] })}>{t('每天')}</Button>
                <Button type='button' variant={schedule.days.join(',') === '1,2,3,4,5' ? 'default' : 'outline'} size='xs'
                  onClick={() => updateSchedule({ days: [1, 2, 3, 4, 5] })}>{t('工作日')}</Button>
                <Button type='button' variant={schedule.days.join(',') === '6,7' ? 'default' : 'outline'} size='xs'
                  onClick={() => updateSchedule({ days: [6, 7] })}>{t('周末')}</Button>
              </div>
              <div className='flex flex-wrap gap-1.5'>
                {WEEKDAYS.map(({ day, label }) => {
                  const selected = activeDays.includes(day)
                  return <Button key={day} type='button' variant={selected ? 'secondary' : 'outline'} size='xs'
                    onClick={() => toggleDay(day)}>{label()}</Button>
                })}
              </div>
            </div>
          </Field>
          <Field orientation='horizontal' className='field-row items-start'>
            <FieldLabel className='pt-1.5'>{t('时间段')}</FieldLabel>
            <div className='min-w-0 flex-1 space-y-2'>
              {schedule.ranges.map((range, index) => <div key={index} className='flex flex-wrap items-center gap-2'>
                <Input type='time' value={range.start} className='w-[125px]' aria-label={t('开始时间')}
                  onChange={event => updateRange(index, { start: event.currentTarget.value })} />
                <span className='text-xs text-muted-foreground'>–</span>
                <Input type={range.end === '24:00' ? 'text' : 'time'} value={range.end} className='w-[125px]' aria-label={t('结束时间')}
                  onChange={event => updateRange(index, { end: event.currentTarget.value })} />
                <Button type='button' variant='ghost' size='xs' disabled={schedule.ranges.length <= 1}
                  onClick={() => removeRange(index)}>{t('删除')}</Button>
              </div>)}
              {schedule.ranges.length < 12 ? <Button type='button' variant='outline' size='xs' onClick={addRange}>
                {t('＋ 添加时间段')}
              </Button> : null}
            </div>
          </Field>
          <Field orientation='horizontal' className='field-row'>
            <FieldLabel>{t('生效时区')}</FieldLabel>
            <Select value={offsetZoneValue(schedule.utcOffsetMinutes)}
              onValueChange={zone => updateSchedule({ utcOffsetMinutes: parseOffsetZone(zone) })}>
              <SelectTrigger className='min-w-[190px]'><SelectValue>
                {offsetZoneLabel(schedule.utcOffsetMinutes)}
              </SelectValue></SelectTrigger>
              <SelectContent>
                <SelectItem value='local'>{t('服务器本地时区')}</SelectItem>
                <SelectItem value='beijing'>{t('北京时间（UTC+8）')}</SelectItem>
                <SelectItem value='utc'>UTC</SelectItem>
                {typeof schedule.utcOffsetMinutes === 'number' && schedule.utcOffsetMinutes !== 480 && schedule.utcOffsetMinutes !== 0
                  ? <SelectItem value={`offset:${schedule.utcOffsetMinutes}`}>{formatOffsetLabel(schedule.utcOffsetMinutes)}</SelectItem>
                  : null}
              </SelectContent>
            </Select>
          </Field>
          <p className='detail'>{t('支持配置多个时间段及跨午夜时段（如 22:00–06:00）；到达边界时刻后路由会自动恢复，无需重启。')}</p>
        </> : <>
          <Field orientation='horizontal' className='field-row'>
            <FieldLabel>{t('限制指标')}</FieldLabel>
            <Select value={condition.metric} onValueChange={metric => {
              if (!metric) return
              update({ metric: metric as LimiterMetric, comparison: metric.startsWith('remaining') ? 'lte' : 'gte' })
              setDraft(current => ({ ...current, threshold: '', unit: 'unit' }))
            }}>
              <SelectTrigger className='min-w-[190px]'><SelectValue>{metricLabel(condition.metric)}</SelectValue></SelectTrigger>
              <SelectContent>{metrics.map(metric => <SelectItem key={metric} value={metric}>{metricLabel(metric)}</SelectItem>)}</SelectContent>
            </Select>
          </Field>
          <FieldGroup orientation='horizontal' className='field-row'>
            <span className='text-[12.5px] text-subtle'>{t('触发条件')}</span>
            <Select value={condition.comparison} onValueChange={comparison => update({ comparison: comparison as LimiterCondition['comparison'] })}>
              <SelectTrigger className='w-[92px]' aria-label={t('触发条件')}><SelectValue>{condition.comparison === 'lt' ? '<' : condition.comparison === 'lte' ? '≤' : '≥'}</SelectValue></SelectTrigger>
              <SelectContent><SelectItem value='lt'>{'<'}</SelectItem><SelectItem value='lte'>≤</SelectItem><SelectItem value='gte'>≥</SelectItem></SelectContent>
            </Select>
            <Input type='number' min={0} className='max-w-[160px]' value={draft.threshold}
              onChange={event => setDraft({ ...draft, threshold: event.currentTarget.value })} placeholder={t('阈值')} aria-label={t('阈值')} />
            {condition.metric === 'tokens' ? <Select value={draft.unit} onValueChange={unit => setDraft({ ...draft, unit: unit as Draft['unit'] })}>
              <SelectTrigger className='w-[84px]' aria-label={t('Token 单位')}><SelectValue>{draft.unit === 'yi' ? t('亿') : draft.unit === 'wan' ? t('万') : t('个')}</SelectValue></SelectTrigger>
              <SelectContent><SelectItem value='yi'>{t('亿')}</SelectItem><SelectItem value='wan'>{t('万')}</SelectItem><SelectItem value='unit'>{t('个')}</SelectItem></SelectContent>
            </Select> : <span className='detail'>{condition.metric.endsWith('percent') ? '%' : condition.metric === 'requests' ? t('次') : usageUnitLabel(source?.unit || '', t)}</span>}
          </FieldGroup>
          {thresholdPreview ? <p className='detail'>{t('实际阈值：{value} Token', { value: thresholdPreview })}</p> : null}
          {local ? <>
            <Field orientation='horizontal' className='field-row'>
              <FieldLabel>{t('统计周期')}</FieldLabel>
              <Select value={condition.window?.reset || 'daily'} onValueChange={reset => update({ window: { ...condition.window, reset: reset as LimiterWindow['reset'] } })}>
                <SelectTrigger className='min-w-0 flex-1'><SelectValue>{RESET_OPTIONS.find(option => option.value === (condition.window?.reset || 'daily'))!.label()}</SelectValue></SelectTrigger>
                <SelectContent>{RESET_OPTIONS.map(option => <SelectItem key={option.value} value={option.value}>{option.label()}</SelectItem>)}</SelectContent>
              </Select>
            </Field>
            {condition.window?.reset === 'fixed' || condition.window?.reset === 'rolling' ? <Field orientation='horizontal' className='field-row'>
              <FieldLabel>{t('窗口长度')}</FieldLabel>
              <Input type='number' min={1 / 60} max={744} step='any' value={draft.period} className='max-w-[130px]'
                onChange={event => setDraft({ ...draft, period: event.currentTarget.value })} /><span className='detail'>{t('小时')}</span>
            </Field> : null}
            {condition.window?.reset === 'total' || condition.window?.reset === 'fixed' ? <>
              <Field orientation='horizontal' className='field-row'><FieldLabel>{t('累计起点')}</FieldLabel><Input type='datetime-local' value={draft.anchor}
                onChange={event => setDraft({ ...draft, anchor: event.currentTarget.value })} className='min-w-0 flex-1' /></Field>
              <Field orientation='horizontal' className='field-row'><FieldLabel>{t('到期时间')}</FieldLabel><Input type='datetime-local' value={draft.end}
                onChange={event => setDraft({ ...draft, end: event.currentTarget.value })} className='min-w-0 flex-1' /></Field>
            </> : null}
            {['daily', 'weekly', 'monthly'].includes(condition.window?.reset || 'daily') ? <Field orientation='horizontal' className='field-row'>
              <FieldLabel>{t('重置时区')}</FieldLabel>
              <Select value={condition.window?.utcOffsetMinutes === 480 ? 'beijing' : condition.window?.utcOffsetMinutes === 0 ? 'utc' : 'local'}
                onValueChange={zone => update({ window: { ...condition.window, reset: condition.window?.reset || 'daily', utcOffsetMinutes: zone === 'beijing' ? 480 : zone === 'utc' ? 0 : null } })}>
                <SelectTrigger className='min-w-[190px]'><SelectValue>{condition.window?.utcOffsetMinutes === 480 ? t('北京时间（UTC+8）') : condition.window?.utcOffsetMinutes === 0 ? 'UTC' : t('服务器本地时区')}</SelectValue></SelectTrigger>
                <SelectContent><SelectItem value='local'>{t('服务器本地时区')}</SelectItem><SelectItem value='beijing'>{t('北京时间（UTC+8）')}</SelectItem><SelectItem value='utc'>UTC</SelectItem></SelectContent>
              </Select>
            </Field> : null}
          </> : null}
          <p className='detail'>{local
            ? t('本地统计只包含经过本网关的请求，不等于上游账单；清理请求日志不会清零。套餐选择用于限定保护范围，不会强制上游扣指定套餐。')
            : t('按上游额度查询的读数判定；模型共用同一个额度池时，选择模型不会拆分该池余额。')}</p>
          {local && modelOptions.length > 0 ? <p className='detail'>{t('选中多个模型时，每个模型单独累计、单独比较阈值；不合并用量。')}</p> : null}
          {source?.localEstimate ? <p className='detail text-warning'>{t('上游没有提供此额度的分桶用量，当前使用本地估算保护；在其他客户端产生的消耗不会计入。')}</p> : null}
          {source?.channel && source.channel !== String(account?.quotaChannel || account?.zcodePlan || '') ? <p className='detail text-warning'>
            {t('此额度不属于账号当前使用的通道，切换到对应通道后才参与判定。')}
          </p> : null}
        </>}
        {error ? <p className='detail text-destructive'>{error}</p> : null}
      </DialogBody>
      <DialogFooter><Button variant='outline' onClick={onClose}>{t('取消')}</Button><Button onClick={save}>{t('保存条件')}</Button></DialogFooter>
    </DialogContent>
  </Dialog>
}
