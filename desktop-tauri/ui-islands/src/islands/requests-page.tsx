import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { createRoot } from 'react-dom/client'
import {
  Alert, Badge, Button, SegmentedControl, Toggle,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Card, CardHeader, CardContent, Empty,
} from '@ui'
import {
  TableFooter,
  writePageSize,
  type PageSizeChoice,
} from './table-shell'
import { t } from '../i18n'
import { readCustomRange, saveCustomRange, validCustomRange } from '../../../ui-shared/date-range'
import {
  ALL_CLIENTS,
  UNKNOWN_CLIENT,
  AdvancedFiltersPopover,
  LogDateFilters,
  clientFilterValue,
  type LogDates,
  type LogDrilldown,
  type ProviderOption,
  type SourceOption,
} from './requests/source-filters'
import { updateCachedDisplay } from './model-pricing'
import {
  RequestCell,
  headRow,
  isOk,
  isRunning,
  providerLabelOf,
  rowIdentity,
  uniqueRowKeys,
  type RequestEntry,
  type VisibleColumn,
} from './requests/request-cells'
import { RequestQuickFacets, type RequestSummary } from './requests/request-summary-bar'
import {
  ALL_ORIGIN_LABEL,
  ALL_STATUS_LABEL,
  ALL_STREAM_LABEL,
  CUSTOM_RANGE_KEY,
  DEFAULT_FILTERS,
  DEFAULT_RANGE,
  EVENT_LABEL,
  FILTER_OPTIONS_TTL_MS,
  ORIGIN_OPTIONS,
  PAGE_SIZES,
  RANGES,
  RANGE_OPTIONS,
  STATUS_OPTIONS,
  STREAM_OPTIONS,
  buildFilterParams,
  ensureRequestColumns,
  getVisibleRequestColumns,
  initialRequestPageSize,
  loadSavedFilters,
  numericSize,
  persistFilters,
  persistRange,
  readRange,
  shared,
  type Filters,
  type IntervalTask,
} from './requests/requests-page-state'
import { getStore as getAccountsStore, subscribe as subscribeAccounts } from './accounts-store'
import { phaseOf, phaseLabelOf, phaseElapsedText, phaseBadgeHtml, phaseElapsedLineHtml } from './requests/request-phase'
import { PageAutoRefresh, pageRefreshStore, usePageAutoRefresh } from './page-auto-refresh'
import { requestDirect } from './assistant-api'
import { subscribeScopedLiveRefresh, type ScopedRefreshController } from '../../../ui-shared/page-live-refresh'

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

const initialRange = readRange()
const current = {
  filters: { ...DEFAULT_FILTERS } as Filters,
  range: initialRange,
  runningOnly: false,
  dates: (initialRange === 'custom' ? readCustomRange(CUSTOM_RANGE_KEY) : null) as LogDates | null,
  offset: 0,
  size: initialRequestPageSize(),
}

let filtersRestored = false
let filtersTouched = false
let entriesValue: RequestEntry[] = []
let polling = false
let seq = 0
let filterOptionsAt = 0

type PanelHandle = {
  load(options?: LoadOptions): Promise<void>
  setFilterOptions(providers: ProviderOption[], models: string[], clients: SourceOption[], apiKeys: SourceOption[]): void
  openFiltered(query: LogDrilldown): void
  repaint(): void
}
let handle: PanelHandle | null = null

type LoadOptions = { silent?: boolean; resetPage?: boolean }

function readSavedFilters(): Filters {
  if (!shared().wbFilterMemory) return { ...DEFAULT_FILTERS }
  filtersRestored = true
  current.filters = loadSavedFilters()
  return { ...current.filters }
}

function filterParams(): URLSearchParams {
  return buildFilterParams(current.filters, current.range, current.runningOnly, current.dates)
}

function queryParams(): string {
  const params = filterParams()
  params.set('offset', String(current.offset))
  params.set('limit', String(current.size))
  params.set('view', 'list')
  params.set('summary', 'facets')
  return params.toString()
}

async function refreshFilterOptions(): Promise<void> {
  if (Date.now() - filterOptionsAt < FILTER_OPTIONS_TTL_MS) return
  filterOptionsAt = Date.now()
  try {
    const filters = await shared().workbuddyDesktop?.getStatsRequestFilters()
    const providers: ProviderOption[] = (Array.isArray(filters?.providers) ? filters.providers : [])
      .map(item => ({ value: String(item?.id || ''), label: t(String(item?.label || item?.id || '')) }))
      .filter(item => item.value)
    const models: string[] = (Array.isArray(filters?.models) ? filters.models : [])
      .map(name => String(name || ''))
      .filter(Boolean)
    handle?.setFilterOptions(providers, models, filters?.clients || [], filters?.apiKeys || [])
  } catch (error) {
    console.warn('读取请求日志筛选清单失败，筛选项退化为「全部」:', errorMessage(error))
  }
}

function applyAutoRefresh(task: IntervalTask | null): void {
  pageRefreshStore.apply('requestsAutoRefresh', task)
}

function visibleColumns(): VisibleColumn[] {
  return getVisibleRequestColumns()
}

type PanelData = {
  entries: RequestEntry[]; total: number; matched: number; running: number
  summary: RequestSummary | null
  requestLogEnabled: boolean
  loadedAt: number; loaded: boolean; error: string
}

const EMPTY_DATA: PanelData = {
  entries: [], total: 0, matched: 0, running: 0, summary: null, requestLogEnabled: true, loadedAt: 0, loaded: false, error: '',
}

function emptyText(data: PanelData): string {
  if (!data.loaded) return t('正在加载请求日志…')
  if (!data.total) {
    return data.requestLogEnabled
      ? t('暂无请求日志，网关还没有转发过请求')
      : t('当前已关闭请求日志明细记录，暂无历史请求记录')
  }
  return t('没有符合筛选条件的请求')
}

function RequestsPage() {
  const namesHidden = React.useSyncExternalStore(subscribeAccounts, () => getAccountsStore().namesHidden)
  const [data, setData] = React.useState<PanelData>(EMPTY_DATA)
  const [filters, setFilters] = React.useState<Filters>(() => readSavedFilters())
  const [range, setRange] = React.useState<string>(() => current.range)
  const [runningOnly, setRunningOnly] = React.useState(false)
  const [offset, setOffset] = React.useState(0)
  const [pageSize, setPageSize] = React.useState<number>(() => current.size)
  const auto = usePageAutoRefresh('requestsAutoRefresh')
  const [providerOptions, setProviderOptions] = React.useState<ProviderOption[]>([])
  const [modelOptions, setModelOptions] = React.useState<string[]>([])
  const [clientOptions, setClientOptions] = React.useState<SourceOption[]>([])
  const [apiKeyOptions, setApiKeyOptions] = React.useState<SourceOption[]>([])
  const [dates, setDates] = React.useState<LogDates | null>(() => current.dates)
  const [activeRowKey, setActiveRowKey] = React.useState('')
  const [, setColumnsVersion] = React.useState(0)

  const listRef = React.useRef<HTMLDivElement | null>(null)
  const pendingScrollRef = React.useRef<number | null>(null)
  const afterRedrawRef = React.useRef(false)
  const loadingRef = React.useRef(0)
  const loadedOnceRef = React.useRef(false)
  const liveRef = React.useRef<ScopedRefreshController | null>(null)
  const [liveNow, setLiveNow] = React.useState(0)

  const applyFilters = React.useCallback((patch: Partial<Filters>): Filters => {
    current.filters = { ...current.filters, ...patch }
    setFilters({ ...current.filters })
    return current.filters
  }, [])
  const applyRange = React.useCallback((next: string) => { current.range = next; setRange(next) }, [])
  const applyOffset = React.useCallback((next: number) => { current.offset = next; setOffset(next) }, [])
  const applyRunningOnly = React.useCallback((next: boolean) => { current.runningOnly = next; setRunningOnly(next) }, [])

  const restoreSavedFilters = React.useCallback((): void => {
    if (filtersRestored) return
    if (!shared().wbFilterMemory) return
    filtersRestored = true
    if (filtersTouched) return
    applyFilters(readSavedFilters())
  }, [applyFilters])

  const paint = React.useCallback((next: PanelData, entries: RequestEntry[] | null) => {
    shared().wbRequestHover?.beforeListRedraw?.()
    if (entries) entriesValue = entries
    afterRedrawRef.current = true
    setData(next)
  }, [])

  const paintError = React.useCallback((text: string) => {
    shared().wbRequestHover?.beforeListRedraw?.()
    afterRedrawRef.current = true
    setData(prev => ({ ...prev, error: text }))
  }, [])

  const loadPanel = React.useCallback(async (options: LoadOptions = {}): Promise<void> => {
    const { silent = false, resetPage = false } = options
    if (!loadedOnceRef.current && loadingRef.current > 0 && !resetPage) return
    if (resetPage) applyOffset(0)
    restoreSavedFilters()
    liveRef.current?.markLoaded()
    const token = ++seq
    loadingRef.current += 1
    try {
      const api = shared().workbuddyDesktop
      if (!api) throw new Error(t('后端桥不可用'))
      const result = await api.getStatsRequests(queryParams())
      if (token !== seq) return
      if (result?.currency || result?.exchangeRate) {
        updateCachedDisplay({ currency: result.currency, exchangeRate: result.exchangeRate })
      }
      const now = Date.now()
      const next: PanelData = {
        entries: Array.isArray(result?.entries) ? result.entries : [],
        total: Number(result?.total) || 0,
        matched: Number(result?.matched) || 0,
        running: Number(result?.running) || 0,
        summary: result?.summary ?? null,
        requestLogEnabled: result?.requestLogEnabled !== false,
        loadedAt: now,
        loaded: true,
        error: '',
      }
      loadedOnceRef.current = true
      const lastOffset = Math.max(0, (Math.ceil(next.matched / current.size) - 1) * current.size)
      if (current.offset > lastOffset) {
        applyOffset(lastOffset)
        return loadPanel({ silent })
      }
      if (resetPage) pendingScrollRef.current = 0
      setLiveNow(now)
      paint(next, next.entries)
      if (!silent) void refreshFilterOptions()
    } catch (error) {
      if (token !== seq) return
      if (!silent) {
        console.warn('读取请求日志失败:', errorMessage(error))
        paintError(t('读取请求日志失败，详见控制台'))
      }
    } finally {
      loadingRef.current -= 1
      liveRef.current?.markLoaded()
    }
  }, [applyOffset, paint, paintError, restoreSavedFilters])

  React.useEffect(() => {
    handle = {
      load: loadPanel,
      setFilterOptions: (providers, models, clients, apiKeys) => {
        setProviderOptions(providers); setModelOptions(models); setClientOptions(clients); setApiKeyOptions(apiKeys)
      },
      openFiltered: query => {
        filtersTouched = true
        const next = {
          ...DEFAULT_FILTERS,
          model: query.model || '',
          client: query.client === undefined ? ALL_CLIENTS : clientFilterValue(query.client),
          apiKey: query.apiKey || '',
        }
        persistFilters(applyFilters(next))
        const custom = validCustomRange({ start: query.startDate, end: query.endDate })
        current.dates = custom ? { ...custom, productionOnly: true, completedOnly: true } : null
        setDates(current.dates)
        const nextRange = current.dates ? 'custom' : 'all'
        applyRange(nextRange)
        persistRange(nextRange)
        if (current.dates) saveCustomRange(CUSTOM_RANGE_KEY, current.dates)
        applyRunningOnly(false)
        shared().wbApp?.showPage?.('requests')
        void loadPanel({ resetPage: true })
      },
      repaint: () => setColumnsVersion(version => version + 1),
    }
    shared().wbRequestHover?.bind?.({
      host: listRef.current,
      entryOf: tag => {
        const key = tag?.dataset?.reqId || ''
        if (!key) return null
        return entriesValue.find(item => String(item?.id || item?.rowId || item?.ts || '') === key)
          || entriesValue.find(item => String(item?.id || '') === key)
          || entriesValue.find(item => String(item?.ts || '') === key)
          || null
      },
    })
    void loadPanel({ silent: true }).finally(() => { void refreshFilterOptions() })
    return () => { handle = null }
  }, [loadPanel, applyFilters, applyRange, applyRunningOnly])

  React.useLayoutEffect(() => {
    ensureRequestColumns(() => handle?.repaint())
    setColumnsVersion(version => version + 1)
  }, [])

  const columns = visibleColumns()
  const headSignature = data.error || !data.entries.length
    ? ''
    : columns.map(column => column.key).join('|')
  React.useLayoutEffect(() => {
    if (!headSignature) return
    shared().wbTableColumns?.repaint?.('requests')
  }, [headSignature])

  React.useEffect(() => {
    const controller = subscribeScopedLiveRefresh({
      scope: 'requests',
      enabled: auto.enabled,
      intervalMs: auto.ms,
      isActive: () => !document.hidden && shared().wbApp?.currentPage === 'requests',
      open: (path, signal) => requestDirect(path, { method: 'GET', signal }),
      onRefresh: async () => {
        if (polling || loadingRef.current > 0) return
        polling = true
        try { await loadPanel({ silent: true }) } finally { polling = false }
      },
      windowEvents: ['wb:page'],
    })
    liveRef.current = controller
    return () => {
      liveRef.current = null
      controller.stop()
    }
  }, [auto.enabled, auto.ms, loadPanel])

  const hasRunning = data.entries.some(isRunning)
  React.useEffect(() => {
    if (!hasRunning) return
    const timer = window.setInterval(() => {
      if (!document.hidden && shared().wbApp?.currentPage === 'requests') setLiveNow(Date.now())
    }, 1000)
    return () => window.clearInterval(timer)
  }, [hasRunning])

  React.useLayoutEffect(() => {
    if (afterRedrawRef.current) {
      afterRedrawRef.current = false
      shared().wbRequestHover?.afterListRedraw?.()
    }
    const top = pendingScrollRef.current
    if (top === null) return
    pendingScrollRef.current = null
    const list = listRef.current
    if (list) list.scrollTop = top
  })

  function gotoPage(target: number): void {
    const pageCount = Math.max(1, Math.ceil(data.matched / current.size))
    const next = Math.min(Math.max(1, target), pageCount)
    const nextOffset = (next - 1) * current.size
    if (nextOffset === current.offset) return
    applyOffset(nextOffset)
    pendingScrollRef.current = 0
    void loadPanel()
  }

  function onPageSizeChange(choice: PageSizeChoice): void {
    const next = numericSize(choice)
    if (next === current.size) return
    current.size = next
    setPageSize(next)
    writePageSize('requests', next)
    const first = current.offset + 1
    applyOffset(Math.max(0, Math.floor((first - 1) / next) * next))
    pendingScrollRef.current = 0
    void loadPanel()
  }

  function onSelectChange(patch: Partial<Filters>): void {
    filtersTouched = true
    persistFilters(applyFilters(patch))
    void loadPanel({ resetPage: true })
  }

  function onRangeChange(next: string): void {
    const value = RANGES.includes(next) ? next : DEFAULT_RANGE
    if (value === current.range) return
    current.dates = value === 'custom' ? readCustomRange(CUSTOM_RANGE_KEY) : null
    setDates(current.dates)
    applyRange(value)
    persistRange(value)
    void loadPanel({ resetPage: true })
  }

  function onRunningOnlyChange(next: boolean): void {
    if (next === current.runningOnly) return
    applyRunningOnly(next)
    void loadPanel({ resetPage: true })
  }

  function onToggleFailedFacet(): void {
    if (!runningOnly && filters.status === 'error') {
      onSelectChange({ status: '' })
      return
    }
    if (current.runningOnly) applyRunningOnly(false)
    onSelectChange({ status: 'error' })
  }

  function openEntryDetail(entry: RequestEntry, index: number): void {
    const id = entry.id ? String(entry.id) : ''
    if (!id && !entry.hasClientEvidence && !entry.clientEvidence && !entry.rowId) return
    const key = rowIdentity(entry)
    setActiveRowKey(key)
    void shared().wbRequestDetail?.open?.(id, entry, {
      entries: data.entries,
      index,
      onSelectKey: nextKey => setActiveRowKey(nextKey),
      onClose: () => setActiveRowKey(''),
    })
  }

  function onRowClick(event: React.MouseEvent, entry: RequestEntry, index: number): void {
    const target = event.target as HTMLElement | null
    if (target?.closest('button, a, input, [data-req-hover]')) return
    const selection = window.getSelection?.()?.toString()
    if (selection && selection.trim().length > 0) return
    openEntryDetail(entry, index)
  }

  const pageCount = Math.max(1, Math.ceil(data.matched / current.size))
  const currentPage = Math.min(pageCount, Math.floor(offset / current.size) + 1)
  const pageRangeStart = data.matched ? offset + 1 : 0
  const pageRangeEnd = data.matched ? offset + data.entries.length : 0
  const badgeText = data.error
    ? '—'
    : data.matched === data.total
      ? t('{n} 条', { n: data.total })
      : t('{matched} / {total} 条', { matched: data.matched, total: data.total })
  const liveText = !runningOnly && data.running > 0 ? t(' · {n} 进行中', { n: data.running }) : ''

  const providerSelectOptions = React.useMemo(() => {
    if (!filters.provider || providerOptions.some(item => item.value === filters.provider)) return providerOptions
    return [{ value: filters.provider, label: filters.provider }, ...providerOptions]
  }, [filters.provider, providerOptions])
  const modelSelectOptions = React.useMemo(() => {
    if (!filters.model || modelOptions.includes(filters.model)) return modelOptions
    return [filters.model, ...modelOptions]
  }, [filters.model, modelOptions])

  const activeChips: { key: string; label: string; clear: () => void }[] = []
  if (filters.origin) {
    const originName = ORIGIN_OPTIONS.find(item => item.value === filters.origin)?.label || filters.origin
    activeChips.push({ key: 'origin', label: `${t('通道')}：${originName}`, clear: () => onSelectChange({ origin: '' }) })
  }
  if (filters.client !== ALL_CLIENTS) {
    const clientName = clientOptions.find(item => clientFilterValue(item.value) === filters.client)?.label
      || (filters.client === UNKNOWN_CLIENT ? t('未记录客户端') : filters.client)
    activeChips.push({ key: 'client', label: `${t('来源')}：${clientName}`, clear: () => onSelectChange({ client: ALL_CLIENTS }) })
  }
  if (filters.provider) {
    const providerName = providerOptions.find(item => item.value === filters.provider)?.label || providerLabelOf(filters.provider)
    activeChips.push({ key: 'provider', label: `${t('提供商')}：${providerName}`, clear: () => onSelectChange({ provider: '' }) })
  }
  if (filters.model) {
    activeChips.push({ key: 'model', label: `${t('模型')}：${filters.model}`, clear: () => onSelectChange({ model: '' }) })
  }
  if (filters.apiKey) {
    const keyName = apiKeyOptions.find(item => item.value === filters.apiKey)?.label || filters.apiKey
    activeChips.push({ key: 'apiKey', label: `Key：${keyName}`, clear: () => onSelectChange({ apiKey: '' }) })
  }
  if (filters.event && !data.summary) {
    const eventName = EVENT_LABEL[filters.event] || filters.event
    activeChips.push({ key: 'event', label: `${t('网关处理')}：${eventName}`, clear: () => onSelectChange({ event: '' }) })
  }

  const showErrorInline = !columns.some(column => column.key === 'error')
  const statusHidden = !columns.some(column => column.key === 'process')
  const rowKeys = uniqueRowKeys(data.entries)
  const driftMs = hasRunning && data.loadedAt > 0 ? Math.max(0, liveNow - data.loadedAt) : 0
  const rows = data.entries.map((entry, index) => {
    const runningRow = isRunning(entry)
    const failedRow = !runningRow && !isOk(entry)
    const displayEntry = runningRow && driftMs > 0 && typeof entry.phaseElapsedMs === 'number'
      ? { ...entry, phaseElapsedMs: entry.phaseElapsedMs + driftMs }
      : entry
    const entryIdentity = rowIdentity(entry)
    const selected = Boolean(activeRowKey && entryIdentity && activeRowKey === entryIdentity)
    const clickable = Boolean(entry.id || entry.hasClientEvidence || entry.clientEvidence || entry.rowId)
    return (
      <div
        key={rowKeys[index]}
        className={`req-row-wrap${runningRow ? ' running' : failedRow ? ' failed' : ''}${selected ? ' is-selected' : ''}${clickable ? ' is-clickable' : ''}`}
        onClick={clickable ? event => onRowClick(event, displayEntry, index) : undefined}
      >
        <div className={`req-row${runningRow ? ' running' : failedRow ? ' failed' : ''}`}>
          {columns.map(column => (
            <RequestCell
              key={column.key}
              entry={displayEntry}
              column={column}
              namesHidden={namesHidden}
              statusHidden={statusHidden}
              onOpenDetail={item => openEntryDetail(item, index)}
            />
          ))}
        </div>
        {showErrorInline && !runningRow && entry.error ? (
          <div className='req-inline-error' title={String(entry.error)}>
            <span className='req-inline-error-label'>{t('报错')}</span>
            <span className='req-inline-error-msg'>{String(entry.error)}</span>
          </div>
        ) : null}
      </div>
    )
  })

  return (
    <Card render={<section />} className='panel req-panel'>
      <PageAutoRefresh id='requestsAutoRefresh' settings={auto} onRefresh={() => loadPanel()} />
      <CardHeader className='panel-head'>
        <h2>{t('请求日志列表')}</h2>
        <Badge id='req-badge' variant='outline' data-tone=''>{badgeText + liveText}</Badge>
        <span className='panel-sub'>{t('按时间倒序，点击行查看详情')}</span>
        <div className='head-actions'>
          <Button id='btn-req-clear' variant='destructive'
            onClick={() => { void shared().wbRequestClearModal?.open?.() }}>{t('清理')}</Button>
        </div>
      </CardHeader>

      <CardContent className='panel-body'>
        <div className='log-filters req-toolbar'>
          <SegmentedControl options={RANGE_OPTIONS} value={range} onValueChange={onRangeChange}
            aria-label={t('请求日志时间范围')} className='shrink-0' />
          {range === 'custom' && dates ? <LogDateFilters dates={dates} onChange={next => {
            current.dates = next
            setDates(next)
            saveCustomRange(CUSTOM_RANGE_KEY, next)
            void loadPanel({ resetPage: true })
          }} onClear={() => onRangeChange(DEFAULT_RANGE)} /> : null}

          <Select value={filters.status} disabled={runningOnly}
            onValueChange={next => onSelectChange({ status: String(next ?? '') })}>
            <SelectTrigger id='req-status' className='min-w-[106px]'
              title={runningOnly ? t('「仅看进行中」开启时，状态固定为进行中') : t('按请求结果筛选')}
              aria-label={t('按请求结果筛选')}>
              <SelectValue>
                {STATUS_OPTIONS.find(item => item.value === filters.status)?.label ?? ALL_STATUS_LABEL}
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              {STATUS_OPTIONS.map(option => (
                <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>

          <Select value={filters.stream}
            onValueChange={next => onSelectChange({ stream: String(next ?? '') })}>
            <SelectTrigger id='req-stream' className='min-w-[102px]'
              aria-label={t('按传输方式筛选')}>
              <SelectValue>
                {STREAM_OPTIONS.find(item => item.value === filters.stream)?.label ?? ALL_STREAM_LABEL}
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              {STREAM_OPTIONS.map(option => (
                <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>

          <Select value={filters.origin}
            onValueChange={next => onSelectChange({ origin: String(next ?? '') })}>
            <SelectTrigger id='req-origin' className='min-w-[106px]'
              aria-label={t('按记录来源筛选')}>
              <SelectValue>
                {ORIGIN_OPTIONS.find(item => item.value === filters.origin)?.label ?? ALL_ORIGIN_LABEL}
              </SelectValue>
            </SelectTrigger>
            <SelectContent>
              {ORIGIN_OPTIONS.map(option => (
                <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>

          <AdvancedFiltersPopover
            filters={filters}
            providers={providerSelectOptions}
            models={modelSelectOptions}
            clients={clientOptions}
            apiKeys={apiKeyOptions}
            onChange={onSelectChange}
            onClearAll={() => onSelectChange({ client: ALL_CLIENTS, provider: '', model: '', apiKey: '' })}
          />

          <Toggle id='btn-req-running' variant='outline' size='default' pressed={runningOnly}
            onPressedChange={onRunningOnlyChange}
            title={t('只显示正在转发中的请求（状态列按阶段显示：连接中 / 等待响应 / 响应中 / 重试中，耗时列显示已用时）')}>
            {t('仅看进行中')}
          </Toggle>

          <div className='spacer' />
          {data.summary && !data.error ? (
            <RequestQuickFacets
              summary={data.summary}
              status={filters.status}
              stream={filters.stream}
              event={filters.event}
              runningOnly={runningOnly}
              onToggleFailed={onToggleFailedFacet}
              onToggleNonStream={() => onSelectChange({ stream: filters.stream === 'non_stream' ? '' : 'non_stream' })}
              onToggleEvent={kind => onSelectChange({ event: filters.event === kind ? '' : kind })}
            />
          ) : null}
        </div>

        {activeChips.length > 0 ? (
          <div className='req-filter-chips'>
            {activeChips.map(chip => (
              <span key={chip.key} className='req-filter-chip'>
                <span>{chip.label}</span>
                <button type='button' onClick={chip.clear} aria-label={t('清除筛选')}>×</button>
              </span>
            ))}
          </div>
        ) : null}

        {data.loaded && !data.error && !data.requestLogEnabled ? (
          <Alert variant='warning' className='mb-3 flex flex-wrap items-center justify-between gap-3'>
            <span>{t('当前已关闭请求日志明细记录，新转发的请求不再写入此处；按天报表、限流与 Key 用量仍正常统计。')}</span>
            <Button
              size='sm'
              variant='outline'
              onClick={() => {
                shared().wbApp?.showPage?.('settings')
                shared().wbSettingsPanel?.showCategory?.('data')
              }}
            >
              {t('前往设置开启')}
            </Button>
          </Alert>
        ) : null}

        <div className='log-list' id='req-list' ref={listRef}>
          {data.error
            ? <Empty className='log-empty'>{data.error}</Empty>
            : data.entries.length
              ? [headRow(columns, namesHidden), ...rows]
              : <Empty className='log-empty'>{emptyText(data)}</Empty>}
        </div>
      </CardContent>

      <TableFooter
        total={data.matched}
        range={{ start: pageRangeStart, end: pageRangeEnd }}
        page={currentPage}
        pageCount={pageCount}
        size={pageSize}
        sizes={PAGE_SIZES}
        onSizeChange={onPageSizeChange}
        onPageChange={gotoPage}
        disabled={!data.loaded && !data.error}
      />
    </Card>
  )
}

async function load(options: LoadOptions = {}): Promise<void> { await handle?.load(options) }
function openFiltered(query: LogDrilldown): void { handle?.openFiltered(query) }
function clearParams(): string { return filterParams().toString() }
function notifyCleared(): Promise<void> { filterOptionsAt = 0; return load({ resetPage: true }) }

const PAGE_SELECTOR = '.page[data-page="requests"]'
let mounted = false

function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(<RequestsPage />)
}

mountOnPage('requests', PAGE_SELECTOR, mount)

declare global {
  interface Window {
    wbRequestsPanel?: {
      load(options?: LoadOptions): Promise<void>
      openFiltered(query: LogDrilldown): void
      applyAutoRefresh(task: IntervalTask | null): void
      visibleColumns(): VisibleColumn[]
      clearParams(): string
      notifyCleared(): Promise<void>
    }
    wbRequestPhase?: {
      labelOf(entry: unknown): string
      badgeHtml(entry: unknown): string
      elapsedLineHtml(entry: unknown): string
      elapsedText(ms: unknown): string
      phaseOf(entry: unknown): string
    }
  }
}

window.wbRequestsPanel = { load, openFiltered, applyAutoRefresh, visibleColumns, clearParams, notifyCleared }
window.wbRequestPhase = {
  labelOf: phaseLabelOf,
  badgeHtml: phaseBadgeHtml,
  elapsedLineHtml: phaseElapsedLineHtml,
  elapsedText: phaseElapsedText,
  phaseOf,
}
