import * as React from 'react'
import {
  AlertDialog,
  AlertDialogBanner,
  AlertDialogBody,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
  Checkbox,
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  SegmentedControl,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  cn,
} from '@ui'
import { t } from '../i18n'

export type ManagedModelEntry = {
  id: string
  aliases: string[]
}

export type CustomFilterTab = 'all' | 'unadded' | 'stale' | 'added'

type CustomRow =
  | { kind: 'unadded'; id: string }
  | { kind: 'stale'; id: string; local: ManagedModelEntry }
  | { kind: 'added'; id: string }

const TABLE_ID = 'fm-table-custom'
const TABLE_COL_ID = 'fetch-models-custom'

function norm(id: string): string {
  return id.trim().toLowerCase()
}

function SearchGlyph() {
  return (
    <svg
      width='14'
      height='14'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <circle cx='10.5' cy='10.5' r='6.5' />
      <path d='m16 16 4 4' />
    </svg>
  )
}

function RefreshGlyph({ spinning = false }: { spinning?: boolean }) {
  return (
    <svg
      width='13'
      height='13'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={spinning ? 'animate-spin' : undefined}
    >
      <path d='M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8' />
      <path d='M3 3v5h5' />
      <path d='M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16' />
      <path d='M16 16h5v5' />
    </svg>
  )
}

export function TrashGlyph() {
  return (
    <svg
      width='13'
      height='13'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.9'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M3 6h18' />
      <path d='M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2' />
      <path d='M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6' />
      <path d='M10 11v6M14 11v6' />
    </svg>
  )
}

type PanelProps = {
  status: 'idle' | 'loading' | 'error' | 'ready'
  fetched: boolean
  loading: boolean
  busy: boolean
  keyword: string
  upstream: string[]
  managedModels: ManagedModelEntry[]
  staleModels: ManagedModelEntry[]
  picked: ReadonlySet<string>
  onKeywordChange: (value: string) => void
  onSelectAllUnadded: () => void
  onClearPicked: () => void
  onFetch: () => void
  onPick: (id: string, checked: boolean) => void
  onRequestClean: (targets: ManagedModelEntry[]) => void
}

export function ModelsFetchCustomPanel({
  status,
  fetched,
  loading,
  busy,
  keyword,
  upstream,
  managedModels,
  staleModels,
  picked,
  onKeywordChange,
  onSelectAllUnadded,
  onClearPicked,
  onFetch,
  onPick,
  onRequestClean,
}: PanelProps) {
  const [filterTab, setFilterTab] = React.useState<CustomFilterTab>('all')

  const managedSet = React.useMemo(
    () => new Set(managedModels.map(item => norm(item.id))),
    [managedModels],
  )
  const unaddedIds = React.useMemo(
    () => (fetched ? upstream.filter(id => !managedSet.has(norm(id))) : []),
    [fetched, upstream, managedSet],
  )
  const addedIds = React.useMemo(
    () => (fetched ? upstream.filter(id => managedSet.has(norm(id))) : []),
    [fetched, upstream, managedSet],
  )

  React.useEffect(() => {
    if (!fetched) setFilterTab('all')
  }, [fetched])

  React.useEffect(() => {
    if (filterTab === 'stale' && staleModels.length === 0) setFilterTab('all')
  }, [filterTab, staleModels.length])

  const allUnaddedPicked = unaddedIds.length > 0 && unaddedIds.every(id => picked.has(id))
  const needle = keyword.trim().toLowerCase()

  // 行序：未添加 → 已失效 → 已添加，需操作的模型始终置顶
  const orderedRows = React.useMemo<CustomRow[]>(() => {
    if (!fetched) return []
    return [
      ...unaddedIds.map(id => ({ kind: 'unadded' as const, id })),
      ...staleModels.map(local => ({ kind: 'stale' as const, id: local.id, local })),
      ...addedIds.map(id => ({ kind: 'added' as const, id })),
    ]
  }, [fetched, unaddedIds, staleModels, addedIds])

  const filteredRows = React.useMemo(() => {
    return orderedRows.filter(row => {
      if (filterTab !== 'all' && row.kind !== filterTab) return false
      if (!needle) return true
      return row.id.toLowerCase().includes(needle)
    })
  }, [orderedRows, filterTab, needle])

  const showOpCol = fetched && staleModels.length > 0
  const isEmptyState = status === 'loading' || !fetched || upstream.length === 0 || filteredRows.length === 0

  React.useEffect(() => {
    const bridge = window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }
    bridge.wbTableColumns?.repaint?.(TABLE_COL_ID)
  }, [showOpCol, isEmptyState])

  function handleRowClick(event: React.MouseEvent<HTMLTableRowElement>, id: string) {
    if (busy) return
    const target = event.target as Element | null
    if (target?.closest('[data-slot="checkbox"], input[type="checkbox"], button')) return
    const selection = window.getSelection()
    if (selection && !selection.isCollapsed && event.currentTarget.contains(selection.anchorNode)) return
    onPick(id, !picked.has(id))
  }

  const colgroup = (
    <colgroup>
      <col data-col='pick' className='w-[42px]' />
      <col data-col='model' />
      <col data-col='state' className='w-[92px]' />
      {showOpCol ? <col data-col='op' className='w-[78px]' /> : null}
    </colgroup>
  )

  const header = (
    <TableHeader>
      <TableRow>
        <TableHead data-col='pick' />
        <TableHead data-col='model'>{t('模型 ID')}</TableHead>
        <TableHead data-col='state'>{t('状态')}</TableHead>
        {showOpCol ? <TableHead data-col='op' className='text-right'>{t('操作')}</TableHead> : null}
      </TableRow>
    </TableHeader>
  )

  const emptyMessage = status === 'loading'
    ? t('正在获取上游模型清单…')
    : !fetched
      ? t('点击右上角「获取模型」从上游拉取模型清单')
      : upstream.length === 0
        ? t('上游未返回任何模型，暂未标记本地模型失效')
        : needle
          ? t('没有匹配「{keyword}」的模型', { keyword: needle })
          : t('当前分组下没有模型')

  return (
    <>
      {/* 第 1 行：搜索框 + 固定单行操作按钮（获取前后不折行、不跳位） */}
      <div className='flex shrink-0 flex-wrap items-center gap-2 sm:flex-nowrap'>
        <InputGroup className='min-w-[140px] flex-1'>
          <InputGroupInput
            type='search'
            placeholder={t('搜索模型 ID…')}
            autoComplete='off'
            value={keyword}
            onChange={event => onKeywordChange(event.currentTarget.value)}
          />
          <InputGroupAddon aria-hidden='true'><SearchGlyph /></InputGroupAddon>
          {keyword ? (
            <InputGroupAddon align='inline-end'>
              <InputGroupButton
                size='icon-xs'
                aria-label={t('清空搜索')}
                onClick={() => onKeywordChange('')}
              >
                ×
              </InputGroupButton>
            </InputGroupAddon>
          ) : null}
        </InputGroup>

        <div className='flex shrink-0 items-center gap-1.5'>
          <Button
            variant='outline'
            size='sm'
            disabled={!fetched || busy || unaddedIds.length === 0 || allUnaddedPicked}
            onClick={onSelectAllUnadded}
          >
            {t('全选未添加')}
          </Button>
          <Button
            variant='outline'
            size='sm'
            disabled={!fetched || busy || picked.size === 0}
            onClick={onClearPicked}
          >
            {t('清空选择')}
          </Button>
          <Button
            variant={fetched ? 'outline' : 'default'}
            size='sm'
            title={t('从该提供商上游获取模型清单')}
            disabled={busy}
            onClick={onFetch}
          >
            <RefreshGlyph spinning={loading} />
            {loading ? t('获取中…') : fetched ? t('重新获取') : t('获取模型')}
          </Button>
        </div>
      </div>

      {/* 第 2 行：状态筛选与数量汇总（固定高度，不挤占顶部按钮） */}
      <div className='flex h-[30px] shrink-0 flex-nowrap items-center justify-between gap-2'>
        {status === 'loading' ? (
          <span className='text-xs text-muted-foreground'>{t('正在从上游拉取模型清单…')}</span>
        ) : !fetched ? (
          <span className='text-xs text-muted-foreground'>
            {t('尚未获取 · 本地清单已有 {n} 个模型', { n: managedModels.length })}
          </span>
        ) : (
          <>
            <SegmentedControl<CustomFilterTab>
              aria-label={t('按模型状态筛选')}
              value={filterTab}
              onValueChange={setFilterTab}
              className='shrink-0'
              options={[
                { value: 'all', label: `${t('全部')} (${orderedRows.length})` },
                { value: 'unadded', label: `${t('未添加')} (${unaddedIds.length})` },
                ...(staleModels.length > 0
                  ? [{
                      value: 'stale' as const,
                      label: (
                        <span className='inline-flex items-center gap-1.5'>
                          <span className='size-1.5 rounded-full bg-destructive' aria-hidden='true' />
                          <span>{`${t('已失效')} (${staleModels.length})`}</span>
                        </span>
                      ),
                    }]
                  : []),
                { value: 'added', label: `${t('已添加')} (${addedIds.length})` },
              ]}
            />
            <span className='shrink-0 text-[11.5px] tabular-nums text-muted-foreground'>
              {unaddedIds.length > 0
                ? t('已选 {picked} / {total}', { picked: picked.size, total: unaddedIds.length })
                : t('上游共 {n} 个', { n: upstream.length })}
            </span>
          </>
        )}
      </div>

      {/* 模型清单表（撑满弹窗剩余高度，仅在表体内部滚动） */}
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
              {filteredRows.map(row => {
                if (row.kind === 'unadded') {
                  return (
                    <TableRow
                      key={`unadded:${row.id}`}
                      className='cursor-pointer'
                      onClick={event => handleRowClick(event, row.id)}
                    >
                      <TableCell>
                        <Checkbox
                          checked={picked.has(row.id)}
                          disabled={busy}
                          aria-label={row.id}
                          onCheckedChange={next => onPick(row.id, Boolean(next))}
                        />
                      </TableCell>
                      <TableCell>
                        <div className='truncate font-mono text-[12px] font-semibold' title={row.id}>
                          {row.id}
                        </div>
                      </TableCell>
                      <TableCell>
                        <Badge variant='outline' title={t('勾上它，导入后即进入这家的清单')}>
                          {t('未添加')}
                        </Badge>
                      </TableCell>
                      {showOpCol ? <TableCell /> : null}
                    </TableRow>
                  )
                }

                if (row.kind === 'stale') {
                  return (
                    <TableRow
                      key={`stale:${row.id}`}
                      className={cn(
                        '[&>td]:bg-destructive-soft/45',
                        'hover:[&>td]:bg-destructive-soft/75',
                      )}
                    >
                      <TableCell>
                        <span
                          className='inline-flex w-4 justify-center text-xs text-muted-foreground'
                          title={t('该模型已从上游下架，不可导入')}
                        >
                          —
                        </span>
                      </TableCell>
                      <TableCell>
                        <div className='flex min-w-0 items-center gap-2'>
                          <span
                            className='truncate font-mono text-[12px] font-semibold text-foreground/85'
                            title={row.id}
                          >
                            {row.id}
                          </span>
                          {row.local.aliases.length > 0 ? (
                            <span className='shrink-0 text-[11px] text-muted-foreground'>
                              {t('含 {n} 条映射', { n: row.local.aliases.length })}
                            </span>
                          ) : null}
                        </div>
                      </TableCell>
                      <TableCell>
                        <Badge
                          variant='destructive'
                          title={t('本地清单中存在，但上游列表已不再返回，可能已下架或更名')}
                        >
                          {t('已失效')}
                        </Badge>
                      </TableCell>
                      {showOpCol ? (
                        <TableCell className='text-right'>
                          <Button
                            variant='destructive'
                            size='xs'
                            disabled={busy}
                            onClick={() => onRequestClean([row.local])}
                          >
                            {t('移除')}
                          </Button>
                        </TableCell>
                      ) : null}
                    </TableRow>
                  )
                }

                return (
                  <TableRow key={`added:${row.id}`} className='opacity-55'>
                    <TableCell>
                      <Checkbox checked={false} disabled aria-label={row.id} />
                    </TableCell>
                    <TableCell>
                      <div className='truncate font-mono text-[12px] font-semibold' title={row.id}>
                        {row.id}
                      </div>
                    </TableCell>
                    <TableCell>
                      <Badge variant='brand' title={t('这个模型已经在这家的清单里，不重复导入')}>
                        {t('已添加')}
                      </Badge>
                    </TableCell>
                    {showOpCol ? <TableCell /> : null}
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        )}
      </div>
    </>
  )
}

type CleanDialogProps = {
  providerName: string
  targets: ManagedModelEntry[]
  busy: boolean
  onCancel: () => void
  onConfirm: () => void
}

export function ModelsFetchCleanDialog({
  providerName,
  targets,
  busy,
  onCancel,
  onConfirm,
}: CleanDialogProps) {
  const totalAffectedMappings = React.useMemo(
    () => targets.reduce((sum, item) => sum + item.aliases.length, 0),
    [targets],
  )

  return (
    <AlertDialog
      open={targets.length > 0}
      onOpenChange={next => {
        if (!next && !busy) onCancel()
      }}
    >
      <AlertDialogContent overlayForceRender className='w-[min(460px,calc(100vw-48px))]'>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {targets.length === 1
              ? t('移除失效模型')
              : t('清理 {n} 个失效模型', { n: targets.length })}
          </AlertDialogTitle>
        </AlertDialogHeader>
        <AlertDialogBody>
          <AlertDialogBanner tone='danger'>
            {totalAffectedMappings > 0
              ? t('以下模型已不在上游返回清单中，确认后将从「{name}」的本地清单移除，并同步删除指向它们的 {mappings} 条自定义映射。此操作不会影响其他提供商。', {
                  name: providerName,
                  mappings: totalAffectedMappings,
                })
              : t('以下模型已不在上游返回清单中，确认后将从「{name}」的本地清单移除。此操作不会影响其他提供商。', {
                  name: providerName,
                })}
          </AlertDialogBanner>
          <div className='flex max-h-[180px] flex-col gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface-inset px-2.5 py-2'>
            {targets.map(item => (
              <div key={item.id} className='flex items-center justify-between gap-2 text-xs'>
                <span className='truncate font-mono font-semibold text-foreground' title={item.id}>
                  {item.id}
                </span>
                {item.aliases.length > 0 ? (
                  <Badge variant='outline' shape='tag'>
                    {t('关联映射：{aliases}', { aliases: item.aliases.join('、') })}
                  </Badge>
                ) : (
                  <span className='shrink-0 text-[11px] text-muted-foreground'>{t('无关联映射')}</span>
                )}
              </div>
            ))}
          </div>
        </AlertDialogBody>
        <AlertDialogFooter>
          <Button variant='outline' disabled={busy} onClick={onCancel}>{t('取消')}</Button>
          <Button variant='destructive' disabled={busy} onClick={onConfirm}>
            {busy
              ? t('清理中…')
              : targets.length === 1
                ? t('确认移除')
                : t('确认清理 ({n})', { n: targets.length })}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
