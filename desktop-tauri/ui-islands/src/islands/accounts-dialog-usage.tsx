/**
 * 账号设置弹窗的「查询设置」段：每账号的自动余额查询间隔与失败重试。
 *
 * 独立成文件的原因：accounts-dialogs.tsx 已超过单文件行数约定，这一段是完整
 * 的功能块（状态草稿 + 校验 + 渲染），放进去只会继续膨胀。
 *
 * ── 全局任务已退役，间隔是每账号自己的 ────────────────────────
 * 全局「定时查询积分」任务删除后，余额查询按账号各自的间隔到期触发
 * （`core::usage_query` 的心跳循环），本段就是那个间隔的唯一配置入口。保存走
 * PATCH /api/accounts 的 `usageQuery` 键（后端 `apply_patch` 归一化校验），
 * 界面的单位选择（秒 / 分钟 / 小时）只是输入辅助，落库一律是**秒**。
 *
 * ── 「余额不足处理」已迁走 ──────────────────────────────────
 * 原先这里的「余额不足时 + 余额阈值」两行升级成了独立的「限制器」段
 * （余额 / Token 规则列表，见 accounts-dialog-limiter.tsx 与后端
 * `core::limiter`）—— 它是限制器的余额规则，配置入口不再在本段。
 */

import * as React from 'react'
import {
  Button,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Field,
  FieldGroup,
  FieldLabel,
} from '@ui'
import { t } from '../i18n'
import { type AccountRecord } from './accounts-shared'
import { UsageScheduleDialog } from './settings-usage-schedule'
import {
  usageQueryOf, normalizeUsageScheduleMode, USAGE_QUERY_MAX_SECONDS, USAGE_QUERY_MIN_SECONDS,
  USAGE_QUERY_MAX_RETRIES, USAGE_QUERY_MAX_TIMEOUT, USAGE_QUERY_DEFAULT_TIMEOUT,
  type UsageQuerySettings, type UsageScheduleMode,
} from '../../../ui-shared/usage-query-settings'

/** 间隔输入的单位（界面辅助；落库统一换算成秒） */
type IntervalUnit = 'seconds' | 'minutes' | 'hours'

const UNIT_MS: Record<IntervalUnit, number> = { seconds: 1, minutes: 60, hours: 3600 }

/** 「查询设置」段的草稿：数字输入框以字符串中转（输入中途允许为空 / 非法） */
export type UsageDraft = {
  enabled: boolean
  intervalInput: string
  unit: IntervalUnit
  retriesInput: string
  timeoutInput?: string
  scheduleMode?: UsageScheduleMode
}

/** 把秒数拆成「数字 + 最大可整除的单位」（900 秒 → 15 分钟）；0 → 10 分钟缺省 */
function splitInterval(seconds: number): { value: string; unit: IntervalUnit } {
  if (seconds > 0 && seconds % 3600 === 0) return { value: String(seconds / 3600), unit: 'hours' }
  if (seconds > 0 && seconds % 60 === 0) return { value: String(seconds / 60), unit: 'minutes' }
  if (seconds > 0) return { value: String(seconds), unit: 'seconds' }
  return { value: '10', unit: 'minutes' }
}

/** 账号现有配置 → 草稿（读侧缺省：开启、10 分钟 —— 见 accounts-domain） */
export function usageDraftOf(account: AccountRecord | null | undefined): UsageDraft {
  const { enabled, interval, retries, timeoutSeconds, scheduleMode } = usageQueryOf(account)
  // 关着的时候间隔输入给个 10 分钟的落点值：重新拨开时不用面对空输入框
  const intervalDraft = splitInterval(enabled ? interval : 0)
  return {
    enabled,
    intervalInput: intervalDraft.value,
    unit: intervalDraft.unit,
    retriesInput: String(retries),
    timeoutInput: String(timeoutSeconds || USAGE_QUERY_DEFAULT_TIMEOUT),
    scheduleMode: normalizeUsageScheduleMode(scheduleMode),
  }
}

export type UsageChanges =
  | { error: string }
  | { patch: { usageQuery?: UsageQuerySettings } }

/** 草稿转成完整查询配置；批量设置不与某一条账号的现值比较。 */
export function readUsageDraft(draft: UsageDraft):
  | { error: string }
  | { value: UsageQuerySettings } {
  const retries = Number(draft.retriesInput)
  if (!draft.retriesInput.trim() || !Number.isInteger(retries) || retries < 0 || retries > USAGE_QUERY_MAX_RETRIES) {
    return { error: t('失败重试次数必须是 0~{max} 的整数', { max: USAGE_QUERY_MAX_RETRIES }) }
  }
  const timeoutSeconds = Number(draft.timeoutInput ?? USAGE_QUERY_DEFAULT_TIMEOUT)
  if (!Number.isInteger(timeoutSeconds) || timeoutSeconds < 15 || timeoutSeconds > USAGE_QUERY_MAX_TIMEOUT) {
    return { error: t('整轮查询时限必须是 15~180 秒的整数') }
  }
  const scheduleMode = normalizeUsageScheduleMode(draft.scheduleMode)
  if (!draft.enabled) return { value: { enabled: false, interval: 0, retries, timeoutSeconds, scheduleMode } }
  const input = Number(draft.intervalInput)
  const seconds = Math.round(input * UNIT_MS[draft.unit])
  if (!Number.isFinite(input) || input <= 0) return { error: t('请填写查询间隔') }
  if (seconds < USAGE_QUERY_MIN_SECONDS || seconds > USAGE_QUERY_MAX_SECONDS) {
    return { error: t('查询间隔必须是 {min} 秒 ~ 24 小时', { min: USAGE_QUERY_MIN_SECONDS }) }
  }
  return { value: { enabled: true, interval: seconds, retries, timeoutSeconds, scheduleMode } }
}

/** 相同配置不提交，非法间隔先于保存返回错误。 */
export function readUsageChanges(account: AccountRecord, draft: UsageDraft): UsageChanges | null {
  const result = readUsageDraft(draft)
  if ('error' in result) return result
  const { enabled, interval, retries, timeoutSeconds, scheduleMode } = result.value
  const current = usageQueryOf(account)
  const nextMode = normalizeUsageScheduleMode(scheduleMode)
  const currentMode = normalizeUsageScheduleMode(current.scheduleMode)
  if (
    enabled === current.enabled
    && (!enabled || (interval === current.interval && nextMode === currentMode))
    && retries === current.retries
    && timeoutSeconds === current.timeoutSeconds
  ) return null
  return {
    patch: {
      usageQuery: {
        enabled,
        interval: enabled ? interval : current.interval,
        retries,
        timeoutSeconds,
        scheduleMode: enabled ? nextMode : currentMode,
      },
    },
  }
}

/** 「查询设置」段（受控组件：草稿在弹窗手里，保存时由 readUsageChanges 汇总） */
export function UsageSettingsSection({
  draft, onChange, idPrefix = 'account-usage',
}: {
  draft: UsageDraft
  onChange: (next: UsageDraft) => void
  idPrefix?: string
}) {
  const [globalScheduleOpen, setGlobalScheduleOpen] = React.useState(false)
  const patch = (next: Partial<UsageDraft>): void => onChange({ ...draft, ...next })
  const scheduleMode = normalizeUsageScheduleMode(draft.scheduleMode)
  return (
    <>
      <Field orientation='horizontal' className='field-row mt-2.5 acct-usage-toggle'>
        <FieldLabel className='inline-flex cursor-pointer items-center gap-2.5 font-normal'>
          <Switch checked={draft.enabled} onCheckedChange={next => patch({ enabled: next === true })}
            aria-label={t('自动查询余额')} />
          <span className='text-xs text-subtle'>{t('自动查询余额（按下面的间隔自动刷新余额列的读数）')}</span>
        </FieldLabel>
      </Field>
      {draft.enabled ? (
        <>
          <FieldGroup orientation='horizontal' className='field-row mt-2.5 acct-usage-interval'>
            <Field className='contents'>
              <FieldLabel htmlFor={`${idPrefix}-interval`}>{t('查询间隔')}</FieldLabel>
              <Input id={`${idPrefix}-interval`} type='number' min={1} step={1}
                className='max-w-[110px]' value={draft.intervalInput}
                onChange={event => patch({ intervalInput: event.currentTarget.value })} />
            </Field>
            <Select value={draft.unit} onValueChange={value => patch({ unit: value as IntervalUnit })}>
              <SelectTrigger className='acct-usage-unit w-[92px]' aria-label={t('间隔单位')}>
                <SelectValue>{draft.unit === 'hours' ? t('小时') : draft.unit === 'minutes' ? t('分钟') : t('秒')}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value='seconds'>{t('秒')}</SelectItem>
                <SelectItem value='minutes'>{t('分钟')}</SelectItem>
                <SelectItem value='hours'>{t('小时')}</SelectItem>
              </SelectContent>
            </Select>
            <span className='detail'>{t('30 秒 ~ 24 小时（默认 10 分钟）')}</span>
          </FieldGroup>
          <Field orientation='horizontal' className='field-row mt-2.5 acct-usage-interval'>
            <FieldLabel htmlFor={`${idPrefix}-schedule-mode`}>{t('调度模式')}</FieldLabel>
            <Select
              value={scheduleMode}
              onValueChange={value => patch({ scheduleMode: normalizeUsageScheduleMode(value) })}
            >
              <SelectTrigger
                id={`${idPrefix}-schedule-mode`}
                className='acct-usage-schedule-mode w-auto min-w-[min(220px,100%)] max-w-full'
                aria-label={t('调度模式')}
              >
                <SelectValue>
                  {scheduleMode === 'fixed'
                    ? t('严格按固定间隔')
                    : t('遵循全局调度策略（默认）')}
                </SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value='global'>{t('遵循全局调度策略（默认）')}</SelectItem>
                <SelectItem value='fixed'>{t('严格按固定间隔')}</SelectItem>
              </SelectContent>
            </Select>
            {scheduleMode === 'global' ? (
              <Button
                type='button'
                variant='link'
                size='xs'
                className='px-1'
                onClick={() => setGlobalScheduleOpen(true)}
              >
                {t('调整全局策略')}
              </Button>
            ) : null}
            <span className='detail'>
              {scheduleMode === 'fixed'
                ? t('跳过全局调用补查、空闲/禁用降频与同出口错峰，严格按上方间隔定时刷新。')
                : t('遵循「设置 → 网关 → 余额自动查询调度」中的活跃补查、空闲降频、禁用账号与同出口错峰策略。')}
            </span>
          </Field>
        </>
      ) : null}
      <Field orientation='horizontal' className='field-row mt-2.5 acct-usage-interval'>
        <FieldLabel htmlFor={`${idPrefix}-timeout`}>{t('整轮查询时限')}</FieldLabel>
        <Input id={`${idPrefix}-timeout`} type='number' min={15} max={USAGE_QUERY_MAX_TIMEOUT} step={1}
          className='max-w-[110px]' value={draft.timeoutInput ?? String(USAGE_QUERY_DEFAULT_TIMEOUT)}
          onChange={event => patch({ timeoutInput: event.currentTarget.value })} />
        <span className='detail'>{t('秒；默认 60 秒，包含重试等待，多步骤查询可适当延长。')}</span>
      </Field>
      <Field orientation='horizontal' className='field-row mt-2.5 acct-usage-interval'>
        <FieldLabel htmlFor={`${idPrefix}-retries`}>{t('失败重试次数')}</FieldLabel>
        <Input id={`${idPrefix}-retries`} type='number' min={0} max={USAGE_QUERY_MAX_RETRIES} step={1}
          className='max-w-[110px]' value={draft.retriesInput} aria-describedby={`${idPrefix}-retries-hint`}
          onChange={event => patch({ retriesInput: event.currentTarget.value })} />
        <span id={`${idPrefix}-retries-hint`} className='detail'>
          {t('只重试临时故障；次数与整轮时间上限任一用尽即停止，凭证错误不重试。')}
        </span>
      </Field>
      <UsageScheduleDialog open={globalScheduleOpen} onOpenChange={setGlobalScheduleOpen} nested />
    </>
  )
}
