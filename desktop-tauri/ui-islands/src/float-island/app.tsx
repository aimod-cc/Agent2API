import * as React from 'react'
import { IslandSelect, IslandTabs } from './controls'
import {
  buildAntigravityPools, DEFAULT_DIST_ORDER, DIST_LABELS, DIST_ORDER_STORAGE_KEY,
  fmtCostCny, fmtReset, fmtTokens, isBigThreeProvider, RANGE_LABELS,
  type BigThreeAccount, type DistDimension, type FloatTab, type RangeKey,
} from './data'

function invokeTauri<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const internals = (window as any).__TAURI_INTERNALS__
  if (!internals || typeof internals.invoke !== 'function') {
    return Promise.reject(new Error('Tauri runtime unavailable'))
  }
  return internals.invoke(cmd, args)
}

async function apiGet<T = any>(path: string): Promise<T> {
  const desktop = (window as any).workbuddyDesktop
  if (desktop && typeof desktop.apiRequest === 'function') {
    const res = await desktop.apiRequest('GET', path)
    return (res?.data ?? res) as T
  }
  const resp = await fetch(path)
  const json = await resp.json()
  return (json?.data ?? json) as T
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

export function FloatIslandApp() {
  const [expanded, setExpanded] = React.useState(false)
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

  // 跟随主应用深浅色主题
  React.useEffect(() => {
    const syncTheme = () => {
      const saved = localStorage.getItem('theme') || localStorage.getItem('wb_theme')
      const theme = saved === 'light' ? 'light' : 'dark'
      document.documentElement.setAttribute('data-theme', theme)
    }
    syncTheme()
    window.addEventListener('storage', syncTheme)
    return () => window.removeEventListener('storage', syncTheme)
  }, [])

  // 实时秒表 + 键盘 Esc / 窗口失焦自动收起
  React.useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 500)
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape' && expanded) setExpanded(false) }
    const onBlur = () => { if (expanded) setExpanded(false) }
    window.addEventListener('keydown', onKey)
    window.addEventListener('blur', onBlur)
    return () => {
      window.clearInterval(timer)
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('blur', onBlur)
    }
  }, [expanded])

  const loadSnapshot = React.useCallback(async (liveUsage = false) => {
    try {
      const [rep, reqData, accData, usageData] = await Promise.all([
        apiGet(`/api/report?range=${range}`).catch(() => null),
        apiGet('/api/requests?limit=30').catch(() => null),
        apiGet('/api/accounts').catch(() => null),
        apiGet(liveUsage ? '/api/accounts/usage?live=1' : '/api/accounts/usage').catch(() => null),
      ])
      if (rep) setReport(rep)
      const reqItems = Array.isArray(reqData?.items) ? reqData.items : Array.isArray(reqData) ? reqData : []
      setRequests(reqItems)
      const rawAccs = Array.isArray(accData?.accounts) ? accData.accounts : Array.isArray(accData) ? accData : []
      const usageMap: Record<string, any> = usageData?.usage || usageData?.items || usageData || {}
      const bigThree: BigThreeAccount[] = []
      for (const acc of rawAccs) {
        const providerKey = isBigThreeProvider(String(acc?.provider || ''))
        if (!providerKey) continue
        const u = usageMap[acc.id] || {}
        const rawWindows = Array.isArray(u?.windows) ? u.windows : Array.isArray(u?.quotaWindows) ? u.quotaWindows : []
        const pctOf = (w: any) => (typeof w?.remainingPercent === 'number'
          ? Math.round(w.remainingPercent)
          : typeof w?.percent === 'number'
            ? Math.round(w.percent)
            : null)
        const status: BigThreeAccount['status'] = acc?.disabled || acc?.status === 'error'
          ? 'error'
          : Number(acc?.cooldownUntil || 0) > Date.now()
            ? 'cooldown'
            : 'healthy'
        bigThree.push({
          id: String(acc.id),
          name: String(acc.name || acc.email || acc.id),
          provider: providerKey,
          providerLabel: providerKey === 'chatgpt' ? 'ChatGPT / Codex' : providerKey === 'claude' ? 'Claude' : 'Antigravity',
          status,
          requestsToday: Number(acc?.todayRequests || u?.todayRequests || 0),
          tokensToday: Number(acc?.todayTokens || u?.todayTokens || 0),
          windows: [
            { label: '5小时窗口', remainingPct: pctOf(rawWindows[0]), resetText: fmtReset(rawWindows[0]?.resetAt ?? rawWindows[0]?.resetsAt) },
            { label: '周窗口', remainingPct: pctOf(rawWindows[1]), resetText: fmtReset(rawWindows[1]?.resetAt ?? rawWindows[1]?.resetsAt) },
          ],
          antigravityPools: providerKey === 'antigravity' ? buildAntigravityPools(rawWindows) : undefined,
        })
      }
      setAccounts(bigThree)
      setUsageUpdatedAt(Date.now())
      setOnline(true)
    } catch {
      setOnline(false)
    }
  }, [range])

  React.useEffect(() => {
    void loadSnapshot(false)
    const id = window.setInterval(() => { void loadSnapshot(false) }, 3000)
    return () => window.clearInterval(id)
  }, [loadSnapshot])

  const runningList = requests.filter(r => !r?.status || r?.status === 'running' || Boolean(r?.phase))
  const leadReq = runningList[0] ?? null
  const isLive = online && leadReq !== null

  // 同步物理窗口尺寸
  React.useEffect(() => {
    const w = expanded ? 436 : isLive ? 266 : 192
    const h = expanded ? 482 : 44
    void invokeTauri('float_island_set_bounds', { width: w, height: h }).catch(() => {})
  }, [expanded, isLive])

  const handleReorder = (next: DistDimension[]) => {
    setDistOrder(next)
    try { localStorage.setItem(DIST_ORDER_STORAGE_KEY, JSON.stringify(next)) } catch { /* ignore */ }
  }

  const exchangeRate = Number(report?.exchangeRate || 7.22)
  const totalTokens = Number(report?.totalTokens || report?.summary?.totalTokens || 0)
  const totalCostUsd = Number(report?.totalCost || report?.summary?.totalCost || 0)
  const totalReqs = Number(report?.totalRequests || report?.summary?.totalRequests || 0)
  const successRate = report?.successRate != null ? `${(Number(report.successRate) * 100).toFixed(1)}%` : '—'
  const hourlyRaw: any[] = Array.isArray(report?.hourly) ? report.hourly.slice(-12) : []
  const maxBarVal = Math.max(1, ...hourlyRaw.map(h => Number(h?.requests || h?.count || 0)))
  const activeBar = hoveredBarIdx !== null ? hourlyRaw[hoveredBarIdx] : null

  const distSource: any[] = Array.isArray(report?.distribution?.[distDim])
    ? report.distribution[distDim]
    : Array.isArray(report?.[distDim])
      ? report[distDim]
      : []
  const maxDistTokens = Math.max(1, ...distSource.map(d => Number(d?.tokens || d?.totalTokens || 0)))

  const filteredReqs = requests.filter(item => {
    const isRun = !item?.status || item?.status === 'running' || Boolean(item?.phase)
    const isErr = Number(item?.status) >= 400 || item?.status === 'error'
    if (reqFilter === 'running') return isRun
    if (reqFilter === 'error') return isErr
    return true
  })
  const selectedReq = selectedReqId ? requests.find(r => String(r.id) === selectedReqId) ?? null : null

  return (
    <div className='fi-root'>
      {!expanded ? (
        <div className={`fi-island ${isLive ? 'is-live' : 'is-compact'}`} data-tauri-drag-region>
          <div className='fi-compact-row' onClick={() => setExpanded(true)}>
            {!isLive ? (
              <>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                  <span className={`fi-dot ${online ? 'is-online' : 'is-offline'}`} />
                  <span style={{ fontSize: 12, fontWeight: 500, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    {online ? fmtTokens(totalTokens) : '已断开'}
                  </span>
                </div>
                <span style={{ fontSize: 12, fontWeight: 600, fontFamily: 'monospace', color: 'var(--primary, #3b82f6)' }}>
                  {online ? fmtCostCny(totalCostUsd, exchangeRate) : '—'}
                </span>
              </>
            ) : (
              <>
                <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
                  <span className='fi-wave'><span /><span /><span /></span>
                  <span style={{ fontSize: 12, fontFamily: 'monospace', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                    {String(leadReq?.model || 'forwarding')}
                  </span>
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: 5, flexShrink: 0 }}>
                  {runningList.length > 1 && (
                    <span className='fi-badge is-primary'>+{runningList.length - 1}</span>
                  )}
                  <span style={{ fontSize: 12, fontFamily: 'monospace', fontWeight: 600, color: 'var(--primary, #3b82f6)' }}>
                    {Math.max(0.1, (now - Number(leadReq?.startedAt || now)) / 1000).toFixed(1)}s
                  </span>
                </div>
              </>
            )}
          </div>
        </div>
      ) : (
        <div className='fi-panel'>
          {/* 固定头部：「收起」放在「网页」左边 */}
          <div className='fi-head' data-tauri-drag-region>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8, minWidth: 0 }}>
              <span className={`fi-dot ${online ? 'is-online' : 'is-offline'}`} />
              <div style={{ minWidth: 0 }}>
                <div style={{ fontSize: 13, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  Agent2API 监控岛
                </div>
                <div style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>
                  {online ? '实时同步中' : '网关连接中断'}
                </div>
              </div>
            </div>
            <div className='fi-head-actions'>
              <button type='button' className='fi-btn' onClick={() => setExpanded(false)}>收起</button>
              <button type='button' className='fi-btn' onClick={() => void invokeTauri('float_island_open_web', {})}>网页</button>
              <button type='button' className='fi-btn' onClick={() => void invokeTauri('float_island_open_main', { tab: 'settings' })}>设置</button>
              <span className='fi-divider' />
              <button type='button' className='fi-btn is-icon is-danger' onClick={() => void invokeTauri('float_island_hide')} title='隐藏到托盘'>×</button>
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
                御三家额度 · {usageUpdatedAt ? `${Math.max(0, Math.floor((now - usageUpdatedAt) / 1000))}秒前` : '加载中'}
              </span>
              <button
                type='button'
                className='fi-btn'
                disabled={liveLoading}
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
                    <span style={{ fontSize: 18, fontWeight: 700, fontFamily: 'monospace' }}>{fmtTokens(totalTokens)}</span>
                  </div>
                  <div className='fi-card'>
                    <span style={{ fontSize: 11, color: 'var(--isl-text-3)' }}>估算花费</span>
                    <span style={{ fontSize: 18, fontWeight: 700, fontFamily: 'monospace', color: 'var(--primary, #3b82f6)' }}>
                      {fmtCostCny(totalCostUsd, exchangeRate)}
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
                  <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11.5 }}>
                    <span style={{ fontWeight: 500 }}>请求趋势（{RANGE_LABELS[range]}）</span>
                    <span style={{ fontSize: 11, color: 'var(--primary, #3b82f6)', fontFamily: 'monospace' }}>
                      {activeBar
                        ? `${activeBar.label || activeBar.hour || ''} · ${activeBar.requests || activeBar.count || 0} 次`
                        : '悬停柱子看明细'}
                    </span>
                  </div>
                  <div className='fi-bars' onMouseLeave={() => setHoveredBarIdx(null)}>
                    {(hourlyRaw.length > 0 ? hourlyRaw : Array.from({ length: 12 }, (_, i) => ({ label: String(i + 1), requests: 0 }))).map((bar, idx) => {
                      const val = Number(bar?.requests || bar?.count || 0)
                      const hPct = Math.max(6, Math.round((val / maxBarVal) * 100))
                      return (
                        <div
                          key={idx}
                          className={`fi-bar-col ${hoveredBarIdx === idx ? 'is-active' : ''}`}
                          onMouseEnter={() => setHoveredBarIdx(idx)}
                        >
                          <div className='fi-bar' style={{ height: `${hPct}%` }} />
                          <span style={{ fontSize: 9.5, color: 'var(--isl-text-3)' }}>{bar?.label || bar?.hour || idx + 1}</span>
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
                  const tok = Number(row?.tokens || row?.totalTokens || 0)
                  const pct = Math.round((tok / maxDistTokens) * 100)
                  return (
                    <div key={String(row?.name || row?.id || i)} className='fi-card'>
                      <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12 }}>
                        <span style={{ fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                          {String(row?.name || row?.label || row?.id || '未知')}
                        </span>
                        <span style={{ fontFamily: 'monospace', color: 'var(--primary, #3b82f6)' }}>
                          {fmtCostCny(Number(row?.cost || row?.costUsd || 0), exchangeRate)}
                        </span>
                      </div>
                      <div className='fi-track'><div className='fi-fill' style={{ width: `${pct}%` }} /></div>
                      <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 10.5, color: 'var(--isl-text-3)' }}>
                        <span>{Number(row?.requests || row?.count || 0)} 次 · {fmtTokens(tok)}</span>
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
                    <span className='fi-badge is-primary'>HTTP {selectedReq.status || '—'}</span>
                  </div>
                  <div style={{ fontFamily: 'monospace', fontSize: 13, fontWeight: 700 }}>{selectedReq.model || '—'}</div>
                  <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 6, fontSize: 11.5, color: 'var(--isl-text-2)' }}>
                    <div>提供商：{selectedReq.provider || '—'}</div>
                    <div>账号：{selectedReq.accountName || selectedReq.accountId || '—'}</div>
                    <div>耗时：{selectedReq.durationMs ? `${(Number(selectedReq.durationMs) / 1000).toFixed(1)}s` : '—'}</div>
                    <div>Token：{fmtTokens(Number(selectedReq.totalTokens || selectedReq.tokens || 0))}</div>
                  </div>
                </div>
              ) : (
                filteredReqs.slice(0, 20).map((item, idx) => (
                  <div key={String(item.id || idx)} className='fi-card is-clickable' onClick={() => setSelectedReqId(String(item.id))}>
                    <div style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                      <span style={{ fontFamily: 'monospace', fontSize: 12, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                        {String(item.model || '未知模型')}
                      </span>
                      <span className={`fi-badge ${Number(item.status) >= 400 ? 'is-danger' : 'is-success'}`}>
                        {item.durationMs ? `${(Number(item.durationMs) / 1000).toFixed(1)}s` : '进行中'}
                      </span>
                    </div>
                    <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11, color: 'var(--isl-text-3)' }}>
                      <span>{item.client || item.source || '客户端'} · {item.provider || '—'}</span>
                      <span style={{ fontFamily: 'monospace' }}>{fmtTokens(Number(item.totalTokens || item.tokens || 0))}</span>
                    </div>
                  </div>
                ))
              )
            )}

            {tab === 'accounts' && (
              accounts.length === 0 ? (
                <div className='fi-card' style={{ fontSize: 12, color: 'var(--isl-text-3)' }}>
                  暂未添加 ChatGPT / Claude / Antigravity 账号
                </div>
              ) : (
                accounts.map(acc => (
                  <div key={acc.id} className='fi-card'>
                    <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>{acc.name}</div>
                        <div style={{ fontSize: 10.5, color: 'var(--isl-text-3)' }}>{acc.providerLabel} · 今日 {acc.requestsToday} 次</div>
                      </div>
                      <span className={`fi-badge ${acc.status === 'healthy' ? 'is-success' : acc.status === 'cooldown' ? 'is-warning' : 'is-danger'}`}>
                        {acc.status === 'healthy' ? '正常' : acc.status === 'cooldown' ? '冷却' : '异常'}
                      </span>
                    </div>

                    {acc.antigravityPools ? (
                      /* Antigravity 专属：4 个模型池分组，每个池含「5小时」与「每周」双窗口 */
                      <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                        {acc.antigravityPools.map(pool => (
                          <div key={pool.poolName} className='fi-pool-box'>
                            <div style={{ fontSize: 11, fontWeight: 600, color: 'var(--isl-text-2)' }}>{pool.poolName}</div>
                            <div className='fi-win-grid'>
                              {[pool.fiveHour, pool.weekly].map(win => (
                                <div key={win.label} className='fi-win-box'>
                                  <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 10.5 }}>
                                    <span style={{ color: 'var(--isl-text-3)' }}>{win.label}</span>
                                    <span style={{ fontFamily: 'monospace', fontWeight: 600 }}>
                                      {win.remainingPct !== null ? `${win.remainingPct}%` : '—'}
                                    </span>
                                  </div>
                                  <div className='fi-track'>
                                    <div className='fi-fill' style={{ width: `${win.remainingPct ?? 0}%` }} />
                                  </div>
                                  <div style={{ fontSize: 9.5, color: 'var(--isl-text-3)' }}>{win.resetText}</div>
                                </div>
                              ))}
                            </div>
                          </div>
                        ))}
                      </div>
                    ) : (
                      /* ChatGPT / Codex 与 Claude：5 小时窗口 + 周窗口 */
                      <div className='fi-win-grid'>
                        {acc.windows.map(win => (
                          <div key={win.label} className='fi-win-box'>
                            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 11 }}>
                              <span style={{ color: 'var(--isl-text-2)' }}>{win.label}</span>
                              <span style={{ fontFamily: 'monospace', fontWeight: 600 }}>
                                {win.remainingPct !== null ? `${win.remainingPct}%` : '—'}
                              </span>
                            </div>
                            <div className='fi-track'>
                              <div className='fi-fill' style={{ width: `${win.remainingPct ?? 0}%` }} />
                            </div>
                            <div style={{ fontSize: 10, color: 'var(--isl-text-3)' }}>{win.resetText}</div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                ))
              )
            )}
          </div>
        </div>
      )}
    </div>
  )
}
