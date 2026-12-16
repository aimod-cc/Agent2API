import * as React from 'react'
import { Label, MultiSelect, type MultiSelectOption } from '@ui'
import { t } from '../../i18n'
import type { AccountOption, ListMode } from './keys-types'

export function buildAccountOptions(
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
    out.push({ value: id, label: provLabel + ' · ' + acctName + disabledSuffix })
  }
  return out
}

export function buildModelOptions(
  table: Record<string, string[]>,
  selectedProviders: readonly string[],
  providerListMode: ListMode,
  selected: readonly string[],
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

export function ListModeSwitch({
  value,
  untouched,
  disabled,
  ariaLabel,
  onChange,
}: {
  value: ListMode
  untouched?: boolean
  disabled?: boolean
  ariaLabel: string
  onChange: (next: ListMode) => void
}) {
  return (
    <div
      className={'keys-mode-toggle ' + (untouched ? 'is-untouched' : '')}
      role='group'
      aria-label={ariaLabel}
    >
      <button
        type='button'
        disabled={disabled}
        className={'keys-mode-btn ' + (!untouched && value === 'allow' ? 'is-active' : '')}
        onClick={() => onChange('allow')}
      >
        {t('白名单')}
      </button>
      <button
        type='button'
        disabled={disabled}
        className={'keys-mode-btn ' + (!untouched && value === 'deny' ? 'is-active is-deny' : '')}
        onClick={() => onChange('deny')}
      >
        {t('黑名单')}
      </button>
    </div>
  )
}

export function FieldStateMeta({
  dirty,
  dirtyText,
  disabled,
  onUndo,
  onClearToUnlimited,
}: {
  dirty: boolean
  dirtyText: string
  disabled?: boolean
  onUndo: () => void
  onClearToUnlimited?: () => void
}) {
  if (dirty) {
    return (
      <span className='keys-batch-state-group'>
        <span className='keys-batch-state-tag is-dirty'>{dirtyText}</span>
        <button type='button' disabled={disabled} className='keys-batch-inline-link' onClick={onUndo}>
          {t('撤销')}
        </button>
      </span>
    )
  }
  return (
    <span className='keys-batch-state-group'>
      <span className='keys-batch-state-tag is-keep'>{t('保持不变')}</span>
      {onClearToUnlimited ? (
        <button
          type='button'
          disabled={disabled}
          className='keys-batch-inline-link'
          title={t('将该维度统一清空为不限制')}
          onClick={onClearToUnlimited}
        >
          {t('设为不限')}
        </button>
      ) : null}
    </span>
  )
}

export function BatchScopeField({
  label,
  dirty,
  value,
  mode,
  options,
  disabled,
  allowPlaceholder,
  denyPlaceholder,
  searchPlaceholder,
  emptyHint,
  onChangeValue,
  onChangeMode,
  onUndo,
  onClearToUnlimited,
}: {
  label: string
  dirty: boolean
  value: string[]
  mode: ListMode
  options: MultiSelectOption[]
  disabled?: boolean
  allowPlaceholder: string
  denyPlaceholder: string
  searchPlaceholder: string
  emptyHint: string
  onChangeValue: (next: string[]) => void
  onChangeMode: (next: ListMode) => void
  onUndo: () => void
  onClearToUnlimited: () => void
}) {
  return (
    <div className={'keys-batch-field-box ' + (dirty ? 'is-dirty' : '')}>
      <div className='keys-field-head'>
        <div className='flex min-w-0 items-center gap-1.5'>
          <Label className='keys-field-label shrink-0'>{label}</Label>
          <FieldStateMeta
            dirty={dirty}
            disabled={disabled}
            dirtyText={
              value.length === 0
                ? t('将覆盖 · 不限')
                : mode === 'deny'
                  ? t('将覆盖 · 黑名单')
                  : t('将覆盖 · 白名单')
            }
            onUndo={onUndo}
            onClearToUnlimited={onClearToUnlimited}
          />
        </div>
        <ListModeSwitch
          value={mode}
          untouched={!dirty}
          disabled={disabled}
          ariaLabel={t('{label}名单模式', { label })}
          onChange={onChangeMode}
        />
      </div>
      <MultiSelect
        value={value}
        onValueChange={onChangeValue}
        options={options}
        placeholder={!dirty ? t('保持原值不变（点击修改）') : mode === 'deny' ? denyPlaceholder : allowPlaceholder}
        emptyHint={emptyHint}
        searchPlaceholder={searchPlaceholder}
        aria-label={label}
        disabled={disabled}
        className='w-full'
      />
    </div>
  )
}
