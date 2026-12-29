import * as React from 'react'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import { createRoot } from 'react-dom/client'
import { Badge, Empty, SegmentedControl, type SegmentedControlOption, PageHeader, PageTitle, PageDescription } from '@ui'
import { updateCachedDisplay } from './model-pricing'
import {
  RANGES, DEFAULT_RANGE, RANGE_KEY, RANGE_LABEL, RANGE_OPTION_LABEL,
  CUSTOM_RANGE,
  readRange, readCustomRange, saveCustomRange,
  modelColorMap,
  type CustomRange, type StatsGroup, type StatsSummary,
} from './report-charts'
import { t } from '../i18n'
import { ReportOverview } from './report/overview-panel'
import { RankPanel } from './report/rank-panel'
import { ActivityPanel } from './report/activity-panel'
import { CacheWindows, CacheTrendPanel } from './report/cache-panels'
import { ReportUsageDonuts } from './report/usage-donuts'
import { applyReportMerge, readMergeRules, saveMergeRules, type MergeRules } from './report/report-merge'
import { SourceStatsPanel } from './report/source-stats'
import { ReportDailyTrend } from './report/daily-trend-panel'
import { CreditPanel, type CreditReport } from './report/credit-panel'
import { DateRangeFields } from './date-range-fields'
import { updateCustomRange } from '../../../ui-shared/date-range'
import { PageAutoRefresh, pageRefreshStore, usePageAutoRefresh } from './page-auto-refresh'



/* ─── 类型 ─────────────────────────────────── */

/** /api/scheduled-tasks 里的一条（本页只关心 reportAutoRefresh 这条的形状） */
type IntervalTask = { id?: string; enabled?: boolean; interval?: number; unit?: string }

/** 本页用到的壳侧接口（见 bridge.rs 的统计那一段） */
type StatsBridge = {
  /** GET /api/stats/summary?range=<档位>[&startDate=&endDate=&origin=&view=] */
  getStatsSummary(range: string, dates?: CustomRange, options?: { apiKey?: string; client?: string; origin?: string; view?: string }): Promise<StatsSummary | null | undefined>
  /** GET /api/stats/credits?range=<档位>[&startDate=&endDate=]（积分报表；老版本后端没有这个方法，用前先判空） */
  getStatsCredits?(range: string, dates?: CustomRange): Promise<CreditReport | null | undefined>
}

/** 账号行徽章要读的那点账号信息（wbApp 状态里的一条） */
type AccountLike = {
  id?: string
  displayName?: string
  nickname?: string
  name?: string
  email?: string
  provider?: string
  edition?: string
  editionLabel?: string
}

/**
 * window 上由其它脚本 / 其它岛挂载的共享桥。
 *
 * 刻意用「局部窄类型 + 转型」而不是 declare global 往 Window 上加属性：workbuddyDesktop /
 * wbApp / wbUnits 是多个岛共用的桥，若每个岛各 declare 一份，接口合并会因同名属性类型不一致
 * 直接报 TS2717 —— 并行迁移时必然互相撞车。本文件只 declare 自己独占的 wbReport（见文件末尾）。
 */
type SharedWindow = {
  workbuddyDesktop?: StatsBridge
  wbApp?: {
    /** 本页只在「用户正看着报表页」时轮询 */
    readonly currentPage?: string
    /** 主状态（账号表）：排行卡里的提供商徽章按账号 id 现查归属 */
    getState?: () => { accounts?: { accounts?: AccountLike[] } } | null
  }
  /** 提供商展示名目录（labelOf：后端 label → 目录 → 原样回显 id） */
  wbProviders?: { labelOf?: (provider: string) => string }
  /** 账号展示模型（editionSuffix：国际版 / 国内版的判定，与账号页同一处口径） */
  wbAccountsModel?: { editionSuffix?: (account: AccountLike) => string }
}

function shared(): SharedWindow {
  return window as unknown as SharedWindow
}

function isIpBlacklistedError(error: unknown): boolean {
  if ((window as unknown as { __wbIsIpBlocked?: boolean }).__wbIsIpBlocked === true) return true
  return Boolean(error && typeof error === 'object' && (error as { code?: unknown }).code === 'ip_blacklisted')
}

/** 错误响应可能包含凭据，只取文字字段，不序列化整个对象。 */
function errorMessage(error: unknown, depth = 0): string {
  if (typeof error === 'string') return error.trim()
  if (error instanceof Error) return error.message.trim()
  if (!error || typeof error !== 'object' || depth > 3) return ''
  const record = error as Record<string, unknown>
  for (const key of ['message', 'error', 'msg', 'reason']) {
    const text = errorMessage(record[key], depth + 1)
    if (text) return text
  }
  return ''
}

/* ─── 常量 ─────────────────────────────────── */

/** 选项提到模块级：SegmentedControl 每拿到新数组都要重新量滑块位置，常量能省掉这轮测量 */
const RANGE_OPTIONS: readonly SegmentedControlOption<string>[] = RANGES.map(value => ({
  value, label: RANGE_OPTION_LABEL[value],
}))

const ORIGIN_OPTIONS: readonly SegmentedControlOption<string>[] = [
  { value: 'all', label: t('全部') },
  { value: 'gateway', label: t('网关') },
  { value: 'local_direct', label: t('本机直连') },
]

/**
 * 各面板头上那枚小问号的说明（原文逐字照抄 index.html 的 data-tip，一条都不能少、
 * 不能改：每一条都是踩过的边界）。仍是 `.tip-q` + data-tip 的既有形态 —— 与定时任务页
 * 同一处理，由 desktop-tooltip.tsx 的 MutationObserver 增强 React 插入的节点。
 */
const TIP_ACCOUNTS = t('所选范围内每个账号各消耗了多少 Token，按 Token 用量从多到少排。账号是比提供商更细的一维：同一家可以挂多个账号，转发时按优先级在候选链上依次尝试，所以这里反映的是「具体哪个登录态在出力」。百分比按本区间的总 Token 数算（这一块只看用量，请求次数与成功率在概览卡片里）。「未知账号」是指那批请求没有账号身份：走默认登录态转发（未配置账号列表）时会这样；这一维上线前写出的旧聚合行也没有账号明细，但它们会在升级导入旧数据时按明细自动补算回来 —— 只有明细已被手动清理掉的那几天补不回来，仍留在「未知账号」里，那是确实无从恢复的部分。')
const TIP_PROVIDERS = t('所选范围内每个提供商各消耗了多少 Token，按 Token 用量从多到少排。同一个模型名可能有多家都能提供，网关按设置页「转发路由」的优先级依次尝试，所以占比也反映了实际落到谁身上。百分比按本区间的总 Token 数算（这一块只看用量，请求次数与成功率在概览卡片里）。「未知」是指那批请求没记下承载它的提供商 —— 主要是记录提供商这个功能上线之前的旧明细，其次是请求在选定上游之前就失败了（请求体非法、模型不存在、没有可用账号）。这一维与账号那一维不同：旧明细里根本没有「哪家承载」的信息（早期版本只有单一上游，但那是配置事实而非逐条记录），所以无法回算，旧数据会一直留在「未知」里；此后新产生的请求都会记上具体的提供商。')
/**
 * 时间范围控件旁的小问号。两个容易误读的口径都在这里说清：
 * 「近 N 天」是含今天在内往前数 N 天（所以是 N-1 天前到今天），不是「前 N 天」；
 * 「昨天」是本地自然日的昨天一整天，与「今天」共用同一套日界线。
 */
const TIP_RANGE = t('时间范围。「今天」是本地自然日今天 0 点到现在；「昨天」是昨天一整天（0 点到 24 点）；「近 7 天 / 近 30 天」含今天在内往前数，即今天与之前的 6 / 29 天，不是「不含今天的 7 / 30 天」。')

/* ─── 模块级状态（跨渲染的守卫、缓存与入口登记）────── */

/**
 * 是否有一次轮询触发的拉取还在途中。定时器是 setInterval（不等上一次完成），而间隔可以调到
 * 1 秒 —— 一次慢响应就会与后来的几拍叠在一起。load 本身按序号只认最新结果（不会显示乱序
 * 数据），但**每次都会打一次接口**，白白压着后端；所以轮询这一拍撞上在途请求时直接跳过，
 * 由下一拍补上（与 logs-panel / requests-panel 的 polling 同一处理）。
 */
let polling = false
/** 请求序号：并发时只认最新一次的结果（见 loadPanel 的说明） */
let seq = 0
/** 最近一次成功拿到的 summary：`lastSummary()` 读它（组件状态之外还要留一份，因为契约方法
 *  从 React 之外被调用） */
let summaryValue: StatsSummary | null = null

/** 组件挂载后登记的入口：契约方法都经它转发 */
type PanelHandle = {
  load(options?: LoadOptions): Promise<StatsSummary | null>
  render(data?: StatsSummary | null): void
}
let handle: PanelHandle | null = null
/** 挂载前收到的 render：挂载后立刻补发（正常路径用不到，兜底） */
let pendingRender: { data: StatsSummary | null } | null = null

type LoadOptions = { silent?: boolean }

/* ─── 小件 ─────────────────────────────────── */

/** 统一的空态 / 错误态文案：与组件层 .empty 同档留白 */
function placeholder(text: string, className = 'empty') {
  return <Empty className={className} style={{ padding: '14px 0' }}>{text}</Empty>
}

/** 面板头上的小问号：内容由 desktop-tooltip.tsx 增强（见 TIP_* 的说明），这里只留空壳 */
function TipQ({ text }: { text: string }) {
  return <span className='tip-q' data-tip={text} />
}

/**
 * 从本机直连虚拟账号 ID（`local-direct:<provider>:<identity>`）提取提供商 ID，
 * 兜底旧版后端未返回 `provider` 字段的情况。
 */
function inferLocalDirectProvider(accountId: string): string {
  if (!accountId.startsWith('local-direct:')) return ''
  const seg = accountId.slice('local-direct:'.length).split(':')[0]?.trim() || ''
  return seg && seg.toLowerCase() !== 'unknown' ? seg : ''
}

/**
 * 账号行的提供商徽章：与账号页「提供商」列**同一枚**（`pbadge p-<provider>`，配色按
 * provider id 生成，带 edition 的家把「国际版 / 国内版」拼在同一枚里，判定走
 * wbAccountsModel.editionSuffix）。
 *
 * 优先匹配当前账号表（保留国内版 / 国际版等账号级后缀），未命中时（本机直连 Antigravity、
 * 插件停用隐藏账号、已删除账号或首屏账号表未到达）回退到后端返回的 provider / providerLabel
 * 与 `local-direct:<provider>:` 前缀；仅对真正没有归属的「未知账号」省略徽章。
 */
function ProviderBadge({ accountId, provider: rowProvider, providerLabel: rowProviderLabel }: {
  accountId: string
  provider?: string
  providerLabel?: string
}) {
  const account = accountId
    ? (shared().wbApp?.getState?.()?.accounts?.accounts || []).find(item => item?.id === accountId)
    : undefined
  const provider = (typeof account?.provider === 'string' && account.provider.trim())
    || (typeof rowProvider === 'string' && rowProvider.trim())
    || inferLocalDirectProvider(accountId)
  if (!provider) return null
  const catalogLabel = shared().wbProviders?.labelOf?.(provider) || ''
  const rawLabel = (catalogLabel && catalogLabel !== provider ? catalogLabel : '')
    || (typeof rowProviderLabel === 'string' ? rowProviderLabel.trim() : '')
    || catalogLabel
    || provider
  const suffix = (account && shared().wbAccountsModel?.editionSuffix?.(account)) || ''
  const displayLabel = t(rawLabel)
  const text = suffix && !rawLabel.includes(suffix) && !displayLabel.includes(suffix)
    ? `${displayLabel} ${suffix}`
    : displayLabel
  return <Badge variant='outline' shape='tag' className={`pbadge p-${provider}`} title={t('提供商：{text}', { text })}>{text}</Badge>
}

function applyAutoRefresh(task: IntervalTask | null): void {
  pageRefreshStore.apply('reportAutoRefresh', task)
}

/* ─── 面板本体 ───────────────────────────────── */

/**
 * 一次读取在界面上的全部读数。`error` 与 `summary` 互斥：读取失败时 summary 置空、各板块换成
 * 错误态（旧实现 renderFailure 的口径）—— 留着上一轮的条反而会让人以为它还是可信的。
 */
type PageData = { summary: StatsSummary | null; error: string | null }

const EMPTY_DATA: PageData = { summary: null, error: null }

/**
 * 积分报表的读数。与主报表分开学着放：两个接口各自成败，
 * 积分接口挂了只让「积分消耗」那张卡显示错误，不该把整页换成错误态。
 */
type CreditData = { report: CreditReport | null; error: string | null }

const EMPTY_CREDIT: CreditData = { report: null, error: null }

function ReportPage() {
  const [data, setData] = React.useState<PageData>(EMPTY_DATA)
  const [credit, setCredit] = React.useState<CreditData>(EMPTY_CREDIT)
  /** 积分报表正在加载（首次）：之后的重拉不闪加载态，旧读数留在屏幕上直到新数据到 */
  const [creditLoading, setCreditLoading] = React.useState(true)
  const [range, setRange] = React.useState<string>(readRange)
  const [origin, setOrigin] = React.useState<string>('all')
  /** 自定义区间（起止本地自然日）：只有档位选中「自定义」时随请求发出 */
  const [custom, setCustom] = React.useState<CustomRange>(readCustomRange)
  const [providerMergeRules, setProviderMergeRules] = React.useState<MergeRules>(() => readMergeRules('provider'))
  const [modelMergeRules, setModelMergeRules] = React.useState<MergeRules>(() => readMergeRules('model'))
  const auto = usePageAutoRefresh('reportAutoRefresh')
  /** 单位口径（中文亿/万 ⇄ 英文 M/k）变了就整页重算：数值一个都没变，变的只是「怎么写成字」，
   *  所以拨一下开关是瞬时的 —— 不必重新拉一次报表 */
  const [unitsTick, setUnitsTick] = React.useState(0)

  /** 当前档位：异步回调（loadPanel）必须立刻读到最新值，state 的更新要等下一次渲染，
   *  所以写入时同时落 ref 与 state，读一律走 ref.current */
  const rangeRef = React.useRef(range)
  const originRef = React.useRef(origin)
  /** 自定义区间同理（见 rangeRef 的说明）：日期一次改一个端，异步回调必须读到配好对的那份 */
  const customRef = React.useRef(custom)
  /**
   * 上一次**已应用**的那份数据的签名（JSON 文本）。
   *
   * 自动刷新是定时轮询，而两次轮询之间数据常常一个字都没变
   * （没有新请求、没有跨整点）—— 那种时候 `setData` 进来一个内容相同的新对象，React
   * 照样会把整页重渲染一遍：365 格热力图、两条折线、环形图、四张排行的元素全部重建一次，
   * 而屏幕上不会有任何变化。这张签名就是用来挡掉那一轮的。
   *
   * 比较用 JSON 文本而不是逐字段：报表是一棵形状固定的数据树，写逐字段比较等于把
   * 「报表有哪些字段」复制一份到这里（后端加字段就漏一个）。序列化这份数据（几十 KB）
   * 的成本在毫秒以下，而它省掉的是整页渲染。错误态写空串 —— 从「读取失败」恢复成
   * 正常数据时必然是一次真正的内容变化，不该被这张签名挡住。
   */
  const signatureRef = React.useRef('')
  const loadingRef = React.useRef(0)
  /** 积分报表的「最后一次请求胜出」序号（语义同 loadPanel 里的 seq；它写在回调里，这里声明在组件作用域） */
  const creditSeq = React.useRef(0)

  const applyData = React.useCallback((next: PageData, signature: string) => {
    signatureRef.current = signature
    setData(next)
  }, [])

  /* ─── 加载 ─────────────────────────────── */

  /**
   * 拉一次积分报表。与主报表分开请求、由 loadPanel 带着一起走（换档位 / 改日期 / 轮询 /
   * 切到本页都会经过 loadPanel，这样四条触发路径不用各写一遍）。
   *
   * 同样是「最后一次请求胜出」；老版本后端的桥上没有 getStatsCredits，那就整张卡不显示
   * （credit 留在 EMPTY_CREDIT，JSX 里判 report 与 error 都为空即隐藏），不报错。
   * 必须声明在 loadPanel 之前：那里引用了它（const 有暂时性死区）。
   */
  const loadCredits = React.useCallback(async (requested: string): Promise<void> => {
    const api = shared().workbuddyDesktop
    if (typeof api?.getStatsCredits !== 'function') return
    const token = ++creditSeq.current
    const dates = requested === CUSTOM_RANGE ? customRef.current : undefined
    try {
      const payload = await api.getStatsCredits(requested, dates)
      if (token !== creditSeq.current) return
      if (!payload || typeof payload !== 'object') throw new Error(t('后端未返回积分报表数据'))
      setCredit({ report: payload, error: null })
    } catch (error) {
      if (token !== creditSeq.current) return
      // IP 封禁已由全局全屏遮罩接管，保留现有积分报表数据不再重复刷红字
      if (isIpBlacklistedError(error)) return
      setCredit({ report: null, error: errorMessage(error) || t('未知错误') })
    } finally {
      if (token === creditSeq.current) setCreditLoading(false)
    }
  }, [])

  /**
   * 拉一次报表。不做互斥锁，而是「最后一次请求胜出」：用户连点几档范围时，用锁会把后面几次
   * 点击直接吞掉（界面停在旧数据上，看着像没反应）；这里让它们照常发出，只认最新那次的结果，
   * 先回来的旧响应一律作废。
   */
  const loadPanel = React.useCallback(async (options: LoadOptions = {}): Promise<StatsSummary | null> => {
    const token = ++seq
    loadingRef.current += 1
    const requested = rangeRef.current
    // 自定义区间的两个日期跟在这条请求上（后端只在 range=custom 时读它们；
    // 其余档位不带，避免出现「档位与日期各说各话」的请求）
    const dates = requested === CUSTOM_RANGE ? customRef.current : undefined
    // 积分报表跟着同一个档位走：不 await，它自己管自己的成败与加载态
    void loadCredits(requested)
    try {
      const api = shared().workbuddyDesktop
      if (!api) throw new Error('后端桥不可用')
      const originArg = originRef.current !== 'all' ? { origin: originRef.current } : undefined
      const payload = await api.getStatsSummary(requested, dates, originArg)
      if (token !== seq) return summaryValue
      if (!payload || typeof payload !== 'object') throw new Error('后端未返回报表数据')
      summaryValue = payload
      if (payload.currency || payload.exchangeRate || payload.fx) {
        updateCachedDisplay({
          currency: payload.currency,
          exchangeRate: payload.exchangeRate,
          fx: payload.fx,
        })
      }
      // 内容与上一轮完全一致就不落 state（见 signatureRef 的说明）：轮询到「没有变化」
      // 是常态，那一轮不该付整页重渲染的代价
      const signature = JSON.stringify(payload)
      if (signature !== signatureRef.current) {
        applyData({ summary: payload, error: null }, signature)
      }
      return summaryValue
    } catch (error) {
      if (token !== seq) return summaryValue
      // IP 封禁已由全局全屏遮罩统一接管，不再把 4 张报表卡片各自刷成重复红字
      if (isIpBlacklistedError(error)) return summaryValue
      const message = errorMessage(error)
      summaryValue = null
      // silent：只压掉控制台噪音（首屏自持加载 / 轮询用），错误态照常显示在页面上
      if (!options.silent) console.warn('读取报表数据失败:', message)
      applyData({ summary: null, error: message || t('未知错误') }, '')
      return null
    } finally {
      loadingRef.current -= 1
    }
  }, [applyData, loadCredits])

  /** 外部直接塞一份数据（契约里的 render）：不带参数 = 只重绘（旧实现的能力，React 里状态
   *  没变就没有重绘的必要）；传 null 只清 lastSummary 的读数，视图不动（与旧实现 renderAll
   *  在 summary 为空时整块早退一致） */
  const renderData = React.useCallback((next?: StatsSummary | null): void => {
    if (next === undefined) return
    summaryValue = next || null
    if (next) {
      updateCachedDisplay({
        currency: next.currency,
        exchangeRate: next.exchangeRate,
        fx: next.fx,
      })
      applyData({ summary: next, error: null }, JSON.stringify(next))
    }
  }, [applyData])

  /** 换档位：内存为准，localStorage 只负责跨次启动恢复；换完立刻重拉一次 */
  const changeRange = React.useCallback((next: string): void => {
    const value = RANGES.includes(next) ? next : DEFAULT_RANGE
    if (value === rangeRef.current) return
    rangeRef.current = value
    setRange(value)
    try {
      localStorage.setItem(RANGE_KEY, value)
    } catch { /* 存储不可用时只影响下次启动，本次会话照常 */ }
    void loadPanel()
  }, [loadPanel])

  const changeOrigin = React.useCallback((next: string): void => {
    const value = next === 'gateway' || next === 'local_direct' ? next : 'all'
    if (value === originRef.current) return
    originRef.current = value
    setOrigin(value)
    void loadPanel()
  }, [loadPanel])

  /**
   * 改自定义区间的某一端（日期输入框的 onChange）。
   *
   * 三条约定：
   *   - 只采纳合法的 `YYYY-MM-DD`：浏览器清空日期输入时给空串，放它过去会让请求带上
   *     非法参数（后端 400）——界面停在旧日期上更好解释；
   *   - 两端交叉（start 被改到晚于 end）时把另一端**拉齐到同一天**，而不是报错或
   *     静默 400：用户手输日期时这是最常见的一次失误；
   *   - 只有当前档位就是「自定义」时才重拉（在别的档位上改日期不影响正在看的数据）。
   */
  const changeCustomDate = React.useCallback((patch: Partial<CustomRange>): void => {
    const normalized = updateCustomRange(customRef.current, patch)
    if (normalized === customRef.current) return
    customRef.current = normalized
    setCustom(normalized)
    saveCustomRange(normalized)
    if (rangeRef.current === CUSTOM_RANGE) void loadPanel()
  }, [loadPanel])

  /* ─── 挂载 / 卸载 ───────────────────────── */

  React.useEffect(() => {
    handle = {
      load: loadPanel,
      render: renderData,
    }
    // 挂载前就来的 render 先补发（正常路径用不到：岛的挂载早于任何用户操作）
    if (pendingRender) {
      const queued = pendingRender
      pendingRender = null
      renderData(queued.data)
    }
    // 首屏自持加载：app.js 的 showPage 在本岛加载前就执行过（脚本排在 app.js 之后），那次调用
    // 还拿不到 window.wbReport；用户上次若停留在报表页，这里必须补一次。不在本页就不打这一枪。
    if (shared().wbApp?.currentPage === 'overview') void loadPanel({ silent: true })
    return () => { handle = null }
  }, [loadPanel, renderData])

  /**
   * 轮询定时器：配置一变就重排（旧实现的 startAuto 每次先 stopAuto），卸载时清表。三个前置
   * 条件缺一不可：任务已开启、间隔为正、页面可见时才有意义。任务被关掉时不排定时器（而不是
   * 排一个永不触发的），否则「关掉了但定时器还在跑」会让「间隔改了却像没生效」变得难排查。
   */
  React.useEffect(() => {
    if (!auto.enabled || auto.ms <= 0) return
    const timer = window.setInterval(() => {
      // 只在报表页可见且未被 IP 封禁遮罩接管时轮询，避免后台无谓请求
      if (
        document.hidden
        || shared().wbApp?.currentPage !== 'overview'
        || (window as unknown as { __wbIsIpBlocked?: boolean }).__wbIsIpBlocked === true
      ) return
      // 上一轮还没回来就跳过这一拍（见 polling 的说明）
      if (polling || loadingRef.current > 0) return
      polling = true
      void loadPanel({ silent: true }).finally(() => { polling = false })
    }, auto.ms)
    return () => { window.clearInterval(timer) }
  }, [auto.enabled, auto.ms, loadPanel])

  const updateProviderMergeRules = React.useCallback((next: MergeRules) => {
    setProviderMergeRules(saveMergeRules('provider', next))
  }, [])

  const updateModelMergeRules = React.useCallback((next: MergeRules) => {
    setModelMergeRules(saveMergeRules('model', next))
  }, [])

  /** IP 封禁解除或断连恢复时，若正停留在报表页则自动重拉一次 */
  React.useEffect(() => {
    const onRecovered = () => {
      if (shared().wbApp?.currentPage === 'overview') void loadPanel({ silent: true })
    }
    window.addEventListener('wb:ip-unblocked', onRecovered)
    window.addEventListener('wb:backend-reconnected', onRecovered)
    return () => {
      window.removeEventListener('wb:ip-unblocked', onRecovered)
      window.removeEventListener('wb:backend-reconnected', onRecovered)
    }
  }, [loadPanel])

  /** 单位口径变了就原地重绘（见 setUnitsTick 的说明） */
  React.useEffect(() => {
    const onChange = () => setUnitsTick(tick => tick + 1)
    window.addEventListener('wb-units-changed', onChange)
    return () => window.removeEventListener('wb-units-changed', onChange)
  }, [])

  /** 同源其他标签页调整了合并规则时自动同步 */
  React.useEffect(() => {
    const onStorage = () => {
      setProviderMergeRules(readMergeRules('provider'))
      setModelMergeRules(readMergeRules('model'))
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  /* ─── 渲染 ─────────────────────────────── */

  const { summary: rawSummary, error } = data
  const lookupProviderLabel = React.useCallback(
    (id: string) => shared().wbProviders?.labelOf?.(id),
    [],
  )
  const summary = React.useMemo(
    () => {
      const merged = applyReportMerge(
        rawSummary,
        providerMergeRules,
        modelMergeRules,
        { unknownProvider: t('未知'), unknownModel: t('未知模型') },
        lookupProviderLabel,
      )
      return merged ? { ...merged } : merged
    },
    [rawSummary, providerMergeRules, modelMergeRules, lookupProviderLabel, unitsTick],
  )
  // 概览小格与来源透视均使用与当前 summary 严格同源的档位/来源，
  // 防止切档位瞬间 range 先变、summary.startDate 后变触发两次重复明细请求。
  const rangeKey = summary && RANGES.includes(summary.range ?? '') ? (summary.range as string) : range
  const summaryOrigin = summary?.origin || origin
  const summaryDates = React.useMemo<CustomRange | undefined>(() => {
    if (rangeKey !== CUSTOM_RANGE) return undefined
    if (summary?.startDate && summary?.endDate) {
      return { start: summary.startDate, end: summary.endDate }
    }
    return custom
  }, [rangeKey, summary?.startDate, summary?.endDate, custom])

  // 契约里没有这一维（undefined）就整块隐藏；空数组是「这一维没数据」（给空态）
  const providerList: StatsGroup[] | null = summary && Array.isArray(summary.providers) ? summary.providers : null
  const accountList: StatsGroup[] | null = summary && Array.isArray(summary.accounts) ? summary.accounts : null
  const modelList: StatsGroup[] | null = summary && Array.isArray(summary.models) ? summary.models : null
  const rawProviderList: StatsGroup[] | null = rawSummary && Array.isArray(rawSummary.providers) ? rawSummary.providers : null
  const rawModelList: StatsGroup[] | null = rawSummary && Array.isArray(rawSummary.models) ? rawSummary.models : null

  /** 各板块的公共三态：错误态 / 正在加载 / 内容（memo 稳定引用，避免 setRange / setCredit 触发重图表无谓重绘） */
  const errorBlock = React.useMemo(
    () => (error ? placeholder(t('读取报表失败：{error}', { error }), 'empty report-error') : null),
    [error],
  )
  const loadingBlock = React.useMemo(() => placeholder(t('正在加载…')), [])
  const loading = errorBlock ?? loadingBlock

  const renderAccountBadge = React.useCallback(
    (row: { id: string; provider?: string; providerLabel?: string }) => (
      <ProviderBadge accountId={row.id} provider={row.provider} providerLabel={row.providerLabel} />
    ),
    [],
  )

  const resolveCreditLabel = React.useCallback((row: { id: string; label: string }) => {
    const label = row.label.trim()
    if (label && label !== row.id) return label
    const account = (shared().wbApp?.getState?.()?.accounts?.accounts || []).find(item => item?.id === row.id)
    if (account) {
      for (const key of ['displayName', 'nickname', 'name', 'email'] as const) {
        const text = typeof account[key] === 'string' ? account[key].trim() : ''
        if (text) return text
      }
    }
    return label || row.id
  }, [])

  const modelColors = React.useMemo(() => modelColorMap(modelList || (summary?.cacheTrend24h || []).flatMap(hour =>
    (hour.models || []).map(row => ({ model: row.model, label: row.label, tokens: row.tokens })))), [modelList, summary?.cacheTrend24h])

  return (
    <>
      <PageAutoRefresh id='reportAutoRefresh' settings={auto} onRefresh={() => loadPanel()} />
      <div className='report-page'>
        <PageHeader className='report-page-heading'>
          <div><PageTitle>{t('统计报表')}</PageTitle><PageDescription>{t('查看用量、调用来源与缓存表现')}</PageDescription></div>
          <div className='report-period-control'>
            <div className='report-date-caption' id='report-range-label'>{summary ? `${summary.startDate || '—'} — ${summary.endDate || '—'}` : RANGE_LABEL[rangeKey]} <TipQ text={TIP_RANGE} /></div>
            <div className='report-period-controls'>
              {rawSummary?.hasLocalDirect || origin !== 'all' ? (
                <SegmentedControl options={ORIGIN_OPTIONS} value={origin} onValueChange={changeOrigin} aria-label={t('统计数据来源')} />
              ) : null}
              <SegmentedControl options={RANGE_OPTIONS} value={range} onValueChange={changeRange} aria-label={t('报表时间范围')} />
            </div>
            {range === CUSTOM_RANGE ? <DateRangeFields dates={custom} onChange={changeCustomDate} /> : null}
          </div>
        </PageHeader>
        <ReportOverview summary={summary} loading={loading} />

      {/* ── Top 提供商 / Top 账号（并排两张卡，各自独立判断显隐）── */}
      <div className='report-rank-grid'>
        {accountList ? (
          <RankPanel panelId='report-accounts-panel' listId='report-accounts' labelId='report-accounts-label'
            title={t('Top 账号')} tip={TIP_ACCOUNTS} rows={accountList}
            badge={renderAccountBadge} emptyText={t('所选范围内还没有账号用量')} />
        ) : null}
        {providerList ? (
          <RankPanel panelId='report-providers-panel' listId='report-providers' labelId='report-providers-label'
            title={t('Top 提供商')} tip={TIP_PROVIDERS} rows={providerList}
            emptyText={t('所选范围内还没有请求记录')} />
        ) : null}
      </div>

      <ReportUsageDonuts
        models={modelList}
        providers={providerList}
        rawModels={rawModelList}
        rawProviders={rawProviderList}
        modelMergeRules={modelMergeRules}
        providerMergeRules={providerMergeRules}
        onModelMergeRulesChange={updateModelMergeRules}
        onProviderMergeRulesChange={updateProviderMergeRules}
        lookupProviderLabel={lookupProviderLabel}
      />

      <ActivityPanel summary={summary} loading={loading} />
      <CacheWindows summary={summary} loading={loading} />
      <ReportDailyTrend summary={summary} loading={loading} />
      <CacheTrendPanel summary={summary} loading={loading} colors={modelColors} />

      {(summary?.clients || summary?.apiKeys) ? (
        <SourceStatsPanel
          summary={summary}
          range={rangeKey}
          dates={summaryDates}
          origin={summaryOrigin}
        />
      ) : null}

      {/* ── 积分消耗（按账号 × 天的实测积分，位于调用来源透视之后；老版本后端没有这个接口时整卡不显示）── */}
      {credit.report || credit.error ? (
        <CreditPanel report={credit.report} error={credit.error} loading={creditLoading ? loadingBlock : null}
          badge={renderAccountBadge} resolveLabel={resolveCreditLabel} />
      ) : null}
      </div>
    </>
  )
}

/* ─── 对外契约（调用点见文件头）──────────────────── */

/** app.js 切到本页 / upgrade-panel 升级完成后调它拉一次 */
async function load(options: LoadOptions = {}): Promise<StatsSummary | null> {
  // 挂载前来的调用不必单独补发：组件挂载时本来就会自拉一次（与旧实现的模块级首屏加载等价）
  if (!handle) return summaryValue
  return handle.load(options)
}

/** 直接塞一份数据（旧实现的能力，保留；当前没有调用点） */
function render(data?: StatsSummary | null): void {
  if (data === undefined) return
  if (!handle) {
    pendingRender = { data: data ?? null }
    return
  }
  handle.render(data)
}

/** 最近一次成功拿到的 summary（旧实现的读数出口，保留） */
function lastSummary(): StatsSummary | null {
  return summaryValue
}

declare global {
  interface Window {
    /** 报表页（替换 ui/report.js，接口与原实现一致） */
    wbReport?: {
      /** 切到本页 / 升级完成后刷新（app.js:117、upgrade-panel.js:73） */
      load(options?: LoadOptions): Promise<StatsSummary | null>
      /** 直接塞一份数据（保留旧实现的能力） */
      render(data?: StatsSummary | null): void
      /** 最近一次成功拿到的 summary */
      lastSummary(): StatsSummary | null
      /** 外部推送沿用同一份页面刷新配置。 */
      applyAutoRefresh(task: IntervalTask | null): void
    }
  }
}

window.wbReport = { load, render, lastSummary, applyAutoRefresh }

/* ─── 挂载：接管 index.html 里既有的页面区块 ─────── */

const PAGE_SELECTOR = '.page[data-page="overview"]'

let mounted = false

/**
 * 把 React root 直接建在页面区块上（不套宿主 div，理由见文件头）。先清掉骨架里的静态子节点
 * （.panel / .panel-head / .field-grid …）：下面按同样的类名重新渲染，留着会与 React 打架。
 */
function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='ReportPage'>
      <ReportPage />
    </IslandErrorBoundary>,
  )
}

// 首次切到本页时才挂载（见 island-lazy）：隐藏页不在首屏渲染，也不拉数据。
mountOnPage('overview', PAGE_SELECTOR, mount)
