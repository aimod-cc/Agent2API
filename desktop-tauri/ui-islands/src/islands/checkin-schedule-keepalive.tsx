import * as React from 'react'
import {
  Badge, Button, Card, Popover, PopoverContent, PopoverTrigger, SearchInput,
  SegmentedControl, Spinner, StatusDot, Tooltip, TooltipContent, TooltipProvider,
  TooltipTrigger, cn,
} from '@ui'
import { t } from '../i18n'
import { patch, saveKeepaliveModels, store, toast } from './checkin-store'
import type { CheckinCenter } from './checkin-types'
import { ProviderLogo } from './checkin-row'
import { callJson } from './assistant-state'
import { capabilitiesOf } from './model-capability'
import { SearchableSelect } from '../../../ui-shared/searchable-select'
import { modelApiKeyAllows, modelApiKeyLabel, type ModelApiKey } from '../../../ui-shared/model-api-key'
import { useModelApiKeys } from '../../../ui-shared/use-model-api-keys'

const PROVIDER_ID = 'workbuddy-intl'

/* ─── 拖动排序（模块级状态：拖动期间只动 DOM，松手再写 state）─── */

type DragState = {
  container: HTMLElement
  row: HTMLElement
  models: string[]
  onChange: (next: string[]) => void
}

let drag: DragState | null = null

function insertIndex(rows: HTMLElement[], clientY: number): number {
  for (let index = 0; index < rows.length; index += 1) {
    const rect = rows[index].getBoundingClientRect()
    if (clientY < rect.top + rect.height / 2) return index
  }
  return rows.length
}

function onPointerMove(event: PointerEvent): void {
  if (!drag) return
  if (event.buttons === 0) { finishDrag(); return }
  const rows = [...drag.container.querySelectorAll<HTMLElement>('.ck-ka-row')]
    .filter(row => row !== drag!.row)
  const reference = rows[insertIndex(rows, event.clientY)] ?? null
  if (reference === drag.row.nextElementSibling) return
  if (reference === null && drag.row === drag.container.lastElementChild) return
  drag.container.insertBefore(drag.row, reference)
}

function finishDrag(): void {
  const state = drag
  drag = null
  window.removeEventListener('pointermove', onPointerMove)
  window.removeEventListener('pointerup', finishDrag)
  window.removeEventListener('pointercancel', finishDrag)
  document.body.classList.remove('ck-chain-dragging')
  if (!state) return
  state.row.classList.remove('dragging')
  const order = [...state.container.querySelectorAll<HTMLElement>('.ck-ka-row')]
    .map(row => Number(row.dataset.chainIndex))
    .filter(index => Number.isInteger(index))
    .map(index => state.models[index])
  const changed = order.length === state.models.length
    && order.some((model, index) => model !== state.models[index])
  if (changed) state.onChange(order)
}

function startDrag(
  event: React.PointerEvent<HTMLSpanElement>,
  models: string[],
  onChange: (next: string[]) => void,
): void {
  if (event.button !== 0 || drag || models.length < 2) return
  const row = event.currentTarget.closest<HTMLElement>('.ck-ka-row')
  const container = row?.parentElement
  if (!row || !container) return
  event.preventDefault()
  drag = { container, row, models: [...models], onChange }
  row.classList.add('dragging')
  document.body.classList.add('ck-chain-dragging')
  window.addEventListener('pointermove', onPointerMove)
  window.addEventListener('pointerup', finishDrag)
  window.addEventListener('pointercancel', finishDrag)
}

/* ─── 模型目录解析（复用 GET /api/models/manage） ─── */

type RawManageModel = {
  id?: unknown
  name?: unknown
  provider?: unknown
  kind?: unknown
  credits?: unknown
  enabled?: unknown
  capabilities?: unknown
  reasoningLevels?: unknown
  reasoningFixedLevel?: unknown
  supports_image_generation?: unknown
  supports_image_editing?: unknown
  supports_embeddings?: unknown
  supports_rerank?: unknown
  supports_decisions?: unknown
}

type KeepaliveCatalogModel = {
  id: string
  name: string
  free: boolean
  reasoning: boolean | null
  isAuto: boolean
  enabled: boolean
  lightweight: boolean
}

function isZeroCredits(value: unknown): boolean {
  if (typeof value === 'number') return value === 0
  if (typeof value === 'string') return /^0(?:\.0+)?$/.test(value.trim())
  return false
}

function parseCatalogModels(raw: unknown): KeepaliveCatalogModel[] {
  const payload = raw && typeof raw === 'object' ? raw as { models?: unknown } : {}
  const list = Array.isArray(payload.models) ? payload.models : []
  const seen = new Set<string>()
  const out: KeepaliveCatalogModel[] = []
  for (const item of list) {
    if (!item || typeof item !== 'object') continue
    const row = item as RawManageModel
    const provider = typeof row.provider === 'string' ? row.provider.trim().toLowerCase() : ''
    if (provider !== PROVIDER_ID) continue
    const id = typeof row.id === 'string' ? row.id.trim() : ''
    if (!id) continue
    const key = id.toLowerCase()
    if (seen.has(key)) continue
    const kind = typeof row.kind === 'string' ? row.kind.trim().toLowerCase() : ''
    if (
      (kind && kind !== 'chat')
      || row.supports_image_generation === true
      || row.supports_image_editing === true
      || row.supports_embeddings === true
      || row.supports_rerank === true
      || row.supports_decisions === true
    ) continue
    seen.add(key)
    const caps = capabilitiesOf(row)
    const hasLevels = Array.isArray(row.reasoningLevels) && row.reasoningLevels.length > 0
    const hasFixed = typeof row.reasoningFixedLevel === 'string' && row.reasoningFixedLevel.trim().length > 0
    const reasoning: boolean | null = caps.supportsReasoning === true
      ? true
      : caps.supportsReasoning === false
        ? false
        : (hasFixed || hasLevels ? true : null)
    const isAuto = key === 'auto'
    const free = isZeroCredits(row.credits)
    const lightweight = !isAuto && reasoning !== true && /(flash|air|mini|lite)/i.test(id)
    out.push({
      id,
      name: typeof row.name === 'string' && row.name.trim() ? row.name.trim() : id,
      free,
      reasoning,
      isAuto,
      enabled: row.enabled !== false,
      lightweight,
    })
  }
  return out.sort((a, b) => {
    // 非推理且非 auto 优先，其次免费/轻量模型，推理型与 auto 排后
    const rank = (m: KeepaliveCatalogModel) => (
      m.isAuto ? 40
        : m.reasoning === true ? 30
          : (m.free ? 0 : 10) + (m.lightweight ? 0 : 4) + (m.enabled ? 0 : 8)
    )
    return rank(a) - rank(b) || a.id.localeCompare(b.id)
  })
}

function keyAllowsProvider(key: ModelApiKey | undefined): boolean {
  if (!key) return true
  if (!key.allowedProviders.length) return true
  return key.allowedProviders.some(p => p.trim().toLowerCase() === PROVIDER_ID)
}

function keyScopeSummary(key: ModelApiKey | undefined): string {
  if (!key) return ''
  if (!keyAllowsProvider(key)) return t('该 Key 未授权 WorkBuddy 国际版，请切换到有权限的 Key。')
  const parts: string[] = []
  if (key.allowedProviders.length) parts.push(t('限 {n} 个平台', { n: key.allowedProviders.length }))
  if (key.allowedModels.length) parts.push(t('限 {n} 个模型', { n: key.allowedModels.length }))
  return parts.length ? parts.join(' · ') : t('全部平台与模型可用')
}

/* ─── 小图标 ─── */

function GripIcon() {
  return (
    <svg viewBox='0 0 24 24' width={13} height={13} fill='currentColor' aria-hidden='true'>
      <circle cx={9} cy={6} r={1.5} /><circle cx={15} cy={6} r={1.5} />
      <circle cx={9} cy={12} r={1.5} /><circle cx={15} cy={12} r={1.5} />
      <circle cx={9} cy={18} r={1.5} /><circle cx={15} cy={18} r={1.5} />
    </svg>
  )
}

function PlusIcon() {
  return (
    <svg viewBox='0 0 24 24' width={12} height={12} fill='none' stroke='currentColor' strokeWidth={2.1} strokeLinecap='round' aria-hidden='true'>
      <path d='M12 5v14M5 12h14' />
    </svg>
  )
}

function ArrowIcon({ dir }: { dir: 'up' | 'down' }) {
  return (
    <svg viewBox='0 0 24 24' width={11} height={11} fill='none' stroke='currentColor' strokeWidth={1.9} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      {dir === 'up' ? <path d='m18 15-6-6-6 6' /> : <path d='m6 9 6 6 6-6' />}
    </svg>
  )
}

function CloseIcon() {
  return (
    <svg viewBox='0 0 24 24' width={11} height={11} fill='none' stroke='currentColor' strokeWidth={2} strokeLinecap='round' aria-hidden='true'>
      <path d='M18 6 6 18M6 6l12 12' />
    </svg>
  )
}

function RefreshIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth={1.8} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8' />
      <path d='M3 3v5h5' />
      <path d='M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16' />
      <path d='M16 16h5v5' />
    </svg>
  )
}

function CheckIcon({ size = 10 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth={2.2} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function HelpCircleIcon() {
  return (
    <svg viewBox='0 0 24 24' width={13} height={13} fill='none' stroke='currentColor' strokeWidth={1.8} strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx={12} cy={12} r={9.5} />
      <path d='M9.4 9.5a2.6 2.6 0 0 1 5.1.8c0 1.7-2.5 2-2.5 3.4' />
      <circle cx={12} cy={17} r={0.6} fill='currentColor' />
    </svg>
  )
}

/* ─── WorkBuddy 国际版 · 日活保活配置卡 ─── */

export function KeepaliveAside({ center }: { center: CheckinCenter }): React.ReactElement {
  const keyState = useModelApiKeys(() => callJson('GET', '/api/model-access/keys'))
  const current = center.keepalive
  const models = store.keepaliveDraft ?? current.models
  const defaults = current.defaultModels ?? []
  const dirty = store.keepaliveDraft !== null
    && (store.keepaliveDraft.length !== current.models.length
      || store.keepaliveDraft.some((item, index) => item !== current.models[index]))

  const [catalog, setCatalog] = React.useState<KeepaliveCatalogModel[]>([])
  const [catalogLoading, setCatalogLoading] = React.useState(false)
  const [catalogRefreshing, setCatalogRefreshing] = React.useState(false)
  const [catalogLoaded, setCatalogLoaded] = React.useState(false)
  const [catalogError, setCatalogError] = React.useState('')

  const [pickerOpen, setPickerOpen] = React.useState(false)
  const [search, setSearch] = React.useState('')
  const [catalogFilter, setCatalogFilter] = React.useState<'all' | 'non_reasoning'>('all')

  const loadCatalog = React.useCallback(async () => {
    setCatalogLoading(true)
    try {
      const raw = await callJson('GET', '/api/models/manage')
      setCatalog(parseCatalogModels(raw))
      setCatalogError('')
    } catch (error) {
      setCatalogError(error instanceof Error ? error.message : String(error))
    } finally {
      setCatalogLoading(false)
      setCatalogLoaded(true)
    }
  }, [])

  React.useEffect(() => {
    void loadCatalog()
  }, [loadCatalog])

  const refreshCatalog = async () => {
    if (catalogRefreshing) return
    setCatalogRefreshing(true)
    try {
      await callJson('POST', '/api/models/refresh', { providers: [PROVIDER_ID] })
      await loadCatalog()
      toast(t('已同步 WorkBuddy 国际版对话模型目录'))
    } catch (error) {
      toast(t('刷新模型目录失败：{error}', { error: error instanceof Error ? error.message : String(error) }), 'err')
    } finally {
      setCatalogRefreshing(false)
    }
  }

  const selectedKey = keyState.keys.find(item => item.id === current.apiKeyId)
  const keyLabel = selectedKey
    ? modelApiKeyLabel(selectedKey)
    : current.apiKeyId ? t('所选 API Key 已不可用') : t('选择 API Key…')

  const providerAllowed = keyAllowsProvider(selectedKey)
  const modelAllowed = (id: string) => !selectedKey || modelApiKeyAllows(selectedKey, id, PROVIDER_ID)
  const unauthorizedSelected = selectedKey ? models.filter(id => !modelAllowed(id)) : []

  const keyMissingOrInvalid = Boolean(
    keyState.error
    || (keyState.ready && !keyState.keys.length)
    || (keyState.ready && current.apiKeyId && !selectedKey)
    || !providerAllowed
    || unauthorizedSelected.length > 0,
  )

  const keySubMessage = (() => {
    if (keyState.error) return keyState.error
    if (!keyState.ready) return t('正在读取 API Key…')
    if (!keyState.keys.length) return t('没有可用的 API Key，请先在「网关 Key」页创建并启用')
    if (current.apiKeyId && !selectedKey) return t('所选 API Key 已不可用，请重新选择')
    if (!providerAllowed) return t('该 Key 未授权 WorkBuddy 国际版，请切换到有权限的 Key。')
    if (unauthorizedSelected.length > 0) {
      return t('当前 Key 未授权：{models}，请移除或切换 Key。', { models: unauthorizedSelected.join('、') })
    }
    if (current.authError && models.length > 0) return current.authError
    if (current.apiKeyDefaulted) return `${keyScopeSummary(selectedKey)} · ${t('默认使用第一把可用 Key')}`
    return keyScopeSummary(selectedKey)
  })()

  const catalogMap = React.useMemo(() => {
    const map = new Map<string, KeepaliveCatalogModel>()
    for (const item of catalog) map.set(item.id.toLowerCase(), item)
    return map
  }, [catalog])

  const nonReasoningCount = React.useMemo(
    () => catalog.filter(item => !item.isAuto && item.reasoning !== true).length,
    [catalog],
  )
  const hasReasoningSplit = nonReasoningCount > 0 && nonReasoningCount < catalog.length

  const filteredCatalog = React.useMemo(() => {
    const q = search.trim().toLowerCase()
    return catalog.filter(item => {
      if (catalogFilter === 'non_reasoning' && (item.isAuto || item.reasoning === true)) return false
      if (!q) return true
      return `${item.id} ${item.name}`.toLowerCase().includes(q)
    })
  }, [catalog, catalogFilter, search])

  const customCandidate = search.trim()
  const showCustomFallback = Boolean(customCandidate)
    && !catalog.some(item => item.id.toLowerCase() === customCandidate.toLowerCase())
    && !models.some(item => item.toLowerCase() === customCandidate.toLowerCase())

  const setDraft = (next: string[]) => patch({ keepaliveDraft: next })

  const toggleModel = (modelId: string) => {
    if (models.includes(modelId)) setDraft(models.filter(item => item !== modelId))
    else setDraft([...models, modelId])
  }

  const moveModel = (index: number, delta: -1 | 1) => {
    const target = index + delta
    if (target < 0 || target >= models.length) return
    const next = [...models]
    const [picked] = next.splice(index, 1)
    next.splice(target, 0, picked)
    setDraft(next)
  }

  const recommendedFill = React.useMemo(() => {
    if (defaults.length > 0) return defaults.filter(modelAllowed)
    return catalog
      .filter(item => !item.isAuto && item.reasoning !== true && modelAllowed(item.id))
      .slice(0, 2)
      .map(item => item.id)
  }, [defaults, catalog, selectedKey])

  const statusMeta = !providerAllowed || unauthorizedSelected.length > 0 || (keyState.ready && !selectedKey && !keyState.keys.length)
    ? { dot: 'destructive' as const, text: !providerAllowed ? t('Key 未授权') : unauthorizedSelected.length > 0 ? t('{n} 项未授权', { n: unauthorizedSelected.length }) : t('缺少 Key') }
    : models.length === 0
      ? { dot: 'warning' as const, text: t('待选模型') }
      : { dot: 'success' as const, text: t('已就绪 · {n} 个', { n: models.length }) }

  const canSave = dirty && !store.saving && providerAllowed && unauthorizedSelected.length === 0

  return (
    <TooltipProvider delay={200}>
      <section className='ck-ka-aside'>
        <div className='ck-sched-sec-head'>
          <h3 className='ck-sched-sec-title'>{t('日活保活配置')}</h3>
          <span className='ck-ka-status'>
            <StatusDot variant={statusMeta.dot} />
            <span>{statusMeta.text}</span>
          </span>
        </div>

        <Card>
          <div className='ck-ka-card-head'>
            <ProviderLogo id={PROVIDER_ID} label='WorkBuddy 国际版' />
            <div className='min-w-0 flex-1'>
              <div className='text-[13.5px] font-semibold leading-snug text-foreground'>{t('WorkBuddy 国际版')}</div>
              <div className='text-[11.5px] text-muted-foreground'>{t('日活任务使用的免费对话模型链')}</div>
            </div>
          </div>

          {/* 分区 1：调用凭证 */}
          <div className='ck-ka-section'>
            <div className='ck-ka-label-row'>
              <div className='inline-flex items-center gap-1.5'>
                <span className='ck-ka-label'>{t('调用凭证（API Key）')}</span>
                <Tooltip>
                  <TooltipTrigger
                    render={<button type='button' className='inline-flex items-center text-muted-foreground hover:text-foreground' aria-label={t('凭证说明')} />}
                  >
                    <HelpCircleIcon />
                  </TooltipTrigger>
                  <TooltipContent variant='plain'>
                    {t('模型调用使用所选 Key 的权限，日志记录 Key 名称，不保存密钥值。')}
                  </TooltipContent>
                </Tooltip>
              </div>
              <Button
                size='icon-xs'
                variant='ghost'
                aria-label={t('刷新 API Key')}
                title={t('刷新 API Key')}
                disabled={store.saving || keyState.loading}
                onClick={() => { void keyState.refresh().catch(() => {}) }}
              >
                {keyState.loading ? <Spinner className='size-3' /> : <RefreshIcon size={12} />}
              </Button>
            </div>

            <SearchableSelect
              id='keepalive-api-key'
              value={selectedKey?.id ?? ''}
              displayValue={keyLabel}
              disabled={store.saving || !keyState.ready || !keyState.keys.length}
              className='w-full'
              options={keyState.keys.map(key => ({ value: key.id, label: modelApiKeyLabel(key) }))}
              onValueChange={next => { if (next) void saveKeepaliveModels(models, next) }}
            />

            {keySubMessage ? (
              <p role={keyMissingOrInvalid ? 'status' : undefined} className={cn('m-0 mt-1.5 text-[11.5px] leading-relaxed', keyMissingOrInvalid ? 'text-destructive' : 'text-muted-foreground')}>
                {keySubMessage}
              </p>
            ) : null}
          </div>

          {/* 分区 2：保活模型选择与排序 */}
          <div className='ck-ka-section'>
            <div className='ck-ka-label-row'>
              <div className='flex items-baseline gap-1.5'>
                <span className='ck-ka-label'>{t('模型顺序')}</span>
                <span className='text-[11px] text-muted-foreground'>{t('首个成功即止')}</span>
              </div>
              <div className='flex items-center gap-1'>
                {models.length > 0 ? (
                  <Button size='xs' variant='ghost' className='text-muted-foreground' disabled={store.saving} onClick={() => setDraft([])}>
                    {t('清空')}
                  </Button>
                ) : null}
                <Popover
                  open={pickerOpen}
                  onOpenChange={open => {
                    setPickerOpen(open)
                    if (open && !catalogLoading && catalog.length === 0) void loadCatalog()
                    if (!open) setSearch('')
                  }}
                >
                  <PopoverTrigger
                    render={<Button size='xs' variant='outline' disabled={store.saving || !providerAllowed} />}
                  >
                    <PlusIcon />
                    <span>{t('选择模型')}</span>
                  </PopoverTrigger>
                  <PopoverContent align='end' className='ck-ka-picker-pop'>
                    <div className='ck-ka-picker-head'>
                      <div className='flex items-center gap-1.5'>
                        <SearchInput
                          value={search}
                          onValueChange={setSearch}
                          placeholder={t('搜索 WorkBuddy 国际版对话模型…')}
                          aria-label={t('搜索 WorkBuddy 国际版对话模型')}
                          className='min-w-0 flex-1'
                        />
                        <Button
                          size='icon-sm'
                          variant='ghost'
                          title={t('同步最新模型目录')}
                          aria-label={t('同步最新模型目录')}
                          disabled={catalogRefreshing}
                          onClick={() => void refreshCatalog()}
                        >
                          {catalogRefreshing ? <Spinner className='size-3.5' /> : <RefreshIcon size={13} />}
                        </Button>
                      </div>
                      {hasReasoningSplit ? (
                        <div className='flex items-center justify-between gap-2'>
                          <SegmentedControl<'all' | 'non_reasoning'>
                            value={catalogFilter}
                            onValueChange={setCatalogFilter}
                            aria-label={t('筛选模型类型')}
                            options={[
                              { value: 'all', label: t('全部 ({n})', { n: catalog.length }) },
                              { value: 'non_reasoning', label: t('非推理 ({n})', { n: nonReasoningCount }) },
                            ]}
                          />
                          <span className='text-[11px] text-muted-foreground tabular-nums'>{t('已选 {n}', { n: models.length })}</span>
                        </div>
                      ) : null}
                    </div>

                    <div className='ck-ka-picker-list'>
                      {catalogLoading && !catalogLoaded ? (
                        <div className='flex items-center justify-center gap-2 py-6 text-xs text-muted-foreground'>
                          <Spinner className='size-3.5' />
                          <span>{t('正在加载模型目录…')}</span>
                        </div>
                      ) : null}

                      {catalogError ? (
                        <div className='px-2.5 py-2 text-xs text-destructive'>{catalogError}</div>
                      ) : null}

                      {filteredCatalog.map(item => {
                        const rankIndex = models.indexOf(item.id)
                        const selected = rankIndex >= 0
                        const allowed = modelAllowed(item.id)
                        return (
                          <button
                            key={item.id}
                            type='button'
                            disabled={!allowed}
                            className={cn('ck-ka-picker-item', selected && 'is-selected')}
                            onClick={() => toggleModel(item.id)}
                          >
                            <div className='min-w-0 flex-1'>
                              <div className='flex items-center gap-1.5'>
                                <span className='truncate font-mono text-[12px] font-medium'>{item.id}</span>
                                {item.free ? <Badge variant='success' shape='tag'>{t('免费')}</Badge> : null}
                                {item.reasoning === true ? <Badge variant='warning' shape='tag'>{t('推理型')}</Badge> : null}
                                {item.isAuto ? <Badge variant='outline' shape='tag'>{t('默认路由')}</Badge> : null}
                                {!item.enabled ? <Badge variant='outline' shape='tag'>{t('已禁用')}</Badge> : null}
                              </div>
                              {item.name !== item.id ? (
                                <div className='mt-0.5 truncate text-[11px] text-muted-foreground'>{item.name}</div>
                              ) : null}
                            </div>
                            <div className='flex shrink-0 items-center'>
                              {!allowed ? (
                                <span className='text-[11px] text-muted-foreground'>{t('未授权')}</span>
                              ) : selected ? (
                                <Badge variant='brand' shape='tag'>
                                  <CheckIcon size={10} />
                                  {`#${rankIndex + 1}`}
                                </Badge>
                              ) : (
                                <span className='text-[11px] text-muted-foreground'>{t('选择')}</span>
                              )}
                            </div>
                          </button>
                        )
                      })}

                      {catalogLoaded && filteredCatalog.length === 0 && !showCustomFallback ? (
                        <div className='px-3 py-6 text-center text-xs text-muted-foreground'>
                          {catalog.length === 0
                            ? t('暂未同步到 WorkBuddy 国际版模型，可点右上角同步或在上方输入模型名添加。')
                            : t('没有匹配的对话模型')}
                        </div>
                      ) : null}

                      {showCustomFallback ? (
                        <button
                          type='button'
                          className='ck-ka-picker-item'
                          disabled={!modelAllowed(customCandidate)}
                          onClick={() => {
                            setDraft([...models, customCandidate])
                            setSearch('')
                          }}
                        >
                          <PlusIcon />
                          <span className='min-w-0 flex-1 truncate text-xs'>
                            {t('手动添加')} <code className='font-mono'>{customCandidate}</code>
                          </span>
                        </button>
                      ) : null}
                    </div>

                    <div className='ck-ka-picker-foot'>
                      <span>{t('来源：WorkBuddy 国际版目录 · 已过滤图片模型')}</span>
                      <Button size='xs' variant='ghost' onClick={() => setPickerOpen(false)}>{t('完成')}</Button>
                    </div>
                  </PopoverContent>
                </Popover>
              </div>
            </div>

            {models.length > 0 ? (
              <div className='ck-ka-list'>
                {models.map((modelId, index) => {
                  const meta = catalogMap.get(modelId.toLowerCase())
                  const allowed = modelAllowed(modelId)
                  return (
                    <div
                      key={modelId}
                      data-chain-index={index}
                      className={cn('ck-ka-row', !allowed && 'is-invalid')}
                    >
                      <span
                        className='ck-ka-grip'
                        role='button'
                        title={t('按住拖动调整顺序')}
                        aria-label={t('按住拖动调整顺序')}
                        onPointerDown={event => startDrag(event, models, setDraft)}
                      >
                        <GripIcon />
                      </span>
                      <span className={cn('ck-ka-rank', index === 0 && 'is-first')}>
                        {index + 1}
                      </span>
                      <div className='min-w-0 flex-1'>
                        <div className='truncate font-mono text-[12px] font-medium text-foreground' title={modelId}>
                          {modelId}
                        </div>
                        {!allowed ? (
                          <div className='text-[10.5px] text-destructive'>{t('当前 Key 未授权')}</div>
                        ) : meta?.reasoning === true ? (
                          <div className='text-[10.5px] text-warning'>{t('推理型 · 耗时偏长')}</div>
                        ) : catalogLoaded && catalog.length > 0 && !meta ? (
                          <div className='text-[10.5px] text-muted-foreground'>{t('目录外模型')}</div>
                        ) : null}
                      </div>
                      <div className='ck-ka-row-actions'>
                        <Button
                          size='icon-xs'
                          variant='ghost'
                          className='ck-ka-move'
                          disabled={store.saving || index === 0}
                          title={t('上移')}
                          aria-label={t('上移')}
                          onClick={() => moveModel(index, -1)}
                        >
                          <ArrowIcon dir='up' />
                        </Button>
                        <Button
                          size='icon-xs'
                          variant='ghost'
                          className='ck-ka-move'
                          disabled={store.saving || index === models.length - 1}
                          title={t('下移')}
                          aria-label={t('下移')}
                          onClick={() => moveModel(index, 1)}
                        >
                          <ArrowIcon dir='down' />
                        </Button>
                        <Button
                          size='icon-xs'
                          variant='ghost'
                          className='text-muted-foreground hover:text-destructive'
                          disabled={store.saving}
                          title={t('从清单里移除')}
                          aria-label={t('移除 {model}', { model: modelId })}
                          onClick={() => setDraft(models.filter((_, keep) => keep !== index))}
                        >
                          <CloseIcon />
                        </Button>
                      </div>
                    </div>
                  )
                })}
              </div>
            ) : (
              <div className='ck-ka-empty'>
                <div className='text-xs font-medium text-foreground'>{t('尚未选择保活模型')}</div>
                <p className='m-0 text-[11.5px] leading-relaxed text-muted-foreground'>
                  {defaults.length
                    ? t('清单为空，保存后将恢复缺省模型链。')
                    : t('WorkBuddy 国际版不设默认模型，请点击上方「选择模型」添加至少 1 个可用对话模型。')}
                </p>
                {recommendedFill.length > 0 ? (
                  <Button
                    size='xs'
                    variant='outline'
                    disabled={store.saving || !providerAllowed}
                    onClick={() => setDraft([...recommendedFill])}
                  >
                    {defaults.length ? t('填入缺省链') : t('一键填入推荐模型')}
                  </Button>
                ) : null}
              </div>
            )}
          </div>

          {dirty ? (
            <div className='ck-ka-save-bar'>
              <span className='text-xs font-medium text-primary-fg'>{t('模型顺序有未保存改动')}</span>
              <div className='flex items-center gap-1.5'>
                <Button size='xs' variant='ghost' disabled={store.saving} onClick={() => patch({ keepaliveDraft: null })}>
                  {t('撤销')}
                </Button>
                <Button size='xs' variant='default' disabled={!canSave} onClick={() => void saveKeepaliveModels(models)}>
                  {store.saving ? t('保存中…') : t('保存')}
                </Button>
              </div>
            </div>
          ) : (
            <div className='ck-ka-foot-note'>
              {t('建议优先选用非推理型免费对话模型，拖动可调整回退顺序；当天自动去重，重复执行不会重复加分。')}
            </div>
          )}
        </Card>
      </section>
    </TooltipProvider>
  )
}
