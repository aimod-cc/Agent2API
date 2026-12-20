import * as React from 'react'
import {
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogSection,
  DialogTitle,
  Input,
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  InputGroupText,
  Label,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  type MultiSelectOption,
} from '@ui'
import { t } from '../../i18n'
import {
  CONCURRENCY_PRESETS,
  EXPIRY_PRESET_DAYS,
  LIMIT_PERIODS,
  MAX_KEY_CONCURRENT,
  errorMessage,
  formatDateTimeLocalInput,
  formatExact,
  formatKeyTimeShort,
  parseDateTimeLocalInput,
  parseMaxConcurrentDraft,
  periodFullLabel,
  shared,
  toast,
  tokenMultiplier,
  tokenUnitLabel,
  type AccountOption,
  type KeyEntry,
  type KeysPayload,
  type LimitPeriodKey,
  type ListMode,
  type PeriodFieldDraft,
  type ProviderOption,
  type RoutingGroupOption,
  type TokenUnit,
} from './keys-types'
import {
  EXTEND_PRESETS,
  MAX_EXTEND_DAYS,
  MAX_EXTEND_HOURS,
  buildBatchExecutionPlan,
  getActiveFields,
  parseExtendDurationMs,
  previewExpiry,
  previewScopeDimension,
  type BatchDraft,
  type BatchFieldKey,
  type BatchUsageDraft,
  type BatchUsageMode,
  type ExpiryBatchOp,
  type ExpiryDraft,
  type ExtendUnit,
  type ScopeBatchOp,
  type ScopeDimension,
  type ScopeDraft,
} from './keys-batch-logic'
import {
  BatchScopeField,
  FieldStateMeta,
  buildAccountOptions,
  buildModelOptions,
} from './keys-batch-parts'

const TOKEN_UNITS: readonly TokenUnit[] = ['unit', 'wan', 'yi']

function fieldLabel(key: BatchFieldKey): string {
  switch (key) {
    case 'expiry': return t('有效期')
    case 'providers': return t('提供商')
    case 'accounts': return t('账号')
    case 'routingGroups': return t('路由组')
    case 'models': return t('模型')
    case 'maxConcurrent': return t('最大并发')
    case 'usageLimit': return t('用量限制')
  }
}

function emptyPeriodFields(unit: TokenUnit): Record<LimitPeriodKey, PeriodFieldDraft> {
  return {
    daily: { amount: '', unit },
    weekly: { amount: '', unit },
    monthly: { amount: '', unit },
    total: { amount: '', unit },
  }
}

function emptyScopeDraft(): ScopeDraft {
  return { op: 'keep', listMode: 'allow', values: [] }
}

export type KeyBatchModalProps = {
  targets: readonly KeyEntry[]
  providers: readonly ProviderOption[]
  accounts: readonly AccountOption[]
  routingGroups: readonly RoutingGroupOption[]
  modelsByProvider: Record<string, string[]>
  onClose: () => void
  onSaved: (
    next: KeysPayload | null | undefined,
    summary: { updated: number; failed: number; skipped?: number; fields: string[] },
  ) => void
}

export function KeyBatchModal({
  targets,
  providers,
  accounts,
  routingGroups,
  modelsByProvider,
  onClose,
  onSaved,
}: KeyBatchModalProps) {
  const [expiryDraft, setExpiryDraft] = React.useState<ExpiryDraft>({
    op: 'keep',
    overwriteInput: '',
    extendAmount: '7',
    extendUnit: 'days',
  })

  const [scopes, setScopes] = React.useState<Record<ScopeDimension, ScopeDraft>>({
    providers: emptyScopeDraft(),
    accounts: emptyScopeDraft(),
    routingGroups: emptyScopeDraft(),
    models: emptyScopeDraft(),
  })

  const [maxConcurrentDirty, setMaxConcurrentDirty] = React.useState(false)
  const [maxConcurrentInput, setMaxConcurrentInput] = React.useState('')

  const [usageDraft, setUsageDraft] = React.useState<BatchUsageDraft>({
    mode: 'keep',
    fields: emptyPeriodFields('wan'),
  })

  const [saving, setSaving] = React.useState(false)
  const [progressText, setProgressText] = React.useState('')
  const [error, setError] = React.useState('')
  const savingRef = React.useRef(false)

  const updateScope = (dim: ScopeDimension, updater: (prev: ScopeDraft) => ScopeDraft) => {
    setError('')
    setScopes(prev => ({ ...prev, [dim]: updater(prev[dim]) }))
  }

  const handleScopeOpChange = (dim: ScopeDimension, nextOp: ScopeBatchOp) => {
    updateScope(dim, prev => {
      if (nextOp === 'keep') {
        return { op: 'keep', listMode: 'allow', values: [] }
      }
      return {
        ...prev,
        op: nextOp,
        listMode: nextOp === 'overwrite' ? prev.listMode : 'allow',
      }
    })
  }

  const handleScopeValueChange = (dim: ScopeDimension, nextValues: string[]) => {
    updateScope(dim, prev => ({
      ...prev,
      op: prev.op === 'keep' ? 'overwrite' : prev.op,
      values: nextValues,
    }))
  }

  const handleScopeModeChange = (dim: ScopeDimension, nextMode: ListMode) => {
    updateScope(dim, prev => ({
      ...prev,
      op: 'overwrite',
      listMode: nextMode,
    }))
  }

  const handleScopeClearToUnlimited = (dim: ScopeDimension) => {
    updateScope(dim, () => ({
      op: 'overwrite',
      listMode: 'allow',
      values: [],
    }))
  }

  const providerOptions = React.useMemo<MultiSelectOption[]>(
    () => providers.map(p => ({ value: p.id, label: t(p.label ?? p.id) })),
    [providers],
  )
  const overwriteProviders = scopes.providers.op === 'overwrite' ? scopes.providers.values : []
  const overwriteProviderMode = scopes.providers.listMode
  const accountOptions = React.useMemo(
    () => buildAccountOptions(accounts, overwriteProviders, overwriteProviderMode, scopes.accounts.values),
    [accounts, overwriteProviders, overwriteProviderMode, scopes.accounts.values],
  )
  const groupOptions = React.useMemo<MultiSelectOption[]>(
    () => routingGroups.map(g => ({ value: g.id, label: g.name + ' (' + g.model + ')' })),
    [routingGroups],
  )
  const modelOptions = React.useMemo(
    () => buildModelOptions(modelsByProvider, overwriteProviders, overwriteProviderMode, scopes.models.values),
    [modelsByProvider, overwriteProviders, overwriteProviderMode, scopes.models.values],
  )

  const draft: BatchDraft = React.useMemo(
    () => ({
      expiry: expiryDraft,
      scopes,
      maxConcurrent: { dirty: maxConcurrentDirty, input: maxConcurrentInput },
      usageLimit: usageDraft,
    }),
    [expiryDraft, scopes, maxConcurrentDirty, maxConcurrentInput, usageDraft],
  )

  const changedFields = React.useMemo(() => getActiveFields(draft), [draft])
  const scopeDirtyCount = (['providers', 'accounts', 'routingGroups', 'models'] as const).filter(
    dim => scopes[dim].op !== 'keep',
  ).length
  const limitsDirtyCount = (maxConcurrentDirty ? 1 : 0) + (usageDraft.mode !== 'keep' ? 1 : 0)

  const parsedExpiry = parseDateTimeLocalInput(expiryDraft.overwriteInput)
  const parsedExtend = parseExtendDurationMs(expiryDraft.extendAmount, expiryDraft.extendUnit)
  const parsedConc = parseMaxConcurrentDraft(maxConcurrentInput)
  const activeConcPreset = maxConcurrentDirty && parsedConc.ok ? parsedConc.value : undefined

  const nowMs = Date.now()
  const expiryStats = React.useMemo(
    () => previewExpiry(targets, expiryDraft, nowMs),
    [targets, expiryDraft, nowMs],
  )
  const providerStats = React.useMemo(
    () => previewScopeDimension(targets, 'providers', scopes.providers),
    [targets, scopes.providers],
  )
  const accountStats = React.useMemo(
    () => previewScopeDimension(targets, 'accounts', scopes.accounts),
    [targets, scopes.accounts],
  )
  const groupStats = React.useMemo(
    () => previewScopeDimension(targets, 'routingGroups', scopes.routingGroups),
    [targets, scopes.routingGroups],
  )
  const modelStats = React.useMemo(
    () => previewScopeDimension(targets, 'models', scopes.models),
    [targets, scopes.models],
  )
  const livePlan = React.useMemo(
    () => buildBatchExecutionPlan(targets, draft, nowMs),
    [targets, draft, nowMs],
  )

  const handleExpiryOpChange = (next: string) => {
    const op = next as ExpiryBatchOp
    setError('')
    setExpiryDraft(prev => ({ ...prev, op }))
  }

  const handleUsageModeChange = (nextMode: string) => {
    const mode = nextMode as BatchUsageMode
    setError('')
    if (mode === 'keep') {
      setUsageDraft(prev => ({ ...prev, mode: 'keep' }))
      return
    }
    const switchedMetric =
      (usageDraft.mode === 'tokens' && mode === 'requests') ||
      (usageDraft.mode === 'requests' && mode === 'tokens')
    const defaultUnit: TokenUnit = mode === 'tokens' ? 'wan' : 'unit'
    setUsageDraft(prev => ({
      mode,
      fields: switchedMetric
        ? emptyPeriodFields(defaultUnit)
        : {
            daily: { ...prev.fields.daily, unit: mode === 'tokens' ? prev.fields.daily.unit || 'wan' : 'unit' },
            weekly: { ...prev.fields.weekly, unit: mode === 'tokens' ? prev.fields.weekly.unit || 'wan' : 'unit' },
            monthly: { ...prev.fields.monthly, unit: mode === 'tokens' ? prev.fields.monthly.unit || 'wan' : 'unit' },
            total: { ...prev.fields.total, unit: mode === 'tokens' ? prev.fields.total.unit || 'wan' : 'unit' },
          },
    }))
  }

  const updateUsageField = (period: LimitPeriodKey, patch: Partial<{ amount: string; unit: TokenUnit }>) => {
    setError('')
    setUsageDraft(prev => ({
      ...prev,
      fields: { ...prev.fields, [period]: { ...prev.fields[period], ...patch } },
    }))
  }

  async function handleSave(): Promise<void> {
    if (savingRef.current) return
    const plan = buildBatchExecutionPlan(targets, draft, Date.now())
    if (!plan.ok) {
      setError(plan.error)
      return
    }
    if (plan.operations.length === 0) {
      setError(t('所选 Key 均被跳过，无实际可更新项'))
      return
    }
    const api = shared().workbuddyDesktop
    if (!api) {
      setError(t('后端桥不可用'))
      return
    }

    savingRef.current = true
    setSaving(true)
    setError('')

    let latestPayload: KeysPayload | null | undefined = null
    let updated = 0
    let failed = 0
    let firstError = ''

    try {
      const total = plan.operations.length
      for (let i = 0; i < total; i += 1) {
        const { entry, patch } = plan.operations[i]
        setProgressText(t('正在应用 ({cur}/{total})…', { cur: i + 1, total }))
        try {
          latestPayload = await api.updateKey(entry.id, patch)
          updated += 1
        } catch (err) {
          failed += 1
          if (!firstError) firstError = errorMessage(err)
        }
      }

      if (!latestPayload && updated > 0) {
        try {
          latestPayload = await api.getKeys()
        } catch {
          // 忽略补拉异常，沿用现有列表
        }
      }

      if (updated === 0) {
        setError(t('批量保存失败：{reason}', { reason: firstError || t('未知错误') }))
        return
      }

      const fields = plan.activeFields.map(fieldLabel)
      onSaved(latestPayload, {
        updated,
        failed,
        skipped: plan.skippedKeysCount,
        fields,
      })
      onClose()
      if (failed > 0) {
        toast(
          t('已更新 {ok} 把 Key，{fail} 把失败：{reason}', {
            ok: updated,
            fail: failed,
            reason: firstError,
          }),
          'err',
        )
      }
    } finally {
      savingRef.current = false
      setSaving(false)
      setProgressText('')
    }
  }

  const previewChips = targets.slice(0, 4)
  const overflowCount = Math.max(0, targets.length - previewChips.length)
  const applyCount = livePlan.ok ? livePlan.operations.length : targets.length
  const nothingApplicable = livePlan.ok && livePlan.operations.length === 0

  const expiryDirtyText =
    expiryDraft.op === 'extend'
      ? parsedExtend.ok
        ? parsedExtend.unit === 'days'
          ? t('将顺延 · +{n} 天', { n: parsedExtend.amount })
          : t('将顺延 · +{n} 小时', { n: parsedExtend.amount })
        : t('将顺延')
      : expiryDraft.overwriteInput.trim()
        ? t('将覆盖 · 指定到期')
        : t('将覆盖 · 永久有效')

  return (
    <Dialog
      open
      onOpenChange={(next, eventDetails) => {
        if (next) return
        if (savingRef.current) {
          eventDetails.cancel()
          return
        }
        onClose()
      }}
    >
      <DialogContent className='w-[min(650px,calc(100vw-48px))]'>
        <DialogHeader>
          <DialogTitle>{t('批量编辑 Key（已选 {n} 把）', { n: targets.length })}</DialogTitle>
        </DialogHeader>

        <DialogBody className='gap-3.5'>
          <div className='keys-batch-banner'>
            <div className='keys-batch-banner-head'>
              <span>{t('支持统一覆盖，或对访问范围追加/移除、有效期顺延；未改动项各自保留原值')}</span>
              <Badge shape='tag' variant={changedFields.length > 0 ? 'info' : 'outline'}>
                {changedFields.length > 0
                  ? t('将修改 {n} 项', { n: changedFields.length })
                  : t('全部保持不变')}
              </Badge>
            </div>
            <div className='keys-batch-chips'>
              {previewChips.map(item => (
                <span key={item.id} className='keys-batch-chip' title={item.name || item.masked || item.id}>
                  <span className={'keys-dot ' + (item.enabled !== false ? 'is-ok' : 'is-muted')} />
                  <span>{item.name || item.masked || t('未命名')}</span>
                </span>
              ))}
              {overflowCount > 0 ? (
                <span className='keys-batch-chip'>{t('+{n} 把', { n: overflowCount })}</span>
              ) : null}
            </div>
          </div>

          {/* ── 分区 1：基本信息（有效期：保持不变 / 顺延 / 统一覆盖） ── */}
          <DialogSection className='gap-3'>
            <div className='keys-sec-head'>
              <h3>{t('基本信息')}</h3>
              <span className='keys-sec-meta'>{t('名称与密钥保持各 Key 独立，不参与批量修改')}</span>
            </div>

            <div className={'keys-batch-field-box ' + (expiryDraft.op !== 'keep' ? 'is-dirty' : '')}>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <div className='flex items-center gap-2'>
                  <Label htmlFor='batch-key-expires-at' className='keys-field-label'>
                    {t('有效期')}
                  </Label>
                  <FieldStateMeta
                    dirty={expiryDraft.op !== 'keep'}
                    disabled={saving}
                    dirtyText={expiryDirtyText}
                    onUndo={() => handleExpiryOpChange('keep')}
                  />
                </div>
                <SegmentedControl
                  value={expiryDraft.op}
                  onValueChange={handleExpiryOpChange}
                  aria-label={t('批量有效期修改方式')}
                  options={[
                    { value: 'keep', label: t('保持不变') },
                    { value: 'extend', label: t('顺延') },
                    { value: 'overwrite', label: t('统一覆盖') },
                  ]}
                />
              </div>

              {expiryDraft.op === 'keep' ? (
                <div className='keys-batch-keep-placeholder'>
                  <span>{t('保留每把 Key 各自原有的到期时间或永久有效状态')}</span>
                </div>
              ) : expiryDraft.op === 'extend' ? (
                <>
                  <div className='keys-expiry-row'>
                    <div className='keys-presets' role='group' aria-label={t('快捷顺延时长')}>
                      {EXTEND_PRESETS.map(preset => {
                        const active =
                          expiryDraft.extendUnit === preset.unit &&
                          expiryDraft.extendAmount.trim() === String(preset.amount)
                        const label = t('+{n} 天', { n: preset.amount })
                        return (
                          <button
                            key={label}
                            type='button'
                            disabled={saving}
                            className={'keys-preset-btn ' + (active ? 'is-active' : '')}
                            onClick={() => {
                              setError('')
                              setExpiryDraft(prev => ({
                                ...prev,
                                op: 'extend',
                                extendAmount: String(preset.amount),
                                extendUnit: preset.unit,
                              }))
                            }}
                          >
                            {label}
                          </button>
                        )
                      })}
                    </div>

                    <div className='flex min-w-0 flex-1 items-center gap-1.5'>
                      <Input
                        id='batch-key-expires-at'
                        type='number'
                        min={1}
                        max={expiryDraft.extendUnit === 'days' ? MAX_EXTEND_DAYS : MAX_EXTEND_HOURS}
                        step={1}
                        inputMode='numeric'
                        className='w-[110px] font-mono tabular-nums'
                        placeholder={t('顺延时长')}
                        value={expiryDraft.extendAmount}
                        disabled={saving}
                        aria-label={t('顺延时长')}
                        onChange={event => {
                          setError('')
                          setExpiryDraft(prev => ({
                            ...prev,
                            op: 'extend',
                            extendAmount: event.currentTarget.value,
                          }))
                        }}
                      />
                      <Select
                        value={expiryDraft.extendUnit}
                        disabled={saving}
                        onValueChange={val => {
                          setError('')
                          setExpiryDraft(prev => ({
                            ...prev,
                            op: 'extend',
                            extendUnit: val as ExtendUnit,
                          }))
                        }}
                      >
                        <SelectTrigger className='w-[84px] shrink-0'>
                          <SelectValue>
                            {expiryDraft.extendUnit === 'days' ? t('天') : t('小时')}
                          </SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value='days'>{t('天')}</SelectItem>
                          <SelectItem value='hours'>{t('小时')}</SelectItem>
                        </SelectContent>
                      </Select>
                    </div>
                  </div>

                  {!parsedExtend.ok ? (
                    <p className='keys-hint-line text-destructive'>{parsedExtend.error}</p>
                  ) : expiryStats.applicable === 0 ? (
                    <p className='keys-hint-line text-destructive'>
                      {t('所选 Key 均为永久有效，顺延不会生效。')}
                    </p>
                  ) : (
                    <p className='keys-hint-line'>
                      {expiryStats.skippedPermanent > 0 && expiryStats.expiredFromNow > 0
                        ? t('将顺延 {ok} 把 Key（其中 {exp} 把已过期将从当前时间起算），跳过 {perm} 把永久 Key。', {
                            ok: expiryStats.applicable,
                            exp: expiryStats.expiredFromNow,
                            perm: expiryStats.skippedPermanent,
                          })
                        : expiryStats.skippedPermanent > 0
                          ? t('将顺延 {ok} 把限时 Key，跳过 {perm} 把永久 Key。', {
                              ok: expiryStats.applicable,
                              perm: expiryStats.skippedPermanent,
                            })
                          : expiryStats.expiredFromNow > 0
                            ? t('将顺延全部 {ok} 把 Key（其中 {exp} 把已过期，将从当前时间起算）。', {
                                ok: expiryStats.applicable,
                                exp: expiryStats.expiredFromNow,
                              })
                            : t('将在每把 Key 原有到期时间基础上顺延（共 {ok} 把）。', {
                                ok: expiryStats.applicable,
                              })}
                    </p>
                  )}
                </>
              ) : (
                <>
                  <div className='keys-expiry-row'>
                    <div className='keys-presets' role='group' aria-label={t('快捷有效期')}>
                      {EXPIRY_PRESET_DAYS.map(days => {
                        const isPermanent = days === null
                        const active = isPermanent && !expiryDraft.overwriteInput.trim()
                        const label = isPermanent ? t('永久') : t('{n} 天', { n: days })
                        return (
                          <button
                            key={label}
                            type='button'
                            disabled={saving}
                            className={'keys-preset-btn ' + (active ? 'is-active' : '')}
                            onClick={() => {
                              setError('')
                              setExpiryDraft(prev => ({
                                ...prev,
                                op: 'overwrite',
                                overwriteInput: isPermanent
                                  ? ''
                                  : formatDateTimeLocalInput(Date.now() + days * 24 * 60 * 60 * 1000),
                              }))
                            }}
                          >
                            {label}
                          </button>
                        )
                      })}
                    </div>
                    <Input
                      id='batch-key-expires-at'
                      type='datetime-local'
                      className='keys-expiry-input'
                      value={expiryDraft.overwriteInput}
                      disabled={saving}
                      aria-label={t('到期时间')}
                      onChange={event => {
                        setError('')
                        setExpiryDraft(prev => ({
                          ...prev,
                          op: 'overwrite',
                          overwriteInput: event.currentTarget.value,
                        }))
                      }}
                    />
                  </div>

                  {parsedExpiry.ok && parsedExpiry.value && parsedExpiry.value <= Date.now() ? (
                    <p className='keys-hint-line text-destructive'>
                      {t('所选时间已过，保存后所选 Key 将立即失效。')}
                    </p>
                  ) : (
                    <p className='keys-hint-line'>
                      {parsedExpiry.ok && parsedExpiry.value
                        ? t('保存后将统一设置为 {time} 到期。', { time: formatKeyTimeShort(parsedExpiry.value) })
                        : t('保存后将把所选 Key 统一设为永久有效。')}
                    </p>
                  )}
                </>
              )}
            </div>
          </DialogSection>

          {/* ── 分区 2：访问范围 ── */}
          <DialogSection className='gap-3'>
            <div className='keys-sec-head'>
              <h3>{t('访问范围')}</h3>
              <Badge shape='tag' variant={scopeDirtyCount > 0 ? 'info' : 'outline'}>
                {scopeDirtyCount > 0
                  ? t('将修改 {n} 个维度', { n: scopeDirtyCount })
                  : t('全部保持不变')}
              </Badge>
            </div>

            <div className='keys-scope-grid'>
              <BatchScopeField
                label={t('提供商')}
                op={scopes.providers.op}
                value={scopes.providers.values}
                mode={scopes.providers.listMode}
                options={providerOptions}
                stats={providerStats}
                disabled={saving}
                allowPlaceholder={t('全部提供商（不限）')}
                denyPlaceholder={t('不排除任何提供商（不限）')}
                searchPlaceholder={t('搜索提供商…')}
                emptyHint={t('没有匹配的选项')}
                onChangeOp={op => handleScopeOpChange('providers', op)}
                onChangeValue={next => handleScopeValueChange('providers', next)}
                onChangeMode={mode => handleScopeModeChange('providers', mode)}
                onClearToUnlimited={() => handleScopeClearToUnlimited('providers')}
              />

              <BatchScopeField
                label={t('账号')}
                op={scopes.accounts.op}
                value={scopes.accounts.values}
                mode={scopes.accounts.listMode}
                options={accountOptions}
                stats={accountStats}
                disabled={saving}
                allowPlaceholder={t('全部账号（不限）')}
                denyPlaceholder={t('不排除任何账号（不限）')}
                searchPlaceholder={t('搜索账号或提供商…')}
                emptyHint={accountOptions.length ? t('没有匹配的选项') : t('暂无可选账号')}
                onChangeOp={op => handleScopeOpChange('accounts', op)}
                onChangeValue={next => handleScopeValueChange('accounts', next)}
                onChangeMode={mode => handleScopeModeChange('accounts', mode)}
                onClearToUnlimited={() => handleScopeClearToUnlimited('accounts')}
              />

              <BatchScopeField
                label={t('路由组')}
                op={scopes.routingGroups.op}
                value={scopes.routingGroups.values}
                mode={scopes.routingGroups.listMode}
                options={groupOptions}
                stats={groupStats}
                disabled={saving}
                allowPlaceholder={t('全部路由组（不限）')}
                denyPlaceholder={t('不排除任何路由组（不限）')}
                searchPlaceholder={t('搜索路由组…')}
                emptyHint={groupOptions.length ? t('没有匹配的选项') : t('暂无自定义路由组')}
                onChangeOp={op => handleScopeOpChange('routingGroups', op)}
                onChangeValue={next => handleScopeValueChange('routingGroups', next)}
                onChangeMode={mode => handleScopeModeChange('routingGroups', mode)}
                onClearToUnlimited={() => handleScopeClearToUnlimited('routingGroups')}
              />

              <BatchScopeField
                label={t('模型')}
                op={scopes.models.op}
                value={scopes.models.values}
                mode={scopes.models.listMode}
                options={modelOptions}
                stats={modelStats}
                disabled={saving}
                allowPlaceholder={t('全部模型（不限）')}
                denyPlaceholder={t('不排除任何模型（不限）')}
                searchPlaceholder={t('搜索模型…')}
                emptyHint={modelOptions.length ? t('没有匹配的选项') : t('暂无可选模型')}
                onChangeOp={op => handleScopeOpChange('models', op)}
                onChangeValue={next => handleScopeValueChange('models', next)}
                onChangeMode={mode => handleScopeModeChange('models', mode)}
                onClearToUnlimited={() => handleScopeClearToUnlimited('models')}
              />
            </div>

            <p className='keys-hint-line'>
              {t('「追加 / 移除」仅作用于已有白名单的 Key，自动跳过不限或黑名单 Key；移除时若会清空列表也将自动跳过以防误放开权限。')}
            </p>
          </DialogSection>

          {/* ── 分区 3：并发与用量 ── */}
          <DialogSection className='gap-3.5'>
            <div className='keys-sec-head'>
              <h3>{t('并发与用量')}</h3>
              <Badge shape='tag' variant={limitsDirtyCount > 0 ? 'info' : 'outline'}>
                {limitsDirtyCount > 0
                  ? t('将修改 {n} 项', { n: limitsDirtyCount })
                  : t('全部保持不变')}
              </Badge>
            </div>

            <div className={'keys-batch-field-box ' + (maxConcurrentDirty ? 'is-dirty' : '')}>
              <div className='keys-field-head'>
                <Label htmlFor='batch-key-max-concurrent' className='keys-sub-label'>
                  {t('最大并发')}
                </Label>
                <FieldStateMeta
                  dirty={maxConcurrentDirty}
                  disabled={saving}
                  dirtyText={
                    parsedConc.ok && parsedConc.value
                      ? t('将覆盖 · {n} 并发', { n: parsedConc.value })
                      : t('将覆盖 · 不限制')
                  }
                  onUndo={() => {
                    setMaxConcurrentInput('')
                    setMaxConcurrentDirty(false)
                    setError('')
                  }}
                />
              </div>

              <div className='keys-concurrency-row'>
                <InputGroup className='w-[178px] shrink-0'>
                  <InputGroupInput
                    id='batch-key-max-concurrent'
                    type='number'
                    min={0}
                    max={MAX_KEY_CONCURRENT}
                    step={1}
                    inputMode='numeric'
                    className='font-mono tabular-nums'
                    placeholder={maxConcurrentDirty ? t('不限制') : t('保持原值不变')}
                    value={maxConcurrentInput}
                    disabled={saving}
                    onChange={event => {
                      setMaxConcurrentInput(event.currentTarget.value)
                      setMaxConcurrentDirty(true)
                      setError('')
                    }}
                  />
                  <InputGroupAddon align='inline-end'>
                    <InputGroupText className='text-[11.5px]'>{t('个并发')}</InputGroupText>
                  </InputGroupAddon>
                </InputGroup>

                <div className='keys-presets' role='group' aria-label={t('快捷并发上限')}>
                  {CONCURRENCY_PRESETS.map(preset => {
                    const active = maxConcurrentDirty && activeConcPreset === preset
                    const label = preset === null ? t('不限') : String(preset)
                    return (
                      <button
                        key={label}
                        type='button'
                        disabled={saving}
                        className={'keys-preset-btn ' + (active ? 'is-active' : '')}
                        onClick={() => {
                          setMaxConcurrentInput(preset === null ? '' : String(preset))
                          setMaxConcurrentDirty(true)
                          setError('')
                        }}
                      >
                        {label}
                      </button>
                    )
                  })}
                </div>
              </div>
            </div>

            <div className={'keys-batch-field-box ' + (usageDraft.mode !== 'keep' ? 'is-dirty' : '')}>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <div className='flex items-center gap-2'>
                  <Label className='keys-sub-label'>{t('用量限制')}</Label>
                  <FieldStateMeta
                    dirty={usageDraft.mode !== 'keep'}
                    disabled={saving}
                    dirtyText={
                      usageDraft.mode === 'none'
                        ? t('将覆盖 · 清除限制')
                        : usageDraft.mode === 'tokens'
                          ? t('将覆盖 · 按 Token')
                          : t('将覆盖 · 按请求次数')
                    }
                    onUndo={() => handleUsageModeChange('keep')}
                  />
                </div>
                <SegmentedControl
                  value={usageDraft.mode}
                  onValueChange={handleUsageModeChange}
                  aria-label={t('批量用量限制方式')}
                  options={[
                    { value: 'keep', label: t('保持不变') },
                    { value: 'none', label: t('不限制') },
                    { value: 'tokens', label: t('按 Token') },
                    { value: 'requests', label: t('按请求次数') },
                  ]}
                />
              </div>

              {usageDraft.mode === 'keep' ? (
                <div className='keys-batch-keep-placeholder'>
                  <span>{t('保留每把 Key 各自的日 / 周 / 月 / 累计用量上限与已用统计')}</span>
                </div>
              ) : usageDraft.mode === 'none' ? (
                <p className='keys-hint-line'>
                  {t('保存后将移除所有已选 Key 的用量限制（已用统计数据不会清零）。')}
                </p>
              ) : (
                <div className='key-usage-grid pt-1'>
                  {LIMIT_PERIODS.map(period => {
                    const field = usageDraft.fields[period]
                    const isTokens = usageDraft.mode === 'tokens'
                    const converted =
                      isTokens && field.unit !== 'unit' && field.amount.trim()
                        ? Math.round(Number(field.amount) * tokenMultiplier(field.unit))
                        : 0
                    const showPreview =
                      isTokens && field.unit !== 'unit' && Number.isSafeInteger(converted) && converted > 0

                    return (
                      <div key={period} className='key-usage-field'>
                        <Label htmlFor={'batch-key-limit-' + period} className='text-[11.5px] font-medium text-subtle'>
                          {periodFullLabel(period)}
                        </Label>
                        <div className='key-usage-input-row'>
                          <Input
                            id={'batch-key-limit-' + period}
                            type='number'
                            min={0}
                            step={isTokens && field.unit !== 'unit' ? 'any' : 1}
                            className='font-mono tabular-nums'
                            placeholder={t('不限制')}
                            value={field.amount}
                            disabled={saving}
                            onChange={event => updateUsageField(period, { amount: event.currentTarget.value })}
                          />
                          {isTokens ? (
                            <Select
                              value={field.unit}
                              disabled={saving}
                              onValueChange={val => updateUsageField(period, { unit: val as TokenUnit })}
                            >
                              <SelectTrigger className='w-[82px] shrink-0'>
                                <SelectValue>{tokenUnitLabel(field.unit)}</SelectValue>
                              </SelectTrigger>
                              <SelectContent>
                                {TOKEN_UNITS.map(unit => (
                                  <SelectItem key={unit} value={unit}>
                                    {tokenUnitLabel(unit)}
                                  </SelectItem>
                                ))}
                              </SelectContent>
                            </Select>
                          ) : (
                            <span className='shrink-0 text-[12px] text-muted-foreground'>{t('次')}</span>
                          )}
                        </div>
                        {showPreview ? (
                          <span className='key-usage-preview'>= {formatExact(converted)} Token</span>
                        ) : null}
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          </DialogSection>
        </DialogBody>

        <DialogFooter>
          <div className='mr-auto min-w-0 pr-2'>
            {error ? (
              <span className='block truncate text-[12px] font-medium text-destructive' role='alert'>
                {error}
              </span>
            ) : progressText ? (
              <span className='block truncate text-[12px] text-muted-foreground'>{progressText}</span>
            ) : changedFields.length === 0 ? (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {t('尚未改动任何配置，修改后仅影响改动项')}
              </span>
            ) : !livePlan.ok ? (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {livePlan.error}
              </span>
            ) : livePlan.operations.length === 0 ? (
              <span className='block truncate text-[12px] font-medium text-destructive'>
                {t('所选 Key 均被跳过，无实际可更新项')}
              </span>
            ) : livePlan.skippedKeysCount > 0 ? (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {t('将更新 {ok} 把（跳过 {skip} 把）：{fields}', {
                  ok: livePlan.operations.length,
                  skip: livePlan.skippedKeysCount,
                  fields: changedFields.map(fieldLabel).join(t('、')),
                })}
              </span>
            ) : (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {t('将修改 {fields}，其余 {rest} 项保持原值', {
                  fields: changedFields.map(fieldLabel).join(t('、')),
                  rest: 7 - changedFields.length,
                })}
              </span>
            )}
          </div>
          <Button variant='outline' onClick={onClose} disabled={saving}>
            {t('取消')}
          </Button>
          <Button
            variant='default'
            disabled={saving || changedFields.length === 0 || nothingApplicable}
            onClick={() => void handleSave()}
          >
            {saving
              ? t('正在应用…')
              : t('应用到 {n} 把 Key', { n: applyCount })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
