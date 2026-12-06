import { useEffect, useState } from 'react'
import { fetchUsageSchedule, saveUsageSchedule } from '../core/api'
import { t } from '../core/i18n'
import { store } from '../core/store'
import {
  BottomSheet,
  CommonCard,
  CommonSwitch,
  SectionHeader,
  SegmentedControl,
} from '../ui/components'
import {
  DEFAULT_USAGE_SCHEDULE,
  USAGE_SCHEDULE_LIMITS,
  normalizeUsageSchedule,
  usageScheduleEquals,
  validateUsageSchedule,
  type DisabledAccountScheduleMode,
  type UsageScheduleSettings,
} from '../../../ui-shared/usage-query-settings'

type NumericFieldKey =
  | 'activeWindowMinutes'
  | 'activeRecheckSeconds'
  | 'activeSettleSeconds'
  | 'idleMinIntervalMinutes'
  | 'sharedEgressIdleMinMinutes'
  | 'disabledMinIntervalMinutes'
  | 'sharedEgressStaggerSeconds'

type Draft = {
  activeRecheckEnabled: boolean
  idleThrottleEnabled: boolean
  disabledMode: DisabledAccountScheduleMode
  sharedEgressStaggerEnabled: boolean
  numbers: Record<NumericFieldKey, string>
}

function draftFrom(settings: UsageScheduleSettings): Draft {
  return {
    activeRecheckEnabled: settings.activeRecheckEnabled,
    idleThrottleEnabled: settings.idleThrottleEnabled,
    disabledMode: settings.disabledMode,
    sharedEgressStaggerEnabled: settings.sharedEgressStaggerEnabled,
    numbers: {
      activeWindowMinutes: String(settings.activeWindowMinutes),
      activeRecheckSeconds: String(settings.activeRecheckSeconds),
      activeSettleSeconds: String(settings.activeSettleSeconds),
      idleMinIntervalMinutes: String(settings.idleMinIntervalMinutes),
      sharedEgressIdleMinMinutes: String(settings.sharedEgressIdleMinMinutes),
      disabledMinIntervalMinutes: String(settings.disabledMinIntervalMinutes),
      sharedEgressStaggerSeconds: String(settings.sharedEgressStaggerSeconds),
    },
  }
}

function parseDraft(draft: Draft): { value: UsageScheduleSettings } | { error: string } {
  const parseField = (key: NumericFieldKey, label: string, unit: string): number | string => {
    const text = draft.numbers[key].trim()
    const num = Number(text)
    const { min, max } = USAGE_SCHEDULE_LIMITS[key]
    if (!text || !Number.isInteger(num) || num < min || num > max) {
      return t('{label}必须是 {min}~{max} {unit}的整数', { label, min, max, unit })
    }
    return num
  }

  const activeWindowMinutes = parseField('activeWindowMinutes', t('活跃时间窗口'), t('分钟'))
  if (typeof activeWindowMinutes === 'string') return { error: activeWindowMinutes }
  const activeRecheckSeconds = parseField('activeRecheckSeconds', t('调用后补查间隔'), t('秒'))
  if (typeof activeRecheckSeconds === 'string') return { error: activeRecheckSeconds }
  const activeSettleSeconds = parseField('activeSettleSeconds', t('调用落账缓冲'), t('秒'))
  if (typeof activeSettleSeconds === 'string') return { error: activeSettleSeconds }
  const idleMinIntervalMinutes = parseField('idleMinIntervalMinutes', t('空闲最短间隔'), t('分钟'))
  if (typeof idleMinIntervalMinutes === 'string') return { error: idleMinIntervalMinutes }
  const sharedEgressIdleMinMinutes = parseField('sharedEgressIdleMinMinutes', t('同出口空闲最短间隔'), t('分钟'))
  if (typeof sharedEgressIdleMinMinutes === 'string') return { error: sharedEgressIdleMinMinutes }
  const disabledMinIntervalMinutes = parseField('disabledMinIntervalMinutes', t('已禁用账号最短间隔'), t('分钟'))
  if (typeof disabledMinIntervalMinutes === 'string') return { error: disabledMinIntervalMinutes }
  const sharedEgressStaggerSeconds = parseField('sharedEgressStaggerSeconds', t('同出口错峰间隔'), t('秒'))
  if (typeof sharedEgressStaggerSeconds === 'string') return { error: sharedEgressStaggerSeconds }

  const value: UsageScheduleSettings = {
    activeRecheckEnabled: draft.activeRecheckEnabled,
    activeWindowMinutes,
    activeRecheckSeconds,
    activeSettleSeconds,
    idleThrottleEnabled: draft.idleThrottleEnabled,
    idleMinIntervalMinutes,
    sharedEgressIdleMinMinutes,
    disabledMode: draft.disabledMode,
    disabledMinIntervalMinutes,
    sharedEgressStaggerEnabled: draft.sharedEgressStaggerEnabled,
    sharedEgressStaggerSeconds,
  }
  const error = validateUsageSchedule(value, t)
  if (error) return { error }
  return { value }
}

export function UsageScheduleSheet({ onClose }: { onClose: () => void }) {
  const [saved, setSaved] = useState<UsageScheduleSettings | null>(null)
  const [draft, setDraft] = useState<Draft>(() => draftFrom(DEFAULT_USAGE_SCHEDULE))
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    const controller = new AbortController()
    setLoading(true)
    setError('')
    fetchUsageSchedule(controller.signal)
      .then(res => {
        const normalized = normalizeUsageSchedule(res)
        setSaved(normalized)
        setDraft(draftFrom(normalized))
      })
      .catch(err => {
        if (!controller.signal.aborted) {
          setError(err instanceof Error ? err.message : t('读取调度策略失败'))
        }
      })
      .finally(() => {
        if (!controller.signal.aborted) setLoading(false)
      })
    return () => controller.abort()
  }, [])

  const patchNum = (key: NumericFieldKey, value: string) => {
    setError('')
    setDraft(prev => ({ ...prev, numbers: { ...prev.numbers, [key]: value } }))
  }

  const parsed = parseDraft(draft)
  const isDirty = saved !== null && ('error' in parsed || !usageScheduleEquals(parsed.value, saved))
  const isDefault = !('error' in parsed) && usageScheduleEquals(parsed.value, DEFAULT_USAGE_SCHEDULE)

  const handleSave = async () => {
    if (busy || loading) return
    const check = parseDraft(draft)
    if ('error' in check) {
      setError(check.error)
      store.toast(check.error, 'danger')
      return
    }
    setBusy(true)
    setError('')
    try {
      const next = normalizeUsageSchedule(await saveUsageSchedule(check.value))
      setSaved(next)
      setDraft(draftFrom(next))
      store.toast(t('余额自动查询调度策略已保存'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : t('保存失败')
      setError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const disabled = loading || busy || saved === null

  return (
    <BottomSheet
      open
      title={t('余额查询调度')}
      onClose={onClose}
      footer={
        <div style={{ display: 'flex', gap: 10 }}>
          <button
            type='button'
            className='fc-btn'
            style={{ flex: 'none' }}
            disabled={disabled || isDefault}
            onClick={() => {
              setError('')
              setDraft(draftFrom(DEFAULT_USAGE_SCHEDULE))
            }}
          >
            {t('恢复默认')}
          </button>
          <button
            type='button'
            className='fc-btn is-primary'
            style={{ flex: 1 }}
            disabled={disabled || !isDirty}
            onClick={() => void handleSave()}
          >
            {busy ? t('保存中…') : t('保存策略')}
          </button>
        </div>
      }
    >
      {error ? (
        <div
          className='fc-inner-block'
          style={{ color: 'var(--fc-danger)', fontSize: 12.5, fontWeight: 600 }}
        >
          {error}
        </div>
      ) : null}

      <SectionHeader title={t('调用后快速补查')} />
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div style={{ fontSize: 14, fontWeight: 700 }}>{t('开启调用后快速补查')}</div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {t('发生模型调用后按较短冷却补查一次，核对完后按账号间隔巡检')}
            </div>
          </div>
          <CommonSwitch
            checked={draft.activeRecheckEnabled}
            disabled={disabled}
            onChange={next => setDraft(prev => ({ ...prev, activeRecheckEnabled: next }))}
          />
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
          <div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('活跃判定窗口 (分钟)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled || (!draft.activeRecheckEnabled && !draft.idleThrottleEnabled)}
              value={draft.numbers.activeWindowMinutes}
              onChange={e => patchNum('activeWindowMinutes', e.target.value)}
            />
          </div>
          <div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('补查最小间隔 (秒)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled || !draft.activeRecheckEnabled}
              value={draft.numbers.activeRecheckSeconds}
              onChange={e => patchNum('activeRecheckSeconds', e.target.value)}
            />
          </div>
          <div style={{ gridColumn: '1 / -1' }}>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('上游落账缓冲 (秒)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled || !draft.activeRecheckEnabled}
              value={draft.numbers.activeSettleSeconds}
              onChange={e => patchNum('activeSettleSeconds', e.target.value)}
            />
          </div>
        </div>
      </CommonCard>

      <SectionHeader title={t('空闲账号自动降频')} />
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div style={{ fontSize: 14, fontWeight: 700 }}>{t('开启空闲账号自动降频')}</div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {t('长期无调用的启用账号自动进入长间隔队列')}
            </div>
          </div>
          <CommonSwitch
            checked={draft.idleThrottleEnabled}
            disabled={disabled}
            onChange={next => setDraft(prev => ({ ...prev, idleThrottleEnabled: next }))}
          />
        </div>
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
          <div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('独享空闲下限 (分钟)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled || !draft.idleThrottleEnabled}
              value={draft.numbers.idleMinIntervalMinutes}
              onChange={e => patchNum('idleMinIntervalMinutes', e.target.value)}
            />
          </div>
          <div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('同出口空闲下限 (分钟)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled || !draft.idleThrottleEnabled}
              value={draft.numbers.sharedEgressIdleMinMinutes}
              onChange={e => patchNum('sharedEgressIdleMinMinutes', e.target.value)}
            />
          </div>
        </div>
      </CommonCard>

      <SectionHeader title={t('已禁用账号策略')} />
      <CommonCard>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
          {t('控制已禁用账号在后台自动轮询中的行为（手动查询不受影响）')}
        </div>
        <SegmentedControl
          inCard
          options={[
            { id: 'throttle' as DisabledAccountScheduleMode, label: t('降频轮询') },
            { id: 'followAccount' as DisabledAccountScheduleMode, label: t('按账号间隔') },
            { id: 'skip' as DisabledAccountScheduleMode, label: t('跳过自动') },
          ]}
          value={draft.disabledMode}
          onChange={next => {
            if (!disabled) setDraft(prev => ({ ...prev, disabledMode: next }))
          }}
        />
        {draft.disabledMode === 'throttle' ? (
          <div>
            <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('已禁用账号最短间隔 (分钟)')}</span>
            <input
              type='number'
              className='fc-input'
              disabled={disabled}
              value={draft.numbers.disabledMinIntervalMinutes}
              onChange={e => patchNum('disabledMinIntervalMinutes', e.target.value)}
            />
          </div>
        ) : null}
      </CommonCard>

      <SectionHeader title={t('同出口防风控错峰')} />
      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div style={{ fontSize: 14, fontWeight: 700 }}>{t('开启同出口防风控错峰')}</div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
              {t('同提供商共用直连或同一代理的多个账号按出口串行错峰')}
            </div>
          </div>
          <CommonSwitch
            checked={draft.sharedEgressStaggerEnabled}
            disabled={disabled}
            onChange={next => setDraft(prev => ({ ...prev, sharedEgressStaggerEnabled: next }))}
          />
        </div>
        <div>
          <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('同出口最小错峰间隔 (秒)')}</span>
          <input
            type='number'
            className='fc-input'
            disabled={disabled || !draft.sharedEgressStaggerEnabled}
            value={draft.numbers.sharedEgressStaggerSeconds}
            onChange={e => patchNum('sharedEgressStaggerSeconds', e.target.value)}
          />
        </div>
      </CommonCard>

      <div style={{ fontSize: 12, color: 'var(--fc-text-tertiary)', lineHeight: 1.5, padding: '0 4px' }}>
        {t('提示：单账号可在账号详情的「自动余额查询」中切换为「严格固定间隔」，跳过上述全部全局规则。')}
      </div>
    </BottomSheet>
  )
}
