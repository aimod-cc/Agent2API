import { t } from '../i18n'
import { target as remoteTarget } from './desktop-connection'
import { acceptProxyPool } from './proxy-pool-cache'
import type { ProxyUsage } from '../../../ui-shared/proxy-usage'
import type { ClashProxySnapshot } from '../../../ui-shared/clash-proxy'

export type ProxyScope = 'server' | 'client'

export function isRemoteDesktop(): boolean {
  return Boolean(remoteTarget())
}

/* ─── 后端形态 ───────────────────────────────── */

export type ProxyPoolItem = ProxyUsage & {
  id: string
  name: string
  source: string
  enabled: boolean
  sourceEnabled?: boolean
  localDisabled?: boolean
  deletable?: boolean
  listenerUid?: string
  protocol: string
  host: string
  port: number | null
  username: string
  password: string
  nonDirect?: boolean
  createdAt: number
  updatedAt: number
  lastTest: {
    success?: boolean
    ip?: string
    durationMs?: number
    at?: number
    error?: string | null
  } | null
  resolved: { protocol?: string; host?: string; port?: number | null; label?: string } | null
  resolveError: string | null
}

export type ProxyPoolPayload = {
  items?: ProxyPoolItem[]
  removed?: string
  updateProxyReset?: boolean
  updateProxyResetSaved?: boolean
  clash?: ClashProxySnapshot
  changes?: number
  syncError?: string | null
  imported?: import('../../../ui-shared/proxy-import').ProxyImportReport
}

export type ProxyTestResult = {
  success?: boolean
  status?: unknown
  ip?: string
  durationMs?: unknown
  error?: string
  /** 结果没能落库时的原因（测试结论仍然有效） */
  saveError?: string
  items?: ProxyPoolItem[]
}

export type ProxySettings = {
  testUrl?: string
  defaults?: { testUrl?: string }
}

/* ─── 桥（只声明本页用到的成员；不 declare global，理由见 accounts-shared）─── */

export type ProxyPoolBridge = {
  getProxyPool?: () => Promise<ProxyPoolPayload | null | undefined>
  createProxyPoolItem?: (payload: Record<string, unknown>) => Promise<ProxyPoolPayload | null | undefined>
  updateProxyPoolItem?: (payload: Record<string, unknown>) => Promise<ProxyPoolPayload | null | undefined>
  setProxyPoolItemEnabled?: (payload: { id: string; enabled: boolean }) => Promise<ProxyPoolPayload | null | undefined>
  removeProxyPoolItem?: (id: string, options?: { resetUpdateProxy?: boolean }) => Promise<ProxyPoolPayload | null | undefined>
  testProxyPoolItem?: (id: string) => Promise<ProxyTestResult | null | undefined>
  syncClashToProxyPool?: () => Promise<ProxyPoolPayload | null | undefined>
  /** 测**未保存**的表单内容（弹窗里的「测试出口」，payload 是 `{proxy}`） */
  testProxy?: (payload: { proxy: unknown }) => Promise<ProxyTestResult | null | undefined>
  /** 连通性测试目标网址 */
  getProxySettings?: () => Promise<ProxySettings | null | undefined>
  saveProxySettings?: (payload: Record<string, unknown>) => Promise<ProxySettings | null | undefined>
  /** 远端连接模式下的当前桌面设备本机代理池 */
  getClientProxyPool?: () => Promise<ProxyPoolPayload | null | undefined>
  createClientProxyPoolItem?: (payload: Record<string, unknown>) => Promise<ProxyPoolPayload | null | undefined>
  updateClientProxyPoolItem?: (payload: Record<string, unknown>) => Promise<ProxyPoolPayload | null | undefined>
  setClientProxyPoolItemEnabled?: (payload: { id: string; enabled: boolean }) => Promise<ProxyPoolPayload | null | undefined>
  removeClientProxyPoolItem?: (id: string, options?: { resetUpdateProxy?: boolean }) => Promise<ProxyPoolPayload | null | undefined>
  testClientProxyPoolItem?: (id: string) => Promise<ProxyTestResult | null | undefined>
  syncClashToClientProxyPool?: () => Promise<ProxyPoolPayload | null | undefined>
  testClientProxy?: (payload: { proxy: unknown }) => Promise<ProxyTestResult | null | undefined>
  getClientProxySettings?: () => Promise<ProxySettings | null | undefined>
  saveClientProxySettings?: (payload: Record<string, unknown>) => Promise<ProxySettings | null | undefined>
}

export type ProxySharedWindow = {
  workbuddyDesktop?: ProxyPoolBridge
  wbApp?: {
    toast?: (message: string, kind?: 'err' | 'ok') => void
    formatTime?: (value: unknown) => string
    /** 当前页标识：首屏只在用户正看着本页时才自拉一次 */
    readonly currentPage?: string
  }
}

export function wb(): ProxySharedWindow {
  return window as unknown as ProxySharedWindow
}

export function toast(message: string, kind?: 'err' | 'ok'): void {
  wb().wbApp?.toast?.(message, kind)
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function formatTime(value: unknown): string {
  return wb().wbApp?.formatTime?.(value) || ''
}

/** 耗时文案：`2300` → `2.3s`，`230` → `230ms`（与账号弹窗的出口测试同一口径） */
export function durationText(value: unknown): string {
  const ms = Number(value)
  if (!Number.isFinite(ms) || ms < 0) return ''
  return ms < 1000 ? `${Math.round(ms)}ms` : `${(ms / 1000).toFixed(1)}s`
}

export function itemName(item: ProxyPoolItem | null | undefined): string {
  return String(item?.name || item?.id || '')
}

export function canRemoveItem(item: ProxyPoolItem): boolean {
  return typeof item.deletable === 'boolean' ? item.deletable : item.source !== 'clash'
}

/* ─── store ─────────────────────────────────── */

type PoolState = {
  scope: ProxyScope
  data: ProxyPoolPayload | null
  cache: Record<ProxyScope, ProxyPoolPayload | null>
  loading: boolean
  syncing: boolean
  error: string
  /** 正在测试的条目 id（行内按钮的文案与去重闸；批量测试时是「当前那一条」） */
  testing: string | null
  /** 写操作 / 单条同步在途的条目 id（该行的开关与按钮禁用，防连点） */
  pending: ReadonlySet<string>
  /** 批量操作在途（批量按钮的禁用与进度文案） */
  batchBusy: boolean
  /** 批量测试的进度 `{done, total}`；null = 没在跑 */
  batchProgress: { done: number; total: number } | null
  /** 勾选的条目 id（只作用于当前勾选，不随列表刷新自动增减 —— 消失的会被剔除） */
  selected: ReadonlySet<string>
}

let state: PoolState = {
  scope: 'server',
  data: null,
  cache: { server: null, client: null },
  loading: false,
  syncing: false,
  error: '',
  testing: null,
  pending: new Set<string>(),
  batchBusy: false,
  batchProgress: null,
  selected: new Set<string>(),
}

const loadSeq: Record<ProxyScope, number> = { server: 0, client: 0 }

const listeners = new Set<() => void>()

export function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function getSnapshot(): PoolState {
  return state
}

function patch(partial: Partial<PoolState>): void {
  state = { ...state, ...partial }
  listeners.forEach(listener => listener())
}

function resolveScope(scope?: ProxyScope): ProxyScope {
  if (!isRemoteDesktop()) return 'server'
  return scope ?? state.scope
}

export function getScope(): ProxyScope {
  return resolveScope(state.scope)
}

export function setScope(next: ProxyScope): void {
  const resolved = resolveScope(next)
  if (resolved === state.scope) return
  if (state.syncing || state.batchBusy || state.testing || state.pending.size) return
  patch({
    scope: resolved,
    data: state.cache[resolved],
    error: '',
    loading: false,
    selected: new Set<string>(),
  })
  void loadPanel(false, resolved)
}

/** 当前列表（`[]` = 还没读到或一条都没有，用 `state.data` 区分） */
export function items(): ProxyPoolItem[] {
  return state.data?.items ?? []
}

/** 「全选」的作用域：当前列表里的全部条目 id（顺序与表格一致） */
export function pickableIds(): string[] {
  return items().map(item => item.id)
}

/* ─── 勾选 ───────────────────────────────────── */

export function isPicked(id: string): boolean {
  return state.selected.has(id)
}

export function togglePick(id: string, picked: boolean): void {
  const next = new Set(state.selected)
  if (picked) next.add(id)
  else next.delete(id)
  patch({ selected: next })
}

export function setAllPicked(ids: string[], picked: boolean): void {
  const next = new Set(state.selected)
  for (const id of ids) {
    if (picked) next.add(id)
    else next.delete(id)
  }
  patch({ selected: next })
}

export function clearSelection(): void {
  patch({ selected: new Set<string>() })
}

export function accept(
  payload: ProxyPoolPayload | null | undefined,
  targetScope: ProxyScope = state.scope,
): void {
  if (!payload || typeof payload !== 'object' || !Array.isArray(payload.items)) return
  const scope = resolveScope(targetScope)
  const merged = { ...state.cache[scope], ...payload }
  const nextCache = { ...state.cache, [scope]: merged }
  if (scope === state.scope) {
    const alive = new Set(payload.items.map(item => item.id))
    const selected = new Set([...state.selected].filter(id => alive.has(id)))
    patch({ cache: nextCache, data: merged, error: '', selected })
  } else {
    patch({ cache: nextCache })
  }
  // 只有远程服务器（或本机网关）代理池同步到账号页共享缓存；本机切号代理池严格隔离。
  if (scope === 'server') {
    acceptProxyPool(payload.items)
  }
}

/* ─── 取数与单条动作 ─────────────────────────── */

export async function loadPanel(silent = false, targetScope?: ProxyScope): Promise<void> {
  const scope = resolveScope(targetScope)
  const bridge = wb().workbuddyDesktop
  const getter = scope === 'client' ? bridge?.getClientProxyPool : bridge?.getProxyPool
  if (typeof getter !== 'function') {
    if (scope === state.scope) {
      patch({ error: t('当前环境不支持代理池（桥接方法缺失）') })
    }
    return
  }
  const seq = ++loadSeq[scope]
  if (!silent && scope === state.scope) patch({ loading: true })
  try {
    const data = await getter()
    if (seq !== loadSeq[scope]) return
    if (!data || !Array.isArray(data.items)) throw new Error(t('代理列表响应异常'))
    accept(data, scope)
  } catch (error) {
    if (seq !== loadSeq[scope]) return
    if (scope === state.scope) {
      patch({ error: errorMessage(error) })
      if (!silent) toast(t('代理列表加载失败：{reason}', { reason: errorMessage(error) }), 'err')
    }
  } finally {
    if (seq === loadSeq[scope] && scope === state.scope) {
      patch({ loading: false })
    }
  }
}

export async function syncClash(): Promise<void> {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const syncer = scope === 'client' ? bridge?.syncClashToClientProxyPool : bridge?.syncClashToProxyPool
  if (typeof syncer !== 'function') {
    toast(t('当前环境不支持同步（桥接方法缺失）'), 'err')
    return
  }
  if (state.syncing || state.batchBusy || state.testing || state.pending.size) return
  patch({ syncing: true })
  try {
    const data = await syncer()
    if (!data || !Array.isArray(data.items)) throw new Error(t('代理列表响应异常'))
    accept(data, scope)
    if (data.syncError) toast(t('没能同步：{reason}', { reason: data.syncError }), 'err')
    else toast(data.changes
      ? t('✅ 已同步 EasyClash 出口（{n} 项变更）', { n: data.changes })
      : t('已是最新，没有需要同步的变更'), 'ok')
  } catch (error) {
    toast(t('同步失败：{reason}', { reason: errorMessage(error) }), 'err')
  } finally {
    patch({ syncing: false })
  }
}

export async function testItem(item: ProxyPoolItem): Promise<void> {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const tester = scope === 'client' ? bridge?.testClientProxyPoolItem : bridge?.testProxyPoolItem
  if (typeof tester !== 'function') {
    toast(t('当前环境不支持代理测试（桥接方法缺失）'), 'err')
    return
  }
  if (state.testing) return
  patch({ testing: item.id })
  try {
    const data = await tester(item.id)
    if (data?.items) accept({ items: data.items }, scope)
    if (data?.success) {
      const suffix = durationText(data.durationMs)
      // 出口 IP / 耗时是附带读数：IP 是后端数据、耗时只有数字，各自做形参不做键
      toast(t('✅ 「{name}」出口可用{ip}{took}', {
        name: itemName(item),
        ip: data.ip ? t('　出口 IP {ip}', { ip: data.ip }) : '',
        took: suffix ? `　${suffix}` : '',
      }))
    } else {
      toast(t('❌ 「{name}」{error}', { name: itemName(item), error: data?.error || t('连接失败') }), 'err')
    }
    if (data?.saveError) toast(t('测试结果没能记下：{reason}', { reason: data.saveError }), 'err')
  } catch (error) {
    toast(t('测试失败：{reason}', { reason: errorMessage(error) }), 'err')
  } finally {
    patch({ testing: null })
  }
}

export async function toggleItem(item: ProxyPoolItem, enabled: boolean): Promise<void> {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const setter = scope === 'client' ? bridge?.setClientProxyPoolItemEnabled : bridge?.setProxyPoolItemEnabled
  if (typeof setter !== 'function') {
    toast(t('当前环境不支持启停（桥接方法缺失）'), 'err')
    return
  }
  const pending = new Set(state.pending)
  pending.add(item.id)
  patch({ pending })
  try {
    const data = await setter({ id: item.id, enabled })
    accept(data, scope)
    const name = itemName(item)
    toast(enabled ? t('已启用「{name}」', { name }) : t('已禁用「{name}」', { name }))
  } catch (error) {
    toast(t('保存失败：{reason}', { reason: errorMessage(error) }), 'err')
  } finally {
    const next = new Set(state.pending)
    next.delete(item.id)
    patch({ pending: next })
  }
}

export async function executeRemoveItem(
  item: ProxyPoolItem,
  options?: { resetUpdateProxy?: boolean },
): Promise<boolean> {
  if (!canRemoveItem(item)) {
    toast(t('该代理正在与 EasyClash 同步，不能删除（请到 EasyClash 里删）'), 'err')
    return false
  }
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const remover = scope === 'client' ? bridge?.removeClientProxyPoolItem : bridge?.removeProxyPoolItem
  if (typeof remover !== 'function') return false
  const pending = new Set(state.pending)
  pending.add(item.id)
  patch({ pending })
  try {
    const data = scope === 'client'
      ? await bridge!.removeClientProxyPoolItem!(item.id, options)
      : await bridge!.removeProxyPoolItem!(item.id, options)
    accept(data, scope)
    if (data?.updateProxyReset && data.updateProxyResetSaved === false) {
      toast(t('已删除「{name}」；更新出网线路已切回默认线路，但写入磁盘失败', { name: itemName(item) }), 'err')
    } else if (data?.updateProxyReset) {
      toast(t('已删除「{name}」，更新出网线路已恢复为默认线路', { name: itemName(item) }))
    } else {
      toast(t('已删除「{name}」', { name: itemName(item) }))
    }
    return true
  } catch (error) {
    toast(t('删除失败：{reason}', { reason: errorMessage(error) }), 'err')
    return false
  } finally {
    const next = new Set(state.pending)
    next.delete(item.id)
    patch({ pending: next })
  }
}

/* ─── 批量 ───────────────────────────────────── */

export async function batchTest(): Promise<void> {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const tester = scope === 'client' ? bridge?.testClientProxyPoolItem : bridge?.testProxyPoolItem
  if (typeof tester !== 'function') {
    toast(t('当前环境不支持代理测试（桥接方法缺失）'), 'err')
    return
  }
  if (state.batchBusy || state.testing) return
  const targets = items().filter(item => state.selected.has(item.id))
  if (!targets.length) return
  patch({ batchBusy: true, batchProgress: { done: 0, total: targets.length } })
  let ok = 0
  let failed = 0
  let saveError = ''
  for (const [index, item] of targets.entries()) {
    patch({ testing: item.id, batchProgress: { done: index, total: targets.length } })
    try {
      const data = await tester(item.id)
      if (data?.items) accept({ items: data.items }, scope)
      if (data?.success) ok += 1
      else failed += 1
      if (data?.saveError && !saveError) saveError = data.saveError
    } catch {
      failed += 1
    }
  }
  patch({ testing: null, batchBusy: false, batchProgress: null })
  const summary = failed
    ? t('批量测试完成：{ok} 个可用、{failed} 个失败（共 {total} 个）', { ok, failed, total: targets.length })
    : t('批量测试完成：{ok} 个可用（共 {total} 个）', { ok, total: targets.length })
  toast(failed ? summary : `✅ ${summary}`, failed ? 'err' : 'ok')
  if (saveError) toast(t('部分测试结果没能记下：{reason}', { reason: saveError }), 'err')
}

export function prepareBatchRemove(): { deletable: ProxyPoolItem[]; skipped: number } | null {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const remover = scope === 'client' ? bridge?.removeClientProxyPoolItem : bridge?.removeProxyPoolItem
  if (typeof remover !== 'function') return null
  // 与批量测试互斥（一条在测时删它，测试结果回来会报「条目不存在」）；
  // 行内启停 / 单条测试同理 —— 视图侧按钮也按同一组条件禁用
  if (state.batchBusy || state.testing) return null
  const picked = items().filter(item => state.selected.has(item.id))
  const deletable = picked.filter(canRemoveItem)
  const skipped = picked.length - deletable.length
  if (!deletable.length) {
    if (skipped) toast(t('选中的 {n} 条正在与 EasyClash 同步，不能删除（请到 EasyClash 里删）', { n: skipped }), 'err')
    return null
  }
  return { deletable, skipped }
}

export async function executeBatchRemove(
  deletable: ProxyPoolItem[],
  skipped: number,
  options?: { resetUpdateProxy?: boolean },
): Promise<void> {
  const scope = getScope()
  const bridge = wb().workbuddyDesktop
  const remover = scope === 'client' ? bridge?.removeClientProxyPoolItem : bridge?.removeProxyPoolItem
  if (typeof remover !== 'function') return
  if (state.batchBusy || state.testing || !deletable.length) return
  patch({ batchBusy: true, batchProgress: { done: 0, total: deletable.length } })
  let done = 0
  let failed = 0
  let firstError = ''
  let updateProxyReset = false
  let updateProxyResetSaveFailed = false
  for (const [index, item] of deletable.entries()) {
    patch({ batchProgress: { done: index, total: deletable.length } })
    try {
      const data = scope === 'client'
        ? await bridge!.removeClientProxyPoolItem!(item.id, options)
        : await bridge!.removeProxyPoolItem!(item.id, options)
      accept(data, scope)
      done += 1
      if (data?.updateProxyReset) {
        updateProxyReset = true
        if (data.updateProxyResetSaved === false) updateProxyResetSaveFailed = true
      }
    } catch (error) {
      failed += 1
      if (!firstError) firstError = errorMessage(error)
    }
  }
  patch({ batchBusy: false, batchProgress: null })
  const parts = [t('已删除 {n} 个代理', { n: done })]
  if (updateProxyReset) parts.push(t('更新出网线路已恢复为默认线路'))
  if (skipped) parts.push(t('跳过 {n} 个（EasyClash 同步）', { n: skipped }))
  if (failed) parts.push(t('失败 {n} 个（{reason}）', { n: failed, reason: firstError }))
  toast(failed ? parts.join(t('，')) : `✅ ${parts.join(t('，'))}`, failed ? 'err' : 'ok')
  if (updateProxyResetSaveFailed) {
    toast(t('更新出网线路已切回默认线路，但写入磁盘失败（重启后会恢复原线路）'), 'err')
  }
}

/** 新建 / 编辑提交（表单已在弹窗里校验过形状） */
export async function saveItem(
  editing: ProxyPoolItem | null,
  payload: Record<string, unknown>,
  targetScope: ProxyScope = state.scope,
): Promise<ProxyPoolPayload | null | undefined> {
  const scope = resolveScope(targetScope)
  const bridge = wb().workbuddyDesktop
  const body = editing ? { ...payload, id: editing.id } : payload
  const data = editing
    ? await (scope === 'client' ? bridge?.updateClientProxyPoolItem?.(body) : bridge?.updateProxyPoolItem?.(body))
    : await (scope === 'client' ? bridge?.createClientProxyPoolItem?.(body) : bridge?.createProxyPoolItem?.(body))
  if (!data || !Array.isArray(data.items)) throw new Error(t('代理列表响应异常'))
  accept(data, scope)
  return data
}

/** 测试弹窗里尚未保存的代理草稿 */
export async function testDraftProxy(
  proxy: unknown,
  targetScope: ProxyScope = state.scope,
): Promise<ProxyTestResult | null | undefined> {
  const scope = resolveScope(targetScope)
  const bridge = wb().workbuddyDesktop
  const tester = scope === 'client' ? bridge?.testClientProxy : bridge?.testProxy
  if (typeof tester !== 'function') {
    throw new Error(t('当前环境不支持代理测试（桥接方法缺失）'))
  }
  return tester({ proxy })
}

/* ─── 代理设置（设置弹窗）────────────────────── */

/** 读代理设置（设置弹窗打开时调一次；拿不到返回 null，弹窗显示读取失败） */
export async function loadSettings(targetScope: ProxyScope = state.scope): Promise<ProxySettings | null> {
  const scope = resolveScope(targetScope)
  const bridge = wb().workbuddyDesktop
  const getter = scope === 'client' ? bridge?.getClientProxySettings : bridge?.getProxySettings
  if (typeof getter !== 'function') {
    throw new Error(t('当前环境不支持代理设置（桥接方法缺失）'))
  }
  const data = await getter()
  if (!data || typeof data !== 'object') {
    throw new Error(t('代理设置响应异常'))
  }
  return data
}

export async function saveSettings(
  payload: { testUrl: string },
  targetScope: ProxyScope = state.scope,
): Promise<ProxySettings> {
  const scope = resolveScope(targetScope)
  const bridge = wb().workbuddyDesktop
  const saver = scope === 'client' ? bridge?.saveClientProxySettings : bridge?.saveProxySettings
  if (typeof saver !== 'function') {
    throw new Error(t('当前环境不支持代理设置（桥接方法缺失）'))
  }
  const data = await saver(payload)
  if (!data || typeof data !== 'object') {
    throw new Error(t('代理设置响应异常'))
  }
  return data
}
