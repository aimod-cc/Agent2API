import * as React from 'react'
import { Button, Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle, Popover, PopoverContent,
  PopoverTitle, PopoverTrigger } from '@ui'
import type { PluginsPayload } from './plugins-types'
import { formatBunRuntimeBadge } from '../../../ui-shared/plugins'
import { errorMessage } from './plugins-shared'
import { t } from '../i18n'

export function PluginPageTools({ disabled, installDisabled, checking,
  onRefresh, onCheck, onSettings, onInstall, onDiagnostics, onMissing, onTaskCreate, onOpenCollectorSync }: {
  disabled: boolean
  installDisabled: boolean
  checking: boolean
  onRefresh: () => void
  onCheck: () => void
  onSettings: () => void
  onInstall: () => void
  onDiagnostics: () => void
  onMissing?: () => void
  onTaskCreate?: () => void
  onOpenCollectorSync?: () => void
}) {
  const [open, setOpen] = React.useState(false)
  const actions = [
    ...(onTaskCreate ? [{ label: t('新建定时任务插件'), disabled, action: onTaskCreate }] : []),
    ...(onOpenCollectorSync ? [{ label: t('目录与同步'), disabled: false, action: onOpenCollectorSync }] : []),
    { label: checking ? t('检查中…') : t('检查更新'), disabled: disabled || checking, action: onCheck },
    { label: t('刷新'), disabled, action: onRefresh },
    { label: t('插件设置'), disabled, action: onSettings },
    // 静态菜单项不带省略号，避免在宽裕的菜单里被误读成文字截断
    { label: t('安装插件'), disabled: installDisabled, action: onInstall },
    ...(onMissing ? [{ label: t('补全缺失插件'), disabled, action: onMissing }] : []),
    { label: t('诊断信息'), disabled: false, action: onDiagnostics },
  ]
  return <Popover open={open} onOpenChange={setOpen}>
    <PopoverTrigger render={<Button variant='ghost' size='icon' aria-label={t('更多操作')} title={t('更多操作')} />}>
      <svg viewBox='0 0 24 24' className='size-4' fill='currentColor' aria-hidden='true'>
        <circle cx='5' cy='12' r='1.7' /><circle cx='12' cy='12' r='1.7' /><circle cx='19' cy='12' r='1.7' />
      </svg>
    </PopoverTrigger>
    <PopoverContent align='end' className='w-max min-w-40 max-w-[min(280px,calc(100vw-24px))] p-1.5'>
      <PopoverTitle className='sr-only'>{t('更多操作')}</PopoverTitle>
      {actions.map(item => <Button key={item.label} variant='ghost' className='w-full justify-start' disabled={item.disabled}
        onClick={() => { setOpen(false); item.action() }}>{item.label}</Button>)}
    </PopoverContent>
  </Popover>
}

export function PluginDiagnostics({ open, payload, onClose, onConfigureBun }: {
  open: boolean
  payload: PluginsPayload | null
  onClose: () => void
  onConfigureBun?: () => void
}) {
  return <Dialog open={open} onOpenChange={next => { if (!next) onClose() }}>
    <DialogContent className='text-foreground'>
      <DialogHeader><DialogTitle>{t('诊断信息')}</DialogTitle></DialogHeader>
      <DialogBody className='gap-3 text-[12px] text-subtle'>
        <div>{t('插件目录')} <code className='break-all'>{payload?.pluginsDir || '—'}</code></div>
        <div>{t('当前平台')} <code>{payload?.target || '—'}</code></div>
        <div>{t('协议版本')} {payload?.protocol || '—'}</div>
        {payload?.catalog.reason ? <div className='text-destructive'>{errorMessage(payload.catalog.reason)}</div> : null}
        {payload?.host?.lastError ? <div className='break-words text-destructive'>{payload.host.lastError}</div> : null}
        {payload?.scripts ? <div className='flex flex-col gap-2 border-t border-hairline pt-3'>
          <div className='flex flex-wrap items-center justify-between gap-2'>
            <span>{formatBunRuntimeBadge(payload.scripts.runtime, t)}</span>
            {onConfigureBun ? (
              <Button type='button' variant='link' size='xs' onClick={() => { onClose(); onConfigureBun() }}>
                {t('配置 Bun')}
              </Button>
            ) : null}
          </div>
          {payload.scripts.runtime.path ? <code className='break-all'>{payload.scripts.runtime.path}</code> : null}
          {payload.scripts.runtime.error ? <p className='m-0 whitespace-pre-wrap break-words text-destructive'>{payload.scripts.runtime.error}</p> : null}
          <p className='m-0'>{t('直接加载兼容的 OpenCode（v1 / v2）、Pi 扩展包与 Magpie 提供商包，多个插件共用一个 Bun 进程。')}</p>
          <p className='m-0'>{t('兼容提供商插件及其运行依赖（Pi 扩展会按需安装共享运行库）；不加载插件界面或独立工具。')}</p>
          <p className='m-0'>{t('登录支持自动授权、手动粘贴回调地址、设备码、授权码和 API Key 表单。')}</p>
        </div> : null}
      </DialogBody>
    </DialogContent>
  </Dialog>
}
