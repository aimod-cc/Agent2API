/**
 * 标签管理弹窗：维护标签定义（名称 + 颜色），并给账号 / 提供商 / 模型绑定标签。
 *
 * 数据由 `/api/tags` 整份读写（见 `accounts-tags.ts` 与后端 `config::tags`）。
 * 弹窗内所有改动都先在本地草稿里累积，点「保存」才整份提交 —— 与提供商分组
 * 设置同一取舍：中途关掉不落半成品。
 */
import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Input, Label, cn,
} from '@ui'
import { t } from '../i18n'
import { errorMessage, type TagDefinition, type TagsSettings } from './accounts-shared'
import { allAccounts } from './accounts-data'
import { displayNameOf, providerOf } from './accounts-domain'
import { TAG_COLORS, saveTags, tagsSettings, tagBadgeVariant } from './accounts-tags'

/** 把草稿整份归一成 TagsSettings（只保留已定义的标签 id 绑定）。 */
function normalizeDraft(definitions: TagDefinition[], accounts: Record<string, string[]>,
  providers: Record<string, string[]>, models: Record<string, string[]>): TagsSettings {
  const known = new Set(definitions.map(tag => tag.id))
  const clean = (map: Record<string, string[]>): Record<string, string[]> => {
    const out: Record<string, string[]> = {}
    for (const [target, ids] of Object.entries(map)) {
      const kept = ids.filter(id => known.has(id))
      if (kept.length) out[target] = kept
    }
    return out
  }
  return { definitions, accounts: clean(accounts), providers: clean(providers), models: clean(models) }
}

type TagTarget = 'accounts' | 'providers' | 'models'

/** 目标按钮的展示名：用字面量 t() 保证 i18n 扫描器能提取键。 */
function targetLabel(kind: TagTarget): string {
  if (kind === 'accounts') return t('账号')
  if (kind === 'providers') return t('提供商')
  return t('模型')
}

export function TagsDialog({ onClose }: { onClose: () => void }) {
  const initial = tagsSettings()
  const [definitions, setDefinitions] = React.useState<TagDefinition[]>(initial.definitions)
  const [accounts, setAccounts] = React.useState<Record<string, string[]>>(initial.accounts)
  const [providers, setProviders] = React.useState<Record<string, string[]>>(initial.providers)
  const [models, setModels] = React.useState<Record<string, string[]>>(initial.models)
  const [target, setTarget] = React.useState<TagTarget>('accounts')
  const [newName, setNewName] = React.useState('')
  const [newColor, setNewColor] = React.useState('blue')
  const [busy, setBusy] = React.useState(false)
  const [status, setStatus] = React.useState('')

  const bindingsOf = (kind: TagTarget): Record<string, string[]> =>
    kind === 'accounts' ? accounts : kind === 'providers' ? providers : models
  const setBindings = (kind: TagTarget, next: Record<string, string[]>): void => {
    if (kind === 'accounts') setAccounts(next)
    else if (kind === 'providers') setProviders(next)
    else setModels(next)
  }

  const toggleBinding = (kind: TagTarget, key: string, tagId: string): void => {
    const current = bindingsOf(kind)
    const ids = current[key] || []
    const next = ids.includes(tagId) ? ids.filter(id => id !== tagId) : [...ids, tagId]
    const map = { ...current }
    if (next.length) map[key] = next
    else delete map[key]
    setBindings(kind, map)
  }

  const addDefinition = (): void => {
    const name = newName.trim()
    if (!name) return
    if (definitions.some(tag => tag.name.toLowerCase() === name.toLowerCase())) {
      setStatus(t('已存在同名标签「{name}」', { name }))
      return
    }
    const id = `tag-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
    setDefinitions([...definitions, { id, name, color: newColor }])
    setNewName('')
    setStatus('')
  }

  const removeDefinition = (id: string): void => {
    setDefinitions(definitions.filter(tag => tag.id !== id))
    const drop = (map: Record<string, string[]>): Record<string, string[]> => {
      const out: Record<string, string[]> = {}
      for (const [key, ids] of Object.entries(map)) {
        const kept = ids.filter(tagId => tagId !== id)
        if (kept.length) out[key] = kept
      }
      return out
    }
    setAccounts(drop(accounts))
    setProviders(drop(providers))
    setModels(drop(models))
  }

  const save = async (): Promise<void> => {
    setBusy(true)
    setStatus('')
    try {
      const ok = await saveTags(normalizeDraft(definitions, accounts, providers, models))
      if (ok) { onClose(); return }
      setStatus(t('保存标签失败，请重试'))
    } catch (error) {
      setStatus(t('保存标签失败：{message}', { message: errorMessage(error) }))
    } finally {
      setBusy(false)
    }
  }

  // 目标列表：账号用全部账号（展示名），提供商 / 模型暂用已出现过的绑定键 + 现有条目。
  const targetEntries = React.useMemo((): Array<{ key: string; label: string }> => {
    if (target === 'accounts') {
      return allAccounts().map(account => ({ key: account.id, label: displayNameOf(account) || account.id }))
    }
    if (target === 'providers') {
      const seen = new Map<string, string>()
      for (const account of allAccounts()) {
        const provider = providerOf(account)
        if (provider && !seen.has(provider)) {
          seen.set(provider, String((account as Record<string, unknown>).providerLabel || provider))
        }
      }
      for (const key of Object.keys(providers)) if (!seen.has(key)) seen.set(key, key)
      return [...seen.entries()].map(([key, label]) => ({ key, label }))
    }
    const entries = new Map<string, string>()
    for (const key of Object.keys(models)) entries.set(key, key)
    return [...entries.entries()].map(([key, label]) => ({ key, label }))
  }, [target, accounts, providers, models])

  return (
    <Dialog open onOpenChange={open => { if (!open && !busy) onClose() }}>
      <DialogContent className='max-w-[720px]'>
        <DialogHeader><DialogTitle>{t('标签管理')}</DialogTitle></DialogHeader>
        <DialogBody className='max-h-[70vh] overflow-y-auto'>
          <div className='flex flex-col gap-4'>
            <section>
              <Label className='mb-2 block'>{t('标签定义')}</Label>
              <div className='flex flex-wrap gap-2 mb-2'>
                {definitions.length === 0 ? (
                  <span className='text-subtle text-sm'>{t('还没有标签，先在下面新建一个')}</span>
                ) : definitions.map(tag => (
                  <Badge key={tag.id} variant={tagBadgeVariant(tag.color)} shape='tag' className='gap-1'>
                    {tag.name}
                    <button type='button' aria-label={t('删除标签 {name}', { name: tag.name })}
                      className='ml-1 opacity-70 hover:opacity-100' onClick={() => removeDefinition(tag.id)}>×</button>
                  </Badge>
                ))}
              </div>
              <div className='flex items-center gap-2'>
                <Input className='max-w-[200px]' maxLength={32} placeholder={t('标签名称')}
                  value={newName} onChange={event => setNewName(event.currentTarget.value)} />
                <div className='flex items-center gap-1'>
                  {TAG_COLORS.map(color => (
                    <button key={color.key} type='button' aria-label={color.label}
                      title={color.label} onClick={() => setNewColor(color.key)}
                      className={cn('size-5 rounded-full border-2',
                        newColor === color.key ? 'border-foreground' : 'border-transparent')}
                      style={{ background: color.hex }} />
                  ))}
                </div>
                <Button variant='outline' size='sm' disabled={!newName.trim()} onClick={addDefinition}>
                  {t('添加标签')}
                </Button>
              </div>
            </section>

            <section>
              <div className='flex items-center gap-2 mb-2'>
                <Label>{t('绑定标签')}</Label>
                <div className='flex items-center gap-1'>
                  {(['accounts', 'providers', 'models'] as TagTarget[]).map(kind => (
                    <Button key={kind} size='xs' variant={target === kind ? 'default' : 'outline'}
                      onClick={() => setTarget(kind)}>{targetLabel(kind)}</Button>
                  ))}
                </div>
              </div>
              {definitions.length === 0 ? (
                <div className='text-subtle text-sm'>{t('先创建标签，再给对象绑定')}</div>
              ) : targetEntries.length === 0 ? (
                <div className='text-subtle text-sm'>{t('当前没有可绑定的对象')}</div>
              ) : (
                <div className='flex flex-col gap-2'>
                  {targetEntries.slice(0, 100).map(entry => {
                    const bound = bindingsOf(target)[entry.key] || []
                    return (
                      <div key={entry.key} className='flex items-center gap-2 flex-wrap'>
                        <span className='text-sm truncate max-w-[220px]' title={entry.label}>{entry.label}</span>
                        <div className='flex flex-wrap gap-1'>
                          {definitions.map(tag => {
                            const on = bound.includes(tag.id)
                            return (
                              <button key={tag.id} type='button' onClick={() => toggleBinding(target, entry.key, tag.id)}
                                aria-pressed={on}
                                className={cn('rounded-xs border px-2 py-0 text-[11px]',
                                  on ? 'opacity-100' : 'opacity-40')}
                                style={{ borderColor: TAG_COLORS.find(c => c.key === tag.color)?.hex }}>
                                {tag.name}
                              </button>
                            )
                          })}
                        </div>
                      </div>
                    )
                  })}
                </div>
              )}
            </section>
            {status ? <div className='text-destructive text-sm'>{status}</div> : null}
          </div>
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
          <Button disabled={busy} onClick={() => void save()}>{busy ? t('保存中…') : t('保存')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}