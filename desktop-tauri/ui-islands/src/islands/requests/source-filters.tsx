import * as React from 'react'
import {
  Badge, Button, Input, Popover, PopoverContent, PopoverTrigger,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, cn,
} from '@ui'
import { SearchableSelect } from '../../../../ui-shared/searchable-select'
import { type CustomDates } from '../../../../ui-shared/date-range'
export { DateRangeFields as LogDateFilters } from '../date-range-fields'
import { t } from '../../i18n'
import { requestApiKeyLabel, requestClientLabel, type RequestIdentity } from '../../../../ui-shared/model-api-key'

export type SourceFilters = { client: string; apiKey: string }
export type SourceOption = { value: string; label: string }
export type ProviderOption = { value: string; label: string }
export type LogDates = CustomDates & { productionOnly?: boolean; completedOnly?: boolean }
export type LogDrilldown = { client?: string; clientIp?: string; apiKey?: string; model?: string; startDate?: string; endDate?: string }

export const ALL_CLIENTS = '__all_clients__'
export const UNKNOWN_CLIENT = '__unknown_client__'

export function clientFilterValue(value: string): string {
  return value === '' ? UNKNOWN_CLIENT : value
}

export function sourceParams(params: URLSearchParams, filters: SourceFilters, dates: LogDates | null): void {
  if (filters.client !== ALL_CLIENTS) params.set('client', filters.client === UNKNOWN_CLIENT ? '' : filters.client)
  if (filters.apiKey) params.set('apiKey', filters.apiKey)
  if (dates) {
    params.set('startDate', dates.start)
    params.set('endDate', dates.end)
    params.delete('start')
    params.delete('end')
    if (dates.productionOnly) params.set('productionOnly', '1')
    if (dates.completedOnly) params.set('completedOnly', '1')
  }
}

function FilterSlidersIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.5' strokeLinecap='round' aria-hidden='true'>
      <path d='M2.5 4h11M4.5 8h7M6.5 12h3' />
    </svg>
  )
}

export type AdvancedFiltersState = {
  provider: string
  model: string
  client: string
  clientIp: string
  apiKey: string
  origin: string
  event: string
}

const ORIGIN_ITEMS: readonly { value: string; label: string }[] = [
  { value: '', label: t('全部来源') },
  { value: 'gateway', label: t('网关转发') },
  { value: 'local_direct', label: t('本机直连') },
]

const EVENT_ITEMS: readonly { value: string; label: string }[] = [
  { value: '', label: t('全部处理') },
  { value: 'retry', label: t('重试') },
  { value: 'sensitive', label: t('替换') },
  { value: 'privacy', label: t('脱敏 / 拦截') },
]

function FilterField({
  label,
  active,
  onClear,
  children,
}: {
  label: string
  active: boolean
  onClear: () => void
  children: React.ReactNode
}) {
  return (
    <div className='flex flex-col gap-1'>
      <div className='req-field-head'>
        <span className={cn('req-field-label', active && 'is-active')}>
          {active ? <span className='req-field-dot' aria-hidden='true' /> : null}
          <span>{label}</span>
        </span>
        {active ? (
          <button type='button' className='req-field-clear' onClick={onClear}>
            {t('清除')}
          </button>
        ) : null}
      </div>
      {children}
    </div>
  )
}

export function AdvancedFiltersPopover({
  filters,
  providers,
  models,
  clients,
  apiKeys,
  onChange,
  onClearAll,
  onOpen,
}: {
  filters: AdvancedFiltersState
  providers: ProviderOption[]
  models: string[]
  clients: SourceOption[]
  apiKeys: SourceOption[]
  onChange: (patch: Partial<AdvancedFiltersState>) => void
  onClearAll: () => void
  onOpen?: () => void
}) {
  const clientOptions = React.useMemo(() => [
    { value: ALL_CLIENTS, label: t('全部来源') },
    ...clients.map(item => ({
      value: clientFilterValue(item.value),
      label: requestClientLabel({ client: item.value, clientLabel: item.label }, t),
    })),
  ], [clients])

  const keyOptions = React.useMemo(() => {
    const seen = new Set<string>([''])
    const out: SourceOption[] = [{ value: '', label: t('全部 API Key') }]
    for (const item of apiKeys) {
      if (seen.has(item.value)) continue
      seen.add(item.value)
      out.push({ ...item, label: t(item.label) })
    }
    return out
  }, [apiKeys])

  const finalClients = React.useMemo(() => (
    clientOptions.some(item => item.value === filters.client)
      ? clientOptions
      : [{ value: filters.client, label: filters.client === UNKNOWN_CLIENT ? t('未记录客户端') : filters.client }, ...clientOptions]
  ), [clientOptions, filters.client])
  const finalKeys = React.useMemo(() => (
    keyOptions.some(item => item.value === filters.apiKey)
      ? keyOptions
      : [{ value: filters.apiKey, label: filters.apiKey }, ...keyOptions]
  ), [keyOptions, filters.apiKey])
  const finalProviders = React.useMemo(() => [{ value: '', label: t('全部提供商') }, ...providers], [providers])
  const finalModels = React.useMemo(() => [{ value: '', label: t('全部模型') }, ...models.map(value => ({ value, label: value }))], [models])

  const clientActive = filters.client !== ALL_CLIENTS
  const clientIpActive = Boolean(filters.clientIp?.trim())
  const providerActive = Boolean(filters.provider)
  const modelActive = Boolean(filters.model)
  const apiKeyActive = Boolean(filters.apiKey)
  const originActive = Boolean(filters.origin)
  const eventActive = Boolean(filters.event)

  const originLabel = ORIGIN_ITEMS.find(item => item.value === filters.origin)?.label ?? t('全部来源')
  const eventLabel = EVENT_ITEMS.find(item => item.value === filters.event)?.label ?? t('全部处理')

  const summaries: { key: string; label: string; valueText: string }[] = []
  if (clientActive) {
    const name = finalClients.find(item => item.value === filters.client)?.label || filters.client
    summaries.push({ key: 'client', label: t('来源软件'), valueText: name })
  }
  if (clientIpActive) {
    const ipText = filters.clientIp.trim() === '__unknown__' ? t('未记录 IP') : filters.clientIp.trim()
    summaries.push({ key: 'clientIp', label: t('客户端 IP'), valueText: ipText })
  }
  if (providerActive) {
    const name = finalProviders.find(item => item.value === filters.provider)?.label || filters.provider
    summaries.push({ key: 'provider', label: t('提供商'), valueText: name })
  }
  if (modelActive) {
    summaries.push({ key: 'model', label: t('模型'), valueText: filters.model })
  }
  if (apiKeyActive) {
    const name = finalKeys.find(item => item.value === filters.apiKey)?.label || filters.apiKey
    summaries.push({ key: 'apiKey', label: 'API Key', valueText: name })
  }
  if (originActive) {
    summaries.push({ key: 'origin', label: t('记录来源'), valueText: originLabel })
  }
  if (eventActive) {
    summaries.push({ key: 'event', label: t('网关处理'), valueText: eventLabel })
  }

  const [open, setOpen] = React.useState(false)
  const [triggerEl, setTriggerEl] = React.useState<HTMLElement | null>(null)
  const activeCount = summaries.length

  const triggerButton = (
    <Button
      ref={setTriggerEl}
      variant='outline'
      size='default'
      type='button'
      className={cn(
        'req-filter-trigger',
        activeCount > 0 && 'req-filter-active font-semibold',
      )}
      aria-label={t('筛选条件')}
    >
      <FilterSlidersIcon />
      <span>{activeCount > 0 ? t('筛选 ({n})', { n: activeCount }) : t('筛选')}</span>
    </Button>
  )

  return (
    <TooltipProvider delay={150}>
      <Popover open={open} onOpenChange={next => {
        setOpen(next)
        if (next) onOpen?.()
      }}>
        {/* 保持 PopoverTrigger 始终挂载在稳定的 Tooltip 结构中，避免筛选数量在 0 与 1 之间切换时重建触发器并丢失弹窗锚点 */}
        <Tooltip disabled={open || activeCount === 0}>
          <TooltipTrigger render={<PopoverTrigger render={triggerButton} />} />
          <TooltipContent side='bottom' className='max-w-[280px]'>
            {activeCount > 0 ? (
              <div className='flex flex-col gap-1 text-[11.5px]'>
                <div className='font-medium opacity-80'>{t('已激活 {n} 项筛选', { n: activeCount })}</div>
                {summaries.map(item => (
                  <div key={item.key} className='flex items-center gap-1.5'>
                    <span className='opacity-75'>{item.label}：</span>
                    <span className='font-medium'>{item.valueText}</span>
                  </div>
                ))}
              </div>
            ) : null}
          </TooltipContent>
        </Tooltip>
        <PopoverContent align='start' side='bottom' anchor={triggerEl} className='w-[316px] p-3'>
          <div className='mb-2.5 flex shrink-0 items-center justify-between'>
            <div className='flex items-center gap-1.5'>
              <span className='text-xs font-semibold text-foreground'>{t('筛选条件')}</span>
              {activeCount > 0 ? (
                <Badge variant='brand' className='h-[18px] px-1.5 text-[10.5px]'>
                  {t('{n} 项生效', { n: activeCount })}
                </Badge>
              ) : null}
            </div>
            {activeCount > 0 ? (
              <Button variant='ghost' size='xs' type='button' onClick={onClearAll}>{t('清空全部')}</Button>
            ) : null}
          </div>
          <div className='flex min-h-0 flex-1 flex-col gap-2.5 overflow-y-auto'>
            <FilterField
              label={t('来源软件')}
              active={clientActive}
              onClear={() => onChange({ client: ALL_CLIENTS })}
            >
              <SearchableSelect
                id='req-client'
                value={filters.client}
                options={finalClients}
                onValueChange={client => onChange({ client })}
                searchPlaceholder={t('搜索来源')}
                className={cn('w-full', clientActive && 'req-filter-active')}
                aria-label={t('按客户端筛选')}
              />
            </FilterField>
            <FilterField
              label={t('客户端 IP')}
              active={clientIpActive}
              onClear={() => onChange({ clientIp: '' })}
            >
              <Input
                id='req-client-ip'
                value={filters.clientIp === '__unknown__' ? '' : filters.clientIp}
                onChange={event => onChange({ clientIp: event.target.value })}
                placeholder={t('输入 IP，如 192.168.1.10')}
                className={cn('h-8 w-full font-mono text-xs', clientIpActive && 'req-filter-active')}
                aria-label={t('按客户端 IP 筛选')}
              />
            </FilterField>
            <FilterField
              label={t('提供商')}
              active={providerActive}
              onClear={() => onChange({ provider: '' })}
            >
              <SearchableSelect
                id='req-provider'
                value={filters.provider}
                options={finalProviders}
                onValueChange={provider => onChange({ provider })}
                searchPlaceholder={t('搜索提供商')}
                className={cn('w-full', providerActive && 'req-filter-active')}
                aria-label={t('按提供商筛选')}
              />
            </FilterField>
            <FilterField
              label={t('模型')}
              active={modelActive}
              onClear={() => onChange({ model: '' })}
            >
              <SearchableSelect
                id='req-model'
                value={filters.model}
                options={finalModels}
                onValueChange={model => onChange({ model })}
                searchPlaceholder={t('搜索模型')}
                className={cn('w-full', modelActive && 'req-filter-active')}
                aria-label={t('按模型筛选')}
              />
            </FilterField>
            <FilterField
              label='API Key'
              active={apiKeyActive}
              onClear={() => onChange({ apiKey: '' })}
            >
              <SearchableSelect
                id='req-apiKey'
                value={filters.apiKey}
                options={finalKeys}
                onValueChange={apiKey => onChange({ apiKey })}
                searchPlaceholder={t('搜索 API Key')}
                className={cn('w-full', apiKeyActive && 'req-filter-active')}
                aria-label={t('按 API Key 筛选')}
              />
            </FilterField>
            <div className='grid grid-cols-2 gap-2'>
              <FilterField
                label={t('记录来源')}
                active={originActive}
                onClear={() => onChange({ origin: '' })}
              >
                <Select value={filters.origin} onValueChange={next => onChange({ origin: String(next ?? '') })}>
                  <SelectTrigger
                    id='req-origin'
                    className={cn('w-full', originActive && 'req-filter-active')}
                    aria-label={t('按记录来源筛选')}
                  >
                    <SelectValue>{originLabel}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {ORIGIN_ITEMS.map(option => (
                      <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FilterField>
              <FilterField
                label={t('网关处理')}
                active={eventActive}
                onClear={() => onChange({ event: '' })}
              >
                <Select value={filters.event} onValueChange={next => onChange({ event: String(next ?? '') })}>
                  <SelectTrigger
                    id='req-event'
                    className={cn('w-full', eventActive && 'req-filter-active')}
                    aria-label={t('按网关处理筛选')}
                  >
                    <SelectValue>{eventLabel}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {EVENT_ITEMS.map(option => (
                      <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FilterField>
            </div>
          </div>
        </PopoverContent>
      </Popover>
    </TooltipProvider>
  )
}

export function apiKeyRequestLabel(entry: RequestIdentity): string {
  return requestApiKeyLabel(entry, t)
}

export function clientRequestLabel(entry: RequestIdentity): string {
  return requestClientLabel(entry, t)
}
