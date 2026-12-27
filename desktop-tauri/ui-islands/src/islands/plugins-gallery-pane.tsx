import * as React from 'react'
import { Button, Card, Empty, EmptyDescription, EmptyTitle } from '@ui'
import { InstalledPluginCard, StorePluginCard } from './plugins-cards'
import { api, bridge } from './plugins-shared'
import { PluginFileInstallProgress, type PluginFileInstallModel } from './plugins-file-install'
import type { HostState, PluginOperation, PluginUpdate, PluginsPayload, StorePlugin } from './plugins-types'
import { t } from '../i18n'
import type { ScriptPluginsController } from '../../../ui-shared/plugins-scripts-controller'
import { PluginStreamFooter, type PluginStreamState } from '../../../ui-shared/plugins-stream-footer'
import {
  PLUGIN_GRID_CLASS,
  type PluginSourceBucket,
  type PluginViewMode,
  type ThirdPartyPrepareInput,
} from '../../../ui-shared/plugins-store'
import { PluginPageToolbar, type PluginSortKey } from './plugins-toolbar'
import { pluginRailSubtitle, pluginRailTitle, type CollectorScope, type PluginRailKey } from './plugins-rail'
import type { PluginBatchItem } from '../../../ui-shared/plugins-batch-items'
import type { PluginBatchModel } from '../../../ui-shared/plugins-batch-runner'
import { PluginBatchProgress, PluginBatchToolbar } from '../../../ui-shared/plugins-batch-view'
import { PluginMissingBanner } from '../../../ui-shared/plugins-missing'
import { PluginCatalogStatus } from '../../../ui-shared/plugins-catalog-status'
import { ScriptCatalogStatus } from '../../../ui-shared/plugins-script-catalog'
import { ScriptOperationCard } from '../../../ui-shared/plugins-script-progress'
import { summarizeNetworkError } from '../../../ui-shared/updates'
import type { ProviderCounts, ProviderFilterState, UnifiedPluginRow } from './plugins-rows'
import type { PluginStatusFilter } from '../../../ui-shared/plugins-filters'
import { TaskPluginsSection } from '../../../ui-shared/task-plugins-section'
import type { PluginsTaskData } from './plugins-scheduled-pane'
import {
  LocalCollectorsSection,
  type CollectorSourceSlice,
  type PluginsCollectorData,
} from './plugins-collectors-pane'
import { PluginErrorBanner, type PluginErrorBannerState } from '../../../ui-shared/plugins-error-banner'
import type { PluginNotes } from './plugins-notes'
import { openExternal } from './update-shared'
import {
  PluginCategoryFilterBar,
  PluginOverviewFilterBar,
  PluginProvidersFilterBar,
  type OverviewDeviceFilter,
  type OverviewTypeFilter,
} from './plugins-filter-bar'

function GroupHeading({ title, count }: { title: string; count: number }) {
  return (
    <div className='plugins-section-head'>
      <h3 className='m-0 text-[13px] font-semibold leading-5 text-foreground'>{title}</h3>
      <span className='text-[11.5px] tabular-nums text-muted-foreground'>{t('{count} 个', { count })}</span>
    </div>
  )
}

export function PluginsGalleryPane({
  rail,
  remoteMode = false,
  remoteServerName = '',
  collectorScope,
  overviewDevice,
  payload,
  storeLoading = false,
  host,
  scripts,
  catalog,
  target,
  toolbarCount,
  search,
  deferredKeyword,
  deferredSearch,
  sortBy,
  viewMode,
  selecting,
  selected,
  locked,
  busy,
  active,
  hasAny,
  unpublishedCount,
  showCustomSources,
  overviewType,
  overviewProviderCount,
  overviewTaskCount,
  overviewCollectorCount,
  providerFilters,
  providerCounts,
  taskStatus,
  taskSource,
  collectorStatus,
  collectorSource,
  taskData,
  collectorData,
  clientCollectorData,
  matchingTasksCount,
  matchingCollectorsCount,
  effectiveTaskStatus,
  effectiveCollectorStatus,
  filteredRows,
  visibleRows,
  stream,
  unmatchedScriptOperation,
  scriptCtrl,
  batchItems,
  batchItemByKey,
  selectableVisibleKeys,
  pendingUpdatesCount,
  missingCount,
  missingAccounts,
  batch,
  fileInstall,
  topBanner,
  operationById,
  updatesById,
  taskCreateRequest,
  listRef,
  resolveIcon,
  scriptRequest,
  onSelectRail,
  onOverviewTypeChange,
  onOverviewDeviceChange,
  onCollectorScopeChange,
  onProviderFiltersChange,
  onResetProviderFilters,
  onManageCustomSources,
  onTaskStatusChange,
  onTaskSourceChange,
  onCollectorStatusChange,
  onCollectorSourceChange,
  onSearch,
  onSort,
  onViewMode,
  onToggleSelectMode,
  onChangeSelection,
  onToggleSelect,
  onConfirmBatch,
  onUpdateAll,
  onExitBatch,
  onTaskCreate,
  onOpenInstall,
  onOpenMissing,
  onRemoveMissingAccounts,
  removingMissingAccounts,
  onRefreshStore,
  onForceLoad,
  onCheck,
  onOpenSettings,
  onOpenDiagnostics,
  onEnablePack,
  onUpdatePack,
  onPackSettings,
  onPackAbout,
  onInstallStore,
  onOpenStoreDetails,
  onShowStoreNotes,
  onOpenNotes,
  onTaskNotify,
  onPrepareThirdParty,
  onPrepareClientThirdParty,
  onOpenScheduledPage,
  onScrollToTop,
}: {
  rail: PluginRailKey
  remoteMode?: boolean
  remoteServerName?: string
  collectorScope: CollectorScope
  overviewDevice: OverviewDeviceFilter
  payload: PluginsPayload | null
  storeLoading?: boolean
  host: HostState | undefined
  scripts: PluginsPayload['scripts']
  catalog: PluginsPayload['catalog'] | undefined
  target: string
  toolbarCount: number
  search: string
  deferredKeyword: string
  deferredSearch: string
  sortBy: PluginSortKey
  viewMode: PluginViewMode
  selecting: boolean
  selected: Set<string>
  locked: boolean
  busy: string
  active: boolean
  hasAny: boolean
  unpublishedCount: number
  showCustomSources: boolean
  overviewType: OverviewTypeFilter
  overviewProviderCount: number
  overviewTaskCount: number
  overviewCollectorCount: number
  providerFilters: ProviderFilterState
  providerCounts: ProviderCounts
  taskStatus: PluginStatusFilter
  taskSource: PluginSourceBucket
  collectorStatus: PluginStatusFilter
  collectorSource: PluginSourceBucket
  taskData: PluginsTaskData
  collectorData: PluginsCollectorData
  clientCollectorData: PluginsCollectorData
  matchingTasksCount: number
  matchingCollectorsCount: number
  effectiveTaskStatus: PluginStatusFilter
  effectiveCollectorStatus: PluginStatusFilter
  filteredRows: UnifiedPluginRow[]
  visibleRows: UnifiedPluginRow[]
  stream: PluginStreamState
  unmatchedScriptOperation: boolean
  scriptCtrl: ScriptPluginsController
  batchItems: PluginBatchItem[]
  batchItemByKey: Map<string, PluginBatchItem>
  selectableVisibleKeys: string[]
  pendingUpdatesCount: number
  missingCount: number
  missingAccounts: number
  batch: PluginBatchModel
  fileInstall: PluginFileInstallModel
  topBanner: PluginErrorBannerState | null
  operationById: Map<string, PluginOperation>
  updatesById: Map<string, PluginUpdate>
  taskCreateRequest: number
  listRef: React.RefObject<HTMLDivElement | null>
  resolveIcon: (path: string) => string
  scriptRequest: (path: string, body: Record<string, unknown>) => Promise<unknown>
  onSelectRail: (next: PluginRailKey) => void
  onOverviewTypeChange: (next: OverviewTypeFilter) => void
  onOverviewDeviceChange: (next: OverviewDeviceFilter) => void
  onCollectorScopeChange: (next: CollectorScope) => void
  onProviderFiltersChange: (patch: Partial<ProviderFilterState>) => void
  onResetProviderFilters: () => void
  onManageCustomSources: () => void
  onTaskStatusChange: (next: PluginStatusFilter) => void
  onTaskSourceChange: (next: PluginSourceBucket) => void
  onCollectorStatusChange: (next: PluginStatusFilter) => void
  onCollectorSourceChange: (next: PluginSourceBucket) => void
  onSearch: (value: string) => void
  onSort: (value: PluginSortKey) => void
  onViewMode: (value: PluginViewMode) => void
  onToggleSelectMode: () => void
  onChangeSelection: (keys: string[], checked: boolean) => void
  onToggleSelect: (key: string, checked: boolean) => void
  onConfirmBatch: (action: 'install' | 'update' | 'uninstall' | 'enable' | 'disable') => void
  onUpdateAll: () => void
  onExitBatch: () => void
  onTaskCreate: () => void
  onOpenInstall: () => void
  onOpenMissing: () => void
  onRemoveMissingAccounts: () => void
  removingMissingAccounts: boolean
  onRefreshStore: () => void
  onForceLoad: () => Promise<void>
  onCheck: () => void
  onOpenSettings: () => void
  onOpenDiagnostics: () => void
  onEnablePack: (id: string, enabled: boolean) => void
  onUpdatePack: (id: string) => void
  onPackSettings: (id: string) => void
  onPackAbout: (id: string) => void
  onInstallStore: (item: StorePlugin) => void
  onOpenStoreDetails: (item: StorePlugin) => void
  onShowStoreNotes: (item: StorePlugin) => void
  onOpenNotes: (notes: PluginNotes) => void
  onTaskNotify: (message: string, kind?: 'ok' | 'err') => void
  onPrepareThirdParty: (input: ThirdPartyPrepareInput) => void
  onPrepareClientThirdParty: (input: ThirdPartyPrepareInput) => void
  onOpenScheduledPage: (pluginId?: string) => void
  onScrollToTop: () => void
}) {
  const isOverviewRail = rail === 'installed' || rail === 'updatable'
  const isErrorRail = rail === 'error'
  const isProvidersRail = rail === 'providers'
  const isScheduledRail = rail === 'scheduled'
  const isCollectorRail = rail === 'collectors'
  const checking = busy === 'check' || catalog?.checking === true

  const includeServerInOverview = !remoteMode || overviewDevice !== 'client'
  const includeClientInOverview = remoteMode && overviewDevice !== 'server'

  const showProvidersSection = isProvidersRail || isErrorRail
    || (isOverviewRail && includeServerInOverview && (overviewType === 'all' || overviewType === 'providers'))
  const showTasksSection = isScheduledRail
    || (isOverviewRail && includeServerInOverview && (overviewType === 'all' || overviewType === 'scheduled'))
  const showCollectorsSection = isCollectorRail || isErrorRail
    || (isOverviewRail && (overviewType === 'all' || overviewType === 'collectors'))
  const isGroupedOverview = isOverviewRail && overviewType === 'all'

  const visibleProvidersCount = showProvidersSection ? filteredRows.length : 0
  const visibleTasksCount = showTasksSection ? matchingTasksCount : 0
  const groupedTotalCount = visibleProvidersCount + visibleTasksCount + matchingCollectorsCount
  const errorTotalCount = filteredRows.length + matchingCollectorsCount

  const hasProviderFilters = providerFilters.ecosystem !== 'all'
    || providerFilters.agent2apiTier !== 'all'
    || providerFilters.magpieTier !== 'all'
    || providerFilters.onlyTrusted
    || providerFilters.installStatus !== 'all'

  const showCommunityCatalogStatus = isProvidersRail
    && (providerFilters.ecosystem === 'all' || providerFilters.ecosystem === 'agent2api')
    && Boolean(catalog?.error)
  const showScriptCatalogStatus = Boolean(
    isProvidersRail && scripts?.catalog && (
      providerFilters.ecosystem === 'magpie'
      || (providerFilters.ecosystem === 'all' && (scripts.catalog.refreshing || scripts.catalog.marketError || scripts.catalog.githubError))
    )
  )

  const showUnifiedOverviewEmpty = isGroupedOverview && payload !== null && groupedTotalCount === 0 && !unmatchedScriptOperation
  const showErrorEmpty = isErrorRail && payload !== null && errorTotalCount === 0 && !unmatchedScriptOperation
  const showStandaloneProviderEmpty = (isProvidersRail || (isOverviewRail && overviewType === 'providers'))
    && payload !== null && visibleProvidersCount === 0 && !unmatchedScriptOperation && !(isProvidersRail && storeLoading)

  const serverCollectorSlice = React.useMemo<CollectorSourceSlice>(() => ({
    scope: 'server',
    apiBase: '/api/local-collectors',
    payload: collectorData.payload,
    onRefresh: async () => {
      await collectorData.refresh()
      void window.wbAgentPanel?.refreshLocalDirect?.()
    },
    onPrepareThirdParty,
    onOpenLocalDirect: () => {
      bridge().wbApp?.showPage?.('agent')
      window.wbAgentPanel?.openLocalDirect?.('server')
    },
  }), [collectorData, onPrepareThirdParty])

  const clientCollectorSlice = React.useMemo<CollectorSourceSlice>(() => ({
    scope: 'client',
    apiBase: '/api/client-collectors',
    payload: clientCollectorData.payload,
    onRefresh: async () => {
      await clientCollectorData.refresh()
      void window.wbAgentPanel?.refreshLocalDirect?.()
    },
    onPrepareThirdParty: onPrepareClientThirdParty,
    onOpenLocalDirect: () => {
      bridge().wbApp?.showPage?.('agent')
      window.wbAgentPanel?.openLocalDirect?.('client')
    },
  }), [clientCollectorData, onPrepareClientThirdParty])

  const activeCollectorSlices = React.useMemo<CollectorSourceSlice[]>(() => {
    if (isCollectorRail) {
      return [remoteMode && collectorScope === 'client' ? clientCollectorSlice : serverCollectorSlice]
    }
    if (isErrorRail) {
      return remoteMode ? [clientCollectorSlice, serverCollectorSlice] : [serverCollectorSlice]
    }
    const list: CollectorSourceSlice[] = []
    if (includeClientInOverview) list.push(clientCollectorSlice)
    if (includeServerInOverview) list.push(serverCollectorSlice)
    return list
  }, [
    isCollectorRail, isErrorRail, remoteMode, collectorScope,
    includeClientInOverview, includeServerInOverview,
    clientCollectorSlice, serverCollectorSlice,
  ])

  const activeCollectorDataForFilter = remoteMode && collectorScope === 'client'
    ? clientCollectorData
    : collectorData

  const handleOpenCollectorSync = React.useCallback(() => {
    bridge().wbApp?.showPage?.('agent')
    window.wbAgentPanel?.openLocalDirect?.(remoteMode && collectorScope === 'client' ? 'client' : 'server')
  }, [remoteMode, collectorScope])

  const renderRow = (row: UnifiedPluginRow) => {
    const selectionDisabled = locked || batchItemByKey.get(row.selectionKey)?.active === true
    const rowSelected = selected.has(row.selectionKey)
    if (row.kind === 'native-installed') {
      const pack = row.pack
      const operation = operationById.get(pack.id)
      return <InstalledPluginCard key={row.key} viewMode={viewMode} emphasizeUpdated={sortBy === 'updated'} pack={pack} store={row.store}
        host={host || null} update={updatesById.get(pack.id)} operation={operation} disabled={locked || operation?.active === true}
        checking={checking} selecting={selecting} selected={rowSelected} selectionDisabled={selectionDisabled}
        selectionKey={row.selectionKey} onToggleSelect={onToggleSelect} resolveIcon={resolveIcon}
        onEnabled={onEnablePack} onUpdate={onUpdatePack} onCheck={onCheck} onSettings={onPackSettings} onDetails={onPackAbout} />
    }
    if (row.kind === 'native-store') {
      const item = row.item
      const operation = operationById.get(item.id)
      return <StorePluginCard key={row.key} viewMode={viewMode} emphasizeUpdated={sortBy === 'updated'} item={item} target={target}
        operation={operation} disabled={locked}
        selecting={selecting} selected={rowSelected} selectionDisabled={selectionDisabled}
        selectionKey={row.selectionKey} onToggleSelect={onToggleSelect} resolveIcon={resolveIcon}
        onInstall={onInstallStore} onDetails={onOpenStoreDetails} onNotes={onShowStoreNotes} />
    }
    if (row.kind === 'script-installed') {
      return scriptCtrl.renderInstalled(row.pack, {
        viewMode,
        compactSource: false,
        selecting,
        selected: rowSelected,
        selectionDisabled,
        selectionKey: row.selectionKey,
        onToggleSelect,
      })
    }
    return scriptCtrl.renderRecommended(row.item, {
      viewMode,
      compactSource: false,
      selecting,
      selected: rowSelected,
      selectionDisabled,
      selectionKey: row.selectionKey,
      onToggleSelect,
    })
  }

  return (
    <div className='plugins-main-pane'>
      <div className='plugins-fixed-area'>
        <PluginPageToolbar
          title={pluginRailTitle(rail)}
          count={toolbarCount}
          subtitle={pluginRailSubtitle(rail, remoteMode, remoteServerName, collectorScope)}
          search={search}
          sort={sortBy}
          viewMode={viewMode}
          selecting={selecting}
          locked={locked}
          checking={checking}
          scheduledMode={isScheduledRail}
          collectorMode={isCollectorRail}
          showProviderTools={showProvidersSection || showTasksSection || showCollectorsSection}
          updateCount={pendingUpdatesCount}
          updateDisabled={locked || active || scripts?.operation.active === true}
          onSearch={onSearch}
          onSort={onSort}
          onViewMode={onViewMode}
          onSelect={onToggleSelectMode}
          onUpdateAll={onUpdateAll}
          onTaskCreate={onTaskCreate}
          onOpenCollectorSync={handleOpenCollectorSync}
          onInstall={onOpenInstall}
          onMissing={onOpenMissing}
          onRefresh={onRefreshStore}
          onCheck={onCheck}
          onSettings={onOpenSettings}
          onDiagnostics={onOpenDiagnostics}
        />
        {topBanner ? <PluginErrorBanner {...topBanner} t={t} /> : null}
        {showProvidersSection && missingCount > 0 ? (
          <PluginMissingBanner
            count={missingCount}
            accounts={missingAccounts}
            onOpen={onOpenMissing}
            onRemoveAccounts={onRemoveMissingAccounts}
            removingAccounts={removingMissingAccounts}
            removeDisabled={locked}
            t={t}
          />
        ) : null}

        {isOverviewRail ? (
          <PluginOverviewFilterBar
            value={overviewType}
            providerCount={overviewProviderCount}
            scheduledCount={overviewTaskCount}
            collectorCount={overviewCollectorCount}
            remoteMode={remoteMode}
            remoteServerName={remoteServerName}
            device={overviewDevice}
            onChange={onOverviewTypeChange}
            onDeviceChange={onOverviewDeviceChange}
          />
        ) : null}

        {isProvidersRail ? (
          <PluginProvidersFilterBar
            filters={providerFilters}
            counts={providerCounts}
            scriptsAvailable={Boolean(scripts)}
            showCustomSources={showCustomSources}
            onChange={onProviderFiltersChange}
            onManageCustomSources={onManageCustomSources}
          />
        ) : null}

        {isScheduledRail ? (
          <PluginCategoryFilterBar
            ariaLabel={t('任务插件来源筛选')}
            source={taskSource}
            sourceCounts={taskData.sourceCounts}
            showCustomSources={showCustomSources}
            status={taskStatus}
            onSourceChange={onTaskSourceChange}
            onStatusChange={onTaskStatusChange}
            onManageCustomSources={onManageCustomSources}
          />
        ) : null}

        {isCollectorRail ? (
          <PluginCategoryFilterBar
            ariaLabel={t('用量采集插件来源筛选')}
            source={collectorSource}
            sourceCounts={activeCollectorDataForFilter.sourceCounts}
            showCustomSources={showCustomSources}
            status={collectorStatus}
            remoteMode={remoteMode}
            remoteServerName={remoteServerName}
            collectorScope={collectorScope}
            clientInstalledCount={clientCollectorData.installedCount}
            clientTotalCount={clientCollectorData.totalCount}
            serverInstalledCount={collectorData.installedCount}
            serverTotalCount={collectorData.totalCount}
            onSourceChange={onCollectorSourceChange}
            onStatusChange={onCollectorStatusChange}
            onCollectorScopeChange={onCollectorScopeChange}
            onManageCustomSources={onManageCustomSources}
          />
        ) : null}

        {(showProvidersSection || showTasksSection || showCollectorsSection) && selecting ? (
          <PluginBatchToolbar
            items={batchItems}
            visibleKeys={selectableVisibleKeys}
            selected={selected}
            disabled={locked}
            onSelection={onChangeSelection}
            onAction={onConfirmBatch}
            onExit={onExitBatch}
            t={t}
          />
        ) : null}
        {batch.backgroundVisible ? <PluginBatchProgress model={batch} t={t} /> : null}
        {fileInstall.backgroundVisible ? <PluginFileInstallProgress model={fileInstall} t={t} /> : null}
      </div>

      <div ref={listRef} className='plugins-scroll-list'>
        {showCommunityCatalogStatus ? (
          <PluginCatalogStatus
            catalog={catalog}
            refreshing={busy === 'refresh' || busy === 'check' || catalog?.checking === true}
            disabled={locked}
            onRetry={onRefreshStore}
            t={t}
          />
        ) : null}
        {showScriptCatalogStatus && scripts?.catalog ? (
          <ScriptCatalogStatus
            catalog={scripts.catalog}
            request={scriptRequest}
            refresh={onForceLoad}
            disabled={locked}
            t={t}
          />
        ) : null}

        {!payload && showProvidersSection ? (
          <Card className='shrink-0'><Empty>
            <EmptyTitle>{t('正在读取插件列表…')}</EmptyTitle>
          </Empty></Card>
        ) : null}

        {isProvidersRail && payload && storeLoading && filteredRows.length === 0 ? (
          <Card className='shrink-0'><Empty>
            <EmptyTitle>{t('正在读取插件列表…')}</EmptyTitle>
          </Empty></Card>
        ) : null}

        {showUnifiedOverviewEmpty || showErrorEmpty ? (
          <Card className='shrink-0'><Empty>
            <EmptyTitle>
              {rail === 'updatable' && !deferredKeyword ? t('所有已安装插件均为最新版本')
                : rail === 'installed' && !deferredKeyword ? t('还没有安装任何插件')
                  : rail === 'error' && !deferredKeyword ? t('当前没有启动异常的插件')
                    : t('没有符合筛选条件的插件')}
            </EmptyTitle>
            {rail === 'updatable' && !deferredKeyword ? null : (
              <EmptyDescription>
                {rail === 'installed' && !deferredKeyword
                  ? t('可以从左侧「提供商」「定时任务」「用量采集」挑选并安装需要的插件。')
                  : t('试试更换搜索词，或切换到其他插件分类查看。')}
              </EmptyDescription>
            )}
            {search.trim() ? (
              <Button variant='outline' size='sm' className='mt-2' onClick={() => onSearch('')}>{t('清除筛选')}</Button>
            ) : rail === 'updatable' ? (
              <div className='mt-2 flex flex-wrap items-center justify-center gap-2'>
                <Button size='sm' disabled={locked || checking} onClick={onCheck}>
                  {checking ? t('检查中…') : t('检查更新')}
                </Button>
                {hasAny ? (
                  <Button variant='outline' size='sm' onClick={() => onSelectRail('providers')}>{t('浏览提供商插件')}</Button>
                ) : null}
              </div>
            ) : hasAny ? (
              <Button variant='outline' size='sm' className='mt-2' onClick={() => onSelectRail('providers')}>{t('浏览提供商插件')}</Button>
            ) : null}
          </Empty></Card>
        ) : null}

        {showStandaloneProviderEmpty ? (
          <Card className='shrink-0'><Empty>
            <EmptyTitle>
              {!hasAny && catalog?.checking ? t('正在读取插件列表…')
                : rail === 'updatable' && !deferredKeyword ? t('所有已安装插件均为最新版本')
                  : rail === 'installed' && !deferredKeyword ? t('还没有安装提供商插件')
                    : hasAny ? t('没有符合筛选条件的插件') : t('暂无可安装的插件')}
            </EmptyTitle>
            {rail === 'updatable' && !deferredKeyword && (hasAny || !catalog?.error) ? null : (
              <EmptyDescription>
                {rail === 'installed' && !deferredKeyword && hasAny
                  ? t('可以从左侧「提供商」挑选并安装需要的插件。')
                  : hasAny ? t('试试更换搜索词，或放宽来源与状态筛选条件。')
                    : summarizeNetworkError(catalog?.reason, t).summary || (unpublishedCount > 0
                      ? t('插件发布后会显示在这里。')
                      : t('可以点击「刷新」读取插件仓库，或从本地 zip 安装插件。'))}
              </EmptyDescription>
            )}
            {search.trim() || (isProvidersRail && hasProviderFilters) ? (
              <Button
                variant='outline'
                size='sm'
                className='mt-2'
                onClick={() => {
                  onSearch('')
                  if (isProvidersRail) onResetProviderFilters()
                }}
              >
                {t('清除筛选')}
              </Button>
            ) : rail === 'updatable' ? (
              <div className='mt-2 flex flex-wrap items-center justify-center gap-2'>
                <Button size='sm' disabled={locked || checking} onClick={onCheck}>
                  {checking ? t('检查中…') : t('检查更新')}
                </Button>
                {hasAny ? (
                  <Button variant='outline' size='sm' onClick={() => onSelectRail('providers')}>{t('浏览提供商插件')}</Button>
                ) : null}
              </div>
            ) : !isProvidersRail && hasAny ? (
              <Button variant='outline' size='sm' className='mt-2' onClick={() => onSelectRail('providers')}>{t('浏览提供商插件')}</Button>
            ) : !hasAny && catalog?.error ? (
              <Button variant='outline' size='sm' className='mt-2' disabled={locked || catalog.checking}
                onClick={onRefreshStore}>{t('刷新重试')}</Button>
            ) : null}
          </Empty></Card>
        ) : null}

        {showProvidersSection && payload && (filteredRows.length > 0 || unmatchedScriptOperation) ? (
          <section className='@container/plugin-gallery min-w-0 shrink-0' aria-label={t('提供商插件')}>
            {isGroupedOverview || (isErrorRail && matchingCollectorsCount > 0) ? (
              <GroupHeading title={t('提供商')} count={filteredRows.length} />
            ) : null}
            {viewMode === 'cards' ? (
              <div className={PLUGIN_GRID_CLASS}>
                {unmatchedScriptOperation ? <ScriptOperationCard operation={scriptCtrl.operation} t={t} /> : null}
                {visibleRows.map(renderRow)}
              </div>
            ) : (
              <>
                {unmatchedScriptOperation ? <div className='mb-3'><ScriptOperationCard operation={scriptCtrl.operation} t={t} /></div> : null}
                <div className='plugins-list-stack'>
                  {visibleRows.map(renderRow)}
                </div>
              </>
            )}
            <PluginStreamFooter
              stream={stream}
              scrollRef={listRef}
              onScrollTop={onScrollToTop}
              t={t}
            />
            {isProvidersRail && storeLoading ? (
              <p className='m-0 mt-3 text-center text-[12px] text-muted-foreground'>{t('正在加载…')}</p>
            ) : null}
          </section>
        ) : null}

        {isScheduledRail && !taskData.loaded && !taskData.payload ? (
          <Card className='shrink-0'><Empty>
            <EmptyTitle>{t('正在读取插件列表…')}</EmptyTitle>
          </Empty></Card>
        ) : null}

        <TaskPluginsSection
          payload={taskData.payload}
          status={effectiveTaskStatus}
          query={deferredSearch}
          sourceFilter={isScheduledRail ? taskSource : 'all'}
          viewMode={viewMode}
          sortBy={sortBy}
          request={api}
          refresh={taskData.refresh}
          jobCounts={taskData.jobCounts}
          embedded
          hideContent={!showTasksSection || (!taskData.loaded && !taskData.payload)}
          hideEmpty={isGroupedOverview}
          sectionHeader={isGroupedOverview ? <GroupHeading title={t('定时任务')} count={matchingTasksCount} /> : undefined}
          scrollRef={listRef}
          createRequest={taskCreateRequest}
          selecting={selecting}
          selected={selected}
          selectionDisabled={locked}
          onToggleSelect={onToggleSelect}
          onInstallPlugin={onOpenInstall}
          onPrepareThirdParty={onPrepareThirdParty}
          onOpenNotes={onOpenNotes}
          onOpenExternal={openExternal}
          t={t}
          notify={onTaskNotify}
          onOpenScheduledPage={onOpenScheduledPage}
          onOpenAppUpdate={() => bridge().wbApp?.showPage?.('settings', { checkUpdate: true })}
        />

        {showCollectorsSection ? (
          <LocalCollectorsSection
            slices={activeCollectorSlices}
            query={deferredSearch}
            status={effectiveCollectorStatus}
            sourceFilter={isCollectorRail ? collectorSource : 'all'}
            viewMode={viewMode}
            sortBy={sortBy}
            onlyErrored={isErrorRail}
            hideEmpty={isGroupedOverview || isErrorRail}
            showScopeTag={remoteMode && !isCollectorRail && overviewDevice === 'all'}
            remoteMode={remoteMode}
            remoteServerName={remoteServerName}
            sectionHeader={isGroupedOverview || (isErrorRail && filteredRows.length > 0)
              ? <GroupHeading title={t('用量采集')} count={matchingCollectorsCount} />
              : undefined}
            locked={locked}
            selecting={selecting}
            selected={selected}
            selectionDisabled={locked}
            onToggleSelect={onToggleSelect}
            resolveIcon={resolveIcon}
            onFileInstall={onOpenInstall}
            onOpenNotes={onOpenNotes}
          />
        ) : null}

        {showProvidersSection ? (
          <p className='m-0 shrink-0 text-[11.5px] leading-relaxed text-muted-foreground'>
            {t('插件独立安装与更新。卸载后账号数据仍会保留；脚本插件共用一个按需下载的运行时。')}
          </p>
        ) : null}
      </div>
    </div>
  )
}
