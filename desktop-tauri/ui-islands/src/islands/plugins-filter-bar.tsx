import * as React from 'react'
import {
  Button, SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Toggle,
} from '@ui'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import { t } from '../i18n'
import type {
  Agent2ApiTierFilter, MagpieTierFilter, ProviderCounts, ProviderEcosystemFilter, ProviderFilterState,
} from './plugins-rows'

export type OverviewTypeFilter = 'all' | 'providers' | 'scheduled' | 'local-collectors'

function installStatusLabel(value: PluginStatusFilter): string {
  switch (value) {
    case 'all': return t('全部状态')
    case 'installed': return t('已安装')
    case 'missing': return t('未安装')
    case 'updatable': return t('可更新')
  }
}

export const PluginOverviewFilterBar = React.memo(function PluginOverviewFilterBar({
  value,
  providerCount,
  scheduledCount,
  collectorCount,
  collectorLabel,
  onChange,
}: {
  value: OverviewTypeFilter
  providerCount: number
  scheduledCount: number
  collectorCount: number
  collectorLabel?: string
  onChange: (next: OverviewTypeFilter) => void
}) {
  const total = providerCount + scheduledCount + collectorCount
  return (
    <div className='plugins-filter-bar'>
      <SegmentedControl<OverviewTypeFilter>
        aria-label={t('按插件类型筛选')}
        className='max-w-full flex-wrap'
        value={value}
        onValueChange={onChange}
        options={[
          { value: 'all', label: t('全部类型'), count: total },
          { value: 'providers', label: t('提供商'), count: providerCount },
          { value: 'scheduled', label: t('定时任务'), count: scheduledCount },
          { value: 'local-collectors', label: collectorLabel || t('本机采集'), count: collectorCount },
        ]}
      />
    </div>
  )
})

export const PluginProvidersFilterBar = React.memo(function PluginProvidersFilterBar({
  filters,
  counts,
  scriptsAvailable,
  showCustomSources,
  onChange,
  onManageCustomSources,
}: {
  filters: ProviderFilterState
  counts: ProviderCounts
  scriptsAvailable: boolean
  showCustomSources: boolean
  onChange: (patch: Partial<ProviderFilterState>) => void
  onManageCustomSources: () => void
}) {
  const ecoOptions: Array<{ value: ProviderEcosystemFilter; label: string; count: number }> = [
    { value: 'all', label: t('全部来源'), count: counts.total },
    { value: 'agent2api', label: 'Agent2API', count: counts.agent2apiTotal },
    ...(scriptsAvailable ? [{ value: 'magpie' as const, label: 'Magpie', count: counts.magpieTotal }] : []),
    ...(showCustomSources ? [{ value: 'custom' as const, label: t('自定义源'), count: counts.customTotal }] : []),
  ]

  return (
    <div className='plugins-filter-bar'>
      <SegmentedControl<ProviderEcosystemFilter>
        aria-label={t('按生态来源筛选')}
        className='max-w-full flex-wrap'
        value={filters.ecosystem}
        onValueChange={next => onChange({
          ecosystem: next,
          agent2apiTier: 'all',
          magpieTier: 'all',
        })}
        options={ecoOptions}
      />

      {filters.ecosystem === 'agent2api' ? (
        <>
          <span className='plugins-filter-divider' aria-hidden='true' />
          <SegmentedControl<Agent2ApiTierFilter>
            aria-label={t('Agent2API 来源分级')}
            value={filters.agent2apiTier}
            onValueChange={next => onChange({ agent2apiTier: next })}
            options={[
              { value: 'all', label: t('全部'), count: counts.agent2apiTotal },
              { value: 'official', label: t('官方'), count: counts.agent2apiOfficial },
              { value: 'community', label: t('社区'), count: counts.agent2apiCommunity },
            ]}
          />
        </>
      ) : filters.ecosystem === 'magpie' ? (
        <>
          <span className='plugins-filter-divider' aria-hidden='true' />
          <SegmentedControl<MagpieTierFilter>
            aria-label={t('Magpie 来源分级')}
            value={filters.magpieTier}
            onValueChange={next => onChange({ magpieTier: next })}
            options={[
              { value: 'all', label: t('全部'), count: counts.magpieTotal },
              { value: 'official', label: t('官方'), count: counts.magpieOfficial },
              { value: 'recommended', label: t('推荐'), count: counts.magpieRecommended },
              { value: 'community', label: t('社区'), count: counts.magpieCommunity },
            ]}
          />
        </>
      ) : filters.ecosystem === 'all' ? (
        <Toggle
          variant='outline'
          size='sm'
          pressed={filters.onlyTrusted}
          onPressedChange={pressed => onChange({ onlyTrusted: pressed })}
        >
          {t('仅官方与推荐')}
        </Toggle>
      ) : (
        <Button variant='outline' size='xs' onClick={onManageCustomSources}>
          {t('管理自定义源')}
        </Button>
      )}

      <div className='ml-auto flex items-center gap-2'>
        <Select
          value={filters.installStatus}
          onValueChange={next => { if (next) onChange({ installStatus: next as PluginStatusFilter }) }}
        >
          <SelectTrigger className='h-[28px] w-[104px] px-2 text-xs' aria-label={t('安装状态')}>
            <SelectValue>{installStatusLabel(filters.installStatus)}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value='all'>{t('全部状态')}</SelectItem>
            <SelectItem value='installed'>{t('已安装')}</SelectItem>
            <SelectItem value='missing'>{t('未安装')}</SelectItem>
            <SelectItem value='updatable'>{t('可更新')}</SelectItem>
          </SelectContent>
        </Select>
      </div>
    </div>
  )
})

export const PluginStatusFilterBar = React.memo(function PluginStatusFilterBar({
  ariaLabel,
  status,
  totalCount,
  installedCount,
  storeUninstalledCount,
  updatableCount,
  onStatusChange,
}: {
  ariaLabel: string
  status: PluginStatusFilter
  totalCount: number
  installedCount: number
  storeUninstalledCount: number
  updatableCount: number
  onStatusChange: (next: PluginStatusFilter) => void
}) {
  return (
    <div className='plugins-filter-bar'>
      <SegmentedControl<PluginStatusFilter>
        aria-label={ariaLabel}
        className='max-w-full flex-wrap'
        value={status}
        onValueChange={onStatusChange}
        options={[
          { value: 'all', label: t('全部'), count: totalCount },
          { value: 'installed', label: t('已安装'), count: installedCount },
          { value: 'missing', label: t('未安装'), count: storeUninstalledCount },
          { value: 'updatable', label: t('可更新'), count: updatableCount },
        ]}
      />
    </div>
  )
})
