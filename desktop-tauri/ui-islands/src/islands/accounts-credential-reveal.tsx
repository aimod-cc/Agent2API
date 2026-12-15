/** 账号设置弹窗内按需「查看 / 复制凭证」组件（二次确认 + 默认打码 + 关闭即清）。 */

import * as React from 'react'
import {
  Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Field, FieldLabel, Input, InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput,
} from '@ui'
import { t } from '../i18n'
import { errorMessage, shared, toast } from './accounts-shared'
import { SettingGroup } from './accounts-settings-fields'

export type RevealedCredentialField = {
  key: string
  label: string
  value: string
}

async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch { /* 降级到 execCommand */ }
  try {
    const area = document.createElement('textarea')
    area.value = text
    area.style.position = 'fixed'
    area.style.opacity = '0'
    document.body.appendChild(area)
    area.select()
    const ok = document.execCommand('copy')
    document.body.removeChild(area)
    return ok
  } catch {
    return false
  }
}

export function AccountsCredentialReveal({ accountId, disabled }: {
  accountId: string
  disabled?: boolean
}) {
  const [fields, setFields] = React.useState<RevealedCredentialField[] | null>(null)
  const [visibleKeys, setVisibleKeys] = React.useState<Record<string, boolean>>({})
  const [confirmOpen, setConfirmOpen] = React.useState(false)
  const [requiresPassword, setRequiresPassword] = React.useState(false)
  const [password, setPassword] = React.useState('')
  const [errorText, setErrorText] = React.useState('')
  const [busy, setBusy] = React.useState(false)

  // 切换账号或卸载组件时立即清空内存中的明文凭证与密码草稿
  React.useEffect(() => {
    setFields(null)
    setVisibleKeys({})
    setConfirmOpen(false)
    setPassword('')
    setErrorText('')
    return () => {
      setFields(null)
      setVisibleKeys({})
      setPassword('')
    }
  }, [accountId])

  function clearRevealed(): void {
    setFields(null)
    setVisibleKeys({})
    setPassword('')
    setErrorText('')
  }

  async function openConfirm(): Promise<void> {
    const reveal = shared().workbuddyDesktop?.revealAccountCredentials
    if (!reveal) {
      toast(t('当前环境不支持查看凭证'), 'err')
      return
    }
    setBusy(true)
    setErrorText('')
    setPassword('')
    try {
      const probe = await reveal(accountId, { probe: true })
      setRequiresPassword(probe?.requiresPassword === true)
      setConfirmOpen(true)
    } catch (error) {
      toast(t('操作失败：{error}', { error: errorMessage(error) }), 'err')
    } finally {
      setBusy(false)
    }
  }

  async function submitReveal(event?: React.FormEvent): Promise<void> {
    if (event) event.preventDefault()
    const reveal = shared().workbuddyDesktop?.revealAccountCredentials
    if (!reveal || busy) return
    if (requiresPassword && !password) {
      setErrorText(t('请输入面板密码'))
      return
    }
    setBusy(true)
    setErrorText('')
    try {
      const result = await reveal(
        accountId,
        requiresPassword ? { password } : { confirm: true },
      )
      setFields(Array.isArray(result?.fields) ? result.fields : [])
      setVisibleKeys({})
      setPassword('')
      setConfirmOpen(false)
    } catch (error) {
      setErrorText(errorMessage(error))
    } finally {
      setBusy(false)
    }
  }

  async function handleCopy(field: RevealedCredentialField): Promise<void> {
    const ok = await copyText(field.value)
    if (ok) toast(t('已复制 {label}', { label: t(field.label) }))
    else toast(t('复制失败，请手动选中复制'), 'err')
  }

  function toggleVisible(key: string): void {
    setVisibleKeys(prev => ({ ...prev, [key]: !prev[key] }))
  }

  return <>
    <SettingGroup
      title={t('查看 / 复制凭证')}
      action={fields !== null ? (
        <Button type='button' variant='ghost' size='xs' className='acct-dlg-label-btn' onClick={clearRevealed}>{t('隐藏并清空')}</Button>
      ) : null}
    >
      {fields === null ? (
        <div className='acct-dlg-row'>
          <div className='acct-dlg-row-text'>
            <span className='acct-dlg-row-title'>{t('已存储的账号凭证')}</span>
            <span className='acct-dlg-row-desc'>{t('查看或复制明文凭证前需要二次确认，关闭弹窗后自动清空。')}</span>
          </div>
          <Button type='button' variant='outline' size='sm' disabled={disabled || busy} onClick={() => void openConfirm()}>
            {busy ? t('正在检查…') : t('查看 / 复制凭证')}
          </Button>
        </div>
      ) : fields.length === 0 ? (
        <div className='acct-dlg-row'>
          <span className='acct-dlg-row-desc'>{t('当前账号没有可查看的已存储凭证。')}</span>
        </div>
      ) : (
        fields.map(field => {
          const shown = visibleKeys[field.key] === true
          return (
            <Field key={field.key} className='acct-dlg-field'>
              <FieldLabel>{t(field.label)}</FieldLabel>
              <InputGroup>
                <InputGroupInput
                  className='mono'
                  type={shown ? 'text' : 'password'}
                  value={field.value}
                  readOnly
                  spellCheck={false}
                  autoComplete='off'
                />
                <InputGroupAddon align='inline-end'>
                  <InputGroupButton className='text-[11.5px]' onClick={() => toggleVisible(field.key)}>
                    {shown ? t('隐藏') : t('显示')}
                  </InputGroupButton>
                  <InputGroupButton className='text-[11.5px]' onClick={() => void handleCopy(field)}>
                    {t('复制')}
                  </InputGroupButton>
                </InputGroupAddon>
              </InputGroup>
            </Field>
          )
        })
      )}
    </SettingGroup>

    <Dialog open={confirmOpen} onOpenChange={open => { if (!open && !busy) { setConfirmOpen(false); setPassword(''); setErrorText('') } }}>
      <DialogContent overlayForceRender className='max-w-[420px]'>
        <DialogHeader>
          <DialogTitle>{t('确认查看账号凭证')}</DialogTitle>
        </DialogHeader>
        <form className='flex min-h-0 flex-1 flex-col' onSubmit={e => void submitReveal(e)}>
          <DialogBody>
            {requiresPassword ? (
              <Field className='acct-dlg-field'>
                <FieldLabel htmlFor='reveal-cred-password'>{t('面板登录密码')}</FieldLabel>
                <Input
                  id='reveal-cred-password'
                  type='password'
                  autoComplete='current-password'
                  autoFocus
                  placeholder={t('请输入面板密码以确认')}
                  value={password}
                  onChange={e => { setPassword(e.currentTarget.value); if (errorText) setErrorText('') }}
                  disabled={busy}
                />
                {errorText ? <p className='detail m-0 text-destructive'>{errorText}</p> : null}
              </Field>
            ) : (
              <div className='flex flex-col gap-2'>
                <p className='detail m-0'>{t('即将解密并临时展示该账号的明文凭证，请确认周围环境安全。关闭窗口后会自动清空。')}</p>
                {errorText ? <p className='detail m-0 text-destructive'>{errorText}</p> : null}
              </div>
            )}
          </DialogBody>
          <DialogFooter>
            <Button type='button' variant='outline' disabled={busy} onClick={() => { setConfirmOpen(false); setPassword(''); setErrorText('') }}>
              {t('取消')}
            </Button>
            <Button type='submit' disabled={busy}>
              {busy ? t('验证中…') : t('确认查看')}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </>
}
