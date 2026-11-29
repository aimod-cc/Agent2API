import * as React from 'react'
import {
  Alert,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  Label,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
} from '@ui'
import {
  findTargetOverride,
  isTargetEnabled,
  type ParallelOverride,
  type ParallelSettings,
  type ParallelTarget,
  type ParallelTranslate,
  type ParallelTriggerMode,
} from './routing-parallel-types'

export function ParallelSelect<Value extends string>({
  label,
  value,
  options,
  disabled = false,
  className,
  onChange,
}: {
  label: string
  value: Value
  options: ReadonlyArray<readonly [Value, string]>
  disabled?: boolean
  className?: string
  onChange(next: Value): void
}) {
  const currentLabel = options.find(([key]) => key === value)?.[1] ?? value
  return (
    <Select
      value={value}
      disabled={disabled}
      onValueChange={next => {
        if (typeof next === 'string') onChange(next as Value)
      }}
    >
      <SelectTrigger aria-label={label} className={className}>
        <SelectValue>{currentLabel}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        {options.map(([key, text]) => (
          <SelectItem key={key} value={key}>{text}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}

export function ParallelBranchSvg({ size = 15 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.8'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='shrink-0'
    >
      <path d='M3 12h4' />
      <path d='M7 12c2.5 0 2.5-6 5.5-6H20' />
      <path d='M7 12h13' />
      <path d='M7 12c2.5 0 2.5 6 5.5 6H20' />
      <path d='m17.5 3.5 2.5 2.5-2.5 2.5' />
      <path d='m17.5 9.5 2.5 2.5-2.5 2.5' />
      <path d='m17.5 15.5 2.5 2.5-2.5 2.5' />
    </svg>
  )
}

export function RoutingParallelTargetDialog({
  target,
  settings,
  busy = false,
  error = '',
  t,
  onSave,
  onOpenOverview,
  onClose,
}: {
  target: Pick<ParallelTarget, 'id' | 'kind' | 'label' | 'providerCount' | 'accountCount'>
  settings: ParallelSettings
  busy?: boolean
  error?: string
  t: ParallelTranslate
  onSave: (enabled: boolean, override: ParallelOverride | null) => void | Promise<void>
  onOpenOverview?: () => void
  onClose: () => void
}) {
  const existing = findTargetOverride(settings, target.id)
  const [enabled, setEnabled] = React.useState(() => isTargetEnabled(settings, target.id))
  const [mode, setMode] = React.useState<'inherit' | 'custom'>(existing ? 'custom' : 'inherit')
  const [concurrency, setConcurrency] = React.useState(existing?.concurrency ?? settings.concurrency)
  const [refillAttempts, setRefillAttempts] = React.useState(existing?.refillAttempts ?? settings.refillAttempts)
  const [triggerMode, setTriggerMode] = React.useState<ParallelTriggerMode>(existing?.triggerMode ?? settings.triggerMode)
  const [hedgeDelaySeconds, setHedgeDelaySeconds] = React.useState(existing?.hedgeDelaySeconds ?? settings.hedgeDelaySeconds)

  const triggerOptions: ReadonlyArray<readonly [ParallelTriggerMode, string]> = [
    ['immediate', t('立即同时发起')],
    ['hedged', t('超时后再补发')],
  ]

  const confirm = () => {
    if (!enabled) {
      void onSave(false, null)
    } else if (mode === 'inherit') {
      void onSave(true, null)
    } else {
      void onSave(true, { concurrency, refillAttempts, triggerMode, hedgeDelaySeconds })
    }
  }

  return (
    <Dialog open onOpenChange={open => { if (!open && !busy) onClose() }}>
      <DialogContent className='w-[min(480px,calc(100vw-40px))]' showCloseButton>
        <DialogHeader>
          <ParallelBranchSvg size={16} />
          <DialogTitle>{t('并发请求')} · {target.label}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          {!settings.enabled ? (
            <Alert variant='warning'>
              {t('全局「并发请求」总开关当前处于关闭状态；开启总开关后，此处的设置才会生效。')}
            </Alert>
          ) : null}

          <div className='rp-switch-row'>
            <span>{target.kind === 'group' ? t('为当前路由组启用并发请求') : t('为当前模型启用并发请求')}</span>
            <small>{t('{p} 家提供商 · {a} 个可用账号', { p: target.providerCount, a: target.accountCount })}</small>
            <Switch checked={enabled} disabled={busy} onCheckedChange={setEnabled} aria-label={t('启用并发请求')} />
          </div>

          {target.accountCount < 2 ? (
            <Alert variant='warning'>
              {t('当前仅有 {n} 个可用账号，开启后也会自动单路请求，待补充账号后生效。', { n: target.accountCount })}
            </Alert>
          ) : null}

          {enabled ? (
            <>
              <div className='flex flex-col gap-2'>
                <Label>{t('参数来源')}</Label>
                <SegmentedControl<'inherit' | 'custom'>
                  aria-label={t('参数来源')}
                  className='grid w-full grid-cols-2'
                  value={mode}
                  onValueChange={setMode}
                  options={[
                    { value: 'inherit', label: t('跟随默认（{c} 路 · 补位 {r} 次）', { c: settings.concurrency, r: settings.refillAttempts }) },
                    { value: 'custom', label: t('单独设置参数') },
                  ]}
                />
              </div>

              {mode === 'custom' ? (
                <div className='re-inset'>
                  <div className='rp-par-strategy-grid'>
                    <Field>
                      <FieldLabel>{t('同时发起')}</FieldLabel>
                      <InputGroup>
                        <InputGroupInput
                          aria-label={t('同时发起')}
                          type='number'
                          min={2}
                          max={10}
                          value={concurrency}
                          disabled={busy}
                          onChange={e => {
                            const v = Number(e.currentTarget.value)
                            if (Number.isFinite(v)) setConcurrency(Math.min(10, Math.max(2, Math.trunc(v))))
                          }}
                        />
                        <InputGroupAddon align='inline-end'>{t('路')}</InputGroupAddon>
                      </InputGroup>
                    </Field>
                    <Field>
                      <FieldLabel>{t('失败补位')}</FieldLabel>
                      <InputGroup>
                        <InputGroupInput
                          aria-label={t('失败补位')}
                          type='number'
                          min={0}
                          max={20}
                          value={refillAttempts}
                          disabled={busy}
                          onChange={e => {
                            const v = Number(e.currentTarget.value)
                            if (Number.isFinite(v)) setRefillAttempts(Math.min(20, Math.max(0, Math.trunc(v))))
                          }}
                        />
                        <InputGroupAddon align='inline-end'>{t('次')}</InputGroupAddon>
                      </InputGroup>
                    </Field>
                  </div>

                  <div className='rp-par-strategy-grid'>
                    <Field>
                      <FieldLabel>{t('发起时机')}</FieldLabel>
                      <ParallelSelect<ParallelTriggerMode>
                        label={t('发起时机')}
                        value={triggerMode}
                        disabled={busy}
                        options={triggerOptions}
                        onChange={setTriggerMode}
                      />
                    </Field>
                    {triggerMode === 'hedged' ? (
                      <Field>
                        <FieldLabel>{t('首字等待阈值')}</FieldLabel>
                        <InputGroup>
                          <InputGroupInput
                            aria-label={t('首字等待阈值')}
                            type='number'
                            min={1}
                            max={30}
                            value={hedgeDelaySeconds}
                            disabled={busy}
                            onChange={e => {
                              const v = Number(e.currentTarget.value)
                              if (Number.isFinite(v)) setHedgeDelaySeconds(Math.min(30, Math.max(1, Math.trunc(v))))
                            }}
                          />
                          <InputGroupAddon align='inline-end'>{t('秒')}</InputGroupAddon>
                        </InputGroup>
                      </Field>
                    ) : null}
                  </div>
                </div>
              ) : null}
            </>
          ) : null}

          {error ? <Alert variant='destructive'>{error}</Alert> : null}
        </DialogBody>
        <DialogFooter>
          {onOpenOverview ? (
            <Button type='button' variant='link' size='sm' className='mr-auto px-0' disabled={busy} onClick={() => { onClose(); onOpenOverview() }}>
              {t('前往并发请求总览')}
            </Button>
          ) : null}
          <Button type='button' variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
          <Button type='button' disabled={busy} onClick={confirm}>{busy ? t('保存中…') : t('确定')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
