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
  Input, Label, SearchInput, cn,
} from '@ui'
import { t } from '../i18n'
import { errorMessage, shared, type TagDefinition, type TagsSettings } from './accounts-shared'
import { allAccounts } from './accounts-data'
import { displayNameOf, providerOf } from './accounts-domain'
import { TAG_COLORS, saveTags, tagsSettings, tagBadgeVariant, modelTagKey } from './accounts-tags'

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

type TargetEntry = { key: string; label: string }

export function TagsDialog({ onClose }: { onClose: () => void }) {
  const initial = tagsSettings()
  const [definitions, setDefinitions] = React.useState<TagDefinition[]>(initial.definitions)
  const [accounts, setAccounts] = React.useState<Record<string, string[]>>(initial.accounts)
  const [providers, setProviders] = React.useState<Record<string, string[]>>(initial.providers)
  const [models, setModels] = React.useState<Record<string, string[]>>(initial.models)
  const [target, setTarget] = React.useState<TagTarget>('accounts')
  const [search, setSearch] = React.useState('')
  const [newName, setNewName] = React.useState('')
  const [newColor, setNewColor] = React.useState('blue')
  const [busy, setBusy] = React.useState(false)
  const [status, setStatus] = React.useState('')
  const [modelEntries, setModelEntries] = React.useState<TargetEntry[] | null>(null)

  // 模型列表来自模型管理视图（getModelManage / 模型管理页同一份数据源），
  // 打开弹窗时拉一次；拉不到时退回已绑定的模型键。
  React.useEffect(() => {
    let alive = true
    const api = shared().workbuddyDesktop
    Promise.resolve(api?.getModelManage?.()).then(view => {
      if (!alive) return
      const rows = (view?.models || [])
        .map(model => {
          const provider = String(model.provider || '')
          const id = String(model.id || '')
          return {
            key: modelTagKey(provider, id),
            label: provider ? `${id} · ${model.providerLabel || provider}` : id,
          }
        })
        .filter(row => row.key && row.key !== ':')
      setModelEntries(rows)
    }).catch(() => { if (alive) setModelEntries([]) })
    return () => { alive = false }
  }, [])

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

  const updateDefinition = (id: string, patch: Partial<TagDefinition>): void => {
    setDefinitions(definitions.map(tag => (tag.id === id ? { ...tag, ...patch } : tag)))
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

  // 各类目标的候选列表：账号取全部账号；提供商取快照的提供商表 + 账号里出现过的家；
  // 模型取模型管理清单（加上已绑定过、但清单里没有的键）。
  const targetEntries = React.useMemo((): TargetEntry[] => {
    if (target === 'accounts') {
      return allAccounts().map(account => ({ key: account.id, label: displayNameOf(account) || account.id }))
    }
    if (target === 'providers') {
      const seen = new Map<string, string>()
      const listed = shared().wbApp?.getState?.()?.accounts?.providers
      for (const item of Array.isArray(listed) ? listed : []) {
        if (item?.id) seen.set(String(item.id), String(item.label || item.id))
      }
      for (const account of allAccounts()) {
        const provider = providerOf(account)
        if (provider && !seen.has(provider)) seen.set(provider, provider)
      }
      for (const key of Object.keys(providers)) if (!seen.has(key)) seen.set(key, key)
      return [...seen.entries()].map(([key, label]) => ({ key, label }))
    }
    const seen = new Map<string, string>()
    for (const entry of modelEntries || []) seen.set(entry.key, entry.label)
    for (const key of Object.keys(models)) if (!seen.has(key)) seen.set(key, key)
    return [...seen.entries()].map(([key, label]) => ({ key, label }))
  }, [target, accounts, providers, models, modelEntries])

  const keyword = search.trim().toLowerCase()
  const shownEntries = keyword
    ? targetEntries.filter(entry => entry.label.toLowerCase().includes(keyword))
    : targetEntries

  return (
    <Dialog open onOpenChange={open => { if (!open && !busy) onClose() }}>
      <DialogContent className='max-w-[760px]'>
        <DialogHeader><DialogTitle>{t('标签管理')}</DialogTitle></DialogHeader>
        <DialogBody className='max-h-[72vh] overflow-y-auto'>
          <div className='flex flex-col gap-5'>
            <section>
              <Label className='mb-2 block'>{t('标签定义')}</Label>
              <div className='flex flex-col gap-2 mb-3'>
                {definitions.length === 0 ? (
                  <span className='text-subtle text-sm'>{t('还没有标签，先在下面新建一个')}</span>
                ) : definitions.map(tag => (
                  <div key={tag.id} className='flex items-center gap-2'>
                    <Input className='h-7 max-w-[180px]' maxLength={32} value={tag.name}
                      aria-label={t('标签名称')}
                      onChange={event => updateDefinition(tag.id, { name: event.currentTarget.value })} />
                    <div className='flex items-center gap-1'>
                      {TAG_COLORS.map(color => (
                        <button key={color.key} type='button' aria-label={color.label} title={color.label}
                          onClick={() => updateDefinition(tag.id, { color: color.key })}
                          className={cn('size-4 rounded-full border-2 transition-transform',
                            tag.color === color.key ? 'border-foreground scale-110' : 'border-transparent opacity-60 hover:opacity-100')}
                          style={{ background: color.hex }} />
                      ))}
                    </div>
                    <Badge variant={tagBadgeVariant(tag.color)} shape='tag' className='ml-1'>{tag.name}</Badge>
                    <Button variant='ghost' size='xs' className='text-muted-foreground hover:text-destructive'
                      onClick={() => removeDefinition(tag.id)}>{t('删除')}</Button>
                  </div>
                ))}
              </div>
              <div className='flex items-center gap-2'>
                <Input className='h-7 max-w-[180px]' maxLength={32} placeholder={t('标签名称')}
                  value={newName} onChange={event => setNewName(event.currentTarget.value)} />
                <div className='flex items-center gap-1'>
                  {TAG_COLORS.map(color => (
                    <button key={color.key} type='button' aria-label={color.label} title={color.label}
                      onClick={() => setNewColor(color.key)}
                      className={cn('size-4 rounded-full border-2 transition-transform',
                        newColor === color.key ? 'border-foreground scale-110' : 'border-transparent opacity-60 hover:opacity-100')}
                      style={{ background: color.hex }} />
                  ))}
                </div>
                <Button variant='outline' size='sm' disabled={!newName.trim()} onClick={addDefinition}>
                  {t('添加标签')}
                </Button>
              </div>
            </section>

            <section>
              <div className='flex items-center gap-2 mb-2 flex-wrap'>
                <Label>{t('绑定标签')}</Label>
                <div className='flex items-center gap-1'>
                  {(['accounts', 'providers', 'models'] as TagTarget[]).map(kind => (
                    <Button key={kind} size='xs' variant={target === kind ? 'default' : 'outline'}
                      onClick={() => { setTarget(kind); setSearch('') }}>{targetLabel(kind)}</Button>
                  ))}
                </div>
                <SearchInput className='ml-auto w-[180px]' value={search} onValueChange={setSearch}
                  placeholder={t('搜索')} aria-label={t('搜索')} />
              </div>
              {definitions.length === 0 ? (
                <div className='text-subtle text-sm'>{t('先创建标签，再给对象绑定')}</div>
              ) : shownEntries.length === 0 ? (
                <div className='text-subtle text-sm'>{t('当前没有可绑定的对象')}</div>
              ) : (
                <div className='flex flex-col gap-2'>
                  {shownEntries.map(entry => {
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
                                className={cn('rounded-xs border px-2 py-0 text-[11px] transition-opacity',
                                  on ? 'opacity-100' : 'opacity-40 hover:opacity-70')}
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