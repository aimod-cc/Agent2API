import * as React from 'react'
import { Button, Spinner, cn } from '@ui'
import { t } from './i18n'
import {
  dismissConnectionBanner,
  probeBackendConnection,
  startConnectionMonitor,
  useConnectionBannerState,
} from './connection-status'

export function ConnectionBanner() {
  const banner = useConnectionBannerState()
  const [hasTitlebar, setHasTitlebar] = React.useState(() =>
    typeof document !== 'undefined' && document.body.classList.contains('has-titlebar'),
  )

  React.useEffect(() => {
    startConnectionMonitor()
    if (typeof document === 'undefined') return
    const syncTitlebar = () => setHasTitlebar(document.body.classList.contains('has-titlebar'))
    syncTitlebar()
    const observer = new MutationObserver(syncTitlebar)
    observer.observe(document.body, { attributes: true, attributeFilter: ['class'] })
    return () => observer.disconnect()
  }, [])

  if (!banner.visible || banner.dismissed) return null

  const starting = banner.kind === 'starting'
  const failed = banner.kind === 'failed'
  const reason = failed ? banner.reason.trim() : ''
  const message = starting
    ? t('本地网关正在启动，请稍候…')
    : failed
      ? (reason && reason !== '网关启动失败' && reason !== t('网关启动失败')
        ? t('本地网关启动失败（{reason}）', { reason })
        : t('本地网关启动失败，请检查端口或重启软件'))
      : t('未连接上服务器，正在等待连接…')

  return (
    <div
      role='status'
      aria-live='polite'
      title={banner.detail || banner.reason || undefined}
      className={cn(
        'fixed left-1/2 z-[95] flex w-max max-w-[calc(100vw-24px)] -translate-x-1/2 items-center gap-2 rounded-lg border bg-raised px-3.5 py-2 text-[12.5px] font-medium shadow-3',
        starting ? 'border-warning-bd text-warning' : 'border-destructive-bd text-destructive',
        hasTitlebar ? 'top-10' : 'top-3',
      )}
    >
      <span
        className={cn(
          'pointer-events-none absolute inset-0 rounded-[inherit]',
          starting ? 'bg-warning-soft/55' : 'bg-destructive-soft/55',
        )}
        aria-hidden='true'
      />
      {failed ? (
        <svg
          viewBox='0 0 24 24'
          width={14}
          height={14}
          fill='none'
          stroke='currentColor'
          strokeWidth={2}
          strokeLinecap='round'
          strokeLinejoin='round'
          className='relative z-[1] shrink-0'
          aria-hidden='true'
        >
          <circle cx='12' cy='12' r='9' />
          <path d='M12 8v5M12 16.5h.01' />
        </svg>
      ) : (
        <Spinner className='relative z-[1] size-3.5 shrink-0' />
      )}
      <span className='relative z-[1] min-w-0 leading-snug text-foreground'>
        {message}
      </span>
      <div className='relative z-[1] flex shrink-0 items-center gap-1'>
        <Button
          type='button'
          variant='ghost'
          size='xs'
          disabled={banner.probing}
          onClick={() => void probeBackendConnection()}
          className='h-6 px-2 text-[11.5px] text-foreground hover:bg-control-hover'
        >
          {t('重试')}
        </Button>
        <Button
          type='button'
          variant='ghost'
          size='icon-xs'
          aria-label={t('关闭')}
          title={t('关闭')}
          onClick={dismissConnectionBanner}
          className='size-6 text-muted-foreground hover:bg-control-hover hover:text-foreground'
        >
          <svg
            viewBox='0 0 24 24'
            width={13}
            height={13}
            fill='none'
            stroke='currentColor'
            strokeWidth={2}
            strokeLinecap='round'
            aria-hidden='true'
          >
            <path d='M18 6 6 18M6 6l12 12' />
          </svg>
        </Button>
      </div>
    </div>
  )
}
