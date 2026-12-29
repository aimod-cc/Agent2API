import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { createRoot } from 'react-dom/client'
import {
  Badge,
  Button,
  Card,
  CardHeader,
  Checkbox,
  Popover,
  PopoverContent,
  PopoverHeader,
  PopoverTitle,
  PopoverTrigger,
  Switch,
  Table,
  TableHeader,
  TableRow,
  TableHead,
  TableBody,
  TableCell,
  TooltipProvider,
} from '@ui'
import { TableFooter, useClientPaging } from './table-shell'
import { t } from '../i18n'
import { KeyModal } from './keys/keys-modal'
import { KeyBatchModal } from './keys/keys-batch-modal'
import { CcSwitchModal } from './keys/keys-cc-switch-modal'
import { KeysFilterBar } from './keys/keys-filter-bar'
import { ConcurrencyCell, UsageCell } from './keys/keys-usage-limit'
import {
  DEFAULT_KEY_LIST_FILTERS,
  computeKeyFilterCounts,
  hasActiveKeyFilters,
  isKeyExpiringSoonAt,
  isKeyUsageNearLimit,
  matchesKeyFilters,
  type KeyListFilters,
} from '../../../ui-shared/keys-filter'
import {
  CheckIcon,
  CopyIcon,
  ExternalLinkIcon,
  EyeIcon,
  EyeOffIcon,
  InfoIcon,
  PlusIcon,
  TrashIcon,
} from './keys/keys-icons'
import {
  errorMessage,
  escapeHtml,
  formatKeyTimeShort,
  isKeyExpired,
  normalizeListMode,
  providerLabel,
  shared,
  toast,
  type Align,
  type ColSettingsHandle,
  type ColumnDecl,
  type KeyEntry,
  type KeysPayload,
  type ProviderOption,
} from './keys/keys-types'

/**
 * Agent2API · 网关 Key 页（列表 / 筛选搜索 / 并发上限 / 用量限制 / 弹窗）—— React 岛。
 * 对外接口：`window.wbKeysPanel = { load, render, visibleColumns }`。
 */

const COLUMNS: readonly ColumnDecl[] = [
  { key: 'name', label: t('名称与范围') },
  { key: 'key', label: 'Key' },
  { key: 'concurrency', label: t('并发上限'), align: 'center', legacyAlign: 'left' },
  { key: 'usage', label: t('用量限制'), align: 'center', legacyAlign: 'left' },
  { key: 'time', label: t('创建时间'), align: 'center', legacyAlign: 'left' },
  { key: 'state', label: t('启用'), align: 'center' },
  { key: 'act', label: t('操作'), align: 'right' },
]

const CELL_CLASS: Record<string, string> = {
  name: 'cell-name',
  key: 'cell-key',
  concurrency: 'cell-concurrency',
  usage: 'cell-usage',
  time: 'cell-time',
  state: 'cell-state state',
  act: 'cell-act r',
}

const SECTION = '.page[data-page="keys"]'

let colSettings: ColSettingsHandle | null = null
let onColumnsChanged: (() => void) | null = null

function visibleColumns(): (ColumnDecl & { align: Align })[] {
  if (colSettings) return colSettings.apply([...COLUMNS])
  return COLUMNS.map(column => ({ ...column, align: column.align ?? 'left' }))
}

function syncHead(): void {
  shared().wbColSettings?.syncStaticHead?.('keys', document.querySelector('table.keys-table'))
}

function setupColumns(): void {
  if (colSettings) return
  const handle = shared().wbColSettings?.register({
    id: 'keys',
    label: t('网关 Key 表'),
    schemaVersion: 2,
    columns: COLUMNS,
    mount: () => document.querySelector('.page[data-page="keys"] .panel-head .head-actions'),
    onChange: () => {
      syncHead()
      onColumnsChanged?.()
    },
  })
  if (!handle) return
  colSettings = handle
  syncHead()
}

function keysOf(payload: KeysPayload | null): KeyEntry[] {
  return Array.isArray(payload?.keys) ? payload.keys : []
}

function providersOf(payload: KeysPayload | null): ProviderOption[] {
  return Array.isArray(payload?.providers) ? payload.providers : []
}

function accountsOf(payload: KeysPayload | null) {
  return Array.isArray(payload?.accounts) ? payload.accounts : []
}

function routingGroupsOf(payload: KeysPayload | null) {
  return Array.isArray(payload?.routingGroups) ? payload.routingGroups : []
}

function modelsByProviderOf(payload: KeysPayload | null): Record<string, string[]> {
  const map = payload?.modelsByProvider
  return map && typeof map === 'object' ? map : {}
}

function accountDisplayLabel(id: string, accounts: ReturnType<typeof accountsOf>): string {
  const hit = accounts.find(item => item.id === id)
  if (!hit) return id
  const prov = t(String(hit.providerLabel ?? hit.provider ?? ''))
  const name = String(hit.name ?? '').trim() || id
  return `${prov} · ${name}`
}

function groupDisplayLabel(id: string, groups: ReturnType<typeof routingGroupsOf>): string {
  const hit = groups.find(item => item.id === id)
  return hit ? `${hit.name} (${hit.model})` : id
}

function scopeText(
  k: KeyEntry,
  accounts: ReturnType<typeof accountsOf>,
  groups: ReturnType<typeof routingGroupsOf>,
): string {
  const providers = Array.isArray(k.allowedProviders) ? k.allowedProviders : []
  const pickedAccounts = Array.isArray(k.allowedAccounts) ? k.allowedAccounts : []
  const pickedGroups = Array.isArray(k.allowedRoutingGroups) ? k.allowedRoutingGroups : []
  const models = Array.isArray(k.allowedModels) ? k.allowedModels : []
  if (!providers.length && !pickedAccounts.length && !pickedGroups.length && !models.length) {
    return t('全部提供商与模型')
  }
  const pDeny = normalizeListMode(k.providerListMode) === 'deny'
  const aDeny = normalizeListMode(k.accountListMode) === 'deny'
  const gDeny = normalizeListMode(k.routingGroupListMode) === 'deny'
  const mDeny = normalizeListMode(k.modelListMode) === 'deny'
  const parts: string[] = []
  if (pickedGroups.length) {
    if (gDeny) {
      parts.push(t('排除 {n} 个路由组', { n: pickedGroups.length }))
    } else {
      parts.push(
        pickedGroups.length === 1
          ? t('路由组：{name}', { name: groupDisplayLabel(pickedGroups[0], groups) })
          : t('{n} 个路由组', { n: pickedGroups.length }),
      )
    }
  }
  if (providers.length) {
    const names = providers.map(providerLabel).join(t('、'))
    parts.push(pDeny ? t('排除 {names}', { names }) : names)
  }
  if (pickedAccounts.length) {
    if (aDeny) {
      parts.push(t('排除 {n} 个账号', { n: pickedAccounts.length }))
    } else {
      parts.push(
        pickedAccounts.length === 1
          ? accountDisplayLabel(pickedAccounts[0], accounts)
          : t('{n} 个账号', { n: pickedAccounts.length }),
      )
    }
  }
  if (models.length) {
    parts.push(mDeny ? t('排除 {n} 个模型', { n: models.length }) : t('{n} 个模型', { n: models.length }))
  }
  return parts.join(' · ')
}

function scopeTitle(
  k: KeyEntry,
  accounts: ReturnType<typeof accountsOf>,
  groups: ReturnType<typeof routingGroupsOf>,
): string {
  const providers = Array.isArray(k.allowedProviders) ? k.allowedProviders : []
  const pickedAccounts = Array.isArray(k.allowedAccounts) ? k.allowedAccounts : []
  const pickedGroups = Array.isArray(k.allowedRoutingGroups) ? k.allowedRoutingGroups : []
  const models = Array.isArray(k.allowedModels) ? k.allowedModels : []
  if (!providers.length && !pickedAccounts.length && !pickedGroups.length && !models.length) {
    return t('不限制访问范围：可用全部提供商与全部对外模型')
  }
  const pDeny = normalizeListMode(k.providerListMode) === 'deny'
  const aDeny = normalizeListMode(k.accountListMode) === 'deny'
  const gDeny = normalizeListMode(k.routingGroupListMode) === 'deny'
  const mDeny = normalizeListMode(k.modelListMode) === 'deny'
  const lines: string[] = []
  if (pickedGroups.length) {
    const names = pickedGroups.map(id => groupDisplayLabel(id, groups)).join(t('、'))
    lines.push(gDeny ? t('排除路由组：{names}', { names }) : t('绑定路由组：{names}', { names }))
  }
  if (providers.length) {
    const names = providers.map(providerLabel).join(t('、'))
    lines.push(pDeny ? t('排除提供商：{names}', { names }) : t('可用提供商：{names}', { names }))
  }
  if (pickedAccounts.length) {
    const names = pickedAccounts.map(id => accountDisplayLabel(id, accounts)).join(t('、'))
    lines.push(aDeny ? t('排除账号：{names}', { names }) : t('指定账号：{names}', { names }))
  }
  if (models.length) {
    const names = models.join(t('、'))
    lines.push(mDeny ? t('排除模型：{names}', { names }) : t('可用模型：{names}', { names }))
  }
  return lines.join('\n')
}

type PageHandle = {
  load(): Promise<void>
  render(): void
}

let handle: PageHandle | null = null

async function load(): Promise<void> {
  await handle?.load()
}

function render(): void {
  handle?.render()
}

function KeysPage() {
  const [data, setData] = React.useState<KeysPayload | null>(null)
  const [filters, setFilters] = React.useState<KeyListFilters>(DEFAULT_KEY_LIST_FILTERS)
  const [query, setQuery] = React.useState('')
  const [revealed, setRevealed] = React.useState<ReadonlySet<string>>(() => new Set())
  const [copiedId, setCopiedId] = React.useState<string | null>(null)
  const [pending, setPending] = React.useState<ReadonlySet<string>>(() => new Set())
  const [modal, setModal] = React.useState<{ key: KeyEntry | null } | null>(null)
  const [batchModalOpen, setBatchModalOpen] = React.useState(false)
  const [batchBusy, setBatchBusy] = React.useState(false)
  const [selectedIds, setSelectedIds] = React.useState<ReadonlySet<string>>(() => new Set())
  const [ccSwitchKey, setCcSwitchKey] = React.useState<KeyEntry | null>(null)
  const [, setVersion] = React.useState(0)

  const pendingRef = React.useRef<Set<string>>(new Set())
  const loadingRef = React.useRef(false)

  const applyData = React.useCallback((next: KeysPayload | null) => {
    setData(next)
  }, [])

  const accept = React.useCallback((next: KeysPayload | null | undefined) => {
    if (next && Array.isArray(next.keys)) applyData(next)
  }, [applyData])

  const loadPanel = React.useCallback(async (): Promise<void> => {
    if (loadingRef.current) return
    loadingRef.current = true
    try {
      const api = shared().workbuddyDesktop
      if (!api) throw new Error(t('后端桥不可用'))
      applyData((await api.getKeys()) ?? null)
    } catch (error) {
      toast(t('读取 Key 列表失败：{reason}', { reason: errorMessage(error) }), 'err')
    } finally {
      loadingRef.current = false
    }
  }, [applyData])

  async function runRowAction(
    id: string,
    run: () => Promise<KeysPayload | null | undefined>,
    doneText?: string,
  ): Promise<void> {
    if (pendingRef.current.has(id)) return
    pendingRef.current.add(id)
    setPending(new Set(pendingRef.current))
    try {
      accept(await run())
      if (doneText) toast(doneText)
    } catch (error) {
      toast(t('操作失败：{reason}', { reason: errorMessage(error) }), 'err')
    } finally {
      pendingRef.current.delete(id)
      setPending(new Set(pendingRef.current))
    }
  }

  function toggleReveal(id: string): void {
    setRevealed(prev => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  function markCopied(id: string): void {
    setCopiedId(id)
    window.setTimeout(() => {
      setCopiedId(cur => (cur === id ? null : cur))
    }, 1500)
  }

  async function removeKey(k: KeyEntry): Promise<void> {
    const api = shared().workbuddyDesktop
    const ask = shared().wbConfirm?.ask
    if (!api || !ask) return
    const label = escapeHtml(k.name || k.masked || k.id)
    const confirmed = await ask({
      title: t('删除网关 Key'),
      html: t('确定删除 Key「<strong>{name}</strong>」？使用它的客户端会立刻无法访问。', { name: label }),
      okText: t('删除'),
      okClass: 'danger',
    })
    if (!confirmed) return
    void runRowAction(k.id, () => api.deleteKey(k.id), t('Key 已删除'))
  }

  function toggleEnabled(k: KeyEntry, next: boolean): void {
    const api = shared().workbuddyDesktop
    if (!api) return
    void runRowAction(
      k.id,
      () => api.updateKey(k.id, { enabled: next }),
      next ? t('Key 已启用') : t('Key 已停用'),
    )
  }

  async function cloneKey(k: KeyEntry): Promise<void> {
    const api = shared().workbuddyDesktop
    if (!api?.cloneKey) return
    if (pendingRef.current.has(k.id)) return
    pendingRef.current.add(k.id)
    setPending(new Set(pendingRef.current))
    try {
      const next = await api.cloneKey(k.id)
      accept(next)
      const createdName = next?.created?.name?.trim()
      toast(
        createdName
          ? t('已克隆为「{name}」', { name: createdName })
          : t('Key 已克隆'),
      )
    } catch (error) {
      toast(t('克隆失败：{reason}', { reason: errorMessage(error) }), 'err')
    } finally {
      pendingRef.current.delete(k.id)
      setPending(new Set(pendingRef.current))
    }
  }

  React.useLayoutEffect(() => {
    handle = {
      load: loadPanel,
      render: () => setVersion(version => version + 1),
    }
    onColumnsChanged = () => setVersion(version => version + 1)
    setupColumns()
    syncHead()
    setVersion(version => version + 1)
    return () => {
      handle = null
      onColumnsChanged = null
    }
  }, [loadPanel])

  React.useEffect(() => {
    if (shared().wbApp?.currentPage === 'keys') void loadPanel()
  }, [loadPanel])

  React.useEffect(() => {
    shared().wbApp?.renderTopbarStatus?.()
  }, [data])

  const keys = keysOf(data)
  const accountsList = accountsOf(data)
  const routingGroupsList = routingGroupsOf(data)
  const enabledCount = data?.usableKeyCount ?? keys.filter(item => item.enabled !== false).length
  const activeCount = keys.filter(item => item.enabled !== false).length
  const totalInFlight = keys.reduce(
    (sum, item) => sum + (item.enabled !== false ? Math.max(0, item.inFlight ?? 0) : 0),
    0,
  )

  const queryMatched = React.useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return keys
    return keys.filter(item => {
      const providers = Array.isArray(item.allowedProviders) ? item.allowedProviders.map(providerLabel) : []
      const accts = Array.isArray(item.allowedAccounts) ? item.allowedAccounts.map(id => accountDisplayLabel(id, accountsList)) : []
      const groups = Array.isArray(item.allowedRoutingGroups) ? item.allowedRoutingGroups.map(id => groupDisplayLabel(id, routingGroupsList)) : []
      const models = Array.isArray(item.allowedModels) ? item.allowedModels : []
      const hay = [item.name, item.key, item.masked, ...providers, ...accts, ...groups, ...models]
        .filter(Boolean)
        .join(' ')
        .toLowerCase()
      return hay.includes(q)
    })
  }, [keys, accountsList, routingGroupsList, query])

  const filterNow = React.useMemo(() => Date.now(), [data, filters, query])
  const filterCounts = React.useMemo(
    () => computeKeyFilterCounts(queryMatched, filters, filterNow),
    [queryMatched, filters, filterNow],
  )
  const filtered = React.useMemo(
    () => queryMatched.filter(item => matchesKeyFilters(item, filters, filterNow)),
    [queryMatched, filters, filterNow],
  )
  const hasFiltersOrQuery = hasActiveKeyFilters(filters) || Boolean(query.trim())

  React.useEffect(() => {
    setSelectedIds(prev => {
      if (prev.size === 0) return prev
      const validIds = new Set(keys.map(item => item.id))
      let changed = false
      const next = new Set<string>()
      prev.forEach(id => {
        if (validIds.has(id)) next.add(id)
        else changed = true
      })
      return changed ? next : prev
    })
  }, [keys])

  const paging = useClientPaging(filtered.length, 'keys')
  const list = paging.paged ? paging.slice(filtered) : filtered
  const visibleIds = React.useMemo(() => list.map(item => item.id), [list])
  const allVisibleSelected = visibleIds.length > 0 && visibleIds.every(id => selectedIds.has(id))
  const someVisibleSelected = visibleIds.some(id => selectedIds.has(id))
  const selectedEntries = React.useMemo(
    () => keys.filter(item => selectedIds.has(item.id)),
    [keys, selectedIds],
  )
  const hiddenSelectedCount = React.useMemo(() => {
    const visibleSet = new Set(visibleIds)
    let count = 0
    selectedIds.forEach(id => { if (!visibleSet.has(id)) count += 1 })
    return count
  }, [selectedIds, visibleIds])

  function toggleSelectAllVisible(checked: boolean): void {
    setSelectedIds(prev => {
      const next = new Set(prev)
      for (const id of visibleIds) {
        if (checked) next.add(id)
        else next.delete(id)
      }
      return next
    })
  }

  function toggleSelectRow(id: string, checked: boolean): void {
    setSelectedIds(prev => {
      const next = new Set(prev)
      if (checked) next.add(id)
      else next.delete(id)
      return next
    })
  }

  async function batchToggleEnabled(enable: boolean): Promise<void> {
    const api = shared().workbuddyDesktop
    if (!api || batchBusy || selectedEntries.length === 0) return
    setBatchBusy(true)
    let latest: KeysPayload | null | undefined = null
    let ok = 0
    let fail = 0
    let firstErr = ''
    try {
      for (const entry of selectedEntries) {
        try {
          latest = await api.updateKey(entry.id, { enabled: enable })
          ok += 1
        } catch (err) {
          fail += 1
          if (!firstErr) firstErr = errorMessage(err)
        }
      }
      if (latest) accept(latest)
      else if (ok > 0) await loadPanel()
      if (fail > 0) {
        toast(
          t('已{act} {ok} 把 Key，{fail} 把失败：{reason}', {
            act: enable ? t('启用') : t('停用'),
            ok,
            fail,
            reason: firstErr,
          }),
          'err',
        )
      } else if (ok > 0) {
        toast(
          enable
            ? t('已批量启用 {n} 把 Key', { n: ok })
            : t('已批量停用 {n} 把 Key', { n: ok }),
        )
      }
    } finally {
      setBatchBusy(false)
    }
  }
  const columns = visibleColumns()
  const hasUsableKey = enabledCount > 0
  const badgeText = hasUsableKey
    ? t('已启用鉴权 · {n} 把 Key 生效', { n: enabledCount })
    : t('没有可用的 API Key，请先在「网关 Key」页创建并启用')

  function cell(columnKey: string, k: KeyEntry, busyRow: boolean): React.ReactNode {
    const enabled = k.enabled !== false
    const expired = isKeyExpired(k)
    const expiringSoon = !expired && isKeyExpiringSoonAt(k, filterNow)
    const nearLimit = isKeyUsageNearLimit(k)
    switch (columnKey) {
      case 'name': {
        const hasScope = (k.allowedProviders?.length ?? 0) > 0
          || (k.allowedAccounts?.length ?? 0) > 0
          || (k.allowedRoutingGroups?.length ?? 0) > 0
          || (k.allowedModels?.length ?? 0) > 0
        return (
          <div className='keys-name-cell'>
            <div className='keys-name-row'>
              <span className='keys-name-text' title={k.name || t('未命名')}>
                {k.name || t('未命名')}
              </span>
              {!enabled ? (
                <Badge shape='tag' variant='outline' className='px-1.5 text-[10px]'>
                  {t('已停用')}
                </Badge>
              ) : null}
              {expired ? (
                <Badge shape='tag' variant='warning' className='px-1.5 text-[10px]'>
                  {t('已过期')}
                </Badge>
              ) : expiringSoon ? (
                <Badge shape='tag' variant='warning' className='px-1.5 text-[10px]'>
                  {t('即将到期')}
                </Badge>
              ) : null}
              {nearLimit ? (
                <Badge shape='tag' variant='warning' className='px-1.5 text-[10px]'>
                  {t('即将超限')}
                </Badge>
              ) : null}
            </div>
            <div className={`keys-scope-line ${hasScope ? 'is-limited' : ''}`} title={scopeTitle(k, accountsList, routingGroupsList)}>
              {hasScope ? <span className='keys-scope-dot' /> : null}
              <span className='truncate'>{scopeText(k, accountsList, routingGroupsList)}</span>
            </div>
          </div>
        )
      }
      case 'key': {
        const shown = revealed.has(k.id)
        const copied = copiedId === k.id
        const display = shown ? (k.key || k.masked || '') : (k.masked || k.key || '')
        return (
          <div className='keycell'>
            <button
              type='button'
              className='keys-key-code'
              data-copy={k.key}
              title={t('点击复制完整 Key')}
              onClick={() => markCopied(k.id)}
            >
              {display}
            </button>
            <div className='keys-key-btns'>
              <Button
                size='icon-xs'
                variant='ghost'
                aria-label={shown ? t('隐藏') : t('显示')}
                title={shown ? t('隐藏') : t('显示')}
                onClick={() => toggleReveal(k.id)}
              >
                {shown ? <EyeOffIcon size={13.5} /> : <EyeIcon size={13.5} />}
              </Button>
              <Button
                size='icon-xs'
                variant='ghost'
                data-copy={k.key}
                className={copied ? 'text-success' : ''}
                aria-label={t('复制 Key')}
                title={copied ? t('已复制') : t('复制 Key')}
                onClick={() => markCopied(k.id)}
              >
                {copied ? <CheckIcon size={13.5} /> : <CopyIcon size={13.5} />}
              </Button>
            </div>
          </div>
        )
      }
      case 'concurrency':
        return <ConcurrencyCell entry={k} />
      case 'usage':
        return <UsageCell entry={k} />
      case 'time': {
        const full = k.createdAt ? shared().wbApp?.formatTime?.(k.createdAt) : ''
        const expiryText = k.expiresAt ? formatKeyTimeShort(k.expiresAt) : ''
        return (
          <div className='keys-time-cell'>
            <span className='keys-time-text' title={full || undefined}>
              {formatKeyTimeShort(k.createdAt)}
            </span>
            {expiryText ? (
              <span className={`keys-time-sub ${expired ? 'is-expired' : expiringSoon ? 'is-expiring' : ''}`}>
                {expired ? t('已过期 {time}', { time: expiryText }) : t('到期 {time}', { time: expiryText })}
              </span>
            ) : null}
          </div>
        )
      }
      case 'state':
        return (
          <div className='inline-flex justify-center'>
            <Switch
              checked={enabled}
              disabled={busyRow}
              aria-label={t('启用「{name}」', { name: k.name || t('未命名') })}
              onCheckedChange={next => toggleEnabled(k, next)}
            />
          </div>
        )
      case 'act':
        return (
          <div className='row-actions'>
            <Button
              size='sm'
              variant='ghost'
              disabled={busyRow || !enabled || expired || !k.key}
              title={
                !enabled
                  ? t('请先启用此 Key 再导入')
                  : expired
                    ? t('此 Key 已过期，请先延长有效期')
                    : t('一键导入到 CC Switch')
              }
              onClick={() => setCcSwitchKey(k)}
            >
              <ExternalLinkIcon size={13} />
              CC Switch
            </Button>
            <Button
              size='sm'
              variant='ghost'
              disabled={busyRow}
              title={t('一键克隆为新 Key（继承全部配置）')}
              onClick={() => void cloneKey(k)}
            >
              {t('克隆')}
            </Button>
            <Button size='sm' variant='ghost' disabled={busyRow} onClick={() => setModal({ key: k })}>
              {t('编辑')}
            </Button>
            <Button
              size='icon-sm'
              variant='ghost'
              className='keys-del-btn'
              disabled={busyRow}
              aria-label={t('删除')}
              title={t('删除')}
              onClick={() => void removeKey(k)}
            >
              <TrashIcon size={13.5} />
            </Button>
          </div>
        )
      default:
        return null
    }
  }

  return (
    <TooltipProvider delay={240}>
      <Card render={<section />} className='panel keys-panel'>
        {/* 保留隐藏的 #keys-status，供全局顶栏状态胶囊读取（避免页面内与顶栏重复展示两枚绿色胶囊） */}
        <span id='keys-status' hidden data-tone={hasUsableKey ? 'ok' : 'warn'}>
          {badgeText}
        </span>

        <CardHeader className='panel-head keys-panel-head'>
          <div className='keys-titlebar'>
            <div className='keys-title-group'>
              <h2>{t('API Key 列表')}</h2>
              <span className='keys-meta'>
                {t('共')} <b>{keys.length}</b> {t('把')} · <b>{activeCount}</b> {t('启用')}
                {totalInFlight > 0 ? (
                  <>
                    {' '}· {t('运行中')} <b className='text-primary-fg'>{totalInFlight}</b> {t('并发')}
                  </>
                ) : null}
              </span>
            </div>

            <div className='head-actions'>
              <Button variant='default' onClick={() => setModal({ key: null })}>
                <PlusIcon size={14} />
                {t('新建 Key')}
              </Button>
            </div>
          </div>

          <KeysFilterBar
            filters={filters}
            counts={filterCounts}
            query={query}
            onFiltersChange={next => {
              setFilters(next)
              paging.goto(1)
            }}
            onQueryChange={next => {
              setQuery(next)
              paging.goto(1)
            }}
            onReset={() => {
              setFilters(DEFAULT_KEY_LIST_FILTERS)
              paging.goto(1)
            }}
          />

          {selectedEntries.length > 0 ? (
            <div className='keys-batch-bar'>
              <div className='keys-batch-left'>
                <span className='keys-batch-count'>
                  {t('已选')} <b>{selectedEntries.length}</b> {t('把 Key')}
                </span>
                {hiddenSelectedCount > 0 ? (
                  <Badge shape='tag' variant='outline'>
                    {t('另有 {n} 把不在当前页或已筛选隐藏，仍参与操作', { n: hiddenSelectedCount })}
                  </Badge>
                ) : (
                  <span className='keys-batch-hint'>
                    {t('仅覆盖改动项，未改动配置保留各 Key 原值')}
                  </span>
                )}
              </div>
              <div className='keys-batch-actions'>
                <Button
                  size='sm'
                  variant='default'
                  disabled={batchBusy}
                  onClick={() => setBatchModalOpen(true)}
                >
                  {t('批量编辑 ({n})', { n: selectedEntries.length })}
                </Button>
                <Button
                  size='sm'
                  variant='outline'
                  disabled={batchBusy}
                  onClick={() => void batchToggleEnabled(true)}
                >
                  {t('批量启用')}
                </Button>
                <Button
                  size='sm'
                  variant='outline'
                  disabled={batchBusy}
                  onClick={() => void batchToggleEnabled(false)}
                >
                  {t('批量停用')}
                </Button>
                <Button
                  size='sm'
                  variant='ghost'
                  disabled={batchBusy}
                  onClick={() => setSelectedIds(new Set())}
                >
                  {t('取消选择')}
                </Button>
              </div>
            </div>
          ) : null}
        </CardHeader>

        <div className='models-table-wrap'>
          <Table container={false} className='models-table keys-table'>
            <colgroup>
              <col className='k-check' />
              <col className='k-name' data-col='name' />
              <col className='k-key' data-col='key' />
              <col className='k-concurrency' data-col='concurrency' />
              <col className='k-usage' data-col='usage' />
              <col className='k-time' data-col='time' />
              <col className='k-state' data-col='state' />
              <col className='k-act' data-col='act' />
            </colgroup>
            <TableHeader>
              <TableRow>
                <TableHead className='cell-check ta-center'>
                  <Checkbox
                    checked={allVisibleSelected}
                    indeterminate={!allVisibleSelected && someVisibleSelected}
                    disabled={visibleIds.length === 0 || batchBusy}
                    aria-label={t('全选当前页 Key')}
                    onCheckedChange={next => toggleSelectAllVisible(Boolean(next))}
                  />
                </TableHead>
                <TableHead data-col='name'>{t('名称与范围')}</TableHead>
                <TableHead data-col='key'>Key</TableHead>
                <TableHead data-col='concurrency'>{t('并发上限')}</TableHead>
                <TableHead data-col='usage'>{t('用量限制')}</TableHead>
                <TableHead data-col='time'>{t('创建时间')}</TableHead>
                <TableHead data-col='state'>{t('启用')}</TableHead>
                <TableHead data-col='act'>{t('操作')}</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {list.length ? list.map(k => {
                const busyRow = pending.has(k.id) || batchBusy
                const enabled = k.enabled !== false
                const selected = selectedIds.has(k.id)
                return (
                  <TableRow
                    key={k.id}
                    className={(enabled ? '' : 'off ') + (selected ? 'is-selected' : '')}
                    data-id={k.id}
                  >
                    <TableCell className='cell-check ta-center'>
                      <Checkbox
                        checked={selected}
                        disabled={batchBusy}
                        aria-label={t('选择「{name}」', { name: k.name || k.masked || t('未命名') })}
                        onCheckedChange={next => toggleSelectRow(k.id, Boolean(next))}
                      />
                    </TableCell>
                    {columns.map(column => (
                      <TableCell key={column.key} className={`${CELL_CLASS[column.key] ?? ''} ta-${column.align}`}>
                        {cell(column.key, k, busyRow)}
                      </TableCell>
                    ))}
                  </TableRow>
                )
              }) : (
                <TableRow>
                  <TableCell colSpan={columns.length + 1} className='empty'>
                    {!data
                      ? t('加载中…')
                      : keys.length === 0
                        ? t('没有可用的 API Key，请先在「网关 Key」页创建并启用')
                        : (
                          <div className='inline-flex flex-col items-center gap-2'>
                            <span>{t('没有符合当前筛选条件的 Key')}</span>
                            {hasFiltersOrQuery ? (
                              <Button
                                size='xs'
                                variant='outline'
                                onClick={() => {
                                  setFilters(DEFAULT_KEY_LIST_FILTERS)
                                  setQuery('')
                                  paging.goto(1)
                                }}
                              >
                                {t('重置筛选')}
                              </Button>
                            ) : null}
                          </div>
                        )}
                  </TableCell>
                </TableRow>
              )}
            </TableBody>
          </Table>
        </div>

        <TableFooter
          leading={(
            <div className='keys-foot-lead'>
              <span>
                {t('请求头支持 ')}
                <code>{'Authorization: Bearer <key>'}</code>
                {t(' 或 ')}
                <code>{'x-api-key'}</code>
              </span>
              <Popover>
                <PopoverTrigger
                  render={
                    <Button
                      size='xs'
                      variant='ghost'
                      className='h-[22px] gap-1 px-1.5 text-[11.5px] text-muted-foreground hover:text-foreground'
                    />
                  }
                >
                  <InfoIcon size={12.5} />
                  {t('规则说明')}
                </PopoverTrigger>
                <PopoverContent align='start' side='top' className='w-[360px]'>
                  <PopoverHeader>
                    <PopoverTitle>{t('网关 Key 使用与限流说明')}</PopoverTitle>
                  </PopoverHeader>
                  <div className='flex flex-col gap-2.5 p-3.5 text-[12px] leading-relaxed text-subtle'>
                    <div>
                      <div className='font-semibold text-foreground'>{t('1. 鉴权与受限边界')}</div>
                      <div>{t('修改、停用或删除后立即生效；模型测试、助手和日活保活必须选择 Key，受限 Key 不能访问管理接口。')}</div>
                    </div>
                    <div>
                      <div className='font-semibold text-foreground'>{t('2. 最大并发拦截（429）')}</div>
                      <div>{t('限制同一时刻最多同时处理的请求数。超出后直接返回 429 并提示当前并发，不发往上游、不扣用量额度。')}</div>
                    </div>
                    <div>
                      <div className='font-semibold text-foreground'>{t('3. 周期用量与范围')}</div>
                      <div>{t('日 / 周 / 月限额按本地时间自动重置，累计上限需手动清零；同时限制提供商与模型时需同时满足。')}</div>
                    </div>
                  </div>
                </PopoverContent>
              </Popover>
            </div>
          )}
          total={filtered.length}
          range={paging.paged ? { start: paging.rangeStart, end: paging.rangeEnd } : null}
          page={paging.page}
          pageCount={paging.pageCount}
          size={paging.size}
          onSizeChange={paging.setSize}
          onPageChange={paging.goto}
        />

        {modal ? (
          <KeyModal
            target={modal.key}
            providers={providersOf(data)}
            accounts={accountsList}
            routingGroups={routingGroupsList}
            modelsByProvider={modelsByProviderOf(data)}
            onClose={() => setModal(null)}
            onSaved={(next, revealId) => {
              if (revealId) setRevealed(prev => new Set(prev).add(revealId))
              accept(next)
            }}
          />
        ) : null}

        {batchModalOpen && selectedEntries.length > 0 ? (
          <KeyBatchModal
            targets={selectedEntries}
            providers={providersOf(data)}
            accounts={accountsList}
            routingGroups={routingGroupsList}
            modelsByProvider={modelsByProviderOf(data)}
            onClose={() => setBatchModalOpen(false)}
            onSaved={(next, summary) => {
              accept(next)
              if (summary.failed === 0) {
                toast(
                  summary.skipped && summary.skipped > 0
                    ? t('已批量更新 {n} 把 Key 的「{fields}」，跳过 {skip} 把无变更 Key', {
                        n: summary.updated,
                        fields: summary.fields.join(t('、')),
                        skip: summary.skipped,
                      })
                    : t('已批量更新 {n} 把 Key 的「{fields}」，其余配置保持原值', {
                        n: summary.updated,
                        fields: summary.fields.join(t('、')),
                      }),
                )
              }
            }}
          />
        ) : null}

        {ccSwitchKey ? (
          <CcSwitchModal
            entry={ccSwitchKey}
            scopeSummary={scopeText(ccSwitchKey, accountsList, routingGroupsList)}
            routingGroups={routingGroupsList}
            accounts={accountsList}
            modelsByProvider={modelsByProviderOf(data)}
            onClose={() => setCcSwitchKey(null)}
          />
        ) : null}
      </Card>
    </TooltipProvider>
  )
}

let mounted = false

function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(SECTION)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='KeysPage'>
      <KeysPage />
    </IslandErrorBoundary>,
  )
}

mountOnPage('keys', SECTION, mount)

declare global {
  interface Window {
    wbKeysPanel?: {
      load(): Promise<void>
      render(): void
      visibleColumns(): (ColumnDecl & { align: Align })[]
    }
  }
}

window.wbKeysPanel = { load, render, visibleColumns }
