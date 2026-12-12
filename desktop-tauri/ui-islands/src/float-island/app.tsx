import * as React from 'react'
import { IslandSelect, IslandTabs } from './controls'
import {
  DEFAULT_DIST_ORDER, DIST_LABELS, DIST_ORDER_STORAGE_KEY,
  fmtCost, fmtTokens, isAccountInCooldown, isBigThreeProvider,
  isErrorRequest, isRunningRequest, parseAccountQuotas, providerDisplayLabel,
  RANGE_LABELS, sortAccountsLikeMainApp, useChineseUnitsPref,
  type AccountSorting, type BigThreeAccount, type DistDimension, type FloatTab, type RangeKey,
} from './data'

const THEME_STORAGE_KEY = 'workbuddy-desktop-theme'

// 透明窗口尺寸（含左 36 / 右 36 / 上 24 / 下 30~48 柔和阴影留白，扩缩时左上角原地不变、像素零位移）
const WIN_COMPACT = { width: 254, height: 88 }
const WIN_LIVE = { width: 328, height: 90 }
const WIN_EXPANDED = { width: 500, height: 544 }
const COLLAPSE_SHRINK_DELAY_MS = 265

type DesktopBridge = {
  target?: { base?: string; name?: string } | null
  getStatsSummary?: (range: string) => Promise<any>
  getStatsRequests?: (query: Record<string, unknown>) => Promise<any>
  getAccounts?: () => Promise<any>
  getAccountSorting?: () => Promise<AccountSorting>
  getBalancesSnapshot?: (ids?: string[]) => Promise<any>
  getAllBalances?: (id?: string) => Promise<any>
}

function getDesktop(): DesktopBridge | null {
  return ((window as any).workbuddyDesktop as DesktopBridge | undefined) ?? null
}

function invokeTauri<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const internals = (window as any).__TAURI_INTERNALS__
  if (!internals || typeof internals.invoke !== 'function') {
    return Promise.reject(new Error('Tauri runtime unavailable'))
  }
  return internals.invoke(cmd, args)
}

function resolveTheme(): 'light' | 'dark' {
  try {
    const saved = localStorage.getItem(THEME_STORAGE_KEY)
      || localStorage.getItem('theme')
      || localStorage.getItem('wb_theme')
      || 'system'
    if (saved === 'light') return 'light'
    if (saved === 'dark') return 'dark'
  } catch { /* ignore */ }
  return window.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark'
}

const RANGE_OPTIONS = (Object.keys(RANGE_LABELS) as RangeKey[]).map(key => ({
  value: key,
  label: RANGE_LABELS[key],
}))

function loadDistOrder(): DistDimension[] {
  try {
    const raw = localStorage.getItem(DIST_ORDER_STORAGE_KEY)
    if (!raw) return DEFAULT_DIST_ORDER
    const parsed = JSON.parse(raw)
    if (Array.isArray(parsed) && parsed.length === DEFAULT_DIST_ORDER.length) {
      const valid = parsed.every(item => DEFAULT_DIST_ORDER.includes(item))
      if (valid) return parsed as DistDimension[]
    }
  } catch { /* ignore */ }
  return DEFAULT_DIST_ORDER
}

function formatTrendLabel(item: any, idx: number): string {
  if (typeof item?.hour === 'string' && item.hour) {
    const m = item.hour.match(/(\d{1,2}):\d{2}/)
    return m ? m[1] : item.hour.slice(-2)
  }
  if (typeof item?.date === 'string' && item.date) {
    return item.date.slice(5)
  }
  return String(item?.label || idx + 1)
}

export function FloatIslandApp() {
  const [visualExpanded, setVisualExpanded] = React.useState(false)
  const [panelMounted, setPanelMounted] = React.useState(false)
  const [chineseUnits, setChineseUnits] = React.useState<boolean>(useChineseUnitsPref)
  const [tab, setTab] = React.useState<FloatTab>('overview')
  const [range, setRange] = React.useState<RangeKey>('today')
  const [distOrder, setDistOrder] = React.useState<DistDimension[]>(loadDistOrder)
  const [distDim, setDistDim] = React.useState<DistDimension>(() => loadDistOrder()[0])
  const [reqFilter, setReqFilter] = React.useState<'all' | 'running' | 'error'>('all')
  const [selectedReqId, setSelectedReqId] = React.useState<string | null>(null)
  const [hoveredBarIdx, setHoveredBarIdx] = React.useState<number | null>(null)
  const [online, setOnline] = React.useState(true)
  const [report, setReport] = React.useState<any>(null)
  const [requests, setRequests] = React.useState<any[]>([])
  const [accounts, setAccounts] = React.useState<BigThreeAccount[]>([])
  const [usageUpdatedAt, setUsageUpdatedAt] = React.useState<number>(0)
  const [liveLoading, setLiveLoading] = React.useState(false)
  const [now, setNow] = React.useState(Date.now())

  const transitionSeqRef = React.useRef(0)
  const collapseTimerRef = React.useRef<number | null>(null)
  const openedAtRef = React.useRef<number>(0)
  const visualExpandedRef = React.useRef(false)
  visualExpandedRef.current = visualExpanded
  const isLiveRef = React.useRef(false)

  // 收起态胶囊拖动与点击区分：按下移动超过阈值触发原生窗口拖动，否则视为点击展开
  const dragStartRef = React.useRef<{ x: number; y: number; dragged: boolean } | null>(null)
  const suppressExpandRef = React.useRef(false)
  const accountsRef = React.useRef<BigThreeAccount[]>([])
  accountsRef.current = accounts

  const clearCollapseTimer = React.useCallback(() => {
    if (collapseTimerRef.current !== null) {
      window.clearTimeout(collapseTimerRef.current)
      collapseTimerRef.current = null
    }
  }, [])

  const openPanel = React.useCallback(async () => {
    if (visualExpandedRef.current) return
    clearCollapseTimer()
    const seq = ++transitionSeqRef.current
    openedAtRef.current = Date.now()

    // 先原地把透明画布撑开到 500×544（左上角不变，胶囊零位移），再播放弹性展开动画
    try {
      await invokeTauri('float_island_set_bounds', {
        ...WIN_EXPANDED,
        expanded: true,
      })
    } catch { /* ignore */ }
    if (transitionSeqRef.current !== seq) return

    setPanelMounted(true)
    window.requestAnimationFrame(() => {
      if (transitionSeqRef.current !== seq) return
      setVisualExpanded(true)
    })
  }, [clearCollapseTimer])

  const closePanel = React.useCallback(() => {
    if (!visualExpandedRef.current && !panelMounted) return
    clearCollapseTimer()
    const seq = ++transitionSeqRef.current

    // 先完整播完 240ms 收起动画，期间保持 500×544 透明画布不裁切阴影
    setVisualExpanded(false)

    // 动画彻底落定后原地缩回胶囊尺寸（左上角不变，像素零位移、彻底无闪屏）
    collapseTimerRef.current = window.setTimeout(() => {
      collapseTimerRef.current = null
      if (transitionSeqRef.current !== seq) return
      setPanelMounted(false)
      const target = isLiveRef.current ? WIN_LIVE : WIN_COMPACT
      void invokeTauri('float_island_set_bounds', {
        ...target,
        expanded: false,
      }).catch(() => {})
    }, COLLAPSE_SHRINK_DELAY_MS)
  }, [clearCollapseTimer, panelMounted])

  React.useEffect(() => () => clearCollapseTimer(), [clearCollapseTimer])

  // 跟随主应用深浅色主题与中文万/亿单位设置
  React.useEffect(() => {
    const syncPrefs = () => {
      document.documentElement.setAttribute('data-theme', resolveTheme())
      setChineseUnits(useChineseUnitsPref())
    }
    syncPrefs()
    const media = window.matchMedia?.('(prefers-color-scheme: light)')
    window.addEventListener('storage', syncPrefs)
    media?.addEventListener?.('change', syncPrefs)
    return () => {
      window.removeEventListener('storage', syncPrefs)
      media?.removeEventListener?.('change', syncPrefs)
    }
  }, [])

  // 实时秒表 + 键盘 Esc / 窗口失焦自动收起
  React.useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 500)
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && visualExpandedRef.current) closePanel()
    }
    const onBlur = () => {
      if (!visualExpandedRef.current) return
      if (Date.now() - openedAtRef.current < 180) return
      closePanel()
    }
    window.addEventListener('keydown', onKey)
    window.addEventListener('blur', onBlur)
    return () => {
      window.clearInterval(timer)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('blur', onBlur)
    }
  }, [closePanel])

  const loadSnapshot = React.useCallback(async (liveRefresh = false) => {
    const desktop = getDesktop()
    if (!desktop) {
      setOnline(false)
      return
    }
    try {
      if (liveRefresh && typeof desktop.getAllBalances === 'function') {
        const ids = accountsRef.current.map(acc => acc.id)
        if (ids.length > 0) {
          await Promise.allSettled(ids.map(id => desktop.getAllBalances!(id)))
        }
      }

      const [repRes, reqRes, accRes, snapRes, sortRes] = await Promise.allSettled([
        desktop.getStatsSummary ? desktop.getStatsSummary(range) : Promise.reject(new Error('unavailable')),
        desktop.getStatsRequests ? desktop.getStatsRequests({ limit: 30 }) : Promise.reject(new Error('unavailable')),
        desktop.getAccounts ? desktop.getAccounts() : Promise.reject(new Error('unavailable')),
        desktop.getBalancesSnapshot ? desktop.getBalancesSnapshot() : Promise.resolve(null),
        desktop.getAccountSorting ? desktop.getAccountSorting() : Promise.resolve(null),
      ])

      const anyOk = repRes.status === 'fulfilled' || reqRes.status === 'fulfilled' || accRes.status === 'fulfilled'
      setOnline(anyOk)
      if (!anyOk) return

      const rep = repRes.status === 'fulfilled' ? repRes.value : null
      if (rep) setReport(rep)

      const reqData = reqRes.status === 'fulfilled' ? reqRes.value : null
      if (reqData) {
        const reqItems = Array.isArray(reqData?.entries)
          ? reqData.entries
          : Array.isArray(reqData?.items)
            ? reqData.items
            : Array.isArray(reqData)
              ? reqData
              : []
        setRequests(reqItems)
      }

      const accData = accRes.status === 'fulfilled' ? accRes.value : null
      const snapData = snapRes.status === 'fulfilled' ? snapRes.value : null
      const sortData = sortRes.status === 'fulfilled' ? sortRes.value : null

      if (accData) {
        const rawAccs: any[] = Array.isArray(accData)
          ? accData
          : Array.isArray(accData?.accounts)
            ? accData.accounts
            : []

        // 优先使用快照附带的实时排序（含余额动态排序），老版本后端回落到 /api/accounts/sorting
        const sorting: AccountSorting | null = snapData?.sorting ?? sortData ?? null
        const orderedAccs = sortAccountsLikeMainApp(rawAccs, sorting)

        const usageById = new Map<string, { usage: any; error?: string }>()
        let latestAt = 0
        if (Array.isArray(snapData?.results)) {
          for (const item of snapData.results) {
            if (!item?.id) continue
            const u = item.usage ?? item.lastUsage ?? null
            const errText = typeof item.error === 'string' && item.error.trim() ? item.error.trim() : undefined
            usageById.set(String(item.id), { usage: u, error: errText })
            const at = Number(item.lastSuccessAt || item.at || 0)
            if (at > latestAt) latestAt = at
          }
        }

        const reportAccountStats = new Map<string, { requests: number; tokens: number }>()
        if (range === 'today' && Array.isArray(rep?.accounts)) {
          for (const row of rep.accounts) {
            if (!row?.id) continue
            reportAccountStats.set(String(row.id), {
              requests: Number(row.requests || 0),
              tokens: Number(row.totalTokens ?? row.tokens ?? 0),
            })
          }
        }

        const nowMs = Date.now()
        const bigThree: BigThreeAccount[] = []
        for (const acc of orderedAccs) {
          // 仅展示已启用的账号，已禁用账号不显示
          if (acc?.enabled === false) continue
          const rawProvider = String(acc?.provider || '')
          const providerKey = isBigThreeProvider(rawProvider)
          if (!providerKey) continue
          const id = String(acc.id)
          const snapEntry = usageById.get(id)
          const parsedQuotas = parseAccountQuotas(snapEntry?.usage, nowMs)
          const status: BigThreeAccount['status'] =
            acc?.needsRelogin === true || acc?.available === false
              ? 'error'
              : isAccountInCooldown(acc, nowMs)
                ? 'cooldown'
                : 'healthy'
          const todayStats = reportAccountStats.get(id)
          bigThree.push({
            id,
            name: String(acc.name || acc.email || id),
            rawProvider,
            provider: providerKey,
            providerLabel: providerDisplayLabel(rawProvider, providerKey),
            status,
            requestsToday: todayStats?.requests ?? 0,
            tokensToday: todayStats?.tokens ?? 0,
            windows: parsedQuotas.windows,
            pools: parsedQuotas.pools,
            headlineView: parsedQuotas.headlineView,
            usageError: !snapEntry?.usage ? snapEntry?.error : undefined,
          })
        }
        setAccounts(bigThree)
        setUsageUpdatedAt(latestAt || (Number(snapData?.at) || 0))
      }
    } catch {
      setOnline(false)
    }
  }, [range])

  React.useEffect(() => {
    void loadSnapshot(false)
    const id = window.setInterval(() => { void loadSnapshot(false) }, 3000)
    return () => window.clearInterval(id)
  }, [loadSnapshot])

  const runningList = requests.filter(isRunningRequest)
  const leadReq = runningList[0] ?? null
  const isLive = online && leadReq !== null
  isLiveRef.current = isLive

  // 收起态在「静默胶囊」与「实时活动胶囊」之间切换时同步透明窗口尺寸（先放后收、左上角原地不动）
  const liveClipTimerRef = React.useRef<number | null>(null)
  React.useEffect(() => {
    if (visualExpanded || panelMounted) return
    if (liveClipTimerRef.current !== null) {
      window.clearTimeout(liveClipTimerRef.current)
      liveClipTimerRef.current = null
    }
    if (isLive) {
      void invokeTauri('float_island_set_bounds', {
        ...WIN_LIVE,
        expanded: false,
      }).catch(() => {})
    } else {
      liveClipTimerRef.current = window.setTimeout(() => {
        liveClipTimerRef.current = null
        if (!visualExpandedRef.current && !isLiveRef.current) {
          void invokeTauri('float_island_set_bounds', {
            ...WIN_COMPACT,
            expanded: false,
          }).catch(() => {})
        }
      }, COLLAPSE_SHRINK_DELAY_MS)
    }
    return () => {
      if (liveClipTimerRef.current !== null) {
        window.clearTimeout(liveClipTimerRef.current)
        liveClipTimerRef.current = null
      }
    }
  }, [isLive, visualExpanded, panelMounted])

  const handleReorder = (next: DistDimension[]) => {
    setDistOrder(next)
    try { localStorage.setItem(DIST_ORDER_STORAGE_KEY, JSON.stringify(next)) } catch { /* ignore */ }
  }

  const handleCapsulePointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0 || visualExpandedRef.current) return
    dragStartRef.current = { x: e.clientX, y: e.clientY, dragged: false }
  }

  const handleCapsulePointerMove = (e: React.PointerEvent) => {
    const start = dragStartRef.current
    if (!start || start.dragged) return
    if ((e.buttons & 1) !== 1) {
      dragStartRef.current = null
      return
    }
    if (Math.hypot(e.clientX - start.x, e.clientY - start.y) >= 5) {
      start.dragged = true
      suppressExpandRef.current = true
      dragStartRef.current = null
      void invokeTauri('plugin:window|start_dragging').catch(() => {})
      window.setTimeout(() => { suppressExpandRef.current = false }, 220)
    }
  }

  const handleCapsulePointerUp = () => {
    dragStartRef.current = null
  }

  const handleHeaderPointerDown = (e: React.PointerEvent) => {
    if (e.button !== 0) return
    const target = e.target as HTMLElement | null
    if (target?.closest('button, input, select, a')) return
    void invokeTauri('plugin:window|start_dragging').catch(() => {})
  }

  const formatTok = (n: number) => fmtTokens(n, chineseUnits)

  const overview = report?.overview ?? {}
  const currency: 'cny' | 'usd' = report?.currency === 'usd' ? 'usd' : 'cny'
  const exchangeRate = Number(report?.exchangeRate || report?.fx?.rate || 7.22)
  const totalTokens = Number(overview.tokens ?? overview.totalTokens ?? report?.totalTokens ?? 0)
  const totalCostUsd = Number(overview.costUsd ?? report?.totalCost ?? 0)
  const totalReqs = Number(overview.requests ?? report?.totalRequests ?? 0)
  const successCount = Number(overview.successful ?? overview.success ?? 0)
  const successRate = totalReqs > 0
    ? `${((successCount / totalReqs) * 100).toFixed(1)}%`
    : overview.successRate != null
      ? `${(Number(overview.successRate) * 100).toFixed(1)}%`
      : '—'

  const useHourly = range === 'today' || range === 'yesterday'
  const trendRaw: any[] = useHourly && Array.isArray(report?.cacheTrend24h) && report.cacheTrend24h.length > 0
    ? report.cacheTrend24h.slice(-12)
    : Array.isArray(report?.dailyTrend)
      ? report.dailyTrend.slice(-12)
      : []
  const maxBarVal = Math.max(1, ...trendRaw.map(h => Number(h?.requests || h?.count || 0)))
  const activeBar = hoveredBarIdx !== null ? trendRaw[hoveredBarIdx] : null

  const distSource: any[] = Array.isArray(report?.[distDim])
    ? report[distDim]
    : Array.isArray(report?.distribution?.[distDim])
      ? report.distribution[distDim]
      : []
  const maxDistTokens = Math.max(1, ...distSource.map(d => Number(d?.totalTokens ?? d?.tokens ?? 0)))

  const filteredReqs = requests.filter(item => {
    if (reqFilter === 'running') return isRunningRequest(item)
    if (reqFilter === 'error') return isErrorRequest(item)
    return true
  })
  const selectedReq = selectedReqId
    ? requests.find(r => String(r.id || r.rowId || '') === selectedReqId) ?? null
    : null

  const leadElapsedSec = leadReq
    ? Math.max(
      0.1,
      Number(leadReq.ts) > 0
        ? (now - Number(leadReq.ts)) / 1000
        : Number(leadReq.phaseElapsedMs) > 0
          ? Number(leadReq.phaseElapsedMs) / 1000
          : 0.1,
    )
    : 0.1

  const shellClass = `fi-shell ${visualExpanded ? 'is-expanded' : isLive ? 'is-live' : 'is-compact'}`

  return (
    <div
      className={`fi-root ${visualExpanded ? 'is-expanded' : ''}`}
      onMouseDown={e => {
        if (e.target === e.currentTarget && visualExpandedRef.current) closePanel()
      }}
    >
      <div
        className={shellClass}
        onPointerDown={handleCapsulePointerDown}
        onPointerMove={handleCapsulePointerMove}
        onPointerUp={handleCapsulePointerUp}
        onPointerCancel={handleCapsulePointerUp}
      >
        <div
          className='fi-compact-layer'
          onClick={() => {
            if (suppressExpandRef.current || visualExpandedRef.current) return
            openPanel()
          }}
        >
          {!isLive ? (
            <>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                <span className={`fi-dot ${online ? 'is-online' : 'is-offline'}`} />
                <span style={{ fontSize: 12, fontWeight: 500, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {online ? formatTok(totalTokens) : '已断开'}
                </span>
              </div>
              <span style={{ fontSize: 12, fontWeight: 600, fontFamily: 'monospace', color: 'var(--primary, #3b82f6)' }}>
                {online ? fmtCost(totalCostUsd, currency, exchangeRate) : '—'}
              </span>
            </>
          ) : (
            <>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                <span className='fi-wave'><span /><span /><span /></span>
                <span style={{ fontSize: 12, fontFamily: 'monospace', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {String(leadReq?.model || leadReq?.clientModel || 'forwarding')}
                </span>
              </div>
              <div style={{ display: 'flex', alignItems: 'center', gap: 5, flexShrink: 0 }}>
                {runningList.length > 1 && (
                  <span className='fi-badge is-primary'>+{runningList.length - 1}</span>
                )}
                <span style={{ fontSize: 12, fontFamily: 'monospace', fontWeight: 600, color: 'var(--primary, #3b82f6)' }}>
                  {leadElapsedSec.toFixed(1)}s
                </span>
              </div>
            </>
          )}
        </div>

        {panelMounted && (
          <div className='fi-panel-layer'>
            {/* 固定头部：空白区域支持拖拽窗口，按钮点击互不干扰 */}
            <div className='fi-head' data-tauri-drag-region onPointerDown={handleHeaderPointerDown}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0, pointerEvents: 'none' }}>
                <span className={`fi-dot ${online ? 'is-online' : 'is-offline'}`} />
                <div style={{ minWidth: 0 }}>
                  <div style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    Agent2API 监控岛
                  </div>
                  <div style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>
                    {online
                      ? (getDesktop()?.target?.name ? `远程 · ${getDesktop()?.target?.name}` : '实时同步中')
                      : '网关连接中断'}
                  </div>
                </div>
              </div>
              <div className='fi-head-actions'>
                <button type='button' className='fi-btn' onClick={closePanel}>收起</button>
                <button
                  type='button'
                  className='fi-btn'
                  onClick={() => {
                    const base = getDesktop()?.target?.base
                      || new URLSearchParams(window.location.search).get('base')
                      || undefined
                    void invokeTauri('float_island_open_web', { url: base })
                  }}
                >
                  网页
                </button>
                <button type='button' className='fi-btn' onClick={() => void invokeTauri('float_island_open_main', { tab: 'settings' })}>设置</button>
                <span className='fi-divider' />
                <button
                  type='button'
                  className='fi-btn is-icon is-danger'
                  onClick={() => {
                    clearCollapseTimer()
                    transitionSeqRef.current++
                    setVisualExpanded(false)
                    setPanelMounted(false)
                    void invokeTauri('float_island_hide')
                  }}
                  title='隐藏到托盘'
                >
                  ×
                </button>
              </div>
            </div>

            <div className='fi-tabs-bar'>
              <IslandTabs
                value={tab}
                onChange={v => { setTab(v); setSelectedReqId(null) }}
                options={[
                  { value: 'overview', label: '总览' },
                  { value: 'dist', label: '分布' },
                  { value: 'requests', label: `请求 ${requests.length}` },
                  { value: 'accounts', label: '账号' },
                ]}
              />
              {(tab === 'overview' || tab === 'dist') && (
                <IslandSelect value={range} options={RANGE_OPTIONS} onChange={setRange} />
              )}
            </div>

            {tab === 'dist' && (
              <div className='fi-subbar'>
                <IslandTabs
                  compact
                  reorderable
                  value={distDim}
                  options={distOrder.map(dim => ({ value: dim, label: DIST_LABELS[dim] }))}
                  onChange={setDistDim}
                  onReorder={handleReorder}
                />
                <span style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>长按拖动排序</span>
              </div>
            )}

            {tab === 'requests' && !selectedReq && (
              <div className='fi-subbar'>
                <IslandTabs
                  compact
                  value={reqFilter}
                  onChange={setReqFilter}
                  options={[
                    { value: 'all', label: '全部' },
                    { value: 'running', label: '进行中' },
                    { value: 'error', label: '失败' },
                  ]}
                />
                <span style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>点击看详情</span>
              </div>
            )}

            {tab === 'accounts' && (
              <div className='fi-subbar'>
                <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>
                  额度快照 · {usageUpdatedAt ? `${Math.max(0, Math.floor((now - usageUpdatedAt) / 1000))}秒前` : '等待同步'}
                </span>
                <button
                  type='button'
                  className='fi-btn'
                  disabled={liveLoading || accounts.length === 0}
                  onClick={async () => {
                    setLiveLoading(true)
                    await loadSnapshot(true)
                    setLiveLoading(false)
                  }}
                >
                  {liveLoading ? '查询中…' : '实时查询余额'}
                </button>
              </div>
            )}

            <div className='fi-body'>
              {tab === 'overview' && (
                <>
                  <div className='fi-kpi-grid'>
                    <div className='fi-card'>
                      <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>累计 Token</span>
                      <span style={{ fontSize: 18, fontWeight: 700, fontFamily: 'monospace' }}>{formatTok(totalTokens)}</span>
                    </div>
                    <div className='fi-card'>
                      <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>估算花费</span>
                      <span style={{ fontSize: 18, fontWeight: 700, fontFamily: 'monospace', color: 'var(--primary, #3b82f6)' }}>
                        {fmtCost(totalCostUsd, currency, exchangeRate)}
                      </span>
                    </div>
                    <div className='fi-card'>
                      <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>请求次数</span>
                      <span style={{ fontSize: 17, fontWeight: 700, fontFamily: 'monospace' }}>{totalReqs}</span>
                      <span style={{ fontSize: 10.5, color: 'var(--success, #22c55e)' }}>成功率 {successRate}</span>
                    </div>
                    <div className='fi-card'>
                      <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>御三家账号</span>
                      <span style={{ fontSize: 17, fontWeight: 700, fontFamily: 'monospace' }}>
                        {accounts.filter(a => a.status === 'healthy').length} / {accounts.length}
                      </span>
                    </div>
                  </div>

                  <div className='fi-card'>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', fontSize: 11.5, minHeight: 16 }}>
                      <span style={{ fontWeight: 500 }}>请求趋势（{RANGE_LABELS[range]}）</span>
                      {activeBar ? (
                        <span style={{ fontSize: 11, color: 'var(--primary, #3b82f6)', fontFamily: 'monospace' }}>
                          {`${activeBar.hour || activeBar.date || activeBar.label || ''} · ${activeBar.requests || activeBar.count || 0} 次`}
                        </span>
                      ) : null}
                    </div>
                    <div className='fi-bars' onMouseLeave={() => setHoveredBarIdx(null)}>
                      {(trendRaw.length > 0 ? trendRaw : Array.from({ length: 12 }, (_, i) => ({ label: String(i + 1), requests: 0 }))).map((bar, idx) => {
                        const val = Number(bar?.requests || bar?.count || 0)
                        const hPct = val > 0 ? Math.max(10, Math.round((val / maxBarVal) * 100)) : 6
                        return (
                          <div
                            key={idx}
                            className={`fi-bar-col ${hoveredBarIdx === idx ? 'is-active' : ''}`}
                            onMouseEnter={() => setHoveredBarIdx(idx)}
                          >
                            <div className='fi-bar' style={{ height: `${hPct}%` }} />
                            <span style={{ fontSize: 9.5, color: 'var(--isl-text-3)' }}>{formatTrendLabel(bar, idx)}</span>
                          </div>
                        )
                      })}
                    </div>
                  </div>
                </>
              )}

              {tab === 'dist' && (
                distSource.length === 0 ? (
                  <div className='fi-card' style={{ fontSize: 12, color: 'var(--isl-text-3)' }}>暂无分布数据</div>
                ) : (
                  distSource.slice(0, 12).map((row, i) => {
                    const tok = Number(row?.totalTokens ?? row?.tokens ?? 0)
                    const pct = Math.round((tok / maxDistTokens) * 100)
                    const name = String(row?.label || row?.model || row?.name || row?.id || '未知')
                    return (
                      <div key={String(row?.id || row?.model || row?.label || i)} className='fi-card'>
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12, gap: 8 }}>
                          <span style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                            {name}
                          </span>
                          <span style={{ fontFamily: 'monospace', color: 'var(--primary, #3b82f6)', flexShrink: 0 }}>
                            {fmtCost(Number(row?.costUsd ?? row?.cost ?? 0), currency, exchangeRate)}
                          </span>
                        </div>
                        <div className='fi-track'><div className='fi-fill' style={{ width: `${pct}%` }} /></div>
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 10.5, color: 'var(--isl-text-3)' }}>
                          <span>{Number(row?.requests || row?.count || 0)} 次 · {formatTok(tok)}</span>
                          <span>{pct}%</span>
                        </div>
                      </div>
                    )
                  })
                )
              )}

              {tab === 'requests' && (
                selectedReq ? (
                  <div className='fi-card'>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                      <button type='button' className='fi-btn' onClick={() => setSelectedReqId(null)}>← 返回</button>
                      <span className={`fi-badge ${isErrorRequest(selectedReq) ? 'is-danger' : isRunningRequest(selectedReq) ? 'is-primary' : 'is-success'}`}>
                        {isRunningRequest(selectedReq) ? '进行中' : `HTTP ${selectedReq.status || '—'}`}
                      </span>
                    </div>
                    <div style={{ fontFamily: 'monospace', fontSize: 13, fontWeight: 700, wordBreak: 'break-all' }}>
                      {selectedReq.model || selectedReq.clientModel || '—'}
                    </div>
                    <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 6, fontSize: 11.5, color: 'var(--isl-text-2)' }}>
                      <div>提供商：{selectedReq.providerLabel || selectedReq.provider || '—'}</div>
                      <div>账号：{selectedReq.accountName || selectedReq.accountId || '—'}</div>
                      <div>耗时：{selectedReq.durationMs ? `${(Number(selectedReq.durationMs) / 1000).toFixed(1)}s` : '—'}</div>
                      <div>Token：{formatTok(Number(selectedReq.totalTokens ?? selectedReq.tokens ?? 0))}</div>
                    </div>
                    {selectedReq.error ? (
                      <div style={{ fontSize: 11, color: 'var(--danger, #ef4444)', wordBreak: 'break-word' }}>
                        {String(selectedReq.error)}
                      </div>
                    ) : null}
                  </div>
                ) : filteredReqs.length === 0 ? (
                  <div className='fi-card' style={{ fontSize: 12, color: 'var(--isl-text-3)' }}>暂无请求记录</div>
                ) : (
                  filteredReqs.slice(0, 20).map((item, idx) => {
                    const key = String(item.id || item.rowId || idx)
                    const running = isRunningRequest(item)
                    const err = isErrorRequest(item)
                    return (
                      <div key={key} className='fi-card is-clickable' onClick={() => setSelectedReqId(key)}>
                        <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                          <span style={{ fontFamily: 'monospace', fontSize: 12, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                            {String(item.model || item.clientModel || '未知模型')}
                          </span>
                          <span className={`fi-badge ${err ? 'is-danger' : running ? 'is-primary' : 'is-success'}`}>
                            {running
                              ? '进行中'
                              : item.durationMs
                                ? `${(Number(item.durationMs) / 1000).toFixed(1)}s`
                                : `HTTP ${item.status || '—'}`}
                          </span>
                        </div>
                        <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11, color: 'var(--isl-text-3)' }}>
                          <span>{item.clientLabel || item.client || '客户端'} · {item.providerLabel || item.provider || '—'}</span>
                          <span style={{ fontFamily: 'monospace' }}>{formatTok(Number(item.totalTokens ?? item.tokens ?? 0))}</span>
                        </div>
                      </div>
                    )
                  })
                )
              )}

              {tab === 'accounts' && (
                accounts.length === 0 ? (
                  <div className='fi-card' style={{ fontSize: 12, color: 'var(--isl-text-3)' }}>
                    暂无已启用的 ChatGPT / Claude / Antigravity 账号
                  </div>
                ) : (
                  accounts.map(acc => (
                    <div key={acc.id} className='fi-card'>
                      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12.5, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{acc.name}</div>
                          <div style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>
                            {acc.providerLabel}{acc.requestsToday > 0 ? ` · 今日 ${acc.requestsToday} 次` : ''}
                          </div>
                        </div>
                        <span className={`fi-badge ${acc.status === 'healthy' ? 'is-success' : acc.status === 'cooldown' ? 'is-warning' : 'is-danger'}`}>
                          {acc.status === 'healthy' ? '正常' : acc.status === 'cooldown' ? '冷却' : '异常'}
                        </span>
                      </div>

                      {acc.pools && acc.pools.length > 0 ? (
                        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                          {acc.pools.map(pool => (
                            <div key={pool.poolName} className='fi-pool-box'>
                              <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--isl-text-2)' }}>{pool.poolName}</div>
                              <div className='fi-win-grid'>
                                {pool.windows.map(win => (
                                  <div key={win.key} className='fi-win-box'>
                                    <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 10.5 }}>
                                      <span style={{ color: 'var(--isl-text-3)' }}>{win.label}</span>
                                      <span style={{ fontFamily: 'monospace', fontWeight: 600 }}>
                                        {win.unlimited ? '不限' : win.remainingPct !== null ? `${win.remainingPct}%` : '—'}
                                      </span>
                                    </div>
                                    <div className='fi-track'>
                                      <div className='fi-fill' style={{ width: `${win.unlimited ? 100 : (win.remainingPct ?? 0)}%` }} />
                                    </div>
                                    <div style={{ fontSize: 9.5, color: 'var(--isl-text-3)' }}>{win.resetText}</div>
                                  </div>
                                ))}
                              </div>
                            </div>
                          ))}
                        </div>
                      ) : acc.windows.length > 0 ? (
                        <div className='fi-win-grid'>
                          {acc.windows.map(win => (
                            <div key={win.key} className='fi-win-box'>
                              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11 }}>
                                <span style={{ color: 'var(--isl-text-2)' }}>{win.label}</span>
                                <span style={{ fontFamily: 'monospace', fontWeight: 600 }}>
                                  {win.unlimited ? '不限' : win.remainingPct !== null ? `${win.remainingPct}%` : '—'}
                                </span>
                              </div>
                              <div className='fi-track'>
                                <div className='fi-fill' style={{ width: `${win.unlimited ? 100 : (win.remainingPct ?? 0)}%` }} />
                              </div>
                              <div style={{ fontSize: 10, color: 'var(--isl-text-3)' }}>{win.resetText}</div>
                            </div>
                          ))}
                        </div>
                      ) : acc.headlineView ? (
                        <div style={{ fontSize: 12, fontWeight: 600, color: 'var(--primary, #3b82f6)' }}>{acc.headlineView}</div>
                      ) : acc.usageError ? (
                        <div style={{ fontSize: 11, color: 'var(--danger, #ef4444)', wordBreak: 'break-word' }}>{acc.usageError}</div>
                      ) : (
                        <div style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>暂无余额快照，点上方「实时查询余额」获取</div>
                      )}
                    </div>
                  ))
                )
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
