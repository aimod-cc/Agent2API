import * as React from 'react'
import { defaultRangeExtractor, useVirtualizer } from '@tanstack/react-virtual'
import { TableBody, TableCell, TableRow } from '@ui'
import { providerOf, type AccountGroup } from './accounts-domain'
import { GroupBandRow } from './accounts-panels'
import { shared, type AccountRecord } from './accounts-shared'
import { getStore, patch } from './accounts-store'
import { syncBalancesSnapshot } from './accounts-usage'
import { AccountsLoadMoreSkeleton, type SkeletonColumn } from './accounts-loading-skeleton'

export type AccountsBodyProps = {
  groups: AccountGroup[]
  accounts: AccountRecord[]
  collapsed: ReadonlySet<string>
  columns: number
  columnDefs: readonly SkeletonColumn[]
  detailErrorIds?: ReadonlySet<string>
  continuous: boolean
  loading?: boolean
  total: number
  scrollRef: React.RefObject<HTMLDivElement | null>
  loadMore: () => Promise<void>
  renderRow: (account: AccountRecord, rank: number, index?: number, measure?: (element: HTMLTableRowElement | null) => void) => React.ReactNode
  groupLocked?: boolean
  groupLockTitle?: string
  showDailyBurn?: boolean
  onOpenGroupOrder?: (provider?: string) => void
}

type Item = { key: string; group: AccountGroup; account?: AccountRecord; rank?: number }
type VisibleItem = { key: string | number | bigint; index: number; start: number; end: number; size: number }

export function AccountsListBody(props: AccountsBodyProps) {
  const { groups, accounts, collapsed, columns, columnDefs, detailErrorIds, continuous, loading = false, total, scrollRef, loadMore, renderRow, groupLocked, groupLockTitle, showDailyBurn, onOpenGroupOrder } = props
  const { byProvider, loadingByProvider } = React.useMemo(() => {
    const map = new Map<string, AccountRecord[]>()
    const pending = new Map<string, number>()
    for (const account of accounts) {
      const provider = providerOf(account)
      const members = map.get(provider) || []
      members.push(account)
      map.set(provider, members)
      if (account.detailsLoaded === false && !detailErrorIds?.has(account.id)) {
        pending.set(provider, (pending.get(provider) || 0) + 1)
      }
    }
    return { byProvider: map, loadingByProvider: pending }
  }, [accounts, detailErrorIds])
  const ranks = React.useMemo(() => new Map(groups.flatMap(group => group.members.map((account, index) => [account.id, index + 1] as const))), [groups])
  const items = React.useMemo(() => groups.flatMap(group => {
    const rows = byProvider.get(group.provider) || []
    if (!rows.length && !collapsed.has(group.provider)) return []
    const heading: Item = { key: `group:${group.provider}`, group }
    return [heading, ...(collapsed.has(group.provider) ? [] : rows.map(account => ({
      key: account.id, group, account, rank: ranks.get(account.id) || 1,
    })))]
  }), [groups, byProvider, collapsed, ranks])
  // 常规 50 条分页直接原生渲染（避免合并边框表格在虚拟滚动下出现高度漂移与空白）；
  // 连续滚动模式或超大分页（>80 项）再启用虚拟滚动。
  const virtual = continuous ? items.length > 50 : items.length > 80
  const [headerHeight, setHeaderHeight] = React.useState(32)
  React.useLayoutEffect(() => {
    const header = scrollRef.current?.querySelector('thead')
    if (!header) return
    const resize = () => {
      const next = header.getBoundingClientRect().height
      if (next > 0) setHeaderHeight(next)
    }
    resize()
    const observer = new ResizeObserver(resize)
    observer.observe(header)
    return () => observer.disconnect()
  }, [virtual, scrollRef])
  const [focusedKey, setFocusedKey] = React.useState<string | null>(null)
  React.useEffect(() => {
    const host = scrollRef.current
    if (!host) return
    const update = (event: FocusEvent) => {
      const row = (event.target as Element | null)?.closest?.<HTMLElement>('tr[data-id], tr.grp-band')
      setFocusedKey(row?.dataset.id || (row?.dataset.provider ? `group:${row.dataset.provider}` : null))
    }
    const clear = (event: FocusEvent) => {
      if (!host.contains(event.relatedTarget as Node | null)) setFocusedKey(null)
    }
    host.addEventListener('focusin', update)
    host.addEventListener('focusout', clear)
    return () => { host.removeEventListener('focusin', update); host.removeEventListener('focusout', clear) }
  }, [scrollRef])
  const [draggedKey, setDraggedKey] = React.useState<string | null>(null)
  React.useEffect(() => {
    const host = scrollRef.current
    if (!host) return
    const start = (event: PointerEvent) => {
      if (event.button !== 0) return
      const target = event.target as Element | null
      if (target?.closest('.order-grip')) {
        setDraggedKey(target.closest<HTMLElement>('tr[data-id]')?.dataset.id || null)
      } else if (target?.closest('.queue-grip')) {
        const provider = target.closest<HTMLElement>('.acct-group, tr[data-provider]')?.dataset.provider
        setDraggedKey(provider ? `group:${provider}` : null)
      }
    }
    const finish = () => setDraggedKey(null)
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setDraggedKey(null)
    }
    host.addEventListener('pointerdown', start)
    window.addEventListener('pointerup', finish)
    window.addEventListener('pointercancel', finish)
    window.addEventListener('blur', finish)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      host.removeEventListener('pointerdown', start)
      window.removeEventListener('pointerup', finish)
      window.removeEventListener('pointercancel', finish)
      window.removeEventListener('blur', finish)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [scrollRef])
  const virtualizer = useVirtualizer<HTMLDivElement, HTMLTableRowElement>({
    count: items.length,
    getScrollElement: () => scrollRef.current,
    // 使用接近真实单行高度的保守估值（避免高估导致可视区下方提前露出空白占位）。
    estimateSize: index => items[index]?.account ? 48 : 40,
    getItemKey: index => items[index]?.key || index,
    rangeExtractor: range => {
      const focused = focusedKey ? items.findIndex(item => item.key === focusedKey) : -1
      let heading = range.startIndex
      while (heading > 0 && items[heading]?.account) heading--
      const indexes = defaultRangeExtractor(range)
      const dragged = draggedKey ? items.findIndex(item => item.key === draggedKey) : -1
      return [...new Set([...indexes, heading, ...(focused < 0 ? [] : [focused]), ...(dragged < 0 ? [] : [dragged])])].sort((left, right) => left - right)
    },
    measureElement: element => {
      const height = element.getBoundingClientRect().height
      if (height > 0) return height
      const raw = element.getAttribute('data-index')
      const idx = raw !== null ? Number(raw) : -1
      return items[idx]?.account ? 48 : 40
    },
    overscan: 12,
    scrollMargin: headerHeight,
    scrollPaddingStart: headerHeight,
    enabled: virtual,
  })
  const visible: VisibleItem[] = virtual ? virtualizer.getVirtualItems() : items.map((item, index) => ({ key: item.key, index, start: 0, end: 0, size: 0 }))
  const visibleKey = visible.map(item => item.key).join('|')
  const headings = React.useMemo(() => new Map(items.flatMap((item, index) => !item.account ? [[item.group.provider, index] as const] : [])), [items])
  const last = visible.at(-1)
  React.useLayoutEffect(() => {
    // @tanstack/virtual-core 在滚动中会跳过 measureElement，且 Chromium 对 border-collapse
    // 表格的 <tr> ResizeObserver 不可靠；这里在可视项变化及滚动停止时主动同步实测行高。
    if (!virtual) return
    const host = scrollRef.current
    if (!host) return
    const rows = host.querySelectorAll<HTMLTableRowElement>('tr[data-index]')
    for (const row of rows) {
      const raw = row.getAttribute('data-index')
      if (raw === null) continue
      const index = Number(raw)
      if (!Number.isInteger(index) || index < 0 || index >= items.length) continue
      const height = row.getBoundingClientRect().height
      if (height <= 0) continue
      const cached = virtualizer.measurementsCache[index]?.size
      if (cached === undefined || Math.abs(cached - height) > 0.5) {
        virtualizer.resizeItem(index, height)
      }
    }
  }, [virtual, visibleKey, virtualizer.isScrolling, items.length, scrollRef, virtualizer])
  React.useEffect(() => {
    if (!virtual) return
    virtualizer.measure()
  }, [groups.map(group => group.provider).join('|'), collapsed, columns])
  React.useEffect(() => {
    if (!loading && continuous && accounts.length < total && (!virtual || !last || last.index >= items.length - 12)) void loadMore()
  }, [loading, continuous, accounts.length, total, virtual, last?.index, items.length, loadMore])
  React.useLayoutEffect(() => {
    const page = shared().wbApp?.currentPage
    if (document.hidden || (page && page !== 'accounts')) return
    const ids: string[] = []
    for (const item of visible) {
      const row = items[item.index]
      if (row?.account) ids.push(row.account.id)
    }
    const previous = getStore().visibleUsageIds
    const sameIds = previous.length === ids.length && previous.every((id, idx) => id === ids[idx])
    if (!sameIds) {
      patch({ visibleUsageIds: ids })
      const timer = window.setTimeout(() => {
        const activePage = shared().wbApp?.currentPage
        if (document.hidden || (activePage && activePage !== 'accounts')) return
        void syncBalancesSnapshot()
      }, 250)
      return () => window.clearTimeout(timer)
    }
  }, [visibleKey])
  const top = virtual ? Math.max(0, (visible[0]?.start || headerHeight) - headerHeight) : 0
  const bottom = virtual ? Math.max(0, virtualizer.getTotalSize() + headerHeight - (last?.end || headerHeight)) : 0
  const sections: Array<{ group: AccountGroup; rows: typeof visible; gap: number }> = []
  for (const row of visible) {
    const group = items[row.index]?.group
    if (!group) continue
    const previous = sections.at(-1)
    const previousRow = previous?.rows.at(-1)
    if (previous?.group.provider === group.provider) previous.rows.push(row)
    else sections.push({ group, rows: [row], gap: virtual && previousRow ? Math.max(0, row.start - previousRow.end) : 0 })
  }
  return <>
    {top > 0 ? <Spacer height={top} columns={columns} /> : null}
    {sections.map(({ group, rows, gap }) => <React.Fragment key={group.provider}>
      {gap > 0 ? <Spacer height={gap} columns={columns} /> : null}
      <TableBody className='acct-group' data-provider={group.provider}>
      {!items[rows[0].index]?.account ? null : <GroupBandRow group={group} collapsed={false} colSpan={columns} loadingCount={loadingByProvider.get(group.provider) || 0} stickyTop={headerHeight} groupLocked={groupLocked} groupLockTitle={groupLockTitle} showDailyBurn={showDailyBurn} onOpenGroupOrder={onOpenGroupOrder} />}
      {rows.map((row, index) => {
        const item = items[row.index]
        const gap = virtual && index > 0 ? Math.max(0, row.start - rows[index - 1].end) : 0
        return <React.Fragment key={row.key}>
          {gap > 0 ? <TableRow aria-hidden='true' className='acct-virtual-spacer'><TableCell colSpan={columns} style={{ height: gap, padding: 0, border: 0 }} /></TableRow> : null}
          {item.account
            ? renderRow(item.account, item.rank || 1, virtual ? row.index : undefined, virtual ? virtualizer.measureElement : undefined)
            : <GroupBandRow group={group} collapsed={collapsed.has(group.provider)} colSpan={columns}
              pageCount={continuous ? undefined : byProvider.get(group.provider)?.length || 0}
              loadingCount={collapsed.has(group.provider) ? 0 : (loadingByProvider.get(group.provider) || 0)}
              stickyTop={virtual && headings.get(group.provider) === row.index ? headerHeight : undefined}
              virtualIndex={virtual ? row.index : undefined} measure={virtual ? virtualizer.measureElement : undefined}
              groupLocked={groupLocked} groupLockTitle={groupLockTitle} showDailyBurn={showDailyBurn} onOpenGroupOrder={onOpenGroupOrder} />}
        </React.Fragment>
      })}
    </TableBody></React.Fragment>)}
    {bottom > 0 ? <Spacer height={bottom} columns={columns} /> : null}
    {continuous && accounts.length < total ? <AccountsLoadMoreSkeleton columns={columnDefs} /> : null}
  </>
}

function Spacer({ height, columns }: { height: number; columns: number }) {
  return <TableBody aria-hidden='true'><TableRow className='acct-virtual-spacer'>
    <TableCell colSpan={columns} style={{ height, padding: 0, border: 0 }} />
  </TableRow></TableBody>
}
