import * as React from 'react'
import {
  Badge, Button, Table, TableBody, TableCell, TableHead, TableHeader, TableRow,
  type BadgeProps,
} from '@ui'
import { t } from '../i18n'

export type RefreshItem = {
  provider?: string; providerLabel?: string; status?: string; count?: unknown
  refreshedAt?: unknown; fixed?: boolean; message?: string; accountId?: string
}

export type Row = { provider: string; label: string; item?: RefreshItem }

type Props = {
  status: 'idle' | 'loading' | 'error' | 'ready'
  rows: Row[]
  keyword: string
  busy: boolean
  busyRow: string
  onFetchRow: (row: Row) => void
  onManageRow?: (row: Row) => void
  modelCountOf?: (provider: string) => { total: number; enabled: number }
  sourceCell: (provider: string, reported?: unknown) => React.ReactNode
  refreshedAt: (provider: string) => number
  formatTime: (value: number) => string
}

// 列宽层按表 id / data-col 定位，卸载失败态后重新挂载时必须恢复列宽与拖动把手。
const TABLE_ID = 'fm-table-intl'
const TABLE_COL_ID = 'fetch-models'
const COLS_INTL = ['provider', 'source', 'state', 'count', 'note', 'updated', 'op']
const WIDTH_INTL: Record<string, string> = {
  provider: 'w-[13%]', source: 'w-[21%]', state: 'w-[9%]',
  count: 'w-[6%]', note: 'w-[20%]', updated: 'w-[16%]', op: 'w-[15%]',
}
const HEAD_LABEL: Record<string, string> = {
  provider: t('提供商'), source: t('模型来源'), state: t('状态'), count: t('模型数'),
  note: t('说明'), updated: t('更新日期'), op: t('操作'),
}
const KIND: Record<string, { variant: NonNullable<BadgeProps['variant']>; label: string }> = {
  refreshed: { variant: 'brand', label: t('已刷新') },
  failed: { variant: 'destructive', label: t('失败') },
  skipped: { variant: 'outline', label: t('跳过') },
}

function rateCell(text: string) {
  return <span className='font-mono text-[11.5px] tabular-nums text-muted-foreground'>{text}</span>
}

function nameCell(text: string) {
  return <div className='truncate font-mono text-[12px] font-semibold'>{t(text)}</div>
}

export function ModelsFetchTable({
  status, rows, keyword, busy, busyRow,
  onFetchRow, onManageRow, modelCountOf, sourceCell, refreshedAt, formatTime,
}: Props) {
  const isEmptyState = status === 'loading' || !rows.length

  React.useEffect(() => {
    const bridge = window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }
    bridge.wbTableColumns?.repaint?.(TABLE_COL_ID)
  }, [isEmptyState])

  function rowCountCell(provider: string, reportedCount?: number) {
    const stats = modelCountOf?.(provider)
    if (stats && stats.total > 0) {
      return (
        <span
          className='font-mono text-[11.5px] tabular-nums text-muted-foreground'
          title={t('已启用 {enabled} / 共 {total} 个模型', { enabled: stats.enabled, total: stats.total })}
        >
          {stats.enabled}/{stats.total}
        </span>
      )
    }
    return rateCell(reportedCount ? t('{n} 个', { n: reportedCount }) : '—')
  }

  function rowFetchButton(row: Row) {
    const fetching = busy && busyRow === row.provider
    const stats = modelCountOf?.(row.provider)
    const canManage = Boolean(onManageRow && stats && stats.total > 0)
    if (!canManage) {
      return (
        <Button variant='outline' size='sm' className='w-full' disabled={busy}
          title={t('只刷新这一家的模型清单')} onClick={() => onFetchRow(row)}>
          {fetching ? t('获取中…') : row.item ? t('重新获取') : t('获取')}
        </Button>
      )
    }
    return (
      <div className='flex items-center gap-1'>
        <Button variant='outline' size='sm' className='min-w-0 flex-1 px-2' disabled={busy}
          title={t('只刷新这一家的模型清单')} onClick={() => onFetchRow(row)}>
          {fetching ? t('获取中…') : row.item ? t('重刷') : t('获取')}
        </Button>
        <Button variant='secondary' size='sm' className='shrink-0 px-2' disabled={busy}
          title={t('选择要启用的模型')} onClick={() => onManageRow?.(row)}>
          {t('选模型')}
        </Button>
      </div>
    )
  }

  const colgroup = (
    <colgroup>
      {COLS_INTL.map(key => (
        <col key={key} data-col={key} className={WIDTH_INTL[key]} />
      ))}
    </colgroup>
  )

  const header = (
    <TableHeader>
      <TableRow>
        {COLS_INTL.map(key => (
          <TableHead key={key} data-col={key}
            className={key === 'op' ? 'sticky right-0 top-0 z-[5] bg-[var(--ui-table-head-bg)] shadow-[-1px_0_0_var(--hairline)]' : undefined}>
            {HEAD_LABEL[key]}
          </TableHead>
        ))}
      </TableRow>
    </TableHeader>
  )

  const emptyMessage = status === 'loading'
    ? t('正在获取…')
    : keyword.trim()
      ? t('没有匹配的提供商')
      : t('当前筛选条件下没有提供商')

  return (
    <div className='flex min-h-0 flex-1 flex-col overflow-hidden rounded-md border border-hairline bg-surface'>
      {isEmptyState ? (
        <>
          <Table id={TABLE_ID} className='table-fixed' containerClassName='shrink-0 overflow-hidden'>
            {colgroup}
            {header}
          </Table>
          <div className='flex flex-1 items-center justify-center px-4 py-6 text-center text-[12.5px] text-muted-foreground'>
            {emptyMessage}
          </div>
        </>
      ) : (
        <Table id={TABLE_ID} className='table-fixed' containerClassName='min-h-0 flex-1'>
          {colgroup}
          {header}
          <TableBody>
            {rows.map(row => {
              const item = row.item
              if (!item) {
                const ts = refreshedAt(row.provider)
                const at = formatTime(ts)
                return (
                  <TableRow key={row.provider}>
                    <TableCell>{nameCell(row.label)}</TableCell>
                    <TableCell>{sourceCell(row.provider)}</TableCell>
                    <TableCell>
                      {ts > 0 ? (
                        <Badge variant='outline'>{t('已获取')}</Badge>
                      ) : (
                        <Badge variant='warning'>{t('未获取')}</Badge>
                      )}
                    </TableCell>
                    <TableCell>{rowCountCell(row.provider)}</TableCell>
                    <TableCell>{rateCell('—')}</TableCell>
                    <TableCell>{rateCell(at || '—')}</TableCell>
                    <TableCell className='sticky right-0 z-[1] bg-surface shadow-[-1px_0_0_var(--hairline)]'>{rowFetchButton(row)}</TableCell>
                  </TableRow>
                )
              }
              const kind = KIND[String(item.status)]
                ?? { variant: 'outline' as const, label: String(item.status || t('未知')) }
              const count = Number(item.count)
              const note = item.status === 'refreshed'
                ? t('远程目录已更新，「来源」列会显示为「远程」')
                : item.message || (item.fixed ? t('这家用固定模型清单，无可刷新') : t('本次没有取到新内容'))
              const at = formatTime(Number(item.refreshedAt) || 0)
              return (
                <TableRow key={row.provider}>
                  <TableCell>{nameCell(row.label)}</TableCell>
                  <TableCell>{sourceCell(row.provider, item.accountId)}</TableCell>
                  <TableCell><Badge variant={kind.variant}>{kind.label}</Badge></TableCell>
                  <TableCell>{rowCountCell(row.provider, count)}</TableCell>
                  <TableCell>
                    <span className='text-[11.5px] leading-[1.5] text-muted-foreground [overflow-wrap:anywhere]'>{t(note)}</span>
                  </TableCell>
                  <TableCell>{rateCell(at || '—')}</TableCell>
                  <TableCell className='sticky right-0 z-[1] bg-surface shadow-[-1px_0_0_var(--hairline)]'>{rowFetchButton(row)}</TableCell>
                </TableRow>
              )
            })}
          </TableBody>
        </Table>
      )}
    </div>
  )
}
