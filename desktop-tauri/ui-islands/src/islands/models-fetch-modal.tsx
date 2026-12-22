import * as React from 'react'
import { createRoot } from 'react-dom/client'
import {
  Badge,
  Button,
  Checkbox,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  SearchInput,
  SegmentedControl,
  Switch,
} from '@ui'
import { SearchableSelect } from '../../../ui-shared/searchable-select'
import { t } from '../i18n'
import { ModelsFetchCleanDialog, ModelsFetchCustomPanel, TrashGlyph, type ManagedModelEntry } from './models-fetch-custom'
import { ModelsFetchError } from './models-fetch-error'
import {
  ACCOUNTLESS_REFRESH,
  accountLabel,
  errorMessage,
  formatTime,
  loadSavedSource,
  managedModelsOf,
  norm,
  pendingProviders,
  saveSavedSource,
  shared,
  sourceAccounts,
  toast,
  type Account,
  type OpenOptions,
  type Status,
} from './models-fetch-shared'
import { ModelsFetchTable, type RefreshItem, type Row } from './models-fetch-table'
import type { ManageModel } from './models-custom-source'

/**
 * Agent2API · 「获取模型」弹窗（模型管理页那颗按钮的本体）。
 *
 * 替换 ui/models-fetch-modal.js（innerHTML 拼 .modal-mask / .models-table 那套老类名）；
 * 对外接口与原实现**完全一致**：
 * `window.wbModelsFetchModal.open({ providerId, custom, name, onDone, onRefreshed })`，
 * 调用点（models-panel.js 的 refreshModels）一行都不用改。
 *
 * ── 两种提供商，两种形态 ────────────────────────────────────
 * · **自定义家**：清单由用户逐条登记，「拉取 → 勾选 → 导入」完整成立 —— 拉回来的 id 与本地清单
 *   比对，已在清单里的标「已添加」且复选框**禁用**（不重复导入），默认勾选未添加的那些；导入走
 *   整表提交（models-custom-source.js 的 addModels）。
 * · **内置家**：清单来自平台统一目录，上游有什么就自动有什么，没有「导入」这一步 —— 弹窗退化成
 *   「刷新各家远程目录 + 把逐家结果列清楚」（旧实现原先只有一句 3.5 秒就消失的 toast）。
 *
 * ── 打开**不自动拉取** ─────────────────────────────────────
 * 一次拉取是**逐家打上游**（十家各一次网络请求），而用户点开弹窗可能只是想看一眼各家的清单时效、
 * 或改一下「模型来源」用哪个账号；打开即拉等于把「看一眼」也变成一次全量刷新，还让「本次结果」与
 * 「上次结果」在界面上分不清。所以第一屏只渲染待获取的名单，拉取由用户点最右那颗「获取模型」触发。
 *
 * ── 逐行拉取：只刷一家，不动别家 ─────────────────────────────
 * 底部那颗是**全刷**；每一行最右还有一颗「获取 / 重新获取」——它把请求里的 `providers` 白名单收窄
 * 成这一家（后端逐家打上游，名单外的家不打网络、也不进结果，见 api/models.rs 的 `parse_providers`），
 * 回来后把这一条**并进**结果表，其余行原样留着。理由：目录刷新的成本是逐家一律打一次上游，而用户
 * 点进来常常只是刚给某一家换了账号、或想补一家的清单 —— 为这一家把十家全打一遍既慢又吵。
 *
 * 因此表体是**一条行模型**（见 buildRows）：待获取的家与已有结果的家合成同一种行，行序 = 注册表序
 * （= 左栏序；后端逐家结果与它同序，见 providers::PROVIDERS 与 implemented_kinds）。
 *
 * ── 两个回调的语义都是「后端数据变了，你那边该重取一次」──────────
 * 本弹窗只把变化告诉调用方，不替它取数：`onDone` 在自定义家导入成功后、`onRefreshed` 在内置家远程
 * 目录**真落地**后（`result.refreshed > 0`；失败 / 跳过时清单一个字没变，不通知）。
 *
 * ── 与旧实现的**刻意**差别（结构性的，业务口径不动）────────────
 * 1. 表元素 id 保留（`fm-table-intl` / `fm-table-custom`）：列宽拖动层（table-columns.js）正是按
 *    这两个选择器找表的（见它 TABLES 的 root），`col` / `th` 的 `data-col` 也是它定位列的依据 ——
 *    去掉 id 会让这两张表的列宽拖动与持久化静默失效；其余 DOM id 一律不留。
 * 2. 列宽百分数从 CSS 搬到 `<col>` 的类名上（旧 CSS 按 `#fm-table-intl .f-provider` 写，随 id 一起
 *    失效）；表仍需 `table-layout: fixed`（旧 .models-table 带的），否则百分数不生效。
 * 3. 「模型来源」的落盘记忆改成直接读同一个 localStorage 键，理由见 loadSavedSource。
 */

/* ─── 弹窗本体 ───────────────────────────────── */

/** 弹窗组件：`options` 是 open() 的入参，`onClose` 由命令式外壳提供 */
function ModelsFetchModal({ options, onClose }: { options: OpenOptions; onClose: () => void }) {
  const providerId = options.providerId
  const custom = Boolean(options.custom)
  const name = options.name || providerId
  const { onDone, onRefreshed } = options

  const [status, setStatus] = React.useState<Status>('idle')
  const [errorText, setErrorText] = React.useState('')
  const [hint, setHint] = React.useState('')
  /**
   * 在途状态（全刷 / 逐行 / 导入 / 清理，四者互斥）：置真期间不许关窗，关掉会让「到底成没成」变成未知。
   */
  const [busyKind, setBusyKind] = React.useState<'load' | 'import' | 'clean' | 'row' | 'apply' | null>(null)
  /** 逐行取数时**哪一家**在途（`busyKind === 'row'` 时有值）：那一行的按钮转「获取中…」 */
  const [busyRow, setBusyRow] = React.useState('')
  const busy = busyKind !== null
  const failed = status === 'error'
  /**
   * 本次会话是否**已经拉过**一次（打开时是 false）。弹窗打开**不自动拉取**，所以「拉过没有」
   * 是一份真实状态：按钮文案（获取模型 / 重新获取）与自定义家的状态区都读它。
   */
  const [fetched, setFetched] = React.useState(false)
  /** 自定义家：上游拉回来的模型 id（去重、保序、原样大小写） */
  const [upstream, setUpstream] = React.useState<string[]>([])
  /** 自定义家：本地清单里已有的模型（保留原始大小写及关联映射，用于判「已添加」与「已失效」） */
  const [managedModels, setManagedModels] = React.useState<ManagedModelEntry[]>(() => (
    custom ? managedModelsOf(providerId) : []
  ))
  /** 自定义家：待确认清理的失效模型（单条移除与一键清理共用同一确认框） */
  const [cleanTargets, setCleanTargets] = React.useState<ManagedModelEntry[]>([])
  /** 自定义家：勾选中的 id（原样大小写，导入时按它提交） */
  const [picked, setPicked] = React.useState<ReadonlySet<string>>(() => new Set<string>())
  /** 内置家：逐家刷新结果（status === 'ready' 时的表体） */
  const [results, setResults] = React.useState<RefreshItem[]>([])
  /** 搜索词（受控；自定义家搜模型 ID，内置家搜提供商名称/ID） */
  const [keyword, setKeyword] = React.useState('')
  /** 内置家：按获取状态筛选（全部 / 未获取 / 已获取 / 失败） */
  const [stateFilter, setStateFilter] = React.useState<'all' | 'unfetched' | 'fetched' | 'failed'>('all')
  /** 「模型来源」的落盘记忆（打开时读一次；选中即写回并更新本状态） */
  const [savedSource, setSavedSource] = React.useState<Record<string, string>>(loadSavedSource)
  const [, setSyncTick] = React.useState(0)
  const autoFetchedRef = React.useRef(false)
  const [autoEnableNewModels, setAutoEnableNewModels] = React.useState(false)
  const [savingAutoEnable, setSavingAutoEnable] = React.useState(false)
  const [providerModels, setProviderModels] = React.useState<Record<string, ManageModel[]>>({})
  const [managingProvider, setManagingProvider] = React.useState<{ id: string; label: string } | null>(null)
  const [manageKeyword, setManageKeyword] = React.useState('')
  const [manageFilter, setManageFilter] = React.useState<'all' | 'disabled' | 'enabled'>('all')
  const [manageDraft, setManageDraft] = React.useState<Record<string, boolean>>({})

  const loadManageSnapshot = React.useCallback(async (): Promise<{
    autoEnable: boolean
    byProvider: Record<string, ManageModel[]>
  } | null> => {
    if (custom) return null
    try {
      const view = await shared().workbuddyDesktop?.getModelManage?.()
      if (!view) return null
      const autoEnable = Boolean(view.autoEnableNewModels)
      const byProvider: Record<string, ManageModel[]> = {}
      const list = Array.isArray(view.models) ? view.models : []
      for (const item of list) {
        if (!item?.provider || !item?.id) continue
        ;(byProvider[item.provider] ||= []).push(item)
      }
      setAutoEnableNewModels(autoEnable)
      setProviderModels(byProvider)
      return { autoEnable, byProvider }
    } catch {
      return null
    }
  }, [custom])

  React.useEffect(() => {
    if (custom) return
    let alive = true
    const known = new Set((shared().wbProviders?.all?.() || []).map(item => item?.id ?? '').filter(Boolean))
    const missingFromSession = (shared().wbModelsPanel?.builtinProviders?.() || []).some(id => !known.has(id))
    const tasks: Array<Promise<unknown>> = []
    if (missingFromSession || known.size === 0) {
      const refreshTask = shared().wbApp?.refresh?.({ force: true })
      if (refreshTask) tasks.push(refreshTask)
    }
    const loadPanelTask = shared().wbModelsPanel?.load?.({ force: true })
    if (loadPanelTask) tasks.push(Promise.resolve(loadPanelTask))
    tasks.push(loadManageSnapshot())
    if (tasks.length) {
      void Promise.allSettled(tasks).then(() => {
        if (alive) setSyncTick(tick => tick + 1)
      })
    }
    return () => { alive = false }
  }, [custom])

  const refreshedAtOf = (pid: string): number =>
    Number(shared().wbModelsPanel?.providerRefreshedAt?.(pid)) || 0

  /** 内置家：本次范围里的家（与 scopeProviders 同源，也就是真正会进请求的名单） */
  const pending = custom ? [] : pendingProviders()
  /** 内置家的表体行（待获取的家 + 已有结果的家，未获取优先置顶，见 buildRows）；自定义家没有这条模型 */
  const rows = custom ? [] : buildRows()

  const isRowUnfetched = (row: Row): boolean => {
    if (row.item) return false
    return refreshedAtOf(row.provider) <= 0
  }

  const isRowFetched = (row: Row): boolean => {
    if (row.item) return row.item.status === 'refreshed'
    return refreshedAtOf(row.provider) > 0
  }

  const isRowFailed = (row: Row): boolean => row.item?.status === 'failed'

  const unfetchedRows = custom ? [] : rows.filter(isRowUnfetched)
  const fetchedRowsCount = custom ? 0 : rows.filter(isRowFetched).length
  const failedRowsCount = custom ? 0 : rows.filter(isRowFailed).length

  const filteredRows = custom ? [] : rows.filter(row => {
    if (stateFilter === 'unfetched' && !isRowUnfetched(row)) return false
    if (stateFilter === 'fetched' && !isRowFetched(row)) return false
    if (stateFilter === 'failed' && !isRowFailed(row)) return false
    const needle = keyword.trim().toLowerCase()
    if (!needle) return true
    return [row.label, t(row.label), row.provider].some(text => String(text || '').toLowerCase().includes(needle))
  })

  const upstreamSet = React.useMemo(() => new Set(upstream.map(norm)), [upstream])
  /** 仅在上游返回非空清单时判定本地缺失项为「已失效」，避免上游异常返回空列表误标 */
  const staleModels = React.useMemo(
    () => (custom && fetched && upstream.length > 0
      ? managedModels.filter(item => !upstreamSet.has(norm(item.id)))
      : []),
    [custom, fetched, upstream.length, managedModels, upstreamSet],
  )

  const summary = custom ? '' : intlSummary(rows)

  /**
   * 内置家的表体行：未获取过模型的提供商自动排在最前面，方便用户一眼看到新加账号尚未获取模型的提供商；
   * 组内保持注册表顺序。
   */
  function buildRows(): Row[] {
    const byProvider = new Map(results.map(item => [String(item.provider || ''), item]))
    const built: Row[] = pending.map(meta => {
      const id = String(meta.id || '')
      return { provider: id, label: String(meta.label || id), item: byProvider.get(id) }
    })
    const known = new Set(built.map(row => row.provider))
    // 后端给了结果、却不在本次待获取名单里的家（理论上不该有）：附在末尾，别把它藏起来
    for (const item of results) {
      const id = String(item.provider || '')
      if (!known.has(id)) built.push({ provider: id, label: String(item.providerLabel || id), item })
    }
    const focusId = !custom && providerId && providerId !== 'all' ? providerId : ''
    const focusGroup: Row[] = []
    const unfetchedGroup: Row[] = []
    const otherGroup: Row[] = []
    for (const row of built) {
      if (focusId && row.provider === focusId) focusGroup.push(row)
      else if (!row.item && refreshedAtOf(row.provider) <= 0) unfetchedGroup.push(row)
      else otherGroup.push(row)
    }
    return [...focusGroup, ...unfetchedGroup, ...otherGroup]
  }

  /**
   * 内置家的汇总文案（待获取 / 刷新中 / 失败 / 逐行结果四档）。计数按**行模型**算而不是按
   * `results.length`：逐行刷过一家之后表里仍是全部家，成功数只该算真拿到结果的那几家。
   */
  function intlSummary(list: Row[]): string {
    if (status === 'loading') return t('正在刷新…')
    // 失败时不留上一轮的读数：那是旧结果，与整屏的「获取失败」自相矛盾
    if (status === 'error') return ''
    const items = list.map(row => row.item).filter((item): item is RefreshItem => Boolean(item))
    if (!items.length) {
      // 点了刷、但（这些家）一条结果都没回来：如实说「没得到结果」，别提「点获取开始」
      if (fetched) return t('刷新完成，但没有得到任何结果')
      return list.length ? t('共 {n} 家 · 点「获取模型」开始', { n: list.length }) : t('0 家')
    }
    const done = items.filter(item => item.status === 'refreshed').length
    const failed = items.filter(item => item.status === 'failed').length
    return failed
      ? t('{total} 家 · 成功 {done} · 失败 {failed}', { total: list.length, done, failed })
      : t('{total} 家 · 成功 {done}', { total: list.length, done })
  }

  /**
   * 「模型来源」格的有效选中值 —— 三档优先级（逐字照抄旧实现 sourcePicker 的口径）：**落盘的
   * 选择**（上次改的那条还在列表里就用它）→ **后端回读的实际账号**（`item.accountId`；用户没选过
   * 时它就是「这次真正用的是谁」，队首）→ **列表第一条**（默认 = 队首可用账号，与后端默认选取同
   * 一条）。无可选账号与不走账号维度的家都返回空串。
   */
  function selectSource(pid: string, reported?: unknown): { list: Account[]; selected: string } {
    const list = sourceAccounts(pid)
    if (!list.length) return { list, selected: '' }
    const saved = String(savedSource[pid] || '')
    const reportedId = String(reported || '')
    const has = (id: string) => list.some(account => String(account.id) === id)
    return { list, selected: has(saved) ? saved : has(reportedId) ? reportedId : String(list[0].id) }
  }

  /**
   * 本次刷新「每家点名用哪个账号」的映射（请求体里的 `accounts`）。优先级：**表体下拉的当前值**
   * （用户刚改的）→ **落盘的记忆**（上次改的）→ 不带该家（后端按默认选取 = 队首可用账号）。行由
   * 渲染方整体重绘，所以「当前值」就是此刻屏幕上那些行的有效选中值。
   *
   * 与旧实现的一处差别（刻意的）：旧实现这一层读的是 DOM（`#fm-tbody select[data-provider]`），
   * 但它读之前就把表体换成了「正在获取…」，那层实际永远读不到东西 —— 生效的只有落盘值。这里按
   * 注释里写的口径来：把当前渲染出的行的有效选中值一并带上，请求体与用户屏幕上的下拉一致。值本身
   * 与后端默认选取是同一条账号（队首可用），行为不变。
   */
  function buildSourceMap(rows: Array<{ provider: string; reported?: unknown }>) {
    const map: Record<string, string> = {}
    for (const [id, accountId] of Object.entries(savedSource)) if (accountId) map[id] = accountId
    for (const row of rows) {
      const { selected } = selectSource(row.provider, row.reported)
      if (selected) map[row.provider] = selected
    }
    return map
  }

  /**
   * 表里每一行的「模型来源」当前值（buildSourceMap 按它取「下拉的当前值」）：行模型把**待获取的家
   * 也包含在内**，所以逐行刷过一家之后，其余行下拉里的选择照样进请求体（旧实现只按一屏结果取，
   * 逐行刷过之后就只剩那一行了）。拉取中 / 失败时表体是一行提示、没有下拉，此时这份映射只由
   * selectSource 的回落链给出，与会话里的落盘值同源。
   */
  const sourceRows: Array<{ provider: string; reported?: unknown }> =
    rows.map(row => ({ provider: row.provider, reported: row.item?.accountId }))

  /** 选中即落盘 —— 下次打开弹窗、「重新获取」都以它为准（见 loadSavedSource） */
  function rememberSource(pid: string, accountId: string) {
    setSavedSource(prev => ({ ...prev, [pid]: accountId }))
    saveSavedSource({ [pid]: accountId })
  }

  /* ─── 取数与导入 ─────────────────────────── */

  async function load(targetProviders?: string[]) {
    if (busy) return
    setBusyKind('load')
    setHint('')
    setErrorText('')
    setStatus('loading')
    try {
      if (custom) {
        const data = await shared().wbProviders?.customRequest?.(
          'POST', '/api/custom-providers/fetch-models', { providerId })
        // 去重（去空白 + 大小写不敏感）、保序、原样大小写 —— 与旧实现同一口径
        const seen = new Set<string>()
        const ids = (Array.isArray(data?.models) ? data.models : [])
          .map(value => String(value ?? '').trim())
          .filter(id => {
            const key = norm(id)
            if (!id || seen.has(key)) return false
            seen.add(key)
            return true
          })
        const managedList = managedModelsOf(providerId)
        const managedNow = new Set(managedList.map(item => norm(item.id)))
        setUpstream(ids)
        setManagedModels(managedList)
        // 默认勾选「未添加」的那些 —— 与 OmniProxy 同一默认值：用户点进来就是想补新的
        setPicked(new Set(ids.filter(id => !managedNow.has(norm(id)))))
        setFetched(true)
        setStatus('ready')
        return
      }
      // 「模型来源」下拉的选择与刷新范围随请求带上（范围见 scopeProviders）
      const refresh = shared().workbuddyDesktop?.refreshModels
      if (!refresh) throw new Error(t('模型目录刷新不可用，请重新打开面板'))
      const providers = (targetProviders && targetProviders.length
        ? targetProviders
        : pending.map(item => item.id).filter((id): id is string => Boolean(id)))
      const result = await refresh({ accounts: buildSourceMap(sourceRows), providers })
      if (!Array.isArray(result?.results) || result.results.some(item => !item || typeof item.provider !== 'string'
        || !['refreshed', 'failed', 'skipped'].includes(item.status || ''))
        || providers.some(provider => result.results!.filter(item => item.provider === provider).length !== 1)) {
        throw new Error(t('网关未返回逐家模型目录刷新结果'))
      }
      setResults(prev => targetProviders && targetProviders.length ? mergeResults(prev, result.results!) : result.results!)
      setFetched(true)
      setStatus('ready')
      // 真刷到新目录时通知调用方 —— 刷新落地只改了后端那份目录，模型管理页自持的 manage 视图
      // （左栏计数 / 行的「来源」列）读的是另一条接口（/api/models/manage），不重拉就停在旧快照。
      // 失败 / 跳过时不通知：清单一个字没变，重拉只会白跑一趟。回调不依赖本弹窗还在。
      const snap = await loadManageSnapshot()
      if (Number(result?.refreshed) > 0) {
        onRefreshed?.()
        if (targetProviders && targetProviders.length === 1) {
          const pid = targetProviders[0]
          const models = snap?.byProvider[pid] || []
          if (models.length > 0) {
            const matchedRow = pending.find(item => item.id === pid)
            const hasDisabled = models.some(item => !item.enabled)
            setManagingProvider({ id: pid, label: String(matchedRow?.label || name || pid) })
            setManageKeyword('')
            setManageFilter(!snap?.autoEnable && hasDisabled ? 'disabled' : 'all')
            setManageDraft({})
          }
        }
      }
    } catch (error) {
      setErrorText(errorMessage(error))
      setStatus('error')
    } finally {
      setBusyKind(null)
    }
  }

  React.useEffect(() => {
    if (!options.autoFetch || autoFetchedRef.current) return
    autoFetchedRef.current = true
    if (custom) {
      void load()
    } else if (providerId && providerId !== 'all') {
      void load([providerId])
    } else {
      void load()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [options.autoFetch, custom, providerId])

  /**
   * **逐行取数**（每行最右那颗）：只刷这一家。请求里的 `providers` 收窄成 `[row.provider]` —— 后端
   * 逐家打上游，名单外的家不打网络、也不进结果（见 api/models.rs 的 `parse_providers`），所以这是一
   * 次「只针对一家」的真刷新，不是拿缓存糊弄。
   *
   * 回来后**并进**结果表（mergeResults）而不是整表替换：其余行（含还没拉过的「待获取」行）原样
   * 留着，界面上只有这一行发生变化。
   *
   * 失败**不**整屏换成「获取失败」：表里其他行的结果是有效的，一行失败不该把它们一起抹掉 ——
   * 只留脚注 + toast 说清原因，并把当前行标为失败；其他行保留本轮已有结果。
   * 与全刷同一口径：`refreshed > 0` 才通知调用方（失败 / 跳过的清单一个字都没变）。
   */
  async function loadRow(row: Row) {
    if (busy || !row.provider) return
    setBusyKind('row')
    setBusyRow(row.provider)
    setHint('')
    try {
      const refresh = shared().workbuddyDesktop?.refreshModels
      if (!refresh) throw new Error(t('模型目录刷新不可用，请重新打开面板'))
      const result = await refresh({
        accounts: buildSourceMap([{ provider: row.provider, reported: row.item?.accountId }]),
        providers: [row.provider],
      })
      const items = Array.isArray(result?.results) ? result.results.filter(item => item?.provider === row.provider) : []
      if (items.length !== 1 || !['refreshed', 'failed', 'skipped'].includes(items[0].status || '')) {
        throw new Error(t('网关未返回逐家模型目录刷新结果'))
      }
      const item = items[0]
      setResults(prev => mergeResults(prev, [item]))
      setFetched(true)
      setStatus('ready')
      await loadManageSnapshot()
      if (Number(result?.refreshed) > 0) onRefreshed?.()
    } catch (error) {
      const message = errorMessage(error)
      setResults(prev => mergeResults(prev, [{
        provider: row.provider, providerLabel: row.label, status: 'failed', message,
      }]))
      setFetched(true)
      setStatus('ready')
      setHint(message)
      toast(t('获取失败：{message}', { message }), 'err')
    } finally {
      setBusyKind(null)
      setBusyRow('')
    }
  }

  /** 把逐家结果并进现有结果表：同名行整行替换、新家追加 —— 逐行取数只动自己那一行（同名判定按
   *  provider id，与后端逐行结果的键一致）。 */
  function mergeResults(previous: RefreshItem[], items: RefreshItem[]): RefreshItem[] {
    const byProvider = new Map(items.map(item => [String(item.provider || ''), item]))
    const merged = previous.map(item => byProvider.get(String(item.provider || '')) ?? item)
    const known = new Set(merged.map(item => String(item.provider || '')))
    for (const item of items) {
      if (!known.has(String(item.provider || ''))) merged.push(item)
    }
    return merged
  }

  /**
   * 导入勾选的模型：整表提交（已存在的后端也会跳过，前端先按本地清单挡一道）。
   * 成功先关窗再回调 —— 与旧实现同序（`close()` 打头、`done?.()` 收尾），回调是
   * 「后端数据变了」的通知，不依赖本弹窗还在。
   */
  async function importPicked() {
    if (!custom || busy || !picked.size) return
    const values = [...picked]
    setBusyKind('import')
    setHint('')
    try {
      const added = Number(await shared().wbModelsCustom?.addModels?.(providerId, values)) || 0
      toast(t('✅ 已导入 {added} 个模型（{skipped} 个已存在，跳过）',
        { added, skipped: values.length - added }))
      setBusyKind(null)
      onClose()
      onDone?.()
    } catch (error) {
      const message = errorMessage(error)
      toast(t('导入失败：{message}', { message }), 'err')
      setHint(message)
      setBusyKind(null)
    }
  }

  /** 清理失效模型（单条移除与一键清理共用）：提交后刷新本地快照与背景页面，但保留弹窗方便继续导入新模型 */
  async function cleanStale(targets: ManagedModelEntry[]) {
    if (!custom || busy || !targets.length) return
    const ids = targets.map(item => item.id)
    setBusyKind('clean')
    setHint('')
    try {
      const customApi = shared().wbModelsCustom
      let removed = 0
      let removedMappings = 0
      if (customApi?.removeModels) {
        const res = await customApi.removeModels(providerId, ids) as { removed?: unknown; removedMappings?: unknown } | undefined
        removed = Number(res?.removed) || 0
        removedMappings = Number(res?.removedMappings) || 0
      } else if (customApi?.removeModel) {
        for (const id of ids) {
          const res = await customApi.removeModel(providerId, id) as { removedMappings?: unknown } | undefined
          removed += 1
          removedMappings += Number(res?.removedMappings) || 0
        }
      } else {
        throw new Error(t('自定义提供商模块未就绪'))
      }
      setManagedModels(managedModelsOf(providerId))
      setCleanTargets([])
      onDone?.()
      toast(removed <= 0
        ? t('所选失效模型已不在清单中')
        : removedMappings > 0
          ? t('✅ 已清理 {count} 个失效模型（同时移除 {mappings} 条关联映射）', { count: removed, mappings: removedMappings })
          : t('✅ 已清理 {count} 个失效模型', { count: removed }))
    } catch (error) {
      const message = errorMessage(error)
      toast(t('清理失败：{message}', { message }), 'err')
      setHint(message)
    } finally {
      setBusyKind(null)
    }
  }

  /** 底部那颗（自定义家「取消」/ 内置家「完成」）：与 Esc 同一条收口，在途时不许关 */
  function handleCloseClick() {
    if (!busy && !cleanTargets.length) onClose()
  }

  /** 全选未添加：把上游里所有「不在本地清单」的 id 勾上（在已选之上追加，不清空） */
  function selectAllUnadded() {
    const managedSet = new Set(managedModels.map(item => norm(item.id)))
    const next = new Set(picked)
    for (const id of upstream) if (!managedSet.has(norm(id))) next.add(id)
    setPicked(next)
  }

  /** 「模型来源」格：该家账号的下拉（用哪个账号去打这家的目录接口）。无可选账号与不走账号维度的
   *  家都显示空占位，占位的 title 说明原因（「这家清单是全局的」/「这家还没有可用账号」）。 */
  function sourceCell(pid: string, reported?: unknown) {
    const { list, selected } = selectSource(pid, reported)
    if (!list.length) {
      const why = ACCOUNTLESS_REFRESH.has(pid)
        ? t('这家的模型清单是全局的，不跟账号走')
        : t('这家还没有可用账号，刷新会使用默认登录态')
      return <span className='text-[11.5px] text-muted-foreground' title={why}>—</span>
    }
    const current = list.find(account => String(account.id) === selected)
    return (
      <SearchableSelect value={selected} onValueChange={value => rememberSource(pid, value)}
        className='w-full' title={t('用哪个账号去拉这家的模型清单')} aria-label={t('模型来源')}
        searchPlaceholder={t('搜索账号…')} displayValue={current ? accountLabel(current) : '—'}
        options={list.map(account => ({ value: String(account.id), label: accountLabel(account) }))} />
    )
  }

  /** 勾 / 取消勾一个模型：复选框与整行点击共用这一条出口，两处口径不会走偏 */
  function togglePicked(id: string, next: boolean) {
    setPicked(prev => {
      const out = new Set(prev)
      if (next) out.add(id)
      else out.delete(id)
      return out
    })
  }

  async function handleToggleAutoEnable(next: boolean) {
    if (savingAutoEnable || busy) return
    setSavingAutoEnable(true)
    setAutoEnableNewModels(next)
    try {
      const setter = shared().workbuddyDesktop?.setAutoEnableNewModels
      if (!setter) throw new Error(t('该功能暂不可用，请刷新后重试'))
      await setter(next)
      toast(next ? t('已开启：新发现模型将自动启用') : t('已关闭：新发现模型默认不启用，需手动勾选'))
    } catch (error) {
      setAutoEnableNewModels(!next)
      toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    } finally {
      setSavingAutoEnable(false)
    }
  }

  function openManageProvider(row: Row) {
    if (busy) return
    const list = providerModels[row.provider] || []
    const hasDisabled = list.some(item => !item.enabled)
    setManagingProvider({ id: row.provider, label: row.label })
    setManageKeyword('')
    setManageFilter(!autoEnableNewModels && hasDisabled ? 'disabled' : 'all')
    setManageDraft({})
    setHint('')
  }

  function modelCountOf(pid: string): { total: number; enabled: number } {
    const list = providerModels[pid] || []
    let enabled = 0
    for (const item of list) if (item.enabled) enabled += 1
    return { total: list.length, enabled }
  }

  const managingList = managingProvider ? (providerModels[managingProvider.id] || []) : []
  const managingEffective = (item: ManageModel): boolean =>
    Object.hasOwn(manageDraft, item.id) ? manageDraft[item.id] : item.enabled
  const managingEnabledCount = managingList.filter(managingEffective).length
  const managingDisabledCount = managingList.length - managingEnabledCount
  const managingFiltered = managingList.filter(item => {
    const eff = managingEffective(item)
    if (manageFilter === 'enabled' && !eff) return false
    if (manageFilter === 'disabled' && eff) return false
    const needle = manageKeyword.trim().toLowerCase()
    if (!needle) return true
    return item.id.toLowerCase().includes(needle)
  })
  const managingChangeEntries = managingList
    .filter(item => Object.hasOwn(manageDraft, item.id) && manageDraft[item.id] !== item.enabled)
    .map(item => ({ id: item.id, enabled: manageDraft[item.id] }))

  function toggleManageModel(item: ManageModel, next: boolean) {
    setManageDraft(prev => {
      const out = { ...prev }
      if (next === item.enabled) delete out[item.id]
      else out[item.id] = next
      return out
    })
  }

  function batchToggleManagingVisible(next: boolean) {
    setManageDraft(prev => {
      const out = { ...prev }
      for (const item of managingFiltered) {
        if (next === item.enabled) delete out[item.id]
        else out[item.id] = next
      }
      return out
    })
  }

  async function applyManageDraft() {
    if (!managingProvider || busy || !managingChangeEntries.length) return
    setBusyKind('apply')
    setHint('')
    try {
      const batch = shared().workbuddyDesktop?.setModelStatesBatch
      if (!batch) throw new Error(t('批量保存接口不可用，请刷新后重试'))
      await batch({
        provider: managingProvider.id,
        items: managingChangeEntries,
      })
      await loadManageSnapshot()
      setManageDraft({})
      onRefreshed?.()
      toast(t('已应用 {n} 项模型启停更改', { n: managingChangeEntries.length }))
    } catch (error) {
      const message = errorMessage(error)
      setHint(message)
      toast(t('保存失败：{message}', { message }), 'err')
    } finally {
      setBusyKind(null)
    }
  }

  /* ─── 结构 ───────────────────────────────── */

  return (
    <>
      <Dialog
        open
        onOpenChange={(next, eventDetails) => {
          if (next) return
          if (busy || cleanTargets.length > 0) {
            eventDetails.cancel()
            return
          }
          onClose()
        }}
      >
        <DialogContent className={failed
          ? 'w-[min(640px,calc(100vw-48px))]'
          : custom
            ? 'h-[min(560px,calc(100vh-48px))] w-[min(680px,calc(100vw-48px))]'
            : 'h-[min(600px,calc(100vh-48px))] w-[min(1012px,calc(100vw-48px))]'}>
          <DialogHeader className='shrink-0'>
            <DialogTitle>{t('获取模型 — {name}', { name })}</DialogTitle>
          </DialogHeader>
          <DialogBody className={failed ? undefined : 'min-h-0 flex-1 gap-3 overflow-hidden'}>
            {failed ? <ModelsFetchError message={errorText} /> : custom ? (
              <ModelsFetchCustomPanel
                status={status}
                fetched={fetched}
                loading={busyKind === 'load'}
                busy={busy}
                keyword={keyword}
                upstream={upstream}
                managedModels={managedModels}
                staleModels={staleModels}
                picked={picked}
                onKeywordChange={setKeyword}
                onSelectAllUnadded={selectAllUnadded}
                onClearPicked={() => setPicked(new Set())}
                onFetch={() => { void load() }}
                onPick={togglePicked}
                onRequestClean={setCleanTargets}
              />
            ) : managingProvider ? (
              <div className='flex min-h-0 flex-1 flex-col gap-3'>
                <div className='flex shrink-0 flex-wrap items-center gap-2'>
                  <Button
                    variant='outline'
                    size='sm'
                    disabled={busy}
                    onClick={() => { setManagingProvider(null); setManageDraft({}); setHint('') }}
                  >
                    {t('返回提供商列表')}
                  </Button>
                  <span className='font-mono text-[13px] font-semibold'>{t(managingProvider.label)}</span>
                  <Badge variant='outline'>
                    {t('已启用 {enabled} / 共 {total}', { enabled: managingEnabledCount, total: managingList.length })}
                  </Badge>
                  <div className='mr-auto' />
                  <label
                    className='flex cursor-pointer items-center gap-1.5 text-[11.5px] text-muted-foreground'
                    title={t('开启后，刷新目录新发现的模型会自动启用；关闭时新模型默认停用，需手动勾选启用。')}
                  >
                    <span>{t('新模型自动启用')}</span>
                    <Switch
                      checked={autoEnableNewModels}
                      disabled={savingAutoEnable || busy}
                      onCheckedChange={next => { void handleToggleAutoEnable(Boolean(next)) }}
                      aria-label={t('新模型自动启用')}
                    />
                  </label>
                  <Button
                    variant='outline'
                    size='sm'
                    disabled={busy}
                    onClick={() => {
                      const targetRow = rows.find(r => r.provider === managingProvider.id)
                        || { provider: managingProvider.id, label: managingProvider.label }
                      void loadRow(targetRow)
                    }}
                  >
                    {busyKind === 'row' && busyRow === managingProvider.id ? t('获取中…') : t('重新获取')}
                  </Button>
                </div>
                <div className='flex shrink-0 flex-wrap items-center gap-2'>
                  <SegmentedControl
                    options={[
                      { value: 'all', label: `${t('全部')} (${managingList.length})` },
                      { value: 'disabled', label: `${t('未启用')} (${managingDisabledCount})` },
                      { value: 'enabled', label: `${t('已启用')} (${managingEnabledCount})` },
                    ]}
                    value={manageFilter}
                    onValueChange={next => setManageFilter(next as 'all' | 'disabled' | 'enabled')}
                    aria-label={t('按启用状态筛选模型')}
                  />
                  <SearchInput
                    className='w-[220px] flex-none'
                    placeholder={t('搜索模型 ID…')}
                    value={manageKeyword}
                    onValueChange={setManageKeyword}
                  />
                  <div className='mr-auto' />
                  <Button variant='ghost' size='sm' disabled={busy || !managingFiltered.length}
                    onClick={() => batchToggleManagingVisible(true)}>
                    {t('全选当前')}
                  </Button>
                  <Button variant='ghost' size='sm' disabled={busy || !managingFiltered.length}
                    onClick={() => batchToggleManagingVisible(false)}>
                    {t('取消当前')}
                  </Button>
                </div>
                <div className='min-h-0 flex-1 overflow-y-auto rounded-md border border-hairline bg-surface'>
                  {managingFiltered.length === 0 ? (
                    <div className='flex h-full items-center justify-center px-4 py-8 text-[12.5px] text-muted-foreground'>
                      {managingList.length === 0 ? t('该提供商暂无模型，请先点击「重新获取」') : t('没有匹配的模型')}
                    </div>
                  ) : (
                    <div className='divide-y divide-hairline'>
                      {managingFiltered.map(item => {
                        const checked = managingEffective(item)
                        const changed = Object.hasOwn(manageDraft, item.id) && manageDraft[item.id] !== item.enabled
                        return (
                          <div
                            key={item.id}
                            className='flex cursor-pointer items-center gap-3 px-3 py-2 text-[12.5px] hover:bg-muted/40'
                            onClick={() => toggleManageModel(item, !checked)}
                          >
                            <Checkbox
                              checked={checked}
                              disabled={busy}
                              onCheckedChange={next => toggleManageModel(item, Boolean(next))}
                              onClick={event => event.stopPropagation()}
                              aria-label={item.id}
                            />
                            <span className='min-w-0 flex-1 truncate font-mono text-[12px]'>{item.id}</span>
                            {changed ? (
                              <Badge variant={checked ? 'brand' : 'warning'}>
                                {checked ? t('待启用') : t('待停用')}
                              </Badge>
                            ) : (
                              <Badge variant={checked ? 'outline' : 'secondary'}>
                                {checked ? t('已启用') : t('未启用')}
                              </Badge>
                            )}
                          </div>
                        )
                      })}
                    </div>
                  )}
                </div>
              </div>
            ) : (
              <>
                <div className='flex shrink-0 flex-wrap items-center gap-2.5'>
                  <span className='text-[11.5px] text-muted-foreground'>{summary}</span>
                  <SegmentedControl
                    options={[
                      { value: 'all', label: `${t('全部')} (${rows.length})` },
                      { value: 'unfetched', label: `${t('未获取')} (${unfetchedRows.length})` },
                      { value: 'fetched', label: `${t('已获取')} (${fetchedRowsCount})` },
                      ...(failedRowsCount > 0 ? [{ value: 'failed', label: `${t('失败')} (${failedRowsCount})` }] : []),
                    ]}
                    value={stateFilter}
                    onValueChange={next => setStateFilter(next as 'all' | 'unfetched' | 'fetched' | 'failed')}
                    aria-label={t('按获取状态筛选')}
                    className='shrink-0'
                  />
                  <SearchInput
                    className='w-[180px] flex-none'
                    placeholder={t('搜索提供商…')}
                    value={keyword}
                    onValueChange={setKeyword}
                  />
                  <label
                    className='flex shrink-0 cursor-pointer items-center gap-1.5 text-[11.5px] text-muted-foreground'
                    title={t('开启后，刷新目录新发现的模型会自动启用；关闭时新模型默认停用，需手动勾选启用。')}
                  >
                    <span>{t('新模型自动启用')}</span>
                    <Switch
                      checked={autoEnableNewModels}
                      disabled={savingAutoEnable || busy}
                      onCheckedChange={next => { void handleToggleAutoEnable(Boolean(next)) }}
                      aria-label={t('新模型自动启用')}
                    />
                  </label>
                  <div className='mr-auto' />
                  {unfetchedRows.length > 0 && unfetchedRows.length < rows.length && (
                    <Button
                      variant='default'
                      size='sm'
                      disabled={busy}
                      title={t('只获取尚未同步过模型目录的提供商')}
                      onClick={() => { void load(unfetchedRows.map(row => row.provider)) }}
                    >
                      {busyKind === 'load' ? t('获取中…') : t('获取未同步 ({n})', { n: unfetchedRows.length })}
                    </Button>
                  )}
                  <Button variant={(unfetchedRows.length > 0 && unfetchedRows.length < rows.length) ? 'outline' : 'default'} size='sm'
                    title={t('刷新全部提供商（逐家请求上游）')}
                    disabled={busy || !rows.length}
                    onClick={() => { void load() }}>
                    {busyKind === 'load' ? t('获取中…') : fetched ? t('重新获取') : (unfetchedRows.length > 0 && unfetchedRows.length < rows.length ? t('全部获取') : t('获取模型'))}
                  </Button>
                </div>
                <ModelsFetchTable status={status} rows={filteredRows}
                  keyword={keyword} busy={busy} busyRow={busyRow}
                  onFetchRow={row => { void loadRow(row) }}
                  onManageRow={openManageProvider}
                  modelCountOf={modelCountOf}
                  sourceCell={sourceCell} formatTime={formatTime}
                  refreshedAt={refreshedAtOf} />
              </>
            )}
          </DialogBody>
          <DialogFooter className='shrink-0'>
            {custom && !failed && fetched && staleModels.length > 0 && (
              <Button variant='destructive' disabled={busy} onClick={() => setCleanTargets(staleModels)}>
                <TrashGlyph />
                {t('一键清理失效 ({n})', { n: staleModels.length })}
              </Button>
            )}
            {!failed && hint && (
              <span className='min-w-0 truncate text-[11.5px] text-muted-foreground' title={hint}>{hint}</span>
            )}
            <div className='mr-auto' />
            <Button variant='outline' onClick={handleCloseClick} disabled={busy}>
              {failed ? t('关闭') : custom ? t('取消') : t('完成')}
            </Button>
            {failed ? (
              <Button variant='default' disabled={busy} onClick={() => { void load() }}>{t('重试')}</Button>
            ) : custom ? (
              <Button variant='default' disabled={!picked.size || busy} onClick={() => { void importPicked() }}>
                {busyKind === 'import' ? t('导入中…')
                  : picked.size ? t('导入选中的 {n} 个模型', { n: picked.size }) : t('导入')}
              </Button>
            ) : managingProvider ? (
              <Button variant='default' disabled={!managingChangeEntries.length || busy} onClick={() => { void applyManageDraft() }}>
                {busyKind === 'apply' ? t('保存中…')
                  : managingChangeEntries.length
                    ? t('应用更改 ({n})', { n: managingChangeEntries.length })
                    : t('应用更改')}
              </Button>
            ) : null}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {custom && (
        <ModelsFetchCleanDialog
          providerName={name}
          targets={cleanTargets}
          busy={busyKind === 'clean'}
          onCancel={() => setCleanTargets([])}
          onConfirm={() => { void cleanStale(cleanTargets) }}
        />
      )}
    </>
  )
}

/* ─── 命令式外壳：与旧实现的 window.wbModelsFetchModal 接口一致 ─── */

let root: ReturnType<typeof createRoot> | null = null
let host: HTMLElement | null = null

function unmountModal() {
  if (root) { root.unmount(); root = null }
  if (host) { host.remove(); host = null }
}

/**
 * 打开弹窗：按需建壳（与 conc-dialog / request-clear-modal 同一手法）。`providerId` 是当前左栏
 * 选中的那家；`custom` 由调用方判好。**打开只建壳，不拉取** —— 拉取要用户点「获取模型」才发生。
 */
function openModal(options: OpenOptions) {
  if (!options || (options.custom && !options.providerId)) return
  unmountModal() // 重复打开先拆掉上一份（旧实现同样是 close() 打头）
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  root.render(<ModelsFetchModal options={options} onClose={unmountModal} />)
}

declare global {
  interface Window {
    /** 「获取模型」弹窗（替换 ui/models-fetch-modal.js，接口与原实现一致） */
    wbModelsFetchModal?: { open(options: OpenOptions): void }
  }
}

window.wbModelsFetchModal = { open: openModal }
