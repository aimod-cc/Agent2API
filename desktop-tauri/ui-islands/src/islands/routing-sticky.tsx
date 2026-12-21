import * as React from 'react'
import {
  Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  Empty, SearchInput, Spinner, confirmDialog,
} from '@ui'
import { t } from '../i18n'
import {
  bridge, errorMessage, notify,
  type StickyCandidate, type StickyCandidatesResponse, type StickyEntry,
} from './routing-types'
import { loadWorkspace } from './routing-state'
import { formatDuration, RouteIcon, stickyLabel, timeText } from './routing-ui'

const STICKY_PAGE_SIZE = 50

function stickyKeyLabel(apiKeyName?: string | null, apiKeyId?: string | null): string {
  return apiKeyName?.trim() || apiKeyId?.trim() || t('默认 Key')
}

function candidateStateBadge(item: StickyCandidate): { variant: 'brand' | 'success' | 'warning' | 'secondary' | 'destructive'; label: string } {
  if (item.current) return { variant: 'brand', label: t('当前绑定') }
  if (item.state === 'usable') return { variant: 'success', label: t('可用') }
  if (item.state === 'cooldown') return { variant: 'warning', label: t('限流冷却中') }
  if (item.state === 'limiter-deprioritized') return { variant: 'warning', label: t('降级兜底中') }
  if (item.state === 'limiter-blocked') return { variant: 'secondary', label: t('限制器拦截') }
  if (item.state === 'disabled') return { variant: 'secondary', label: t('已禁用') }
  if (item.state === 'no-credentials') return { variant: 'secondary', label: t('无凭证') }
  return { variant: 'destructive', label: t('模型不可用') }
}

function StickyRebindDialog({
  entry,
  onClose,
  onRebound,
}: {
  entry: StickyEntry
  onClose(): void
  onRebound(): Promise<void>
}) {
  const [data, setData] = React.useState<StickyCandidatesResponse | null>(null)
  const [loading, setLoading] = React.useState(true)
  const [submitting, setSubmitting] = React.useState(false)
  const [search, setSearch] = React.useState('')
  const [selectedId, setSelectedId] = React.useState('')
  const [collapsedProviders, setCollapsedProviders] = React.useState<Record<string, boolean>>({})
  const [error, setError] = React.useState('')

  const loadCandidates = React.useCallback(async () => {
    setLoading(true)
    setError('')
    try {
      const result = await bridge().getRoutingStickyCandidates(entry.id)
      setData(result)
      setSelectedId(current => {
        if (current && result.candidates.some(item => item.candidateId === current && item.selectable)) {
          return current
        }
        return ''
      })
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setLoading(false)
    }
  }, [entry.id])

  React.useEffect(() => { void loadCandidates() }, [loadCandidates])

  const filtered = React.useMemo(() => {
    const query = search.trim().toLowerCase()
    const list = data?.candidates ?? []
    if (!query) return list
    return list.filter(item =>
      `${item.providerLabel} ${item.provider} ${item.accountName} ${item.targetModel} ${item.reason}`
        .toLowerCase()
        .includes(query),
    )
  }, [data, search])

  const groups = React.useMemo(() => {
    const map = new Map<string, { provider: string; providerLabel: string; items: StickyCandidate[] }>()
    for (const item of filtered) {
      const existing = map.get(item.provider)
      if (existing) {
        existing.items.push(item)
      } else {
        map.set(item.provider, { provider: item.provider, providerLabel: item.providerLabel, items: [item] })
      }
    }
    return Array.from(map.values())
  }, [filtered])

  const hasSearch = Boolean(search.trim())
  const allCollapsed = groups.length > 0 && groups.every(group => Boolean(collapsedProviders[group.provider]))
  const toggleAllGroups = () => {
    setCollapsedProviders(prev => {
      const next = { ...prev }
      for (const group of groups) {
        if (allCollapsed) delete next[group.provider]
        else next[group.provider] = true
      }
      return next
    })
  }

  const selectedCandidate = (data?.candidates ?? []).find(item => item.candidateId === selectedId)
  const canConfirm = Boolean(
    !loading
    && !submitting
    && selectedCandidate
    && selectedCandidate.selectable
    && !selectedCandidate.current
    && !data?.notice,
  )

  const submit = async () => {
    if (!canConfirm || !selectedCandidate) return
    setSubmitting(true)
    setError('')
    try {
      const result = await bridge().rebindRoutingSticky({
        id: entry.id,
        candidateId: selectedCandidate.candidateId,
      })
      notify(t('已改绑到 {provider} · {account}', {
        provider: result.providerLabel,
        account: result.accountName,
      }))
      await onRebound()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setSubmitting(false)
    }
  }

  const keyLabel = stickyKeyLabel(data?.apiKeyName ?? entry.apiKeyName, data?.apiKeyId ?? entry.apiKeyId)

  return <Dialog open onOpenChange={open => { if (!open && !submitting) onClose() }}>
    <DialogContent className='w-[min(680px,calc(100vw-48px))] max-h-[min(86vh,760px)]'>
      <DialogHeader>
        <RouteIcon name='route' />
        <DialogTitle>{t('强制改绑会话粘滞')}</DialogTitle>
        <Button variant='ghost' size='sm' disabled={loading || submitting} onClick={() => void loadCandidates()}>{t('刷新')}</Button>
      </DialogHeader>
      <DialogBody className='flex min-h-0 flex-col gap-3 overflow-hidden'>
        <div className='shrink-0 space-y-2.5'>
          <div className='routing-rebind-summary'>
            <div className='routing-rebind-meta'>
              <span>{t('原请求模型')}</span>
              <b>{entry.model}</b>
              {data?.groupName ? <Badge variant='info' shape='tag'>{t('路由组：{name}', { name: data.groupName })}</Badge> : null}
            </div>
            <div className='routing-rebind-meta'>
              <span>{t('当前绑定')}</span>
              <b>{entry.providerLabel} · {entry.accountName}</b>
            </div>
            <div className='routing-rebind-meta'>
              <span>{t('网关 Key')}</span>
              <Badge variant='outline' shape='tag'>{keyLabel}</Badge>
              {data?.keyStatus === 'disabled' ? <Badge variant='warning' shape='tag'>{t('已禁用')}</Badge> : null}
              {data?.keyStatus === 'missing' ? <Badge variant='destructive' shape='tag'>{t('已删除')}</Badge> : null}
            </div>
          </div>
          <p className='text-xs text-muted-foreground'>
            {t('仅展示该会话网关 Key 权限内且支持原请求模型（原生或模型映射）的提供商与账号。改绑后新账号侧上下文缓存将重新建立。')}
          </p>
          {data?.notice ? <p role='alert' className='rounded-md bg-warning-soft p-3 text-xs text-warning'>{data.notice}</p> : null}
          <div className='routing-rebind-toolbar'>
            <SearchInput
              className='min-w-0 flex-1'
              placeholder={t('搜索提供商、账号或映射目标模型')}
              aria-label={t('搜索提供商、账号或映射目标模型')}
              value={search}
              onValueChange={setSearch}
            />
            {!loading && groups.length > 1 ? (
              <Button
                variant='outline'
                size='sm'
                className='shrink-0'
                disabled={hasSearch}
                onClick={toggleAllGroups}
              >
                {allCollapsed ? t('展开全部') : t('折叠全部')}
              </Button>
            ) : null}
          </div>
        </div>
        <div className='routing-rebind-list'>
          {loading ? <div className='routing-rebind-loading'><Spinner /><span>{t('正在加载可改绑账号…')}</span></div> : null}
          {!loading && groups.map(group => {
            const selectableCount = group.items.filter(item => item.selectable).length
            const isOpen = hasSearch || !collapsedProviders[group.provider]
            return <Collapsible
              key={group.provider}
              open={isOpen}
              onOpenChange={open => {
                if (hasSearch) return
                setCollapsedProviders(prev => {
                  const next = { ...prev }
                  if (open) delete next[group.provider]
                  else next[group.provider] = true
                  return next
                })
              }}
              className='routing-rebind-group'
            >
              <CollapsibleTrigger className='routing-rebind-group-head'>
                <RouteIcon name='chevronDown' size={13} />
                <b>{group.providerLabel}</b>
                <span>{t('{selectable} / {total} 可选', { selectable: selectableCount, total: group.items.length })}</span>
              </CollapsibleTrigger>
              <CollapsibleContent className='routing-rebind-group-items'>
                {group.items.map(item => {
                  const badge = candidateStateBadge(item)
                  const isSelected = selectedId === item.candidateId
                  const disabled = !item.selectable || item.current || submitting
                  return <button
                    type='button'
                    key={item.candidateId}
                    disabled={disabled}
                    aria-pressed={isSelected}
                    className={`routing-rebind-item${isSelected ? ' is-selected' : ''}${item.current ? ' is-current' : ''}${!item.selectable ? ' is-disabled' : ''}`}
                    onClick={() => { if (!disabled) setSelectedId(item.candidateId) }}
                  >
                    <span className={`routing-rebind-radio${isSelected ? ' is-checked' : ''}`} aria-hidden='true' />
                    <div className='routing-rebind-item-main'>
                      <div className='routing-rebind-item-title'>
                        <b>{item.accountName}</b>
                        {item.viaMapping ? <Badge variant='info' shape='tag'>{t('映射 → {model}', { model: item.targetModel })}</Badge>
                          : item.targetModel !== entry.model ? <Badge variant='secondary' shape='tag'>{item.targetModel}</Badge> : null}
                      </div>
                      {item.reason && (!item.selectable || item.state === 'cooldown' || item.state === 'limiter-deprioritized') ? <span className='routing-rebind-item-reason'>{item.reason}</span> : null}
                    </div>
                    <Badge variant={badge.variant} shape='tag'>{badge.label}</Badge>
                  </button>
                })}
              </CollapsibleContent>
            </Collapsible>
          })}
          {!loading && !groups.length ? <Empty>{search ? t('没有匹配的候选账号') : t('当前没有可供改绑的兼容账号')}</Empty> : null}
        </div>
        {error ? <p role='alert' className='shrink-0 text-xs text-destructive'>{error}</p> : null}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={submitting} onClick={onClose}>{t('取消')}</Button>
        <Button disabled={!canConfirm} onClick={() => void submit()}>
          {submitting ? t('正在改绑…') : t('确认改绑')}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
}

export function RoutingStickyDialog({ model, onClose }: { model: string; onClose(): void }) {
  const [entries, setEntries] = React.useState<StickyEntry[]>([])
  const [mode, setMode] = React.useState('')
  const [now, setNow] = React.useState(Date.now())
  const [offset, setOffset] = React.useState(0)
  const [search, setSearch] = React.useState('')
  const [shown, setShown] = React.useState(STICKY_PAGE_SIZE)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [rebindTarget, setRebindTarget] = React.useState<StickyEntry | null>(null)
  const load = React.useCallback(async () => {
    try {
      const result = await bridge().getRoutingSticky(model || undefined)
      setEntries(result.entries)
      setMode(result.sticky)
      setOffset(result.now - Date.now())
      setNow(result.now)
      setError('')
    } catch (error) { setError(errorMessage(error)) }
  }, [model])
  React.useEffect(() => { setShown(STICKY_PAGE_SIZE) }, [model, search])
  React.useEffect(() => { void load() }, [load])
  React.useEffect(() => {
    const timer = window.setInterval(() => { if (!document.hidden) setNow(Date.now() + offset) }, 1000)
    return () => window.clearInterval(timer)
  }, [offset])
  const active = entries.filter(entry => entry.expiresAt > now)
  const visible = active.filter(entry => `${entry.model} ${entry.accountName} ${entry.providerLabel} ${entry.source} ${entry.keyPreview} ${entry.apiKeyName ?? ''} ${entry.apiKeyId ?? ''}`.toLowerCase().includes(search.toLowerCase()))
  const displayed = visible.slice(0, shown)
  const clear = async (entry?: StickyEntry) => {
    if (busy) return
    if (!entry && !await confirmDialog(model
      ? t('解除这个模型的全部会话粘滞。不会终止在途请求，之后的请求会重新选路。')
      : t('解除所有模型的全部会话粘滞。不会终止在途请求，之后的请求会重新选路。'), {
      title: t('清除会话粘滞'), confirmText: t('全部解除'),
    })) return
    setBusy(true)
    try {
      const result = await bridge().clearRoutingSticky(entry ? { id: entry.id, model: entry.model } : model ? { model } : { all: true })
      setEntries(current => entry ? current.filter(item => item.id !== entry.id) : [])
      notify(t('已解除 {n} 条会话粘滞', { n: result.cleared }))
      await load()
      await loadWorkspace(true)
    } catch (error) { setError(errorMessage(error)) }
    finally { setBusy(false) }
  }
  return <>
    <Dialog open onOpenChange={open => { if (!open && !busy && !rebindTarget) onClose() }}><DialogContent className='w-[min(860px,calc(100vw-48px))]'>
      <DialogHeader><RouteIcon name='route' /><DialogTitle>{t('会话粘滞')} · {model || t('全部模型')}</DialogTitle><Button variant='ghost' size='sm' disabled={busy} onClick={() => void load()}>{t('刷新')}</Button></DialogHeader>
      <DialogBody>
        <div className='flex flex-wrap items-center gap-2'><Badge variant='brand' shape='tag'>{t('粘性：{mode}', { mode: stickyLabel(mode) })}</Badge><span className='text-xs text-muted-foreground'>{t('{n} 条活跃绑定', { n: active.length })}</span></div>
        <p className='text-xs text-muted-foreground'>{t('解除只清除网关的账号绑定，不删除聊天历史、不关闭粘性设置；强制改绑可将该会话直接切换到同一 Key 权限内支持原模型的其他账号。')}</p>
        {mode === 'off' || mode === 'turn' ? <p className='rounded-md bg-warning-soft p-3 text-xs text-warning'>{t('当前档位不保留跨请求粘滞，因此没有活跃绑定。')}</p> : null}
        <SearchInput
          placeholder={t('搜索模型、账号、网关 Key 或会话来源')}
          aria-label={t('搜索模型、账号、网关 Key 或会话来源')}
          value={search}
          onValueChange={setSearch}
        />
        <div className='routing-sticky-list'>{displayed.map(entry => <div className='routing-sticky-row' key={entry.id}>
          <span className='routing-sticky-mark'><RouteIcon name='route' size={20} /></span><div className='routing-sticky-info'><b>{entry.accountName}</b><span>{entry.providerLabel} · {entry.model}</span><div><Badge variant='secondary' shape='tag'>{entry.source === 'content-hash' ? t('内容哈希') : entry.source}</Badge><Badge variant='outline' shape='tag'>{t('Key：{name}', { name: stickyKeyLabel(entry.apiKeyName, entry.apiKeyId) })}</Badge><code>{entry.keyPreview}</code><span>{t('命中 {n} 次', { n: entry.hits })}</span></div><span>{t('最近使用：{time}', { time: timeText(entry.lastSeen) })}</span></div>
          <div className='routing-sticky-time'><b>{formatDuration(entry.expiresAt - now)}</b><span>{t('后过期')}</span></div>
          <div className='routing-sticky-actions'>
            <Button variant='outline' size='sm' disabled={busy} onClick={() => setRebindTarget(entry)}>{t('强制改绑')}</Button>
            <Button variant='outline' size='sm' disabled={busy} onClick={() => void clear(entry)}>{t('解除')}</Button>
          </div>
        </div>)}
          {visible.length > displayed.length ? <div className='flex justify-center py-2'>
            <Button variant='ghost' size='sm' onClick={() => setShown(count => count + STICKY_PAGE_SIZE)}>
              {t('加载更多（已显示 {shown} / {total}）', { shown: displayed.length, total: visible.length })}
            </Button>
          </div> : null}
          {!visible.length ? <Empty>{search ? t('没有匹配的会话') : t('当前视图没有活跃会话粘滞')}</Empty> : null}
        </div>
        {error ? <p role='alert' className='shrink-0 text-xs text-destructive'>{error}</p> : null}
      </DialogBody><DialogFooter><Button variant='destructive' className='mr-auto' disabled={busy || !active.length} onClick={() => void clear()}>{model ? t('解除当前模型全部粘滞') : t('解除全部粘滞')}</Button><Button disabled={busy} onClick={onClose}>{t('完成')}</Button></DialogFooter>
    </DialogContent></Dialog>
    {rebindTarget ? <StickyRebindDialog
      entry={rebindTarget}
      onClose={() => setRebindTarget(null)}
      onRebound={async () => {
        setRebindTarget(null)
        await load()
        await loadWorkspace(true)
      }}
    /> : null}
  </>
}
