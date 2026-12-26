

import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { flushSync } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { t } from '../i18n'
import {
  Badge, Button, Card, Checkbox, Empty, Label, ResponsiveSheet, SearchInput,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Table, Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, cn, useMediaQuery,
} from '@ui'
import {
  AccountsStatusLimitFilters, AccountsToolbarMeasureProbe, useAccountsToolbarCompact,
} from './accounts-toolbar-filters'
import { SearchableSelect } from '../../../ui-shared/searchable-select'
import { TableFooter, useClientPaging } from './table-shell'
import { useAccountsList } from './accounts-list-hook'
import { accountDetailsRevision } from './accounts-list-api'
import { accountBalanceEventsRevision, accountListSignature, startAccountEvents } from './accounts-realtime'
import { AccountsListBody } from './accounts-list-body'
import { AccountsGroupOrder } from './accounts-group-order'
import { shared, toast, type AccountRecord, type ColSettingsHandle } from './accounts-shared'
import { isDesktopAccount, providerOf, supportsUsage } from './accounts-domain'
import { ACCOUNT_COLUMNS, bindColumnGrips, resolvedColumnWidths, syncTableLayout, tableLayoutStyle } from './accounts-columns'
import { compareByDailyBurnDesc, dailyBurnRevision } from './accounts-daily-burn'
import {
  allAccounts, accountUsageRevision, accountBalanceRevision, bump, clearFilter, dismissUsageBatch,
  ensureProxyPoolOptions, failedUsageAccountIds, filterActive, findAccount, getStore, groupSortRules, groupView,
  hiddenAccounts, installAccountsApi, normalizeGroupFilter, normalizeProviderFilter, openBatchDialog,
  providerGroupOf, providerGroups, providerSummaryList,
  queryAllUsage, queryFailedUsage, querySelectedUsage, cancelAllUsage, refreshList, reorderQueue,
  seats, segmentCounts, setAllGroupsCollapsed, setAllPicked, setGroupFilter, setProviderFilter, setSearchFilter,
  setSegmentFilter, setTagFilter, setUsageFailedOnly, snapshot, subscribe, subscribeProxyPool,
  syncGroupTotalPreference, tokenUsageOf, usageEntryOf, usageFailureStatusOf, GROUP_TOTAL_FILTERED_KEY,
} from './accounts-data'
import { TableHead } from './accounts-panels'
import { computeBatchMetrics } from './accounts-usage-feedback'
import { ToolbarUsageCapsule } from './accounts-usage-batch-capsule'
import { AccountTableRow } from './accounts-table-row'
import {
  AccountsColdSkeleton, AccountsLoadingRail, AccountsSyncBadge, useAccountLoadingSignals,
} from './accounts-loading-skeleton'
import { bindQueueDrag, type QueueDrop } from './accounts-queue-drag'
import { DesktopLaunchRecovery } from './accounts-desktop-recovery'
import { AccountsDialogs } from './accounts-dialogs'
import { TagsDialog } from './accounts-tags-dialog'
import { tagDefinitions } from './accounts-tags'
import { AccountWarmupBanner } from './accounts-warmup'
import { HiddenAccountsDrawer, HiddenAccountsEmptyNote, HiddenAccountsEntry, type HiddenAccountsDrawerHandle } from './accounts-hidden-notice'
import { activeGroupSortRules, manualOrderBlockedMessage } from './accounts-group-settings'
import { useConnectionBannerState } from '../connection-status'
import { AccountsColdErrorState, AccountsErrorFloatingBanner } from './accounts-error-banner'

/** 列设置的句柄（注册在挂载后的布局 effect 里，见下方说明） */
let colHandle: ColSettingsHandle | null = null
/** 列设置是否已经登记过（登记只做一次：它是全局注册表，重复登记会插出第二颗齿轮） */
let colSettingsRegistered = false
/**
 * 登记的重试定时器。
 *
 * 为什么需要重试：本岛的首帧是 `flushSync` 同步提交的（为了让 add-account-modal 在
 * **模块求值期**就能查到「添加账号」那颗按钮），而布局 effect 就挂在那次同步提交上 ——
 * 那一刻本模块还排在 `table-col-settings.tsx` 前面，`window.wbColSettings` 尚未挂上，
 * 一次性登记会静默落空、齿轮永远不出现（旧实现是加载期注册，没有这个时序问题）。
 * 所以拿不到就隔一拍再试，直到组件卸载。
 */
let colSettingsRetry = 0
/** 表格元素（静态表头的就地重排要用它；由 <table ref> 写入） */
let tableEl: HTMLTableElement | null = null
/** 表头已经同步过的「表格在不在 + 可见列与对齐」签名：只有它变了才重排表头（见 syncHead） */
let headSignature = ''

/** 当前可见列（顺序即配置顺序；列设置未就绪时按默认显隐兜底，避免首帧闪出隐藏列） */
function visibleColumns(): Array<(typeof ACCOUNT_COLUMNS)[number] & { align: 'left' | 'center' | 'right' }> {
  return colHandle ? colHandle.apply(ACCOUNT_COLUMNS) : ACCOUNT_COLUMNS.filter(column => column.visible !== false)
}

/** 触发一次重绘（store 换快照 → 订阅者重画） */
function requestRender(): void {
  window.wbAccountsView?.render?.()
}

/**
 * 表头就地重排（顺序 / 显隐 / 对齐）+ 把列宽把手挪到「不是最后一列」的格子上。
 *
 * 签名比对是必需的：这个方法要在**每次**提交后检查（注册完成、加载完成、配置变化都
 * 会改签名），而 `syncStaticHead` 内部是 `appendChild` 逐列移动既有元素 —— 无谓地每
 * 2 秒（连接数轮询）重排一次会不断产生 DOM 变动记录。
 */
function syncHead(): void {
  const columns = visibleColumns()
  const headerAlign = colHandle?.headerAlign?.() || 'center'
  const signature = `${tableEl ? 'T' : 'F'}|${headerAlign}|${columns.map(column => `${column.key}:${column.align}`).join('|')}`
  if (signature === headSignature) return
  headSignature = signature
  shared().wbColSettings?.syncStaticHead('accounts', tableEl)
  // 末列把手往里让 4px（col-grip-end，right: 0），既能拖动最后一列又不会在表格右缘顶出横向滚动条。
  const ths = [...(tableEl?.querySelectorAll('thead th') || [])]
  ths.forEach((th, index) => {
    const grip = th.querySelector('.col-grip') as HTMLElement | null
    if (!grip) return
    grip.style.display = ''
    grip.classList.toggle('col-grip-end', index === ths.length - 1)
  })
  syncTableLayout(tableEl)
}

/** 轻量刷新图标（工具栏桌面端紧凑图标按钮使用） */
function ToolbarRefreshIcon({ spinning }: { spinning: boolean }) {
  return (
    <svg
      width='14'
      height='14'
      viewBox='0 0 16 16'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.55'
      strokeLinecap='round'
      strokeLinejoin='round'
      className={cn(spinning && 'animate-spin')}
      aria-hidden='true'
    >
      <path d='M13.2 8a5.2 5.2 0 1 1-1.3-3.45' />
      <path d='M13.2 2.9v2.3h-2.3' />
    </svg>
  )
}

/* ─── 页面 ─────────────────────────────────── */

function AccountsPage() {
  const store = React.useSyncExternalStore(subscribe, getStore)
  const listRef = React.useRef<HTMLDivElement | null>(null)
  const [tableContainerWidth, setTableContainerWidth] = React.useState(0)
  /** 登记列设置之后强制重画一次用的本地计数器（不依赖 store 订阅的时序，见下） */
  const [, forceTick] = React.useReducer((tick: number) => tick + 1, 0)

  const snapshotData = snapshot()
  const loaded = Boolean(snapshotData)
  const usageRevision = accountUsageRevision()
  const all = allAccounts()
  const listSignature = React.useMemo(() => accountListSignature(all), [all])
  const listRevision = `${accountDetailsRevision()}:${listSignature}`
  const balanceRevision = accountBalanceRevision() + accountBalanceEventsRevision()
  const hidden = React.useMemo(() => hiddenAccounts(), [snapshotData])
  const hiddenDrawerRef = React.useRef<HiddenAccountsDrawerHandle>(null)
  const openHiddenAccounts = React.useCallback(() => hiddenDrawerRef.current?.open(), [])
  const customGroupSettings = providerGroups()
  const hasCustomGroups = customGroupSettings.groups.length > 0
  const allProviderSummaries = providerSummaryList()
  const matchedGroupProviders = React.useMemo(() => {
    if (!hasCustomGroups || store.filter.group === 'all') return allProviderSummaries
    return allProviderSummaries.filter(item => {
      const assigned = providerGroupOf(item.id)
      return store.filter.group === '__ungrouped__' ? assigned === '' : assigned === store.filter.group
    })
  }, [allProviderSummaries, hasCustomGroups, store.filter.group, customGroupSettings])
  const groupFilterOptions = React.useMemo(() => {
    if (!hasCustomGroups) return []
    const counts = new Map<string, number>()
    let ungrouped = 0
    for (const item of allProviderSummaries) {
      const assigned = providerGroupOf(item.id)
      if (assigned) counts.set(assigned, (counts.get(assigned) || 0) + 1)
      else ungrouped += 1
    }
    const options = [
      { value: 'all', label: t('全部分组（{n}）', { n: allProviderSummaries.length }) },
      ...customGroupSettings.groups.map(group => ({
        value: group.id,
        label: t('{label}（{count}）', { label: group.name, count: counts.get(group.id) || 0 }),
      })),
    ]
    if (ungrouped > 0) {
      options.push({ value: '__ungrouped__', label: t('未分组（{n}）', { n: ungrouped }) })
    }
    return options
  }, [hasCustomGroups, allProviderSummaries, customGroupSettings])
  // groups = 要渲染的（当前筛选下一条都看不见的组不留空壳）；allGroups = 全部组，
  // 拼队列与「折叠 / 展开全部」都用它
  const { groups: filteredGroups, allGroups } = React.useMemo(() => groupView(usageEntryOf, tokenUsageOf),
    [snapshotData, store.filter, store.sorting, store.providerGroups, usageRevision])
  // 限流维度的分段把「余额不足已跳过 / Token 限额已跳过」都算进已限流
  // （isLimitedNow 的口径），所以筛选与计数要带上余额与 Token 两份读数的查找口
  // —— 缓存每次 bump 后这里重算
  const localCounts = React.useMemo(() => segmentCounts(usageEntryOf, tokenUsageOf),
    [snapshotData, store.filter, store.sorting, store.providerGroups, usageRevision])
  /**
   * 提供商下拉的选项：`全部提供商（N）` + 当前分组范围内的每一家（含 0 条的家 —— 清单要完整）。
   */
  const scopedAccountCount = React.useMemo(
    () => matchedGroupProviders.reduce((sum, item) => sum + item.count, 0),
    [matchedGroupProviders],
  )
  const providerOptions = [{ value: 'all', label: t('全部提供商（{n}）', { n: hasCustomGroups && store.filter.group !== 'all' ? scopedAccountCount : all.length }) }]
    .concat(matchedGroupProviders.map(item => ({ value: item.id, label: t('{label}（{count}）', { label: t(item.label), count: item.count }) })))
  /** 真正会渲染出来的行（组序 → 组内序）。全选 / 计数 / 分页都以它为基准：
   *  被隐藏的组（一个启用的都没有）不该算进「当前看到的这些」—— 否则「全选（8 个）」
   *  会连看不见的行一起勾上，数字也对不上。分段计数（工具条那几枚徽标）另一回事：
   *  它说的是「一共有多少个」，不该被显示规则影响。 */
  const shown = React.useMemo(() => filteredGroups.flatMap(group => group.accounts), [filteredGroups])
  const seatMap = React.useMemo(() => seats(), [snapshotData, store.sorting])
  const columns = visibleColumns()
  const showDailyBurn = columns.some(column => column.key === 'dailyburn')
  const [burnSortDesc, setBurnSortDesc] = React.useState(false)
  const burnRevision = dailyBurnRevision()
  React.useEffect(() => {
    if (!showDailyBurn && burnSortDesc) setBurnSortDesc(false)
  }, [showDailyBurn, burnSortDesc])
  /** 默认每页 50 条；选择全部时按滚动窗口每批 50 条分批读取，不一次展开全部账号。 */
  const [remoteTotal, setRemoteTotal] = React.useState(shown.length)
  const paging = useClientPaging(snapshotData?.indexOnly ? remoteTotal : shown.length, 'accounts', { defaultSize: 50 })
  const filterSignature = JSON.stringify(store.filter)
  const pageFilter = React.useRef(filterSignature)
  const filterChanged = pageFilter.current !== filterSignature
  const queryProviders = React.useMemo(() => {
    if (store.filter.provider !== 'all') return [store.filter.provider]
    if (hasCustomGroups && store.filter.group !== 'all') {
      const ids = matchedGroupProviders.map(item => item.id)
      return ids.length ? ids : ['__empty_provider_group__']
    }
    return []
  }, [store.filter.provider, store.filter.group, hasCustomGroups, matchedGroupProviders])
  const listQuery = {
    q: store.filter.q, providers: queryProviders,
    enabled: store.filter.enabled, limit: store.filter.limit,
    tags: store.filter.tag ? [store.filter.tag] : [],
    collapsed: [...store.collapsed], groupTotalFiltered: store.groupTotalFiltered,
    offset: paging.paged && !filterChanged ? (paging.page - 1) * Number(paging.size) : 0,
    pageSize: paging.paged ? Number(paging.size) : 50,
  }
  const listView = { snapshot: snapshotData, groups: allGroups, counts: localCounts, sorting: store.sorting }
  const accountList = useAccountsList(listQuery, !paging.paged, listRevision, listView, balanceRevision, store.detailRecoveryRevision)
  const rawPageRows = React.useMemo(() => (accountList.data?.accounts || (snapshotData?.indexOnly ? [] : paging.slice(shown)))
    .filter(account => !store.collapsed.has(providerOf(account))), [accountList.data?.accounts, snapshotData, paging.slice, shown, store.collapsed])
  const isAccountUsageFailed = React.useCallback((account: AccountRecord) => {
    const task = store.usageTasks.get(account.id)
    return task?.status === 'failed' || task?.status === 'timeout' || Boolean(usageFailureStatusOf(account))
  }, [store.usageTasks, usageRevision])
  const pageRows = React.useMemo(() => {
    const base = store.usageFailedOnly ? rawPageRows.filter(isAccountUsageFailed) : rawPageRows
    if (!burnSortDesc || !showDailyBurn) return base
    const byProvider = new Map<string, AccountRecord[]>()
    const order: string[] = []
    for (const account of base) {
      const provider = providerOf(account)
      const list = byProvider.get(provider)
      if (list) list.push(account)
      else {
        order.push(provider)
        byProvider.set(provider, [account])
      }
    }
    return order.flatMap(provider => [...(byProvider.get(provider) || [])].sort(compareByDailyBurnDesc))
  }, [rawPageRows, store.usageFailedOnly, isAccountUsageFailed, burnSortDesc, showDailyBurn, burnRevision])
  const failedUsageIds = React.useMemo(() => failedUsageAccountIds(), [snapshotData, store.usageTasks, usageRevision])
  const batchMetrics = React.useMemo(
    () => (store.usageBatch && !store.usageBatch.dismissed ? computeBatchMetrics(store.usageBatch, store.usageTasks) : null),
    [store.usageBatch, store.usageTasks, usageRevision],
  )
  const startingAllUsage = store.usageStarting.has('*')
  const anyUsageInflight = store.usageBusy || store.usageInflight.size > 0
  const selectedUsageIds = React.useMemo(
    () => [...store.selected].filter(id => {
      const account = findAccount(id)
      return Boolean(account && supportsUsage(account) && account.available !== false)
    }),
    [store.selected, all, listRevision],
  )
  const counts = (accountList.data?.counts as Record<string, number> | undefined) || localCounts
  const groups = React.useMemo(() => {
    const summaries = new Map((accountList.data?.groups || []).map(group => [group.provider, group]))
    const pageProviders = new Set(pageRows.map(providerOf))
    return allGroups.filter(group => pageProviders.has(group.provider)
      || (!store.usageFailedOnly && store.collapsed.has(group.provider) && (summaries.get(group.provider)?.matched ?? group.accounts.length) > 0))
      .map(group => ({ ...group, summary: summaries.get(group.provider) }))
  }, [allGroups, accountList.data?.groups, pageRows, store.collapsed, store.usageFailedOnly])
  React.useEffect(() => { if (accountList.data) setRemoteTotal(accountList.data.displayTotal) }, [accountList.data?.displayTotal])
  React.useEffect(() => {
    pageFilter.current = filterSignature
    paging.goto(1)
    if (listRef.current) listRef.current.scrollTop = 0
  }, [filterSignature, store.groupTotalFiltered])
  React.useEffect(() => { if (listRef.current) listRef.current.scrollTop = 0 }, [paging.page, paging.size])
  const [groupOrderState, setGroupOrderState] = React.useState<{ open: boolean; focusProvider?: string }>({ open: false })
  const [tagsOpen, setTagsOpen] = React.useState(false)
  const openGroupOrder = React.useCallback((focusProvider?: string) => {
    setGroupOrderState({ open: true, focusProvider })
  }, [])
  const groupLocked = allGroups.length < 2 || store.filter.provider !== 'all' || (hasCustomGroups && store.filter.group !== 'all')
  const groupUnavailableMessage = allGroups.length < 2
    ? t('只有一个提供商，无需调整顺位')
    : store.filter.provider !== 'all' || (hasCustomGroups && store.filter.group !== 'all')
      ? t('当前按分组或提供商筛选中，请先切回「全部」或使用「分组与排序」')
      : filterActive()
        ? t('当前筛选只显示了 1 个提供商，可清除筛选或使用「分组与排序」')
        : paging.paged
          ? t('当前页只显示了 1 个提供商，可折叠分组、每页选「全部」或使用「分组与排序」')
          : t('当前视口只显示了 1 个提供商，可先折叠分组或使用「分组与排序」')
  const groupGripLocked = groupLocked || groups.length < 2

  // 代理列的选项（「网络代理」页的池条目）没就绪就补拉（节流 30 秒，失败不缓存）。
  // Clash 出口那一组已经不在这一页了 —— 出口统一由代理页的「同步 EasyClash」
  // 导入池，这里只读池（见 accounts-panels 的 ProxyCell）
  React.useEffect(() => { ensureProxyPoolOptions() })

  // 池列表是账号页与「网络代理」页共用的一份缓存（见 proxy-pool-cache.ts）：那一页
  // 禁用节点 / 删除订阅 / 同步 Clash 之后会把新列表写进来，这里订阅到就重画 ——
  // 代理下拉的选项因此不会停在旧数据上（曾经它是一次性缓存，删掉的节点还留在
  // 下拉里，选中才被后端拒绝）
  React.useEffect(() => subscribeProxyPool(() => { bump() }), [])

  // 存盘里筛的那一家已经不在摘要里（账号删光、家也删了）就复位成「全部」—— 否则下拉
  // 找不到那一项、回落显示「全部」，列表却仍按它过滤（见 store 的 normalizeProviderFilter）
  React.useEffect(() => {
    normalizeGroupFilter()
    normalizeProviderFilter()
  }, [store.version])

  // 设置页拨了「积分合计只统计当前筛选出来的账号」之后，本页要立刻按新口径重画。
  // 本页自己的写入走 store（同文档内 localStorage 不触发自己的 storage 事件），
  // 这条监听只接**别处**（设置页 / 另一个窗口）的写入。
  React.useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === null || event.key === GROUP_TOTAL_FILTERED_KEY) syncGroupTotalPreference()
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  // 列设置的注册必须在挂载后：按钮要插进本岛渲染出来的 `.batch-actions`，而
  // syncStaticHead 要求登记表已存在（它按 id 查配置）。用布局 effect 是为了让首屏的
  // 表头重排与按钮插入都赶在后续同步脚本之前完成（首次提交本身是 flushSync 的）。
  //
  // 登记完要立刻重画一次（forceTick，而不是等 store 的订阅回调 —— 那个订阅装在被动
  // effect 里，首屏这一刻还没生效）：登记之前那一次渲染读的是「全列」兜底值，用户存过的
  // 显隐 / 顺序必须在首屏就落到表头与数据行上（旧实现在加载期注册，所以首屏天然是对的）。
  React.useLayoutEffect(() => {
    if (!colSettingsRegistered) {
      // wbColSettings 还没挂上（本模块在 glob 里排在它前面，而首帧是同步提交的）：
      // 隔一拍再试，别把这次落空当成「登记过了」
      if (!shared().wbColSettings?.register) {
        window.clearTimeout(colSettingsRetry)
        colSettingsRetry = window.setTimeout(() => setRetryTick(tick => tick + 1), 50)
        return
      }
      colSettingsRegistered = true
      colHandle = shared().wbColSettings?.register({
        id: 'accounts',
        label: t('账号表'),
        columns: ACCOUNT_COLUMNS.map(column => ({
          key: column.key,
          label: column.label,
          desc: column.desc,
          visible: column.visible,
          align: column.align,
          legacyAlign: column.legacyAlign,
        })),
        // 挂载点是批量栏右侧操作组里的一个空宿主：齿轮插在宿主内的最前，于是这一行
        // 从左到右是「未显示账号 · 折叠 · 列设置 · 批量操作（勾选后）」。前三颗都是
        // 「这张表怎么看」，齿轮排在其中；批量操作只在勾了账号时出现，排在最后
        mount: () => document.querySelector('#accounts-col-host'),
        onChange: requestRender,
      }) || null
      if (colHandle) forceTick()
      return
    }
    syncHead()
  })
  // 登记重试的驱动：定时器到点改一次这个计数，让上面的布局 effect 再跑一遍
  const [, setRetryTick] = React.useState(0)
  React.useEffect(() => () => window.clearTimeout(colSettingsRetry), [])

  // 列宽拖拽（pointerdown 开拖 / dblclick 还原）委托在滚动容器上一次即可：
  // 表格被整表重建后监听仍然有效（委托到容器，不依赖具体节点）
  React.useEffect(() => {
    bindColumnGrips(listRef.current, requestRender)
  }, [])

  // 监听滚动容器宽度变化（切页显隐、侧栏折叠、窗口缩放），保证全部列定宽时表格始终铺满容器右缘
  React.useLayoutEffect(() => {
    const host = listRef.current
    if (!host) return
    const update = () => {
      const next = Math.round(host.clientWidth || 0)
      setTableContainerWidth(prev => (prev === next ? prev : next))
      syncTableLayout(tableEl)
    }
    update()
    if (typeof ResizeObserver === 'function') {
      const observer = new ResizeObserver(update)
      observer.observe(host)
      return () => observer.disconnect()
    }
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [])

  const visibleIds = pageRows.map(account => account.id)
  const filterIds = accountList.data?.matchedIds || shown.map(account => account.id)
  const filterIdSet = new Set(filterIds)
  const allPicked = visibleIds.length > 0 && visibleIds.every(id => store.selected.has(id))
  const somePicked = visibleIds.some(id => store.selected.has(id))
  /** 被筛选隐藏但仍在勾选中的账号：操作会作用于它们，所以必须显式提示，不能静默生效 */
  const hiddenByFilter = [...store.selected].filter(id => !filterIdSet.has(id)).length
  const selectedOutsidePage = [...store.selected].filter(id => !visibleIds.includes(id) && filterIdSet.has(id)).length
  const [selectionBusy, setSelectionBusy] = React.useState(false)
  const selectionRevision = React.useRef(filterSignature)
  selectionRevision.current = filterSignature
  const selectFiltered = async () => {
    const currentFilter = filterSignature
    const api = shared().workbuddyDesktop
    if (!api?.getAccountSelection) { setAllPicked(filterIds, true); return }
    setSelectionBusy(true)
    try {
      const result = await api.getAccountSelection({ ...listQuery, collapsed: [] })
      if (!Array.isArray(result?.ids) || result.ids.length !== result.total) throw new Error(t('账号选择响应异常，请刷新后重试'))
      if (selectionRevision.current !== currentFilter) return
      setAllPicked(result.ids, true)
    } catch (error) { toast(error instanceof Error ? error.message : String(error), 'err') }
    finally { setSelectionBusy(false) }
  }
  const active = store.selected.size > 0
  // 「折叠全部 / 展开全部」看的是**全部**组（与按钮实际作用的对象同一份口径）：
  // 只看可见组的话，被筛掉的那几家会与标签对不上（见 setAllGroupsCollapsed 的说明）
  const allCollapsed = allGroups.length > 0 && allGroups.every(group => store.collapsed.has(group.provider))
  /** 宽屏平铺、窄屏抽屉，筛选值始终由同一份 store 维护。 */
  const [filterOpen, setFilterOpen] = React.useState(false)
  /** 当前生效的筛选条数：给「筛选」按钮上的角标用，让用户知道列表被收窄了 */
  const activeFilterCount =
    (hasCustomGroups && store.filter.group !== 'all' ? 1 : 0)
    + (store.filter.provider !== 'all' ? 1 : 0)
    + (String(store.filter.q || '').trim() ? 1 : 0)
    + (store.filter.enabled !== 'all' ? 1 : 0)
    + (store.filter.limit !== 'all' ? 1 : 0)
  /**
   * 拖拽的落点处理：把「谁挪到了哪个目标前后」翻成一条**完整队列**再交给后端。
   *
   * 队列从分组的 `queueMembers`（全量，含折叠 / 被筛选 / 分页未渲染的账号）拼，
   * 而后端要求「全部可见账号的一个排列」（少一个都会 400）。
   * 拖拽模块直接回传目标 `targetProvider` / `targetAccountId` 与 `after`，
   * 这里在全量列表里定位锚点并搬迁，因此分页、虚拟滚动、折叠或筛选下都不会错位。
   */
  const dragRef = React.useRef({ all: allGroups })
  React.useEffect(() => { dragRef.current = { all: allGroups } })
  /** 拖拽模块的处理器（绑定一次、读最新值，见下面的 effect） */
  const dragHandlers = React.useRef({
    locked: false,
    unavailableMessage: '',
    onDrop: (_drop: QueueDrop) => {},
  })
  const onDrop = React.useCallback((drop: QueueDrop) => {
    const { all: current } = dragRef.current
    if (drop.kind === 'group') {
      if (dragHandlers.current.locked) return
      const from = current.findIndex(group => group.provider === drop.provider)
      if (from < 0) return
      const moved = current[from]
      const rest = current.filter((_, position) => position !== from)
      const at = rest.findIndex(group => group.provider === drop.targetProvider)
      if (at < 0) return
      const to = at + (drop.after ? 1 : 0)
      if (to === from) return
      const next = [...rest.slice(0, to), moved, ...rest.slice(to)]
      // 整组移动不覆盖组内手动兜底；自动消耗规则仍由网关动态执行。
      const queue = next.flatMap(group => group.queueMembers.map(account => account.id))
      void reorderQueue(queue, t('{name} 移到第 {rank} 顺位', { name: t(moved.label), rank: to + 1 }))
      return
    }
    const orderRules = activeGroupSortRules(drop.provider, groupSortRules(drop.provider))
    if (orderRules.length > 0) {
      toast(manualOrderBlockedMessage(orderRules), 'err')
      return
    }
    const group = current.find(item => item.provider === drop.provider)
    if (!group) return
    // 自动规则开启时不接受组内拖动；关闭后调整的是手动消耗顺序。
    const from = group.queueMembers.findIndex(account => account.id === drop.accountId)
    if (from < 0) return
    const moved = group.queueMembers[from]
    const rest = group.queueMembers.filter((_, position) => position !== from)
    const at = rest.findIndex(account => account.id === drop.targetAccountId)
    if (at < 0) return
    const to = at + (drop.after ? 1 : 0)
    if (to === from) return
    const nextMembers = [...rest.slice(0, to), moved, ...rest.slice(to)]
    const next = current.map(item => item.provider === drop.provider
      ? { ...item, members: nextMembers, queueMembers: nextMembers }
      : item)
    const queue = next.flatMap(item => item.queueMembers.map(account => account.id))
    void reorderQueue(queue, t('{name} 移到 {group} 组内第 {rank} 位', {
      name: String(moved.name || moved.id), group: t(group.label), rank: to + 1,
    }))
  }, [])

  // 顺序拖拽（组顺位 / 组内顺位）：委托在滚动容器上，表格整表重画后监听仍然有效。
  // 绑定只做一次（与列宽拖拽同一手法）—— 处理器经 ref 读最新值：锁状态与分组
  // 每次渲染都会变，若把它们做进依赖数组，每变一次就往容器上再挂一份监听。
  React.useEffect(() => {
    dragHandlers.current = { locked: groupLocked, unavailableMessage: groupUnavailableMessage, onDrop }
  })
  React.useEffect(() => {
    bindQueueDrag(listRef.current, {
      isLocked: () => dragHandlers.current.locked,
      onLockedAttempt: () => toast(dragHandlers.current.unavailableMessage, 'err'),
      onGroupUnavailable: () => toast(dragHandlers.current.unavailableMessage, 'err'),
      isRowLocked: provider => activeGroupSortRules(provider, groupSortRules(provider)).length > 0,
      onRowLockedAttempt: provider => toast(
        manualOrderBlockedMessage(activeGroupSortRules(provider, groupSortRules(provider))),
        'err',
      ),
      onDrop: drop => dragHandlers.current.onDrop(drop),
    })
  }, [])

  const displayRanks = React.useMemo(() => new Map((accountList.data?.displayIds || shown.map(account => account.id))
    .map((id, index) => [id, index + 2])), [accountList.data?.displayIds, shown])
  const failedDetailIds = React.useMemo(
    () => pageRows.filter(account => account.detailsLoaded === false && accountList.detailErrorIds.has(account.id)).map(account => account.id),
    [pageRows, accountList.detailErrorIds],
  )
  const pendingDetailCount = React.useMemo(
    () => pageRows.filter(account => account.detailsLoaded === false && !accountList.detailErrorIds.has(account.id)).length,
    [pageRows, accountList.detailErrorIds],
  )
  const loadedDetailCount = Math.max(0, pageRows.length - pendingDetailCount - failedDetailIds.length)
  const connectionBanner = useConnectionBannerState()
  const listErrorMessage = accountList.error || store.listError
  const globalOfflineActive = connectionBanner.waiting && connectionBanner.kind !== 'starting'
  const [errorDismissed, setErrorDismissed] = React.useState(false)
  React.useEffect(() => { setErrorDismissed(false) }, [listErrorMessage])
  const loadingSignals = useAccountLoadingSignals({
    loaded,
    hasError: Boolean(listErrorMessage),
    busy: accountList.loading || store.listBusy,
    pendingRows: pendingDetailCount,
  })
  const listSyncing = loadingSignals.visible || store.listBusy || accountList.loading
  const showFloatingListError = loaded && Boolean(listErrorMessage) && !globalOfflineActive && !listSyncing && !errorDismissed
  const showDismissedRetryLink = loaded && Boolean(listErrorMessage) && !globalOfflineActive && !listSyncing && errorDismissed
  const retryListLoad = React.useCallback(() => {
    setErrorDismissed(false)
    void refreshList({ feedback: true })
  }, [])
  const showColdSkeleton = (!loaded && !listErrorMessage)
    || (loaded && accountList.loading && !pageRows.length && (accountList.data?.total ?? shown.length) > 0)
  const retrySingleDetail = React.useCallback((id: string) => accountList.retryDetails([id]), [accountList.retryDetails])
  const columnsKey = columns.map(column => `${column.key}:${column.align}`).join('|')
  function renderRow(account: AccountRecord, rank: number, index?: number, measure?: (element: HTMLTableRowElement | null) => void) {
    return <AccountTableRow key={account.id} account={account} rank={rank}
      position={seatMap.get(account.id)?.position || 1} columns={columns} columnsKey={columnsKey}
      index={index} displayRank={displayRanks.get(account.id)} measure={measure} namesHidden={store.namesHidden}
      detailFailed={accountList.detailErrorIds.has(account.id)} onRetryDetail={retrySingleDetail} />
  }

  const toolbarRef = React.useRef<HTMLDivElement | null>(null)
  const probeStatusRef = React.useRef<HTMLDivElement | null>(null)
  const probeLimitRef = React.useRef<HTMLDivElement | null>(null)
  const narrowToolbar = useMediaQuery('(max-width: 767px)')
  const currentGroupLabel = groupFilterOptions.find(item => item.value === store.filter.group)?.label || t('全部分组')
  const currentProviderLabel = providerOptions.find(item => item.value === store.filter.provider)?.label || t('全部提供商')
  const toolbarMeasureKey = [
    counts.enabledAll ?? 0,
    counts.enabled ?? 0,
    counts.disabled ?? 0,
    counts.limitAll ?? 0,
    counts.normal ?? 0,
    counts.limited ?? 0,
    currentGroupLabel,
    currentProviderLabel,
    store.filter.enabled,
    store.listBusy ? 1 : 0,
    startingAllUsage ? 1 : 0,
    anyUsageInflight ? 1 : 0,
  ].join('|')
  const compactFilters = useAccountsToolbarCompact({
    toolbarRef,
    probeStatusRef,
    probeLimitRef,
    narrow: narrowToolbar,
    hasCustomGroups,
    measureKey: toolbarMeasureKey,
  })

  return (
    <>
      {showFloatingListError ? (
        <AccountsErrorFloatingBanner
          message={listErrorMessage}
          busy={store.listBusy}
          onRetry={retryListLoad}
          onDismiss={() => setErrorDismissed(true)}
        />
      ) : null}
      <Card render={<section />} className='panel account-table'>
        <DesktopLaunchRecovery />
        <div ref={toolbarRef} className='toolbar acct-toolbar'>
          {/* 窄屏「筛选」入口：只在 ≤767px 显示（桌面由 CSS 隐藏）。
              按钮上的角标是当前生效的筛选条数 —— 筛选条件收进抽屉后，
              列表被收窄这件事必须仍然可见，否则用户会以为账号丢了。 */}
          <Button size='default' variant='ghost' type='button' className='acct-filter-open hidden max-[767px]:inline-flex'
            onClick={() => setFilterOpen(true)}
            aria-label={t('打开筛选')}>
            {t('筛选')}
            {activeFilterCount > 0 ? <Badge variant='brand' shape='tag' className='acct-filter-badge'>{activeFilterCount}</Badge> : null}
          </Button>

          {/* 筛选值受控，切换布局不会改变条件；桌面端空间充足时平铺分段按钮、不足时同时收起为下拉框，
              ≤767px 抽屉内仍保留字段标签和平铺分段按钮便于点按。 */}
          <ResponsiveSheet open={filterOpen} onOpenChange={setFilterOpen} title={t('筛选')}
            inlineClassName='contents' bodyClassName='acct-filter-body'
            actions={<Button variant='ghost' size='sm' disabled={activeFilterCount === 0} onClick={() => clearFilter()}>{t('清空')}</Button>}>
          {hasCustomGroups ? (
            <div className='group min-[768px]:shrink-0' data-custom-group='1'>
              <span className='label min-[768px]:hidden'>{t('分组')}</span>
              <SearchableSelect
                value={store.filter.group}
                options={groupFilterOptions}
                onValueChange={setGroupFilter}
                displayValue={currentGroupLabel}
                searchPlaceholder={t('搜索分组…')}
                emptyHint={t('没有匹配的分组')}
                className='max-w-none min-w-0 w-full min-[768px]:max-w-[156px] min-[768px]:min-w-[104px] min-[768px]:w-auto'
                aria-label={t('按自定义分组筛选账号')}
              />
            </div>
          ) : null}

          <div className='group min-[768px]:shrink-0' data-provider-group='1'>
            <span className='label min-[768px]:hidden'>{t('提供商')}</span>
            <SearchableSelect
              value={store.filter.provider}
              options={providerOptions}
              onValueChange={setProviderFilter}
              displayValue={currentProviderLabel}
              searchPlaceholder={t('搜索提供商…')}
              emptyHint={t('没有匹配的选项')}
              className='max-w-none min-w-0 w-full min-[768px]:max-w-[180px] min-[768px]:min-w-[132px] min-[768px]:w-auto'
              aria-label={t('按提供商筛选账号')}
            />
          </div>

          <div className='group acct-search-group'>
            <span className='label min-[768px]:hidden'>{t('搜索')}</span>
            <SearchInput
              className='acct-search w-full'
              value={store.filter.q}
              placeholder={t('账号名 / 邮箱 / 备注')}
              aria-label={t('搜索账号')}
              onValueChange={setSearchFilter}
            />
          </div>

          <AccountsStatusLimitFilters
            compact={compactFilters}
            narrow={narrowToolbar}
            enabled={store.filter.enabled}
            limit={store.filter.limit}
            counts={counts}
            onEnabledChange={value => setSegmentFilter('enabled', value)}
            onLimitChange={value => setSegmentFilter('limit', value)}
          />
          {tagDefinitions().length ? (
            <div className='group'>
              <span className='label min-[768px]:hidden'>{t('标签')}</span>
              <Select value={store.filter.tag || 'all'} onValueChange={value => setTagFilter(String(value || 'all'))}>
                <SelectTrigger className='min-[768px]:w-auto min-[768px]:min-w-[116px]' aria-label={t('按标签筛选账号')}>
                  <SelectValue>{tagDefinitions().find(tag => tag.id === store.filter.tag)?.name || t('全部标签')}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value='all'>{t('全部标签')}</SelectItem>
                  {tagDefinitions().map(tag => <SelectItem key={tag.id} value={tag.id}>{tag.name}</SelectItem>)}
                </SelectContent>
              </Select>
            </div>
          ) : null}
          </ResponsiveSheet>

          <div className='actions'>
            <TooltipProvider delay={200}>
              <Tooltip>
                <TooltipTrigger render={
                  <Button id='btn-refresh-accounts' variant='outline' disabled={store.listBusy}
                    className='acct-refresh-btn'
                    aria-label={t('刷新账号列表')}
                    onClick={() => void refreshList({ feedback: true })} />
                }>
                  <ToolbarRefreshIcon spinning={store.listBusy} />
                  <span className='min-[768px]:hidden'>{store.listBusy ? t('刷新中…') : t('刷新')}</span>
                </TooltipTrigger>
                <TooltipContent>{t('重新读取账号列表和插件状态，不刷新 Token 或查询余额')}</TooltipContent>
              </Tooltip>
            </TooltipProvider>
            {/* 「添加账号」的打开逻辑归 add-account.js（它按同一个 id 绑了监听），这里再挂
                一次 onClick 是**冗余保险**：万一那个脚本的绑定因加载顺序没接上，按钮仍可用
                （openModal / resetAddStep 都是幂等的，重复调用无副作用） */}
            <Button id='btn-add-account-2' variant='default' title={t('登录 / 导入一个新账号')}
              onClick={() => {
                shared().wbAddAccountModal?.open?.()
                shared().wbAccountAddForms?.syncAddProvider?.()
              }}>{t('添加账号')}</Button>
            <ToolbarUsageCapsule
              disabled={startingAllUsage || (!anyUsageInflight && !all.some(supportsUsage))}
              startingAll={startingAllUsage}
              anyInflight={anyUsageInflight}
              onlyFailed={store.usageFailedOnly}
              onQueryAll={() => void queryAllUsage()}
              onCancelAll={() => void cancelAllUsage()}
              onRetryFailed={() => void queryFailedUsage()}
              onToggleOnlyFailed={() => setUsageFailedOnly(!store.usageFailedOnly)}
              onDismiss={() => dismissUsageBatch()}
            />
          </div>
        </div>
        <AccountsToolbarMeasureProbe
          narrow={narrowToolbar}
          counts={counts}
          statusRef={probeStatusRef}
          limitRef={probeLimitRef}
        />

        <AccountWarmupBanner />


        <div className={cn('batch-bar', active && 'active')} id='batch-bar'>
          <Label className='batch-select-all'>
            <Checkbox id='batch-select-all' checked={allPicked} indeterminate={!allPicked && somePicked}
              disabled={!visibleIds.length} aria-label={paging.paged ? t('选择本页账号') : t('选择已加载账号')}
              onCheckedChange={next => setAllPicked(visibleIds, next)} />
            <span id='batch-select-label'>
              {visibleIds.length ? paging.paged ? t('选择本页 {n} 个账号', { n: visibleIds.length })
                : t('选择已加载的 {n} 个账号', { n: visibleIds.length }) : t('没有可全选的账号')}
            </span>
          </Label>
          <Button variant='ghost' size='xs' disabled={selectionBusy || accountList.blocking || !(accountList.data?.total ?? shown.length)} onClick={() => void selectFiltered()}>
            {selectionBusy ? t('选择中…') : t('选择全部筛选结果（{n} 个）', { n: accountList.data?.total ?? shown.length })}
          </Button>
          {active ? <Button variant='ghost' size='xs' onClick={() => setAllPicked([...store.selected], false)}>{t('取消选择')}</Button> : null}
          <span className='batch-count'>
            {t('已选')} <b id='batch-count'>{store.selected.size}</b> {t('个 · 共')} <b id='accounts-count'>{all.length}</b> {t('个')}
          </span>
          {/* 分组已经逐段给出「哪家有几个」，这里只留一句「当前显示了几家的几行」 */}
          <span className='batch-summary' id='accounts-group-summary'>
            {groups.length
              ? t('{groups} 家 · 显示 {rows} 行', { groups: groups.length, rows: visibleIds.length })
              : ''}
          </span>
          <AccountsSyncBadge
            visible={loadingSignals.visible}
            cold={loadingSignals.cold}
            slow={loadingSignals.slow}
            loadedCount={loadedDetailCount}
            totalCount={pageRows.length}
          />
          {showDismissedRetryLink ? (
            <Button variant='ghost' size='xs' className='link-btn text-destructive' onClick={retryListLoad}>
              {t('上次刷新失败 · 重试')}
            </Button>
          ) : null}
          {!loadingSignals.visible && failedDetailIds.length > 0 ? (
            <Button variant='ghost' size='xs' className='link-btn text-destructive'
              onClick={() => accountList.retryDetails(failedDetailIds)}>
              {t('重试 {n} 个超时账号', { n: failedDetailIds.length })}
            </Button>
          ) : null}
          {store.usageFailedOnly ? (
            <Button variant='ghost' size='xs' className='link-btn'
              onClick={() => setUsageFailedOnly(false)}>{t('清除「仅看失败」')}</Button>
          ) : null}
          {!batchMetrics && !anyUsageInflight && failedUsageIds.length > 0 ? (
            <Button variant='ghost' size='xs' className='link-btn text-destructive'
              title={t('仅重新查询上次余额查询失败的账号')}
              onClick={() => void queryFailedUsage()}>
              {t('重试 {n} 个失败账号', { n: failedUsageIds.length })}
            </Button>
          ) : null}
          {filterActive() ? (
            <Button id='btn-clear-filter' variant='ghost' size='xs'
              title={t('清空搜索与三个筛选档位，回到全部账号')}
              onClick={() => clearFilter()}>{t('清除筛选')}</Button>
          ) : null}
          {selectedOutsidePage ? <span className='batch-hidden'>{t('另有 {n} 个已选账号不在本页，仍会参与操作', { n: selectedOutsidePage })}</span> : null}
          {hiddenByFilter ? (
            <span className='batch-hidden' id='batch-hidden-hint'>
              {t('另有 {n} 个已勾选账号被当前筛选隐藏，仍会参与操作', { n: hiddenByFilter })}
            </span>
          ) : null}
          <div className='batch-actions'>
            {/* 这一组只管「这张表怎么看」：哪些账号还没显示、分组要不要收起来、显示哪几列。
                它们与右边那颗「批量操作」（对选中的账号动手）不是一类，所以排在前面 ——
                批量操作平时不出现，勾了账号才冒出来，扫一眼就知道右边那颗是「现在要做事了」 */}
            <Button variant='outline' disabled={!allProviderSummaries.length && !allGroups.length} onClick={() => openGroupOrder()}>{t('分组与排序')}</Button>
            <Button variant='outline' onClick={() => setTagsOpen(true)}>{t('标签管理')}</Button>
            <HiddenAccountsEntry hidden={hidden} onOpen={openHiddenAccounts} />
            {/* 折叠是「只看某几家」的入口：一家几十条时，收起不关心的那些比筛选更顺手。
                「全部」就是全部 —— 作用对象是全部组，不按当前筛选收窄（见 store 里
                setAllGroupsCollapsed 的说明） */}
            <Button id='btn-fold-groups' variant='outline'
              disabled={!allGroups.length}
              title={allCollapsed ? t('展开全部分组') : t('折叠全部分组（只留组头）')}
              onClick={() => setAllGroupsCollapsed(allGroups.map(group => group.provider), !allCollapsed)}>
              {allCollapsed ? t('展开') : t('折叠')}
            </Button>
            {/* 「列设置」按钮由 wbColSettings.register 插进这个宿主的最前面（命令式，
                插入位置由那边决定，本岛只留容器） */}
            <span className='batch-col-host' id='accounts-col-host' />
            {/* 批量操作只在**勾了账号**时出现：没勾选时它是一颗永远点不动的灰按钮，占着位置
                还让人以为少了什么。清空选择也不必再给一颗「取消选择」—— 同一行左边那颗
                「全选当前筛选结果」的勾就能取消全选，而逐行取消是行上的勾，都不缺入口 */}
            {active && selectedUsageIds.length > 0 ? (
              <Button variant='outline'
                title={t('仅查询当前已勾选账号的余额')}
                onClick={() => void querySelectedUsage(selectedUsageIds)}>
                {t('查已选余额 ({n})', { n: selectedUsageIds.length })}
              </Button>
            ) : null}
            {active ? (
              <Button id='btn-batch-open' variant='default'
                onClick={() => openBatchDialog([...store.selected], 'enable')}>{t('批量操作')}</Button>
            ) : null}
          </div>
        </div>

        <div className='acct-loading-wrap'>
          <AccountsLoadingRail active={loadingSignals.visible} slow={loadingSignals.slow} scrollRef={listRef} />
          <div className='acct-scroll' id='account-list' ref={listRef}>
            <div className='sr-only' role='status' aria-live='polite'>
              {loadingSignals.visible ? t('正在加载…') : t('共 {total} 个 · 本页 {count} 个', { total: accountList.data?.total ?? shown.length, count: pageRows.length })}
            </div>
            {!loaded && listErrorMessage && !listSyncing ? (
              <AccountsColdErrorState message={listErrorMessage} busy={store.listBusy} onRetry={retryListLoad} />
            ) : loaded && !all.length ? (
              hidden.total > 0
                ? <HiddenAccountsEmptyNote hidden={hidden} onOpen={openHiddenAccounts} />
                : <Empty className='empty'>{t('暂无账号，请点击右上角「添加账号」')}</Empty>
            ) : loaded && !(accountList.data?.total ?? shown.length) ? (
              <Empty className='empty'>
                {t('当前筛选条件下没有账号')}
                {filterActive() ? (
                  <Button size='default' variant='ghost' type='button' className='link-btn' onClick={() => clearFilter()}>{t('清除筛选')}</Button>
                ) : null}
              </Empty>
            ) : loaded && store.usageFailedOnly && !pageRows.length ? (
              <Empty className='empty'>
                {t('当前没有查询失败的账号')}
                <Button size='default' variant='ghost' type='button' className='link-btn' onClick={() => setUsageFailedOnly(false)}>
                  {t('清除「仅看失败」')}
                </Button>
              </Empty>
            ) : (
              <Table container={false} className='acct-table' ref={setTableElement}
                aria-rowcount={(accountList.data?.displayTotal ?? shown.length) + 1}
                aria-busy={loadingSignals.visible}
                style={tableLayoutStyle(columns.map(column => column.key), tableContainerWidth) as React.CSSProperties}>
                {/* 上面那条 min-width 是「弹性列压到只剩 FLEX_MIN_WIDTH、再窄就横滚」的那条线，
                    由列宽算出（不再由 CSS 写死，见 accounts-columns 的 tableLayoutStyle） */}
                <ColGroup visibleKeys={columns.map(column => column.key)} containerWidth={tableContainerWidth} />
                <TableHead namesHidden={store.namesHidden} allPicked={allPicked} somePicked={somePicked}
                  selectionLabel={paging.paged ? t('选择本页账号') : t('选择已加载账号')}
                  disabled={showColdSkeleton || !visibleIds.length} onToggleAll={next => setAllPicked(visibleIds, next)}
                  burnSortDesc={burnSortDesc} onToggleBurnSort={() => setBurnSortDesc(prev => !prev)} />
                {showColdSkeleton ? (
                  <AccountsColdSkeleton columns={columns} />
                ) : (
                  <AccountsListBody groups={groups} accounts={pageRows} collapsed={store.collapsed} columns={columns.length}
                    columnDefs={columns} detailErrorIds={accountList.detailErrorIds}
                    continuous={!paging.paged} loading={accountList.loading} total={accountList.data?.displayTotal ?? shown.length} scrollRef={listRef}
                    loadMore={accountList.loadMore} renderRow={renderRow}
                    groupLocked={groupGripLocked} groupLockTitle={groupUnavailableMessage} showDailyBurn={showDailyBurn}
                    onOpenGroupOrder={openGroupOrder} />
                )}
              </Table>
            )}
          </div>
        </div>

        {/* 页脚是纯控制条（读数 / 每页条数 / 跳页 / 翻页器，通用件 table-shell.tsx）。
            左侧原先那两句说明（优先级是全局队列 / 拖表头调列宽 / 设为首选的含义）
            按用户要求移除 —— 五张表的页脚现在都不带说明文字了。 */}
        <TableFooter
          total={accountList.data?.displayTotal ?? shown.length}
          range={paging.paged ? { start: pageRows.length ? (accountList.data?.offset ?? paging.rangeStart - 1) + 1 : 0,
            end: (accountList.data?.offset ?? paging.rangeStart - 1) + pageRows.length } : null}
          countLabel={!paging.paged ? t('已加载 {loaded} / {total} 个账号', {
            loaded: pageRows.length, total: accountList.data?.displayTotal ?? shown.length,
          }) : undefined}
          page={paging.page}
          pageCount={paging.pageCount}
          size={paging.size}
          onSizeChange={paging.setSize}
          onPageChange={paging.goto}
        />
      </Card>
      <AccountsDialogs />
      {tagsOpen ? <TagsDialog onClose={() => setTagsOpen(false)} /> : null}
      {groupOrderState.open ? (
        <AccountsGroupOrder
          focusProvider={groupOrderState.focusProvider}
          onClose={() => setGroupOrderState({ open: false })}
        />
      ) : null}
      <HiddenAccountsDrawer ref={hiddenDrawerRef} hidden={hidden} />
    </>
  )
}

/** 表格元素写进模块变量（供 syncStaticHead 用）。用模块级函数做 ref 回调，
    身份稳定 —— 内联箭头函数会在每次重渲染时先卸下再装上，白白多一轮空窗 */
function setTableElement(el: HTMLTableElement | null): void {
  tableEl = el
}

/** 列宽骨架（colgroup）：列的字面量顺序，`data-col` 与表头、列设置、列宽层三处同名 */
function ColGroup({ visibleKeys, containerWidth }: { visibleKeys: readonly string[]; containerWidth: number }) {
  const widths = resolvedColumnWidths(visibleKeys, containerWidth)
  const col = (key: string) => (
    <col key={key} data-col={key} style={widths[key] ? { width: `${widths[key]}px` } : undefined} />
  )
  return (
    <colgroup>
      {col('pick')}
      {col('order')}
      {col('account')}
      {col('proxy')}
      {col('connections')}
      {col('status')}
      {col('limits')}
      {col('expiry')}
      {col('usage')}
      {col('dailyburn')}
      {col('actions')}
    </colgroup>
  )
}

/* ─── 挂载：接管 index.html 里既有的页面区块 ─────── */

const PAGE_SELECTOR = '.page[data-page="accounts"]'

let root: ReturnType<typeof createRoot> | null = null

/**
 * 把 React root 直接建在 `.page[data-page="accounts"]` 上（不套宿主 div：页面 CSS 用
 * `.page[data-page="accounts"] .panel` 这组直接子选择器分配高度，中间插一层会打断它）。
 *
 * **首次提交必须是同步的**（flushSync，理由见文件头）：后续更新照常异步。
 */
function mount(): void {
  if (root) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  section.replaceChildren()
  root = createRoot(section)
  flushSync(() => {
    root!.render(
      <IslandErrorBoundary mode='page' scope='AccountsPage'>
        <AccountsPage />
      </IslandErrorBoundary>,
    )
  })
}

// 对外契约与连接数轮询都在模块求值时完成（app.js 的 refresh() 是异步的，但
// report.js / add-account.js 这些同步脚本紧随其后执行 —— 拿不到就会退化成静默不生效）
installAccountsApi()
startAccountEvents()

// 首次切到本页时才挂载（见 island-lazy）：隐藏页不在首屏渲染，也不拉数据。
mountOnPage('accounts', PAGE_SELECTOR, mount)
