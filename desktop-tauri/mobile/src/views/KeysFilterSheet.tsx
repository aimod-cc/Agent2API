import {
  type KeyConcurrencyFilter,
  type KeyExpiryFilter,
  type KeyFilterCounts,
  type KeyFilterStatus,
  type KeyListFilters,
  type KeyUsageFilter,
} from '../../../ui-shared/keys-filter'
import { t } from '../core/i18n'
import { BottomSheet, SectionHeader } from '../ui/components'

const STATUS_OPTIONS: ReadonlyArray<{ id: KeyFilterStatus; label: string }> = [
  { id: 'all', label: '全部状态' },
  { id: 'enabled', label: '启用中' },
  { id: 'disabled', label: '已停用' },
]

const USAGE_OPTIONS: ReadonlyArray<{ id: KeyUsageFilter; label: string }> = [
  { id: 'all', label: '不限' },
  { id: 'exceeded', label: '已达上限' },
  { id: 'near_limit', label: '即将超限' },
  { id: 'limited', label: '已设限额' },
  { id: 'unlimited', label: '不限量' },
]

const EXPIRY_OPTIONS: ReadonlyArray<{ id: KeyExpiryFilter; label: string }> = [
  { id: 'all', label: '不限' },
  { id: 'expired', label: '已到期' },
  { id: 'expiring_soon', label: '即将到期' },
  { id: 'permanent', label: '永久有效' },
]

const CONCURRENCY_OPTIONS: ReadonlyArray<{ id: KeyConcurrencyFilter; label: string }> = [
  { id: 'all', label: '不限' },
  { id: 'active', label: '正在并发' },
  { id: 'capped', label: '设并发上限' },
]

export function KeysFilterSheet({
  open,
  filters,
  counts,
  onChange,
  onReset,
  onClose,
}: {
  open: boolean
  filters: KeyListFilters
  counts: KeyFilterCounts
  onChange: (next: KeyListFilters) => void
  onReset: () => void
  onClose: () => void
}) {
  return (
    <BottomSheet
      open={open}
      title={t('筛选 Key')}
      onClose={onClose}
      footer={
        <div style={{ display: 'flex', gap: 10, width: '100%' }}>
          <button type='button' className='fc-btn' style={{ flex: 1 }} onClick={onReset}>
            {t('重置')}
          </button>
          <button type='button' className='fc-btn is-primary' style={{ flex: 1 }} onClick={onClose}>
            {t('完成')}
          </button>
        </div>
      }
    >
      <SectionHeader title={t('启用状态')} />
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {STATUS_OPTIONS.map(opt => {
          const active = filters.status === opt.id
          const count = counts.status[opt.id]
          return (
            <button
              key={opt.id}
              type='button'
              className={`fc-filter-pill ${active ? 'is-active' : ''}`}
              onClick={() => onChange({ ...filters, status: opt.id })}
            >
              <span>{t(opt.label)}</span>
              <span style={{ opacity: 0.75 }}>{count}</span>
            </button>
          )
        })}
      </div>

      <SectionHeader title={t('用量状态')} />
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {USAGE_OPTIONS.map(opt => {
          const active = filters.usage === opt.id
          const count = counts.usage[opt.id]
          return (
            <button
              key={opt.id}
              type='button'
              className={`fc-filter-pill ${active ? 'is-active' : ''}`}
              onClick={() => onChange({ ...filters, usage: opt.id })}
            >
              <span>{t(opt.label)}</span>
              <span style={{ opacity: 0.75 }}>{count}</span>
            </button>
          )
        })}
      </div>

      <SectionHeader title={t('有效期')} />
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {EXPIRY_OPTIONS.map(opt => {
          const active = filters.expiry === opt.id
          const count = counts.expiry[opt.id]
          return (
            <button
              key={opt.id}
              type='button'
              className={`fc-filter-pill ${active ? 'is-active' : ''}`}
              onClick={() => onChange({ ...filters, expiry: opt.id })}
            >
              <span>{t(opt.label)}</span>
              <span style={{ opacity: 0.75 }}>{count}</span>
            </button>
          )
        })}
      </div>

      <SectionHeader title={t('并发状态')} />
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        {CONCURRENCY_OPTIONS.map(opt => {
          const active = filters.concurrency === opt.id
          const count = counts.concurrency[opt.id]
          return (
            <button
              key={opt.id}
              type='button'
              className={`fc-filter-pill ${active ? 'is-active' : ''}`}
              onClick={() => onChange({ ...filters, concurrency: opt.id })}
            >
              <span>{t(opt.label)}</span>
              <span style={{ opacity: 0.75 }}>{count}</span>
            </button>
          )
        })}
      </div>

      <SectionHeader title={t('访问与规则')} />
      <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
        <button
          type='button'
          className={`fc-filter-pill ${!filters.restrictedOnly ? 'is-active' : ''}`}
          onClick={() => onChange({ ...filters, restrictedOnly: false })}
        >
          <span>{t('不限')}</span>
        </button>
        <button
          type='button'
          className={`fc-filter-pill ${filters.restrictedOnly ? 'is-active' : ''}`}
          onClick={() => onChange({ ...filters, restrictedOnly: !filters.restrictedOnly })}
        >
          <span>{t('设有限制')}</span>
          <span style={{ opacity: 0.75 }}>{counts.restrictedOnly}</span>
        </button>
      </div>
    </BottomSheet>
  )
}
