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
  Label } from '@ui'
import { t } from '../i18n'

/**
 * 请求日志的「清理」弹窗（列表头那颗「清理」按钮的本体）。
 *
 * 替换的是 ui/request-clear-modal.js —— 那份用 innerHTML 拼 .modal-mask /
 * .clear-mode 那套老类名。对外接口与原实现**完全一致**：
 * `window.wbRequestClearModal.open()`（无参数，打开即拉预览），调用方
 * （requests-panel.js 的「清理」按钮）一行都不用改。差别只在结构：弹窗走组件库的
 * Dialog 一族（Esc / 点遮罩关闭、焦点陷阱、滚动锁定都由它内建），单选卡片走
 * RadioGroup + RadioGroupItem，样式由 Tailwind 类提供，不再依赖 ui/css 的
 * .modal-* 与 .clear-mode 一族。
 *
 * 交互形态照 OmniProxy 的 ClearLogsModal：
 *   · 两种清理方式单选卡片 ——「全部删除」（mode=all，默认）/「仅清空报文原文」
 *     （mode=raw）；两种方式的差别（删不删统计行、动不动报表）写在卡片说明里，
 *     让用户在选择的那一刻就看到后果；
 *   · 打开时按当前列表的筛选拉 clear-preview 预览（将删条数 / 带原文条数 / 库占用）；
 *   · 「压缩数据库」是独立入口（不清理数据，只回收磁盘）：后台 VACUUM，
 *     前端每 3 秒轮询 vacuumRunning 直到收尾；
 *   · 「执行清理」走 wbConfirm 二次确认，DELETE 带 mode 与列表同款筛选。
 *
 * ── 数据链路（三个接口，全部已就绪，见 stats_api.rs 的模块头）─────
 *   GET    /api/stats/requests/clear-preview   {all, raw, upstreamRaw, downstreamRaw, dbBytes, vacuumRunning}
 *   POST   /api/stats/requests/compact         压缩（重复触发 409）
 *   DELETE /api/stats/requests?mode=raw|all    {deleted, raw, upstreamRaw, downstreamRaw}
 *
 * ── 筛选参数为什么找 wbRequestsPanel 要 ───────────────────────
 * 「预览说删 N 条」与「确认删掉的那批」必须是同一个集合，所以两者都用
 * `wbRequestsPanel.clearParams()` —— 与列表 GET 同一个来源（filterParams）。
 * 后端 GET / DELETE / clear-preview 三条路由共用同一份筛选解析
 *（stats_api::filter_from_params），前端也不另起一套口径。
 *
 * 弹窗按需创建、关闭即移除（与 conc-dialog.tsx 同一手法）：不往 index.html
 * 里常驻空弹窗。
 */

/* ─── 常量与类型 ─────────────────────────────── */

/** 压缩进度的轮询间隔：3 秒一拍（照 OmniProxy 的节奏） */
const POLL_MS = 3_000

/** clear-preview 的响应；字段按 unknown 收，归一化交给 toCounts（后端数字可能是字符串） */
type ClearPreviewResponse = {
  all?: unknown
  raw?: unknown
  downstreamRaw?: unknown
  upstreamRaw?: unknown
  reportDays?: unknown
  reportTokens?: unknown
  creditRows?: unknown
  dbBytes?: unknown
  vacuumRunning?: unknown
}

type ClearResponse = {
  deleted?: unknown
  downstreamRaw?: unknown
  upstreamRaw?: unknown
  reportsCleared?: unknown
}

/** 归一化后的预览读数 */
type Counts = {
  all: number
  raw: number
  downstreamRaw: number | null
  upstreamRaw: number | null
  reportDays: number
  reportTokens: number
  creditRows: number
  dbBytes: number
  vacuumRunning: boolean
}

/** 预览未就绪或缺少两侧条数时，不允许执行清理。 */
type PreviewState =
  | { status: 'loading' }
  | { status: 'failed' }
  | ({ status: 'ready' } & Omit<Counts, 'vacuumRunning'>)

/** 后端桥：本岛只用到这三个接口 */
type ClearBridge = {
  /** GET /api/stats/requests/clear-preview */
  getStatsClearPreview(query: string): Promise<ClearPreviewResponse | null | undefined>
  /** POST /api/stats/requests/compact（重复触发抛含 409 / 正在进行 的错误） */
  compactStatsDb(): Promise<unknown>
  /** DELETE /api/stats/requests?mode=raw|all */
  clearStatsRequests(query: string): Promise<ClearResponse | null | undefined>
  getStorage(): Promise<unknown>
  getDebug(): Promise<unknown>
}

/**
 * window 上由其它脚本 / 其它岛挂载的共享桥。
 *
 * 刻意用「局部窄类型 + 转型」而不是 declare global 往 Window 上加属性：
 * workbuddyDesktop / wbApp / wbRequestsPanel 是多个岛共用的桥，若每个岛各
 * declare 一份，接口合并会因同名属性类型不一致直接报 TS2717 —— 并行迁移时
 * 必然互相撞车。本文件只声明自己独占的 wbRequestClearModal（见文件末尾）。
 */
type SharedWindow = {
  workbuddyDesktop?: ClearBridge
  wbApp?: { toast?: (message: string, kind?: 'err' | 'ok') => void }
  wbConfirm?: {
    ask?: (options: {
      title?: string
      /** 正文，允许 <strong> 等少量标记；内容由调用方负责转义 */
      html?: string
      okText?: string
      /** danger = 不可恢复的危险操作（确认键走红） */
      okClass?: string
    }) => Promise<boolean>
  }
  wbSettingsPanel?: {
    renderStorage?: (data: unknown) => void
    renderDebug?: (data: unknown) => void
  }
  wbRequestsPanel?: {
    /** 当前列表的筛选参数（查询串形态，与列表 GET 同源） */
    clearParams?: () => unknown
    /** 清理完成后的收口刷新（筛选清单节流清零 + 回第 1 页） */
    notifyCleared?: () => unknown
    /** 静默重拉当前页 */
    load?: (options?: { silent?: boolean }) => unknown
  }
}

function shared(): SharedWindow {
  return window as unknown as SharedWindow
}

/* ─── 模块级状态与工具 ────────────────────────── */

/**
 * 清理请求在途标志（模块级，不是组件 state）：命令式的 closeModal() 必须能
 * **同步**读到它 —— Esc / 点遮罩的判定就发生在事件回调里，若只放在 state 里，
 * 更新是异步的、晚一拍就会放行。在途时不许关窗：DELETE 已经发出，关掉会让
 * 「到底删没删」变成未知状态。
 */
let clearing = false

/** 脚注 / toast 的统一出口：toast 几秒后就没了，脚注留一份 */
function toast(message: string, kind?: 'err' | 'ok') {
  shared().wbApp?.toast?.(message, kind)
}

/** 字节数人类可读：B → KB（1 位）→ MB（1 位）→ GB（2 位）。预览行里不塞裸数字 */
function formatBytes(bytes: unknown): string {
  const value = Math.max(0, Number(bytes) || 0)
  if (value < 1024) return `${Math.round(value)} B`
  const kb = value / 1024
  if (kb < 1024) return `${kb.toFixed(1)} KB`
  const mb = kb / 1024
  if (mb < 1024) return `${mb.toFixed(1)} MB`
  return `${(mb / 1024).toFixed(2)} GB`
}

/**
 * 当前列表的筛选参数（查询串形态，与列表 GET 同源）。
 * 面板未就绪 / 返回值不是字符串时按「无筛选」处理 —— 那种状态下清理走的是
 * 全量语义，而全量语义后面还有 all=1 护栏兜着，不会静默全删。
 */
function currentQuery(): string {
  const query = shared().wbRequestsPanel?.clearParams?.()
  return typeof query === 'string' ? query : ''
}

function countOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '') return null
  const count = Number(value)
  return Number.isSafeInteger(count) && count >= 0 ? count : null
}

function formatTokens(value: number): string {
  const n = Math.max(0, Number(value) || 0)
  const api = (window as unknown as { wbUnits?: { formatTokens?: (v: number) => string } }).wbUnits
  if (api?.formatTokens) return api.formatTokens(n)
  if (n >= 1e9) return `${(n / 1e9).toFixed(2)}B`
  if (n >= 1e6) return `${(n / 1e6).toFixed(2)}M`
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)}K`
  return n.toLocaleString()
}

function toCounts(preview: ClearPreviewResponse | null | undefined): Counts {
  const all = countOrNull(preview?.all)
  const raw = countOrNull(preview?.raw)
  if (all === null || raw === null) throw new Error(t('清理预览数据不完整'))
  return {
    all,
    raw,
    downstreamRaw: countOrNull(preview?.downstreamRaw),
    upstreamRaw: countOrNull(preview?.upstreamRaw),
    reportDays: countOrNull(preview?.reportDays) ?? 0,
    reportTokens: Math.max(0, Number(preview?.reportTokens) || 0),
    creditRows: countOrNull(preview?.creditRows) ?? 0,
    dbBytes: Number(preview?.dbBytes) || 0,
    vacuumRunning: preview?.vacuumRunning === true,
  }
}

async function refreshStorageCounts() {
  const api = shared().workbuddyDesktop
  const panel = shared().wbSettingsPanel
  if (!api || !panel) return
  await Promise.all([
    api.getStorage().then(data => panel.renderStorage?.(data)),
    api.getDebug().then(data => panel.renderDebug?.(data)),
  ]).catch(error => console.warn('刷新报文存储统计失败:', errorMessage(error)))
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** 确认框正文是 HTML 串，插值一律先转义（与 app.js 的 esc 同口径） */
function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, ch => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&#39;',
  }[ch] ?? ch))
}

/* ─── 弹窗本体 ───────────────────────────────── */

type RequestClearModalProps = {
  /** 关闭弹窗（由命令式外壳提供；在途时它自己会拒绝执行） */
  onClose: () => void
}

function RequestClearModal({ onClose }: RequestClearModalProps) {
  const [clearRaw, setClearRaw] = React.useState(true)
  const [clearRequests, setClearRequests] = React.useState(true)
  const [clearReports, setClearReports] = React.useState(false)
  const [preview, setPreview] = React.useState<PreviewState>({ status: 'loading' })
  const [hint, setHint] = React.useState('')
  const [vacuumRunning, setVacuumRunning] = React.useState(false)
  /** 清理在途的**界面**态（按钮变「清理中…」并禁用）；守卫用的是模块级 clearing */
  const [clearingView, setClearingView] = React.useState(false)
  const queryRef = React.useRef(currentQuery())
  const hasFilters = queryRef.current.length > 0
  const rawLocked = clearRequests
  const effectiveRaw = clearRaw || clearRequests
  const effectiveReports = !hasFilters && clearReports
  const hasSelection = effectiveRaw || clearRequests || effectiveReports
  const hasRawData = preview.status === 'ready' && preview.raw > 0
  const hasRequestData = preview.status === 'ready' && preview.all > 0
  const hasReportData = preview.status === 'ready' && (preview.reportDays > 0 || preview.creditRows > 0 || preview.all > 0)
  const canClear = preview.status === 'ready'
    && preview.downstreamRaw !== null && preview.upstreamRaw !== null
    && hasSelection
    && ((effectiveRaw && hasRawData) || (clearRequests && hasRequestData) || (effectiveReports && hasReportData))

  /** 卸载标志：await 期间用户关了窗，回来的响应一律丢弃 */
  const aliveRef = React.useRef(true)
  /** 轮询定时器；null = 没在轮询 */
  const timerRef = React.useRef<number | null>(null)

  /**
   * 在途标志要写两处：模块级的 clearing 给命令式 closeModal() 同步读（守卫），
   * 组件 state 负责让按钮与取消键禁用。收进一个函数，避免两边漂移。
   */
  const setInFlight = React.useCallback((next: boolean) => {
    clearing = next
    setClearingView(next)
  }, [])

  const stopPolling = React.useCallback(() => {
    if (timerRef.current !== null) {
      window.clearInterval(timerRef.current)
      timerRef.current = null
    }
  }, [])

  /** 把一份预览读数写进预览行与压缩按钮 */
  const applyPreview = React.useCallback((next: Counts) => {
    const { vacuumRunning: running, ...counts } = next
    setPreview({ status: 'ready', ...counts })
    setVacuumRunning(running)
  }, [])

  /**
   * 轮询一拍：拉一次预览；vacuumRunning 翻回 false 即收尾。
   * 单次失败静默跳过、继续下一拍（与 OmniProxy 同一取舍）—— 压缩本身在后台跑，
   * 一次读不到预览不该把「正在压缩」的界面判成失败。
   */
  const pollOnce = React.useCallback(async () => {
    const api = shared().workbuddyDesktop
    if (!api) return
    let next: Counts
    try {
      next = toCounts(await api.getStatsClearPreview(queryRef.current))
    } catch {
      return
    }
    if (!aliveRef.current) return
    applyPreview(next)
    if (next.vacuumRunning) return
    stopPolling()
    setHint('')
    toast(t('✅ 压缩完成'))
    // 压缩不改数据，但库占用变小了：预览刚随上面那次响应更新过，
    // 列表顺带刷一次（vacuum 期间可能又进了新请求）
    void shared().wbRequestsPanel?.load?.({ silent: true })
    void refreshStorageCounts()
  }, [applyPreview, stopPolling])

  /** 起轮询：已在轮询就直接接上（不重复起表），否则按钮先切「压缩中…」 */
  const startPolling = React.useCallback(() => {
    if (timerRef.current !== null) return
    setVacuumRunning(true)
    timerRef.current = window.setInterval(() => {
      void pollOnce()
    }, POLL_MS)
  }, [pollOnce])

  /**
   * 打开时拉一次预览。成功出读数；失败把预览行写成「预览读取失败」、
   * 脚注留一份错误（toast 不在这里发 —— 打开就报红太吵，用户还没做任何操作）。
   */
  async function refreshPreview() {
    setPreview({ status: 'loading' })
    try {
      const api = shared().workbuddyDesktop
      if (!api) throw new Error(t('后端桥不可用'))
      const raw = await api.getStatsClearPreview(queryRef.current)
      if (!aliveRef.current) return // 等待期间已关窗：丢弃这次结果
      const next = toCounts(raw)
      applyPreview(next)
      // 打开时压缩就在跑（别人触发的 / 上次没看完的）：直接接上它的进度
      if (next.vacuumRunning) startPolling()
    } catch (error) {
      if (!aliveRef.current) return
      setPreview({ status: 'failed' })
      setHint(t('预览读取失败：{error}', { error: errorMessage(error) }))
    }
  }

  // 打开即拉预览（旧实现的 open() 同样打头就拉）
  React.useEffect(() => {
    aliveRef.current = true
    void refreshPreview()
    return () => {
      aliveRef.current = false
      // 卸载即停表：泄漏的定时器会一直打后端（旧实现是关窗时 stopVacuumPolling）
      stopPolling()
      // 在途标志也要清掉。正常路径由 setInFlight(false) 收尾，但命令式外壳允许
      // 「在途时被强制换壳」（openModal 打头就 unmount 上一份）——那种情况下标志
      // 会永久留在 true，此后 closeModal 与 handleExecute 全部早退，弹窗既关不掉
      // 也执行不了。卸载时无条件归零，让新实例从干净状态开始。
      clearing = false
    }
    // 只在挂载时拉一次；stopPolling / applyPreview / startPolling 都是空依赖的稳定引用
  }, [])

  /**
   * 触发压缩：POST compact 只表示「是否受理」，进度靠 clear-preview 的
   * vacuumRunning 轮询。409（已有一个在跑）不算失败 —— 接上它的进度，
   * 用户看到的结果与「自己触发成功」一致，只是多一句提示。
   */
  async function handleCompact() {
    const api = shared().workbuddyDesktop
    if (!api) return
    setVacuumRunning(true) // 先切「压缩中…」并禁用（旧实现同序）
    try {
      await api.compactStatsDb()
      setHint(t('压缩已在后台开始，完成后会自动提示'))
      startPolling()
    } catch (error) {
      const message = errorMessage(error)
      // 409 = 另一个压缩正在跑：后端文案「数据库压缩正在进行中…」，
      // 桥接层只透出这句话（不带状态码），两种特征都认一下
      if (/409|正在进行/.test(message)) {
        toast(t('压缩已在进行中'))
        setHint(t('压缩已在进行中，接上它的进度等待完成'))
        startPolling()
        return
      }
      setVacuumRunning(false)
      setHint(t('压缩失败：{message}', { message }))
      toast(t('压缩失败：{message}', { message }), 'err')
    }
  }

  function toggleRequests(checked: boolean) {
    if (clearing) return
    setClearRequests(checked)
    if (checked) setClearRaw(true)
  }

  async function handleExecute() {
    if (clearing || !canClear || preview.status !== 'ready') return
    const api = shared().workbuddyDesktop
    const ask = shared().wbConfirm?.ask
    if (!api || !ask) return

    const query = queryRef.current
    const scope = hasFilters ? t('当前筛选范围') : t('全部请求数据')
    const upstream = preview.upstreamRaw ?? 0
    const downstream = preview.downstreamRaw ?? 0
    const actionParts: string[] = []
    if (effectiveRaw) {
      actionParts.push(t('清理报文原文（上游 {upstream} 条、下游 {downstream} 条）', { upstream, downstream }))
    }
    if (clearRequests) {
      actionParts.push(t('删除请求记录 {count} 条', { count: preview.all }))
    }
    if (effectiveReports) {
      actionParts.push(t('清空用量统计与报表'))
    }
    const keptParts: string[] = []
    if (!clearRequests) keptParts.push(t('请求记录'))
    if (!effectiveReports) keptParts.push(t('用量统计与报表'))
    const summary = keptParts.length > 0
      ? t('本次将{actions}；保留{kept}。', { actions: actionParts.join('、'), kept: keptParts.join('、') })
      : t('本次将{actions}。', { actions: actionParts.join('、') })

    const confirmed = await ask({
      title: t('清理请求日志'),
      html: t('确定对<strong>{scope}</strong>执行清理？<br>{summary}<br>此操作无法恢复。', {
        scope: escapeHtml(scope), summary: escapeHtml(summary),
      }),
      okText: t('确认清理'),
      okClass: 'danger',
    })
    if (!confirmed || clearing || !aliveRef.current) return

    setInFlight(true)
    try {
      const flags = `clearRaw=${effectiveRaw ? 1 : 0}&clearRequests=${clearRequests ? 1 : 0}&clearReports=${effectiveReports ? 1 : 0}`
      const requestQuery = hasFilters ? `${flags}&${query}` : `${flags}&all=1`
      const result = await api.clearStatsRequests(requestQuery)
      const deleted = countOrNull(result?.deleted)
      const upstreamCleared = countOrNull(result?.upstreamRaw)
      const downstreamCleared = countOrNull(result?.downstreamRaw)
      if (deleted === null || upstreamCleared === null || downstreamCleared === null) {
        toast(t('清理请求已返回，但结果数据不完整，请刷新后确认。'), 'err')
      } else {
        const doneParts: string[] = []
        if (effectiveRaw) {
          doneParts.push(t('上游调试报文 {upstream} 条、下游正文 {downstream} 条', {
            upstream: upstreamCleared, downstream: downstreamCleared,
          }))
        }
        if (clearRequests) {
          doneParts.push(t('请求记录 {count} 条', { count: deleted }))
        }
        if (effectiveReports) {
          doneParts.push(t('用量统计与报表'))
        }
        toast(t('已清理：{items}', { items: doneParts.join('、') }), 'ok')
      }
      setInFlight(false)
      onClose()
      void shared().wbRequestsPanel?.notifyCleared?.()
      void refreshStorageCounts()
    } catch (error) {
      const message = errorMessage(error)
      setHint(t('清理失败：{message}', { message }))
      toast(t('清理失败：{message}', { message }), 'err')
      setInFlight(false)
    }
  }

  const summaryParts: string[] = []
  if (preview.status === 'ready' && preview.upstreamRaw !== null && preview.downstreamRaw !== null) {
    if (effectiveRaw) {
      summaryParts.push(t('清理报文原文（上游 {upstream} 条、下游 {downstream} 条）', {
        upstream: preview.upstreamRaw, downstream: preview.downstreamRaw,
      }))
    }
    if (clearRequests) {
      summaryParts.push(t('删除请求记录 {count} 条', { count: preview.all }))
    }
    if (effectiveReports) {
      summaryParts.push(t('清空用量统计与报表'))
    }
  }
  const keptParts: string[] = []
  if (!clearRequests) keptParts.push(t('请求记录'))
  if (!effectiveReports) keptParts.push(t('用量统计与报表'))

  const previewText = preview.status === 'ready'
    ? preview.downstreamRaw === null || preview.upstreamRaw === null
      ? t('当前网关未提供上游 / 下游清理统计，请更新网关后再清理。')
      : !hasSelection
        ? t('请至少勾选一项要清理的数据。')
        : keptParts.length > 0
          ? t('本次将{actions}；保留{kept} · 数据库占用 {db}', {
              actions: summaryParts.join('、'),
              kept: keptParts.join('、'),
              db: formatBytes(preview.dbBytes),
            })
          : t('本次将{actions} · 数据库占用 {db}', {
              actions: summaryParts.join('、'),
              db: formatBytes(preview.dbBytes),
            })
    : preview.status === 'failed'
      ? t('预览读取失败')
      : t('正在统计…')

  return (
    <Dialog
      open
      onOpenChange={(next, eventDetails) => {
        if (next) return
        if (clearing) {
          eventDetails.cancel()
          return
        }
        onClose()
      }}
    >
      <DialogContent className='w-[min(580px,calc(100vw-32px))]'>
        <DialogHeader>
          <DialogTitle>{t('清理请求日志')}</DialogTitle>
          <Badge variant={hasFilters ? 'secondary' : 'outline'}>
            {hasFilters ? t('当前筛选范围') : t('全部数据')}
          </Badge>
        </DialogHeader>
        <DialogBody className='gap-3'>
          {/* 1. 报文原文 */}
          <Label
            data-checked={effectiveRaw ? '' : undefined}
            className='group/card grid cursor-pointer grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-1 rounded-md border border-border px-3.5 py-3 transition-colors duration-150 ease-out hover:border-border-strong data-checked:border-primary data-checked:bg-primary-soft'
          >
            <Checkbox
              checked={effectiveRaw}
              disabled={clearingView || rawLocked}
              onCheckedChange={next => { if (!clearing) setClearRaw(Boolean(next)) }}
              className='mt-0.5'
            />
            <div className='flex min-w-0 flex-col gap-1'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <span className='text-[13px] font-semibold text-foreground group-data-checked/card:text-primary-fg'>
                  {t('报文原文')}
                </span>
                {preview.status === 'ready' && preview.upstreamRaw !== null && preview.downstreamRaw !== null ? (
                  <span className='font-mono text-[11px] text-muted-foreground tabular-nums'>
                    {t('上游 {upstream} 条 · 下游 {downstream} 条', {
                      upstream: preview.upstreamRaw, downstream: preview.downstreamRaw,
                    })}
                  </span>
                ) : null}
              </div>
              <span className='text-[11.5px] leading-[1.55] text-subtle'>
                {t('清理「预览对话」与「原始报文」正文，释放主要磁盘空间，不影响请求列表与用量报表。')}
              </span>
              {rawLocked ? (
                <span className='text-[11px] text-primary-fg'>
                  {t('已勾选「请求记录」，关联的报文原文将自动一并清理。')}
                </span>
              ) : null}
            </div>
          </Label>

          {/* 2. 请求记录 */}
          <Label
            data-checked={clearRequests ? '' : undefined}
            className='group/card grid cursor-pointer grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-1 rounded-md border border-border px-3.5 py-3 transition-colors duration-150 ease-out hover:border-border-strong data-checked:border-primary data-checked:bg-primary-soft'
          >
            <Checkbox
              checked={clearRequests}
              disabled={clearingView}
              onCheckedChange={next => toggleRequests(Boolean(next))}
              className='mt-0.5'
            />
            <div className='flex min-w-0 flex-col gap-1'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <span className='text-[13px] font-semibold text-foreground group-data-checked/card:text-primary-fg'>
                  {t('请求记录')}
                </span>
                {preview.status === 'ready' ? (
                  <span className='font-mono text-[11px] text-muted-foreground tabular-nums'>
                    {t('{count} 条明细', { count: preview.all })}
                  </span>
                ) : null}
              </div>
              <span className='text-[11.5px] leading-[1.55] text-subtle'>
                {t('删除请求列表中的明细记录，并同步清理关联的报文原文；默认完整保留报表模块中的所有统计与图表。')}
              </span>
            </div>
          </Label>

          {/* 3. 用量统计与报表 */}
          <Label
            data-checked={effectiveReports ? '' : undefined}
            className={`group/card grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-3 gap-y-1 rounded-md border border-border px-3.5 py-3 transition-colors duration-150 ease-out ${
              hasFilters
                ? 'cursor-not-allowed opacity-55'
                : 'cursor-pointer hover:border-border-strong data-checked:border-destructive data-checked:bg-destructive/10'
            }`}
          >
            <Checkbox
              checked={effectiveReports}
              disabled={clearingView || hasFilters}
              onCheckedChange={next => { if (!clearing) setClearReports(Boolean(next)) }}
              className='mt-0.5'
            />
            <div className='flex min-w-0 flex-col gap-1'>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <span className='text-[13px] font-semibold text-foreground'>
                  {t('用量统计与报表')}
                </span>
                {preview.status === 'ready' ? (
                  <span className='font-mono text-[11px] text-muted-foreground tabular-nums'>
                    {t('{days} 天 · 累计 {tokens} Token', {
                      days: preview.reportDays, tokens: formatTokens(preview.reportTokens),
                    })}
                  </span>
                ) : null}
              </div>
              <span className='text-[11.5px] leading-[1.55] text-subtle'>
                {hasFilters
                  ? t('当前处于筛选状态，不支持按筛选条件部分重置报表；清空筛选后可全量重置。')
                  : t('清空报表模块中的历史 Token 消耗、热力图、缓存趋势与积分报表。不勾选即可在清理记录后完整保留全部报表。')}
              </span>
            </div>
          </Label>

          <div className='rounded-md border border-hairline bg-surface-inset px-3 py-2.5 text-[11.5px] leading-[1.6] text-muted-foreground'>
            <div>{previewText}</div>
            <div className='mt-1'>
              {t('数据库占用包含主文件与 WAL 文件；清理后可点击「压缩数据库」回收空闲空间。')}
            </div>
          </div>
        </DialogBody>
        <DialogFooter>
          <span className='min-w-0 text-[11.5px] text-muted-foreground'>{hint}</span>
          <div className='mr-auto' />
          <Button
            variant='outline'
            size='sm'
            onClick={() => {
              void handleCompact()
            }}
            disabled={vacuumRunning}
            title={
              vacuumRunning
                ? t('压缩正在后台执行，完成后自动恢复')
                : t('回收已删除数据占用的磁盘空间（checkpoint + VACUUM，后台执行）')
            }
          >
            {vacuumRunning ? t('压缩中…') : t('压缩数据库')}
          </Button>
          <Button variant='outline' onClick={onClose} disabled={clearingView}>
            {t('取消')}
          </Button>
          <Button
            variant='destructive'
            onClick={() => {
              void handleExecute()
            }}
            disabled={clearingView || !canClear}
          >
            {clearingView ? t('清理中…') : t('执行清理')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/* ─── 命令式外壳：与旧实现的 window.wbRequestClearModal 接口一致 ─── */

let root: ReturnType<typeof createRoot> | null = null
let host: HTMLElement | null = null

function unmountModal() {
  if (root) {
    root.unmount()
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
}

/** 关闭弹窗：清理在途时不响应（见模块级 clearing 的说明） */
function closeModal() {
  if (clearing) return
  // 轮询随卸载一并停掉（组件的 effect 清理负责），这里不必单独收表
  unmountModal()
}

/** 打开弹窗：按需建壳；默认「全部删除」，预览由组件挂载时自己拉 */
function openModal() {
  unmountModal() // 重复打开先拆掉上一份（旧实现同样是 close() 打头）
  host = document.createElement('div')
  document.body.append(host)
  root = createRoot(host)
  root.render(<RequestClearModal onClose={closeModal} />)
}

declare global {
  interface Window {
    /** 请求日志「清理」弹窗（替换 ui/request-clear-modal.js，接口与原实现一致） */
    wbRequestClearModal?: { open(): void }
  }
}

window.wbRequestClearModal = { open: openModal }
