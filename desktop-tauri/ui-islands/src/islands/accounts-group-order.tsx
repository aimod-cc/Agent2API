import * as React from 'react'
import { createPortal } from 'react-dom'
import {
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  cn,
} from '@ui'
import { t } from '../i18n'
import { byPriorityOrder, providerOf } from './accounts-domain'
import {
  PROVIDER_GROUP_COLORS,
  allAccounts,
  providerGroupColorHex,
  providerGroups,
  providerSummaryList,
  reorderQueue,
  saveProviderGroups,
} from './accounts-data'
import { shared, toast, type ProviderCustomGroup } from './accounts-shared'
import { useProviderIcon } from './provider-icon'

type OrderDragRef = {
  provider: string
  label: string
  pointerId: number
  startX: number
  startY: number
  lastX: number
  lastY: number
  active: boolean
  slot: number
  frame: number
}

type OrderDragView = {
  provider: string
  label: string
  slot: number
  targetProvider: string
  after: boolean
  x: number
  y: number
}

const DRAG_THRESHOLD = 4
const UNGROUPED_VALUE = '__ungrouped__'

const GRIP_ICON = (
  <svg viewBox='0 0 24 24' width={14} height={14} fill='currentColor' aria-hidden='true' className='block'>
    <circle cx='9' cy='6' r='1.6' />
    <circle cx='15' cy='6' r='1.6' />
    <circle cx='9' cy='12' r='1.6' />
    <circle cx='15' cy='12' r='1.6' />
    <circle cx='9' cy='18' r='1.6' />
    <circle cx='15' cy='18' r='1.6' />
  </svg>
)

function insertionIndex(others: HTMLElement[], clientY: number): number {
  for (let index = 0; index < others.length; index += 1) {
    const rect = others[index].getBoundingClientRect()
    if (clientY < rect.top + rect.height / 2) return index
  }
  return others.length
}

function ProviderBadgeIcon({ provider, label }: { provider: string; label: string }) {
  const { src, onError } = useProviderIcon(provider)
  if (src) {
    return <img src={src} alt='' loading='lazy' onError={onError} className='size-4 flex-none rounded-[3px] object-contain' />
  }
  return (
    <span className='inline-flex size-4 flex-none items-center justify-center rounded-[3px] bg-surface-3 text-[10px] font-bold text-muted-foreground'>
      {String(label || '?').trim().slice(0, 1).toUpperCase()}
    </span>
  )
}

function sameGroups(a: ProviderCustomGroup[], b: ProviderCustomGroup[]): boolean {
  if (a.length !== b.length) return false
  return a.every((item, idx) => item.id === b[idx].id && item.name === b[idx].name && item.color === b[idx].color)
}

function sameAssignments(a: Record<string, string>, b: Record<string, string>): boolean {
  const keysA = Object.keys(a).filter(key => Boolean(a[key]))
  const keysB = Object.keys(b).filter(key => Boolean(b[key]))
  if (keysA.length !== keysB.length) return false
  return keysA.every(key => a[key] === b[key])
}

export function AccountsGroupOrder({
  focusProvider,
  onClose,
}: {
  focusProvider?: string
  onClose: () => void
}) {
  const initial = React.useMemo(() => {
    const accounts = allAccounts().slice().sort(byPriorityOrder)
    const counts = new Map<string, number>()
    const order: string[] = []
    for (const account of accounts) {
      const provider = providerOf(account)
      if (!counts.has(provider)) order.push(provider)
      counts.set(provider, (counts.get(provider) || 0) + 1)
    }
    for (const summary of providerSummaryList()) {
      if (!counts.has(summary.id)) {
        order.push(summary.id)
        counts.set(summary.id, summary.count)
      }
    }
    const saved = providerGroups()
    return {
      order,
      counts,
      groups: saved.groups.map(group => ({ ...group })),
      assignments: { ...saved.assignments },
    }
  }, [])

  const [providers, setProviders] = React.useState<string[]>(() => initial.order)
  const [groups, setGroups] = React.useState<ProviderCustomGroup[]>(() => initial.groups)
  const [assignments, setAssignments] = React.useState<Record<string, string>>(() => initial.assignments)
  const [newName, setNewName] = React.useState('')
  const [newColor, setNewColor] = React.useState('blue')
  const [editingGroupId, setEditingGroupId] = React.useState<string | null>(null)
  const [editingName, setEditingName] = React.useState('')
  const [busy, setBusy] = React.useState(false)
  const [dragView, setDragView] = React.useState<OrderDragView | null>(null)

  const listScrollRef = React.useRef<HTMLDivElement | null>(null)
  const listRef = React.useRef<HTMLDivElement | null>(null)
  const dragRef = React.useRef<OrderDragRef | null>(null)
  const justDraggedRef = React.useRef(false)
  const busyRef = React.useRef(busy)
  busyRef.current = busy

  const labelOf = React.useCallback((provider: string) => t(shared().wbProviders?.labelOf?.(provider) || provider), [])

  const moveTo = React.useCallback((from: number, to: number) => {
    setProviders(previous => {
      const clamped = Math.max(0, Math.min(previous.length - 1, to))
      if (from < 0 || from >= previous.length || clamped === from) return previous
      const next = [...previous]
      const [moved] = next.splice(from, 1)
      next.splice(clamped, 0, moved)
      return next
    })
  }, [])

  const orderDirty = providers.some((provider, index) => provider !== initial.order[index])
  const groupsDirty = !sameGroups(groups, initial.groups) || !sameAssignments(assignments, initial.assignments)
  const dirty = orderDirty || groupsDirty

  const providerCountByGroup = React.useMemo(() => {
    const map = new Map<string, number>()
    for (const provider of providers) {
      const gid = assignments[provider]
      if (gid && groups.some(group => group.id === gid)) {
        map.set(gid, (map.get(gid) || 0) + 1)
      }
    }
    return map
  }, [providers, assignments, groups])

  React.useEffect(() => {
    const computeSlot = (current: OrderDragRef): OrderDragView | null => {
      const list = listRef.current
      if (!list) return null
      const rows = [...list.querySelectorAll<HTMLElement>('[data-order-provider]')]
      const others = rows.filter(row => row.dataset.orderProvider !== current.provider)
      if (!others.length) return null
      const slot = insertionIndex(others, current.lastY)
      const after = slot >= others.length
      const target = after ? others[others.length - 1] : others[slot]
      const targetProvider = target.dataset.orderProvider || ''
      current.slot = slot
      return {
        provider: current.provider,
        label: current.label,
        slot,
        targetProvider,
        after,
        x: current.lastX,
        y: current.lastY,
      }
    }

    const stepAutoScroll = () => {
      const current = dragRef.current
      const body = listScrollRef.current
      if (!current || !current.active) return
      if (body && body.scrollHeight > body.clientHeight) {
        const rect = body.getBoundingClientRect()
        const topEdge = rect.top + 36
        const bottomEdge = rect.bottom - 36
        let delta = 0
        if (current.lastY < topEdge && body.scrollTop > 0) {
          delta = -Math.max(4, Math.round(Math.min(80, topEdge - current.lastY) / 4))
        } else if (current.lastY > bottomEdge && body.scrollTop + body.clientHeight < body.scrollHeight) {
          delta = Math.max(4, Math.round(Math.min(80, current.lastY - bottomEdge) / 4))
        }
        if (delta !== 0) {
          body.scrollTop += delta
          const view = computeSlot(current)
          if (view) setDragView(view)
        }
      }
      current.frame = requestAnimationFrame(stepAutoScroll)
    }

    const cleanup = (drop: boolean) => {
      const current = dragRef.current
      if (!current) return
      dragRef.current = null
      cancelAnimationFrame(current.frame)
      document.body.classList.remove('queue-dragging')
      const finalView = drop && current.active ? computeSlot(current) : null
      setDragView(null)
      if (!current.active) return
      justDraggedRef.current = true
      window.setTimeout(() => { justDraggedRef.current = false }, 0)
      if (!drop || !finalView || busyRef.current) return
      setProviders(previous => {
        const from = previous.indexOf(current.provider)
        if (from < 0) return previous
        const rest = previous.filter((_, index) => index !== from)
        const to = Math.max(0, Math.min(rest.length, finalView.slot))
        if (to === from) return previous
        return [...rest.slice(0, to), current.provider, ...rest.slice(to)]
      })
    }

    const onPointerMove = (event: PointerEvent) => {
      const current = dragRef.current
      if (!current || event.pointerId !== current.pointerId) return
      if (event.buttons === 0 || busyRef.current) { cleanup(false); return }
      current.lastX = event.clientX
      current.lastY = event.clientY
      if (!current.active) {
        if (Math.hypot(event.clientX - current.startX, event.clientY - current.startY) < DRAG_THRESHOLD) return
        current.active = true
        document.body.classList.add('queue-dragging')
        current.frame = requestAnimationFrame(stepAutoScroll)
      }
      event.preventDefault()
      const view = computeSlot(current)
      if (view) setDragView(view)
    }

    const onPointerUp = (event: PointerEvent) => {
      const current = dragRef.current
      if (!current || event.pointerId !== current.pointerId) return
      current.lastX = event.clientX
      current.lastY = event.clientY
      cleanup(true)
    }

    const onAbort = () => cleanup(false)
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && dragRef.current) {
        event.preventDefault()
        event.stopPropagation()
        cleanup(false)
      }
    }

    window.addEventListener('pointermove', onPointerMove, { passive: false })
    window.addEventListener('pointerup', onPointerUp)
    window.addEventListener('pointercancel', onAbort)
    window.addEventListener('blur', onAbort)
    window.addEventListener('keydown', onKeyDown, true)
    return () => {
      const current = dragRef.current
      if (current) cancelAnimationFrame(current.frame)
      dragRef.current = null
      document.body.classList.remove('queue-dragging')
      window.removeEventListener('pointermove', onPointerMove)
      window.removeEventListener('pointerup', onPointerUp)
      window.removeEventListener('pointercancel', onAbort)
      window.removeEventListener('blur', onAbort)
      window.removeEventListener('keydown', onKeyDown, true)
    }
  }, [])

  const startDrag = (provider: string, event: React.PointerEvent<HTMLElement>) => {
    if (busy || providers.length < 2 || event.button !== 0 || dragRef.current) return
    if ((event.target as Element | null)?.closest('button, input, select, [role="combobox"], [data-no-drag]')) return
    event.preventDefault()
    dragRef.current = {
      provider,
      label: labelOf(provider),
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      lastX: event.clientX,
      lastY: event.clientY,
      active: false,
      slot: -1,
      frame: 0,
    }
  }

  const addGroup = () => {
    const trimmed = newName.trim()
    if (!trimmed) {
      toast(t('请输入分组名称'), 'err')
      return
    }
    if (trimmed.length > 48) {
      toast(t('分组名称不能超过 48 个字'), 'err')
      return
    }
    if (groups.some(group => group.name.toLowerCase() === trimmed.toLowerCase())) {
      toast(t('已存在同名分组「{name}」', { name: trimmed }), 'err')
      return
    }
    const id = `pg-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`
    setGroups(previous => [...previous, { id, name: trimmed, color: newColor }])
    setNewName('')
  }

  const deleteGroup = (groupId: string) => {
    setGroups(previous => previous.filter(group => group.id !== groupId))
    setAssignments(previous => {
      const next: Record<string, string> = {}
      for (const [provider, assigned] of Object.entries(previous)) {
        if (assigned && assigned !== groupId) next[provider] = assigned
      }
      return next
    })
    if (editingGroupId === groupId) setEditingGroupId(null)
  }

  const commitRename = () => {
    if (!editingGroupId) return
    const trimmed = editingName.trim()
    if (!trimmed) {
      setEditingGroupId(null)
      return
    }
    if (groups.some(group => group.id !== editingGroupId && group.name.toLowerCase() === trimmed.toLowerCase())) {
      toast(t('已存在同名分组「{name}」', { name: trimmed }), 'err')
      return
    }
    setGroups(previous => previous.map(group => (group.id === editingGroupId ? { ...group, name: trimmed } : group)))
    setEditingGroupId(null)
  }

  const assignGroup = (provider: string, value: string) => {
    setAssignments(previous => {
      const next = { ...previous }
      if (!value || value === UNGROUPED_VALUE) {
        delete next[provider]
      } else {
        next[provider] = value
      }
      return next
    })
  }

  const save = async () => {
    setBusy(true)
    try {
      if (groupsDirty) {
        const cleanAssignments: Record<string, string> = {}
        const validIds = new Set(groups.map(group => group.id))
        for (const [provider, groupId] of Object.entries(assignments)) {
          if (groupId && validIds.has(groupId)) cleanAssignments[provider] = groupId
        }
        const ok = await saveProviderGroups({ groups, assignments: cleanAssignments })
        if (!ok) return
      }
      if (orderDirty) {
        const accounts = allAccounts().slice().sort(byPriorityOrder)
        const known = new Set(providers)
        const extra = [...new Set(accounts.map(providerOf))].filter(provider => !known.has(provider))
        const ids = [...providers, ...extra].flatMap(provider =>
          accounts.filter(account => providerOf(account) === provider).map(account => account.id),
        )
        if (ids.length && !(await reorderQueue(ids))) return
      } else if (groupsDirty) {
        toast(t('已保存提供商分组'), 'ok')
      }
      onClose()
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      <Dialog open onOpenChange={open => { if (!open && !busy && !dragRef.current?.active && !justDraggedRef.current) onClose() }}>
        <DialogContent className='w-[min(820px,calc(100vw-36px))]' showCloseButton={!busy}>
          <DialogHeader>
            <DialogTitle>{t('分组与排序')}</DialogTitle>
          </DialogHeader>
          <DialogBody className='overflow-hidden py-3.5'>
            <div className='grid grid-cols-1 gap-3.5 md:grid-cols-[260px_minmax(0,1fr)] md:h-[430px]'>
              {/* 左侧：自定义分组管理 */}
              <div className='flex min-h-0 flex-col overflow-hidden rounded-md border border-hairline bg-surface'>
                <div className='flex flex-none items-center justify-between gap-2 border-b border-hairline bg-surface-2 px-3 py-2'>
                  <span className='text-[13px] font-semibold'>{t('自定义分组')}</span>
                  <Badge variant='secondary' shape='tag'>{t('{n} 个', { n: groups.length })}</Badge>
                </div>

                <div className='flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto p-2'>
                  {groups.length === 0 ? (
                    <div className='flex flex-col items-center justify-center py-10 text-center text-xs text-subtle'>
                      <span>{t('暂无自定义分组')}</span>
                      <span className='mt-1 opacity-80'>{t('例如：订阅组、免费组')}</span>
                    </div>
                  ) : (
                    groups.map(group => {
                      const count = providerCountByGroup.get(group.id) || 0
                      const isEditing = editingGroupId === group.id
                      return (
                        <div key={group.id}
                          className='flex items-center justify-between gap-1.5 rounded-sm border border-hairline bg-surface px-2 py-1.5'>
                          <div className='flex min-w-0 flex-1 items-center gap-2'>
                            <span
                              className='size-2.5 flex-none rounded-full'
                              style={{ backgroundColor: providerGroupColorHex(group.color) }}
                            />
                            {isEditing ? (
                              <Input
                                value={editingName}
                                onChange={event => setEditingName(event.target.value)}
                                onBlur={commitRename}
                                onKeyDown={event => {
                                  if (event.key === 'Enter') commitRename()
                                  if (event.key === 'Escape') setEditingGroupId(null)
                                }}
                                className='h-6 text-xs'
                                autoFocus
                              />
                            ) : (
                              <span className='truncate text-[13px] font-medium' title={group.name}>
                                {group.name}
                              </span>
                            )}
                          </div>
                          <div className='flex flex-none items-center gap-0.5'>
                            <span className='mr-1 text-[11px] text-subtle tabular-nums'>
                              {t('{n} 家', { n: count })}
                            </span>
                            <Button size='xs' variant='ghost' disabled={busy}
                              title={t('重命名')}
                              onClick={() => { setEditingGroupId(group.id); setEditingName(group.name) }}>
                              {t('改名')}
                            </Button>
                            <Button size='xs' variant='ghost' disabled={busy}
                              className='text-destructive hover:text-destructive'
                              title={t('删除分组（组内提供商自动归回未分组）')}
                              onClick={() => deleteGroup(group.id)}>
                              {t('删除')}
                            </Button>
                          </div>
                        </div>
                      )
                    })
                  )}
                </div>

                <div className='flex flex-none flex-col gap-2 border-t border-hairline bg-surface-2 p-2.5'>
                  <div className='flex items-center gap-1.5'>
                    <Input
                      value={newName}
                      disabled={busy}
                      placeholder={t('输入分组名称…')}
                      onChange={event => setNewName(event.target.value)}
                      onKeyDown={event => { if (event.key === 'Enter') addGroup() }}
                      className='h-7.5 text-xs'
                    />
                    <Button size='sm' disabled={busy} onClick={addGroup}>{t('添加')}</Button>
                  </div>
                  <div className='flex items-center gap-2'>
                    <span className='text-[11px] text-subtle'>{t('色标')}</span>
                    <div className='flex items-center gap-1.5'>
                      {PROVIDER_GROUP_COLORS.map(color => (
                        <button
                          key={color.key}
                          type='button'
                          disabled={busy}
                          title={t(color.label)}
                          aria-label={t(color.label)}
                          className={cn(
                            'size-4 rounded-full border-0 p-0 cursor-pointer transition-transform',
                            newColor === color.key && 'scale-115 ring-2 ring-offset-1 ring-foreground',
                          )}
                          style={{ backgroundColor: color.hex }}
                          onClick={() => setNewColor(color.key)}
                        />
                      ))}
                    </div>
                  </div>
                </div>
              </div>

              {/* 右侧：提供商归属与排序 */}
              <div className='flex min-h-0 flex-col overflow-hidden rounded-md border border-hairline bg-surface'>
                <div className='flex flex-none items-center justify-between gap-2 border-b border-hairline bg-surface-2 px-3 py-2'>
                  <span className='text-[13px] font-semibold'>{t('提供商归属与顺序')}</span>
                  <span className='text-[11px] text-subtle'>{t('仅用于收纳筛选，不影响路由规则')}</span>
                </div>

                <div ref={listScrollRef} className='min-h-0 flex-1 overflow-y-auto p-2'>
                  <div ref={listRef} className='flex flex-col gap-1.5'>
                    {providers.map((provider, index) => {
                      const label = labelOf(provider)
                      const count = initial.counts.get(provider) || 0
                      const assignedId = assignments[provider] || ''
                      const activeGroup = groups.find(group => group.id === assignedId)
                      const selectValue = activeGroup ? activeGroup.id : UNGROUPED_VALUE
                      const selectLabel = activeGroup ? activeGroup.name : t('未分组')
                      const isDragging = dragView?.provider === provider
                      const isDropBefore = dragView?.targetProvider === provider && !dragView.after
                      const isDropAfter = dragView?.targetProvider === provider && dragView.after
                      const isFocused = focusProvider === provider
                      return (
                        <div key={provider} data-order-provider={provider}
                          onPointerDown={event => startDrag(provider, event)}
                          onKeyDown={event => {
                            if (busy || !event.altKey) return
                            if (event.key === 'ArrowUp') { event.preventDefault(); moveTo(index, index - 1) }
                            else if (event.key === 'ArrowDown') { event.preventDefault(); moveTo(index, index + 1) }
                          }}
                          className={cn(
                            'flex items-center gap-2 rounded-md border border-hairline bg-surface px-2.5 py-1.5 select-none transition-colors',
                            !busy && providers.length > 1 && 'cursor-grab hover:bg-nav-hover',
                            isFocused && 'border-primary bg-primary/5',
                            isDragging && 'opacity-45',
                            isDropBefore && 'shadow-[inset_0_2px_0_0_var(--primary)]',
                            isDropAfter && 'shadow-[inset_0_-2px_0_0_var(--primary)]',
                          )}>
                          <span tabIndex={0} role='button' aria-label={t('拖动调整 {name} 顺位', { name: label })}
                            className='inline-flex size-5 flex-none items-center justify-center rounded-xs text-subtle outline-none focus-visible:shadow-focus'>
                            {GRIP_ICON}
                          </span>
                          <span className='w-5 flex-none text-center text-xs font-semibold text-subtle tabular-nums'>{index + 1}</span>
                          <ProviderBadgeIcon provider={provider} label={label} />
                          <div className='min-w-0 flex-1'>
                            <div className='truncate text-[13px] font-medium' title={label}>{label}</div>
                            <div className='text-[11px] text-subtle tabular-nums'>{t('{n} 个账号', { n: count })}</div>
                          </div>

                          <div className='flex-none' data-no-drag='1'>
                            <Select
                              value={selectValue}
                              disabled={busy || groups.length === 0}
                              onValueChange={val => assignGroup(provider, String(val ?? UNGROUPED_VALUE))}
                            >
                              <SelectTrigger className='h-7.5 w-[120px] text-xs'>
                                <SelectValue>{selectLabel}</SelectValue>
                              </SelectTrigger>
                              <SelectContent>
                                <SelectItem value={UNGROUPED_VALUE}>{t('未分组')}</SelectItem>
                                {groups.map(group => (
                                  <SelectItem key={group.id} value={group.id}>
                                    {group.name}
                                  </SelectItem>
                                ))}
                              </SelectContent>
                            </Select>
                          </div>

                          <div className='flex flex-none items-center gap-0.5' data-no-drag='1'>
                            <Button size='icon-xs' variant='ghost' disabled={busy || index === 0}
                              title={t('上移')} aria-label={t('上移')} onClick={() => moveTo(index, index - 1)}>↑</Button>
                            <Button size='icon-xs' variant='ghost' disabled={busy || index === providers.length - 1}
                              title={t('下移')} aria-label={t('下移')} onClick={() => moveTo(index, index + 1)}>↓</Button>
                          </div>
                        </div>
                      )
                    })}
                  </div>
                </div>
              </div>
            </div>
          </DialogBody>
          <DialogFooter>
            <span className='mr-auto text-xs text-subtle'>{t('按住右侧行或 ⠿ 上下拖动可调整顺位')}</span>
            <Button variant='ghost' disabled={busy} onClick={onClose}>{t('取消')}</Button>
            <Button disabled={busy || !dirty} onClick={() => void save()}>{busy ? t('保存中…') : t('保存')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      {dragView ? createPortal(
        <div className='pointer-events-none fixed z-50 flex items-center gap-2 rounded-md border border-primary bg-raised px-3 py-1.5 text-xs shadow-3'
          style={{ left: dragView.x + 16, top: dragView.y + 14 }}>
          <b className='font-semibold text-foreground'>{dragView.label}</b>
          <span className='text-primary-fg'>{t('放到第 {n} 位', { n: dragView.slot + 1 })}</span>
        </div>,
        document.body,
      ) : null}
    </>
  )
}
