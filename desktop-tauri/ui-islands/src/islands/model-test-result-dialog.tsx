import * as React from 'react'
import {
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@ui'
import { t } from '../i18n'
import { toast } from './models-panel-state'
import { ModelTestResult, modelTestOk as isOk } from './model-test-result'
import { ModelFingerprintResult } from './model-fingerprint-result'
import {
  focusModelTestTask,
  minimizeModelTestTask,
  removeModelTestTask,
  type SingleModelTestTask,
} from './model-test-tasks-store'
import {
  abortModelTestTask,
  rerunSingleModelTest,
  supplementSingleFingerprintAccount,
} from './model-test-runner'

function MinimizeIcon() {
  return (
    <svg width='12' height='12' viewBox='0 0 16 16' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' aria-hidden='true'>
      <path d='M3 11.5h10' />
    </svg>
  )
}

function NoteBlock({ children }: { children: React.ReactNode }) {
  return (
    <p className='flex gap-2 rounded-md border border-border bg-surface-2 px-3 py-2.5 text-xs leading-[1.65] text-subtle'>
      <span
        aria-hidden='true'
        className='mt-px size-4 flex-none rounded-full border border-border-strong text-center text-[10px] leading-[14px]'
      >
        i
      </span>
      <span>{children}</span>
    </p>
  )
}

function useClock(active: boolean): number {
  const [now, setNow] = React.useState(() => Date.now())
  React.useEffect(() => {
    if (!active) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 400)
    return () => window.clearInterval(timer)
  }, [active])
  return now
}

export function ModelTestResultDialog({
  task,
  onEditParams,
}: {
  task: SingleModelTestTask
  onEditParams: (task: SingleModelTestTask) => void
}) {
  const [folds, setFolds] = React.useState<ReadonlySet<string>>(() => new Set())
  const running = task.status === 'running'
  const now = useClock(running)
  const isFingerprint = task.mode === 'fingerprint'

  // 当有账号指纹有效轮次不足总轮次时自动展开诊断明细
  React.useEffect(() => {
    if (!isFingerprint) return
    const autoKeys: string[] = []
    for (const slot of task.fpSlots) {
      if (slot.analysis && slot.analysis.used_outputs < slot.analysis.total_outputs) {
        autoKeys.push(`fp-${slot.accountId}`)
      }
    }
    if (!autoKeys.length) return
    setFolds(prev => {
      if (autoKeys.every(k => prev.has(k))) return prev
      const next = new Set(prev)
      for (const k of autoKeys) next.add(k)
      return next
    })
  }, [isFingerprint, task.fpSlots])

  function handleMinimize(fromDismiss = false): void {
    minimizeModelTestTask(task.id)
    if (fromDismiss) {
      toast(
        isFingerprint
          ? t('指纹检测已转入顶栏后台运行，如需停止请点「中止检测」')
          : t('模型测试已转入顶栏后台运行，如需停止请点「中止测试」'),
      )
    }
  }

  function handleOpenChange(open: boolean): void {
    if (open) return
    if (running) {
      handleMinimize(true)
    } else {
      removeModelTestTask(task.id)
    }
  }

  function handleRerun(): void {
    setFolds(new Set())
    const res = rerunSingleModelTest(task.id)
    if (!res.ok) {
      if (res.existingTaskId) focusModelTestTask(res.existingTaskId)
      toast(res.reason, 'err')
    }
  }

  async function handleSupplement(accountId: string): Promise<void> {
    const res = await supplementSingleFingerprintAccount(task.id, accountId)
    if (res.unaccepted) {
      setFolds(prev => {
        const key = `fp-${accountId}`
        if (prev.has(key)) return prev
        const next = new Set(prev)
        next.add(key)
        return next
      })
    }
  }

  const modelTag = (
    <span className='ml-2 font-mono text-[12px] font-normal text-subtle'>{task.modelId}</span>
  )

  function renderBody(): React.ReactNode {
    if (isFingerprint) {
      const fpSlots = task.fpSlots
      const doneCount = fpSlots.filter(s => s.state === 'done' && !s.supplementing).length
      const matchCount = fpSlots.filter(s => s.analysis?.verdict === 'match').length
      const mismatchCount = fpSlots.filter(s => s.analysis?.verdict === 'mismatch').length
      const driftCount = fpSlots.filter(s => s.analysis?.verdict === 'drift').length
      const blindCount = fpSlots.filter(s => s.analysis?.verdict === 'blind').length
      const failCount = fpSlots.filter(
        s => Boolean(s.error) || s.analysis?.verdict === 'unscorable' || s.analysis?.verdict === 'not_model',
      ).length
      const distinctTopModels = new Set(
        fpSlots.map(s => s.analysis?.prediction).filter((v): v is string => Boolean(v)),
      )
      return (
        <>
          {fpSlots.length > 1 ? (
            running ? (
              <p className='text-xs text-subtle'>
                {t('正在测 ')}<b className='text-foreground'>{fpSlots.length}</b>{t(' 个账号')}
                {doneCount ? <>{t('，已完成 ')}<b className='text-foreground'>{doneCount}</b></> : null}{t('。')}
              </p>
            ) : (
              <div className='flex flex-wrap items-center gap-1.5 text-xs text-subtle'>
                <span>{t('共 {n} 个账号：', { n: fpSlots.length })}</span>
                {matchCount ? <span><b className='text-success'>{matchCount}</b> {t('一致')}</span> : null}
                {mismatchCount ? <span><b className='text-destructive'>{mismatchCount}</b> {t('疑似替换')}</span> : null}
                {driftCount ? <span><b className='text-warning'>{driftCount}</b> {t('存在漂移')}</span> : null}
                {blindCount ? <span><b className='text-primary-fg'>{blindCount}</b> {t('盲测完成')}</span> : null}
                {failCount ? <span><b className='text-destructive'>{failCount}</b> {t('异常/失败')}</span> : null}
                {distinctTopModels.size > 1 ? (
                  <Badge variant='destructive' shape='tag' className='ml-1'>
                    {t('同渠道多账号指纹不一致')}
                  </Badge>
                ) : null}
              </div>
            )
          ) : null}
          {fpSlots.map(slot => {
            const foldKey = `fp-${slot.accountId}`
            return (
              <ModelFingerprintResult
                key={slot.accountId}
                slot={slot}
                provider={task.provider}
                model={task.modelId}
                protocol={task.params.protocol}
                now={now}
                expanded={folds.has(foldKey)}
                onToggle={() => setFolds(previous => {
                  const next = new Set(previous)
                  if (next.has(foldKey)) next.delete(foldKey)
                  else next.add(foldKey)
                  return next
                })}
                onSupplement={id => { void handleSupplement(id) }}
                onCopyJson={text => {
                  void navigator.clipboard?.writeText(text).catch(() => {})
                  toast(t('已复制指纹诊断 JSON'))
                }}
              />
            )
          })}
          {!running ? (
            <NoteBlock>
              {t('行为指纹基于本地参考库统计学相似度，结果仅供参考；同系列邻近版本、不同思考档位或库外新模型可能出现接近得分。')}
            </NoteBlock>
          ) : null}
        </>
      )
    }

    const slots = task.slots
    if (running) {
      const done = slots.filter(slot => slot.state === 'done').length
      return (
        <>
          {slots.length > 1 ? (
            <p className='text-xs text-subtle'>
              {t('正在测 ')}<b className='text-foreground'>{slots.length}</b>{t(' 个账号')}
              {done ? <>{t('，已完成 ')}<b className='text-foreground'>{done}</b></> : null}{t('。')}
            </p>
          ) : null}
          {slots.map(slot => {
            const foldKey = `think-${slot.testId}`
            return (
              <ModelTestResult
                key={slot.testId}
                slot={slot}
                model={task.modelId}
                now={now}
                expanded={folds.has(foldKey)}
                isImage={task.params.isImage}
                onToggle={() => setFolds(previous => {
                  const next = new Set(previous)
                  if (next.has(foldKey)) next.delete(foldKey)
                  else next.add(foldKey)
                  return next
                })}
              />
            )
          })}
        </>
      )
    }

    const okCount = slots.filter(isOk).length
    return (
      <>
        {slots.length > 1 ? (
          <p className='text-xs text-subtle'>
            <b className={okCount ? 'text-success' : 'text-foreground'}>{okCount}</b>{t(' 成功 ·')}
            <b className={slots.length - okCount ? 'text-destructive' : 'text-foreground'}> {slots.length - okCount}</b>{t(' 失败')}
          </p>
        ) : null}
        {slots.map(slot => {
          const foldKey = `think-${slot.testId}`
          return (
            <ModelTestResult
              key={slot.testId}
              slot={slot}
              model={task.modelId}
              now={now}
              expanded={folds.has(foldKey)}
              isImage={task.params.isImage}
              onToggle={() => setFolds(previous => {
                const next = new Set(previous)
                if (next.has(foldKey)) next.delete(foldKey)
                else next.add(foldKey)
                return next
              })}
            />
          )
        })}
        {okCount === 0 ? (
          <NoteBlock>
            {t('两边原因不一样时各自处理。如果')}<b className='text-foreground'>{t('同一条错误出现在所有账号上')}</b>{t('，通常就不是账号问题了：先确认这个模型还在上游目录里（「获取模型」刷一次），再看默认绑定指向的上游模型对不对。')}
          </NoteBlock>
        ) : null}
      </>
    )
  }

  return (
    <Dialog open onOpenChange={handleOpenChange}>
      <DialogContent className='w-[min(700px,calc(100vw-48px))]'>
        {running ? (
          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  type='button'
                  variant='ghost'
                  size='icon-sm'
                  className='absolute top-3 right-11'
                  aria-label={t('最小化到顶栏')}
                  onClick={() => handleMinimize(false)}
                >
                  <MinimizeIcon />
                </Button>
              }
            />
            <TooltipContent side='bottom'>
              {t('最小化到顶栏，后台继续运行')}
            </TooltipContent>
          </Tooltip>
        ) : null}

        <DialogHeader className={running ? 'pr-20' : undefined}>
          <DialogTitle>
            {running
              ? (isFingerprint ? t('指纹检测中…') : t('测试中…'))
              : (isFingerprint ? t('指纹检测结果') : t('测试结果'))}
            {modelTag}
          </DialogTitle>
        </DialogHeader>

        <DialogBody>{renderBody()}</DialogBody>

        <DialogFooter className='justify-end'>
          {running ? (
            <>
              <Button
                variant='destructive'
                onClick={() => { abortModelTestTask(task.id, { removeAfterAbort: true }) }}
              >
                {isFingerprint ? t('中止检测') : t('中止测试')}
              </Button>
              <Button variant='default' onClick={() => handleMinimize(false)}>
                <MinimizeIcon />
                <span>{t('后台运行')}</span>
              </Button>
            </>
          ) : (
            <>
              <Button
                variant='ghost'
                className='mr-auto'
                onClick={() => {
                  removeModelTestTask(task.id)
                  onEditParams(task)
                }}
              >
                {t('调整参数')}
              </Button>
              <Button variant='outline' onClick={() => removeModelTestTask(task.id)}>
                {t('关闭')}
              </Button>
              <Button variant='default' onClick={handleRerun}>
                {t('再测一次')}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
