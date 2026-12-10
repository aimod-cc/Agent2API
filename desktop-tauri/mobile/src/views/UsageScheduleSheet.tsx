import { useCallback, useEffect, useMemo, useState } from 'react'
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
  applyUsageSchedulePreset,
  deriveSharedEgressIdleMinutes,
  detectUsageSchedulePreset,
  looksLikeUsageScheduleUnsupported,
  normalizeUsageSchedule,
  usageScheduleEquals,
  validateUsageSchedule,
  type DisabledAccountScheduleMode,
  type UsageSchedulePresetId,
  type UsageScheduleSettings,
} from '../../../ui-shared/usage-query-settings'

type SheetStatus = 'loading' | 'ready' | 'unsupported' | 'error'

type AdvancedNumericKey =
  | 'activeWindowMinutes'
  | 'activeRecheckSeconds'
  | 'idleMinIntervalMinutes'
  | 'sharedEgressStaggerSeconds'
  | 'disabledMinIntervalMinutes'

type AdvancedNumericDraft = Record<AdvancedNumericKey, string>

function numericDraftFrom(settings: UsageScheduleSettings): AdvancedNumericDraft {
  return {
    activeWindowMinutes: String(settings.activeWindowMinutes),
    activeRecheckSeconds: String(settings.activeRecheckSeconds),
    idleMinIntervalMinutes: String(settings.idleMinIntervalMinutes),
    sharedEgressStaggerSeconds: String(settings.sharedEgressStaggerSeconds),
    disabledMinIntervalMinutes: String(settings.disabledMinIntervalMinutes),
  }
}

function parseAdvanced(
  toggles: Pick<UsageScheduleSettings, 'activeRecheckEnabled' | 'idleThrottleEnabled' | 'sharedEgressStaggerEnabled'>,
  numbers: AdvancedNumericDraft,
  base: UsageScheduleSettings,
): { value: UsageScheduleSettings } | { error: string } {
  const parseField = (key: AdvancedNumericKey, label: string, unit: string): number | string => {
    const text = numbers[key].trim()
    const num = Number(text)
    const { min, max } = USAGE_SCHEDULE_LIMITS[key]
    if (!text || !Number.isInteger(num) || num < min || num > max) {
      return t('{label}必须是 {min}~{max} {unit}的整数', { label, min, max, unit })
    }
    return num
  }

  const activeWindowMinutes = parseField('activeWindowMinutes', t('活跃窗口'), t('分钟'))
  if (typeof activeWindowMinutes === 'string') return { error: activeWindowMinutes }
  const activeRecheckSeconds = parseField('activeRecheckSeconds', t('补查间隔'), t('秒'))
  if (typeof activeRecheckSeconds === 'string') return { error: activeRecheckSeconds }
  const idleMinIntervalMinutes = parseField('idleMinIntervalMinutes', t('空闲最短间隔'), t('分钟'))
  if (typeof idleMinIntervalMinutes === 'string') return { error: idleMinIntervalMinutes }
  const sharedEgressStaggerSeconds = parseField('sharedEgressStaggerSeconds', t('同出口错峰间隔'), t('秒'))
  if (typeof sharedEgressStaggerSeconds === 'string') return { error: sharedEgressStaggerSeconds }
  const disabledMinIntervalMinutes = parseField('disabledMinIntervalMinutes', t('已禁用账号最短间隔'), t('分钟'))
  if (typeof disabledMinIntervalMinutes === 'string') return { error: disabledMinIntervalMinutes }

  const value: UsageScheduleSettings = {
    activeRecheckEnabled: toggles.activeRecheckEnabled,
    activeWindowMinutes,
    activeRecheckSeconds,
    activeSettleSeconds: base.activeSettleSeconds,
    idleThrottleEnabled: toggles.idleThrottleEnabled,
    idleMinIntervalMinutes,
    sharedEgressIdleMinMinutes: deriveSharedEgressIdleMinutes(idleMinIntervalMinutes),
    disabledMode: base.disabledMode,
    disabledMinIntervalMinutes,
    sharedEgressStaggerEnabled: toggles.sharedEgressStaggerEnabled,
    sharedEgressStaggerSeconds,
  }
  const error = validateUsageSchedule(value, t)
  if (error) return { error }
  return { value }
}

function formatSummary(settings: UsageScheduleSettings): string {
  const parts: string[] = []
  if (settings.activeRecheckEnabled) {
    parts.push(t('补查 {sec} 秒', { sec: settings.activeRecheckSeconds }))
    parts.push(t('活跃 {min} 分钟', { min: settings.activeWindowMinutes }))
  }
  if (settings.idleThrottleEnabled) {
    parts.push(t('空闲 {solo}/{shared} 分钟', {
      solo: settings.idleMinIntervalMinutes,
      shared: settings.sharedEgressIdleMinMinutes,
    }))
  }
  if (settings.sharedEgressStaggerEnabled) {
    parts.push(t('错峰 {sec} 秒', { sec: settings.sharedEgressStaggerSeconds }))
  }
  if (!parts.length) return t('全局动态调节已关闭')
  return parts.join(' · ')
}

export function UsageScheduleSheet({ onClose }: { onClose: () => void }) {
  const [status, setStatus] = useState<SheetStatus>('loading')
  const [saved, setSaved] = useState<UsageScheduleSettings | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const [toggles, setToggles] = useState(() => ({
    activeRecheckEnabled: DEFAULT_USAGE_SCHEDULE.activeRecheckEnabled,
    idleThrottleEnabled: DEFAULT_USAGE_SCHEDULE.idleThrottleEnabled,
    sharedEgressStaggerEnabled: DEFAULT_USAGE_SCHEDULE.sharedEgressStaggerEnabled,
  }))
  const [numbers, setNumbers] = useState<AdvancedNumericDraft>(() => numericDraftFrom(DEFAULT_USAGE_SCHEDULE))

  const syncDraft = useCallback((next: UsageScheduleSettings) => {
    setToggles({
      activeRecheckEnabled: next.activeRecheckEnabled,
      idleThrottleEnabled: next.idleThrottleEnabled,
      sharedEgressStaggerEnabled: next.sharedEgressStaggerEnabled,
    })
    setNumbers(numericDraftFrom(next))
  }, [])

  const load = useCallback((signal?: AbortSignal) => {
    setStatus(prev => (prev === 'ready' ? 'ready' : 'loading'))
    setError('')
    fetchUsageSchedule(signal)
      .then(res => {
        if (signal?.aborted) return
        const normalized = normalizeUsageSchedule(res)
        setSaved(normalized)
        syncDraft(normalized)
        setStatus('ready')
      })
      .catch(err => {
        if (signal?.aborted) return
        if (looksLikeUsageScheduleUnsupported(err)) {
          setSaved(null)
          setStatus('unsupported')
          return
        }
        setError(err instanceof Error ? err.message : t('读取调度策略失败'))
        setStatus('error')
      })
  }, [syncDraft])

  useEffect(() => {
    const controller = new AbortController()
    load(controller.signal)
    return () => controller.abort()
  }, [load])

  const persist = async (next: UsageScheduleSettings, toastMsg: string) => {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      const persisted = normalizeUsageSchedule(await saveUsageSchedule(next))
      setSaved(persisted)
      syncDraft(persisted)
      setStatus('ready')
      store.toast(toastMsg, 'success')
    } catch (err) {
      if (looksLikeUsageScheduleUnsupported(err)) {
        setSaved(null)
        setStatus('unsupported')
        return
      }
      const msg = err instanceof Error ? err.message : t('保存失败')
      setError(msg)
      store.toast(msg, 'danger')
    } finally {
      setBusy(false)
    }
  }

  const parsedAdvanced = useMemo(
    () => (saved ? parseAdvanced(toggles, numbers, saved) : null),
    [toggles, numbers, saved],
  )
  const advDirty = Boolean(
    saved
    && parsedAdvanced
    && ('error' in parsedAdvanced || !usageScheduleEquals(parsedAdvanced.value, saved)),
  )
  const isDefault = Boolean(saved && usageScheduleEquals(saved, DEFAULT_USAGE_SCHEDULE))
  const activePreset = saved ? detectUsageSchedulePreset(saved) : 'balanced'

  const previewSharedIdle = useMemo(() => {
    const num = Number(numbers.idleMinIntervalMinutes)
    return Number.isInteger(num) && num >= 1
      ? deriveSharedEgressIdleMinutes(num)
      : (saved?.sharedEgressIdleMinMinutes ?? DEFAULT_USAGE_SCHEDULE.sharedEgressIdleMinMinutes)
  }, [numbers.idleMinIntervalMinutes, saved?.sharedEgressIdleMinMinutes])

  const presets: {
    id: UsageSchedulePresetId
    title: string
    recommended?: boolean
    description: string
    summary: string
  }[] = [
    {
      id: 'balanced',
      title: t('智能调度'),
      recommended: true,
      description: t('活跃调用后快速补查，空闲适度降频，同 IP 自动错峰'),
      summary: t('补查 60 秒 · 空闲 10 分钟 · 错峰 10 秒'),
    },
    {
      id: 'conservative',
      title: t('防风控优先'),
      description: t('放慢轮询节奏并拉大错峰，适合多号共用代理'),
      summary: t('补查 2 分钟 · 空闲 20 分钟 · 错峰 20 秒'),
    },
    {
      id: 'fixed',
      title: t('严格按账号间隔'),
      description: t('关闭全局动态补查、降频与错峰，完全按各账号间隔轮询'),
      summary: t('不补查 · 不降频 · 不错峰'),
    },
  ]

  const patchNum = (key: AdvancedNumericKey, value: string) => {
    setError('')
    setNumbers(prev => ({ ...prev, [key]: value }))
  }

  return (
    <BottomSheet
      open
      title={t('余额查询调度')}
      onClose={onClose}
      footer={
        status === 'ready' && advancedOpen ? (
          <div style={{ display: 'flex', gap: 10 }}>
            <button
              type='button'
              className='fc-btn'
              style={{ flex: 'none' }}
              disabled={busy || (isDefault && !advDirty)}
              onClick={() => void persist(DEFAULT_USAGE_SCHEDULE, t('已恢复默认调度策略'))}
            >
              {t('恢复默认')}
            </button>
            <button
              type='button'
              className='fc-btn is-primary'
              style={{ flex: 1 }}
              disabled={busy || !advDirty}
              onClick={() => {
                if (!parsedAdvanced) return
                if ('error' in parsedAdvanced) {
                  setError(parsedAdvanced.error)
                  store.toast(parsedAdvanced.error, 'danger')
                  return
                }
                void persist(parsedAdvanced.value, t('高级调度参数已保存'))
              }}
            >
              {busy ? t('保存中…') : t('保存微调')}
            </button>
          </div>
        ) : undefined
      }
    >
      {status === 'loading' ? (
        <div style={{ padding: '24px 8px', textAlign: 'center', fontSize: 13, color: 'var(--fc-text-secondary)' }}>
          {t('正在读取调度策略…')}
        </div>
      ) : status === 'unsupported' ? (
        <CommonCard>
          <div style={{ fontSize: 14, fontWeight: 700 }}>{t('当前服务端版本较旧，暂不支持全局调度配置')}</div>
          <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', lineHeight: 1.6 }}>
            {t('当前网关尚未包含此接口，余额自动查询仍按各账号自身设定的间隔运行；升级服务端后即可生效。')}
          </div>
          <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
            <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={() => load()}>
              {t('重新检测')}
            </button>
          </div>
        </CommonCard>
      ) : status === 'error' || !saved ? (
        <CommonCard>
          <div style={{ fontSize: 13, color: 'var(--fc-danger)', fontWeight: 600 }}>
            {error || t('无法读取余额调度策略，请检查网络或服务状态。')}
          </div>
          <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
            <button type='button' className='fc-btn is-tonal is-sm is-pill' onClick={() => load()}>
              {t('重试')}
            </button>
          </div>
        </CommonCard>
      ) : (
        <>
          {error ? (
            <div className='fc-inner-block' style={{ color: 'var(--fc-danger)', fontSize: 12.5, fontWeight: 600 }}>
              {error}
            </div>
          ) : null}

          <SectionHeader title={t('调度模式')} />
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            {presets.map(preset => {
              const active = activePreset === preset.id
              return (
                <button
                  key={preset.id}
                  type='button'
                  disabled={busy}
                  onClick={() => {
                    const next = applyUsageSchedulePreset(saved, preset.id)
                    if (!usageScheduleEquals(next, saved)) {
                      void persist(next, t('已切换为「{mode}」', { mode: preset.title }))
                    }
                  }}
                  style={{
                    width: '100%',
                    textAlign: 'left',
                    padding: '12px 14px',
                    borderRadius: 12,
                    border: active ? '1.5px solid var(--fc-primary)' : '1px solid var(--fc-border)',
                    background: active ? 'var(--fc-primary-soft, var(--fc-surface))' : 'var(--fc-surface)',
                    cursor: busy ? 'not-allowed' : 'pointer',
                    opacity: busy ? 0.65 : 1,
                    display: 'flex',
                    flexDirection: 'column',
                    gap: 4,
                  }}
                >
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                    <span style={{ fontSize: 14, fontWeight: 700, color: 'var(--fc-text)' }}>{preset.title}</span>
                    {preset.recommended ? (
                      <span
                        style={{
                          fontSize: 11,
                          fontWeight: 600,
                          color: 'var(--fc-primary)',
                          padding: '1px 7px',
                          borderRadius: 999,
                          border: '1px solid var(--fc-primary)',
                        }}
                      >
                        {t('推荐')}
                      </span>
                    ) : null}
                  </div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.45 }}>
                    {preset.description}
                  </div>
                  <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', marginTop: 2 }}>
                    {preset.summary}
                  </div>
                </button>
              )
            })}
          </div>

          <SectionHeader title={t('已禁用账号')} />
          <CommonCard>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
              {t('控制停用账号在后台自动查询时的处理方式，手动点击查询不受影响')}
            </div>
            <SegmentedControl
              inCard
              options={[
                { id: 'skip' as DisabledAccountScheduleMode, label: t('跳过不查') },
                {
                  id: 'throttle' as DisabledAccountScheduleMode,
                  label: t('低频（{min} 分）', { min: saved.disabledMinIntervalMinutes }),
                },
                { id: 'followAccount' as DisabledAccountScheduleMode, label: t('按账号间隔') },
              ]}
              value={saved.disabledMode}
              onChange={next => {
                if (busy || next === saved.disabledMode) return
                const label = next === 'skip'
                  ? t('跳过不查')
                  : next === 'followAccount'
                    ? t('按账号间隔')
                    : t('低频降频')
                void persist({ ...saved, disabledMode: next }, t('已禁用账号策略已设为「{mode}」', { mode: label }))
              }}
            />
          </CommonCard>

          <CommonCard>
            <button
              type='button'
              onClick={() => setAdvancedOpen(prev => !prev)}
              style={{
                width: '100%',
                border: 0,
                background: 'transparent',
                padding: 0,
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                cursor: 'pointer',
                textAlign: 'left',
              }}
            >
              <div style={{ minWidth: 0, flex: 1 }}>
                <div style={{ fontSize: 13.5, fontWeight: 700, color: 'var(--fc-text)' }}>{t('高级参数微调')}</div>
                <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                  {formatSummary(saved)}
                </div>
              </div>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)', flexShrink: 0 }}>
                {advancedOpen ? t('收起') : t('展开')}
              </span>
            </button>

            {advancedOpen ? (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 14, paddingTop: 10, borderTop: '1px solid var(--fc-border)' }}>
                <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('调用后快速补查')}</div>
                      <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                        {t('模型调用后缩短冷却补查一次（自动预留 10 秒上游落账缓冲），便于限额器及时感知消耗。')}
                      </div>
                    </div>
                    <CommonSwitch
                      checked={toggles.activeRecheckEnabled}
                      disabled={busy}
                      onChange={next => setToggles(prev => ({ ...prev, activeRecheckEnabled: next }))}
                    />
                  </div>
                  {toggles.activeRecheckEnabled ? (
                    <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
                      <div>
                        <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('补查间隔')} ({t('秒')})</span>
                        <input
                          type='number'
                          className='fc-input'
                          disabled={busy}
                          value={numbers.activeRecheckSeconds}
                          onChange={e => patchNum('activeRecheckSeconds', e.target.value)}
                        />
                      </div>
                      <div>
                        <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('活跃窗口')} ({t('分钟')})</span>
                        <input
                          type='number'
                          className='fc-input'
                          disabled={busy}
                          value={numbers.activeWindowMinutes}
                          onChange={e => patchNum('activeWindowMinutes', e.target.value)}
                        />
                      </div>
                    </div>
                  ) : null}
                </div>

                <div style={{ display: 'flex', flexDirection: 'column', gap: 8, paddingTop: 10, borderTop: '1px solid var(--fc-border)' }}>
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('空闲账号自动降频')}</div>
                      <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                        {t('超过活跃窗口无调用则适当放慢轮询；同提供商多账号共用直连或同一代理时自动放宽 1.5 倍（当前 {min} 分钟）。', { min: previewSharedIdle })}
                      </div>
                    </div>
                    <CommonSwitch
                      checked={toggles.idleThrottleEnabled}
                      disabled={busy}
                      onChange={next => setToggles(prev => ({ ...prev, idleThrottleEnabled: next }))}
                    />
                  </div>
                  {toggles.idleThrottleEnabled ? (
                    <div>
                      <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('最短间隔')} ({t('分钟')})</span>
                      <input
                        type='number'
                        className='fc-input'
                        disabled={busy}
                        value={numbers.idleMinIntervalMinutes}
                        onChange={e => patchNum('idleMinIntervalMinutes', e.target.value)}
                      />
                    </div>
                  ) : null}
                </div>

                <div style={{ display: 'flex', flexDirection: 'column', gap: 8, paddingTop: 10, borderTop: '1px solid var(--fc-border)' }}>
                  <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ fontSize: 13.5, fontWeight: 700 }}>{t('同出口防风控错峰')}</div>
                      <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginTop: 2 }}>
                        {t('同一提供商下多个账号共用同一出口 IP 时，后台查询按出口串行错峰派发。')}
                      </div>
                    </div>
                    <CommonSwitch
                      checked={toggles.sharedEgressStaggerEnabled}
                      disabled={busy}
                      onChange={next => setToggles(prev => ({ ...prev, sharedEgressStaggerEnabled: next }))}
                    />
                  </div>
                  {toggles.sharedEgressStaggerEnabled ? (
                    <div>
                      <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('错峰间隔')} ({t('秒')})</span>
                      <input
                        type='number'
                        className='fc-input'
                        disabled={busy}
                        value={numbers.sharedEgressStaggerSeconds}
                        onChange={e => patchNum('sharedEgressStaggerSeconds', e.target.value)}
                      />
                    </div>
                  ) : null}
                </div>

                {saved.disabledMode === 'throttle' ? (
                  <div style={{ paddingTop: 10, borderTop: '1px solid var(--fc-border)' }}>
                    <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('已禁用账号低频间隔')} ({t('分钟')})</span>
                    <input
                      type='number'
                      className='fc-input'
                      disabled={busy}
                      value={numbers.disabledMinIntervalMinutes}
                      onChange={e => patchNum('disabledMinIntervalMinutes', e.target.value)}
                    />
                  </div>
                ) : null}
              </div>
            ) : null}
          </CommonCard>

          <div style={{ fontSize: 12, color: 'var(--fc-text-tertiary)', lineHeight: 1.5, padding: '0 4px' }}>
            {t('提示：单账号可在账号详情的「自动余额查询」中切换为「严格固定间隔」，跳过上述全部全局规则。')}
          </div>
        </>
      )}
    </BottomSheet>
  )
}
