/**
 * 分组设置弹窗（账号页分组带齿轮 / 路由页消耗规则入口共用）。
 *
 * ── 两种模式 ──────────────────────────────────────────────────
 *   · `allowBatch = true`（账号页）：左侧导航骨架（看齐 AccountSettingsDialog），
 *     合并「消耗顺序（组级持续生效）」与「批量操作本组（一次性作用于当前账号）」，
 *     并按需懒加载本组账号详情，确保平时调排序零等待瞬开。
 *   · `allowBatch = false`（路由页默认）：精简 500px 紧凑弹窗，仅显示消耗顺序与
 *     路由上下文提示，不暴露账号批量维护操作。
 */

import * as React from 'react'
import {
  Button, Checkbox, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle,
  NavItem, NavList, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Sidebar,
  Spinner, Tooltip, TooltipContent, TooltipProvider, TooltipTrigger, cn,
} from '@ui'
import '../styles/accounts-settings-dialog.css'
import '../styles/accounts-group-settings.css'
import { t } from '../i18n'
import { errorMessage, shared, type AccountRecord, type AccountSorting } from './accounts-shared'
import {
  creditExpiryOf, hasCreditExpiryReading, isEnabled, isLimitedNow, providerFeatures, providerOf,
  supportsCreditExpiry, supportsUsage, type GroupSortRule,
} from './accounts-domain'
import {
  allAccounts, getStore, groupSortRules, hasCustomGroupSort, setGroupSortRules, subscribe,
  tokenUsageOf, usageEntryOf,
} from './accounts-data'
import { ensureAccountsDetails } from './accounts-list-api'
import { BatchOperationsPanel, type BatchPanelFooterState } from './accounts-batch-dialog'
import { useProviderIcon } from './provider-icon'
import { accountSortBalanceOf, balanceSortStateOf, type BalanceSortState } from '../../../ui-shared/account-sorting'

type GroupPaneId = 'sorting' | 'batch'

/**
 * 每条规则在界面上的名字与两档方向。
 * 名字与说明使用字面量 t()，确保 i18n/scan.mjs 能完整提取所有键。
 */
function ruleMeta(key: GroupSortRule['key']): {
  name: string
  hint: string
  options: Array<{ value: string; label: string }>
} {
  if (key === 'credit') {
    return {
      name: t('积分到期时间'),
      hint: t('按账号最早到期、且还有剩余的积分包比较'),
      options: [
        { value: 'soon', label: t('最快到期优先') },
        { value: 'late', label: t('最晚到期优先') },
      ],
    }
  }
  if (key === 'balance') {
    return {
      name: t('可用余额'),
      hint: t('按账号总可用余额比较，不重复累加积分明细'),
      options: [
        { value: 'high', label: t('余额大优先') },
        { value: 'low', label: t('余额小优先') },
      ],
    }
  }
  return {
    name: t('账号添加时间'),
    hint: t('按账号添加到列表的时间排序'),
    options: [
      { value: 'new', label: t('最新添加优先') },
      { value: 'old', label: t('最早添加优先') },
    ],
  }
}

export function supportsCreditSort(provider: string, sorting?: AccountSorting | null): boolean {
  const snapshot = sorting || getStore().sorting
  if (snapshot?.creditSortStates) {
    const state = snapshot.creditSortStates[provider]
    if (state !== undefined) return state !== 'unsupported'
  }
  if (supportsCreditExpiry(provider)) return true
  if (snapshot && !snapshot.creditSortStates) return false
  return allAccounts().some(account => providerOf(account) === provider
    && (snapshot?.creditExpiresAt?.[account.id] != null || hasCreditExpiryReading(usageEntryOf(account))))
}

export function supportsBalanceSort(provider: string, sorting?: AccountSorting | null): boolean {
  const snapshot = sorting || getStore().sorting
  if (snapshot?.balanceSortStates) return snapshot.balanceSortStates[provider] !== undefined
    && snapshot.balanceSortStates[provider] !== 'unsupported'
  if (snapshot) return false
  return providerFeatures(provider).usage || allAccounts().some(account => providerOf(account) === provider && supportsUsage(account))
}

export function activeGroupSortRules(provider: string, rules: GroupSortRule[], sorting?: AccountSorting | null): GroupSortRule[] {
  return rules.filter(rule => rule.on && (rule.key === 'credit' ? supportsCreditSort(provider, sorting)
    : rule.key === 'balance' ? supportsBalanceSort(provider, sorting) : true))
}

export function manualOrderBlockedMessage(rules: GroupSortRule[]): string {
  const names = rules.filter(rule => rule.on).map(rule => ruleMeta(rule.key).name)
  return names.length ? t('无法拖动：已启用自动消耗规则（{rules}）。请先在「消耗顺序」中关闭这些规则，再手动调整。', { rules: names.join('、') })
    : t('自动消耗排序已启用，请先关闭规则再手动调整')
}

export function groupSortSummary(rules: GroupSortRule[]): string {
  return rules
    .filter(rule => rule.on)
    .map(rule => {
      if (rule.key === 'credit') return rule.dir === 'soon' ? t('到期 近→远') : t('到期 远→近')
      if (rule.key === 'balance') return rule.dir === 'high' ? t('余额大优先') : t('余额小优先')
      return rule.dir === 'new' ? t('添加 新→旧') : t('添加 旧→新')
    })
    .join(' · ')
}

type RuleState = 'ready' | 'no-data' | 'mixed-units' | 'unsupported' | 'upgrade'

function ruleDetailTitle(rule: GroupSortRule, state: RuleState): string {
  if (state === 'upgrade') return t('当前网关不支持余额排序，请先更新网关')
  if (rule.key === 'balance') {
    if (state === 'unsupported') return t('这一家没有可用余额查询')
    if (state === 'mixed-units') return t('账号余额单位不一致，暂不按余额排序，继续比较其他规则')
    if (state === 'no-data') return t('暂无可比较余额；查到同单位的数值后自动生效，比例与无限额度不参与')
  }
  if (state === 'unsupported') return t('这一家查不到积分到期时间')
  if (state === 'no-data') return rule.on
    ? t('暂无数据：先查询一次余额，之后会自动按到期排序')
    : t('暂无数据：先查询一次余额，可按需启用到期排序')
  return ruleMeta(rule.key).hint
}

function ruleStatusLabel(state: RuleState): { text: string; warn: boolean } | null {
  if (state === 'upgrade') return { text: t('请更新网关'), warn: true }
  if (state === 'unsupported') return { text: t('不支持'), warn: true }
  if (state === 'mixed-units') return { text: t('单位不一致'), warn: true }
  if (state === 'no-data') return { text: t('暂无数据'), warn: false }
  return null
}

function GroupIcon({ name, size = 15 }: { name: 'sort' | 'layers' | 'info' | 'lock'; size?: number }) {
  if (name === 'sort' || name === 'info') {
    const html = shared().wbIcons?.icon?.(name, size)
    if (html) return <span className='acct-dlg-icon' aria-hidden='true' dangerouslySetInnerHTML={{ __html: html }} />
  }
  if (name === 'lock') {
    return (
      <span className='acct-dlg-icon' aria-hidden='true'>
        <svg viewBox='0 0 24 24' width={size} height={size}>
          <g fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round'>
            <rect x='4.5' y='10' width='15' height='10.5' rx='2' />
            <path d='M8 10V7a4 4 0 0 1 8 0v3' />
          </g>
        </svg>
      </span>
    )
  }
  return (
    <span className='acct-dlg-icon' aria-hidden='true'>
      <svg viewBox='0 0 24 24' width={size} height={size}>
        <g fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' strokeLinejoin='round'>
          <path d='m12 2 9 4.5-9 4.5-9-4.5L12 2Z' />
          <path d='m3 12 9 4.5 9-4.5' />
          <path d='m3 17.5 9 4.5 9-4.5' />
        </g>
      </svg>
    </span>
  )
}

function RuleRow({ rule, priority, isLast, state, busy, onChange }: {
  rule: GroupSortRule
  priority: number
  isLast: boolean
  state: RuleState
  busy: boolean
  onChange: (patch: Partial<GroupSortRule>) => void
}) {
  const meta = ruleMeta(rule.key)
  const blocked = state === 'unsupported' || state === 'upgrade'
  const statusTag = ruleStatusLabel(state)
  const detailTitle = ruleDetailTitle(rule, state)
  const off = !blocked && !rule.on
  return (
    <div className={cn('grp-rule-row', off && 'is-off')} title={detailTitle}>
      <span className='text-center text-[11px] font-semibold text-subtle tabular-nums'>{priority}</span>
      <Checkbox checked={rule.on && !blocked} disabled={blocked || busy}
        aria-label={meta.name}
        onCheckedChange={next => onChange({ on: next === true })} />
      <span className='flex min-w-0 items-center gap-1.5'>
        <span className={cn('truncate text-[12.5px] font-medium', (blocked || off) && 'text-subtle')}>
          {meta.name}
        </span>
        {statusTag ? (
          <span className={cn('flex-none text-[11px]', statusTag.warn ? 'text-warning' : 'text-subtle')}>
            {statusTag.text}
          </span>
        ) : null}
      </span>
      {!blocked ? (
        <Select value={rule.dir} disabled={!rule.on || busy}
          onValueChange={value => onChange({ dir: value } as Partial<GroupSortRule>)}>
          <SelectTrigger className='h-[28px] w-full text-[11.5px]' aria-label={t('{name}的方向', { name: meta.name })}>
            <SelectValue>{meta.options.find(item => item.value === rule.dir)?.label || ''}</SelectValue>
          </SelectTrigger>
          <SelectContent>
            {meta.options.map(item => (
              <SelectItem key={item.value} value={item.value}>{item.label}</SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : (
        <span className='rounded-xs border border-dashed border-border py-1 text-center text-[11px] text-subtle'>
          {t('不可用')}
        </span>
      )}
      <span className='flex flex-col gap-0.5'>
        <Button size='default' variant='ghost' type='button' disabled={priority <= 1 || busy}
          className='h-3.5 w-5 rounded-[3px] text-subtle hover:bg-nav-hover hover:text-foreground disabled:cursor-default disabled:opacity-30'
          title={t('提高优先级')} aria-label={t('提高优先级')}
          onClick={() => onChange({ __move: 'up' } as unknown as Partial<GroupSortRule>)}>
          <svg viewBox='0 0 24 24' width='10' height='10' className='mx-auto block'>
            <path fill='none' stroke='currentColor' strokeWidth='2.4' strokeLinecap='round' strokeLinejoin='round' d='m6 14 6-6 6 6' />
          </svg>
        </Button>
        <Button size='default' variant='ghost' type='button' disabled={isLast || busy}
          className='h-3.5 w-5 rounded-[3px] text-subtle hover:bg-nav-hover hover:text-foreground disabled:cursor-default disabled:opacity-30'
          title={t('降低优先级')} aria-label={t('降低优先级')}
          onClick={() => onChange({ __move: 'down' } as unknown as Partial<GroupSortRule>)}>
          <svg viewBox='0 0 24 24' width='10' height='10' className='mx-auto block'>
            <path fill='none' stroke='currentColor' strokeWidth='2.4' strokeLinecap='round' strokeLinejoin='round' d='m6 10 6 6 6-6' />
          </svg>
        </Button>
      </span>
    </div>
  )
}

function SortingContent({
  rules,
  creditState,
  balanceRuleState,
  summary,
  manualLocked,
  balanceEnabled,
  busy,
  routeContext,
  onChangeRule,
}: {
  rules: GroupSortRule[]
  creditState: RuleState
  balanceRuleState: RuleState
  summary: string
  manualLocked: boolean
  balanceEnabled: boolean
  busy: boolean
  routeContext?: React.ReactNode
  onChangeRule: (key: GroupSortRule['key'], patch: Partial<GroupSortRule>) => void
}) {
  return (
    <TooltipProvider delay={160}>
      <div className='flex flex-col gap-3'>
        {routeContext}
        <div className='grp-rule-list'>
          {rules.map((rule, index) => (
            <RuleRow
              key={rule.key}
              rule={rule}
              priority={index + 1}
              isLast={index === rules.length - 1}
              state={rule.key === 'credit' ? creditState : rule.key === 'balance' ? balanceRuleState : 'ready'}
              busy={busy}
              onChange={patch => onChangeRule(rule.key, patch)}
            />
          ))}
          <div className='grp-rule-row is-fallback' title={t('上面所有规则都相同时，保持你拖出来的顺序')}>
            <span className='text-center text-[11px] font-semibold text-subtle tabular-nums'>{rules.length + 1}</span>
            <span className='inline-flex items-center justify-center text-subtle' title={t('固定兜底，不受开关影响')}>
              <GroupIcon name='lock' size={12} />
            </span>
            <span className='text-[12.5px] font-medium text-subtle'>{t('组内手动顺序')}</span>
            <span className='text-[11px] text-subtle'>{t('固定兜底')}</span>
          </div>
        </div>

        <div className='grp-summary-strip'>
          <span className='min-w-0 truncate'>
            {manualLocked
              ? t('生效中：{rules}（手动拖动已锁定）', { rules: summary })
              : t('仅按手动顺序，可在列表中拖动调整')}
          </span>
          <Tooltip>
            <TooltipTrigger render={
              <Button variant='ghost' size='xs' type='button'
                className='h-6 flex-none gap-1 px-1.5 text-[11px] font-normal text-subtle hover:text-foreground'
                aria-label={t('规则说明')} />
            }>
              <GroupIcon name='info' size={12} />
              <span>{t('规则说明')}</span>
            </TooltipTrigger>
            <TooltipContent className='max-w-[320px] space-y-1.5 leading-relaxed'>
              <div>{t('按优先级从上到下依次比较，前一项相同时比较下一项。账号页与全局路由共用，对后续新增账号持续生效；模型独立顺序会覆盖全局。')}</div>
              <div>{t('严格按消耗顺序使用账号需选择「顺序优先」；轮询、会话粘性及账号保护仍按原设置生效。')}</div>
              {balanceEnabled ? (
                <div>{t('余额排序使用最近一次成功查询的总余额，仅比较同单位数值；未知、比例和无限额度不视为零余额。')}</div>
              ) : null}
            </TooltipContent>
          </Tooltip>
        </div>
      </div>
    </TooltipProvider>
  )
}

export function GroupSettingsDialog({
  provider,
  onClose,
  accounts,
  sorting,
  routeContext,
  allowBatch = false,
  initialPane = 'sorting',
}: {
  provider: string
  onClose: () => void
  accounts?: AccountRecord[]
  sorting?: AccountSorting | null
  routeContext?: React.ReactNode
  allowBatch?: boolean
  initialPane?: GroupPaneId
}) {
  // 订阅 store：规则或账号状态一改立即重画
  const version = React.useSyncExternalStore(subscribe, () => getStore().version)
  const [pane, setPane] = React.useState<GroupPaneId>(allowBatch ? initialPane : 'sorting')
  const [loadedKey, setLoadedKey] = React.useState('')
  const [detailsLoading, setDetailsLoading] = React.useState(false)
  const [detailsError, setDetailsError] = React.useState('')
  const [detailsRetry, setDetailsRetry] = React.useState(0)
  const batchRunRef = React.useRef<(() => void) | null>(null)
  const [batchFooter, setBatchFooter] = React.useState<BatchPanelFooterState>({
    busy: false,
    canExecute: false,
    destructive: false,
    verb: t('修改代理'),
  })

  const rules = groupSortRules(provider)
  const label = shared().wbProviders?.labelOf?.(provider) || provider
  const { src: icon, onError: onIconError } = useProviderIcon(provider)
  const sortSnapshot = sorting || getStore().sorting
  const members = React.useMemo(
    () => (accounts || allAccounts()).filter(account => providerOf(account) === provider),
    [accounts, provider, version],
  )
  const memberIds = React.useMemo(() => members.map(account => account.id), [members])
  const memberKey = React.useMemo(() => [...memberIds].sort().join(','), [memberIds])
  const enabledCount = React.useMemo(() => members.filter(isEnabled).length, [members])
  const disabledCount = members.length - enabledCount
  const limitedCount = React.useMemo(
    () => members.filter(account => isLimitedNow(account, usageEntryOf(account), tokenUsageOf(account))).length,
    [members],
  )

  const creditSortState = sortSnapshot?.creditSortStates?.[provider]
  const creditSupported = supportsCreditSort(provider, sortSnapshot)
  const creditHasData = React.useMemo(
    () => creditSortState ? creditSortState === 'ready'
      : members.some(account => sortSnapshot
        ? sortSnapshot.creditExpiresAt[account.id] != null
        : creditExpiryOf(usageEntryOf(account)) !== null),
    [provider, version, members, sorting, sortSnapshot, creditSortState],
  )
  const creditState: RuleState = creditSortState
    ? (creditSortState === 'noData' ? 'no-data' : creditSortState)
    : (!creditSupported ? 'unsupported' : creditHasData ? 'ready' : 'no-data')
  const balanceState: BalanceSortState = sortSnapshot?.balanceSortStates?.[provider]
    || (supportsBalanceSort(provider, sortSnapshot)
      ? balanceSortStateOf(members.map(account => accountSortBalanceOf(usageEntryOf(account)))) : 'unsupported')
  const balanceRuleState: RuleState = sortSnapshot && !sortSnapshot.balanceSortStates ? 'upgrade'
    : balanceState === 'mixedUnits' ? 'mixed-units' : balanceState === 'noData' ? 'no-data' : balanceState
  const activeRules = activeGroupSortRules(provider, rules, sortSnapshot)
  const summary = groupSortSummary(activeRules)
  const balanceEnabled = activeRules.some(rule => rule.key === 'balance')
  const manualLocked = activeRules.length > 0
  const customized = hasCustomGroupSort(provider)
  const sortBusy = getStore().sortBusy
  const interactionBusy = sortBusy || (allowBatch && pane === 'batch' && batchFooter.busy)

  // 按需懒加载本组账号详情：平时调消耗顺序零等待瞬开，只有切到批量操作分区才拉详情
  React.useEffect(() => {
    if (!allowBatch || pane !== 'batch') return
    if (!memberIds.length) {
      setLoadedKey('')
      setDetailsLoading(false)
      setDetailsError('')
      return
    }
    if (loadedKey === memberKey && !detailsError) return
    let cancelled = false
    setDetailsLoading(true)
    setDetailsError('')
    void ensureAccountsDetails(memberIds).then(() => {
      if (cancelled) return
      setLoadedKey(memberKey)
      setDetailsLoading(false)
    }).catch(error => {
      if (cancelled) return
      setDetailsLoading(false)
      setDetailsError(errorMessage(error))
    })
    return () => { cancelled = true }
  }, [allowBatch, pane, memberKey, memberIds, loadedKey, detailsError, detailsRetry])

  const changeRule = (key: GroupSortRule['key'], patch: Partial<GroupSortRule>) => {
    const op = (patch as unknown as { __move?: 'up' | 'down' }).__move
    const next = rules.map(rule => ({ ...rule }))
    const index = next.findIndex(rule => rule.key === key)
    if (index < 0) return
    if (op) {
      const to = op === 'up' ? index - 1 : index + 1
      if (to < 0 || to >= next.length) return
      const [moved] = next.splice(index, 1)
      next.splice(to, 0, moved)
    } else {
      next[index] = { ...next[index], ...patch } as GroupSortRule
    }
    void setGroupSortRules(provider, next)
  }

  const avatar = (
    <span className='inline-flex size-[26px] flex-none items-center justify-center'>
      {icon
        ? <img src={icon} alt='' className='size-[26px] rounded-md object-contain' loading='lazy' onError={onIconError} />
        : <span className='inline-flex size-[26px] items-center justify-center rounded-md bg-surface-3 text-[13px] font-bold text-muted-foreground'>
            {String(label || '?').trim().slice(0, 1).toUpperCase()}
          </span>}
    </span>
  )

  /* ── 路由页精简模式（仅消耗顺序，不暴露批量操作） ───────────── */
  if (!allowBatch) {
    return (
      <Dialog open onOpenChange={next => { if (!next && !sortBusy) onClose() }}>
        <DialogContent className='grp-settings-dialog-compact' showCloseButton={!sortBusy}>
          <DialogHeader>
            {avatar}
            <DialogTitle>{t('{name} · 分组设置', { name: t(label) })}</DialogTitle>
          </DialogHeader>
          <DialogBody className='overflow-y-auto'>
            <SortingContent
              rules={rules}
              creditState={creditState}
              balanceRuleState={balanceRuleState}
              summary={summary}
              manualLocked={manualLocked}
              balanceEnabled={balanceEnabled}
              busy={sortBusy}
              routeContext={routeContext}
              onChangeRule={changeRule}
            />
          </DialogBody>
          <DialogFooter>
            <Button variant='ghost' size='sm' disabled={!customized || sortBusy}
              title={customized
                ? creditSupported ? t('恢复默认：仅开启最快到期优先') : t('恢复默认：仅按手动顺序')
                : t('当前已经是默认规则')}
              onClick={() => void setGroupSortRules(provider, null)}>
              {t('恢复默认')}
            </Button>
            <span className='mr-auto text-[11px] text-subtle'>{sortBusy ? t('保存中…') : t('改动即时生效')}</span>
            <Button variant='default' disabled={sortBusy} onClick={onClose}>{t('完成')}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    )
  }

  /* ── 账号页完整模式（方案 B：左导右内容，合并消耗顺序 + 批量操作本组） */
  return (
    <Dialog open onOpenChange={next => { if (!next && !interactionBusy) onClose() }}>
      <DialogContent className='acct-settings-dialog grp-settings-dialog' showCloseButton={!interactionBusy}>
        <DialogHeader className='acct-dlg-header'>
          <div className='acct-dlg-avatar'>{avatar}</div>
          <div className='acct-dlg-identity'>
            <div className='acct-dlg-title-row'>
              <DialogTitle>{t('{name} · 分组设置', { name: t(label) })}</DialogTitle>
            </div>
            <p>
              <span>
                {t('{total} 个账号 · 启用 {enabled} · 禁用 {disabled}{limited}', {
                  total: members.length,
                  enabled: enabledCount,
                  disabled: disabledCount,
                  limited: limitedCount > 0 ? t(' · 限流 {n}', { n: limitedCount }) : '',
                })}
              </span>
            </p>
          </div>
        </DialogHeader>

        <DialogBody className='acct-dlg-body'>
          <div className='acct-dlg'>
            <Sidebar className='acct-dlg-rail' aria-label={t('分组设置导航')}>
              <NavList className='acct-dlg-nav'>
                <div className='acct-dlg-nav-label'>{t('组级规则')}</div>
                <NavItem
                  active={pane === 'sorting'}
                  disabled={interactionBusy}
                  className='shadow-none'
                  icon={<GroupIcon name='sort' size={15} />}
                  trailing={customized ? <span className='acct-dlg-dirty-dot' aria-label={t('已自定义')} /> : undefined}
                  onClick={() => setPane('sorting')}
                >
                  {t('消耗顺序')}
                </NavItem>

                <div className='acct-dlg-nav-divider' />

                <div className='acct-dlg-nav-label'>{t('批量维护')}</div>
                <NavItem
                  active={pane === 'batch'}
                  disabled={interactionBusy}
                  className='shadow-none'
                  icon={<GroupIcon name='layers' size={15} />}
                  onClick={() => setPane('batch')}
                >
                  {t('批量操作 · {count}', { count: members.length })}
                </NavItem>
              </NavList>
            </Sidebar>

            <div className='acct-dlg-main'>
              <div className='acct-dlg-pane-head'>
                <div>
                  <h3>{pane === 'sorting' ? t('消耗顺序') : t('批量操作')}</h3>
                </div>
                <span className={cn('acct-dlg-scope', pane === 'sorting' && 'shared')}>
                  {pane === 'sorting'
                    ? t('持续生效')
                    : t('仅当前 {count} 个账号', { count: members.length })}
                </span>
              </div>

              <div className='acct-dlg-scroll' aria-busy={sortBusy || detailsLoading || batchFooter.busy}>
                <div className='acct-dlg-pane'>
                  {pane === 'sorting' ? (
                    <SortingContent
                      rules={rules}
                      creditState={creditState}
                      balanceRuleState={balanceRuleState}
                      summary={summary}
                      manualLocked={manualLocked}
                      balanceEnabled={balanceEnabled}
                      busy={sortBusy}
                      routeContext={routeContext}
                      onChangeRule={changeRule}
                    />
                  ) : !memberIds.length ? (
                    <p className='detail'>{t('当前分组没有可操作的账号。')}</p>
                  ) : detailsLoading ? (
                    <div className='flex min-h-[200px] items-center justify-center gap-2 text-xs text-subtle'>
                      <Spinner className='size-3.5' />
                      <span>{t('正在读取本组 {count} 个账号配置…', { count: memberIds.length })}</span>
                    </div>
                  ) : detailsError ? (
                    <div className='flex min-h-[200px] flex-col items-center justify-center gap-2.5 text-center'>
                      <p className='detail m-0 text-destructive'>{t('读取账号详情失败：{message}', { message: detailsError })}</p>
                      <Button variant='outline' size='sm' onClick={() => setDetailsRetry(n => n + 1)}>{t('重试')}</Button>
                    </div>
                  ) : (
                    <BatchOperationsPanel
                      key={provider}
                      ids={memberIds}
                      action='proxy'
                      provider={provider}
                      runRef={batchRunRef}
                      onDone={onClose}
                      onAllRemoved={onClose}
                      onStateChange={setBatchFooter}
                    />
                  )}
                </div>
              </div>
            </div>
          </div>
        </DialogBody>

        <DialogFooter className='acct-dlg-footer'>
          {pane === 'sorting' ? (
            <>
              <Button variant='ghost' size='sm' disabled={!customized || sortBusy}
                title={customized
                  ? creditSupported ? t('恢复默认：仅开启最快到期优先') : t('恢复默认：仅按手动顺序')
                  : t('当前已经是默认规则')}
                onClick={() => void setGroupSortRules(provider, null)}>
                {t('恢复默认')}
              </Button>
              <span className='mr-auto text-[11px] text-subtle'>{sortBusy ? t('保存中…') : t('改动即时生效')}</span>
              <div className='acct-dlg-footer-actions'>
                <Button variant='default' disabled={sortBusy} onClick={onClose}>{t('完成')}</Button>
              </div>
            </>
          ) : (
            <>
              <div className='mr-auto' />
              <div className='acct-dlg-footer-actions'>
                <Button variant='outline' disabled={batchFooter.busy} onClick={onClose}>{t('关闭')}</Button>
                <Button
                  variant={batchFooter.destructive ? 'destructive' : 'default'}
                  disabled={!memberIds.length || detailsLoading || Boolean(detailsError) || !batchFooter.canExecute}
                  onClick={() => batchRunRef.current?.()}
                >
                  {batchFooter.busy ? t('执行中…') : t('执行（{action}）', { action: batchFooter.verb })}
                </Button>
              </div>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
