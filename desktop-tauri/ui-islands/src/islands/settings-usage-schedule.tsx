/**
 * 余额自动查询全局调度策略面板与快捷弹窗。
 *
 * 与「设置 → 网关」卡片（`UsageSchedulePanel`）及「账号」页顶栏快捷弹窗
 * （`UsageScheduleDialog`）共用同一份模块级状态与精简表单体，任意一处变更后
 * 两边立即同步。
 *
 * ── 两层精简交互 + 远端旧版优雅降级 ──────────────────────────
 * 1. 主界面仅保留「调度模式（三选一预设卡）」与「已禁用账号（三选一分段控件）」，
 *    点击即保存生效；详细参数收进默认折叠的「高级参数微调」，并在折叠条右侧展示
 *    当前生效数值摘要。
 * 2. 连接的远端服务端尚未更新（`GET /api/usage-schedule` 返回 404 / `Not found`）
 *    时，归类为 `unsupported`（中性徽章「需更新服务端」+ 紧凑提示条 + 重新检测 /
 *    前往更新），不再展示红色原始报错或大片置灰表单。
 */

import * as React from 'react'
import { consumeBootstrapSection } from './settings-state/settings-bootstrap'
import {
  Alert,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemMedia,
  ItemTitle,
  Label,
  SegmentedControl,
  Switch,
  cn,
} from '@ui'
import { displayName, openAboutSettings, target } from './desktop-connection'
import { IslandErrorBoundary } from '../island-error-boundary'
import { ChevronDownIcon } from './settings-account-ui'
import { errorMessage, shared, toast } from './settings-model'
import { t } from '../i18n'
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
  type DetectedUsageSchedulePreset,
  type DisabledAccountScheduleMode,
  type UsageSchedulePresetId,
  type UsageScheduleSettings,
} from '../../../ui-shared/usage-query-settings'

type LoadStatus = 'idle' | 'loading' | 'ready' | 'unsupported' | 'error'

type StoreSnapshot = {
  targetKey: string
  status: LoadStatus
  saved: UsageScheduleSettings | null
  saving: boolean
  error: string
}

function currentTargetKey(): string {
  const remote = target()
  return remote ? `${remote.id || remote.base}` : 'local'
}

let store: StoreSnapshot = {
  targetKey: currentTargetKey(),
  status: 'idle',
  saved: null,
  saving: false,
  error: '',
}

const listeners = new Set<() => void>()
let inflightLoad: Promise<UsageScheduleSettings | null> | null = null
let loadEpoch = 0

function publish(next: Partial<StoreSnapshot>): void {
  store = { ...store, ...next }
  listeners.forEach(listener => listener())
}

function syncTargetIfChanged(): string {
  const key = currentTargetKey()
  if (store.targetKey !== key) {
    loadEpoch += 1
    inflightLoad = null
    store = {
      targetKey: key,
      status: 'idle',
      saved: null,
      saving: false,
      error: '',
    }
    listeners.forEach(listener => listener())
  }
  return key
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

function getSnapshot(): StoreSnapshot {
  return store
}

function useUsageScheduleStore(): StoreSnapshot {
  return React.useSyncExternalStore(subscribe, getSnapshot)
}

export async function loadUsageSchedule(force = false): Promise<UsageScheduleSettings | null> {
  const key = syncTargetIfChanged()
  if (!force && store.status === 'ready' && store.saved) return store.saved
  if (inflightLoad) return inflightLoad
  const getter = shared().workbuddyDesktop?.getUsageSchedule
  if (!getter) {
    publish({ targetKey: key, status: 'unsupported', saved: null, error: '' })
    return null
  }
  const epoch = ++loadEpoch
  publish({ targetKey: key, status: store.saved ? 'ready' : 'loading', error: '' })
  inflightLoad = Promise.resolve(consumeBootstrapSection('usageSchedule', () => getter()))
    .then(raw => {
      if (epoch !== loadEpoch) return null
      const normalized = normalizeUsageSchedule(raw)
      const nextSaved = store.saved && usageScheduleEquals(store.saved, normalized)
        ? store.saved
        : normalized
      publish({ targetKey: key, status: 'ready', saved: nextSaved, error: '' })
      return nextSaved
    })
    .catch(failure => {
      if (epoch !== loadEpoch) return null
      if (looksLikeUsageScheduleUnsupported(failure)) {
        publish({ targetKey: key, status: 'unsupported', saved: null, error: '' })
        return null
      }
      publish({
        targetKey: key,
        status: store.saved ? 'ready' : 'error',
        error: errorMessage(failure),
      })
      return null
    })
    .finally(() => {
      if (epoch === loadEpoch) inflightLoad = null
    })
  return inflightLoad
}

async function persistUsageSchedule(
  next: UsageScheduleSettings,
  successToast?: string,
): Promise<UsageScheduleSettings | null> {
  const key = syncTargetIfChanged()
  const saver = shared().workbuddyDesktop?.saveUsageSchedule
  if (!saver) {
    publish({ targetKey: key, status: 'unsupported', saved: null, saving: false, error: '' })
    return null
  }
  publish({ saving: true, error: '' })
  try {
    const saved = normalizeUsageSchedule(await saver(next))
    publish({ targetKey: key, status: 'ready', saved, saving: false, error: '' })
    toast(successToast || t('余额自动查询调度策略已保存'))
    return saved
  } catch (failure) {
    if (looksLikeUsageScheduleUnsupported(failure)) {
      publish({ targetKey: key, status: 'unsupported', saved: null, saving: false, error: '' })
      return null
    }
    const message = errorMessage(failure)
    publish({ saving: false, error: message })
    toast(message, 'err')
    return null
  }
}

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

function parseAdvancedDraft(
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

function presetBadgeMeta(preset: DetectedUsageSchedulePreset): {
  label: string
  variant: 'success' | 'brand' | 'outline'
} {
  if (preset === 'balanced') return { label: t('智能调度'), variant: 'success' }
  if (preset === 'conservative') return { label: t('防风控优先'), variant: 'brand' }
  if (preset === 'fixed') return { label: t('固定间隔'), variant: 'outline' }
  return { label: t('已自定义'), variant: 'brand' }
}

function formatAdvancedSummary(settings: UsageScheduleSettings): string {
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

function InfoCircleIcon({ size = 16 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' aria-hidden='true' className='block'>
      <circle cx='12' cy='12' r='8.4' />
      <path d='M12 11v5.2M12 7.8v.2' />
    </svg>
  )
}

function UnsupportedServerNotice({
  checking,
  onRecheck,
  onOpenUpdate,
}: {
  checking: boolean
  onRecheck: () => void
  onOpenUpdate: () => void
}) {
  const remote = target()
  const serverLabel = remote ? displayName(remote) : ''
  return (
    <Item variant='outline' size='sm' className='flex-wrap bg-surface-inset/60 px-3.5 py-2.5 sm:flex-nowrap'>
      <ItemMedia>
        <div className='flex size-8 items-center justify-center rounded-md border border-border bg-surface-2 text-subtle'>
          <InfoCircleIcon size={16} />
        </div>
      </ItemMedia>
      <ItemContent>
        <ItemTitle className='text-[13px] font-medium'>
          {remote
            ? t('远端服务端版本较旧，暂不支持全局调度配置')
            : t('当前服务端版本较旧，暂不支持全局调度配置')}
        </ItemTitle>
        <ItemDescription className='text-[11.5px] leading-relaxed'>
          {remote
            ? t('当前连接的「{name}」尚未包含此接口，余额自动查询仍按各账号自身设定的间隔运行；升级远端服务端后即可生效。', { name: serverLabel })
            : t('当前网关尚未包含此接口，余额自动查询仍按各账号自身设定的间隔运行；升级服务端后即可生效。')}
        </ItemDescription>
      </ItemContent>
      <ItemActions className='flex shrink-0 items-center gap-1.5'>
        <Button variant='ghost' size='sm' disabled={checking} onClick={onRecheck}>
          {checking ? t('检测中…') : t('重新检测')}
        </Button>
        <Button variant='outline' size='sm' onClick={onOpenUpdate}>
          {t('前往更新')}
        </Button>
      </ItemActions>
    </Item>
  )
}

function LoadErrorNotice({
  error,
  checking,
  onRetry,
}: {
  error: string
  checking: boolean
  onRetry: () => void
}) {
  return (
    <Alert variant='destructive' className='flex flex-wrap items-center justify-between gap-3'>
      <div className='min-w-0 flex-1 text-[12px]'>
        {error || t('无法读取余额调度策略，请检查网络或服务状态。')}
      </div>
      <Button variant='outline' size='sm' disabled={checking} onClick={onRetry}>
        {checking ? t('重试中…') : t('重试')}
      </Button>
    </Alert>
  )
}

function UsageScheduleSimplifiedEditor({
  saved,
  saving,
  error,
  idPrefix,
  compact = false,
  onDirtyChange,
}: {
  saved: UsageScheduleSettings
  saving: boolean
  error: string
  idPrefix: string
  compact?: boolean
  onDirtyChange?: (dirty: boolean) => void
}) {
  const [advancedOpen, setAdvancedOpen] = React.useState(false)
  const [toggles, setToggles] = React.useState(() => ({
    activeRecheckEnabled: saved.activeRecheckEnabled,
    idleThrottleEnabled: saved.idleThrottleEnabled,
    sharedEgressStaggerEnabled: saved.sharedEgressStaggerEnabled,
  }))
  const [numbers, setNumbers] = React.useState<AdvancedNumericDraft>(() => numericDraftFrom(saved))
  const [validationError, setValidationError] = React.useState('')

  React.useEffect(() => {
    setToggles({
      activeRecheckEnabled: saved.activeRecheckEnabled,
      idleThrottleEnabled: saved.idleThrottleEnabled,
      sharedEgressStaggerEnabled: saved.sharedEgressStaggerEnabled,
    })
    setNumbers(numericDraftFrom(saved))
    setValidationError('')
  }, [saved])

  const activePreset = detectUsageSchedulePreset(saved)
  const parsed = React.useMemo(() => parseAdvancedDraft(toggles, numbers, saved), [toggles, numbers, saved])
  const advDirty = React.useMemo(() => {
    if ('error' in parsed) return true
    return !usageScheduleEquals(parsed.value, saved)
  }, [parsed, saved])

  React.useEffect(() => {
    onDirtyChange?.(advDirty)
  }, [advDirty, onDirtyChange])

  const isDefault = usageScheduleEquals(saved, DEFAULT_USAGE_SCHEDULE)

  const presets = React.useMemo(
    () => [
      {
        id: 'balanced' as UsageSchedulePresetId,
        title: t('智能调度'),
        recommended: true,
        description: t('活跃调用后快速补查，空闲适度降频，同 IP 自动错峰'),
        summary: t('补查 60 秒 · 空闲 10 分钟 · 错峰 10 秒'),
      },
      {
        id: 'conservative' as UsageSchedulePresetId,
        title: t('防风控优先'),
        recommended: false,
        description: t('放慢轮询节奏并拉大错峰，适合多号共用代理'),
        summary: t('补查 2 分钟 · 空闲 20 分钟 · 错峰 20 秒'),
      },
      {
        id: 'fixed' as UsageSchedulePresetId,
        title: t('严格按账号间隔'),
        recommended: false,
        description: t('关闭全局动态补查、降频与错峰，完全按各账号间隔轮询'),
        summary: t('不补查 · 不降频 · 不错峰'),
      },
    ],
    [],
  )

  const disabledOptions = React.useMemo(
    () => [
      {
        value: 'skip' as DisabledAccountScheduleMode,
        label: t('跳过不查'),
        title: t('已禁用账号不进行后台自动查询（手动查询不受影响）'),
      },
      {
        value: 'throttle' as DisabledAccountScheduleMode,
        label: t('低频（{min} 分）', { min: saved.disabledMinIntervalMinutes }),
        title: t('已禁用账号按至少 {min} 分钟降频刷新', { min: saved.disabledMinIntervalMinutes }),
      },
      {
        value: 'followAccount' as DisabledAccountScheduleMode,
        label: t('按账号间隔'),
        title: t('不降频，直接按账号自身设定的间隔查询'),
      },
    ],
    [saved.disabledMinIntervalMinutes],
  )

  const previewSharedIdle = React.useMemo(() => {
    const parsedIdle = Number(numbers.idleMinIntervalMinutes)
    return Number.isInteger(parsedIdle) && parsedIdle >= 1
      ? deriveSharedEgressIdleMinutes(parsedIdle)
      : saved.sharedEgressIdleMinMinutes
  }, [numbers.idleMinIntervalMinutes, saved.sharedEgressIdleMinMinutes])

  function updateNumericField(key: AdvancedNumericKey, value: string): void {
    setNumbers(prev => ({ ...prev, [key]: value }))
    setValidationError('')
  }

  function handleSelectPreset(presetId: UsageSchedulePresetId, title: string): void {
    if (saving) return
    const next = applyUsageSchedulePreset(saved, presetId)
    if (usageScheduleEquals(next, saved)) return
    setValidationError('')
    void persistUsageSchedule(next, t('已切换为「{mode}」', { mode: title }))
  }

  function handleDisabledModeChange(mode: DisabledAccountScheduleMode): void {
    if (saving || mode === saved.disabledMode) return
    const next: UsageScheduleSettings = { ...saved, disabledMode: mode }
    const label = mode === 'skip'
      ? t('跳过不查')
      : mode === 'followAccount'
        ? t('按账号间隔')
        : t('低频降频')
    setValidationError('')
    void persistUsageSchedule(next, t('已禁用账号策略已设为「{mode}」', { mode: label }))
  }

  function handleSaveAdvanced(): void {
    if (saving) return
    if ('error' in parsed) {
      setValidationError(parsed.error)
      toast(parsed.error, 'err')
      return
    }
    setValidationError('')
    void persistUsageSchedule(parsed.value, t('高级调度参数已保存'))
  }

  function handleResetDefault(): void {
    if (saving) return
    setToggles({
      activeRecheckEnabled: DEFAULT_USAGE_SCHEDULE.activeRecheckEnabled,
      idleThrottleEnabled: DEFAULT_USAGE_SCHEDULE.idleThrottleEnabled,
      sharedEgressStaggerEnabled: DEFAULT_USAGE_SCHEDULE.sharedEgressStaggerEnabled,
    })
    setNumbers(numericDraftFrom(DEFAULT_USAGE_SCHEDULE))
    setValidationError('')
    void persistUsageSchedule(DEFAULT_USAGE_SCHEDULE, t('已恢复默认调度策略'))
  }

  const shownError = validationError || error

  return (
    <div className='flex flex-col gap-3'>
      <div className='flex flex-col gap-2'>
        <div className='flex flex-wrap items-center justify-between gap-2'>
          <span className='text-[12.5px] font-medium text-foreground'>{t('调度模式')}</span>
          <span className={cn('text-[11.5px]', activePreset === 'custom' ? 'text-primary-fg' : 'text-subtle')}>
            {activePreset === 'custom'
              ? t('当前使用自定义高级参数（点击下方卡片可切换回预设）')
              : t('点击即可切换，10 秒内全局生效')}
          </span>
        </div>
        <div
          className={cn('us-preset-grid', compact && 'us-preset-grid-compact')}
          role='radiogroup'
          aria-label={t('余额查询调度模式')}
        >
          {presets.map(preset => {
            const active = activePreset === preset.id
            return (
              <button
                key={preset.id}
                type='button'
                role='radio'
                aria-checked={active}
                data-active={active ? 'true' : 'false'}
                disabled={saving}
                className='us-preset-card'
                onClick={() => handleSelectPreset(preset.id, preset.title)}
              >
                <div className='flex items-center gap-2'>
                  <span className='us-preset-radio' aria-hidden='true'>
                    <span className='us-preset-radio-dot' />
                  </span>
                  <span className='text-[13px] font-semibold text-foreground'>{preset.title}</span>
                  {preset.recommended ? (
                    <Badge variant='brand' shape='tag' className='ml-auto px-1.5 py-0 text-[10px]'>
                      {t('推荐')}
                    </Badge>
                  ) : null}
                </div>
                <p className='m-0 text-[11.5px] leading-relaxed text-subtle'>{preset.description}</p>
                <div className='mt-auto pt-1 font-mono text-[10.5px] text-muted-foreground tabular-nums'>
                  {preset.summary}
                </div>
              </button>
            )
          })}
        </div>
      </div>

      <div className='flex flex-wrap items-center justify-between gap-3 rounded-md border border-border bg-surface-inset px-3.5 py-2.5'>
        <div className='min-w-[180px] flex-1'>
          <div className='text-[12.5px] font-medium text-foreground'>{t('已禁用账号')}</div>
          <div className='mt-0.5 text-[11.5px] text-subtle'>
            {t('控制停用账号在后台自动查询时的处理方式，手动点击查询不受影响')}
          </div>
        </div>
        <SegmentedControl<DisabledAccountScheduleMode>
          aria-label={t('已禁用账号策略')}
          value={saved.disabledMode}
          disabled={saving}
          options={disabledOptions}
          onValueChange={handleDisabledModeChange}
        />
      </div>

      <Collapsible
        open={advancedOpen}
        onOpenChange={setAdvancedOpen}
        className='rounded-md border border-hairline bg-surface-2/40'
      >
        <CollapsibleTrigger
          render={<button type='button' />}
          className='flex w-full cursor-pointer items-center justify-between gap-3 rounded-md border-0 bg-transparent px-3.5 py-2 text-left transition-colors hover:bg-surface-2 focus-visible:shadow-focus focus-visible:outline-none'
        >
          <span className='flex shrink-0 items-center gap-1.5 text-[12px] font-medium text-subtle'>
            <ChevronDownIcon
              size={14}
              className={cn('shrink-0 transition-transform duration-150', !advancedOpen && '-rotate-90')}
            />
            {t('高级参数微调')}
          </span>
          <span className='truncate text-right font-mono text-[11px] text-muted-foreground tabular-nums'>
            {formatAdvancedSummary(saved)}
          </span>
        </CollapsibleTrigger>

        <CollapsibleContent className='border-t border-hairline px-3.5 py-3'>
          <div className='flex flex-col gap-3'>
            <div className='flex flex-col gap-2'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <Label htmlFor={`${idPrefix}-adv-recheck`} className='flex cursor-pointer items-center gap-2.5 text-[12.5px] font-medium'>
                  <Switch
                    id={`${idPrefix}-adv-recheck`}
                    checked={toggles.activeRecheckEnabled}
                    disabled={saving}
                    onCheckedChange={checked => {
                      setToggles(prev => ({ ...prev, activeRecheckEnabled: checked === true }))
                      setValidationError('')
                    }}
                  />
                  <span>{t('调用后快速补查')}</span>
                </Label>
                {toggles.activeRecheckEnabled ? (
                  <div className='flex flex-wrap items-center gap-3'>
                    <div className='flex items-center gap-1.5'>
                      <Label htmlFor={`${idPrefix}-adv-recheck-sec`} className='text-[11.5px] text-subtle'>
                        {t('补查间隔')}
                      </Label>
                      <Input
                        id={`${idPrefix}-adv-recheck-sec`}
                        type='number'
                        min={USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.min}
                        max={USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.max}
                        step={1}
                        disabled={saving}
                        value={numbers.activeRecheckSeconds}
                        onChange={event => updateNumericField('activeRecheckSeconds', event.currentTarget.value)}
                        className='h-7 w-[74px] text-center tabular-nums'
                      />
                      <span className='text-[11.5px] text-subtle'>{t('秒')}</span>
                    </div>
                    <div className='flex items-center gap-1.5'>
                      <Label htmlFor={`${idPrefix}-adv-active-win`} className='text-[11.5px] text-subtle'>
                        {t('活跃窗口')}
                      </Label>
                      <Input
                        id={`${idPrefix}-adv-active-win`}
                        type='number'
                        min={USAGE_SCHEDULE_LIMITS.activeWindowMinutes.min}
                        max={USAGE_SCHEDULE_LIMITS.activeWindowMinutes.max}
                        step={1}
                        disabled={saving}
                        value={numbers.activeWindowMinutes}
                        onChange={event => updateNumericField('activeWindowMinutes', event.currentTarget.value)}
                        className='h-7 w-[74px] text-center tabular-nums'
                      />
                      <span className='text-[11.5px] text-subtle'>{t('分钟')}</span>
                    </div>
                  </div>
                ) : (
                  <span className='text-[11.5px] text-muted-foreground'>{t('已关闭')}</span>
                )}
              </div>
              <p className='m-0 pl-10 text-[11px] text-subtle'>
                {t('模型调用后缩短冷却补查一次（自动预留 10 秒上游落账缓冲），便于限额器及时感知消耗。')}
              </p>
            </div>

            <div className='flex flex-col gap-2 border-t border-hairline pt-2.5'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <Label htmlFor={`${idPrefix}-adv-idle`} className='flex cursor-pointer items-center gap-2.5 text-[12.5px] font-medium'>
                  <Switch
                    id={`${idPrefix}-adv-idle`}
                    checked={toggles.idleThrottleEnabled}
                    disabled={saving}
                    onCheckedChange={checked => {
                      setToggles(prev => ({ ...prev, idleThrottleEnabled: checked === true }))
                      setValidationError('')
                    }}
                  />
                  <span>{t('空闲账号自动降频')}</span>
                </Label>
                {toggles.idleThrottleEnabled ? (
                  <div className='flex items-center gap-1.5'>
                    <Label htmlFor={`${idPrefix}-adv-idle-min`} className='text-[11.5px] text-subtle'>
                      {t('最短间隔')}
                    </Label>
                    <Input
                      id={`${idPrefix}-adv-idle-min`}
                      type='number'
                      min={USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.min}
                      max={USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.max}
                      step={1}
                      disabled={saving}
                      value={numbers.idleMinIntervalMinutes}
                      onChange={event => updateNumericField('idleMinIntervalMinutes', event.currentTarget.value)}
                      className='h-7 w-[74px] text-center tabular-nums'
                    />
                    <span className='text-[11.5px] text-subtle'>{t('分钟')}</span>
                  </div>
                ) : (
                  <span className='text-[11.5px] text-muted-foreground'>{t('已关闭')}</span>
                )}
              </div>
              <p className='m-0 pl-10 text-[11px] text-subtle'>
                {t('超过活跃窗口无调用则适当放慢轮询；同提供商多账号共用直连或同一代理时自动放宽 1.5 倍（当前 {min} 分钟）。', { min: previewSharedIdle })}
              </p>
            </div>

            <div className='flex flex-col gap-2 border-t border-hairline pt-2.5'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <Label htmlFor={`${idPrefix}-adv-stagger`} className='flex cursor-pointer items-center gap-2.5 text-[12.5px] font-medium'>
                  <Switch
                    id={`${idPrefix}-adv-stagger`}
                    checked={toggles.sharedEgressStaggerEnabled}
                    disabled={saving}
                    onCheckedChange={checked => {
                      setToggles(prev => ({ ...prev, sharedEgressStaggerEnabled: checked === true }))
                      setValidationError('')
                    }}
                  />
                  <span>{t('同出口防风控错峰')}</span>
                </Label>
                {toggles.sharedEgressStaggerEnabled ? (
                  <div className='flex items-center gap-1.5'>
                    <Label htmlFor={`${idPrefix}-adv-stagger-sec`} className='text-[11.5px] text-subtle'>
                      {t('错峰间隔')}
                    </Label>
                    <Input
                      id={`${idPrefix}-adv-stagger-sec`}
                      type='number'
                      min={USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.min}
                      max={USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.max}
                      step={1}
                      disabled={saving}
                      value={numbers.sharedEgressStaggerSeconds}
                      onChange={event => updateNumericField('sharedEgressStaggerSeconds', event.currentTarget.value)}
                      className='h-7 w-[74px] text-center tabular-nums'
                    />
                    <span className='text-[11.5px] text-subtle'>{t('秒')}</span>
                  </div>
                ) : (
                  <span className='text-[11.5px] text-muted-foreground'>{t('已关闭')}</span>
                )}
              </div>
              <p className='m-0 pl-10 text-[11px] text-subtle'>
                {t('同一提供商下多个账号共用同一出口 IP 时，后台查询按出口串行错峰派发。')}
              </p>
            </div>

            {saved.disabledMode === 'throttle' ? (
              <div className='flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5'>
                <div className='pl-10'>
                  <Label htmlFor={`${idPrefix}-adv-disabled-min`} className='text-[12.5px] font-medium'>
                    {t('已禁用账号低频间隔')}
                  </Label>
                  <div className='text-[11px] text-subtle'>{t('禁用账号自动刷新间隔不低于此值')}</div>
                </div>
                <div className='flex items-center gap-1.5'>
                  <Input
                    id={`${idPrefix}-adv-disabled-min`}
                    type='number'
                    min={USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.min}
                    max={USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.max}
                    step={1}
                    disabled={saving}
                    value={numbers.disabledMinIntervalMinutes}
                    onChange={event => updateNumericField('disabledMinIntervalMinutes', event.currentTarget.value)}
                    className='h-7 w-[74px] text-center tabular-nums'
                  />
                  <span className='text-[11.5px] text-subtle'>{t('分钟')}</span>
                </div>
              </div>
            ) : null}

            {shownError ? <Alert variant='destructive'>{shownError}</Alert> : null}

            <div className='flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2.5'>
              <span className='text-[11px] text-subtle'>
                {t('单账号可在「账号设置 → 查询设置」单独设为「严格按固定间隔」。')}
              </span>
              <div className='flex items-center gap-1.5'>
                <Button
                  variant='ghost'
                  size='sm'
                  disabled={saving || (isDefault && !advDirty)}
                  onClick={handleResetDefault}
                >
                  {t('恢复默认')}
                </Button>
                <Button
                  variant='default'
                  size='sm'
                  disabled={saving || !advDirty}
                  onClick={handleSaveAdvanced}
                >
                  {saving ? t('保存中…') : t('保存微调')}
                </Button>
              </div>
            </div>
          </div>
        </CollapsibleContent>
      </Collapsible>

      {!advancedOpen && shownError ? <Alert variant='destructive'>{shownError}</Alert> : null}
    </div>
  )
}

/** 设置页「网关 → 余额自动查询调度」卡片 */
export function UsageSchedulePanel({ active }: { active: boolean }) {
  const snap = useUsageScheduleStore()
  const [advDirty, setAdvDirty] = React.useState(false)

  React.useEffect(() => {
    if (!active) return
    void loadUsageSchedule(true)
  }, [active])

  const ready = snap.status === 'ready' && snap.saved !== null
  const badge = ready && snap.saved ? presetBadgeMeta(detectUsageSchedulePreset(snap.saved)) : null
  const checking = snap.status === 'loading' || snap.saving

  return (
    <Card render={<section />} className='panel' id='settings-usage-schedule'>
      <CardHeader className='flex-row items-center justify-between gap-3'>
        <div className='flex min-w-0 items-center gap-2'>
          <CardTitle>{t('余额自动查询调度')}</CardTitle>
          {snap.status === 'loading' || snap.status === 'idle' ? (
            <Badge variant='outline'>{t('检测中…')}</Badge>
          ) : snap.status === 'unsupported' ? (
            <Badge variant='outline'>{t('需更新服务端')}</Badge>
          ) : snap.status === 'error' ? (
            <Badge variant='destructive'>{t('读取失败')}</Badge>
          ) : snap.saving ? (
            <Badge variant='outline'>{t('保存中…')}</Badge>
          ) : advDirty ? (
            <Badge variant='warning'>{t('未保存')}</Badge>
          ) : badge ? (
            <Badge variant={badge.variant}>{badge.label}</Badge>
          ) : null}
        </div>
        <Button variant='ghost' size='sm' disabled={checking} onClick={() => void loadUsageSchedule(true)}>
          {t('刷新')}
        </Button>
      </CardHeader>
      <CardContent className='panel-body'>
        {snap.status === 'loading' || snap.status === 'idle' ? (
          <p className='m-0 py-3 text-xs text-subtle'>{t('正在读取调度策略…')}</p>
        ) : snap.status === 'unsupported' ? (
          <UnsupportedServerNotice
            checking={checking}
            onRecheck={() => void loadUsageSchedule(true)}
            onOpenUpdate={() => openAboutSettings({ tab: 'server' })}
          />
        ) : snap.status === 'error' || !snap.saved ? (
          <LoadErrorNotice
            error={snap.error}
            checking={checking}
            onRetry={() => void loadUsageSchedule(true)}
          />
        ) : (
          <IslandErrorBoundary mode='inline' scope='UsageSchedulePanel'>
            <UsageScheduleSimplifiedEditor
              saved={snap.saved}
              saving={snap.saving}
              error={snap.error}
              idPrefix='settings-usage-schedule'
              onDirtyChange={setAdvDirty}
            />
          </IslandErrorBoundary>
        )}
      </CardContent>
    </Card>
  )
}

/** 余额自动查询调度快捷弹窗（供账号查询设置内快捷打开） */
export function UsageScheduleDialog({
  open,
  onOpenChange,
  nested = false,
}: {
  open: boolean
  onOpenChange: (next: boolean) => void
  nested?: boolean
}) {
  const snap = useUsageScheduleStore()

  React.useEffect(() => {
    if (!open) return
    void loadUsageSchedule(true)
  }, [open])

  const checking = snap.status === 'loading' || snap.saving

  return (
    <Dialog open={open} onOpenChange={next => { if (!snap.saving) onOpenChange(next) }}>
      <DialogContent className='max-w-[600px]' overlayForceRender={nested}>
        <DialogHeader>
          <div className='min-w-0 flex-1'>
            <DialogTitle>{t('余额自动查询调度')}</DialogTitle>
            <DialogDescription className='mt-0.5 text-[12px] leading-relaxed text-subtle'>
              {t('与「设置 → 网关 → 余额自动查询调度」实时同步，切换模式或禁用策略后立即生效。')}
            </DialogDescription>
          </div>
        </DialogHeader>
        <DialogBody>
          {snap.status === 'loading' || snap.status === 'idle' ? (
            <p className='m-0 py-6 text-center text-xs text-subtle'>{t('正在读取调度策略…')}</p>
          ) : snap.status === 'unsupported' ? (
            <UnsupportedServerNotice
              checking={checking}
              onRecheck={() => void loadUsageSchedule(true)}
              onOpenUpdate={() => {
                onOpenChange(false)
                openAboutSettings({ tab: 'server' })
              }}
            />
          ) : snap.status === 'error' || !snap.saved ? (
            <LoadErrorNotice
              error={snap.error}
              checking={checking}
              onRetry={() => void loadUsageSchedule(true)}
            />
          ) : (
            <IslandErrorBoundary
              mode='inline'
              scope='UsageScheduleDialog'
              onDismiss={() => onOpenChange(false)}
            >
              <UsageScheduleSimplifiedEditor
                saved={snap.saved}
                saving={snap.saving}
                error={snap.error}
                idPrefix='dialog-usage-schedule'
                compact
              />
            </IslandErrorBoundary>
          )}
        </DialogBody>
        <DialogFooter>
          <Button variant='outline' size='sm' disabled={snap.saving} onClick={() => onOpenChange(false)}>
            {t('关闭')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
