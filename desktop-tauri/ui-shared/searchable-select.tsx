import * as React from 'react'
import {
  Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem,
  ComboboxList, ComboboxTrigger, ComboboxValue,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
} from '@ui'
import { t } from '../ui-kit/src/i18n'

export type SearchableSelectOption = {
  value: string
  label: string
  disabled?: boolean
  searchText?: string
}

type SearchableSelectProps = {
  value: string
  onValueChange: (value: string) => void
  options: readonly SearchableSelectOption[]
  placeholder?: string
  displayValue?: string
  searchPlaceholder?: string
  emptyHint?: string
  searchable?: boolean
  disabled?: boolean
  className?: string
  id?: string
  title?: string
  'aria-label'?: string
}

const itemLabel = (item: SearchableSelectOption) => item.label
const itemValue = (item: SearchableSelectOption) => item.value
const isSameItem = (item: SearchableSelectOption, current: SearchableSelectOption) => item.value === current.value
const filterOption = (item: SearchableSelectOption, query: string) =>
  `${item.label} ${item.value} ${item.searchText || ''}`.toLowerCase().includes(query.trim().toLowerCase())

export function SearchableSelect({
  value, onValueChange, options, placeholder = '', displayValue,
  searchPlaceholder = t('搜索…'), emptyHint = t('没有匹配的选项'),
  disabled, className, id, title, searchable = true, ...props
}: SearchableSelectProps) {
  const [search, setSearch] = React.useState('')
  const uniqueOptions = React.useMemo(() => {
    const seen = new Set<string>()
    const out: SearchableSelectOption[] = []
    for (const option of options) {
      if (seen.has(option.value)) continue
      seen.add(option.value)
      out.push(option)
    }
    return out
  }, [options])
  const selected = uniqueOptions.find(option => option.value === value) ?? null
  const label = displayValue ?? selected?.label ?? (value || placeholder)
  const isPlaceholder = displayValue === undefined && !selected && !value

  if (!searchable) return <Select value={value} disabled={disabled}
    onValueChange={next => { if (typeof next === 'string') onValueChange(next) }}>
    <SelectTrigger id={id} className={className} title={title ?? label} aria-label={props['aria-label']}>
      <SelectValue>{label}</SelectValue>
    </SelectTrigger>
    <SelectContent>{uniqueOptions.map(item => <SelectItem key={item.value} value={item.value} disabled={item.disabled}>
      {item.label}
    </SelectItem>)}</SelectContent>
  </Select>

  return <Combobox items={uniqueOptions} value={selected} disabled={disabled}
    inputValue={search} onInputValueChange={setSearch} onOpenChange={() => setSearch('')}
    itemToStringLabel={itemLabel} itemToStringValue={itemValue}
    isItemEqualToValue={isSameItem}
    filter={filterOption}
    onValueChange={item => { if (item && !item.disabled) onValueChange(item.value) }}>
    <ComboboxTrigger id={id} className={className} title={title ?? label} aria-label={props['aria-label']}>
      <ComboboxValue>
        <span data-placeholder={isPlaceholder ? '' : undefined}>{label}</span>
      </ComboboxValue>
    </ComboboxTrigger>
    <ComboboxContent>
      <ComboboxInput placeholder={searchPlaceholder} aria-label={searchPlaceholder} autoComplete='off' />
      <ComboboxEmpty>{emptyHint}</ComboboxEmpty>
      <ComboboxList>
        {(item: SearchableSelectOption) => <ComboboxItem key={item.value} value={item} disabled={item.disabled} title={item.label}>
          {item.label}
        </ComboboxItem>}
      </ComboboxList>
    </ComboboxContent>
  </Combobox>
}
