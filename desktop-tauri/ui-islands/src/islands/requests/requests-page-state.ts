import { flushSync } from 'react-dom'
import { type SegmentedControlOption } from '@ui'
import { t } from '../../i18n'
import { DATE_RANGES, dateRangeQuery, readCustomRange } from '../../../../ui-shared/date-range'
import {
  ALL_CLIENTS,
  sourceParams,
  type LogDates,
  type ProviderOption,
  type SourceOption,
} from './source-filters'
import { type RequestEntry, type VisibleColumn } from './request-cells'
import { type RequestSummary } from './request-summary-bar'
import { DEFAULT_PAGE_SIZE, SERVER_PAGE_SIZES, readPageSize, type PageSizeChoice } from '../table-shell'

export type RequestQueryResult = {
  entries?: RequestEntry[]; total?: number; matched?: number
  running?: number
  currency?: 'usd' | 'cny'
  exchangeRate?: number
  summary?: RequestSummary | null
  requestLogEnabled?: boolean
}

export type FilterOptionsResult = {
  providers?: { id?: string; label?: string }[]; models?: string[]
  clients?: SourceOption[]; apiKeys?: SourceOption[]
}

export type IntervalTask = { id?: string; enabled?: boolean; interval?: number; unit?: string }

export type Align = 'left' | 'center' | 'right'

export type Column = {
  key: string
  label: string
  desc?: string
  sel: string
  track: string
  visible?: boolean
  locked?: boolean
  align?: Align
  legacyAlign?: Align
}

export type ColSettingsHandle = {
  apply<C extends { key: string }>(columns: C[]): (C & { align: Align })[]
}

export type DetailNavOptions = {
  entries?: RequestEntry[]
  index?: number
  onSelectKey?: (key: string) => void
  onClose?: () => void
}

export type RequestsSharedWindow = {
  workbuddyDesktop?: {
    getStatsRequests(query: string): Promise<RequestQueryResult | null | undefined>
    getStatsRequestFilters(): Promise<FilterOptionsResult | null | undefined>
  }
  wbApp?: { readonly currentPage?: string; showPage?: (page: string) => void }
  wbSettingsPanel?: { showCategory?: (category: string) => void }
  wbProviders?: { labelOf?: (id: string) => string }
  wbFilterMemory?: {
    load<T extends Record<string, string>>(key: string, defaults: T): T
    save(key: string, patch: Record<string, string>): void
  }
  wbRequestHover?: {
    bind?: (options?: { host?: HTMLElement | null; entryOf?: (tag: HTMLElement) => unknown }) => void
    hasProcessFacts?: (entry: unknown) => boolean
    beforeListRedraw?: () => void
    afterListRedraw?: () => void
  }
  wbRequestDetail?: { open?: (id: string, row: RequestEntry | null, nav?: DetailNavOptions) => unknown }
  wbRequestClearModal?: { open?: () => unknown }
  wbColSettings?: {
    register(spec: {
      id: string
      label?: string
      schemaVersion?: number
      columns: { key: string; label?: string; desc?: string; visible?: boolean; locked?: boolean; align?: Align; legacyAlign?: Align }[]
      mount?: string | (() => Element | null)
      onChange?: (config: unknown) => void
    }): ColSettingsHandle
  }
  wbTableColumns?: { repaint?: (id: string) => void }
}

export const shared = (): RequestsSharedWindow => window as unknown as RequestsSharedWindow

export const COLUMNS: Column[] = [
  { key: 'time', label: t('时间'), desc: t('时刻与短日期'), sel: '.req-time', track: '68px', align: 'left', locked: true },
  { key: 'process', label: t('状态'), desc: t('状态码、转发阶段与重试 / 替换 / 脱敏标记'), sel: '.req-process', track: '118px', align: 'center', legacyAlign: 'right' },
  { key: 'source', label: t('来源'), desc: t('客户端软件、API Key 或本机直连'), sel: '.req-source', track: 'minmax(92px, 0.78fr)', align: 'left' },
  { key: 'clientIp', label: t('客户端 IP'), desc: t('发起请求的直连客户端 IP 地址'), sel: '.req-client-ip', track: '126px', align: 'left', visible: false },
  { key: 'target', label: t('提供商 / 账号'), desc: t('命中提供商与账号'), sel: '.req-target', track: 'minmax(110px, 0.94fr)', align: 'left' },
  { key: 'model', label: t('模型'), desc: t('实际转发模型与原请求映射'), sel: '.req-model', track: 'minmax(132px, 1.2fr)', align: 'left' },
  { key: 'id', label: t('请求 ID'), desc: t('上下游 Request ID，上游优先'), sel: '.req-id', track: '120px', align: 'left', visible: false },
  { key: 'protocol', label: t('协议'), desc: t('请求协议与协议转换'), sel: '.req-protocol', track: 'minmax(138px, 1.32fr)', align: 'left' },
  { key: 'dur', label: t('耗时'), desc: t('总耗时与首字响应'), sel: '.req-dur', track: '84px', align: 'right', legacyAlign: 'center' },
  { key: 'speed', label: t('速度 / 方式'), desc: t('流式 / 非流式方式与吐字速度'), sel: '.req-speed', track: '86px', align: 'right', legacyAlign: 'center' },
  { key: 'usage', label: t('用量 / 缓存'), desc: t('输入输出与缓存命中率'), sel: '.req-usage', track: '122px', align: 'right', legacyAlign: 'center' },
  { key: 'billing', label: t('花费'), desc: t('预估费用与积分消耗'), sel: '.req-billing', track: '62px', align: 'right', legacyAlign: 'center' },
  { key: 'error', label: t('错误'), desc: t('关闭时失败行自动在底部显示报错条'), sel: '.req-error-cell', track: 'minmax(160px, 1.2fr)', align: 'left', visible: false },
  { key: 'detail', label: t('详情'), desc: t('点击整行可直接打开抽屉，按需显示按钮'), sel: '.req-detail', track: '58px', align: 'right', visible: false },
]

export const PAGE_SIZES = SERVER_PAGE_SIZES
export const numericSize = (choice: PageSizeChoice): number => (typeof choice === 'number' && choice > 0 ? choice : DEFAULT_PAGE_SIZE)

export const RANGE_KEY = 'workbuddy-desktop-logs-requests-range'
export const RANGE_MIGRATED_KEY = 'workbuddy-desktop-logs-requests-range-v2'
export const CUSTOM_RANGE_KEY = 'workbuddy-desktop-requests-custom-range'
export const FILTERS_KEY = 'workbuddy-desktop-requests-filters'
export const FILTER_OPTIONS_TTL_MS = 120_000
export const RANGES: readonly string[] = DATE_RANGES
export const DEFAULT_RANGE = 'today'

export const RANGE_LABEL: Record<string, string> = {
  today: t('今天'), yesterday: t('昨天'), 7: t('近 7 天'), 30: t('近 30 天'),
  month: t('本月'), all: t('全部'), custom: t('自定义区间'),
}

export const RANGE_OPTIONS: readonly SegmentedControlOption<string>[] = RANGES.map(value => ({
  value,
  label: {
    today: t('今天'), yesterday: t('昨天'), 7: t('7 天'), 30: t('30 天'),
    month: t('本月'), all: t('全部'), custom: t('自定义'),
  }[value],
}))

export const STATUS_OPTIONS: readonly { value: string; label: string }[] = [
  { value: '', label: t('全部状态') },
  { value: 'ok', label: t('成功') },
  { value: 'error', label: t('失败') },
]
export const ALL_STATUS_LABEL = t('全部状态')

export const STREAM_OPTIONS: readonly { value: string; label: string }[] = [
  { value: '', label: t('全部方式') },
  { value: 'stream', label: t('流式') },
  { value: 'non_stream', label: t('非流式') },
]
export const ALL_STREAM_LABEL = t('全部方式')

export const ORIGIN_OPTIONS: readonly { value: string; label: string }[] = [
  { value: '', label: t('全部来源') },
  { value: 'gateway', label: t('网关转发') },
  { value: 'local_direct', label: t('本机直连') },
]
export const ALL_ORIGIN_LABEL = t('全部来源')

export const EVENT_LABEL: Readonly<Record<string, string>> = {
  retry: t('重试'),
  sensitive: t('替换'),
  privacy: t('脱敏 / 拦截'),
}

export type Filters = {
  status: string
  stream: string
  event: string
  origin: string
  provider: string
  model: string
  client: string
  clientIp: string
  apiKey: string
}

export const DEFAULT_FILTERS: Filters = {
  status: '',
  stream: '',
  event: '',
  origin: '',
  provider: '',
  model: '',
  client: ALL_CLIENTS,
  clientIp: '',
  apiKey: '',
}

export function readRange(): string {
  try {
    const migrated = localStorage.getItem(RANGE_MIGRATED_KEY)
    const saved = localStorage.getItem(RANGE_KEY)
    if (!migrated) {
      localStorage.setItem(RANGE_MIGRATED_KEY, '1')
      if (saved === 'all') {
        localStorage.setItem(RANGE_KEY, DEFAULT_RANGE)
        return DEFAULT_RANGE
      }
    }
    return saved !== null && RANGES.includes(saved) ? saved : DEFAULT_RANGE
  } catch {
    return DEFAULT_RANGE
  }
}

export function persistRange(value: string): void {
  try { localStorage.setItem(RANGE_KEY, value) } catch { /* ignore */ }
}

export function loadSavedFilters(): Filters {
  const memory = shared().wbFilterMemory
  if (!memory) return { ...DEFAULT_FILTERS }
  return memory.load(FILTERS_KEY, { ...DEFAULT_FILTERS })
}

export function persistFilters(filters: Filters): void {
  shared().wbFilterMemory?.save(FILTERS_KEY, {
    status: filters.status || '',
    stream: filters.stream || '',
    event: filters.event || '',
    origin: filters.origin || '',
    provider: filters.provider || '',
    model: filters.model || '',
    client: filters.client || ALL_CLIENTS,
    clientIp: filters.clientIp || '',
    apiKey: filters.apiKey || '',
  })
}

export function buildFilterParams(
  filters: Filters,
  range: string,
  runningOnly: boolean,
  dates: LogDates | null,
): URLSearchParams {
  const effectiveDates = range === 'custom' ? dates || readCustomRange(CUSTOM_RANGE_KEY) : { start: '', end: '' }
  const params = new URLSearchParams(dateRangeQuery(range, effectiveDates))
  const status = runningOnly ? 'running' : filters.status
  if (status) params.set('status', status)
  if (filters.stream) params.set('stream', filters.stream)
  if (filters.event) params.set('event', filters.event)
  if (filters.origin) params.set('origin', filters.origin)
  if (filters.provider) params.set('provider', filters.provider)
  if (filters.model) params.set('model', filters.model)
  if (filters.clientIp?.trim()) params.set('clientIp', filters.clientIp.trim())
  sourceParams(params, filters, dates)
  if (runningOnly) params.delete('completedOnly')
  return params
}

let colHandle: ColSettingsHandle | null = null
let colTried = false

export function ensureRequestColumns(onRepaint: () => void): void {
  if (colTried) return
  const api = shared().wbColSettings
  if (!api) return
  colTried = true
  colHandle = api.register({
    id: 'requests',
    label: t('请求日志表'),
    schemaVersion: 7,
    columns: COLUMNS.map(({ key, label, desc, visible, locked, align, legacyAlign }) => ({
      key, label, desc, visible, locked, align, legacyAlign,
    })),
    mount: () => document.querySelector('.page[data-page="requests"] .req-toolbar-actions')
      || document.querySelector('.page[data-page="requests"] .panel-head .head-actions'),
    onChange: () => {
      flushSync(() => onRepaint())
      shared().wbTableColumns?.repaint?.('requests')
    },
  })
}

export function getVisibleRequestColumns(): VisibleColumn[] {
  const applied = colHandle ? colHandle.apply(COLUMNS) : COLUMNS.filter(column => column.visible !== false)
  return applied.map(column => ({ ...column, align: column.align || 'left' }))
}

export function initialRequestPageSize(): number {
  return numericSize(readPageSize('requests', SERVER_PAGE_SIZES))
}

export type FilterOptionsSetter = (
  providers: ProviderOption[],
  models: string[],
  clients: SourceOption[],
  apiKeys: SourceOption[],
) => void
