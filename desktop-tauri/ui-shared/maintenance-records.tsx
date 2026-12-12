import * as React from 'react'
import {
  Button, Card, Empty, Input, Pager, Select, SelectContent, SelectItem,
  SelectTrigger, SelectValue, Spinner, Table, TableBody, TableCell, TableHead, TableHeader, TableRow,
} from '@ui'
import { t } from '../ui-kit/src/i18n'
import { MaintenanceDetailDialog } from './maintenance-details'
import { RunCounts, RunStatus, RowChevron } from './maintenance-shared'
import { duration, maintenanceLabel, sourceLabel, stamp } from './maintenance-format'
import type { MaintenanceDetail, MaintenanceQuery, MaintenanceRun } from './maintenance-types'

/**
 * 执行记录：工具条 + 可滚动表格 + 底栏翻页 + 逐项明细弹窗。
 */
export function MaintenanceRecords({ compact, loading, busy, runs, total, page, pages, query, search,
  onSearch, onQuery, onPage, openId, onToggle, detail, detailLoading, detailError, onReloadDetail,
  retentionDays, maxRecords, onRetry, onAccount }: {
  compact: boolean
  loading: boolean
  busy: boolean
  runs: MaintenanceRun[]
  total: number
  page: number
  pages: number
  query: MaintenanceQuery
  search: string
  onSearch(value: string): void
  onQuery(patch: Partial<MaintenanceQuery>): void
  onPage(delta: number): void
  openId: string
  onToggle(id: string): void
  detail?: MaintenanceDetail
  detailLoading: boolean
  detailError: string
  onReloadDetail(): void
  retentionDays: number
  maxRecords: number
  onRetry(runId: string, itemId?: string): void
  onAccount?(accountId: string): void
}) {
  const resultOptions = [{ value: '', label: t('全部结果') }, { value: 'failed', label: t('有失败项') }, { value: 'success', label: t('无失败项') }]
  const sourceOptions = [{ value: '', label: t('全部触发方式') }, { value: 'automatic', label: t('自动触发') }, { value: 'manual', label: t('手动触发') }]
  const filtered = Boolean(query.taskId || query.source || query.status || query.keyword)

  return <Card className='maintenance-records'>
    <div className='maintenance-toolbar'>
      <span className='maintenance-toolbar-title'>
        {t('执行记录')}
        <span className='maintenance-toolbar-scope'>
          · {query.taskId ? maintenanceLabel(query.taskId) : t('全部维护项')}
        </span>
      </span>
      <Select value={query.status} onValueChange={value => onQuery({ status: (value ?? '') as MaintenanceQuery['status'] })}>
        <SelectTrigger aria-label={t('执行结果')} className='min-w-[124px]'>
          <SelectValue>{resultOptions.find(option => option.value === query.status)?.label}</SelectValue>
        </SelectTrigger>
        <SelectContent>{resultOptions.map(option => <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>)}</SelectContent>
      </Select>
      <Select value={query.source} onValueChange={value => onQuery({ source: (value ?? '') as MaintenanceQuery['source'] })}>
        <SelectTrigger aria-label={t('触发方式')} className='min-w-[132px]'>
          <SelectValue>{sourceOptions.find(option => option.value === query.source)?.label}</SelectValue>
        </SelectTrigger>
        <SelectContent>{sourceOptions.map(option => <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>)}</SelectContent>
      </Select>
      <Input
        value={search}
        aria-label={t('搜索账号、提供商或插件')}
        placeholder={t('搜索账号、提供商或插件')}
        className='maintenance-push maintenance-search'
        onChange={event => onSearch(event.target.value)}
      />
    </div>

    {compact
      ? <div className='maintenance-history-cards'>
        {runs.map(run => <div className='maintenance-run-card' key={run.id}>
          <div className='maintenance-run-card-heading'>
            <strong>{maintenanceLabel(run.taskId)}</strong>
            <RunStatus status={run.status} />
          </div>
          <p className='maintenance-muted'>{stamp(run.startedAt)} · {sourceLabel(run.source)} · {duration(run.durationMs)}</p>
          <RunCounts run={run} />
          <Button size='sm' variant='link' className='hover:no-underline' onClick={() => onToggle(run.id)}>{t('查看明细')}</Button>
        </div>)}
        {!runs.length ? <Empty>{filtered ? t('没有符合筛选条件的维护记录') : t('暂无维护记录，首次执行后会自动保存')}</Empty> : null}
      </div>
      : <Table id='maintenance-history-table' containerClassName='maintenance-scroll min-h-0 flex-1' className='maintenance-history-table table-fixed'>
        <colgroup>
          <col data-col='time' className='w-[17%]' />
          <col data-col='task' className='w-[15%]' />
          <col data-col='source' className='w-[11%]' />
          <col data-col='status' className='w-[11%]' />
          <col data-col='summary' className='w-[25%]' />
          <col data-col='duration' className='w-[10%]' />
          <col data-col='action' className='w-[11%]' />
        </colgroup>
        <TableHeader><TableRow>
          <TableHead data-col='time'>{t('执行时间')}</TableHead>
          <TableHead data-col='task'>{t('维护类型')}</TableHead>
          <TableHead data-col='source'>{t('触发方式')}</TableHead>
          <TableHead data-col='status'>{t('结果')}</TableHead>
          <TableHead data-col='summary'>{t('执行汇总')}</TableHead>
          <TableHead data-col='duration'>{t('耗时')}</TableHead>
          <TableHead data-col='action'>{t('操作')}</TableHead>
        </TableRow></TableHeader>
        <TableBody>
          {runs.map(run => <TableRow key={run.id}>
            <TableCell className='text-center'><span className='maintenance-num'>{stamp(run.startedAt)}</span></TableCell>
            <TableCell className='text-center'>
              {maintenanceLabel(run.taskId)}
              {run.retryOf ? <span className='maintenance-retry-label'>{t('失败重试')}</span> : null}
            </TableCell>
            <TableCell className='text-center'>{sourceLabel(run.source)}</TableCell>
            <TableCell className='text-center'><RunStatus status={run.status} /></TableCell>
            <TableCell className='text-center'><RunCounts run={run} /></TableCell>
            <TableCell className='text-center'><span className='maintenance-num'>{duration(run.durationMs)}</span></TableCell>
            <TableCell className='text-center'>
              <Button size='sm' variant='link' className='hover:no-underline' onClick={() => onToggle(run.id)}>
                {t('查看明细')}
                <RowChevron />
              </Button>
            </TableCell>
          </TableRow>)}
          {!runs.length ? <TableRow><TableCell colSpan={7}>
            <Empty>{filtered ? t('没有符合筛选条件的维护记录') : t('暂无维护记录，首次执行后会自动保存')}</Empty>
          </TableCell></TableRow> : null}
        </TableBody>
      </Table>}

    <div className='maintenance-foot'>
      <span className='maintenance-num'>{t('共 {n} 次执行', { n: total })}</span>
      <span className='maintenance-foot-note'>{t('维护记录保留 {days} 天，最多 {count} 次；仅保存结果，不保存密钥或令牌。', { days: retentionDays, count: maxRecords })}</span>
      {loading ? <Spinner className='maintenance-foot-spinner' /> : null}
      <Pager className='maintenance-push' page={page} pageCount={pages} disabled={loading} onPageChange={next => onPage(next - page)} />
    </div>

    {openId ? <MaintenanceDetailDialog
      key={openId}
      detail={detail}
      loading={detailLoading}
      error={detailError}
      busy={busy}
      onReload={onReloadDetail}
      onClose={() => onToggle(openId)}
      onRetry={onRetry}
      onAccount={onAccount}
    /> : null}
  </Card>
}
