import * as React from 'react'
import {
  Alert, Badge, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogDescription,
  DialogFooter, DialogHeader, DialogTitle, Empty, Field, FieldLabel, Input, SearchInput,
  SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Spinner,
  Switch, cn,
} from '@ui'
import { t } from '../ui-kit/src/i18n'
import type {
  MaintenanceApi, ProviderWarmupRule, WarmupConfig, WarmupProviderOption,
  WarmupScheduleMode, WarmupWindowTarget,
} from './maintenance-types'

const WEEKDAYS = [
  { day: 1, label: () => t('周一') },
  { day: 2, label: () => t('周二') },
  { day: 3, label: () => t('周三') },
  { day: 4, label: () => t('周四') },
  { day: 5, label: () => t('周五') },
  { day: 6, label: () => t('周六') },
  { day: 0, label: () => t('周日') },
] as const

const HOUR_PRESETS = [5, 6, 12, 24] as const

function windowTargetText(target: WarmupWindowTarget): string {
  if (target === 'weekly') return t('每周窗口')
  if (target === '5h') return t('5 小时窗口')
  return t('每周或 5 小时')
}

function summarizeDraft(draft: WarmupConfig): string {
  if (!draft.enabled) return t('自动预热已关闭')
  const win = windowTargetText(draft.windowTarget)
  if (draft.scheduleMode === 'on_reset') {
    return t('满额自动触发（{win} · 冷却 {hours}h）', { win, hours: draft.cooldownHours })
  }
  if (draft.scheduleMode === 'weekly') {
    const names = draft.weeklyDays
      .map(d => WEEKDAYS.find(item => item.day === d)?.label() || '')
      .filter(Boolean)
      .join('、')
    return names
      ? t('每{days} {time} · {win}', { days: names, time: draft.runTime, win })
      : t('按周 {time} · {win}', { time: draft.runTime, win })
  }
  if (draft.scheduleMode === 'daily') {
    return draft.everyDays <= 1
      ? t('每天 {time} · {win}', { time: draft.runTime, win })
      : t('每 {days} 天 {time} · {win}', { days: draft.everyDays, time: draft.runTime, win })
  }
  return t('每 {hours} 小时 · {win}', { hours: draft.everyHours, win })
}

function defaultRuleFor(provider: WarmupProviderOption): ProviderWarmupRule {
  const targets: Record<string, string> = {}
  for (const g of provider.groups) {
    if (g.defaultModel) targets[g.id] = g.defaultModel
  }
  return {
    enabled: false,
    accountScope: 'all_enabled',
    accountIds: [],
    targets,
  }
}

function matchesProviderSearch(provider: WarmupProviderOption, keyword: string): boolean {
  if (!keyword) return true
  if (provider.label.toLowerCase().includes(keyword)) return true
  if (provider.id.toLowerCase().includes(keyword)) return true
  if (provider.accounts.some(acc => acc.name.toLowerCase().includes(keyword))) return true
  if (provider.groups.some(group => (
    group.name.toLowerCase().includes(keyword)
    || group.id.toLowerCase().includes(keyword)
    || group.defaultModel.toLowerCase().includes(keyword)
    || group.models.some(model => model.toLowerCase().includes(keyword))
  ))) {
    return true
  }
  return false
}

export function MaintenanceWarmupDialog({
  api,
  onClose,
  onSaved,
}: {
  api: MaintenanceApi
  onClose(): void
  onSaved(): void
}) {
  const [loading, setLoading] = React.useState(true)
  const [saving, setSaving] = React.useState(false)
  const [error, setError] = React.useState('')
  const [providers, setProviders] = React.useState<WarmupProviderOption[]>([])
  const [draft, setDraft] = React.useState<WarmupConfig | null>(null)
  const [search, setSearch] = React.useState('')
  const [onlyEnabled, setOnlyEnabled] = React.useState(false)

  React.useEffect(() => {
    let alive = true
    const load = async () => {
      if (!api.getWarmupConfig) {
        setError(t('当前网关不支持账号预热配置，请先更新网关'))
        setLoading(false)
        return
      }
      try {
        const data = await api.getWarmupConfig()
        if (!alive) return
        const nextProviders = data.providers || []
        const mergedRules: Record<string, ProviderWarmupRule> = { ...(data.config.providers || {}) }
        for (const p of nextProviders) {
          if (!mergedRules[p.id]) {
            mergedRules[p.id] = defaultRuleFor(p)
          }
        }
        setProviders(nextProviders)
        setDraft({
          ...data.config,
          prompt: data.config.prompt || '你好',
          providers: mergedRules,
        })
        setError('')
      } catch (cause) {
        if (alive) setError(cause instanceof Error ? cause.message : String(cause))
      } finally {
        if (alive) setLoading(false)
      }
    }
    void load()
    return () => { alive = false }
  }, [api])

  const enabledProviderCount = React.useMemo(() => {
    if (!draft) return 0
    return providers.reduce((count, provider) => (
      draft.providers[provider.id]?.enabled ? count + 1 : count
    ), 0)
  }, [draft, providers])

  const filteredProviders = React.useMemo(() => {
    const keyword = search.trim().toLowerCase()
    return providers.filter(provider => {
      if (onlyEnabled && !draft?.providers[provider.id]?.enabled) return false
      return matchesProviderSearch(provider, keyword)
    })
  }, [draft, onlyEnabled, providers, search])

  const updateProvider = (pid: string, patch: Partial<ProviderWarmupRule>) => {
    setDraft(prev => {
      if (!prev) return prev
      const current = prev.providers[pid] || { enabled: false, accountScope: 'all_enabled', accountIds: [], targets: {} }
      return {
        ...prev,
        providers: {
          ...prev.providers,
          [pid]: { ...current, ...patch },
        },
      }
    })
  }

  const toggleWeekday = (day: number) => {
    setDraft(prev => {
      if (!prev) return prev
      const exists = prev.weeklyDays.includes(day)
      const next = exists ? prev.weeklyDays.filter(d => d !== day) : [...prev.weeklyDays, day]
      return { ...prev, weeklyDays: next }
    })
  }

  const handleSave = async () => {
    if (!draft || saving || !api.saveWarmupConfig) return
    const anyProviderEnabled = Object.values(draft.providers).some(
      rule => rule.enabled && Object.keys(rule.targets).length > 0,
    )
    if (draft.enabled && !anyProviderEnabled) {
      setError(t('请至少启用一个提供商并勾选要预热的配额分组'))
      return
    }
    if (draft.enabled && draft.scheduleMode === 'weekly' && draft.weeklyDays.length === 0) {
      setError(t('按周执行时请至少选择一个星期'))
      return
    }
    setSaving(true)
    setError('')
    try {
      await api.saveWarmupConfig({
        ...draft,
        prompt: draft.prompt.trim() || '你好',
      })
      onSaved()
      onClose()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      setSaving(false)
    }
  }

  const hasActiveFilter = Boolean(search.trim()) || onlyEnabled

  return (
    <Dialog open onOpenChange={(open, event) => { if (!open) { if (saving) event.cancel(); else onClose() } }}>
      <DialogContent
        className={cn(
          'flex max-h-[min(88dvh,760px)] w-[min(1000px,calc(100vw-32px))] flex-col text-foreground',
          !loading && draft && 'min-[860px]:h-[min(86dvh,700px)]',
        )}
        showCloseButton={!saving}
      >
        <div className='flex min-h-0 flex-1 flex-col'>
          <DialogHeader className='shrink-0 flex-col items-start gap-1 [&_h2]:m-0 [&_h2]:flex-none [&_p]:m-0'>
            <DialogTitle>{t('账号预热配置')}</DialogTitle>
            <DialogDescription className='text-xs text-muted-foreground'>
              {t('按周期或满额状态发送极简对话，提前启动每周或 5 小时额度倒计时。')}
            </DialogDescription>
          </DialogHeader>

          {error ? (
            <div className='shrink-0 border-b border-hairline px-5 py-2.5'>
              <Alert variant='destructive'>{error}</Alert>
            </div>
          ) : null}

          {loading ? (
            <DialogBody className='flex min-h-[220px] flex-1 items-center justify-center'>
              <Empty><Spinner />{t('正在加载预热配置…')}</Empty>
            </DialogBody>
          ) : draft ? (
            <DialogBody className='min-h-0 flex-1 gap-0 overflow-y-auto p-0 min-[860px]:overflow-hidden'>
              <div className='grid grid-cols-1 divide-y divide-hairline min-[860px]:min-h-0 min-[860px]:flex-1 min-[860px]:grid-cols-[minmax(370px,420px)_minmax(0,1fr)] min-[860px]:grid-rows-[minmax(0,1fr)] min-[860px]:divide-x min-[860px]:divide-y-0'>
                {/* 左栏：基础与调度配置（含预热提示词与满额窗口开关，窄屏下也在上方） */}
                <div className='flex min-h-0 flex-col gap-3.5 bg-surface-2/35 p-5 min-[860px]:overflow-y-auto'>
                  <div className='text-xs font-semibold text-subtle'>{t('基础配置')}</div>

                  <div className='flex items-center justify-between gap-3 rounded-md border border-hairline bg-surface px-3.5 py-2.5'>
                    <div className='min-w-0'>
                      <div className='text-xs font-semibold'>{t('开启自动预热')}</div>
                      <div className='text-[11px] text-muted-foreground'>
                        {draft.enabled ? t('当前计划：{plan}', { plan: summarizeDraft(draft) }) : t('关闭后不影响在账号页手动预热')}
                      </div>
                    </div>
                    <Switch
                      checked={draft.enabled}
                      disabled={saving}
                      onCheckedChange={enabled => { setError(''); setDraft(prev => (prev ? { ...prev, enabled } : prev)) }}
                      aria-label={t('开启自动预热')}
                    />
                  </div>

                  <Field>
                    <FieldLabel>{t('预热目标窗口')}</FieldLabel>
                    <SegmentedControl<WarmupWindowTarget>
                      className='w-fit max-w-full'
                      aria-label={t('预热目标窗口')}
                      value={draft.windowTarget}
                      onValueChange={windowTarget => setDraft(prev => (prev ? { ...prev, windowTarget } : prev))}
                      options={[
                        { value: 'weekly', label: t('每周窗口') },
                        { value: '5h', label: t('5 小时窗口') },
                        { value: 'either', label: t('每周或 5 小时') },
                      ]}
                    />
                    <span className='text-[11px] text-muted-foreground'>
                      {draft.windowTarget === 'weekly'
                        ? t('只在每周额度为 100% 且未开始倒计时时预热，一周仅需触发一次。')
                        : draft.windowTarget === '5h'
                          ? t('针对 5 小时滚动窗口预热，提前开启当前 5 小时重置倒计时。')
                          : t('每周或 5 小时任一窗口处于 100% 未计时状态时即触发预热。')}
                    </span>
                  </Field>

                  <Field>
                    <FieldLabel>{t('执行频率')}</FieldLabel>
                    <SegmentedControl<WarmupScheduleMode>
                      className='w-fit max-w-full'
                      aria-label={t('执行频率')}
                      value={draft.scheduleMode}
                      onValueChange={scheduleMode => { setError(''); setDraft(prev => (prev ? { ...prev, scheduleMode } : prev)) }}
                      options={[
                        { value: 'weekly', label: t('按周') },
                        { value: 'daily', label: t('按天') },
                        { value: 'hourly', label: t('按小时') },
                        { value: 'on_reset', label: t('满额自动') },
                      ]}
                    />

                    {draft.scheduleMode === 'weekly' ? (
                      <div className='mt-2 flex flex-col gap-2.5 rounded-md border border-hairline bg-surface p-3 text-xs'>
                        <div className='flex flex-wrap items-center gap-1.5'>
                          {WEEKDAYS.map(item => {
                            const active = draft.weeklyDays.includes(item.day)
                            return (
                              <Button
                                key={item.day}
                                type='button'
                                size='xs'
                                variant={active ? 'default' : 'outline'}
                                onClick={() => toggleWeekday(item.day)}
                              >
                                {item.label()}
                              </Button>
                            )
                          })}
                        </div>
                        <div className='flex items-center justify-between gap-2 border-t border-hairline pt-2'>
                          <span className='text-muted-foreground'>{t('执行时间')}</span>
                          <Input
                            type='time'
                            value={draft.runTime}
                            onChange={e => setDraft(prev => (prev ? { ...prev, runTime: e.target.value || '08:00' } : prev))}
                            className='h-7 w-[116px] font-mono text-xs'
                            aria-label={t('每周执行时间')}
                          />
                        </div>
                      </div>
                    ) : null}

                    {draft.scheduleMode === 'daily' ? (
                      <div className='mt-2 flex flex-wrap items-center justify-between gap-2.5 rounded-md border border-hairline bg-surface p-3 text-xs'>
                        <div className='flex items-center gap-1.5'>
                          <span>{t('每隔')}</span>
                          <Input
                            type='number'
                            min={1}
                            max={30}
                            value={String(draft.everyDays)}
                            onChange={e => setDraft(prev => (prev ? { ...prev, everyDays: Math.max(1, Math.min(30, Number(e.target.value) || 1)) } : prev))}
                            className='h-7 w-[64px] text-center text-xs'
                            aria-label={t('间隔天数')}
                          />
                          <span>{t('天（1 即每天）')}</span>
                        </div>
                        <div className='flex items-center gap-2'>
                          <span className='text-muted-foreground'>{t('执行时间')}</span>
                          <Input
                            type='time'
                            value={draft.runTime}
                            onChange={e => setDraft(prev => (prev ? { ...prev, runTime: e.target.value || '07:00' } : prev))}
                            className='h-7 w-[116px] font-mono text-xs'
                            aria-label={t('每天执行时间')}
                          />
                        </div>
                      </div>
                    ) : null}

                    {draft.scheduleMode === 'hourly' ? (
                      <div className='mt-2 flex flex-wrap items-center justify-between gap-2.5 rounded-md border border-hairline bg-surface p-3 text-xs'>
                        <div className='flex items-center gap-1.5'>
                          <span>{t('每隔')}</span>
                          <Input
                            type='number'
                            min={1}
                            max={168}
                            value={String(draft.everyHours)}
                            onChange={e => setDraft(prev => (prev ? { ...prev, everyHours: Math.max(1, Math.min(168, Number(e.target.value) || 5)) } : prev))}
                            className='h-7 w-[68px] text-center text-xs'
                            aria-label={t('间隔小时数')}
                          />
                          <span>{t('小时执行一次')}</span>
                        </div>
                        <div className='flex items-center gap-1'>
                          {HOUR_PRESETS.map(hours => (
                            <Button
                              key={hours}
                              type='button'
                              size='xs'
                              variant={draft.everyHours === hours ? 'default' : 'outline'}
                              onClick={() => setDraft(prev => (prev ? { ...prev, everyHours: hours } : prev))}
                            >
                              {`${hours}h`}
                            </Button>
                          ))}
                        </div>
                      </div>
                    ) : null}

                    {draft.scheduleMode === 'on_reset' ? (
                      <div className='mt-2 flex items-center justify-between gap-3 rounded-md border border-hairline bg-surface p-3 text-xs'>
                        <div className='min-w-0'>
                          <div className='font-medium'>{t('检测到目标窗口恢复 100% 未计时自动预热')}</div>
                          <div className='text-[11px] text-muted-foreground'>{t('同一账号同一配额组触发后进入冷却，防止重复发送')}</div>
                        </div>
                        <div className='flex shrink-0 items-center gap-1.5'>
                          <span className='text-muted-foreground'>{t('冷却')}</span>
                          <Input
                            type='number'
                            min={1}
                            max={168}
                            value={String(draft.cooldownHours)}
                            onChange={e => setDraft(prev => (prev ? { ...prev, cooldownHours: Math.max(1, Math.min(168, Number(e.target.value) || 4)) } : prev))}
                            className='h-7 w-[64px] text-center text-xs'
                            aria-label={t('冷却小时数')}
                          />
                          <span className='text-muted-foreground'>{t('小时')}</span>
                        </div>
                      </div>
                    ) : null}
                  </Field>

                  <Field>
                    <div className='flex items-center justify-between gap-2'>
                      <FieldLabel>{t('预热提示词')}</FieldLabel>
                      {draft.prompt !== '你好' ? (
                        <Button
                          type='button'
                          variant='link'
                          size='xs'
                          onClick={() => setDraft(prev => (prev ? { ...prev, prompt: '你好' } : prev))}
                        >
                          {t('恢复默认')}
                        </Button>
                      ) : null}
                    </div>
                    <Input
                      value={draft.prompt}
                      placeholder='你好'
                      onChange={e => setDraft(prev => (prev ? { ...prev, prompt: e.target.value } : prev))}
                    />
                  </Field>

                  {draft.scheduleMode !== 'on_reset' ? (
                    <div className='flex items-center justify-between gap-3 rounded-md border border-hairline bg-surface px-3.5 py-2.5 text-xs'>
                      <div className='min-w-0'>
                        <div className='font-medium'>{t('仅预热满额（100%）未计时的窗口')}</div>
                        <div className='text-[11px] text-muted-foreground'>{t('目标窗口已在倒计时中的自动跳过，不重复消耗额度')}</div>
                      </div>
                      <Switch
                        checked={draft.onlyFullWindow}
                        onCheckedChange={onlyFullWindow => setDraft(prev => (prev ? { ...prev, onlyFullWindow } : prev))}
                        aria-label={t('仅预热满额未计时窗口')}
                      />
                    </div>
                  ) : null}
                </div>

                {/* 右栏：预热范围与配额组列表（固定搜索栏 + 独立滚动） */}
                <div className='flex min-h-0 flex-col min-[860px]:overflow-hidden'>
                  <div className='flex shrink-0 flex-col gap-2.5 border-b border-hairline px-5 py-3.5'>
                    <div className='flex items-center justify-between gap-2'>
                      <div className='flex min-w-0 items-center gap-2'>
                        <span className='text-xs font-semibold text-subtle'>{t('预热范围与配额组')}</span>
                        {providers.length > 0 ? (
                          <Badge variant='outline' shape='tag' className='text-[10.5px] tabular-nums'>
                            {t('已启用 {enabled} / {total}', { enabled: enabledProviderCount, total: providers.length })}
                          </Badge>
                        ) : null}
                      </div>
                      {providers.length > 0 && (enabledProviderCount > 0 || onlyEnabled) ? (
                        <Button
                          type='button'
                          size='xs'
                          variant={onlyEnabled ? 'default' : 'ghost'}
                          className='h-6 shrink-0 px-2 text-[11px]'
                          onClick={() => setOnlyEnabled(prev => !prev)}
                        >
                          {t('仅看已启用')}
                        </Button>
                      ) : null}
                    </div>

                    {providers.length > 0 ? (
                      <SearchInput
                        value={search}
                        onValueChange={setSearch}
                        onKeyDown={e => { if (e.key === 'Enter') e.preventDefault() }}
                        placeholder={t('搜索提供商、账号或配额组…')}
                        aria-label={t('搜索提供商、账号或配额组')}
                      />
                    ) : null}
                  </div>

                  <div className='flex min-h-0 flex-1 flex-col gap-2.5 px-5 py-4 min-[860px]:overflow-y-auto'>
                    {providers.length === 0 ? (
                      <div className='rounded-md border border-hairline bg-surface-2 p-3 text-xs text-muted-foreground'>
                        {t('当前暂无已添加的账号，请先在「账号」页添加账号后再配置预热范围。')}
                      </div>
                    ) : filteredProviders.length === 0 ? (
                      <Empty className='my-auto py-8'>
                        <span className='text-xs text-muted-foreground'>{t('没有匹配的提供商或配额组')}</span>
                        {hasActiveFilter ? (
                          <Button
                            type='button'
                            variant='outline'
                            size='xs'
                            onClick={() => {
                              setSearch('')
                              setOnlyEnabled(false)
                            }}
                          >
                            {onlyEnabled ? t('清除筛选') : t('清空搜索')}
                          </Button>
                        ) : null}
                      </Empty>
                    ) : (
                      filteredProviders.map(provider => {
                        const rule = draft.providers[provider.id] || defaultRuleFor(provider)
                        const enabledCount = provider.accounts.filter(a => a.enabled).length
                        return (
                          <div
                            key={provider.id}
                            className={cn(
                              'flex shrink-0 flex-col gap-2 rounded-md border border-hairline bg-surface-2 px-3 py-2.5',
                              rule.enabled ? 'border-primary-bd/70' : 'opacity-75',
                            )}
                          >
                            <div className='flex items-center justify-between gap-2'>
                              <div className='flex min-w-0 items-center gap-2'>
                                <span className='truncate text-xs font-semibold'>{provider.label}</span>
                                <Badge variant='outline' shape='tag' className='shrink-0 text-[10.5px]'>
                                  {t('{n} 个启用', { n: enabledCount })}
                                </Badge>
                              </div>
                              <Switch
                                size='sm'
                                checked={rule.enabled}
                                onCheckedChange={enabled => {
                                  setError('')
                                  const nextTargets = Object.keys(rule.targets).length > 0
                                    ? rule.targets
                                    : defaultRuleFor(provider).targets
                                  updateProvider(provider.id, { enabled, targets: nextTargets })
                                }}
                                aria-label={provider.label}
                              />
                            </div>

                            {rule.enabled ? (
                              <>
                                <div className='flex flex-wrap items-center justify-between gap-2'>
                                  <span className='text-[11.5px] text-muted-foreground'>{t('作用账号')}</span>
                                  <SegmentedControl<'all_enabled' | 'selected'>
                                    aria-label={t('账号范围')}
                                    value={rule.accountScope}
                                    onValueChange={accountScope => updateProvider(provider.id, { accountScope })}
                                    options={[
                                      { value: 'all_enabled', label: t('全部启用账号') },
                                      { value: 'selected', label: t('指定账号') },
                                    ]}
                                  />
                                </div>

                                {rule.accountScope === 'selected' ? (
                                  <div className='grid max-h-[120px] grid-cols-2 gap-1 overflow-y-auto rounded-sm border border-hairline bg-surface p-1.5'>
                                    {provider.accounts.map(acc => {
                                      const checked = rule.accountIds.includes(acc.id)
                                      return (
                                        <label
                                          key={acc.id}
                                          className={cn(
                                            'flex cursor-pointer items-center gap-1.5 rounded-xs px-1.5 py-1 text-[11.5px] hover:bg-nav-hover',
                                            !acc.enabled && 'opacity-50',
                                          )}
                                        >
                                          <Checkbox
                                            checked={checked}
                                            disabled={!acc.enabled}
                                            onCheckedChange={v => {
                                              const nextIds = v
                                                ? [...new Set([...rule.accountIds, acc.id])]
                                                : rule.accountIds.filter(id => id !== acc.id)
                                              updateProvider(provider.id, { accountIds: nextIds })
                                            }}
                                          />
                                          <span className='truncate'>{acc.name}</span>
                                        </label>
                                      )
                                    })}
                                  </div>
                                ) : null}

                                <div className='flex flex-col gap-1.5 pt-0.5'>
                                  {provider.groups.map(group => {
                                    const checked = group.id in rule.targets
                                    const selectedModel = rule.targets[group.id] || group.defaultModel || ''
                                    const modelList = group.models.length
                                      ? group.models
                                      : (selectedModel ? [selectedModel] : [])
                                    return (
                                      <div key={group.id} className='flex items-center justify-between gap-2 rounded-sm border border-hairline bg-surface px-2.5 py-1.5'>
                                        <label className='flex min-w-0 cursor-pointer items-center gap-2 text-xs'>
                                          <Checkbox
                                            checked={checked}
                                            disabled={!selectedModel && modelList.length === 0}
                                            onCheckedChange={v => {
                                              const nextTargets = { ...rule.targets }
                                              if (v) nextTargets[group.id] = selectedModel || modelList[0] || ''
                                              else delete nextTargets[group.id]
                                              updateProvider(provider.id, { targets: nextTargets })
                                            }}
                                          />
                                          <span className='truncate font-medium'>{group.name}</span>
                                        </label>
                                        {modelList.length > 0 ? (
                                          <Select
                                            value={selectedModel}
                                            disabled={!checked}
                                            onValueChange={model => {
                                              if (!model) return
                                              updateProvider(provider.id, { targets: { ...rule.targets, [group.id]: model } })
                                            }}
                                          >
                                            <SelectTrigger className='h-6 w-[180px] shrink-0 font-mono text-[11px] sm:w-[196px]' aria-label={group.name}>
                                              <SelectValue>{selectedModel || t('选择模型')}</SelectValue>
                                            </SelectTrigger>
                                            <SelectContent>
                                              {modelList.map(m => <SelectItem key={m} value={m}>{m}</SelectItem>)}
                                            </SelectContent>
                                          </Select>
                                        ) : (
                                          <span className='shrink-0 text-[11px] text-muted-foreground'>{t('暂无可用模型，请先刷新模型目录')}</span>
                                        )}
                                      </div>
                                    )
                                  })}
                                </div>
                              </>
                            ) : null}
                          </div>
                        )
                      })
                    )}
                  </div>
                </div>
              </div>
            </DialogBody>
          ) : (
            <DialogBody className='min-h-[120px] flex-1' />
          )}

          <DialogFooter className='shrink-0'>
            <Button type='button' variant='ghost' disabled={saving} onClick={onClose}>{t('取消')}</Button>
            <Button type='button' variant='default' disabled={loading || saving || !draft} onClick={() => void handleSave()}>
              {saving ? <Spinner /> : null}
              {saving ? t('保存中…') : t('保存配置')}
            </Button>
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  )
}
