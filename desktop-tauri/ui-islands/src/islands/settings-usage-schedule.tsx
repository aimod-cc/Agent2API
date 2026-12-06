/**
 * 余额自动查询全局调度策略面板与快捷弹窗。
 *
 * 与「设置 → 网关」卡片（`UsageSchedulePanel`）及「账号」页顶栏快捷弹窗
 * （`UsageScheduleDialog`）共用同一份模块级状态与表单体，任意一处保存后
 * 两边立即同步。
 */

import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
} from '@ui'
import { errorMessage, shared, toast } from './settings-model'
import { t } from '../i18n'
import {
  DEFAULT_USAGE_SCHEDULE,
  USAGE_SCHEDULE_LIMITS,
  normalizeUsageSchedule,
  usageScheduleEquals,
  validateUsageSchedule,
  type DisabledAccountScheduleMode,
  type UsageScheduleSettings,
} from '../../../ui-shared/usage-query-settings'

type LoadStatus = 'idle' | 'loading' | 'ready' | 'unavailable'

type StoreSnapshot = {
  status: LoadStatus
  saved: UsageScheduleSettings | null
  saving: boolean
  error: string
}

let store: StoreSnapshot = {
  status: 'idle',
  saved: null,
  saving: false,
  error: '',
}

const listeners = new Set<() => void>()
let inflightLoad: Promise<UsageScheduleSettings | null> | null = null

function publish(next: Partial<StoreSnapshot>): void {
  store = { ...store, ...next }
  listeners.forEach(listener => listener())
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
  if (!force && store.status === 'ready' && store.saved) return store.saved
  if (inflightLoad) return inflightLoad
  const getter = shared().workbuddyDesktop?.getUsageSchedule
  if (!getter) {
    publish({ status: 'unavailable', error: t('当前网关不支持余额调度策略接口，请更新网关') })
    return null
  }
  publish({ status: store.saved ? 'ready' : 'loading', error: '' })
  inflightLoad = Promise.resolve(getter())
    .then(raw => {
      const normalized = normalizeUsageSchedule(raw)
      publish({ status: 'ready', saved: normalized, error: '' })
      return normalized
    })
    .catch(failure => {
      publish({
        status: store.saved ? 'ready' : 'unavailable',
        error: errorMessage(failure),
      })
      return null
    })
    .finally(() => { inflightLoad = null })
  return inflightLoad
}

async function persistUsageSchedule(next: UsageScheduleSettings): Promise<UsageScheduleSettings | null> {
  const saver = shared().workbuddyDesktop?.saveUsageSchedule
  if (!saver) {
    const message = t('当前网关不支持保存余额调度策略，请更新网关')
    publish({ error: message })
    toast(message, 'err')
    return null
  }
  publish({ saving: true, error: '' })
  try {
    const saved = normalizeUsageSchedule(await saver(next))
    publish({ status: 'ready', saved, saving: false, error: '' })
    toast(t('余额自动查询调度策略已保存'))
    return saved
  } catch (failure) {
    const message = errorMessage(failure)
    publish({ saving: false, error: message })
    toast(message, 'err')
    return null
  }
}

type NumericFieldKey =
  | 'activeWindowMinutes'
  | 'activeRecheckSeconds'
  | 'activeSettleSeconds'
  | 'idleMinIntervalMinutes'
  | 'sharedEgressIdleMinMinutes'
  | 'disabledMinIntervalMinutes'
  | 'sharedEgressStaggerSeconds'

type ScheduleDraft = {
  activeRecheckEnabled: boolean
  idleThrottleEnabled: boolean
  disabledMode: DisabledAccountScheduleMode
  sharedEgressStaggerEnabled: boolean
  numbers: Record<NumericFieldKey, string>
}

function draftFrom(settings: UsageScheduleSettings): ScheduleDraft {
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

function parseDraft(draft: ScheduleDraft): { value: UsageScheduleSettings } | { error: string } {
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

function disabledModeLabel(mode: DisabledAccountScheduleMode): string {
  if (mode === 'followAccount') return t('按账号自身间隔')
  if (mode === 'skip') return t('跳过自动查询')
  return t('按最低间隔降频（默认）')
}

function ScheduleBlock({
  title,
  description,
  headerAction,
  children,
}: {
  title: string
  description: string
  headerAction?: React.ReactNode
  children?: React.ReactNode
}) {
  return (
    <div className='rounded-sm border border-border bg-surface-inset/50 p-3 flex flex-col gap-2.5'>
      <div className='flex items-start justify-between gap-3'>
        <div className='min-w-0 flex-1'>
          <div className='text-[12.5px] font-semibold leading-snug'>{title}</div>
          <p className='m-0 mt-0.5 text-[11px] leading-relaxed text-subtle'>{description}</p>
        </div>
        {headerAction ? <div className='shrink-0 pt-0.5'>{headerAction}</div> : null}
      </div>
      {children}
    </div>
  )
}

function NumberInputRow({
  id,
  label,
  value,
  unit,
  hint,
  min,
  max,
  disabled,
  onChange,
}: {
  id: string
  label: string
  value: string
  unit: string
  hint: string
  min: number
  max: number
  disabled?: boolean
  onChange: (next: string) => void
}) {
  return (
    <div className='flex flex-wrap items-center justify-between gap-2 pt-1 border-t border-border/60 first:border-t-0 first:pt-0'>
      <div className='min-w-[160px] flex-1'>
        <Label htmlFor={id} className='text-xs font-medium'>{label}</Label>
        <div className='text-[11px] text-subtle'>{hint}</div>
      </div>
      <div className='flex items-center gap-1.5 shrink-0'>
        <Input
          id={id}
          type='number'
          min={min}
          max={max}
          step={1}
          disabled={disabled}
          value={value}
          onChange={event => onChange(event.currentTarget.value)}
          className='w-[92px] h-7 text-right tabular-nums'
        />
        <span className='w-7 text-xs text-subtle'>{unit}</span>
      </div>
    </div>
  )
}

function UsageScheduleEditor({
  draft,
  disabled,
  idPrefix,
  onChange,
}: {
  draft: ScheduleDraft
  disabled: boolean
  idPrefix: string
  onChange: (next: ScheduleDraft) => void
}) {
  const patchBool = <K extends 'activeRecheckEnabled' | 'idleThrottleEnabled' | 'sharedEgressStaggerEnabled'>(
    key: K,
    value: boolean,
  ) => onChange({ ...draft, [key]: value })

  const patchNum = (key: NumericFieldKey, value: string) =>
    onChange({ ...draft, numbers: { ...draft.numbers, [key]: value } })

  return (
    <div className='flex flex-col gap-2.5'>
      <ScheduleBlock
        title={t('调用后快速补查')}
        description={t('账号产生真实模型调用后缩短冷却补查一次，让余额限制器及时获知新消耗；核对完毕后恢复按账号设定间隔巡检。')}
        headerAction={
          <Switch
            id={`${idPrefix}-active-recheck`}
            checked={draft.activeRecheckEnabled}
            disabled={disabled}
            aria-label={t('开启调用后快速补查')}
            onCheckedChange={checked => patchBool('activeRecheckEnabled', checked === true)}
          />
        }
      >
        <div className='flex flex-col gap-2'>
          <NumberInputRow
            id={`${idPrefix}-active-window`}
            label={t('活跃判定窗口')}
            hint={t('最近这么长时间内有过调用则视为活跃账号（默认 30 分钟）')}
            unit={t('分钟')}
            min={USAGE_SCHEDULE_LIMITS.activeWindowMinutes.min}
            max={USAGE_SCHEDULE_LIMITS.activeWindowMinutes.max}
            disabled={disabled || (!draft.activeRecheckEnabled && !draft.idleThrottleEnabled)}
            value={draft.numbers.activeWindowMinutes}
            onChange={value => patchNum('activeWindowMinutes', value)}
          />
          <NumberInputRow
            id={`${idPrefix}-active-recheck-sec`}
            label={t('调用后补查最小间隔')}
            hint={t('实际取账号间隔与此值的较小者，最低 30 秒（默认 60 秒）')}
            unit={t('秒')}
            min={USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.min}
            max={USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.max}
            disabled={disabled || !draft.activeRecheckEnabled}
            value={draft.numbers.activeRecheckSeconds}
            onChange={value => patchNum('activeRecheckSeconds', value)}
          />
          <NumberInputRow
            id={`${idPrefix}-active-settle-sec`}
            label={t('上游落账缓冲')}
            hint={t('调用结束后至少等待该时长再补查，避免查到未扣费的旧值（默认 10 秒）')}
            unit={t('秒')}
            min={USAGE_SCHEDULE_LIMITS.activeSettleSeconds.min}
            max={USAGE_SCHEDULE_LIMITS.activeSettleSeconds.max}
            disabled={disabled || !draft.activeRecheckEnabled}
            value={draft.numbers.activeSettleSeconds}
            onChange={value => patchNum('activeSettleSeconds', value)}
          />
        </div>
      </ScheduleBlock>

      <ScheduleBlock
        title={t('空闲账号自动降频')}
        description={t('超过活跃判定窗口无新调用的启用账号自动进入长间隔队列，减少对上游的无意义轮询。')}
        headerAction={
          <Switch
            id={`${idPrefix}-idle-throttle`}
            checked={draft.idleThrottleEnabled}
            disabled={disabled}
            aria-label={t('开启空闲账号自动降频')}
            onCheckedChange={checked => patchBool('idleThrottleEnabled', checked === true)}
          />
        }
      >
        <div className='flex flex-col gap-2'>
          <NumberInputRow
            id={`${idPrefix}-idle-min`}
            label={t('独享出口空闲最短间隔')}
            hint={t('空闲账号实际间隔不低于此值（默认 30 分钟）')}
            unit={t('分钟')}
            min={USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.min}
            max={USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.max}
            disabled={disabled || !draft.idleThrottleEnabled}
            value={draft.numbers.idleMinIntervalMinutes}
            onChange={value => patchNum('idleMinIntervalMinutes', value)}
          />
          <NumberInputRow
            id={`${idPrefix}-shared-idle-min`}
            label={t('同出口多账号空闲最短间隔')}
            hint={t('同提供商多个账号共用直连或同一代理时生效（默认 60 分钟）')}
            unit={t('分钟')}
            min={USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.min}
            max={USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.max}
            disabled={disabled || !draft.idleThrottleEnabled}
            value={draft.numbers.sharedEgressIdleMinMinutes}
            onChange={value => patchNum('sharedEgressIdleMinMinutes', value)}
          />
        </div>
      </ScheduleBlock>

      <ScheduleBlock
        title={t('已禁用账号策略')}
        description={t('控制已禁用账号在后台自动查询余额时的处理方式（手动点击查询余额不受影响）。')}
        headerAction={
          <Select
            value={draft.disabledMode}
            disabled={disabled}
            onValueChange={value => onChange({ ...draft, disabledMode: value as DisabledAccountScheduleMode })}
          >
            <SelectTrigger className='w-[172px] h-7 text-xs' aria-label={t('已禁用账号策略')}>
              <SelectValue>{disabledModeLabel(draft.disabledMode)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='throttle'>{t('按最低间隔降频（默认）')}</SelectItem>
              <SelectItem value='followAccount'>{t('按账号自身间隔')}</SelectItem>
              <SelectItem value='skip'>{t('跳过自动查询')}</SelectItem>
            </SelectContent>
          </Select>
        }
      >
        {draft.disabledMode === 'throttle' ? (
          <NumberInputRow
            id={`${idPrefix}-disabled-min`}
            label={t('已禁用账号最短刷新间隔')}
            hint={t('禁用账号实际自动刷新间隔不低于此值（默认 60 分钟）')}
            unit={t('分钟')}
            min={USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.min}
            max={USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.max}
            disabled={disabled}
            value={draft.numbers.disabledMinIntervalMinutes}
            onChange={value => patchNum('disabledMinIntervalMinutes', value)}
          />
        ) : null}
      </ScheduleBlock>

      <ScheduleBlock
        title={t('同出口防风控错峰')}
        description={t('同一提供商下多个账号共用直连或同一代理出口时，后台自动查询按出口串行错峰派发，降低风控风险。')}
        headerAction={
          <Switch
            id={`${idPrefix}-stagger`}
            checked={draft.sharedEgressStaggerEnabled}
            disabled={disabled}
            aria-label={t('开启同出口防风控错峰')}
            onCheckedChange={checked => patchBool('sharedEgressStaggerEnabled', checked === true)}
          />
        }
      >
        <NumberInputRow
          id={`${idPrefix}-stagger-sec`}
          label={t('同出口最小错峰间隔')}
          hint={t('同一出口两次后台自动探测之间至少间隔该时长（默认 20 秒）')}
          unit={t('秒')}
          min={USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.min}
          max={USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.max}
          disabled={disabled || !draft.sharedEgressStaggerEnabled}
          value={draft.numbers.sharedEgressStaggerSeconds}
          onChange={value => patchNum('sharedEgressStaggerSeconds', value)}
        />
      </ScheduleBlock>

      <p className='m-0 text-[11px] leading-relaxed text-subtle'>
        {t('提示：如需让某个账号不受上述全局规则影响，可在「账号设置 → 查询设置」中将其调度模式切换为「严格按固定间隔」。')}
      </p>
    </div>
  )
}

function useUsageScheduleEditorState(active: boolean) {
  const snap = useUsageScheduleStore()
  const [draft, setDraft] = React.useState<ScheduleDraft>(() => draftFrom(snap.saved ?? DEFAULT_USAGE_SCHEDULE))
  const [localError, setLocalError] = React.useState('')
  const dirtyRef = React.useRef(false)
  const lastSavedRef = React.useRef<UsageScheduleSettings | null>(snap.saved)

  React.useEffect(() => {
    if (!active) return
    void loadUsageSchedule(true)
  }, [active])

  React.useEffect(() => {
    if (!snap.saved) return
    if (lastSavedRef.current !== snap.saved) {
      lastSavedRef.current = snap.saved
      if (!dirtyRef.current) {
        setDraft(draftFrom(snap.saved))
        setLocalError('')
      }
    }
  }, [snap.saved])

  const updateDraft = React.useCallback((next: ScheduleDraft) => {
    dirtyRef.current = true
    setDraft(next)
    setLocalError('')
  }, [])

  const parsed = React.useMemo(() => parseDraft(draft), [draft])
  const isDirty = React.useMemo(() => {
    if (!snap.saved) return false
    if ('error' in parsed) return true
    return !usageScheduleEquals(parsed.value, snap.saved)
  }, [parsed, snap.saved])

  const isDefault = React.useMemo(() => {
    if ('error' in parsed) return false
    return usageScheduleEquals(parsed.value, DEFAULT_USAGE_SCHEDULE)
  }, [parsed])

  const resetToDefault = React.useCallback(() => {
    dirtyRef.current = true
    setDraft(draftFrom(DEFAULT_USAGE_SCHEDULE))
    setLocalError('')
  }, [])

  const discardChanges = React.useCallback(() => {
    dirtyRef.current = false
    if (snap.saved) setDraft(draftFrom(snap.saved))
    setLocalError('')
  }, [snap.saved])

  const save = React.useCallback(async (): Promise<boolean> => {
    const check = parseDraft(draft)
    if ('error' in check) {
      setLocalError(check.error)
      toast(check.error, 'err')
      return false
    }
    setLocalError('')
    const saved = await persistUsageSchedule(check.value)
    if (saved) {
      dirtyRef.current = false
      lastSavedRef.current = saved
      setDraft(draftFrom(saved))
      return true
    }
    return false
  }, [draft])

  const refresh = React.useCallback(async () => {
    dirtyRef.current = false
    const fresh = await loadUsageSchedule(true)
    if (fresh) {
      lastSavedRef.current = fresh
      setDraft(draftFrom(fresh))
      setLocalError('')
    }
  }, [])

  return {
    snap,
    draft,
    error: localError || snap.error,
    isDirty,
    isDefault,
    updateDraft,
    resetToDefault,
    discardChanges,
    save,
    refresh,
  }
}

/** 设置页「网关 → 余额自动查询调度」卡片 */
export function UsageSchedulePanel({ active }: { active: boolean }) {
  const editor = useUsageScheduleEditorState(active)
  const ready = editor.snap.status === 'ready' && editor.snap.saved !== null
  const disabled = !ready || editor.snap.saving
  const customized = Boolean(editor.snap.saved && !usageScheduleEquals(editor.snap.saved, DEFAULT_USAGE_SCHEDULE))

  return (
    <Card render={<section />} className='panel' id='settings-usage-schedule'>
      <CardHeader className='flex-row items-center justify-between gap-3'>
        <div className='flex items-center gap-2 min-w-0'>
          <CardTitle>{t('余额自动查询调度')}</CardTitle>
          {editor.snap.status === 'loading' || editor.snap.status === 'idle' ? (
            <Badge variant='outline'>{t('检测中…')}</Badge>
          ) : editor.snap.status === 'unavailable' ? (
            <Badge variant='destructive'>{t('不可用')}</Badge>
          ) : editor.isDirty ? (
            <Badge variant='warning'>{t('未保存')}</Badge>
          ) : customized ? (
            <Badge variant='brand'>{t('已自定义')}</Badge>
          ) : (
            <Badge variant='success'>{t('默认策略')}</Badge>
          )}
        </div>
        <Button variant='ghost' size='sm' disabled={editor.snap.saving} onClick={() => void editor.refresh()}>
          {t('刷新')}
        </Button>
      </CardHeader>
      <CardContent className='panel-body flex flex-col gap-3'>
        <UsageScheduleEditor
          draft={editor.draft}
          disabled={disabled}
          idPrefix='settings-usage-schedule'
          onChange={editor.updateDraft}
        />
        {editor.error ? <Alert variant='destructive'>{editor.error}</Alert> : null}
        <div className='flex flex-wrap items-center justify-between gap-2 pt-1'>
          <div className='flex items-center gap-2'>
            <Button
              variant='ghost'
              size='sm'
              disabled={disabled || editor.isDefault}
              onClick={editor.resetToDefault}
            >
              {t('恢复默认')}
            </Button>
            {editor.isDirty ? (
              <Button variant='ghost' size='sm' disabled={disabled} onClick={editor.discardChanges}>
                {t('撤销改动')}
              </Button>
            ) : null}
          </div>
          <Button
            variant='default'
            size='sm'
            disabled={disabled || !editor.isDirty}
            onClick={() => void editor.save()}
          >
            {editor.snap.saving ? t('保存中…') : t('保存策略')}
          </Button>
        </div>
      </CardContent>
    </Card>
  )
}

/** 账号页顶栏「查询调度」快捷弹窗 */
export function UsageScheduleDialog({
  open,
  onOpenChange,
}: {
  open: boolean
  onOpenChange: (next: boolean) => void
}) {
  const editor = useUsageScheduleEditorState(open)
  const ready = editor.snap.status === 'ready' && editor.snap.saved !== null
  const disabled = !ready || editor.snap.saving

  return (
    <Dialog open={open} onOpenChange={next => { if (!editor.snap.saving) onOpenChange(next) }}>
      <DialogContent className='max-w-[580px]'>
        <DialogHeader>
          <DialogTitle>{t('余额自动查询调度策略')}</DialogTitle>
          <DialogDescription>
            {t('全局生效，与「设置 → 网关 → 余额自动查询调度」同步；保存后下一轮心跳（10 秒内）立即生效。')}
          </DialogDescription>
        </DialogHeader>
        <DialogBody className='flex flex-col gap-3'>
          {editor.snap.status === 'loading' && !editor.snap.saved ? (
            <p className='m-0 py-6 text-center text-xs text-subtle'>{t('正在读取调度策略…')}</p>
          ) : (
            <UsageScheduleEditor
              draft={editor.draft}
              disabled={disabled}
              idPrefix='dialog-usage-schedule'
              onChange={editor.updateDraft}
            />
          )}
          {editor.error ? <Alert variant='destructive'>{editor.error}</Alert> : null}
        </DialogBody>
        <DialogFooter>
          <Button
            variant='ghost'
            size='sm'
            disabled={disabled || editor.isDefault}
            onClick={editor.resetToDefault}
          >
            {t('恢复默认')}
          </Button>
          <span className='mr-auto text-[11px] text-subtle'>
            {editor.snap.saving ? t('保存中…') : editor.isDirty ? t('有未保存修改') : t('已同步')}
          </span>
          <Button variant='outline' size='sm' disabled={editor.snap.saving} onClick={() => onOpenChange(false)}>
            {t('关闭')}
          </Button>
          <Button
            variant='default'
            size='sm'
            disabled={disabled || !editor.isDirty}
            onClick={() => void editor.save().then(ok => { if (ok) onOpenChange(false) })}
          >
            {editor.snap.saving ? t('保存中…') : t('保存')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
