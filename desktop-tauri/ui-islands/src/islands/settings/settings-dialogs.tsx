import * as React from 'react'
import {
  Alert,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
} from '@ui'
import { t } from '../../i18n'
import {
  closePasswordDialog,
  closeUsernameDialog,
  resolveRetentionConfirm,
  submitPasswordChange,
  submitUsernameChange,
} from '../settings-state'

/* ─── 保留期改小的确认框 ───────────────────── */

/**
 * 缩短保留天数的二次确认（旧实现是 index.html 的 `#retention-modal` + 一堆 class 开关）。
 *
 * 用 Dialog 而不是 AlertDialog：旧实现的五条出口（确认 / 取消 / 右上角 ✕ / 点遮罩 / Esc）里
 * 有四条都算「取消」，即它是**可以糊弄过去**的普通弹窗，不是 AlertDialog 那种必须表态的框。
 * 焦点落在「取消」而不是危险键：这是不可恢复的删除操作，敲回车不该等于同意删除。
 */
export function RetentionConfirmDialog({ confirm }: { confirm: { head: string } | null }) {
  const cancelRef = React.useRef<HTMLButtonElement | null>(null)

  return (
    <Dialog open={confirm !== null} onOpenChange={next => { if (!next) resolveRetentionConfirm(false) }}>
      {/* 旧 .modal-confirm 把宽度收到 440px（这类框只有一段话加两个按钮，620px 太宽） */}
      <DialogContent className='w-[min(440px,calc(100vw-48px))]' initialFocus={cancelRef}>
        <DialogHeader>
          <DialogTitle>{t('确认缩减数据保留')}</DialogTitle>
        </DialogHeader>
        <DialogBody>
          <Alert variant='destructive' className='danger-zone'>
            {confirm?.head}
            <br />
            <strong>{t('超出的历史数据会被立即删除，且不可恢复。')}</strong>{t('确定继续？')}</Alert>
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button ref={cancelRef} variant='outline' onClick={() => resolveRetentionConfirm(false)}>
            {t('取消')}
          </Button>
          <Button variant='destructive' onClick={() => resolveRetentionConfirm(true)}>
            {t('继续并清理')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/**
 * 「修改密码」弹窗：当前密码 + 新密码 + 确认新密码。
 *
 * 三个字段都是**非受控**再取 ref 读值？不 —— 这里用受控 state：需要在提交前
 * 比较「两次新密码是否一致」，而那一比发生在点击那一刻，读 ref 与读 state 等价，
 * 但受控写法能让「两次不一致」的提示在输入时就消失（错误文案清空）。
 * 焦点落在「取消」：改密码不该因为敲回车就提交（与危险操作确认框同一取向）。
 */
export function PasswordDialog({ password }: { password: { busy: boolean; error: string } | null }) {
  const cancelRef = React.useRef<HTMLButtonElement | null>(null)
  const [oldValue, setOldValue] = React.useState('')
  const [newValue, setNewValue] = React.useState('')
  const [repeat, setRepeat] = React.useState('')
  const open = password !== null
  const busy = password?.busy === true

  // 关窗即清空三个输入：密码不该留在组件的 state 里等下一次打开
  React.useEffect(() => {
    if (!open) {
      setOldValue('')
      setNewValue('')
      setRepeat('')
    }
  }, [open])

  const mismatch = repeat.length > 0 && newValue !== repeat

  function submit(): void {
    if (busy) return
    if (mismatch) return
    void submitPasswordChange(oldValue, newValue)
  }

  return (
    <Dialog open={open} onOpenChange={next => { if (!next) closePasswordDialog() }}>
      <DialogContent className='w-[min(430px,calc(100vw-48px))]' initialFocus={cancelRef}>
        <DialogHeader>
          <div className='min-w-0 flex-1'>
            <DialogTitle>{t('修改密码')}</DialogTitle>
            <DialogDescription className='mt-0.5 text-[12px] text-subtle'>
              {t('修改密码后其他设备会话将失效，当前会话保留')}
            </DialogDescription>
          </div>
        </DialogHeader>
        <DialogBody className='gap-3.5'>
          {/* form 让浏览器的密码管理器能识别「旧密码 → 新密码」这一组 */}
          <form
            className='flex flex-col gap-3.5'
            onSubmit={event => { event.preventDefault(); submit() }}
            autoComplete='on'
          >
            <Field>
              <FieldLabel htmlFor='account-old-password' className='text-[12.5px] font-medium text-foreground'>
                {t('当前密码')}
              </FieldLabel>
              <Input
                id='account-old-password'
                type='password'
                autoComplete='current-password'
                placeholder={t('输入当前登录用的密码')}
                value={oldValue}
                disabled={busy}
                onChange={event => setOldValue(event.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor='account-new-password' className='text-[12.5px] font-medium text-foreground'>
                {t('新密码')}
              </FieldLabel>
              <Input
                id='account-new-password'
                type='password'
                autoComplete='new-password'
                placeholder={t('至少 8 位')}
                value={newValue}
                disabled={busy}
                onChange={event => setNewValue(event.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor='account-repeat-password' className='text-[12.5px] font-medium text-foreground'>
                {t('确认新密码')}
              </FieldLabel>
              <Input
                id='account-repeat-password'
                type='password'
                autoComplete='new-password'
                placeholder={t('再输入一次新密码')}
                value={repeat}
                disabled={busy}
                onChange={event => setRepeat(event.target.value)}
              />
            </Field>
          </form>
          {mismatch || password?.error ? (
            <div className='text-[12.5px] whitespace-pre-wrap text-destructive'>
              {mismatch ? t('两次输入的新密码不一致') : (password?.error || '')}
            </div>
          ) : null}
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button ref={cancelRef} variant='outline' onClick={() => closePasswordDialog()} disabled={busy}>
            {t('取消')}
          </Button>
          <Button onClick={submit} disabled={busy || mismatch || !oldValue || !newValue || !repeat}>
            {busy ? t('正在修改…') : t('修改密码')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/**
 * 「修改管理员账号」弹窗：当前密码 + 新账号名。
 */
export function UsernameDialog({
  currentUsername,
  dialog,
}: {
  currentUsername: string
  dialog: { busy: boolean; error: string } | null
}) {
  const cancelRef = React.useRef<HTMLButtonElement | null>(null)
  const [password, setPassword] = React.useState('')
  const [newName, setNewName] = React.useState('')
  const open = dialog !== null
  const busy = dialog?.busy === true

  React.useEffect(() => {
    if (open) {
      setPassword('')
      setNewName(currentUsername || '')
    } else {
      setPassword('')
      setNewName('')
    }
  }, [open, currentUsername])

  const trimmed = newName.trim()
  const unchanged = trimmed === currentUsername

  function submit(): void {
    if (busy || !password || !trimmed || unchanged) return
    void submitUsernameChange(password, trimmed)
  }

  return (
    <Dialog open={open} onOpenChange={next => { if (!next) closeUsernameDialog() }}>
      <DialogContent className='w-[min(430px,calc(100vw-48px))]' initialFocus={cancelRef}>
        <DialogHeader>
          <div className='min-w-0 flex-1'>
            <DialogTitle>{t('修改管理员账号')}</DialogTitle>
            <DialogDescription className='mt-0.5 text-[12px] text-subtle'>
              {t('修改账号名后其他设备会话将失效，当前会话保留；下次登录请使用新账号名')}
            </DialogDescription>
          </div>
        </DialogHeader>
        <DialogBody className='gap-3.5'>
          <form
            className='flex flex-col gap-3.5'
            onSubmit={event => { event.preventDefault(); submit() }}
            autoComplete='off'
          >
            <Field>
              <FieldLabel htmlFor='account-new-username' className='text-[12.5px] font-medium text-foreground'>
                {t('新管理员账号')}
              </FieldLabel>
              <Input
                id='account-new-username'
                type='text'
                maxLength={64}
                autoComplete='username'
                placeholder={t('请输入新的管理员账号（1-64 字符）')}
                value={newName}
                disabled={busy}
                onChange={event => setNewName(event.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor='account-rename-password' className='text-[12.5px] font-medium text-foreground'>
                {t('当前密码')}
              </FieldLabel>
              <Input
                id='account-rename-password'
                type='password'
                autoComplete='current-password'
                placeholder={t('输入当前登录密码以验证身份')}
                value={password}
                disabled={busy}
                onChange={event => setPassword(event.target.value)}
              />
            </Field>
          </form>
          {dialog?.error ? (
            <div className='text-[12.5px] whitespace-pre-wrap text-destructive'>
              {dialog.error}
            </div>
          ) : null}
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button ref={cancelRef} variant='outline' onClick={() => closeUsernameDialog()} disabled={busy}>
            {t('取消')}
          </Button>
          <Button onClick={submit} disabled={busy || !password || !trimmed || unchanged}>
            {busy ? t('正在修改…') : t('确认修改')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

