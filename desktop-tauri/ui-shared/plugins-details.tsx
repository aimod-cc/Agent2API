import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from '@ui'
import { PluginArtwork, PluginDownloadCount, type PluginArtworkKind, type PluginTranslate } from './plugins-store'

export type PluginDetailsPane = 'about' | 'settings'

/** 紧凑展示联网域名白名单：少量直接平铺，超出 3 个默认折叠避免撑爆首屏。 */
export function PluginOriginsList({
  origins,
  label,
  t,
}: {
  origins: string[]
  label?: string
  t: PluginTranslate
}) {
  const [expanded, setExpanded] = React.useState(false)
  if (!origins.length) return null
  const limit = 3
  const shown = expanded ? origins : origins.slice(0, limit)
  const hiddenCount = origins.length - shown.length

  return (
    <div className='flex flex-wrap items-center gap-1.5 text-[11.5px]'>
      <span className='text-muted-foreground'>{label || t('声明联网域名')}</span>
      {shown.map(origin => (
        <Badge key={origin} variant='outline' shape='tag' className='font-mono text-[11px] font-normal'>
          {origin.replace(/^https?:\/\//, '')}
        </Badge>
      ))}
      {hiddenCount > 0 ? (
        <button
          type='button'
          className='cursor-pointer rounded border border-hairline bg-surface-2 px-1.5 py-0.5 text-[11px] text-subtle hover:border-border-strong hover:text-foreground'
          onClick={() => setExpanded(true)}
        >
          +{hiddenCount} {t('展开')}
        </button>
      ) : origins.length > limit ? (
        <button
          type='button'
          className='cursor-pointer border-0 bg-transparent px-1 text-[11px] text-muted-foreground hover:text-foreground'
          onClick={() => setExpanded(false)}
        >
          {t('收起')}
        </button>
      ) : null}
    </div>
  )
}

export function PluginDetailsDialog({
  name,
  description,
  version,
  sourceLabel,
  downloads,
  icon,
  artwork,
  settings,
  metadata,
  more,
  aboutActions,
  settingsActions,
  primaryAction,
  closeDisabled = false,
  onClose,
  t,
}: {
  name: string
  description: string
  version?: string | null
  sourceLabel?: string
  downloads?: number | null
  icon?: string | null
  artwork?: PluginArtworkKind
  /** 历史入参保留以兼容各调用方；已统一合并为单页展示，不再切换分页。 */
  initialPane?: PluginDetailsPane
  settings?: React.ReactNode
  metadata?: React.ReactNode
  more?: React.ReactNode
  aboutActions?: React.ReactNode
  settingsActions?: React.ReactNode
  primaryAction?: React.ReactNode
  closeDisabled?: boolean
  onClose: () => void
  t: PluginTranslate
}) {
  return (
    <Dialog
      open
      onOpenChange={(open, details) => {
        if (!open) {
          if (closeDisabled) details.cancel()
          else onClose()
        }
      }}
    >
      <DialogContent
        showCloseButton={!closeDisabled}
        className='flex max-h-[min(720px,calc(100dvh-48px))] w-[min(640px,calc(100vw-32px))] flex-col text-foreground'
      >
        <DialogHeader className='shrink-0 items-start gap-3 pr-11'>
          <PluginArtwork src={icon} kind={artwork} />
          <div className='min-w-0 flex-1'>
            <DialogTitle className='m-0 break-words leading-5'>{name}</DialogTitle>
            <div className='mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground'>
              {version ? <span className='tabular-nums'>v{version}</span> : null}
              {version && sourceLabel ? <span aria-hidden='true'>·</span> : null}
              {sourceLabel ? <span>{sourceLabel}</span> : null}
              {downloads && downloads > 0 ? (
                <>
                  {version || sourceLabel ? <span aria-hidden='true'>·</span> : null}
                  <PluginDownloadCount downloads={downloads} t={t} />
                </>
              ) : null}
            </div>
          </div>
          {more ? <div className='-mt-1 shrink-0'>{more}</div> : null}
        </DialogHeader>
        <DialogDescription className='sr-only'>{t('插件详情')}</DialogDescription>

        <DialogBody className='min-h-0 flex-1 overflow-y-auto gap-3.5 [scrollbar-gutter:stable] [&>*]:shrink-0'>
          <div className='flex flex-col gap-2'>
            <p className='m-0 whitespace-pre-wrap break-words text-[13px] leading-6 text-subtle'>
              {description || t('作者尚未提供插件介绍。')}
            </p>
            {metadata}
          </div>
          {settings}
        </DialogBody>

        <DialogFooter className='shrink-0 flex-wrap gap-2'>
          <div className='mr-auto flex flex-wrap items-center gap-2'>
            {settingsActions}
            {aboutActions}
          </div>
          <Button variant='outline' size='sm' disabled={closeDisabled} onClick={onClose}>
            {primaryAction ? t('关闭') : t('完成')}
          </Button>
          {primaryAction}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
