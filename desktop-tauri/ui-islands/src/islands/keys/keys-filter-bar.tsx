import * as React from 'react'
import {
  Button,
  Popover,
  PopoverContent,
  PopoverHeader,
  PopoverTitle,
  PopoverTrigger,
  SearchInput,
  SegmentedControl,
} from '@ui'
import {
  DEFAULT_KEY_LIST_FILTERS,
  countExtraKeyFilters,
  hasActiveKeyFilters,
  type KeyConcurrencyFilter,
  type KeyExpiryFilter,
  type KeyFilterCounts,
  type KeyFilterStatus,
  type KeyListFilters,
  type KeyUsageFilter,
} from '../../../../ui-shared/keys-filter'
import { t } from '../../i18n'
import { FilterIcon, XIcon } from './keys-icons'

type KeysFilterBarProps = {
  filters: KeyListFilters
  counts: KeyFilterCounts
  query: string
  onFiltersChange: (next: KeyListFilters) => void
  onQueryChange: (next: string) => void
  onReset: () => void
}

type ExtraActiveChip = {
  key: string
  label: string
  onClear: () => void
}

export function KeysFilterBar({
  filters,
  counts,
  query,
  onFiltersChange,
  onQueryChange,
  onReset,
}: KeysFilterBarProps) {
  const extraCount = countExtraKeyFilters(filters)
  const hasFilters = hasActiveKeyFilters(filters)

  const patch = (partial: Partial<KeyListFilters>) => {
    onFiltersChange({ ...filters, ...partial })
  }

  const toggleUsage = (value: Exclude<KeyUsageFilter, 'all'>) => {
    patch({ usage: filters.usage === value ? 'all' : value })
  }

  const toggleExpiry = (value: Exclude<KeyExpiryFilter, 'all'>) => {
    patch({ expiry: filters.expiry === value ? 'all' : value })
  }

  const toggleConcurrency = (value: Exclude<KeyConcurrencyFilter, 'all'>) => {
    patch({ concurrency: filters.concurrency === value ? 'all' : value })
  }

  const extraChips: ExtraActiveChip[] = []
  if (filters.usage === 'near_limit') {
    extraChips.push({
      key: 'usage-near',
      label: t('即将超限'),
      onClear: () => patch({ usage: 'all' }),
    })
  } else if (filters.usage === 'limited') {
    extraChips.push({
      key: 'usage-limited',
      label: t('已设限额'),
      onClear: () => patch({ usage: 'all' }),
    })
  } else if (filters.usage === 'unlimited') {
    extraChips.push({
      key: 'usage-unlimited',
      label: t('不限量'),
      onClear: () => patch({ usage: 'all' }),
    })
  }
  if (filters.expiry === 'permanent') {
    extraChips.push({
      key: 'expiry-permanent',
      label: t('永久有效'),
      onClear: () => patch({ expiry: 'all' }),
    })
  }
  if (filters.concurrency === 'capped') {
    extraChips.push({
      key: 'conc-capped',
      label: t('设并发上限'),
      onClear: () => patch({ concurrency: 'all' }),
    })
  }

  const usageOptions: ReadonlyArray<{ value: KeyUsageFilter; label: string }> = [
    { value: 'all', label: t('不限') },
    { value: 'exceeded', label: t('已达上限') },
    { value: 'near_limit', label: t('即将超限') },
    { value: 'limited', label: t('已设限额') },
    { value: 'unlimited', label: t('不限量') },
  ]

  const expiryOptions: ReadonlyArray<{ value: KeyExpiryFilter; label: string }> = [
    { value: 'all', label: t('不限') },
    { value: 'expired', label: t('已到期') },
    { value: 'expiring_soon', label: t('即将到期') },
    { value: 'permanent', label: t('永久有效') },
  ]

  const concurrencyOptions: ReadonlyArray<{ value: KeyConcurrencyFilter; label: string }> = [
    { value: 'all', label: t('不限') },
    { value: 'active', label: t('正在并发') },
    { value: 'capped', label: t('设并发上限') },
  ]

  return (
    <div className='keys-toolbar'>
      <div className='keys-filter-group'>
        <SegmentedControl<KeyFilterStatus>
          value={filters.status}
          onValueChange={next => patch({ status: next })}
          aria-label={t('筛选 Key 状态')}
          options={[
            { value: 'all', label: t('全部 {n}', { n: counts.status.all }) },
            { value: 'enabled', label: t('启用中 {n}', { n: counts.status.enabled }) },
            { value: 'disabled', label: t('已停用 {n}', { n: counts.status.disabled }) },
          ]}
        />

        <div className='keys-filter-pills' role='group' aria-label={t('快捷状态筛选')}>
          <button
            type='button'
            className={`keys-filter-pill ${filters.usage === 'exceeded' ? 'is-active is-danger' : counts.usage.exceeded === 0 ? 'is-zero' : ''}`}
            aria-pressed={filters.usage === 'exceeded'}
            onClick={() => toggleUsage('exceeded')}
          >
            <span>{t('已达上限')}</span>
            <span className='keys-filter-pill-count'>{counts.usage.exceeded}</span>
          </button>

          <button
            type='button'
            className={`keys-filter-pill ${filters.expiry === 'expired' ? 'is-active is-danger' : counts.expiry.expired === 0 ? 'is-zero' : ''}`}
            aria-pressed={filters.expiry === 'expired'}
            onClick={() => toggleExpiry('expired')}
          >
            <span>{t('已到期')}</span>
            <span className='keys-filter-pill-count'>{counts.expiry.expired}</span>
          </button>

          <button
            type='button'
            className={`keys-filter-pill ${filters.expiry === 'expiring_soon' ? 'is-active is-warn' : counts.expiry.expiring_soon === 0 ? 'is-zero' : ''}`}
            aria-pressed={filters.expiry === 'expiring_soon'}
            onClick={() => toggleExpiry('expiring_soon')}
          >
            <span>{t('即将到期')}</span>
            <span className='keys-filter-pill-count'>{counts.expiry.expiring_soon}</span>
          </button>

          <button
            type='button'
            className={`keys-filter-pill ${filters.concurrency === 'active' ? 'is-active' : counts.concurrency.active === 0 ? 'is-zero' : ''}`}
            aria-pressed={filters.concurrency === 'active'}
            onClick={() => toggleConcurrency('active')}
          >
            <span>{t('正在并发')}</span>
            <span className='keys-filter-pill-count'>{counts.concurrency.active}</span>
          </button>

          <button
            type='button'
            className={`keys-filter-pill ${filters.restrictedOnly ? 'is-active' : counts.restrictedOnly === 0 ? 'is-zero' : ''}`}
            aria-pressed={filters.restrictedOnly}
            onClick={() => patch({ restrictedOnly: !filters.restrictedOnly })}
          >
            <span>{t('设有限制')}</span>
            <span className='keys-filter-pill-count'>{counts.restrictedOnly}</span>
          </button>

          <Popover>
            <PopoverTrigger
              render={
                <button
                  type='button'
                  className={`keys-filter-pill ${extraCount > 0 ? 'is-active' : ''}`}
                />
              }
            >
              <FilterIcon size={12.5} />
              <span>{t('更多筛选')}</span>
              {extraCount > 0 ? (
                <span className='keys-filter-badge'>{extraCount}</span>
              ) : null}
            </PopoverTrigger>
            <PopoverContent align='start' side='bottom' className='w-[332px]'>
              <PopoverHeader className='flex items-center justify-between gap-2'>
                <PopoverTitle>{t('组合筛选条件')}</PopoverTitle>
                {hasFilters ? (
                  <Button
                    size='xs'
                    variant='ghost'
                    onClick={() => onFiltersChange(DEFAULT_KEY_LIST_FILTERS)}
                  >
                    {t('重置')}
                  </Button>
                ) : null}
              </PopoverHeader>

              <div className='keys-filter-popover-body'>
                <div className='keys-filter-section'>
                  <div className='keys-filter-section-title'>{t('用量状态')}</div>
                  <div className='keys-filter-section-pills'>
                    {usageOptions.map(opt => {
                      const active = filters.usage === opt.value
                      const count = counts.usage[opt.value]
                      return (
                        <button
                          key={opt.value}
                          type='button'
                          className={`keys-filter-pill ${active ? 'is-active' : count === 0 && opt.value !== 'all' ? 'is-zero' : ''}`}
                          onClick={() => patch({ usage: opt.value })}
                        >
                          <span>{opt.label}</span>
                          <span className='keys-filter-pill-count'>{count}</span>
                        </button>
                      )
                    })}
                  </div>
                </div>

                <div className='keys-filter-section'>
                  <div className='keys-filter-section-title'>{t('有效期')}</div>
                  <div className='keys-filter-section-pills'>
                    {expiryOptions.map(opt => {
                      const active = filters.expiry === opt.value
                      const count = counts.expiry[opt.value]
                      return (
                        <button
                          key={opt.value}
                          type='button'
                          className={`keys-filter-pill ${active ? 'is-active' : count === 0 && opt.value !== 'all' ? 'is-zero' : ''}`}
                          onClick={() => patch({ expiry: opt.value })}
                        >
                          <span>{opt.label}</span>
                          <span className='keys-filter-pill-count'>{count}</span>
                        </button>
                      )
                    })}
                  </div>
                </div>

                <div className='keys-filter-section'>
                  <div className='keys-filter-section-title'>{t('并发状态')}</div>
                  <div className='keys-filter-section-pills'>
                    {concurrencyOptions.map(opt => {
                      const active = filters.concurrency === opt.value
                      const count = counts.concurrency[opt.value]
                      return (
                        <button
                          key={opt.value}
                          type='button'
                          className={`keys-filter-pill ${active ? 'is-active' : count === 0 && opt.value !== 'all' ? 'is-zero' : ''}`}
                          onClick={() => patch({ concurrency: opt.value })}
                        >
                          <span>{opt.label}</span>
                          <span className='keys-filter-pill-count'>{count}</span>
                        </button>
                      )
                    })}
                  </div>
                </div>

                <div className='keys-filter-section'>
                  <div className='keys-filter-section-title'>{t('访问与规则')}</div>
                  <div className='keys-filter-section-pills'>
                    <button
                      type='button'
                      className={`keys-filter-pill ${!filters.restrictedOnly ? 'is-active' : ''}`}
                      onClick={() => patch({ restrictedOnly: false })}
                    >
                      <span>{t('不限')}</span>
                    </button>
                    <button
                      type='button'
                      className={`keys-filter-pill ${filters.restrictedOnly ? 'is-active' : counts.restrictedOnly === 0 ? 'is-zero' : ''}`}
                      onClick={() => patch({ restrictedOnly: !filters.restrictedOnly })}
                    >
                      <span>{t('设有限制')}</span>
                      <span className='keys-filter-pill-count'>{counts.restrictedOnly}</span>
                    </button>
                  </div>
                </div>
              </div>
            </PopoverContent>
          </Popover>

          {extraChips.map(chip => (
            <span key={chip.key} className='keys-filter-active-chip'>
              <span>{chip.label}</span>
              <button
                type='button'
                aria-label={t('移除筛选：{name}', { name: chip.label })}
                onClick={chip.onClear}
              >
                <XIcon size={11} />
              </button>
            </span>
          ))}

          {hasFilters ? (
            <button
              type='button'
              className='keys-filter-reset'
              onClick={onReset}
            >
              {t('重置')}
            </button>
          ) : null}
        </div>
      </div>

      <SearchInput
        className='keys-search w-[268px] max-w-full max-[560px]:w-full'
        placeholder={t('搜索名称、Key 尾号、提供商或模型…')}
        value={query}
        onValueChange={onQueryChange}
      />
    </div>
  )
}
