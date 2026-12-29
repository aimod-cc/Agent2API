import * as React from 'react'
import { Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle, Empty } from '@ui'
import { t } from '../i18n'
import { displayNameOf, providerOf } from './accounts-domain'
import type { AccountRecord, AccountSorting } from './accounts-shared'
import { RouteIcon } from './routing-ui'
import type { RouteGroup, RouteMember, RouteMemberAccountScope, RouteModelChoice } from './routing-types'
import { createRouteMembers, effectiveMemberAccountIds, memberAccountScope, normalizeRouteModel, normalizedMatchers, routeGroupFieldsError, routeModelKey, RoutingGroupForm, ROUTING_MEMBER_LIMIT, type RoutingGroupFields } from './routing-group-form'
import { RoutingSelect } from './routing-select'
import { RoutingModelPicker, RoutingModelSummaryBar } from './routing-model-picker'

export function RoutingGroupDialog({ group, choices, accounts, lastUsed, reserved, onSave, onClose }: {
  group: RouteGroup; choices: RouteModelChoice[]; accounts: AccountRecord[]; lastUsed?: Record<string, number>
  reserved: string[]; onSave(group: RouteGroup): void; onClose(): void
}) {
  const [fields, setFields] = React.useState<RoutingGroupFields>({ name: group.name, model: group.model, description: group.description, ownedBy: group.ownedBy || '', matchers: group.matchers || [] })
  const [selected, setSelected] = React.useState<string[]>(() => group.members.map(routeModelKey))
  const [error, setError] = React.useState('')
  const alias = normalizeRouteModel(fields.model)
  const existingKeys = React.useMemo(() => new Set(group.members.map(routeModelKey)), [group.members])
  const { pickerChoices, byKey } = React.useMemo(() => {
    const providerLabels = new Map<string, string>()
    for (const choice of choices) {
      if (!providerLabels.has(choice.provider)) providerLabels.set(choice.provider, choice.providerLabel)
    }
    const map = new Map<string, RouteModelChoice>()
    for (const choice of choices) {
      const key = routeModelKey(choice)
      if (choice.model.toLowerCase() === alias && !existingKeys.has(key)) continue
      if (!map.has(key)) map.set(key, choice)
    }
    for (const member of group.members) {
      const key = routeModelKey(member)
      if (!map.has(key)) {
        map.set(key, {
          provider: member.provider,
          providerLabel: providerLabels.get(member.provider) || member.provider,
          model: member.model,
          name: member.model,
          accountCount: 0,
          enabled: false,
          capabilities: {},
        })
      }
    }
    return { pickerChoices: [...map.values()], byKey: map }
  }, [choices, group.members, alias, existingKeys])
  const picked = React.useMemo(
    () => selected.flatMap(key => { const choice = byKey.get(key); return choice ? [choice] : [] }),
    [selected, byKey],
  )
  const save = () => {
    const message = routeGroupFieldsError(fields, reserved, group.model)
    if (message) { setError(message); return }
    if (!picked.length) { setError(t('路由组至少保留 1 个成员模型')); return }
    if (picked.length > ROUTING_MEMBER_LIMIT) return
    if (picked.some(choice => normalizeRouteModel(choice.model) === alias)) {
      setError(t('对外模型 ID 不能与参与模型相同'))
      return
    }
    const selectedSet = new Set(picked.map(routeModelKey))
    const kept = group.members.filter(member => selectedSet.has(routeModelKey(member)))
    const keptKeys = new Set(kept.map(routeModelKey))
    const added = createRouteMembers(picked.filter(choice => !keptKeys.has(routeModelKey(choice))), accounts)
    const ownedBy = (fields.ownedBy || '').trim()
    const matchers = normalizedMatchers(fields)
    onSave({
      ...group,
      name: fields.name.trim(),
      model: alias,
      description: fields.description.trim(),
      ownedBy: ownedBy || undefined,
      matchers: matchers.length ? matchers : undefined,
      members: [...kept, ...added],
    })
    onClose()
  }
  return <Dialog open onOpenChange={open => { if (!open) onClose() }}><DialogContent className='routing-create-dialog'>
    <DialogHeader>
      <span className='routing-create-badge'><RouteIcon name='route' size={15} /></span>
      <DialogTitle>{t('编辑路由组')}</DialogTitle>
    </DialogHeader>
    <DialogBody className='!overflow-y-auto'>
      <RoutingGroupForm value={fields} onChange={next => { setFields(next); setError('') }} />
      <RoutingModelPicker choices={pickerChoices} accounts={accounts} lastUsed={lastUsed} selected={selected}
        onChange={next => { setSelected(next); setError('') }} limit={ROUTING_MEMBER_LIMIT} />
      {error ? <p className='routing-config-error' role='alert'>{error}</p> : null}
    </DialogBody>
    <DialogFooter>
      <RoutingModelSummaryBar picked={picked} limit={ROUTING_MEMBER_LIMIT}
        onRemove={key => { setSelected(prev => prev.filter(item => item !== key)); setError('') }}
        onClear={() => { setSelected([]); setError('') }} />
      <Button variant='outline' onClick={onClose}>{t('取消')}</Button>
      <Button disabled={!picked.length || picked.length > ROUTING_MEMBER_LIMIT || !fields.name.trim() || !fields.model.trim()} onClick={save}>{t('应用到草稿')}</Button>
    </DialogFooter>
  </DialogContent></Dialog>
}

export function RoutingMemberDialog({ choices, members, accounts, lastUsed, onAdd, onClose }: {
  choices: RouteModelChoice[]; members: RouteMember[]; accounts: AccountRecord[]; lastUsed?: Record<string, number>; onAdd(members: RouteMember[]): void; onClose(): void
}) {
  const [selected, setSelected] = React.useState<string[]>([])
  const options = choices.filter(choice => !members.some(member => member.provider === choice.provider && member.model.toLowerCase() === choice.model.toLowerCase()))
  const byKey = new Map(options.map(choice => [routeModelKey(choice), choice]))
  const picked = selected.flatMap(key => { const choice = byKey.get(key); return choice ? [choice] : [] })
  const limit = Math.max(0, ROUTING_MEMBER_LIMIT - members.length)
  const add = () => {
    if (!picked.length || picked.length > limit) return
    onAdd(createRouteMembers(picked, accounts))
    onClose()
  }
  return <Dialog open onOpenChange={open => { if (!open) onClose() }}><DialogContent className='routing-create-dialog'>
    <DialogHeader>
      <span className='routing-create-badge'><RouteIcon name='route' size={15} /></span>
      <DialogTitle>{t('添加参与模型')}</DialogTitle>
    </DialogHeader><DialogBody>
      <RoutingModelPicker choices={options} accounts={accounts} lastUsed={lastUsed} selected={selected} onChange={setSelected} limit={limit} />
    </DialogBody><DialogFooter>
      <RoutingModelSummaryBar picked={picked} limit={limit}
        onRemove={key => setSelected(prev => prev.filter(item => item !== key))}
        onClear={() => setSelected([])} />
      <Button variant='outline' onClick={onClose}>{t('取消')}</Button>
      <Button disabled={!picked.length || picked.length > limit} onClick={add}>{picked.length ? `${t('添加')} · ${picked.length}` : t('添加')}</Button>
    </DialogFooter>
  </DialogContent></Dialog>
}

export function RoutingMemberAccounts({ member, accounts, sorting, onSave, onClose }: {
  member: RouteMember; accounts: AccountRecord[]; sorting?: AccountSorting | null
  onSave(patch: { accountScope: RouteMemberAccountScope; accounts: string[]; excludedAccounts: string[] }): void
  onClose(): void
}) {
  const [scope, setScope] = React.useState<RouteMemberAccountScope>(() => memberAccountScope(member))
  const [selected, setSelected] = React.useState<string[]>(() => [...member.accounts])
  const [excluded, setExcluded] = React.useState<string[]>(() => [...(member.excludedAccounts || [])])
  const followGroup = member.accountOrderMode !== 'manual'
  const available = accounts.filter(account => providerOf(account) === member.provider)
  const liveOrder = followGroup ? sorting?.accountOrder?.[member.provider] : undefined
  const joinedIds = effectiveMemberAccountIds(
    { provider: member.provider, accountScope: scope, accounts: selected, excludedAccounts: excluded, accountOrderMode: member.accountOrderMode },
    available,
    liveOrder,
  )
  const joinedSet = new Set(joinedIds)
  const order = [...new Set([...joinedIds, ...(liveOrder || []), ...available.map(account => account.id)])]
    .filter(id => joinedSet.has(id) || available.some(account => account.id === id))
  const switchScope = (nextScope: RouteMemberAccountScope) => {
    if (nextScope === scope) return
    if (nextScope === 'selected') {
      setSelected(joinedIds)
      setExcluded([])
    } else {
      setExcluded([])
    }
    setScope(nextScope)
  }
  const move = (id: string, direction: number) => {
    const next = [...joinedIds], index = next.indexOf(id), to = index + direction
    if (index >= 0 && to >= 0 && to < next.length) {
      ;[next[index], next[to]] = [next[to], next[index]]
      setSelected(next)
    }
  }
  const toggle = (id: string, on: boolean) => {
    if (scope === 'all') {
      if (on) {
        setExcluded(current => current.includes(id) ? current : [...current, id])
        setSelected(current => current.filter(value => value !== id))
      } else {
        setExcluded(current => current.filter(value => value !== id))
      }
      return
    }
    setSelected(current => on ? current.filter(value => value !== id) : [...current, id])
  }
  return <Dialog open onOpenChange={open => { if (!open) onClose() }}><DialogContent className='w-[min(680px,calc(100vw-40px))]'>
    <DialogHeader><DialogTitle>{t('参与账号')} · {member.model}</DialogTitle></DialogHeader><DialogBody>
      <div className='mb-3 flex flex-wrap items-center justify-between gap-2'>
        <span className='text-sm font-medium'>{t('账号范围')}</span>
        <RoutingSelect label={t('账号范围')} value={scope}
          options={[
            ['all', t('自动包含渠道全部账号（跟随新增）')],
            ['selected', t('仅使用手动指定的账号')],
          ]}
          onChange={value => switchScope(value as RouteMemberAccountScope)} />
      </div>
      <p className='text-sm text-muted-foreground'>{scope === 'all'
        ? t('自动包含该提供商下所有已启用账号，后续新增的账号也会自动加入；可在下方排除个别不需要的账号。')
        : t('只影响这个路由成员，不改变账号启用状态，也不影响其他模型。新增账号需要手动加入。')}</p>
      <div className='routing-model-picker'>{order.map(id => {
        const account = available.find(item => item.id === id), on = joinedSet.has(id), index = joinedIds.indexOf(id)
        return <div className='routing-group-picker-row' key={id}>
          <div><b>{account ? displayNameOf(account) : t('账号已移除')}</b><small>{account?.enabled === false ? t('账号已禁用') : on ? t('参与本路由') : t('未参与本路由')}</small></div>
          <Button variant='ghost' size='icon' disabled={followGroup || !on || index === 0} title={followGroup ? t('当前跟随提供商组顺序') : t('提高优先级')} aria-label={t('提高优先级')} onClick={() => move(id, -1)}><RouteIcon name='arrowUp' /></Button>
          <Button variant='ghost' size='icon' disabled={followGroup || !on || index === joinedIds.length - 1} title={followGroup ? t('当前跟随提供商组顺序') : t('降低优先级')} aria-label={t('降低优先级')} onClick={() => move(id, 1)}><RouteIcon name='arrowDown' /></Button>
          <Button variant={on ? 'ghost' : 'outline'} size='sm' disabled={!account && !on} onClick={() => toggle(id, on)}>{on ? t('移出本路由') : t('加入路由')}</Button>
        </div>
      })}{!order.length ? <Empty>{t('该提供商没有账号，请先到账号页添加。')}</Empty> : null}</div>
    </DialogBody><DialogFooter><Button variant='outline' onClick={onClose}>{t('取消')}</Button><Button onClick={() => { onSave({ accountScope: scope, accounts: selected, excludedAccounts: scope === 'all' ? excluded : [] }); onClose() }}>{t('应用到草稿')}</Button></DialogFooter>
  </DialogContent></Dialog>
}
