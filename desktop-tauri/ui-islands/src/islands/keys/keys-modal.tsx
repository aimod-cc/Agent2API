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
  InputGroupButton,
  InputGroupInput,
  InputGroupText,
  Label,
  MultiSelect,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  type MultiSelectOption,
} from '@ui'
import { t } from '../../i18n'
import {
  CONCURRENCY_PRESETS,
  EXPIRY_PRESET_DAYS,
  MAX_KEY_CONCURRENT,
  draftFromLimit,
  errorMessage,
  escapeHtml,
  formatDateTimeLocalInput,
  formatKeyTimeShort,
  generatePreviewKey,
  isKeyExpired,
  normalizeListMode,
  parseDateTimeLocalInput,
  parseMaxConcurrentDraft,
  parseUsageDraft,
  shared,
  stringList,
  toast,
  type AccountOption,
  type KeyEntry,
  type KeysPayload,
  type ListMode,
  type ProviderOption,
  type RoutingGroupOption,
} from './keys-types'
import { CheckIcon, CopyIcon, EyeIcon, EyeOffIcon, SparkleIcon } from './keys-icons'
import { UsageLimitEditor } from './keys-usage-limit'

function modelOptions(
  table: Record<string, string[]>,
  selectedProviders: string[],
  providerListMode: ListMode,
  selected: string[],
): MultiSelectOption[] {
  const names = new Map<string, string>()
  const put = (value: unknown) => {
    const text = String(value ?? '').trim()
    if (!text) return
    const key = text.toLowerCase()
    if (!names.has(key)) names.set(key, text)
  }
  const providerSet = new Set(selectedProviders.map(id => id.toLowerCase()))
  if (providerSet.size > 0 && providerListMode === 'allow') {
    selectedProviders.forEach(id => {
      const list = table[id] ?? table[String(id).toLowerCase()]
      if (Array.isArray(list)) list.forEach(put)
    })
  } else {
    Object.entries(table).forEach(([id, list]) => {
      if (providerListMode === 'deny' && providerSet.has(id.toLowerCase())) return
      if (Array.isArray(list)) list.forEach(put)
    })
  }
  selected.forEach(put)
  const out = [...names.values()].map(value => ({ value, label: t(value) }))
  out.sort((a, b) => (a.value.toLowerCase() < b.value.toLowerCase() ? -1 : 1))
  return out
}

function pickedFromOptions(values: readonly string[], options: readonly MultiSelectOption[]): string[] {
  const canonical = new Map(options.map(option => [option.value.toLowerCase(), option.value]))
  const chosen = new Set<string>()
  values.forEach(value => {
    const hit = canonical.get(String(value).toLowerCase())
    if (hit) chosen.add(hit)
  })
  return options.filter(option => chosen.has(option.value)).map(option => option.value)
}

function pickedExactFromOptions(values: readonly string[], options: readonly MultiSelectOption[]): string[] {
  const chosen = new Set(values.map(value => String(value).trim()).filter(Boolean))
  return options.filter(option => chosen.has(option.value)).map(option => option.value)
}

function accountOptions(
  accounts: readonly AccountOption[],
  selectedProviders: readonly string[],
  providerListMode: ListMode,
  selectedAccounts: readonly string[],
): MultiSelectOption[] {
  const providerSet = new Set(selectedProviders.map(id => id.toLowerCase()))
  const pickedSet = new Set(selectedAccounts)
  const seen = new Set<string>()
  const out: MultiSelectOption[] = []
  for (const item of accounts) {
    const id = String(item.id ?? '').trim()
    if (!id || seen.has(id)) continue
    const provKey = String(item.provider ?? '').toLowerCase()
    if (providerSet.size > 0 && !pickedSet.has(id)) {
      if (providerListMode === 'allow' && !providerSet.has(provKey)) continue
      if (providerListMode === 'deny' && providerSet.has(provKey)) continue
    }
    seen.add(id)
    const provLabel = t(String(item.providerLabel ?? item.provider ?? ''))
    const acctName = String(item.name ?? '').trim() || id
    const disabledSuffix = item.enabled === false ? t('（已停用）') : ''
    out.push({ value: id, label: `${provLabel} · ${acctName}${disabledSuffix}` })
  }
  for (const id of selectedAccounts) {
    const trimmed = String(id).trim()
    if (!trimmed || seen.has(trimmed)) continue
    seen.add(trimmed)
    out.push({ value: trimmed, label: `${trimmed}${t('（已移除）')}` })
  }
  return out
}

function ListModeSwitch({
  value,
  disabled,
  ariaLabel,
  onChange,
}: {
  value: ListMode
  disabled?: boolean
  ariaLabel: string
  onChange: (next: ListMode) => void
}) {
  return (
    <div className='keys-mode-toggle' role='group' aria-label={ariaLabel}>
      <button
        type='button'
        disabled={disabled}
        className={`keys-mode-btn ${value === 'allow' ? 'is-active' : ''}`}
        onClick={() => onChange('allow')}
      >
        {t('白名单')}
      </button>
      <button
        type='button'
        disabled={disabled}
        className={`keys-mode-btn ${value === 'deny' ? 'is-active is-deny' : ''}`}
        onClick={() => onChange('deny')}
      >
        {t('黑名单')}
      </button>
    </div>
  )
}

function routingGroupOptions(
  groups: readonly RoutingGroupOption[],
  selectedGroups: readonly string[],
): MultiSelectOption[] {
  const seen = new Set<string>()
  const out: MultiSelectOption[] = []
  for (const group of groups) {
    const id = String(group.id ?? '').trim()
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push({ value: id, label: `${group.name} (${group.model})` })
  }
  for (const id of selectedGroups) {
    const trimmed = String(id).trim()
    if (!trimmed || seen.has(trimmed)) continue
    seen.add(trimmed)
    out.push({ value: trimmed, label: `${trimmed}${t('（已移除）')}` })
  }
  return out
}

export type KeyModalProps = {
  /** 编辑形态的 Key；null = 新建 */
  target: KeyEntry | null
  providers: ProviderOption[]
  accounts: AccountOption[]
  routingGroups: RoutingGroupOption[]
  modelsByProvider: Record<string, string[]>
  onClose: () => void
  onSaved: (next: KeysPayload | null | undefined, revealId?: string) => void
}

export function KeyModal({
  target,
  providers,
  accounts,
  routingGroups,
  modelsByProvider,
  onClose,
  onSaved,
}: KeyModalProps) {
  const editingId = target?.id ?? null
  const editing = Boolean(editingId)

  const [currentTarget, setCurrentTarget] = React.useState<KeyEntry | null>(target)
  const [name, setName] = React.useState(target?.name ?? '')
  const [keyValue, setKeyValue] = React.useState('')
  const [revealCurrentKey, setRevealCurrentKey] = React.useState(false)
  const [copiedCurrent, setCopiedCurrent] = React.useState(false)

  const [status, setStatus] = React.useState('')
  const [statusKind, setStatusKind] = React.useState<'err' | 'info'>('info')
  const [saving, setSaving] = React.useState(false)
  const [resetting, setResetting] = React.useState(false)
  const savingRef = React.useRef(false)

  const [pickedProviders, setPickedProviders] = React.useState<string[]>(
    () => stringList(target?.allowedProviders),
  )
  const [pickedAccounts, setPickedAccounts] = React.useState<string[]>(
    () => stringList(target?.allowedAccounts),
  )
  const [pickedRoutingGroups, setPickedRoutingGroups] = React.useState<string[]>(
    () => stringList(target?.allowedRoutingGroups),
  )
  const [pickedModels, setPickedModels] = React.useState<string[]>(
    () => stringList(target?.allowedModels),
  )
  const [providerListMode, setProviderListMode] = React.useState<ListMode>(
    () => normalizeListMode(target?.providerListMode),
  )
  const [accountListMode, setAccountListMode] = React.useState<ListMode>(
    () => normalizeListMode(target?.accountListMode),
  )
  const [routingGroupListMode, setRoutingGroupListMode] = React.useState<ListMode>(
    () => normalizeListMode(target?.routingGroupListMode),
  )
  const [modelListMode, setModelListMode] = React.useState<ListMode>(
    () => normalizeListMode(target?.modelListMode),
  )
  const [expiresAtInput, setExpiresAtInput] = React.useState<string>(
    () => formatDateTimeLocalInput(target?.expiresAt),
  )
  const [maxConcurrentInput, setMaxConcurrentInput] = React.useState<string>(() =>
    target?.maxConcurrent && target.maxConcurrent > 0 ? String(target.maxConcurrent) : '',
  )
  const [usageDraft, setUsageDraft] = React.useState(() => draftFromLimit(target?.usageLimit))

  const providerOptions = React.useMemo<MultiSelectOption[]>(
    () => providers.map(item => ({ value: String(item.id), label: t(String(item.label ?? item.id)) })),
    [providers],
  )

  const allowedProviders = React.useMemo(
    () => pickedFromOptions(pickedProviders, providerOptions),
    [pickedProviders, providerOptions],
  )

  const accountCandidates = React.useMemo(
    () => accountOptions(accounts, allowedProviders, providerListMode, pickedAccounts),
    [accounts, allowedProviders, providerListMode, pickedAccounts],
  )

  const allowedAccounts = React.useMemo(
    () => pickedExactFromOptions(pickedAccounts, accountCandidates),
    [pickedAccounts, accountCandidates],
  )

  const groupCandidates = React.useMemo(
    () => routingGroupOptions(routingGroups, pickedRoutingGroups),
    [routingGroups, pickedRoutingGroups],
  )

  const allowedRoutingGroups = React.useMemo(
    () => pickedExactFromOptions(pickedRoutingGroups, groupCandidates),
    [pickedRoutingGroups, groupCandidates],
  )

  const modelCandidates = React.useMemo(
    () => modelOptions(modelsByProvider, allowedProviders, providerListMode, pickedModels),
    [modelsByProvider, allowedProviders, providerListMode, pickedModels],
  )

  const allowedModels = React.useMemo(
    () => pickedFromOptions(pickedModels, modelCandidates),
    [pickedModels, modelCandidates],
  )

  const parsedConcurrency = React.useMemo(
    () => parseMaxConcurrentDraft(maxConcurrentInput),
    [maxConcurrentInput],
  )

  const parsedExpiry = React.useMemo(
    () => parseDateTimeLocalInput(expiresAtInput),
    [expiresAtInput],
  )

  const activePreset: number | null | 'custom' = React.useMemo(() => {
    if (!parsedConcurrency.ok) return 'custom'
    return CONCURRENCY_PRESETS.includes(parsedConcurrency.value) ? parsedConcurrency.value : 'custom'
  }, [parsedConcurrency])

  const scopeBadge = React.useMemo(() => {
    const pCount = allowedProviders.length
    const aCount = allowedAccounts.length
    const gCount = allowedRoutingGroups.length
    const mCount = allowedModels.length
    if (!pCount && !aCount && !gCount && !mCount) return { restricted: false, text: t('不限制') }
    const parts: string[] = []
    if (gCount) {
      parts.push(
        routingGroupListMode === 'deny'
          ? t('排除 {n} 个路由组', { n: gCount })
          : t('{n} 个路由组', { n: gCount }),
      )
    }
    if (pCount) {
      parts.push(
        providerListMode === 'deny'
          ? t('排除 {n} 家提供商', { n: pCount })
          : t('{n} 家提供商', { n: pCount }),
      )
    }
    if (aCount) {
      parts.push(
        accountListMode === 'deny'
          ? t('排除 {n} 个账号', { n: aCount })
          : t('{n} 个账号', { n: aCount }),
      )
    }
    if (mCount) {
      parts.push(
        modelListMode === 'deny'
          ? t('排除 {n} 个模型', { n: mCount })
          : t('{n} 个模型', { n: mCount }),
      )
    }
    return { restricted: true, text: parts.join(' · ') }
  }, [
    allowedProviders.length,
    allowedAccounts.length,
    allowedRoutingGroups.length,
    allowedModels.length,
    providerListMode,
    accountListMode,
    routingGroupListMode,
    modelListMode,
  ])

  const limitsBadge = React.useMemo(() => {
    const parts: string[] = []
    if (parsedConcurrency.ok && parsedConcurrency.value) {
      parts.push(t('并发 {n}', { n: parsedConcurrency.value }))
    }
    if (usageDraft.mode === 'tokens') parts.push(t('按 Token 限额'))
    if (usageDraft.mode === 'requests') parts.push(t('按次数限额'))
    if (!parts.length) return { restricted: false, text: t('不限制') }
    return { restricted: true, text: parts.join(' · ') }
  }, [parsedConcurrency, usageDraft.mode])

  const modelEmptyHint = modelCandidates.length
    ? t('没有匹配的选项')
    : t('当前没有可用模型（账号未登录或清单为空）')

  const routingGroupsAllowlistActive = routingGroupListMode === 'allow' && allowedRoutingGroups.length > 0
  const modelPlaceholder = modelListMode === 'deny'
    ? t('不排除任何模型（{n} 个可选）', { n: modelCandidates.length })
    : routingGroupsAllowlistActive
      ? t('仅允许已选路由组（{n} 个普通模型可额外放行）', { n: modelCandidates.length })
      : t('全部模型（{n} 个可选）', { n: modelCandidates.length })

  function setError(message: string): void {
    setStatusKind('err')
    setStatus(message)
  }

  function clearStatus(): void {
    setStatus('')
  }

  function stopSaving(): void {
    savingRef.current = false
    setSaving(false)
  }

  async function handleResetUsage(): Promise<void> {
    if (!editingId || resetting || savingRef.current) return
    const api = shared().workbuddyDesktop
    const ask = shared().wbConfirm?.ask
    if (!api?.resetKeyUsage) return
    const label = escapeHtml(name.trim() || currentTarget?.masked || editingId)
    if (ask) {
      const confirmed = await ask({
        title: t('清零 Key 用量'),
        html: t('确定将 Key「<strong>{name}</strong>」的当前周期与累计用量全部清零？清零后不会影响历史请求日志与报表。', { name: label }),
        okText: t('清零'),
      })
      if (!confirmed) return
    }
    setResetting(true)
    clearStatus()
    try {
      const next = await api.resetKeyUsage(editingId)
      onSaved(next)
      const refreshed = next?.keys?.find(item => item.id === editingId) ?? null
      if (refreshed) setCurrentTarget(refreshed)
      toast(t('✅ Key 用量已清零'))
    } catch (error) {
      setError(t('清零失败：{reason}', { reason: errorMessage(error) }))
    } finally {
      setResetting(false)
    }
  }

  async function save(): Promise<void> {
    if (savingRef.current) return
    const parsedConc = parseMaxConcurrentDraft(maxConcurrentInput)
    if (!parsedConc.ok) {
      setError(parsedConc.error)
      return
    }
    const parsedExp = parseDateTimeLocalInput(expiresAtInput)
    if (!parsedExp.ok) {
      setError(parsedExp.error)
      return
    }
    const parsedUsage = parseUsageDraft(usageDraft)
    if (!parsedUsage.ok) {
      setError(parsedUsage.error)
      return
    }
    if (!editingId) {
      const trimmedKey = keyValue.trim()
      if (trimmedKey && trimmedKey.length < 16) {
        setError(t('Key 至少需要 16 个字符'))
        return
      }
    }
    savingRef.current = true
    setSaving(true)
    setStatusKind('info')
    setStatus(t('保存中…'))
    try {
      const api = shared().workbuddyDesktop
      if (!api) throw new Error(t('后端桥不可用'))
      if (editingId) {
        const next = await api.updateKey(editingId, {
          name: name.trim(),
          allowedProviders,
          allowedAccounts,
          allowedRoutingGroups,
          allowedModels,
          providerListMode,
          accountListMode,
          routingGroupListMode,
          modelListMode,
          expiresAt: parsedExp.value,
          maxConcurrent: parsedConc.value,
          usageLimit: parsedUsage.value,
        })
        stopSaving()
        onSaved(next)
        onClose()
        toast(t('✅ Key 设置已保存'))
        return
      }
      const trimmedKey = keyValue.trim()
      const next = await api.createKey({
        name: name.trim(),
        key: trimmedKey || undefined,
        allowedProviders,
        allowedAccounts,
        allowedRoutingGroups,
        allowedModels,
        providerListMode,
        accountListMode,
        routingGroupListMode,
        modelListMode,
        expiresAt: parsedExp.value,
        maxConcurrent: parsedConc.value,
        usageLimit: parsedUsage.value,
      })
      stopSaving()
      onSaved(next, next?.created?.id)
      onClose()
      toast(t('✅ Key 已创建，记得复制给客户端'))
    } catch (error) {
      setError(t('保存失败：{reason}', { reason: errorMessage(error) }))
    } finally {
      stopSaving()
    }
  }

  const inFlightCount = currentTarget?.enabled !== false ? Math.max(0, currentTarget?.inFlight ?? 0) : 0
  const savedMaxConcurrent = currentTarget?.maxConcurrent ?? null

  return (
    <Dialog
      open
      onOpenChange={(next, eventDetails) => {
        if (next) return
        if (savingRef.current || resetting) {
          eventDetails.cancel()
          return
        }
        onClose()
      }}
    >
      <DialogContent className='w-[min(640px,calc(100vw-48px))]'>
        <DialogHeader>
          <DialogTitle>
            {editing
              ? t('编辑 Key · {name}', { name: currentTarget?.name || t('未命名') })
              : t('新建 API Key')}
          </DialogTitle>
        </DialogHeader>

        <DialogBody className='gap-3.5'>
          {/* ── 分区 1：基本信息 ── */}
          <DialogSection className='gap-3'>
            <div className='keys-sec-head'>
              <h3>{t('基本信息')}</h3>
              {editing && currentTarget?.createdAt ? (
                <span className='keys-sec-meta'>
                  {t('创建于 {time}', { time: formatKeyTimeShort(currentTarget.createdAt) })}
                </span>
              ) : null}
            </div>

            <div className='keys-basic-grid'>
              <div className='keys-field'>
                <Label htmlFor='key-name' className='keys-field-label'>{t('名称')}</Label>
                <Input
                  id='key-name'
                  type='text'
                  maxLength={60}
                  placeholder={t('例如 Cursor / 公司电脑')}
                  autoComplete='off'
                  value={name}
                  disabled={saving}
                  onChange={event => {
                    setName(event.currentTarget.value)
                    clearStatus()
                  }}
                  onKeyDown={event => { if (event.key === 'Enter') void save() }}
                />
              </div>

              {!editing ? (
                <div className='keys-field'>
                  <Label htmlFor='key-value' className='keys-field-label'>Key</Label>
                  <InputGroup>
                    <InputGroupInput
                      id='key-value'
                      type='text'
                      className='font-mono text-[12px]'
                      placeholder={t('留空自动生成；手填至少 16 个字符')}
                      autoComplete='off'
                      spellCheck={false}
                      value={keyValue}
                      disabled={saving}
                      onChange={event => {
                        setKeyValue(event.currentTarget.value)
                        clearStatus()
                      }}
                      onKeyDown={event => { if (event.key === 'Enter') void save() }}
                    />
                    <InputGroupAddon align='inline-end'>
                      <InputGroupButton
                        size='xs'
                        variant='ghost'
                        disabled={saving}
                        onClick={() => {
                          setKeyValue(generatePreviewKey())
                          clearStatus()
                        }}
                      >
                        <SparkleIcon size={12.5} />
                        {t('生成')}
                      </InputGroupButton>
                    </InputGroupAddon>
                  </InputGroup>
                </div>
              ) : currentTarget ? (
                <div className='keys-field'>
                  <Label className='keys-field-label'>{t('当前密钥')}</Label>
                  <div className='keys-readonly-key'>
                    <code className='keys-readonly-key-text'>
                      {revealCurrentKey ? (currentTarget.key || currentTarget.masked) : (currentTarget.masked || currentTarget.key)}
                    </code>
                    <div className='flex shrink-0 items-center gap-0.5'>
                      <Tooltip>
                        <TooltipTrigger
                          render={
                            <Button
                              size='icon-xs'
                              variant='ghost'
                              aria-label={revealCurrentKey ? t('隐藏') : t('显示')}
                              onClick={() => setRevealCurrentKey(prev => !prev)}
                            />
                          }
                        >
                          {revealCurrentKey ? <EyeOffIcon size={13.5} /> : <EyeIcon size={13.5} />}
                        </TooltipTrigger>
                        <TooltipContent side='top'>
                          {revealCurrentKey ? t('隐藏') : t('显示')}
                        </TooltipContent>
                      </Tooltip>

                      {currentTarget.key ? (
                        <Tooltip>
                          <TooltipTrigger
                            render={
                              <Button
                                size='icon-xs'
                                variant='ghost'
                                data-copy={currentTarget.key}
                                className={copiedCurrent ? 'text-success' : ''}
                                aria-label={t('复制 Key')}
                                onClick={() => {
                                  setCopiedCurrent(true)
                                  window.setTimeout(() => setCopiedCurrent(false), 1500)
                                }}
                              />
                            }
                          >
                            {copiedCurrent ? <CheckIcon size={13.5} /> : <CopyIcon size={13.5} />}
                          </TooltipTrigger>
                          <TooltipContent side='top'>
                            {copiedCurrent ? t('已复制') : t('复制 Key')}
                          </TooltipContent>
                        </Tooltip>
                      ) : null}
                    </div>
                  </div>
                </div>
              ) : null}
            </div>

            <div className='keys-field'>
              <div className='keys-field-head'>
                <Label htmlFor='key-expires-at' className='keys-field-label'>{t('有效期')}</Label>
                {editing && currentTarget && isKeyExpired(currentTarget) ? (
                  <Badge shape='tag' variant='warning'>{t('已过期')}</Badge>
                ) : null}
              </div>
              <div className='keys-expiry-row'>
                <div className='keys-presets' role='group' aria-label={t('快捷有效期')}>
                  {EXPIRY_PRESET_DAYS.map(days => {
                    const isPermanent = days === null
                    const active = isPermanent && !expiresAtInput.trim()
                    const label = isPermanent ? t('永久') : t('{n} 天', { n: days })
                    return (
                      <button
                        key={label}
                        type='button'
                        disabled={saving}
                        className={`keys-preset-btn ${active ? 'is-active' : ''}`}
                        onClick={() => {
                          if (isPermanent) {
                            setExpiresAtInput('')
                          } else {
                            setExpiresAtInput(formatDateTimeLocalInput(Date.now() + days * 24 * 60 * 60 * 1000))
                          }
                          clearStatus()
                        }}
                      >
                        {label}
                      </button>
                    )
                  })}
                </div>
                <Input
                  id='key-expires-at'
                  type='datetime-local'
                  className='keys-expiry-input'
                  value={expiresAtInput}
                  disabled={saving}
                  aria-label={t('到期时间')}
                  onChange={event => {
                    setExpiresAtInput(event.currentTarget.value)
                    clearStatus()
                  }}
                />
              </div>
              {parsedExpiry.ok && parsedExpiry.value && parsedExpiry.value <= Date.now() ? (
                <p className='keys-hint-line text-destructive'>
                  {t('所选时间已过，保存后该 Key 将立即失效。')}
                </p>
              ) : null}
            </div>
          </DialogSection>

          {/* ── 分区 2：访问范围（不展示下方 tag，直接看下拉框与顶部汇总） ── */}
          <DialogSection className='gap-3'>
            <div className='keys-sec-head'>
              <h3>{t('访问范围')}</h3>
              <div className='flex items-center gap-1.5'>
                {scopeBadge.restricted ? (
                  <Button
                    size='2xs'
                    variant='ghost'
                    disabled={saving}
                    className='text-muted-foreground hover:text-foreground'
                    onClick={() => {
                      setPickedProviders([])
                      setPickedAccounts([])
                      setPickedRoutingGroups([])
                      setPickedModels([])
                    }}
                  >
                    {t('清空')}
                  </Button>
                ) : null}
                <Badge shape='tag' variant={scopeBadge.restricted ? 'brand' : 'outline'}>
                  {scopeBadge.text}
                </Badge>
              </div>
            </div>

            <div className='keys-scope-grid'>
              <div className='keys-field'>
                <div className='keys-field-head'>
                  <Label className='keys-field-label'>{t('提供商')}</Label>
                  <ListModeSwitch
                    value={providerListMode}
                    disabled={saving}
                    ariaLabel={t('提供商名单模式')}
                    onChange={setProviderListMode}
                  />
                </div>
                <MultiSelect
                  value={allowedProviders}
                  onValueChange={setPickedProviders}
                  options={providerOptions}
                  placeholder={providerListMode === 'deny' ? t('不排除任何提供商（不限）') : t('全部提供商（不限）')}
                  searchPlaceholder={t('搜索提供商…')}
                  aria-label={t('提供商')}
                  disabled={saving}
                  className='w-full'
                />
              </div>

              <div className='keys-field'>
                <div className='keys-field-head'>
                  <Label className='keys-field-label'>{t('账号')}</Label>
                  <ListModeSwitch
                    value={accountListMode}
                    disabled={saving}
                    ariaLabel={t('账号名单模式')}
                    onChange={setAccountListMode}
                  />
                </div>
                <MultiSelect
                  value={allowedAccounts}
                  onValueChange={setPickedAccounts}
                  options={accountCandidates}
                  placeholder={accountListMode === 'deny' ? t('不排除任何账号（不限）') : t('全部账号（不限）')}
                  emptyHint={accountCandidates.length ? t('没有匹配的选项') : t('暂无可选账号')}
                  searchPlaceholder={t('搜索账号或提供商…')}
                  aria-label={t('账号')}
                  disabled={saving}
                  className='w-full'
                />
              </div>

              <div className='keys-field'>
                <div className='keys-field-head'>
                  <Label className='keys-field-label'>{t('路由组')}</Label>
                  <ListModeSwitch
                    value={routingGroupListMode}
                    disabled={saving}
                    ariaLabel={t('路由组名单模式')}
                    onChange={setRoutingGroupListMode}
                  />
                </div>
                <MultiSelect
                  value={allowedRoutingGroups}
                  onValueChange={setPickedRoutingGroups}
                  options={groupCandidates}
                  placeholder={routingGroupListMode === 'deny' ? t('不排除任何路由组（不限）') : t('全部路由组（不限）')}
                  emptyHint={groupCandidates.length ? t('没有匹配的选项') : t('暂无自定义路由组')}
                  searchPlaceholder={t('搜索路由组…')}
                  aria-label={t('路由组')}
                  disabled={saving}
                  className='w-full'
                />
              </div>

              <div className='keys-field'>
                <div className='keys-field-head'>
                  <Label className='keys-field-label'>{t('模型')}</Label>
                  <ListModeSwitch
                    value={modelListMode}
                    disabled={saving}
                    ariaLabel={t('模型名单模式')}
                    onChange={setModelListMode}
                  />
                </div>
                <MultiSelect
                  value={allowedModels}
                  onValueChange={setPickedModels}
                  options={modelCandidates}
                  placeholder={modelPlaceholder}
                  emptyHint={modelEmptyHint}
                  searchPlaceholder={t('搜索模型…')}
                  aria-label={t('模型')}
                  disabled={saving}
                  className='w-full'
                />
              </div>
            </div>

            <p className='keys-hint-line'>
              {routingGroupsAllowlistActive && modelListMode !== 'deny'
                ? t('已设路由组白名单：模型留空时仅放行所选路由组及其成员模型测试；如需额外放行普通模型，请在「模型」中补充。')
                : t('留空表示不限制；白名单仅允许所选项，黑名单排除所选项，每个维度二选一。')}
            </p>
          </DialogSection>

          {/* ── 分区 3：并发与用量（包含 Issue #739 最大并发上限） ── */}
          <DialogSection className='gap-3.5'>
            <div className='keys-sec-head'>
              <h3>{t('并发与用量')}</h3>
              <Badge shape='tag' variant={limitsBadge.restricted ? 'info' : 'outline'}>
                {limitsBadge.text}
              </Badge>
            </div>

            {/* 最大并发 */}
            <div className='flex flex-col gap-2'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <Label htmlFor='key-max-concurrent' className='keys-sub-label'>
                  {t('最大并发')}
                </Label>
                {editing && currentTarget && (inFlightCount > 0 || (savedMaxConcurrent && savedMaxConcurrent > 0)) ? (
                  <span className='keys-live-pill'>
                    <span
                      className={`keys-dot ${
                        savedMaxConcurrent && inFlightCount >= savedMaxConcurrent
                          ? 'is-warn'
                          : inFlightCount > 0
                            ? 'is-ok'
                            : 'is-muted'
                      }`}
                    />
                    {savedMaxConcurrent
                      ? t('当前运行 {cur} / {max}', { cur: inFlightCount, max: savedMaxConcurrent })
                      : t('当前运行 {cur}', { cur: inFlightCount })}
                  </span>
                ) : null}
              </div>

              <div className='keys-concurrency-row'>
                <InputGroup className='w-[178px] shrink-0'>
                  <InputGroupInput
                    id='key-max-concurrent'
                    type='number'
                    min={0}
                    max={MAX_KEY_CONCURRENT}
                    step={1}
                    inputMode='numeric'
                    className='font-mono tabular-nums'
                    placeholder={t('不限制')}
                    value={maxConcurrentInput}
                    disabled={saving}
                    onChange={event => {
                      setMaxConcurrentInput(event.currentTarget.value)
                      clearStatus()
                    }}
                  />
                  <InputGroupAddon align='inline-end'>
                    <InputGroupText className='text-[11.5px]'>{t('个并发')}</InputGroupText>
                  </InputGroupAddon>
                </InputGroup>

                <div className='keys-presets' role='group' aria-label={t('快捷并发上限')}>
                  {CONCURRENCY_PRESETS.map(preset => {
                    const active = activePreset === preset
                    const label = preset === null ? t('不限') : String(preset)
                    return (
                      <button
                        key={label}
                        type='button'
                        disabled={saving}
                        className={`keys-preset-btn ${active ? 'is-active' : ''}`}
                        onClick={() => {
                          setMaxConcurrentInput(preset === null ? '' : String(preset))
                          clearStatus()
                        }}
                      >
                        {label}
                      </button>
                    )
                  })}
                </div>
              </div>

              <p className='keys-hint-line'>
                {t('同一时刻最多同时处理的请求数，超出直接返回 429 拦截；留空或 0 表示不限制，可独立于用量限制生效。')}
              </p>
            </div>

            <div className='border-t border-hairline' />

            {/* 用量限制 */}
            <UsageLimitEditor
              draft={usageDraft}
              onChange={next => {
                setUsageDraft(next)
                clearStatus()
              }}
              target={currentTarget}
              saving={saving}
              resetting={resetting}
              onResetUsage={editing ? () => void handleResetUsage() : undefined}
            />
          </DialogSection>
        </DialogBody>

        <DialogFooter>
          <div className='mr-auto min-w-0 pr-2'>
            {status ? (
              <span
                className={`block truncate text-[12px] ${
                  statusKind === 'err' ? 'font-medium text-destructive' : 'text-muted-foreground'
                }`}
                role={statusKind === 'err' ? 'alert' : undefined}
              >
                {status}
              </span>
            ) : null}
          </div>
          <Button variant='outline' onClick={onClose} disabled={saving || resetting}>
            {t('取消')}
          </Button>
          <Button variant='default' disabled={saving || resetting} onClick={() => void save()}>
            {editing ? t('保存修改') : t('创建 Key')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
