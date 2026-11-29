import * as React from 'react'
import { Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle, Input } from '@ui'
import { t } from '../i18n'

export function GithubWasmInstallDialog({
  open,
  busy,
  onClose,
  onSubmit,
}: {
  open: boolean
  busy: boolean
  onClose: () => void
  onSubmit: (repository: string) => void
}) {
  const [value, setValue] = React.useState('')

  React.useEffect(() => {
    if (open) setValue('')
  }, [open])

  const submit = (event?: React.FormEvent) => {
    event?.preventDefault()
    const trimmed = value.trim()
    if (!trimmed || busy) return
    onSubmit(trimmed)
  }

  return (
    <Dialog open={open} onOpenChange={next => { if (!next && !busy) onClose() }}>
      <DialogContent className='max-w-[460px] text-foreground'>
        <DialogHeader>
          <DialogTitle>{t('从 GitHub 仓库安装沙箱插件')}</DialogTitle>
        </DialogHeader>
        <form onSubmit={submit}>
          <DialogBody className='gap-2.5 text-[13px]'>
            <p className='m-0 text-[12px] leading-relaxed text-subtle'>
              {t('输入公开仓库地址，网关将拉取最新 Release 中的沙箱插件包并展示权限白名单，经你确认后再安装。')}
            </p>
            <Input
              autoFocus
              value={value}
              disabled={busy}
              placeholder='owner/repo 或 https://github.com/owner/repo'
              aria-label={t('GitHub 仓库地址')}
              onChange={event => setValue(event.currentTarget.value)}
            />
          </DialogBody>
          <DialogFooter>
            <span className='flex-1' />
            <Button type='button' variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
            <Button type='submit' disabled={busy || !value.trim()}>{t('读取并预览')}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
