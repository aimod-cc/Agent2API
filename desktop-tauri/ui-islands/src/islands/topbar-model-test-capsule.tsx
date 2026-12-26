import * as React from 'react'
import {
  Badge,
  Button,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Progress,
  ProgressIndicator,
  ProgressTrack,
  Spinner,
  cn,
} from '@ui'
import { t } from '../i18n'
import {
  clearCompletedMinimizedTasks,
  computeTaskProgress,
  focusModelTestTask,
  removeModelTestTask,
  requestAbortModelTestTask,
  useModelTestTasksSnapshot,
  type ModelTestTask,
} from './model-test-tasks-store'
import '../styles/topbar-model-test-capsule.css'

function CheckIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2.2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M3.2 8.4 6.5 11.6 12.8 4.8' />
    </svg>
  )
}

function WarnIcon({ size = 12 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0'>
      <path d='M8 2.4 14 13H2L8 2.4Z' />
      <path d='M8 6.4v3.2' />
      <circle cx='8' cy='11.3' r='.6' fill='currentColor' stroke='none' />
    </svg>
  )
}

function ChevronDownIcon() {
  return (
    <svg width='10' height='10' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true' className='shrink-0 opacity-75'>
      <path d='m4 6 4 4 4-4' />
    </svg>
  )
}

function StopIcon() {
  return (
    <svg width='10' height='10' viewBox='0 0 16 16' fill='currentColor' aria-hidden='true' className='shrink-0'>
      <rect x='3.5' y='3.5' width='9' height='9' rx='2' />
    </svg>
  )
}

function CloseIcon() {
  return (
    <svg width='11' height='11' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' aria-hidden='true' className='shrink-0'>
      <path d='M4 4l8 8M12 4l-8 8' />
    </svg>
  )
}

function useLiveClock(active: boolean): number {
  const [now, setNow] = React.useState(() => Date.now())
  React.useEffect(() => {
    if (!active) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [active])
  return now
}

function formatElapsed(startedAt: number, endAt: number): string {
  const secs = Math.max(1, Math.round((endAt - startedAt) / 1000))
  if (secs < 60) return `${secs}s`
  const mins = Math.floor(secs / 60)
  const rem = secs % 60
  return `${mins}m${rem < 10 ? '0' : ''}${rem}s`
}

function taskModeTag(task: ModelTestTask): string {
  if (task.kind === 'batch') {
    return task.mode === 'fingerprint' ? t('批量指纹') : t('批量测试')
  }
  return task.mode === 'fingerprint' ? t('指纹') : t('连通性')
}

function taskDisplayName(task: ModelTestTask): string {
  if (task.kind === 'single') return task.modelId
  return task.mode === 'fingerprint'
    ? t('批量指纹（{n} 个模型）', { n: task.params.models.length })
    : t('批量测试（{n} 个模型）', { n: task.params.models.length })
}

function singleCapsuleLabel(task: ModelTestTask): string {
  const progress = computeTaskProgress(task)
  if (task.status === 'running') {
    if (task.kind === 'batch') {
      return task.mode === 'fingerprint'
        ? t('批量指纹 {done}/{total}', { done: progress.done, total: progress.total })
        : t('批量测试 {done}/{total}', { done: progress.done, total: progress.total })
    }
    if (task.mode === 'fingerprint') {
      if (progress.unit === 'round') {
        return t('指纹 {done}/{total}轮', { done: progress.done, total: progress.total })
      }
      return t('指纹检测 {done}/{total}', { done: progress.done, total: progress.total })
    }
    return progress.total > 1
      ? t('模型测试 {done}/{total}', { done: progress.done, total: progress.total })
      : t('模型测试中')
  }

  if (task.kind === 'batch') {
    return task.outcome === 'fail'
      ? t('批量测试失败')
      : task.outcome === 'warn'
        ? t('批量测试有异常')
        : task.mode === 'fingerprint'
          ? t('批量指纹完成')
          : t('批量测试完成')
  }
  if (task.mode === 'fingerprint') {
    return task.outcome === 'fail'
      ? t('指纹检测失败')
      : task.outcome === 'warn'
        ? t('指纹有异常')
        : t('指纹检测完成')
  }
  return task.outcome === 'fail'
    ? t('模型测试失败')
    : task.outcome === 'warn'
      ? t('测试部分失败')
      : t('模型测试完成')
}

function taskStateClass(tasks: readonly ModelTestTask[]): string {
  if (tasks.some(item => item.status === 'running')) return 'is-running'
  if (tasks.some(item => item.outcome === 'fail')) return 'is-done-fail'
  if (tasks.some(item => item.outcome === 'warn')) return 'is-done-warn'
  return 'is-done-ok'
}

export function TopbarModelTestCapsule() {
  const { tasks } = useModelTestTasksSnapshot()
  const backgroundTasks = React.useMemo(
    () => tasks.filter(item => item.minimized),
    [tasks],
  )
  const [popoverOpen, setPopoverOpen] = React.useState(false)
  const wrapRef = React.useRef<HTMLDivElement | null>(null)

  const hasRunning = backgroundTasks.some(item => item.status === 'running')
  const now = useLiveClock(hasRunning && (popoverOpen || backgroundTasks.length === 1))

  React.useEffect(() => {
    if (backgroundTasks.length < 2 && popoverOpen) {
      setPopoverOpen(false)
    }
  }, [backgroundTasks.length, popoverOpen])

  if (!backgroundTasks.length) return null

  const stateClass = taskStateClass(backgroundTasks)

  // 单个后台任务：主区点击一步直达还原弹窗，右侧支持快捷中止/关闭
  if (backgroundTasks.length === 1) {
    const only = backgroundTasks[0]
    const progress = computeTaskProgress(only)
    const running = only.status === 'running'
    const tooltip = running
      ? t('{name} · {progress}（点击展开查看进度）', {
        name: taskDisplayName(only),
        progress: progress.runningText,
      })
      : t('{name} · {summary}（点击查看结果）', {
        name: taskDisplayName(only),
        summary: only.outcomeSummary || t('已完成'),
      })

    return (
      <div
        ref={wrapRef}
        id='topbar-model-test-capsule'
        className={cn('mt-capsule-wrap', stateClass)}
        role='group'
        aria-label={t('后台模型测试状态')}
      >
        <button
          type='button'
          className='mt-capsule-main'
          title={tooltip}
          onClick={() => { focusModelTestTask(only.id) }}
        >
          {running ? (
            <Spinner className='size-3 shrink-0' />
          ) : only.outcome === 'fail' || only.outcome === 'warn' ? (
            <WarnIcon size={12} />
          ) : (
            <CheckIcon size={12} />
          )}
          <span className='truncate'>{singleCapsuleLabel(only)}</span>
        </button>

        {running ? (
          <button
            type='button'
            className='mt-capsule-action is-stop'
            title={t('中止测试')}
            aria-label={t('中止测试')}
            onClick={() => { requestAbortModelTestTask(only.id, { removeAfterAbort: true }) }}
          >
            <StopIcon />
          </button>
        ) : (
          <button
            type='button'
            className='mt-capsule-action is-dismiss'
            title={t('忽略此提醒')}
            aria-label={t('忽略此提醒')}
            onClick={() => { removeModelTestTask(only.id) }}
          >
            <CloseIcon />
          </button>
        )}

        {running ? (
          <span className='mt-capsule-track' aria-hidden='true'>
            <span className='mt-capsule-fill' style={{ width: `${progress.pct}%` }} />
          </span>
        ) : null}
      </div>
    )
  }

  // 多个后台任务：合并显示 + 下拉管理浮层
  const runningTasks = backgroundTasks.filter(item => item.status === 'running')
  const doneTasks = backgroundTasks.filter(item => item.status === 'done')
  const avgPct = runningTasks.length > 0
    ? Math.round(runningTasks.reduce((sum, item) => sum + computeTaskProgress(item).pct, 0) / runningTasks.length)
    : 100
  const sortedTasks = [...runningTasks, ...doneTasks]

  const multiLabel = runningTasks.length > 0
    ? (doneTasks.length > 0
      ? t('测试中 {running} · 已完成 {done}', { running: runningTasks.length, done: doneTasks.length })
      : t('后台测试 {n} 项', { n: runningTasks.length }))
    : t('测试完成 {n} 项', { n: doneTasks.length })

  return (
    <Popover open={popoverOpen} onOpenChange={setPopoverOpen}>
      <div
        ref={wrapRef}
        id='topbar-model-test-capsule'
        className={cn('mt-capsule-wrap', stateClass)}
        role='group'
        aria-label={t('后台模型测试状态')}
      >
        <PopoverTrigger
          render={
            <button
              type='button'
              className='mt-capsule-main'
              title={t('点击展开查看全部后台测试任务')}
            />
          }
        >
          {hasRunning ? (
            <Spinner className='size-3 shrink-0' />
          ) : stateClass === 'is-done-fail' || stateClass === 'is-done-warn' ? (
            <WarnIcon size={12} />
          ) : (
            <CheckIcon size={12} />
          )}
          <span className='truncate'>{multiLabel}</span>
          <ChevronDownIcon />
        </PopoverTrigger>

        {!hasRunning ? (
          <button
            type='button'
            className='mt-capsule-action is-dismiss'
            title={t('清空全部已完成提醒')}
            aria-label={t('清空全部已完成提醒')}
            onClick={() => {
              setPopoverOpen(false)
              clearCompletedMinimizedTasks()
            }}
          >
            <CloseIcon />
          </button>
        ) : null}

        {hasRunning ? (
          <span className='mt-capsule-track' aria-hidden='true'>
            <span className='mt-capsule-fill' style={{ width: `${avgPct}%` }} />
          </span>
        ) : null}
      </div>

      <PopoverContent anchor={wrapRef} align='end' sideOffset={6} className='mt-pop-panel'>
        <div className='mt-pop-head'>
          <div className='mt-pop-title'>
            {hasRunning ? <Spinner className='size-3.5 text-primary' /> : <CheckIcon size={13.5} />}
            <span>{t('后台测试任务')}</span>
          </div>
          <div className='flex items-center gap-1.5'>
            {runningTasks.length > 0 ? (
              <Badge variant='brand' shape='tag'>{t('运行中 {n}', { n: runningTasks.length })}</Badge>
            ) : null}
            {doneTasks.length > 0 ? (
              <Badge variant='outline' shape='tag'>{t('已完成 {n}', { n: doneTasks.length })}</Badge>
            ) : null}
          </div>
        </div>

        <div className='mt-pop-list'>
          {sortedTasks.map(task => {
            const progress = computeTaskProgress(task)
            const running = task.status === 'running'
            const elapsed = formatElapsed(task.startedAt, task.finishedAt ?? now)
            const badgeVariant = running
              ? 'brand'
              : task.outcome === 'fail'
                ? 'destructive'
                : task.outcome === 'warn'
                  ? 'warning'
                  : 'success'

            return (
              <div key={task.id} className='mt-pop-item'>
                <div className='mt-pop-item-top'>
                  <button
                    type='button'
                    className='mt-pop-item-open'
                    onClick={() => {
                      setPopoverOpen(false)
                      focusModelTestTask(task.id)
                    }}
                  >
                    {running ? (
                      <Spinner className='size-3 shrink-0 text-primary' />
                    ) : task.outcome === 'fail' || task.outcome === 'warn' ? (
                      <WarnIcon size={12.5} />
                    ) : (
                      <CheckIcon size={12.5} />
                    )}
                    <Badge variant={badgeVariant} shape='tag' className='shrink-0'>
                      {taskModeTag(task)}
                    </Badge>
                    <span className='mt-pop-item-name' title={taskDisplayName(task)}>
                      {taskDisplayName(task)}
                    </span>
                  </button>
                  <Button
                    type='button'
                    variant='ghost'
                    size='2xs'
                    onClick={() => {
                      setPopoverOpen(false)
                      focusModelTestTask(task.id)
                    }}
                  >
                    {t('查看')}
                  </Button>
                  {running ? (
                    <Button
                      type='button'
                      variant='ghost'
                      size='2xs'
                      className='text-destructive hover:text-destructive'
                      onClick={() => { requestAbortModelTestTask(task.id, { removeAfterAbort: true }) }}
                    >
                      {t('中止')}
                    </Button>
                  ) : (
                    <Button
                      type='button'
                      variant='ghost'
                      size='icon-xs'
                      aria-label={t('移除此记录')}
                      onClick={() => { removeModelTestTask(task.id) }}
                    >
                      <CloseIcon />
                    </Button>
                  )}
                </div>

                {running ? (
                  <Progress value={progress.pct} className='gap-0'>
                    <ProgressTrack className='h-[4px]'>
                      <ProgressIndicator />
                    </ProgressTrack>
                  </Progress>
                ) : null}

                <div className='mt-pop-item-meta'>
                  <span className='mt-pop-item-summary'>
                    {running
                      ? progress.runningText
                      : (task.outcomeSummary || t('已完成'))}
                  </span>
                  <span className='shrink-0 font-mono text-[11px] text-subtle'>
                    {running ? t('已等 {time}', { time: elapsed }) : t('用时 {time}', { time: elapsed })}
                  </span>
                </div>
              </div>
            )
          })}
        </div>

        <div className='mt-pop-foot'>
          <div className='flex items-center gap-1.5'>
            {doneTasks.length > 0 ? (
              <Button
                type='button'
                variant='ghost'
                size='xs'
                onClick={() => { clearCompletedMinimizedTasks() }}
              >
                {t('清空已完成')}
              </Button>
            ) : null}
          </div>
          <div className='flex items-center gap-1.5'>
            {runningTasks.length > 0 ? (
              <Button
                type='button'
                variant='destructive'
                size='xs'
                onClick={() => {
                  for (const item of runningTasks) {
                    requestAbortModelTestTask(item.id, { removeAfterAbort: true, quiet: true })
                  }
                }}
              >
                {t('全部中止')}
              </Button>
            ) : null}
            <Button
              type='button'
              variant='outline'
              size='xs'
              onClick={() => setPopoverOpen(false)}
            >
              {t('收起')}
            </Button>
          </div>
        </div>
      </PopoverContent>
    </Popover>
  )
}
