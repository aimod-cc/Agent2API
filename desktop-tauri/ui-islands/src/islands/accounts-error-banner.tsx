import * as React from 'react'
import { Button, cn } from '@ui'
import { t } from '../i18n'

function AlertCircleIcon({ size = 14 }: { size?: number }) {
  return (
    <svg
      viewBox='0 0 24 24'
      width={size}
      height={size}
      fill='none'
      stroke='currentColor'
      strokeWidth={2}
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <circle cx='12' cy='12' r='9' />
      <path d='M12 8v5M12 16.5h.01' />
    </svg>
  )
}

function CloseIcon({ size = 13 }: { size?: number }) {
  return (
    <svg
      viewBox='0 0 24 24'
      width={size}
      height={size}
      fill='none'
      stroke='currentColor'
      strokeWidth={2}
      strokeLinecap='round'
      aria-hidden='true'
    >
      <path d='M18 6 6 18M6 6l12 12' />
    </svg>
  )
}

function useHasTitlebar(): boolean {
  const [hasTitlebar, setHasTitlebar] = React.useState(() =>
    typeof document !== 'undefined' && document.body.classList.contains('has-titlebar'),
  )
  React.useEffect(() => {
    if (typeof document === 'undefined') return
    const sync = () => setHasTitlebar(document.body.classList.contains('has-titlebar'))
    sync()
    const observer = new MutationObserver(sync)
    observer.observe(document.body, { attributes: true, attributeFilter: ['class'] })
    return () => observer.disconnect()
  }, [])
  return hasTitlebar
}

/** 已有旧数据时的账号页刷新失败轻量浮条（与全局 ConnectionBanner 保持统一视觉语言） */
export function AccountsErrorFloatingBanner({
  message,
  busy,
  onRetry,
  onDismiss,
}: {
  message: string
  busy: boolean
  onRetry: () => void
  onDismiss: () => void
}) {
  const hasTitlebar = useHasTitlebar()
  const label = t('刷新账号列表失败，仍显示上次数据：{message}', { message })

  return (
    <div
      role='alert'
      aria-live='polite'
      title={label}
      className={cn(
        'fixed left-1/2 z-[95] flex w-max max-w-[calc(100vw-24px)] -translate-x-1/2 items-center gap-2 rounded-lg border border-destructive-bd bg-raised px-3.5 py-2 text-[12.5px] font-medium text-destructive shadow-3',
        hasTitlebar ? 'top-10' : 'top-3',
      )}
    >
      <span
        className='pointer-events-none absolute inset-0 rounded-[inherit] bg-destructive-soft/55'
        aria-hidden='true'
      />
      <span className='relative z-[1] inline-flex shrink-0'>
        <AlertCircleIcon size={14} />
      </span>
      <span className='relative z-[1] min-w-0 truncate leading-snug text-foreground'>
        {label}
      </span>
      <div className='relative z-[1] flex shrink-0 items-center gap-1'>
        <Button
          type='button'
          variant='ghost'
          size='xs'
          disabled={busy}
          onClick={onRetry}
          className='h-6 px-2 text-[11.5px] text-foreground hover:bg-control-hover'
        >
          {busy ? t('重试中…') : t('重试')}
        </Button>
        <Button
          type='button'
          variant='ghost'
          size='icon-xs'
          aria-label={t('关闭')}
          title={t('关闭')}
          onClick={onDismiss}
          className='size-6 text-muted-foreground hover:bg-control-hover hover:text-foreground'
        >
          <CloseIcon size={13} />
        </Button>
      </div>
    </div>
  )
}

/** 首次加载无任何旧数据时的表格居中错误空态 */
export function AccountsColdErrorState({
  message,
  busy,
  onRetry,
}: {
  message: string
  busy: boolean
  onRetry: () => void
}) {
  return (
    <div className='flex flex-col items-center justify-center gap-2.5 px-6 py-16 text-center' role='alert'>
      <div className='inline-flex size-10 items-center justify-center rounded-full bg-destructive-soft text-destructive'>
        <AlertCircleIcon size={20} />
      </div>
      <p className='m-0 text-[14px] font-semibold text-foreground'>
        {t('账号列表加载失败')}
      </p>
      <p className='m-0 max-w-[420px] text-[12.5px] leading-relaxed text-muted-foreground'>
        {message}
      </p>
      <Button type='button' variant='default' size='sm' disabled={busy} onClick={onRetry}>
        {busy ? t('重试中…') : t('重试加载')}
      </Button>
    </div>
  )
}
