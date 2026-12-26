import type { UsageQueryTask } from '../../../ui-shared/usage-query-task'
import { cachedAccount } from './accounts-list-api'

import {
  errorMessage, shared, toast, type AccountRecord, type AccountsSnapshot, type AccountSorting,
  type HiddenAccountProvider, type HiddenAccountsSummary,
  type ProviderCustomGroup, type ProviderGroupsSettings, type TagsSettings,
} from './accounts-shared'
import { t } from '../i18n'
import {
  accountGroups, filterCounts, matchesFilter, positionMap, providerSummaries,
  defaultGroupSortRules,
  type AccountFilter, type AccountGroup, type GroupSortRule, type TokenUsageLookup, type UsageLookup,
} from './accounts-domain'

/** 弹窗状态：账号设置（单个）/ 批量操作（多选 + 动作）/ 分组设置（单组），关闭即 null */
export type AccountsDialog =
  | { kind: 'settings'; id: string }
  | { kind: 'settings-loading'; id: string }
  | { kind: 'batch'; ids: string[]; action: string }
  | { kind: 'batch-loading'; ids: string[]; action: string }
  | { kind: 'group'; provider: string }
  | null

/** 批量余额查询的进度快照（全量 / 单组 / 重试失败 / 已选账号共用） */
export type UsageBatchTracker = {
  scopeLabel: string
  entries: ReadonlyMap<string, string>
  startedAt: number
  finishedAt: number | null
  dismissed: boolean
}

export type AccountsStore = {
  /** 每次变更 +1；React 靠它判断「该重画了」（快照对象同时被换掉） */
  version: number
  /** 手动刷新或实时连接断线重连后递增，驱动列表清除失败态并重试缺失详情 */
  detailRecoveryRevision: number
  listBusy: boolean
  listError: string
  filter: AccountFilter
  /** 仅看上次余额查询失败/超时的账号（临时视图筛选，不跨次启动落盘） */
  usageFailedOnly: boolean
  /** 折叠起来的分组（provider id）。列表长了之后「只看某几家」靠它，见页头那颗按钮 */
  collapsed: ReadonlySet<string>
  selected: ReadonlySet<string>
  connections: ReadonlyMap<string, number>
  dialog: AccountsDialog
  namesHidden: boolean
  /** 批量查询余额在途（工具条按钮的文案与禁用态） */
  usageBusy: boolean
  /** 顶部批量查询进度与汇总条数据 */
  usageBatch: UsageBatchTracker | null
  /** 余额查询在途的账号（行上那颗「余额」按钮的去重闸） */
  usageInflight: ReadonlySet<string>
  usageTasks: ReadonlyMap<string, UsageQueryTask>
  usageStarting: ReadonlySet<string>
  visibleUsageIds: readonly string[]
  /**
   * 组头读数（可用合计 / 可用最低）是否只统计**当前筛选 / 搜索后可见的行**。
   * 默认关闭（= 按整组统计，见 accounts-panels 的 groupBalanceOf）；开关在
   * 设置 → 显示 → 账号列表里。与 namesHidden 同属「怎么看这张表」的偏好。
   */
  groupTotalFiltered: boolean
  /** 全局消耗规则由网关保存；本地值仅用于旧设置迁移。 */
  groupSort: Readonly<Record<string, GroupSortRule[]>>
  sorting: AccountSorting | null
  sortBusy: boolean
  /** 提供商自定义分组（优先取本地最新保存值，缺省从快照读取） */
  providerGroups: ProviderGroupsSettings | null
  /** 标签设置（优先本地最新保存值，缺省从快照读取） */
  tags: TagsSettings | null
}

/* ─── 跨次启动的记忆键 ───────────────────────── */

const FILTERS_KEY = 'workbuddy-desktop-accounts-filters'
/** 折叠起来的分组：与筛选同一档的「怎么看这张表」偏好，跨次启动保留 */
const COLLAPSED_KEY = 'workbuddy-desktop-accounts-collapsed'
/** 账号名隐藏开关（表头「账号」旁边那颗眼睛）：打开后账号列的名字整体显示成星号。
 *  这是「怎么看这张表」的偏好，与列宽同一档，存 localStorage 跨次启动保留 */
const NAMES_HIDDEN_KEY = 'workbuddy-desktop-accounts-names-hidden'
/**
 * 组头读数的口径开关：`'1'` = 只统计当前筛选后的可见行，缺省 / 其它 = 整组统计。
 *
 * 这个键是账号页与设置页**共用的契约**：两边都经本文件的 `readGroupTotalFiltered` /
 * `setGroupTotalFiltered` 读写，不各自写一份字面量 —— 分开写的话，改键名时漏一处
 * 就是「开关拨了不生效」。
 */
export const GROUP_TOTAL_FILTERED_KEY = 'workbuddy-desktop-accounts-group-total-filtered'

/** 旧版浏览器排序设置的迁移来源，不再写入新规则。 */
export const GROUP_SORT_KEY = 'workbuddy-desktop-accounts-group-sort'

/** 读回组内排序规则（坏数据整段丢弃，不让一个手改坏的键把整页排序拖垮） */
function loadGroupSort(): Record<string, GroupSortRule[]> {
  try {
    const raw = JSON.parse(localStorage.getItem(GROUP_SORT_KEY) || '{}') as unknown
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
    const out: Record<string, GroupSortRule[]> = {}
    for (const [provider, value] of Object.entries(raw as Record<string, unknown>)) {
      if (!Array.isArray(value)) continue
      const rules: GroupSortRule[] = []
      for (const item of value) {
        if (!item || typeof item !== 'object') continue
        const entry = item as Record<string, unknown>
        if (entry.key === 'credit') {
          rules.push({ key: 'credit', on: entry.on !== false, dir: entry.dir === 'late' ? 'late' : 'soon' })
        } else if (entry.key === 'balance') {
          rules.push({ key: 'balance', on: entry.on !== false, dir: entry.dir === 'low' ? 'low' : 'high' })
        } else if (entry.key === 'added') {
          rules.push({ key: 'added', on: entry.on !== false, dir: entry.dir === 'old' ? 'old' : 'new' })
        }
      }
      if (rules.length) out[provider] = rules
    }
    return out
  } catch {
    return {}
  }
}

/**
 * 读回筛选档位。
 *
 * 只认 provider / enabled / limit 三个键：
 *   · `q`（搜索框）**不持久化** —— 下次打开页面看到一张被过滤过的表，而搜索框的
 *     内容又不在视野里，是最容易让人以为「账号丢了」的一种状态；
 *   · `provider` **照收**（与两档分段同一档的「怎么看这张表」偏好）：存盘里那个家
 *     已经没了的情况由 `normalizeProviderFilter` 复位成「全部」，不靠读盘时丢弃 ——
 *     读盘丢弃会让「上次筛的是谁家」无缘无故地丢，而它本来还能自愈。
 */
function loadFilter(): AccountFilter {
  const defaults: AccountFilter = { group: 'all', provider: 'all', enabled: 'all', limit: 'all', q: '', tag: '' }
  const stored = shared().wbFilterMemory?.load(FILTERS_KEY, defaults) || defaults
  return {
    group: String(stored.group || 'all'),
    provider: String(stored.provider || 'all'),
    enabled: String(stored.enabled || 'all'),
    limit: String(stored.limit || 'all'),
    q: '',
    tag: String((stored as { tag?: unknown }).tag || ''),
  }
}

/** 折叠分组：存的是 provider id 数组（集合语义，顺序无意义） */
function loadCollapsed(): Set<string> {
  try {
    const raw = JSON.parse(localStorage.getItem(COLLAPSED_KEY) || '[]') as unknown
    return new Set(Array.isArray(raw) ? raw.map(item => String(item)).filter(Boolean) : [])
  } catch {
    return new Set()
  }
}

/** 账号名掩码的当前偏好（设置页也要读同一份，故与 loadNamesHidden 同源导出） */
export function readNamesHidden(): boolean {
  return loadNamesHidden()
}

/** 组头合计口径的当前偏好（设置页读它摆开关） */
export function readGroupTotalFiltered(): boolean {
  return loadGroupTotalFiltered()
}

function loadNamesHidden(): boolean {
  try {
    return localStorage.getItem(NAMES_HIDDEN_KEY) === '1'
  } catch {
    return false
  }
}

/** 组头合计口径：只有明确存过 '1' 才算「按筛选」，没存过 / 存坏都按整组（默认关闭） */
function loadGroupTotalFiltered(): boolean {
  try {
    return localStorage.getItem(GROUP_TOTAL_FILTERED_KEY) === '1'
  } catch {
    return false
  }
}

/* ─── store ─────────────────────────────────── */

let store: AccountsStore = {
  version: 0,
  detailRecoveryRevision: 0,
  listBusy: false,
  listError: '',
  filter: loadFilter(),
  usageFailedOnly: false,
  collapsed: loadCollapsed(),
  selected: new Set<string>(),
  connections: new Map<string, number>(),
  dialog: null,
  namesHidden: loadNamesHidden(),
  usageBusy: false,
  usageBatch: null,
  usageInflight: new Set<string>(),
  usageTasks: new Map(),
  usageStarting: new Set(),
  visibleUsageIds: [],
  groupTotalFiltered: loadGroupTotalFiltered(),
  groupSort: loadGroupSort(),
  sorting: null,
  sortBusy: false,
  providerGroups: null,
  tags: null,
}

const listeners = new Set<() => void>()

export function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function getStore(): AccountsStore {
  return store
}

export function patch(partial: Partial<AccountsStore>): void {
  store = { ...store, ...partial, version: store.version + 1 }
  listeners.forEach(listener => listener())
}

/** 原地改过 Map / Set 之后调它（内容变了但对象引用没变） */
export function bump(): void {
  patch({})
}

/** 触发账号详情恢复：清除此前超时/失败标记，并重新拉取缺失或失效的详情。 */
export function requestDetailRecovery(): void {
  patch({ detailRecoveryRevision: store.detailRecoveryRevision + 1 })
}

/* ─── 从后端快照派生的读法（唯一入口）─────────── */

export function snapshot(): AccountsSnapshot | null | undefined {
  return shared().wbApp?.getState?.()?.accounts
}

const EMPTY_ACCOUNTS: AccountRecord[] = []
let indexedAccounts: AccountRecord[] = EMPTY_ACCOUNTS
let accountIndex = new Map<string, AccountRecord>()

export function allAccounts(): AccountRecord[] {
  const list = snapshot()?.accounts
  return Array.isArray(list) ? list : EMPTY_ACCOUNTS
}

/** 插件未就绪的账号摘要；旧后端只有数量时使用中性的「未加载」原因。 */
export function hiddenAccounts(): HiddenAccountsSummary {
  const hidden = snapshot()?.hiddenAccounts
  const raw = hidden?.byProvider
  const byProvider: Record<string, number> = {}
  if (raw && typeof raw === 'object' && !Array.isArray(raw)) {
    for (const [provider, count] of Object.entries(raw)) {
      const value = Number(count)
      if (Number.isFinite(value) && value > 0) byProvider[provider] = value
    }
  }
  const details = new Map<string, HiddenAccountProvider>()
  for (const item of Array.isArray(hidden?.providers) ? hidden.providers : []) {
    if (!item || typeof item.id !== 'string' || !item.id) continue
    const reason = item.reason === 'not_installed' || item.reason === 'pack_disabled'
      || item.reason === 'provider_disabled' || item.reason === 'loading' || item.reason === 'load_failed'
      || item.reason === 'load_timeout' || item.reason === 'legacy_unsupported'
      || item.reason === 'replaced_by_template' ? item.reason : 'not_loaded'
    details.set(item.id, {
      id: item.id,
      label: typeof item.label === 'string' && item.label ? item.label : item.id,
      count: Number(item.count) || 0,
      reason,
      packId: item.packId,
      startup: item.startup,
      templateKey: typeof item.templateKey === 'string' && item.templateKey ? item.templateKey : null,
    })
  }
  const providers = Object.entries(byProvider).map(([id, count]): HiddenAccountProvider => {
    const detail = details.get(id)
    return {
      id,
      count,
      label: detail?.label || shared().wbProviders?.labelOf?.(id) || id,
      reason: detail?.reason || 'not_loaded',
      packId: detail?.packId,
      startup: detail?.startup,
      templateKey: detail?.templateKey,
    }
  }).sort((a, b) => b.count - a.count)
  const total = Number(hidden?.total)
  return { total: Number.isFinite(total) && total > 0 ? total : 0, byProvider, providers }
}

/** 按快照数组引用缓存索引，避免单条与批量查询反复线性扫描。 */
export function findAccount(id: string): AccountRecord | null {
  const accounts = allAccounts()
  if (accounts !== indexedAccounts) {
    indexedAccounts = accounts
    accountIndex = new Map(accounts.map(account => [account.id, account]))
  }
  const account = accountIndex.get(id)
  return account ? cachedAccount(account) : null
}

/** 当前可见账号（筛选 + 搜索）与分段计数共用 accounts-domain 的同一份口径。
 *  `usageOf`（余额读数查找）与 `tokenUsageOf`（Token 周期消耗读数查找）由调用方
 *  注入：限流维度把「余额不足已跳过 / Token 限额已跳过」都算进已限流，而两份缓存
 *  都在 accounts-data（本文件不反向依赖它，避免 store⇄data 成环） */
export function visibleList(usageOf?: UsageLookup, tokenUsageOf?: TokenUsageLookup): AccountRecord[] {
  return groupView(usageOf, tokenUsageOf).groups.flatMap(group => group.accounts)
}

export type GroupView = {
  /** 要渲染的组（按下面的规则去过） */
  groups: AccountGroup[]
  /** **全部**组（不套展示规则）：整队重排要按它拼完整队列（后端要求「全部账号的
   *  一个排列」，少一条就 400），落点换算也按它 —— 见 accounts-page 的 onDrop */
  allGroups: AccountGroup[]
}

/**
 * 分组视图（账号页的显示口径）：组序 = 各家队首的先后，组内只留可见的行。
 * 与 `visibleList` 同源 —— 组内可见行按组序拼起来就是可见列表的顺序。
 *
 * ── 唯一一条「整组不显示」的规则：没有可见的行 ──────────────────
 * 筛选（提供商 / 状态 / 限额）或搜索把这一家的行全裁掉了就不渲染它 —— 留一段只有组头
 * 的空壳只是占地方。它由**筛选自己**决定：状态筛「启用」时全禁用的家自然一条不剩而被
 * 收走，而状态筛「全部」时它们都在（那正是「全部」该有的样子）。
 *
 * ⚠️ 曾经还有第二条规则：「一个启用的都没有」的组一律不显示。它与「状态 = 全部」
 * 直接冲突 —— 用户把筛选都拨回「全部」，那些**整家全禁用**的分组（往往正是账号
 * 最多的几家）仍连着账号一起消失，而分段徽标上写的还是全部账号数。分组带上本来就写着
 * 「N 个账号 · 启用 0 · 禁用 N」，一家是不是全禁用由它自己说清楚，不该由「整组消失」
 * 来表达。这条规则已删除。
 */
export function groupView(
  usageOf?: UsageLookup,
  tokenUsageOf?: TokenUsageLookup,
): GroupView {
  const allGroups = accountGroups(
    allAccounts(),
    account => matchesFilter(account, store.filter, usageOf, tokenUsageOf, providerGroupOf),
    usageOf,
    tokenUsageOf,
    groupSortRules,
    store.sorting || snapshot()?.sorting,
  )
  const groups = allGroups.filter(group => group.accounts.length > 0)
  return { groups, allGroups }
}

/** 已保存的选择优先；未配置的家按当前申报能力生成默认规则。 */
export function groupSortRules(provider: string): GroupSortRule[] {
  const effective = store.sorting?.rules[provider] || snapshot()?.sorting?.rules[provider]
  const saved = effective || store.groupSort[provider]
  if (saved) {
    const rules = saved.map(rule => ({ ...rule }))
    return [...rules, ...defaultGroupSortRules(provider).filter(rule => !rules.some(current => current.key === rule.key)).map(rule => ({ ...rule, on: false }))]
  }
  return defaultGroupSortRules(provider)
}

/** 这一家有没有**显式改过**规则（设置弹窗据此决定「恢复默认」是否可点） */
export function hasCustomGroupSort(provider: string): boolean {
  return Object.prototype.hasOwnProperty.call(store.sorting?.configured || store.groupSort, provider)
}

export function providerSummaryList(): Array<{ id: string; label: string; count: number }> {
  return providerSummaries(snapshot())
}

export function segmentCounts(usageOf?: UsageLookup, tokenUsageOf?: TokenUsageLookup): Record<string, number> {
  return filterCounts(allAccounts(), store.filter, usageOf, tokenUsageOf, providerGroupOf)
}

/* ─── 提供商自定义分组 ─────────────────────────── */

export const PROVIDER_GROUP_COLORS: ReadonlyArray<{ key: string; label: string; hex: string }> = [
  { key: 'blue', label: '蓝色', hex: '#2563eb' },
  { key: 'emerald', label: '绿色', hex: '#10b981' },
  { key: 'amber', label: '琥珀', hex: '#f59e0b' },
  { key: 'violet', label: '紫色', hex: '#8b5cf6' },
  { key: 'rose', label: '玫红', hex: '#f43f5e' },
  { key: 'slate', label: '灰蓝', hex: '#64748b' },
]

export function providerGroupColorHex(color: string | undefined): string {
  return PROVIDER_GROUP_COLORS.find(item => item.key === color)?.hex ?? '#2563eb'
}

const EMPTY_PROVIDER_GROUPS: ProviderGroupsSettings = { groups: [], assignments: {} }

export function providerGroups(): ProviderGroupsSettings {
  const source = store.providerGroups || snapshot()?.providerGroups
  if (!source || !Array.isArray(source.groups)) return EMPTY_PROVIDER_GROUPS
  return {
    groups: source.groups,
    assignments: source.assignments && typeof source.assignments === 'object' ? source.assignments : {},
  }
}

export function providerGroupOf(provider: string): string {
  if (!provider) return ''
  const settings = providerGroups()
  const assigned = settings.assignments[provider] || ''
  if (!assigned) return ''
  return settings.groups.some(group => group.id === assigned) ? assigned : ''
}

export function providerGroupMeta(provider: string): ProviderCustomGroup | null {
  const groupId = providerGroupOf(provider)
  if (!groupId) return null
  return providerGroups().groups.find(group => group.id === groupId) || null
}

export function acceptProviderGroups(next: ProviderGroupsSettings | null | undefined): void {
  if (!next || !Array.isArray(next.groups)) return
  patch({
    providerGroups: {
      groups: next.groups,
      assignments: next.assignments && typeof next.assignments === 'object' ? next.assignments : {},
    },
  })
}

export async function saveProviderGroups(next: ProviderGroupsSettings): Promise<boolean> {
  const api = shared().workbuddyDesktop
  if (!api?.saveProviderGroups) {
    toast(t('提供商分组保存接口不可用，请更新网关后重试'), 'err')
    return false
  }
  try {
    const saved = await api.saveProviderGroups(next)
    const normalized: ProviderGroupsSettings = saved && Array.isArray(saved.groups)
      ? { groups: saved.groups, assignments: saved.assignments || {} }
      : next
    const snap = snapshot()
    if (snap) snap.providerGroups = normalized
    patch({ providerGroups: normalized })
    normalizeGroupFilter()
    return true
  } catch (error) {
    toast(t('保存提供商分组失败：{message}', { message: errorMessage(error) }), 'err')
    return false
  }
}

/** 全局有效消耗队列的位置，不受筛选影响。 */
export function seats(): Map<string, { position: number; total: number }> {
  return positionMap(allAccounts(), store.sorting || snapshot()?.sorting)
}

/* ─── 筛选 ─────────────────────────────────── */

function persistFilter(): void {
  // 只落 group / provider / enabled / limit：搜索词（q）是一次性的动作，不跨次启动（见 loadFilter）
  shared().wbFilterMemory?.save(FILTERS_KEY, {
    group: store.filter.group,
    provider: store.filter.provider,
    enabled: store.filter.enabled,
    limit: store.filter.limit,
    tag: store.filter.tag || '',
  })
}
/** 标签筛选：传标签 id；默认空串（不筛） */
export function setTagFilter(value: string): void {
  const tag = value && value !== 'all' ? value : ''
  if ((store.filter.tag || '') === tag) return
  patch({ filter: { ...store.filter, tag } })
  persistFilter()
}

/** 搜索框：账号名 / 备注 / 邮箱 / 标识的关键字过滤（不落盘） */
export function setSearchFilter(value: string): void {
  if (store.filter.q === value) return
  patch({ filter: { ...store.filter, q: value } })
}

/** 自定义分组下拉：'all' / '__ungrouped__' / 某个 groupId。切换分组时若当前提供商不属于新分组，自动重置提供商为「全部」 */
export function setGroupFilter(value: string): void {
  const group = value || 'all'
  if (store.filter.group === group) return
  let nextProvider = store.filter.provider
  if (nextProvider !== 'all' && group !== 'all') {
    const assigned = providerGroupOf(nextProvider)
    const matched = group === '__ungrouped__' ? assigned === '' : assigned === group
    if (!matched) nextProvider = 'all'
  }
  patch({ filter: { ...store.filter, group, provider: nextProvider } })
  persistFilter()
}

/** 提供商下拉：'all' 或某个 provider id。与两档分段同一档的偏好，落盘 + 重绘 */
export function setProviderFilter(value: string): void {
  const provider = value || 'all'
  if (store.filter.provider === provider) return
  patch({ filter: { ...store.filter, provider } })
  persistFilter()
}

/** 切了档位：落盘 + 重绘。限流维度与启用状态联动 —— 状态筛成「禁用」时正常 / 有限流
 *  都不存在，于是把限流复位为「全部」（置灰由视图侧的 options.disabled 表达） */
export function setSegmentFilter(key: 'enabled' | 'limit', value: string): void {
  const filter: AccountFilter = { ...store.filter, [key]: value }
  if (filter.enabled === 'disabled' && filter.limit !== 'all') filter.limit = 'all'
  if (store.filter.enabled === filter.enabled && store.filter.limit === filter.limit) return
  patch({ filter })
  persistFilter()
}

/** 有没有任何筛选 / 搜索在生效（顺序锁定与「清除筛选」提示共用这一条口径） */
export function filterActive(): boolean {
  return store.filter.group !== 'all'
    || store.filter.provider !== 'all'
    || store.filter.enabled !== 'all'
    || store.filter.limit !== 'all'
    || (store.filter.tag || '') !== ''
    || store.filter.q.trim() !== ''
    || store.usageFailedOnly
}

export function setUsageFailedOnly(next: boolean): void {
  if (store.usageFailedOnly === next) return
  patch({ usageFailedOnly: next })
}

/** 一键复位：搜索词 + 筛选档位（分组 / 提供商 / 状态 / 限额）。
 *  筛选状态下列表被裁过，顺序拖不动 —— 想调整时点它 */
export function clearFilter(): void {
  patch({ filter: { group: 'all', provider: 'all', enabled: 'all', limit: 'all', q: '', tag: '' }, usageFailedOnly: false })
  persistFilter()
}

/** 当前选中的分组已被删或尚未建立任何分组时复位为「全部」。 */
export function normalizeGroupFilter(): void {
  const group = store.filter.group
  if (group === 'all') return
  const settings = providerGroups()
  if (!settings.groups.length) {
    patch({ filter: { ...store.filter, group: 'all' } })
    persistFilter()
    return
  }
  if (group !== '__ungrouped__' && !settings.groups.some(item => item.id === group)) {
    patch({ filter: { ...store.filter, group: 'all' } })
    persistFilter()
  }
}

/**
 * 提供商筛选指向的家已经不在摘要里（账号删光、家也删了）就复位成「全部」。
 *
 * 不复位的话界面会说谎：下拉里找不到那一项，回落显示「全部」，而列表仍被那个
 * 家过滤着。仍在摘要里、只是一条账号都没有的家**不复位** —— 用户可能正要去添加。
 */
export function normalizeProviderFilter(): void {
  const provider = store.filter.provider
  if (provider === 'all') return
  if (providerSummaryList().some(item => item.id === provider)) return
  patch({ filter: { ...store.filter, provider: 'all' } })
  persistFilter()
}

/* ─── 分组折叠（只看某几家时用；与筛选同一档的展示偏好）─────── */

/**
 * 折叠状态落盘。
 *
 * **必须写传进来的那一份**（即将生效的新集合），不能写 `store.collapsed`：
 * 本函数在 `patch()` 之前调用，那一刻 `store.collapsed` 还是**改动前**的旧集合 ——
 * 写成旧值，存档就永远落后一次操作（界面上收起了、重启后却是上一次的状态；
 * 用户那边看到的现象正是「展开之后下次打开还是折叠的，这个状态好像不记忆」）。
 * 写成参数而不是让它自己读 store，就是为了让这个坑不可能再踩。
 */
function persistCollapsed(collapsed: ReadonlySet<string>): void {
  try {
    localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...collapsed]))
  } catch { /* 隐私模式等存不了就算了：本次会话内仍然生效 */ }
}

export function groupCollapsed(provider: string): boolean {
  return store.collapsed.has(provider)
}

export function toggleGroupCollapsed(provider: string): void {
  const next = new Set(store.collapsed)
  if (next.has(provider)) next.delete(provider)
  else next.add(provider)
  persistCollapsed(next)
  patch({ collapsed: next })
}

/**
 * 折叠 / 展开全部。
 *
 * `providers` 由页面传**全部分组**（不套筛选）：按钮上的字是「全部」，效果就得是全部。
 * 曾经只传当前可见的组，于是留下「被筛选挡住的那几家仍是折叠的」这种看不见的残留 ——
 * 用户筛回来时看到它们还是收着的，只会判断成「展开全部没生效 / 状态没记住」。
 * 逐组折叠（分组带的箭头、⋯ 菜单）才是表达「只看某几家」的手动入口。
 */
export function setAllGroupsCollapsed(providers: string[], collapsed: boolean): void {
  const next = new Set(store.collapsed)
  for (const provider of providers) {
    if (collapsed) next.add(provider)
    else next.delete(provider)
  }
  persistCollapsed(next)
  patch({ collapsed: next })
}

/* ─── 勾选（只作用于当前勾选，不随筛选变化自动增减）─── */

export function isPicked(id: string): boolean {
  return store.selected.has(id)
}

export function togglePick(id: string, picked: boolean): void {
  const next = new Set(store.selected)
  if (picked) next.add(id)
  else next.delete(id)
  patch({ selected: next })
}

export function setAllPicked(ids: string[], picked: boolean): void {
  const next = new Set(store.selected)
  for (const id of ids) {
    if (picked) next.add(id)
    else next.delete(id)
  }
  patch({ selected: next })
}

export function clearSelection(): void {
  patch({ selected: new Set<string>() })
}

/* ─── 账号名隐藏 ─────────────────────────────── */

export function toggleNamesHidden(): void {
  const next = !store.namesHidden
  try { localStorage.setItem(NAMES_HIDDEN_KEY, next ? '1' : '0') } catch { /* 存不了只影响下次启动 */ }
  patch({ namesHidden: next })
}

/** 显式写入账号名掩码（设置页的开关用它；账号页表头那颗眼睛走 toggle） */
export function setNamesHidden(next: boolean): void {
  try { localStorage.setItem(NAMES_HIDDEN_KEY, next ? '1' : '0') } catch { /* 存不了只影响下次启动 */ }
  patch({ namesHidden: next })
}

/* ─── 组头合计口径 ───────────────────────────── */

/**
 * 从存储里重读合计口径并同步到本页（只在**别的文档 / 窗口**改过时用得上）。
 *
 * 同一个文档内设置页与账号页共用这一份 store，设置页的写入直接走
 * `setGroupTotalFiltered`，本页不需要再读盘。这条路径留给「另一个窗口 / 另一份
 * 面板」改了偏好之后的 `storage` 事件 —— 不跟的话，那个窗口里拨的开关要刷新
 * 整页才生效。没变化时不 patch，免得每次存储事件都白白重画一遍表格。
 */
export function syncGroupTotalPreference(): void {
  const next = loadGroupTotalFiltered()
  if (next === store.groupTotalFiltered) return
  patch({ groupTotalFiltered: next })
}

export function setGroupTotalFiltered(next: boolean): void {
  try { localStorage.setItem(GROUP_TOTAL_FILTERED_KEY, next ? '1' : '0') } catch { /* 存不了只影响下次启动 */ }
  patch({ groupTotalFiltered: next })
}

/**
 * 星号掩码：按原名长度生成、4~12 个封顶 —— 完全不保长会把账号列压成短短一截，与关闭时
 * 版式差得太多；封顶 12 则不让超长名字把星号串拉到撑破列宽。
 */
export function maskName(name: string): string {
  return '*'.repeat(Math.min(Math.max(name.length, 4), 12))
}
