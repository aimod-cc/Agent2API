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
  parseUsageDraft,
  periodFullLabel,
  shared,
  toast,
  tokenMultiplier,
  tokenUnitLabel,
  type AccountOption,
  type KeyEntry,
  type KeyUsageLimit,
  type KeysPayload,
  type LimitPeriodKey,
  type ListMode,
  type PeriodFieldDraft,
  type ProviderOption,
  type RoutingGroupOption,
  type TokenUnit,
  type UsageLimitMode,
} from './keys-types'
import {
  BatchScopeField,
  FieldStateMeta,
  buildAccountOptions,
  buildModelOptions,
} from './keys-batch-parts'

const TOKEN_UNITS: readonly TokenUnit[] = ['unit', 'wan', 'yi']

type BatchFieldKey =
  | 'expiry'
  | 'providers'
  | 'accounts'
  | 'routingGroups'
  | 'models'
  | 'maxConcurrent'
  | 'usageLimit'

type BatchUsageMode = 'keep' | UsageLimitMode

type BatchUsageDraft = {
  mode: BatchUsageMode
  fields: Record<LimitPeriodKey, PeriodFieldDraft>
}

type BatchPatch = {
  expiresAt?: number | null
  allowedProviders?: string[]
  providerListMode?: ListMode
  allowedAccounts?: string[]
  accountListMode?: ListMode
  allowedRoutingGroups?: string[]
  routingGroupListMode?: ListMode
  allowedModels?: string[]
  modelListMode?: ListMode
  maxConcurrent?: number | null
  usageLimit?: KeyUsageLimit | null
}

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

export type KeyBatchModalProps = {
  targets: readonly KeyEntry[]
  providers: readonly ProviderOption[]
  accounts: readonly AccountOption[]
  routingGroups: readonly RoutingGroupOption[]
  modelsByProvider: Record<string, string[]>
  onClose: () => void
  onSaved: (next: KeysPayload | null | undefined, summary: { updated: number; failed: number; fields: string[] }) => void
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
  const [dirty, setDirty] = React.useState<Record<BatchFieldKey, boolean>>({
    expiry: false,
    providers: false,
    accounts: false,
    routingGroups: false,
    models: false,
    maxConcurrent: false,
    usageLimit: false,
  })

  const [expiresAtInput, setExpiresAtInput] = React.useState('')

  const [allowedProviders, setAllowedProviders] = React.useState<string[]>([])
  const [providerListMode, setProviderListMode] = React.useState<ListMode>('allow')
  const [allowedAccounts, setAllowedAccounts] = React.useState<string[]>([])
  const [accountListMode, setAccountListMode] = React.useState<ListMode>('allow')
  const [allowedRoutingGroups, setAllowedRoutingGroups] = React.useState<string[]>([])
  const [routingGroupListMode, setRoutingGroupListMode] = React.useState<ListMode>('allow')
  const [allowedModels, setAllowedModels] = React.useState<string[]>([])
  const [modelListMode, setModelListMode] = React.useState<ListMode>('allow')

  const [maxConcurrentInput, setMaxConcurrentInput] = React.useState('')
  const [usageDraft, setUsageDraft] = React.useState<BatchUsageDraft>({
    mode: 'keep',
    fields: emptyPeriodFields('wan'),
  })

  const [saving, setSaving] = React.useState(false)
  const [progressText, setProgressText] = React.useState('')
  const [error, setError] = React.useState('')
  const savingRef = React.useRef(false)

  const markDirty = (key: BatchFieldKey, next = true) => {
    setDirty(prev => (prev[key] === next ? prev : { ...prev, [key]: next }))
    setError('')
  }

  const providerOptions = React.useMemo<MultiSelectOption[]>(
    () => providers.map(p => ({ value: p.id, label: t(p.label ?? p.id) })),
    [providers],
  )
  const accountOptions = React.useMemo(
    () => buildAccountOptions(accounts, dirty.providers ? allowedProviders : [], providerListMode, allowedAccounts),
    [accounts, dirty.providers, allowedProviders, providerListMode, allowedAccounts],
  )
  const groupOptions = React.useMemo<MultiSelectOption[]>(
    () => routingGroups.map(g => ({ value: g.id, label: g.name + ' (' + g.model + ')' })),
    [routingGroups],
  )
  const modelOptions = React.useMemo(
    () => buildModelOptions(modelsByProvider, dirty.providers ? allowedProviders : [], providerListMode, allowedModels),
    [modelsByProvider, dirty.providers, allowedProviders, providerListMode, allowedModels],
  )

  const changedFields = React.useMemo(
    () => (Object.keys(dirty) as BatchFieldKey[]).filter(k => dirty[k]),
    [dirty],
  )

  const scopeDirtyCount = (['providers', 'accounts', 'routingGroups', 'models'] as const).filter(k => dirty[k]).length
  const limitsDirtyCount = (['maxConcurrent', 'usageLimit'] as const).filter(k => dirty[k]).length
  const parsedExpiry = parseDateTimeLocalInput(expiresAtInput)
  const parsedConc = parseMaxConcurrentDraft(maxConcurrentInput)
  const activeConcPreset = dirty.maxConcurrent && parsedConc.ok ? parsedConc.value : undefined

  const handleUsageModeChange = (nextMode: string) => {
    const mode = nextMode as BatchUsageMode
    setError('')
    if (mode === 'keep') {
      setUsageDraft(prev => ({ ...prev, mode: 'keep' }))
      markDirty('usageLimit', false)
      return
    }
    markDirty('usageLimit', true)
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
    markDirty('usageLimit', true)
    setUsageDraft(prev => ({
      ...prev,
      fields: { ...prev.fields, [period]: { ...prev.fields[period], ...patch } },
    }))
  }

  async function handleSave(): Promise<void> {
    if (savingRef.current) return
    if (changedFields.length === 0) {
      setError(t('请至少修改一项配置再保存'))
      return
    }
    const api = shared().workbuddyDesktop
    if (!api) {
      setError(t('后端桥不可用'))
      return
    }

    const patch: BatchPatch = {}
    if (dirty.expiry) {
      if (!parsedExpiry.ok) {
        setError(parsedExpiry.error)
        return
      }
      patch.expiresAt = parsedExpiry.value
    }
    if (dirty.providers) {
      patch.allowedProviders = allowedProviders
      patch.providerListMode = providerListMode
    }
    if (dirty.accounts) {
      patch.allowedAccounts = allowedAccounts
      patch.accountListMode = accountListMode
    }
    if (dirty.routingGroups) {
      patch.allowedRoutingGroups = allowedRoutingGroups
      patch.routingGroupListMode = routingGroupListMode
    }
    if (dirty.models) {
      patch.allowedModels = allowedModels
      patch.modelListMode = modelListMode
    }
    if (dirty.maxConcurrent) {
      if (!parsedConc.ok) {
        setError(parsedConc.error)
        return
      }
      patch.maxConcurrent = parsedConc.value
    }
    if (dirty.usageLimit && usageDraft.mode !== 'keep') {
      const parsedUsage = parseUsageDraft({ mode: usageDraft.mode, fields: usageDraft.fields })
      if (!parsedUsage.ok) {
        setError(parsedUsage.error)
        return
      }
      patch.usageLimit = parsedUsage.value
    }

    savingRef.current = true
    setSaving(true)
    setError('')

    let latestPayload: KeysPayload | null | undefined = null
    let updated = 0
    let failed = 0
    let firstError = ''

    try {
      for (let i = 0; i < targets.length; i += 1) {
        const entry = targets[i]
        setProgressText(t('正在应用 ({cur}/{total})…', { cur: i + 1, total: targets.length }))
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

      const fields = changedFields.map(fieldLabel)
      onSaved(latestPayload, { updated, failed, fields })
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
              <span>{t('仅覆盖下方发生改动的配置项，未改动项各自保留原值')}</span>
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

          {/* ── 分区 1：基本信息（去掉名称和当前密钥，保留有效期） ── */}
          <DialogSection className='gap-3'>
            <div className='keys-sec-head'>
              <h3>{t('基本信息')}</h3>
              <span className='keys-sec-meta'>{t('名称与密钥保持各 Key 独立，不参与批量修改')}</span>
            </div>

            <div className={'keys-batch-field-box ' + (dirty.expiry ? 'is-dirty' : '')}>
              <div className='keys-field-head'>
                <Label htmlFor='batch-key-expires-at' className='keys-field-label'>{t('有效期')}</Label>
                <FieldStateMeta
                  dirty={dirty.expiry}
                  disabled={saving}
                  dirtyText={expiresAtInput.trim() ? t('将覆盖 · 指定到期') : t('将覆盖 · 永久有效')}
                  onUndo={() => {
                    setExpiresAtInput('')
                    markDirty('expiry', false)
                  }}
                />
              </div>

              <div className='keys-expiry-row'>
                <div className='keys-presets' role='group' aria-label={t('快捷有效期')}>
                  {EXPIRY_PRESET_DAYS.map(days => {
                    const isPermanent = days === null
                    const active = dirty.expiry && isPermanent && !expiresAtInput.trim()
                    const label = isPermanent ? t('永久') : t('{n} 天', { n: days })
                    return (
                      <button
                        key={label}
                        type='button'
                        disabled={saving}
                        className={'keys-preset-btn ' + (active ? 'is-active' : '')}
                        onClick={() => {
                          setExpiresAtInput(
                            isPermanent
                              ? ''
                              : formatDateTimeLocalInput(Date.now() + days * 24 * 60 * 60 * 1000),
                          )
                          markDirty('expiry', true)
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
                  value={expiresAtInput}
                  disabled={saving}
                  aria-label={t('到期时间')}
                  onChange={event => {
                    setExpiresAtInput(event.currentTarget.value)
                    markDirty('expiry', true)
                  }}
                />
              </div>

              {dirty.expiry && parsedExpiry.ok && parsedExpiry.value && parsedExpiry.value <= Date.now() ? (
                <p className='keys-hint-line text-destructive'>
                  {t('所选时间已过，保存后所选 Key 将立即失效。')}
                </p>
              ) : (
                <p className='keys-hint-line'>
                  {dirty.expiry
                    ? parsedExpiry.ok && parsedExpiry.value
                      ? t('保存后将统一设置为 {time} 到期。', { time: formatKeyTimeShort(parsedExpiry.value) })
                      : t('保存后将把所选 Key 统一设为永久有效。')
                    : t('当前保持各 Key 原有有效期不变；点击「永久 / 天数」或选择时间即可批量覆盖。')}
                </p>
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
                dirty={dirty.providers}
                value={allowedProviders}
                mode={providerListMode}
                options={providerOptions}
                disabled={saving}
                allowPlaceholder={t('全部提供商（不限）')}
                denyPlaceholder={t('不排除任何提供商（不限）')}
                searchPlaceholder={t('搜索提供商…')}
                emptyHint={t('没有匹配的选项')}
                onChangeValue={next => { setAllowedProviders(next); markDirty('providers', true) }}
                onChangeMode={mode => { setProviderListMode(mode); markDirty('providers', true) }}
                onUndo={() => { setAllowedProviders([]); setProviderListMode('allow'); markDirty('providers', false) }}
                onClearToUnlimited={() => { setAllowedProviders([]); setProviderListMode('allow'); markDirty('providers', true) }}
              />

              <BatchScopeField
                label={t('账号')}
                dirty={dirty.accounts}
                value={allowedAccounts}
                mode={accountListMode}
                options={accountOptions}
                disabled={saving}
                allowPlaceholder={t('全部账号（不限）')}
                denyPlaceholder={t('不排除任何账号（不限）')}
                searchPlaceholder={t('搜索账号或提供商…')}
                emptyHint={accountOptions.length ? t('没有匹配的选项') : t('暂无可选账号')}
                onChangeValue={next => { setAllowedAccounts(next); markDirty('accounts', true) }}
                onChangeMode={mode => { setAccountListMode(mode); markDirty('accounts', true) }}
                onUndo={() => { setAllowedAccounts([]); setAccountListMode('allow'); markDirty('accounts', false) }}
                onClearToUnlimited={() => { setAllowedAccounts([]); setAccountListMode('allow'); markDirty('accounts', true) }}
              />

              <BatchScopeField
                label={t('路由组')}
                dirty={dirty.routingGroups}
                value={allowedRoutingGroups}
                mode={routingGroupListMode}
                options={groupOptions}
                disabled={saving}
                allowPlaceholder={t('全部路由组（不限）')}
                denyPlaceholder={t('不排除任何路由组（不限）')}
                searchPlaceholder={t('搜索路由组…')}
                emptyHint={groupOptions.length ? t('没有匹配的选项') : t('暂无自定义路由组')}
                onChangeValue={next => { setAllowedRoutingGroups(next); markDirty('routingGroups', true) }}
                onChangeMode={mode => { setRoutingGroupListMode(mode); markDirty('routingGroups', true) }}
                onUndo={() => { setAllowedRoutingGroups([]); setRoutingGroupListMode('allow'); markDirty('routingGroups', false) }}
                onClearToUnlimited={() => { setAllowedRoutingGroups([]); setRoutingGroupListMode('allow'); markDirty('routingGroups', true) }}
              />

              <BatchScopeField
                label={t('模型')}
                dirty={dirty.models}
                value={allowedModels}
                mode={modelListMode}
                options={modelOptions}
                disabled={saving}
                allowPlaceholder={t('全部模型（不限）')}
                denyPlaceholder={t('不排除任何模型（不限）')}
                searchPlaceholder={t('搜索模型…')}
                emptyHint={modelOptions.length ? t('没有匹配的选项') : t('暂无可选模型')}
                onChangeValue={next => { setAllowedModels(next); markDirty('models', true) }}
                onChangeMode={mode => { setModelListMode(mode); markDirty('models', true) }}
                onUndo={() => { setAllowedModels([]); setModelListMode('allow'); markDirty('models', false) }}
                onClearToUnlimited={() => { setAllowedModels([]); setModelListMode('allow'); markDirty('models', true) }}
              />
            </div>

            <p className='keys-hint-line'>
              {t('未修改的维度不会覆盖各 Key 原有规则；如需将某维度统一清空为不限制，可点击该维度旁的「设为不限」。')}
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

            <div className={'keys-batch-field-box ' + (dirty.maxConcurrent ? 'is-dirty' : '')}>
              <div className='keys-field-head'>
                <Label htmlFor='batch-key-max-concurrent' className='keys-sub-label'>
                  {t('最大并发')}
                </Label>
                <FieldStateMeta
                  dirty={dirty.maxConcurrent}
                  disabled={saving}
                  dirtyText={
                    parsedConc.ok && parsedConc.value
                      ? t('将覆盖 · {n} 并发', { n: parsedConc.value })
                      : t('将覆盖 · 不限制')
                  }
                  onUndo={() => {
                    setMaxConcurrentInput('')
                    markDirty('maxConcurrent', false)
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
                    placeholder={dirty.maxConcurrent ? t('不限制') : t('保持原值不变')}
                    value={maxConcurrentInput}
                    disabled={saving}
                    onChange={event => {
                      setMaxConcurrentInput(event.currentTarget.value)
                      markDirty('maxConcurrent', true)
                    }}
                  />
                  <InputGroupAddon align='inline-end'>
                    <InputGroupText className='text-[11.5px]'>{t('个并发')}</InputGroupText>
                  </InputGroupAddon>
                </InputGroup>

                <div className='keys-presets' role='group' aria-label={t('快捷并发上限')}>
                  {CONCURRENCY_PRESETS.map(preset => {
                    const active = dirty.maxConcurrent && activeConcPreset === preset
                    const label = preset === null ? t('不限') : String(preset)
                    return (
                      <button
                        key={label}
                        type='button'
                        disabled={saving}
                        className={'keys-preset-btn ' + (active ? 'is-active' : '')}
                        onClick={() => {
                          setMaxConcurrentInput(preset === null ? '' : String(preset))
                          markDirty('maxConcurrent', true)
                        }}
                      >
                        {label}
                      </button>
                    )
                  })}
                </div>
              </div>
            </div>

            <div className={'keys-batch-field-box ' + (dirty.usageLimit ? 'is-dirty' : '')}>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <div className='flex items-center gap-2'>
                  <Label className='keys-sub-label'>{t('用量限制')}</Label>
                  <FieldStateMeta
                    dirty={dirty.usageLimit}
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
            ) : changedFields.length > 0 ? (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {t('将覆盖 {fields}，其余 {rest} 项保持原值', {
                  fields: changedFields.map(fieldLabel).join(t('、')),
                  rest: 7 - changedFields.length,
                })}
              </span>
            ) : (
              <span className='block truncate text-[12px] text-muted-foreground'>
                {t('尚未改动任何配置，修改后仅覆盖改动项')}
              </span>
            )}
          </div>
          <Button variant='outline' onClick={onClose} disabled={saving}>
            {t('取消')}
          </Button>
          <Button
            variant='default'
            disabled={saving || changedFields.length === 0}
            onClick={() => void handleSave()}
          >
            {saving
              ? t('正在应用…')
              : t('应用到 {n} 把 Key', { n: targets.length })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
