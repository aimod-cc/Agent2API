import { useEffect, useMemo, useState } from 'react'
import {
  effectiveMemberAccountIds,
  memberAccountScope,
  moveIdToTop,
  reorderIds,
  reorderTargetInList,
  workspaceAccountName,
  workspaceAccountProvider,
  type RouteAccountOrderMode,
  type RouteGroup,
  type RouteMember,
  type RouteModelChoice,
  type AccountSorting,
  type RoutingWorkspaceAccount,
} from '../core/api'
import { providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import {
  CommonCard,
  CommonSwitch,
  EmptyBlock,
  ListGroup,
  ListItem,
  SearchField,
  SectionHeader,
  TonalChip,
} from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { RoutingConfirmSheet } from './RoutingScopeSheet'

const ACCOUNT_PAGE_SIZE = 30

const GROUP_STRATEGY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'order', label: '顺序优先（按成员顺序）', subtitle: '优先使用排在前面的健康成员' },
  { value: 'rotate', label: '全局轮询（所有账号轮转）', subtitle: '在所有参与成员的账号间轮转' },
  { value: 'provider', label: '成员内轮询', subtitle: '按成员顺序选定，再在成员账号内轮转' },
]

const STICKY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'auto', label: '自动识别会话粘性' },
  { value: 'session', label: '整段会话固定账号' },
  { value: 'turn', label: '单轮工具链内固定' },
  { value: 'off', label: '关闭粘性（逐请求选路）' },
]

const PRIORITY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'sticky', label: '会话粘滞 > 消耗顺序' },
  { value: 'consumption', label: '消耗顺序 > 会话粘滞' },
]

const BUSY_POLICY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'switch', label: '立即切换空闲', subtitle: '主力满载时直接切换至其他空闲提供商或账号' },
  { value: 'queue_primary', label: '优先主力排队', subtitle: '顺序优先或成员内轮询下先在主力排队，队满或超时再溢流备用' },
]

export function RoutingGroupMobilePanel({
  group,
  accounts,
  catalog,
  sorting,
  globalPriority,
  globalBusyPolicy,
  dirty,
  busy,
  error,
  onMutate,
  onSave,
  onDiscard,
  onDelete,
  onOpenSticky,
}: {
  group: RouteGroup
  accounts: RoutingWorkspaceAccount[]
  catalog: RouteModelChoice[]
  sorting?: AccountSorting | null
  globalPriority?: string
  globalBusyPolicy?: string
  dirty: boolean
  busy: boolean
  error: string
  onMutate: (fn: (draft: RouteGroup) => void) => void
  onSave: () => void
  onDiscard: () => void
  onDelete: () => void
  onOpenSticky: () => void
}) {
  const [search, setSearch] = useState('')
  const [opened, setOpened] = useState<Record<string, boolean>>({})
  const [shownByMember, setShownByMember] = useState<Record<string, number>>({})
  const [picker, setPicker] = useState<'strategy' | 'sticky' | 'priority' | 'busyPolicy' | null>(null)
  const [confirmKind, setConfirmKind] = useState<'delete' | 'remove-all' | 'empty-save' | null>(null)

  const query = search.trim().toLowerCase()

  useEffect(() => {
    setShownByMember({})
  }, [query, group.id])

  const providerLabel = (provider: string) => {
    const found = catalog.find(choice => choice.provider === provider)
    return providerDisplayName(provider, found?.providerLabel)
  }

  const memberChoice = (member: RouteMember) =>
    catalog.find(
      choice =>
        choice.provider === member.provider &&
        choice.model.toLowerCase() === member.model.toLowerCase(),
    )

  const memberName = (member: RouteMember) => {
    const found = memberChoice(member)
    return found?.isAlias ? member.model : (found?.name || member.model)
  }

  const activeMembers = useMemo(() => group.members.filter(m => m.included), [group.members])
  const inactiveMembers = useMemo(() => group.members.filter(m => !m.included), [group.members])

  const matchesMember = (member: RouteMember) => {
    if (!query) return true
    const target = memberChoice(member)?.targetModel || ''
    const text = `${memberName(member)} ${providerLabel(member.provider)} ${member.model} ${target}`.toLowerCase()
    if (text.includes(query)) return true
    return accounts.some(
      acc =>
        workspaceAccountProvider(acc) === member.provider &&
        workspaceAccountName(acc).toLowerCase().includes(query),
    )
  }

  const isOpen = (id: string) => Boolean(query) || Boolean(opened[id])
  const visibleMembers = group.members.filter(matchesMember)
  const allOpen = visibleMembers.length > 0 && visibleMembers.every(m => isOpen(m.id))

  const moveMember = (memberId: string, action: -1 | 1 | 'top') => {
    if (busy || query) return
    onMutate(draft => {
      const ids = draft.members.filter(m => m.included).map(m => m.id)
      const nextIds = action === 'top' ? moveIdToTop(ids, memberId) : reorderIds(ids, memberId, action)
      const map = new Map(draft.members.map(m => [m.id, m]))
      draft.members = [
        ...nextIds.map(id => map.get(id)!).filter(Boolean),
        ...draft.members.filter(m => !m.included),
      ]
    })
  }

  const setMemberOrderMode = (memberId: string, mode: RouteAccountOrderMode) => {
    if (busy) return
    onMutate(draft => {
      const member = draft.members.find(m => m.id === memberId)
      if (!member) return
      const liveOrder = sorting?.accountOrder?.[member.provider]
      if (mode === 'manual') {
        member.accounts = effectiveMemberAccountIds(
          { ...member, accountOrderMode: 'followGroup' },
          accounts,
          liveOrder,
        )
      }
      member.accountOrderMode = mode
    })
  }

  const toggleMemberAccount = (memberId: string, accountId: string) => {
    if (busy) return
    onMutate(draft => {
      const member = draft.members.find(m => m.id === memberId)
      if (!member) return
      if (memberAccountScope(member) === 'all') {
        const excluded = member.excludedAccounts || []
        if (excluded.includes(accountId)) {
          member.excludedAccounts = excluded.filter(id => id !== accountId)
        } else {
          member.excludedAccounts = [...excluded, accountId]
          member.accounts = member.accounts.filter(id => id !== accountId)
        }
        return
      }
      member.accounts = member.accounts.includes(accountId)
        ? member.accounts.filter(id => id !== accountId)
        : [...member.accounts, accountId]
    })
  }

  const moveMemberAccount = (memberId: string, accountId: string, direction: -1 | 1) => {
    if (busy || query) return
    onMutate(draft => {
      const member = draft.members.find(m => m.id === memberId)
      if (!member) return
      const liveOrder = member.accountOrderMode === 'manual' ? undefined : sorting?.accountOrder?.[member.provider]
      const joined = effectiveMemberAccountIds(member, accounts, liveOrder)
      const target = joined[joined.indexOf(accountId) + direction]
      if (!target) return
      member.accounts = reorderTargetInList(joined, accountId, target, direction > 0)
    })
  }

  const priorityOptions: PickerOption[] = [
    {
      value: '__inherit',
      label: t('继承全局：{value}', {
        value: t(PRIORITY_OPTIONS.find(o => o.value === (globalPriority || 'sticky'))?.label || '会话粘滞 > 消耗顺序'),
      }),
    },
    ...PRIORITY_OPTIONS.map(o => ({ ...o, label: t(o.label) })),
  ]
  const busyPolicyFallback = globalBusyPolicy || 'switch'
  const busyPolicyOptions: PickerOption[] = [
    {
      value: '__inherit',
      label: t('继承全局：{value}', {
        value: t(BUSY_POLICY_OPTIONS.find(o => o.value === busyPolicyFallback)?.label || '立即切换空闲'),
      }),
    },
    ...BUSY_POLICY_OPTIONS.map(o => ({
      ...o,
      label: t(o.label),
      subtitle: o.subtitle ? t(o.subtitle) : undefined,
    })),
  ]
  const strategyOptions = GROUP_STRATEGY_OPTIONS.map(o => ({
    ...o,
    label: t(o.label),
    subtitle: o.subtitle ? t(o.subtitle) : undefined,
  }))
  const stickyOptions = STICKY_OPTIONS.map(o => ({ ...o, label: t(o.label) }))

  const currentPriority = group.priority || '__inherit'
  const currentBusyPolicy = group.busyPolicy || '__inherit'
  const effectiveBusyPolicy = group.busyPolicy || busyPolicyFallback
  const hasAnyParticipant = activeMembers.some(
    m => memberAccountScope(m) === 'all' || m.accounts.length > 0,
  )

  const requestSave = () => {
    if (!hasAnyParticipant) {
      setConfirmKind('empty-save')
      return
    }
    onSave()
  }

  const renderMemberCard = (member: RouteMember) => {
    const choice = memberChoice(member)
    const statusText = catalog.length > 0 ? (!choice ? t('已失效') : choice.enabled === false ? t('已停用') : '') : ''
    const aliasText = choice?.isAlias && choice.targetModel ? ` · → ${choice.targetModel}` : ''
    const providerAccounts = accounts.filter(acc => workspaceAccountProvider(acc) === member.provider)
    const accountsById = new Map(providerAccounts.map(acc => [acc.id, acc]))
    const isAllScope = memberAccountScope(member) === 'all'
    const isManual = member.accountOrderMode === 'manual'
    const liveOrder = isManual ? undefined : sorting?.accountOrder?.[member.provider]
    const joinedIds = effectiveMemberAccountIds(member, accounts, liveOrder).filter(id => accountsById.has(id))
    const joinedSet = new Set(joinedIds)
    const inactiveIds = providerAccounts.map(acc => acc.id).filter(id => !joinedSet.has(id))
    const orderedAll = [...joinedIds, ...inactiveIds]
    const rankIdx = activeMembers.findIndex(m => m.id === member.id)
    const open = isOpen(member.id)
    const limit = shownByMember[member.id] || ACCOUNT_PAGE_SIZE
    const filteredIds = orderedAll.filter(
      id => !query || workspaceAccountName(accountsById.get(id)!).toLowerCase().includes(query) || memberName(member).toLowerCase().includes(query) || providerLabel(member.provider).toLowerCase().includes(query),
    )
    const visibleIds = filteredIds.slice(0, limit)
    const remaining = filteredIds.length - visibleIds.length

    return (
      <div
        key={member.id}
        className='fc-group-card'
        style={{ border: '1px solid var(--fc-divider)', opacity: member.included ? 1 : 0.78 }}
      >
        <div className='fc-group-main-row'>
          <button
            type='button'
            className='fc-group-toggle-btn'
            aria-expanded={open}
            onClick={() => setOpened(prev => ({ ...prev, [member.id]: !open }))}
          >
            <GlyphIcon name={open ? 'chevron-down' : 'chevron-right'} size={15} />
            <span className={`fc-routing-rank ${member.included ? '' : 'is-muted'}`}>
              {member.included && rankIdx >= 0 ? String(rankIdx + 1).padStart(2, '0') : '—'}
            </span>
            <ProviderAvatar provider={member.provider} size={24} />
            <div style={{ minWidth: 0, flex: 1 }}>
              <div className='fc-group-name'>{memberName(member)}</div>
              <div className='fc-routing-account-meta'>
                {providerLabel(member.provider)}{aliasText}{statusText ? ` · ${statusText}` : ''} · {t('{selected} / {total} 个账号参与', {
                  selected: joinedIds.length,
                  total: providerAccounts.length,
                })}
              </div>
            </div>
          </button>
          <CommonSwitch
            checked={member.included}
            disabled={busy}
            onChange={nextOn =>
              onMutate(draft => {
                const target = draft.members.find(m => m.id === member.id)
                if (target) target.included = nextOn
              })
            }
          />
        </div>

        {member.included ? (
          <div className='fc-routing-order-bar'>
            <div className='fc-routing-order-actions'>
              <button
                type='button'
                className='fc-routing-order-btn is-icon'
                disabled={busy || Boolean(query) || rankIdx <= 0}
                aria-label={t('提高优先级')}
                onClick={() => moveMember(member.id, -1)}
              >
                <GlyphIcon name='arrow-up' size={14} />
              </button>
              <button
                type='button'
                className='fc-routing-order-btn is-icon'
                disabled={busy || Boolean(query) || rankIdx >= activeMembers.length - 1}
                aria-label={t('降低优先级')}
                onClick={() => moveMember(member.id, 1)}
              >
                <GlyphIcon name='arrow-down' size={14} />
              </button>
              {rankIdx > 0 ? (
                <button
                  type='button'
                  className='fc-routing-order-btn'
                  disabled={busy || Boolean(query)}
                  onClick={() => moveMember(member.id, 'top')}
                >
                  {t('置顶')}
                </button>
              ) : null}
            </div>
            <div className='fc-routing-mode-pill'>
              <button
                type='button'
                className={`fc-routing-mode-btn ${!isManual ? 'is-active' : ''}`}
                disabled={busy}
                onClick={() => setMemberOrderMode(member.id, 'followGroup')}
              >
                {t('跟随提供商组')}
              </button>
              <button
                type='button'
                className={`fc-routing-mode-btn ${isManual ? 'is-active' : ''}`}
                disabled={busy}
                onClick={() => setMemberOrderMode(member.id, 'manual')}
              >
                {t('本路由手动')}
              </button>
            </div>
          </div>
        ) : null}

        {open ? (
          <div className='fc-routing-accounts-wrap'>
            <div className='fc-routing-section-note'>
              {isAllScope
                ? t('全部账号自动参与（可单独排除）')
                : t('仅已勾选的账号参与本成员')}
              {!isManual ? ` · ${t('切为「本路由手动」后可调整账号顺序')}` : ''}
            </div>
            {visibleIds.map(accId => {
              const acc = accountsById.get(accId)!
              const joined = joinedSet.has(accId)
              const idx = joinedIds.indexOf(accId)
              return (
                <div key={accId} className={`fc-routing-account-row ${joined ? '' : 'is-off'}`}>
                  <div className='fc-routing-account-main'>
                    <span className={`fc-routing-rank ${joined ? '' : 'is-muted'}`}>
                      {joined ? `#${idx + 1}` : '—'}
                    </span>
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div className='fc-routing-account-title'>{workspaceAccountName(acc)}</div>
                      {acc.enabled === false ? (
                        <div className='fc-routing-account-meta'>{t('已禁用')}</div>
                      ) : null}
                    </div>
                  </div>
                  <div className='fc-routing-account-controls'>
                    {joined && joinedIds.length > 1 ? (
                      <>
                        <button
                          type='button'
                          className='fc-routing-order-btn is-icon'
                          disabled={busy || Boolean(query) || !isManual || idx <= 0}
                          aria-label={t('提高优先级')}
                          onClick={() => moveMemberAccount(member.id, accId, -1)}
                        >
                          <GlyphIcon name='arrow-up' size={14} />
                        </button>
                        <button
                          type='button'
                          className='fc-routing-order-btn is-icon'
                          disabled={busy || Boolean(query) || !isManual || idx >= joinedIds.length - 1}
                          aria-label={t('降低优先级')}
                          onClick={() => moveMemberAccount(member.id, accId, 1)}
                        >
                          <GlyphIcon name='arrow-down' size={14} />
                        </button>
                      </>
                    ) : null}
                    <CommonSwitch
                      checked={joined}
                      disabled={busy || !member.included}
                      onChange={() => toggleMemberAccount(member.id, accId)}
                    />
                  </div>
                </div>
              )
            })}
            {remaining > 0 ? (
              <button
                type='button'
                className='fc-btn is-tonal is-sm'
                style={{ width: '100%' }}
                onClick={() =>
                  setShownByMember(prev => ({
                    ...prev,
                    [member.id]: (prev[member.id] || ACCOUNT_PAGE_SIZE) + ACCOUNT_PAGE_SIZE,
                  }))
                }
              >
                {t('加载更多（已显示 {shown} / {total}）', {
                  shown: visibleIds.length,
                  total: filteredIds.length,
                })}
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <>
      <CommonCard>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <div style={{ minWidth: 0, flex: 1 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6, marginBottom: 3 }}>
                <TonalChip tone='primary'>{t('自定义路由组')}</TonalChip>
                {group.matchers?.length ? (
                  <TonalChip>{t('{n} 条规则', { n: group.matchers.length })}</TonalChip>
                ) : null}
              </div>
              <div style={{ fontSize: 15, fontWeight: 700 }}>{group.name}</div>
              <div className='fc-mono' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                {group.model}
              </div>
            </div>
            <button
              type='button'
              className='fc-btn is-danger is-sm'
              style={{ flex: 'none' }}
              disabled={busy}
              onClick={() => setConfirmKind('delete')}
            >
              <GlyphIcon name='trash' size={14} />
              <span>{t('删除')}</span>
            </button>
          </div>
          {group.description ? (
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>{group.description}</div>
          ) : null}
          <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
            {t('新建或修改路由组名称与匹配规则请在桌面端操作')}
          </div>
        </div>
      </CommonCard>

      <CommonCard>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('路由策略')}
            </div>
            <PickerTrigger
              valueLabel={strategyOptions.find(o => o.value === group.strategy)?.label || group.strategy}
              disabled={busy}
              onClick={() => setPicker('strategy')}
              ariaLabel={t('路由策略')}
            />
          </div>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('会话粘性（保持同一账号）')}
            </div>
            <PickerTrigger
              valueLabel={stickyOptions.find(o => o.value === group.sticky)?.label || group.sticky}
              disabled={busy}
              onClick={() => setPicker('sticky')}
              ariaLabel={t('会话粘性')}
            />
          </div>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('生效优先级')}
            </div>
            <PickerTrigger
              valueLabel={priorityOptions.find(o => o.value === currentPriority)?.label || currentPriority}
              disabled={busy}
              onClick={() => setPicker('priority')}
              ariaLabel={t('生效优先级')}
            />
          </div>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('主力满载')}
            </div>
            <PickerTrigger
              valueLabel={busyPolicyOptions.find(o => o.value === currentBusyPolicy)?.label || currentBusyPolicy}
              disabled={busy}
              onClick={() => setPicker('busyPolicy')}
              ariaLabel={t('主力满载')}
            />
            {effectiveBusyPolicy === 'queue_primary' ? (
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', marginTop: 6 }}>
                {group.strategy === 'rotate'
                  ? t('当前为负载均衡，优先主力排队仅在顺序优先或成员内轮询下生效。')
                  : t('主力并发或速率满载时先按到达顺序排队，队满、超时或故障时再切换备用。')}
              </div>
            ) : null}
          </div>
        </div>
      </CommonCard>

      <ListGroup>
        <ListItem
          icon='history'
          title={t('查看活跃粘性会话')}
          subtitle={t('可检查或解除当前已绑定账号的会话')}
          chevron
          onClick={onOpenSticky}
        />
      </ListGroup>

      {dirty || error ? (
        <div className={`fc-routing-save-bar ${error ? 'is-error' : ''}`}>
          {error ? (
            <div style={{ fontSize: 12.5, color: 'var(--fc-danger)', lineHeight: 1.45 }}>{error}</div>
          ) : (
            <div style={{ fontSize: 12.5, color: 'var(--fc-warning)', fontWeight: 600 }}>
              {t('有未保存的修改')}
            </div>
          )}
          <div className='fc-routing-save-actions'>
            <button
              type='button'
              className='fc-btn is-tonal is-sm'
              style={{ flex: 1 }}
              disabled={busy || !dirty}
              onClick={onDiscard}
            >
              {t('放弃修改')}
            </button>
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              style={{ flex: 2 }}
              disabled={busy || !dirty}
              onClick={requestSave}
            >
              {busy ? t('保存中…') : t('保存路由组')}
            </button>
          </div>
        </div>
      ) : null}

      <SectionHeader
        title={t('成员模型')}
        trailing={
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
            <TonalChip tone='primary'>{t('{n} 项参与', { n: activeMembers.length })}</TonalChip>
            {visibleMembers.length > 0 && !query ? (
              <button
                type='button'
                className='fc-routing-order-btn'
                onClick={() =>
                  setOpened(prev => ({
                    ...prev,
                    ...Object.fromEntries(visibleMembers.map(m => [m.id, !allOpen])),
                  }))
                }
              >
                {allOpen ? t('折叠全部') : t('展开全部')}
              </button>
            ) : null}
            {activeMembers.length > 0 ? (
              <button
                type='button'
                className='fc-routing-order-btn'
                disabled={busy}
                onClick={() => setConfirmKind('remove-all')}
              >
                {t('全部移出')}
              </button>
            ) : null}
          </div>
        }
      />

      <SearchField
        value={search}
        onChange={setSearch}
        placeholder={t('搜索提供商或模型')}
      />

      {activeMembers.filter(matchesMember).map(renderMemberCard)}
      {inactiveMembers.filter(matchesMember).length > 0 ? (
        <>
          <div className='fc-routing-hint-inline'>{t('未参与本路由')}</div>
          {inactiveMembers.filter(matchesMember).map(renderMemberCard)}
        </>
      ) : null}
      {visibleMembers.length === 0 ? (
        <EmptyBlock icon='cube' title={t('没有匹配的候选')} />
      ) : null}

      <PickerSheet
        open={picker === 'strategy'}
        title={t('选择路由策略')}
        options={strategyOptions}
        value={group.strategy}
        onSelect={next => onMutate(draft => { draft.strategy = next })}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'sticky'}
        title={t('选择会话粘性档位')}
        options={stickyOptions}
        value={group.sticky}
        onSelect={next => onMutate(draft => { draft.sticky = next })}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'priority'}
        title={t('选择生效优先级')}
        options={priorityOptions}
        value={currentPriority}
        onSelect={next => onMutate(draft => { draft.priority = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'busyPolicy'}
        title={t('选择主力满载策略')}
        options={busyPolicyOptions}
        value={currentBusyPolicy}
        onSelect={next => onMutate(draft => { draft.busyPolicy = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />

      <RoutingConfirmSheet
        open={confirmKind === 'delete'}
        title={t('删除路由组')}
        description={t('删除后此入口将不再接受请求。不会删除成员模型、提供商或账号。')}
        confirmLabel={t('删除')}
        destructive
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          setConfirmKind(null)
          onDelete()
        }}
      />
      <RoutingConfirmSheet
        open={confirmKind === 'remove-all'}
        title={t('全部移出本路由')}
        description={t('只移出本路由，账号状态和其他路由不变；保存后此入口将没有可用路由。')}
        confirmLabel={t('全部移出')}
        destructive
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          setConfirmKind(null)
          onMutate(draft => {
            draft.members.forEach(m => { m.included = false })
          })
        }}
      />
      <RoutingConfirmSheet
        open={confirmKind === 'empty-save'}
        title={t('保存空路由')}
        description={t('此入口没有参与路由的账号。保存后请求将明确失败，不会回退全局或自动恢复参与名单。')}
        confirmLabel={t('仍然保存')}
        destructive
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          setConfirmKind(null)
          onSave()
        }}
      />
    </>
  )
}
