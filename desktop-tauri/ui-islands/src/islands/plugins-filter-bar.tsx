import * as React from 'react'
import {
  Button, SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Toggle,
} from '@ui'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import type { PluginSourceBucket } from '../../../ui-shared/plugins-store'
import { t } from '../i18n'
import type { CollectorScope } from './plugins-rail'
import type {
  Agent2ApiTierFilter, MagpieTierFilter, ProviderCounts, ProviderEcosystemFilter, ProviderFilterState,
} from './plugins-rows'

export type OverviewTypeFilter = 'all' | 'providers' | 'scheduled' | 'collectors'
export type OverviewDeviceFilter = 'all' | 'server' | 'client'

function installStatusLabel(value: PluginStatusFilter): string {
  switch (value) {
    case 'all': return t('全部状态')
    case 'installed': return t('已安装')
    case 'missing': return t('未安装')
    case 'updatable': return t('可更新')
  }
}

function deviceFilterLabel(value: OverviewDeviceFilter, remoteServerName: string): string {
  switch (value) {
    case 'all': return t('全部设备')
    case 'server': return remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')
    case 'client': return t('当前电脑')
  }
}

export const PluginOverviewFilterBar = React.memo(function PluginOverviewFilterBar({
  value,
  providerCount,
  scheduledCount,
  collectorCount,
  remoteMode = false,
  remoteServerName = '',
  device = 'all',
  onChange,
  onDeviceChange,
}: {
  value: OverviewTypeFilter
  providerCount: number
  scheduledCount: number
  collectorCount: number
  remoteMode?: boolean
  remoteServerName?: string
  device?: OverviewDeviceFilter
  onChange: (next: OverviewTypeFilter) => void
  onDeviceChange?: (next: OverviewDeviceFilter) => void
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
          { value: 'all', label: t('全部'), count: total },
          { value: 'providers', label: t('提供商'), count: providerCount },
          { value: 'scheduled', label: t('定时任务'), count: scheduledCount },
          { value: 'collectors', label: t('用量采集'), count: collectorCount },
        ]}
      />

      {remoteMode && onDeviceChange ? (
        <div className='ml-auto flex items-center gap-2'>
          <Select
            value={device}
            onValueChange={next => { if (next) onDeviceChange(next as OverviewDeviceFilter) }}
          >
            <SelectTrigger className='h-[28px] w-[132px] px-2 text-xs' aria-label={t('运行设备筛选')}>
              <SelectValue>{deviceFilterLabel(device, remoteServerName)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='all'>{t('全部设备')}</SelectItem>
              <SelectItem value='client'>{t('当前电脑')}</SelectItem>
              <SelectItem value='server'>
                {remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')}
              </SelectItem>
            </SelectContent>
          </Select>
        </div>
      ) : null}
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
              { value: 'community', label: t('Agent2API 社区'), count: counts.agent2apiCommunity },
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
              { value: 'official', label: t('Magpie 官方'), count: counts.magpieOfficial },
              { value: 'recommended', label: t('Magpie 推荐'), count: counts.magpieRecommended },
              { value: 'community', label: t('Magpie 社区'), count: counts.magpieCommunity },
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

export type CategorySourceCounts = {
  total: number
  official: number
  community: number
  custom: number
  local: number
}

/**
 * 定时任务 / 用量采集统一筛选条（与提供商完全同构）：
 * - 左：来源分段（全部来源 | 官方 | 社区 [+ 自定义源 / 本地]），始终展示社区入口
 * - 右：可选设备切换（仅远端模式的用量采集显示）+ 安装状态下拉
 */
export const PluginCategoryFilterBar = React.memo(function PluginCategoryFilterBar({
  ariaLabel,
  source,
  sourceCounts,
  showCustomSources = false,
  status,
  remoteMode = false,
  remoteServerName = '',
  collectorScope,
  clientInstalledCount = 0,
  clientTotalCount = 0,
  serverInstalledCount = 0,
  serverTotalCount = 0,
  onSourceChange,
  onStatusChange,
  onCollectorScopeChange,
  onManageCustomSources,
}: {
  ariaLabel: string
  source: PluginSourceBucket
  sourceCounts: CategorySourceCounts
  showCustomSources?: boolean
  status: PluginStatusFilter
  remoteMode?: boolean
  remoteServerName?: string
  collectorScope?: CollectorScope
  clientInstalledCount?: number
  clientTotalCount?: number
  serverInstalledCount?: number
  serverTotalCount?: number
  onSourceChange: (next: PluginSourceBucket) => void
  onStatusChange: (next: PluginStatusFilter) => void
  onCollectorScopeChange?: (next: CollectorScope) => void
  onManageCustomSources?: () => void
}) {
  const sourceOptions: Array<{ value: PluginSourceBucket; label: string; count: number }> = [
    { value: 'all', label: t('全部来源'), count: sourceCounts.total },
    { value: 'official', label: t('官方'), count: sourceCounts.official },
    { value: 'community', label: t('Agent2API 社区'), count: sourceCounts.community },
    ...(showCustomSources || sourceCounts.custom > 0
      ? [{ value: 'custom' as const, label: t('自定义源'), count: sourceCounts.custom }]
      : []),
    ...(sourceCounts.local > 0
      ? [{ value: 'local' as const, label: t('本地'), count: sourceCounts.local }]
      : []),
  ]
  const serverLabel = remoteServerName || t('远程服务器')

  return (
    <div className='plugins-filter-bar'>
      <SegmentedControl<PluginSourceBucket>
        aria-label={ariaLabel}
        className='max-w-full flex-wrap'
        value={source}
        onValueChange={onSourceChange}
        options={sourceOptions}
      />

      {source === 'custom' && onManageCustomSources ? (
        <Button variant='outline' size='xs' onClick={onManageCustomSources}>
          {t('管理自定义源')}
        </Button>
      ) : null}

      <div className='ml-auto flex flex-wrap items-center gap-2'>
        {remoteMode && collectorScope && onCollectorScopeChange ? (
          <Select
            value={collectorScope}
            onValueChange={next => { if (next) onCollectorScopeChange(next as CollectorScope) }}
          >
            <SelectTrigger className='h-[28px] w-[132px] px-2 text-xs' aria-label={t('运行设备筛选')}>
              <SelectValue>{deviceFilterLabel(collectorScope, remoteServerName)}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value='client'>
                {`${t('当前电脑')} (${clientInstalledCount}/${clientTotalCount})`}
              </SelectItem>
              <SelectItem value='server'>
                {`${remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')} (${serverInstalledCount}/${serverTotalCount})`}
              </SelectItem>
            </SelectContent>
          </Select>
        ) : null}

        <Select
          value={status}
          onValueChange={next => { if (next) onStatusChange(next as PluginStatusFilter) }}
        >
          <SelectTrigger className='h-[28px] w-[104px] px-2 text-xs' aria-label={t('安装状态')}>
            <SelectValue>{installStatusLabel(status)}</SelectValue>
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
