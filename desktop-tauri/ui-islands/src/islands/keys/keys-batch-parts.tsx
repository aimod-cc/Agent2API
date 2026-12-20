import * as React from 'react'
import { Label, MultiSelect, type MultiSelectOption } from '@ui'
import { t } from '../../i18n'
import type { AccountOption, ListMode } from './keys-types'
import type { ScopeBatchOp, ScopePreviewStats } from './keys-batch-logic'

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

export function ScopeOpSwitch({
  value,
  disabled,
  ariaLabel,
  onChange,
}: {
  value: ScopeBatchOp
  disabled?: boolean
  ariaLabel: string
  onChange: (next: ScopeBatchOp) => void
}) {
  const items: { value: ScopeBatchOp; label: string; extraClass?: string }[] = [
    { value: 'keep', label: t('不变') },
    { value: 'add', label: t('追加') },
    { value: 'remove', label: t('移除'), extraClass: 'is-deny' },
    { value: 'overwrite', label: t('覆盖') },
  ]
  return (
    <div className='keys-mode-toggle' role='group' aria-label={ariaLabel}>
      {items.map(item => (
        <button
          key={item.value}
          type='button'
          disabled={disabled}
          className={
            'keys-mode-btn ' +
            (value === item.value ? 'is-active ' + (item.extraClass ?? '') : '')
          }
          onClick={() => onChange(item.value)}
        >
          {item.label}
        </button>
      ))}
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

function renderIncrementalHint(op: 'add' | 'remove', valuesCount: number, stats: ScopePreviewStats) {
  if (valuesCount === 0) {
    return (
      <p className='keys-hint-line'>
        {t('仅对白名单 Key 生效，不限或黑名单 Key 将自动跳过。')}
      </p>
    )
  }
  if (op === 'add') {
    const totalSkip = stats.skippedUnlimited + stats.skippedDeny + stats.skippedNoChange
    if (stats.applicable === 0) {
      return (
        <p className='keys-hint-line text-destructive'>
          {t('所选 Key 均被跳过（不限/黑名单或已包含所选项），此维度不会产生变更。')}
        </p>
      )
    }
    if (totalSkip > 0) {
      return (
        <p className='keys-hint-line'>
          {t('将追加到 {ok} 把白名单 Key，跳过 {skip} 把（不限/黑名单或已包含）。', {
            ok: stats.applicable,
            skip: totalSkip,
          })}
        </p>
      )
    }
    return (
      <p className='keys-hint-line'>
        {t('将追加到全部 {ok} 把白名单 Key。', { ok: stats.applicable })}
      </p>
    )
  }

  // op === 'remove'
  const otherSkip = stats.skippedUnlimited + stats.skippedDeny + stats.skippedNoChange
  if (stats.skippedWouldEmpty > 0) {
    if (stats.applicable > 0) {
      return (
        <p className='keys-hint-line keys-hint-warn'>
          {t('将从 {ok} 把移除；另有 {empty} 把移除后会变为空列表，为防误放开权限已跳过。', {
            ok: stats.applicable,
            empty: stats.skippedWouldEmpty,
          })}
        </p>
      )
    }
    return (
      <p className='keys-hint-line text-destructive'>
        {t('有 {empty} 把移除后会变为空列表，为防误放开权限已全部跳过（如需放开请用「覆盖」设为不限）。', {
          empty: stats.skippedWouldEmpty,
        })}
      </p>
    )
  }
  if (stats.applicable === 0) {
    return (
      <p className='keys-hint-line text-destructive'>
        {t('所选 Key 均被跳过（不限/黑名单或未包含所选项），此维度不会产生变更。')}
      </p>
    )
  }
  if (otherSkip > 0) {
    return (
      <p className='keys-hint-line'>
        {t('将从 {ok} 把白名单 Key 移除，跳过 {skip} 把（不限/黑名单或未包含）。', {
          ok: stats.applicable,
          skip: otherSkip,
        })}
      </p>
    )
  }
  return (
    <p className='keys-hint-line'>
      {t('将从全部 {ok} 把白名单 Key 移除。', { ok: stats.applicable })}
    </p>
  )
}

export function BatchScopeField({
  label,
  op,
  value,
  mode,
  options,
  stats,
  disabled,
  allowPlaceholder,
  denyPlaceholder,
  searchPlaceholder,
  emptyHint,
  onChangeOp,
  onChangeValue,
  onChangeMode,
  onClearToUnlimited,
}: {
  label: string
  op: ScopeBatchOp
  value: string[]
  mode: ListMode
  options: MultiSelectOption[]
  stats: ScopePreviewStats
  disabled?: boolean
  allowPlaceholder: string
  denyPlaceholder: string
  searchPlaceholder: string
  emptyHint: string
  onChangeOp: (next: ScopeBatchOp) => void
  onChangeValue: (next: string[]) => void
  onChangeMode: (next: ListMode) => void
  onClearToUnlimited: () => void
}) {
  const dirty = op !== 'keep'
  const placeholder =
    op === 'keep'
      ? t('保持原值不变（点击修改）')
      : op === 'add'
        ? t('选择要追加到白名单的项…')
        : op === 'remove'
          ? t('选择要从白名单移除的项…')
          : mode === 'deny'
            ? denyPlaceholder
            : allowPlaceholder

  return (
    <div className={'keys-batch-field-box ' + (dirty ? 'is-dirty' : '')}>
      <div className='keys-field-head'>
        <div className='flex min-w-0 items-center gap-1.5'>
          <Label className='keys-field-label shrink-0'>{label}</Label>
          {op === 'keep' ? (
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
        </div>
        <ScopeOpSwitch
          value={op}
          disabled={disabled}
          ariaLabel={t('{label}修改方式', { label })}
          onChange={onChangeOp}
        />
      </div>

      {op === 'overwrite' ? (
        <div className='keys-batch-subrow'>
          <span className='keys-batch-state-group'>
            <span className='keys-batch-state-tag is-dirty'>
              {value.length === 0
                ? t('将覆盖 · 不限')
                : mode === 'deny'
                  ? t('将覆盖 · 黑名单')
                  : t('将覆盖 · 白名单')}
            </span>
            {value.length > 0 || mode === 'deny' ? (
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
          <ListModeSwitch
            value={mode}
            disabled={disabled}
            ariaLabel={t('{label}名单模式', { label })}
            onChange={onChangeMode}
          />
        </div>
      ) : null}

      <MultiSelect
        value={value}
        onValueChange={onChangeValue}
        options={options}
        placeholder={placeholder}
        emptyHint={emptyHint}
        searchPlaceholder={searchPlaceholder}
        aria-label={label}
        disabled={disabled}
        className='w-full'
      />

      {op === 'add' || op === 'remove' ? renderIncrementalHint(op, value.length, stats) : null}
    </div>
  )
}
