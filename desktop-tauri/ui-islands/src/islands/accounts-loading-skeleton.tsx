import * as React from 'react'
import { Button, Checkbox, TableBody, TableCell, TableRow, cn } from '@ui'
import { t } from '../i18n'
import '../styles/accounts-loading.css'

export type SkeletonColumn = { key: string; align: 'left' | 'center' | 'right' }

const COLD_NAME_WIDTHS = [132, 108, 152, 98, 124, 144, 114]
const COLD_PROXY_WIDTHS = [142, 118, 150, 128, 136, 122, 146]
const COLD_USAGE_WIDTHS = [112, 94, 126, 102, 118, 98, 122]

/** 按稳定种子生成轻微参差的自然宽度，避免所有骨架条完全等宽显得呆板 */
function hashSeed(seed: string): number {
  let h = 2166136261
  for (let i = 0; i < seed.length; i++) {
    h ^= seed.charCodeAt(i)
    h = Math.imul(h, 16777619)
  }
  return Math.abs(h)
}

/** 单个账号行在补齐详情期间的骨架单元（方案 A：严格按各列真实控件尺寸占位） */
export function AccountSkeletonCell({ columnKey, seed, presetIndex }: { columnKey: string; seed: string; presetIndex?: number }) {
  const n = hashSeed(seed)
  switch (columnKey) {
    case 'pick':
      return <span className='acct-skel is-soft acct-skel-check' aria-hidden='true' />
    case 'order':
      return <span className='acct-skel is-soft acct-skel-line' style={{ width: 32 }} aria-hidden='true' />
    case 'account': {
      const nameW = presetIndex !== undefined ? COLD_NAME_WIDTHS[presetIndex % COLD_NAME_WIDTHS.length] : 96 + (n % 58)
      return <span className='acct-skel acct-skel-line is-tall' style={{ width: nameW }} aria-hidden='true' />
    }
    case 'proxy': {
      const proxyW = presetIndex !== undefined ? COLD_PROXY_WIDTHS[presetIndex % COLD_PROXY_WIDTHS.length] : 118 + (n % 34)
      return <span className='acct-skel is-soft acct-skel-proxy' style={{ width: proxyW }} aria-hidden='true' />
    }
    case 'connections':
      return null
    case 'status':
      return <span className='acct-skel acct-skel-switch' aria-hidden='true' />
    case 'limits':
      return <span className='acct-skel is-soft acct-skel-limit' aria-hidden='true' />
    case 'expiry':
      return <span className='acct-skel is-soft acct-skel-expiry' aria-hidden='true' />
    case 'usage': {
      const mainW = presetIndex !== undefined ? COLD_USAGE_WIDTHS[presetIndex % COLD_USAGE_WIDTHS.length] : 92 + (n % 36)
      return (
        <span className='acct-skel-usage-shell' aria-hidden='true'>
          <span className='acct-skel acct-skel-usage-main' style={{ width: mainW }} />
          <span className='acct-skel is-soft acct-skel-usage-sub' />
        </span>
      )
    }
    case 'dailyburn':
      return <span className='acct-skel is-soft acct-skel-burn' aria-hidden='true' />
    case 'actions':
      return (
        <div className='acct-skel-actions' aria-hidden='true'>
          <span className='acct-skel is-soft acct-skel-btn' style={{ width: 42 }} />
          <span className='acct-skel is-soft acct-skel-btn' style={{ width: 42 }} />
          <span className='acct-skel is-soft acct-skel-btn' style={{ width: 26 }} />
        </div>
      )
    default:
      return null
  }
}

/** 局部详情拉取失败/超时后的温和兜底格（按当前可见列就地落位，兼容任意列排序与隐藏） */
export function AccountDetailErrorCell({
  columnKey,
  showHintInAccount,
  onRetry,
}: {
  columnKey: string
  showHintInAccount: boolean
  onRetry: () => void
}) {
  switch (columnKey) {
    case 'pick':
      return <Checkbox checked={false} disabled aria-label={t('等待重新加载')} />
    case 'usage':
      return <span className='acct-detail-err-tag'>{t('详情读取超时，未影响其他账号')}</span>
    case 'actions':
      return (
        <div className='acct-actions'>
          <Button type='button' variant='outline' size='xs' onClick={onRetry}>
            {t('重新加载')}
          </Button>
        </div>
      )
    case 'account':
      return showHintInAccount ? (
        <div className='acct-detail-err-inline'>
          <span className='acct-detail-err-tag'>{t('详情读取超时')}</span>
          <Button type='button' variant='outline' size='xs' onClick={onRetry}>{t('重新加载')}</Button>
        </div>
      ) : null
    default:
      return null
  }
}

/** 首次冷启动整表结构化骨架（替代空盒居中转圈，保留表头与分组预期） */
export function AccountsColdSkeleton({ columns }: { columns: readonly SkeletonColumn[] }) {
  const groups = [
    { id: 'cold-g1', bandW: 112, statW: 152, rows: ['c1', 'c2', 'c3', 'c4'] },
    { id: 'cold-g2', bandW: 96, statW: 132, rows: ['c5', 'c6', 'c7'] },
  ]
  let idx = 0
  return (
    <>
      {groups.map(group => (
        <TableBody key={group.id} className='acct-group'>
          <TableRow className='grp-band'>
            <TableCell colSpan={columns.length}>
              <div className='grp-band-inner'>
                <span className='acct-skel is-soft' style={{ width: 48, height: 12 }} />
                <span className='acct-skel' style={{ width: 16, height: 16, borderRadius: 4 }} />
                <span className='acct-skel' style={{ width: group.bandW, height: 13 }} />
                <span className='acct-skel is-soft' style={{ width: group.statW, height: 11 }} />
                <span className='grp-spacer' />
                <span className='acct-skel is-soft' style={{ width: 76, height: 16 }} />
              </div>
            </TableCell>
          </TableRow>
          {group.rows.map(rowId => {
            const curIdx = idx++
            const delay = `${(curIdx % 8) * 50}ms`
            return (
              <TableRow key={rowId} className='acct-row acct-row-loading' aria-busy='true'
                style={{ '--acct-wave-delay': delay } as React.CSSProperties}>
                {columns.map(column => (
                  <TableCell key={column.key} className={`cell-${column.key} ta-${column.align}`}>
                    <AccountSkeletonCell columnKey={column.key} seed={rowId} presetIndex={curIdx} />
                  </TableCell>
                ))}
              </TableRow>
            )
          })}
        </TableBody>
      ))}
    </>
  )
}

/**
 * 是否用整表冷骨架占位。
 *
 * 只有「首次进入（尚无快照）」与「前台加载（筛选 / 分页 / 切换视图）且当前无可见行」
 * 才走冷骨架；后台增量同步（SSE / 轮询驱动的静默刷新）不算 —— 分组全折叠等「当前
 * 本来就没有可见行」的场景下，按 loading 判会把整张表在每次刷新时闪成冷骨架再换
 * 回来，看起来就是间歇刷新。
 */
export function shouldShowColdSkeleton(input: {
  loaded: boolean
  hasError: boolean
  foregroundLoading: boolean
  visibleRows: number
  total: number
}): boolean {
  if (!input.loaded) return !input.hasError
  return input.foregroundLoading && input.visibleRows === 0 && input.total > 0
}

/** 连续滚动模式（「每页：全部」）底部续载用的 2 行轻量骨架（替代突兀的居中转圈行） */
export function AccountsLoadMoreSkeleton({ columns }: { columns: readonly SkeletonColumn[] }) {
  return (
    <TableBody aria-label={t('正在加载更多账号')}>
      {['more-1', 'more-2'].map((rowId, idx) => (
        <TableRow key={rowId} className='acct-row acct-row-loading' aria-busy='true'
          style={{ '--acct-wave-delay': `${idx * 65}ms` } as React.CSSProperties}>
          {columns.map(column => (
            <TableCell key={column.key} className={`cell-${column.key} ta-${column.align}`}>
              <AccountSkeletonCell columnKey={column.key} seed={rowId} />
            </TableCell>
          ))}
        </TableRow>
      ))}
    </TableBody>
  )
}

/** 顶缘 2px 极细流动进度条（自动对齐粘性表头下沿，零高度占用） */
export function AccountsLoadingRail({
  active,
  slow,
  scrollRef,
}: {
  active: boolean
  slow: boolean
  scrollRef?: React.RefObject<HTMLDivElement | null>
}) {
  const [headHeight, setHeadHeight] = React.useState<number | null>(null)
  React.useLayoutEffect(() => {
    const host = scrollRef?.current
    if (!host) return
    const sync = () => {
      const head = host.querySelector('thead')
      if (!head) return
      const rect = head.getBoundingClientRect()
      if (rect.height > 0) setHeadHeight(Math.round(rect.height))
    }
    sync()
    const head = host.querySelector('thead')
    if (!head || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(sync)
    observer.observe(head)
    return () => observer.disconnect()
  }, [scrollRef, active])

  return (
    <div
      className={cn('acct-loading-rail', active && 'is-active', slow && 'is-slow')}
      style={headHeight !== null ? ({ '--acct-head-h': `${headHeight}px` } as React.CSSProperties) : undefined}
      aria-hidden='true'
    >
      <div className='acct-loading-beam' />
    </div>
  )
}

/** 批量栏内的轻柔同步态胶囊（替代逐行左列转圈） */
export function AccountsSyncBadge({
  visible,
  cold,
  slow,
  loadedCount,
  totalCount,
}: {
  visible: boolean
  cold: boolean
  slow: boolean
  loadedCount: number
  totalCount: number
}) {
  if (!visible) return null
  const label = cold
    ? (slow ? t('连接较慢，正在读取账号列表…') : t('正在读取账号列表…'))
    : totalCount > 0 && loadedCount < totalCount
      ? (slow
        ? t('连接较慢 · 已就绪 {loaded}/{total}', { loaded: loadedCount, total: totalCount })
        : t('补齐本页详情 {loaded}/{total}', { loaded: loadedCount, total: totalCount }))
      : (slow ? t('连接较慢，仍在同步…') : t('正在同步账号列表…'))
  return (
    <span className={cn('acct-sync-pill', slow && 'is-slow')} role='status' aria-live='polite'>
      <span className='acct-sync-dot' />
      <span>{label}</span>
    </span>
  )
}

/**
 * 加载信号防抖与慢网检测：
 * - 冷启动或当前屏幕已有未补齐行时立刻亮起顶部进度条与同步胶囊；
 * - 常规刷新/翻页在 180ms 内快速返回时不闪烁；
 * - 持续同步超过 4 秒后自动切换为温和的慢网提示，消除远程连接等待焦虑。
 */
export function useAccountLoadingSignals({
  loaded,
  hasError,
  busy,
  pendingRows,
}: {
  loaded: boolean
  hasError: boolean
  busy: boolean
  pendingRows: number
}) {
  const cold = !loaded && !hasError
  const immediate = cold || pendingRows > 0
  const syncing = immediate || busy
  const [visible, setVisible] = React.useState(immediate)
  const [slow, setSlow] = React.useState(false)

  React.useEffect(() => {
    if (!syncing) {
      setVisible(false)
      setSlow(false)
      return
    }
    if (immediate) {
      setVisible(true)
      return
    }
    const showTimer = window.setTimeout(() => setVisible(true), 180)
    return () => window.clearTimeout(showTimer)
  }, [syncing, immediate])

  React.useEffect(() => {
    if (!syncing) {
      setSlow(false)
      return
    }
    const slowTimer = window.setTimeout(() => setSlow(true), 4000)
    return () => window.clearTimeout(slowTimer)
  }, [syncing])

  return { cold, visible, slow }
}
