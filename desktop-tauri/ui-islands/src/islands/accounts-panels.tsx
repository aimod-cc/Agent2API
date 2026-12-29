/**
 * 账号表的**行与单元格**（替换 ui/accounts-table.js 的单元格渲染 + ui/accounts-model.js
 * 的 ⋯ 菜单 / 行内面板 HTML + ui/accounts-view.js 的菜单交互）。
 *
 * ── 为什么还留着 legacy 类名 ─────────────────────────────────
 * 表格的每一格都有 page-accounts-table.css 里量出来的尺寸与排版（列宽预算、
 * `.acct-actions` 的四颗按钮预算…）。迁移只换**控件**，布局类名原样保留：
 * 换掉的控件走组件库（Button / Badge / Switch / Checkbox / Select / Popover），
 * 而 `.usage-sum`（读数，不可点）与 `.order-cell`（分组模式的拖动把手 + 组内序号）
 * 这两处组件库没有对应件，保持原标记形态 —— 见最终报告的「组件库缺口」。
 *
 * ── 分组化（2026-10）删掉的两块 ────────────────────────────────
 *   · `PriorityStepper`（数字框 + 两枚箭头的优先级控件）：顺序改由拖拽表达，
 *     连它承载的「↑ = 数值变小」那套方向语义一起下线 —— 现在只有「拖到哪一行」
 *     一种表达（落在目标行上方 / 下方，由 accounts-queue-drag 判定）。
 *   · `ProviderCell`（按 provider 上色的徽章）：家名与图标搬到了分组带
 *     （`GroupBandRow`），行里不再重复。`.pbadge` 这一族样式留在 CSS 里 ——
 *     报表页的账号行还在用（report-page.tsx 自己的那一枚）。
 */

import * as React from 'react'
import {
  Badge,
  BadgeDot,
  Meter,
  Button,
  Checkbox,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Spinner,
  Switch,
  Tooltip,
  TooltipArrow,
  TooltipContent,
  TooltipProvider,
  TooltipTrigger,
  cn,
  TableRow, TableCell, TableHeader, TableHead as UiTableHead } from '@ui'
import { formatTime, numberText, poolItemLabel, POOL_VALUE_PREFIX, shared, type AccountRecord, type LimiterRule, type TokenReading, type UsageEntry } from './accounts-shared'
import {
  accountTags, activeLimits, balanceBlockedOf,
  displayNameOf, expiryMillis, formatIntervalSeconds, formatResetText,
  formatTokenCount, identifierKeyOf, identifierOf, isDesktopAccount, isEnabled, isFreePlan, planBadgeLabel,
  providerFeatures,
  providerOf, supportsCreditDetail, supportsCreditExpiry, supportsUsage, supportsUsageDetail,
  tokenBlockedOf, tokenCountdownText, tokenDisableTriggeredOf, tokenExpiryOf, tokenReadingForRule,
  tokenRulesOf, tokenWindowInfo, zcodePlanStateLabel,
} from './accounts-domain'
import { CreditDetailButton, creditRowsOf } from './accounts-credit-detail'
import { creditExpirySummaryOf, creditExpiryText, creditExpiryUnitOf } from '../../../ui-shared/credit-expiry'
import { useDisplayClock } from '../../../ui-shared/use-display-clock'
import { UsageWindowsCell, usageWindows } from './accounts-usage-windows'
import { CodexResetCreditsBadge, openCodexResetCreditsDialog } from './accounts-codex-reset-credits'
import { CodexSwitchButton, useCodexLocalActive } from './accounts-codex-switch'
import { GroupBalanceBadge, groupBalanceOf } from './accounts-usage-group'
import { dailyBurnRevision, groupDailyBurnOf } from './accounts-daily-burn'
import { GroupDailyBurnBadge } from './accounts-daily-burn-cell'
import { accountReloginText } from './accounts-authorization'
import { credentialExpiryRowsOf, credentialExpiryText, type CredentialExpiryRow } from '../../../ui-shared/credential-expiry'
import { balanceWalletOf, creditStatisticsWalletsOf, isSingleScalarBalanceWindows, isSnapshotWallet, isUsageNoQuota, snapshotReadingsOf, usageAggregateOf, usageAvailableViewOf, usageEmptyStateOf, usageHeadlineAmountOf, usageModelQuotasOf, usageSupplementReadingsOf, usageUnitLabel, usageWarningsOf, usageWindowLabel, usageWindowView } from '../../../ui-shared/usage-readings'
import { LimitDetailButton, limitRowsOf } from './accounts-limit-detail'
import { upstreamCooldownOf, upstreamSuspendedReasonOf } from '../../../ui-shared/account-upstream-state'
import { LimiterStatus } from './accounts-limiter-status'
import { limiterHit } from './accounts-limiter-model'
import {
  PROXY_DIRECT_VALUE, PROXY_CUSTOM_CURRENT, PROXY_CUSTOM_EDIT, applyProxyPick,
  connectionsOf, getStore, subscribe, subscribeProxyPool, groupSortRules, maskName, openGroupDialog, openSettingsDialog,
  poolError, providerGroupColorHex, providerGroupMeta, proxyPoolSnapshot, queryGroupUsage, queryUsageOnce, setAccountEnabled, setGroupEnabled,
  tokenUsageOf, toggleGroupCollapsed, toggleNamesHidden, usageEntryOf, usageFailureOf, usageFailureStatusOf, usageUpdatedAtOf,
} from './accounts-data'
import type { AccountGroup } from './accounts-domain'
import { activeGroupSortRules, groupSortSummary, manualOrderBlockedMessage } from './accounts-group-settings'
import { exportAccountFiles } from './accounts-export'
import { openManualWarmupDialog } from './accounts-warmup'
import { useProviderIcon } from './provider-icon'
import { usageTaskPending } from '../../../ui-shared/usage-query-task'
import { cancelUsageQuery } from './accounts-usage-tasks'
import { usageSettlementOf } from './accounts-usage-cache'
import {
  CheckCircleSmallIcon, CheckMarkSmallIcon, ClockSmallIcon, USAGE_BUTTON_FLASH_MS, UsageDeltaChip,
  UsageFailurePopover, UsageInlineRightStatus, UsagePlainInlinePill, WarnSmallIcon,
  useUsageFeedbackState, useUsageLiveClock, type UsageFeedbackState,
} from './accounts-usage-feedback'
import { DesktopLaunchButton, IsolatedActiveBadges, useRemoteLocalActiveClients, useRemoteLocalIsolatedClients } from './accounts-desktop-launch'
import { t } from '../i18n'
import { Empty } from '@ui'

/** 图标（icons.js 的内联 SVG 串）：整站共用一份图标集，这里只做注入 */
function iconHtml(name: string, size: number): string {
  return shared().wbIcons?.icon?.(name, size) || ''
}

/* ─── 顺序列（组内）──────────────────────────── */

/**
 * 顺序格：`⠿ #N` —— 左边是拖动把手，右边是**组内序号**。
 *
 * ── 为什么不再有数字输入与 ↑↓ ────────────────────────────────
 * 顺序改由拖拽表达（组序拖分组带、组内拖这一格），数字本身不再是用户要维护的东西：
 * 全局 `priority` 由「组顺位 → 组内顺位」编译出来（后端 `reorder_accounts` 整队重编号），
 * 界面上留一个可编辑的号码栏，等于给同一件事留了两个口径。旧的优先级列（数字 + 两枚
 * 箭头）因此整体下线，`commitPriority` / `moveAccount` 两个动作也随之不再被调用。
 *
 * 把手是**唯一**的拖动起点（不是整行都能拖）：行里还有开关、下拉、按钮，整行可拖会
 * 让「点一下开关」变成「拖走了一行」。序号显示的是它在**本组内**的位次，组与组之间的
 * 先后由分组带的顺位表达 —— 两者合起来才是真实的尝试顺序。
 *
 * ── `sortActive`：这一组开着排序规则时把手锁定 ────────────────
 * 顺序此时由规则算出来，拖它没有意义（松手之后一次重排又会按规则排回去）。
 * 把手压淡、光标换成禁止，点击给一次说明（由 accounts-queue-drag 的 onLockedAttempt
 * 统一提示）—— 静默不响应会让人以为界面卡了。
 */
export function OrderCell({ account, rank, sortActive }: {
  account: AccountRecord
  rank: number
  sortActive?: boolean
}) {
  const label = t('组内第 {rank} 位', { rank })
  return (
    <div className='order-cell'>
      <span className={`order-grip${sortActive ? ' locked' : ''}`} role='button' tabIndex={-1}
        aria-label={t('拖动调整组内顺序')}
        aria-disabled={sortActive || undefined}
        title={sortActive
          ? manualOrderBlockedMessage(activeGroupSortRules(providerOf(account), groupSortRules(providerOf(account))))
          : t('按住拖动，调整这个账号在本组内的顺序')}
        dangerouslySetInnerHTML={{ __html: iconHtml('gripVertical', 14) }} />
      <span className='order-rank' title={label}>{`#${rank}`}</span>
    </div>
  )
}

/* ─── 分组带 ────────────────────────────────── */

/**
 * 分组带的 ⋯ 菜单：整组启用 / 禁用、预热本组、导出本组账号、折叠本组。
 *
 * 参数化的本组批量操作（修改代理、并发上限、速率、查询设置、限制器、刷新 Token、删除）
 * 已合并入左侧齿轮按钮的「分组设置」弹窗，此处仅保留一键/单一动作。
 * 折叠那一项与整条组头共用同一个状态 —— 已经收起的那一组显示「展开这一组」。
 */
function GroupMenu({ group, ids, collapsed }: { group: AccountGroup; ids: string[]; collapsed: boolean }) {
  const [open, setOpen] = React.useState(false)
  const itemClass = 'w-full justify-start px-2 font-normal'
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger render={<Button size='default' variant='ghost' type='button' className='grp-iconbtn' title={t('本组操作')} />}>⋯</PopoverTrigger>
      <PopoverContent align='end' sideOffset={4} className='w-[196px] p-1.5'>
        <div className='flex flex-col gap-0.5'>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('启用这一组里的全部账号（含被筛选隐藏的）')}
            onClick={() => { setOpen(false); void setGroupEnabled(ids, true) }}>
            {t('全部启用（{n}）', { n: ids.length })}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('禁用这一组里的全部账号（含被筛选隐藏的）')}
            onClick={() => { setOpen(false); void setGroupEnabled(ids, false) }}>
            {t('全部禁用（{n}）', { n: ids.length })}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('向本组启用的满额账号发送极简对话，提前启动重置倒计时')}
            onClick={() => {
              setOpen(false)
              const enabledIds = group.members.filter(isEnabled).map(account => account.id)
              openManualWarmupDialog(t('预热 {name} 本组', { name: t(group.label) }), enabledIds)
            }}>
            {t('预热本组')}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('导出本组全部账号，每个账号一个 JSON 文件（含被筛选隐藏的）')}
            onClick={() => { setOpen(false); void exportAccountFiles({ provider: group.provider }) }}>
            {t('导出本组账号')}
          </Button>
          <div className='my-1 h-px bg-hairline' />
          <Button variant='ghost' size='sm' className={itemClass}
            onClick={() => { setOpen(false); toggleGroupCollapsed(group.provider) }}>
            {collapsed ? t('展开这一组') : t('折叠这一组')}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

/**
 * 分组带：一家的分隔横幅（`<tbody>` 的第一行，通栏一格）。
 *
 * 从左到右：拖动把手（整组顺位的唯一拖动起点）→ 顺位 → 家图标 + 家名 → 统计
 * （N 个账号 · 启用 x · 禁用 y · 限流 z）→ 组头读数 → 添加账号、设置与 ⋯ 菜单。
 * 统计读的永远是**整组**（「这一家有多少账号」不随筛选变）；读数的口径由设置里
 * 的开关决定（见 `groupBalanceOf`）：默认整组，打开后只算当前可见的行。
 *
 * 样式刻意保持中性（surface 底 + 一条 hairline）：一家一色会让整页像调色板，
 * 而「哪一段是哪一家」由家名与图标已经说清楚了。
 */
export function GroupBandRow({ group, collapsed, colSpan, pageCount, loadingCount = 0, virtualIndex, measure, stickyTop, groupLocked, groupLockTitle, showDailyBurn, onOpenGroupOrder }: {
  group: AccountGroup
  collapsed: boolean
  colSpan: number
  pageCount?: number
  loadingCount?: number
  virtualIndex?: number
  measure?: (element: HTMLTableRowElement | null) => void
  stickyTop?: number
  groupLocked?: boolean
  groupLockTitle?: string
  showDailyBurn?: boolean
  onOpenGroupOrder?: (provider?: string) => void
}) {
  const now = useDisplayClock()
  const { src: icon, onError: onIconError } = useProviderIcon(group.provider)
  React.useSyncExternalStore(subscribe, dailyBurnRevision)
  // 合计口径：默认整组（`members`），设置里打开「按筛选」后改用可见行（`accounts`）。
  // 分页不参与 —— 见 groupBalanceOf 的说明。
  const filtered = getStore().groupTotalFiltered
  const members = filtered ? group.accounts : group.members
  // 「值不值得画合计」看的是**整组**有几个账号（一个账号的组，合计与下面那行读数
  // 逐字重复）；而**加哪些账号**看的是当前口径。两者不能合成一个判据：按筛选口径下
  // 筛出唯一一行时，合计正是用户要的那个数（100），不能因为「可见只剩一行」就藏掉。
  const worthSumming = group.members.length > 1 && members.length > 0
  const balance = group.summary?.balance ? { ...group.summary.balance, ratio: group.summary.balance.ratio ? {
    ...group.summary.balance.ratio,
    windows: group.summary.balance.ratio.windows.map(row => ({ ...row, label: row.label.split(' · ').map(part =>
      part === 'daily' ? t('每日') : part === 'weekly' ? t('每周') : part === 'monthly' ? t('每月') : part === '5h' ? t('{n} 小时', { n: 5 }) : part).join(' · ') })),
  } : null } : worthSumming && members.some(supportsUsage)
    ? groupBalanceOf(members, filtered ? 'filtered' : 'group', now)
    : null
  const groupDailyBurn = showDailyBurn && (group.summary?.total ?? group.members.length) > 1
    ? (group.summary?.dailyBurn ?? (worthSumming && members.some(supportsUsage) ? groupDailyBurnOf(members) : null))
    : null
  /**
   * 整条分组带可点折叠。
   *
   * 判定「这一下算不算点击带宽」交给事件目标：落在按钮 / 拖动把手 / 链接 / 表单控件
   * 上的点击都有各自的动作，不能顺手把组收起来。放在容器上而不是每个子元素上，
   * 是因为带宽里还有家名、统计、合计这些纯文本 —— 用户点它们时心里想的就是「收起来」。
   */
  const onBandClick = (event: React.MouseEvent<HTMLTableCellElement>) => {
    if ((event.target as Element | null)?.closest?.('button, a, input, select, label, .queue-grip')) return
    // 拖选文字时（正在复制账号名）不折叠：那一下是选择而不是点击
    if (String(window.getSelection?.() || '').length > 0) return
    toggleGroupCollapsed(group.provider)
  }
  const sortSummary = groupSortSummary(activeGroupSortRules(group.provider, groupSortRules(group.provider)))
  const groupMemberIds = React.useMemo(() => group.members.map(account => account.id), [group.members])
  const groupUsageIds = React.useMemo(
    () => group.members.filter(account => supportsUsage(account) && account.available !== false).map(account => account.id),
    [group.members],
  )
  const groupBusy = React.useSyncExternalStore(subscribe, () => {
    const inflight = getStore().usageInflight
    let busy = 0
    for (const id of groupUsageIds) if (inflight.has(id)) busy++
    return busy
  })
  const groupDone = Math.max(0, groupUsageIds.length - groupBusy)
  const prevBusyRef = React.useRef(groupBusy)
  const [groupFlash, setGroupFlash] = React.useState<{ kind: 'ok' | 'warn'; label: string } | null>(null)
  React.useEffect(() => {
    const prevBusy = prevBusyRef.current
    prevBusyRef.current = groupBusy
    if (groupBusy > 0) {
      if (groupFlash) setGroupFlash(null)
      return
    }
    if (prevBusy > 0 && groupUsageIds.length > 0) {
      const tasks = getStore().usageTasks
      let failedCount = 0
      let okCount = 0
      for (const id of groupUsageIds) {
        const task = tasks.get(id)
        const member = group.members.find(account => account.id === id)
        const failureStatus = member ? usageFailureStatusOf(member) : null
        if (task?.status === 'failed' || task?.status === 'timeout' || failureStatus) failedCount++
        else if (task?.status === 'success') okCount++
      }
      if (failedCount > 0) {
        setGroupFlash({ kind: 'warn', label: t('失败 {n}', { n: failedCount }) })
      } else if (okCount > 0) {
        setGroupFlash({ kind: 'ok', label: t('已更新') })
      }
    }
  }, [groupBusy, groupUsageIds, group.members])
  React.useEffect(() => {
    if (!groupFlash) return
    const timer = window.setTimeout(() => setGroupFlash(null), 2400)
    return () => window.clearTimeout(timer)
  }, [groupFlash])
  return (
    <TableRow className='grp-band' data-provider={group.provider} data-index={virtualIndex} ref={measure}>
      <TableCell colSpan={colSpan} onClick={onBandClick}
        style={stickyTop === undefined ? undefined : { position: 'sticky', top: stickyTop, zIndex: 4, background: 'var(--surface)' }}>
        <div className='grp-band-inner'>
          <span className={`queue-grip${groupLocked ? ' locked' : ''}`} role='button' tabIndex={-1}
            aria-label={t('拖动调整整组顺序')}
            aria-disabled={groupLocked || undefined}
            title={groupLocked ? (groupLockTitle || t('当前列表不能拖动整组')) : t('按住拖动，调整这一家的组顺位（整组一起动）')}
            dangerouslySetInnerHTML={{ __html: iconHtml('gripVertical', 14) }} />
          <span className='grp-rank' title={t('组顺位：越小越先用（拖动分组带调整）')}>
            {t('第 {rank} 顺位', { rank: group.rank })}
          </span>
          <span className='grp-logo'>
            {icon
              ? <img src={icon} alt='' loading='lazy' onError={onIconError} />
              : <span className='grp-logo-txt'>{String(group.label || '?').trim().slice(0, 1).toUpperCase()}</span>}
          </span>
          <span className='grp-name'>{t(group.label)}</span>
          {(() => {
            const customGroup = providerGroupMeta(group.provider)
            if (!customGroup || getStore().filter.group !== 'all') return null
            return (
              <button
                type='button'
                className='inline-flex items-center gap-1.5 rounded-full border border-hairline bg-surface px-2 py-0.5 text-[11px] font-medium text-muted-foreground hover:border-border-strong hover:text-foreground transition-colors cursor-pointer'
                title={t('所属分组：{name}，点击调整分组', { name: customGroup.name })}
                onClick={event => {
                  event.stopPropagation()
                  onOpenGroupOrder?.(group.provider)
                }}
              >
                <span
                  className='size-1.5 rounded-full flex-none'
                  style={{ backgroundColor: providerGroupColorHex(customGroup.color) }}
                />
                <span>{customGroup.name}</span>
              </button>
            )
          })()}
          <span className='grp-stat'>{t('{total} 个账号 · 启用 {enabled} · 禁用 {disabled}{limited}', {
            total: group.summary?.total ?? group.members.length,
            enabled: group.summary?.enabled ?? group.enabled,
            disabled: group.summary?.disabled ?? group.disabled,
            limited: (group.summary?.limited ?? group.limited) > 0 ? t(' · 限流 {n}', { n: group.summary?.limited ?? group.limited }) : '',
          })}</span>
          {pageCount !== undefined ? <span className='grp-stat'>{t('本页 {n} 个', { n: pageCount })}</span> : null}
          {balance && (group.summary?.total ?? group.members.length) > 1 ? (
            <GroupBalanceBadge balance={balance} />
          ) : loadingCount > 0 && worthSumming && members.some(supportsUsage) ? (
            <span className='grp-balance' aria-hidden='true'>
              <span className='k'>{t('可用合计')}</span>
              <span className='acct-skel is-pill' style={{ width: 52, height: 11 }} />
            </span>
          ) : null}
          {groupDailyBurn ? <GroupDailyBurnBadge summary={groupDailyBurn} /> : null}
          {loadingCount > 0 ? (
            <span className='acct-grp-sync-tag' role='status'>
              {t('正在读取 {n} 条详情', { n: loadingCount })}
            </span>
          ) : null}
          {sortSummary ? (
            <Button size='default' variant='ghost' type='button' className='grp-sort-mark'
              title={t('当前排序规则：{rules}。点击调整', { rules: sortSummary })}
              onClick={() => openGroupDialog(group.provider)}>
              <span dangerouslySetInnerHTML={{ __html: iconHtml('sort', 10) }} />
              {sortSummary}
            </Button>
          ) : null}
          {groupBusy > 0 ? (
            <span className='uq-grp-progress' role='status'>
              <Spinner className='size-2.5' />
              <span>{t('查余额 {done}/{total}', { done: groupDone, total: groupUsageIds.length })}</span>
            </span>
          ) : groupFlash ? (
            <span
              className={cn(
                'uq-grp-progress',
                groupFlash.kind === 'ok' ? 'is-done-ok' : 'is-done-warn',
              )}
              role='status'
            >
              {groupFlash.kind === 'ok' ? <CheckCircleSmallIcon size={10.5} /> : <WarnSmallIcon size={10.5} />}
              <span>{groupFlash.label}</span>
            </span>
          ) : null}
          <span className='grp-spacer' />
          {groupUsageIds.length > 0 ? (
            <Button
              size='default'
              variant='ghost'
              type='button'
              className={cn('grp-iconbtn uq-grp-refresh', groupBusy > 0 && 'is-busy')}
              title={groupBusy > 0
                ? t('点击停止查询「{name}」余额', { name: t(group.label) })
                : t('查询「{name}」本组全部账号余额', { name: t(group.label) })}
              aria-label={groupBusy > 0
                ? t('点击停止查询「{name}」余额', { name: t(group.label) })
                : t('查询「{name}」本组全部账号余额', { name: t(group.label) })}
              onClick={event => {
                event.stopPropagation()
                if (groupBusy > 0) {
                  const inflight = getStore().usageInflight
                  for (const id of groupUsageIds) {
                    if (inflight.has(id)) void cancelUsageQuery(id)
                  }
                  return
                }
                void queryGroupUsage(t(group.label), groupUsageIds)
              }}
            >
              {groupBusy > 0 ? (
                <>
                  <span className='uq-grp-busy-spin'><Spinner className='size-3' /></span>
                  <span className='uq-grp-busy-stop' aria-hidden='true'>
                    <svg width='10' height='10' viewBox='0 0 16 16' fill='currentColor'>
                      <rect x='3.5' y='3.5' width='9' height='9' rx='2' />
                    </svg>
                  </span>
                </>
              ) : (
                <span dangerouslySetInnerHTML={{ __html: iconHtml('refresh', 13) }} />
              )}
            </Button>
          ) : null}
          <Button size='default' variant='ghost' type='button' className='grp-iconbtn' aria-haspopup='dialog'
            title={t('添加 {name} 账号', { name: t(group.label) })}
            aria-label={t('添加 {name} 账号', { name: t(group.label) })}
            onClick={event => {
              event.stopPropagation()
              shared().wbAddAccountModal?.openProvider?.(group.provider)
            }}>
            <svg viewBox='0 0 24 24' width='14' height='14' fill='none' stroke='currentColor'
              strokeWidth='1.8' strokeLinecap='round' aria-hidden='true' focusable='false'>
              <path d='M12 5v14M5 12h14' />
            </svg>
          </Button>
          <Button size='default' variant='ghost' type='button' className='grp-iconbtn' title={t('分组设置（消耗顺序与批量操作）')}
            aria-label={t('分组设置')}
            onClick={() => openGroupDialog(group.provider)}
            dangerouslySetInnerHTML={{ __html: iconHtml('settings', 14) }} />
          <GroupMenu group={group} ids={groupMemberIds} collapsed={collapsed} />
        </div>
      </TableCell>
    </TableRow>
  )
}

/* ─── 状态列 ────────────────────────────────── */

/**
 * 状态：启用 / 禁用开关（+ 需要留意时的健康徽章）。
 * 开关直接落 `PATCH { enabled }`，不做二次确认 —— 这个动作可逆，且关掉后账号记录仍在
 * 列表里。徽章只在需要留意时出现（一切正常时 accountTags 返回空）—— 启用状态由开关的
 * 轨道位置与滑块表达，再补一枚「启用」是同一格里的第二次说明。
 */
export function StatusCell({ account }: { account: AccountRecord }) {
  const enabled = isEnabled(account)
  const breakerUntil = Number(account.breakerUntil) || 0
  const [, forceBreakerTick] = React.useState(0)
  React.useEffect(() => {
    if (breakerUntil <= Date.now()) return
    const timer = window.setInterval(() => {
      if (Date.now() >= breakerUntil) {
        window.clearInterval(timer)
      }
      forceBreakerTick(value => value + 1)
    }, 1000)
    return () => window.clearInterval(timer)
  }, [breakerUntil])
  const tags = accountTags(account)
  // Token 限额的禁用档命中且账号已被禁用：补一枚红色徽章回答「为什么是禁的」
  // —— 禁用动作本身不带「为什么」的标记，当前窗口的消耗读数就是证据（与后端
  // 自动禁用钩子同判据，见 tokenDisableTriggeredOf）。
  if (!enabled && tokenDisableTriggeredOf(account, tokenUsageOf(account))) {
    tags.push({
      text: t('Token 限额 · 已禁用'),
      kind: 'bad' as const,
      title: t('本周期 Token 消耗达到限制器的上限，账号已被自动禁用（窗口重置也不恢复，需手动启用）'),
    })
  }
  const who = displayNameOf(account) || account.id
  return (
    <>
      <Switch checked={enabled} aria-label={t('{action}{who}', { action: enabled ? t('禁用') : t('启用'), who })}
        title={enabled ? t('已启用，点击禁用（不参与转发）') : t('已禁用，点击启用')}
        onCheckedChange={next => void setAccountEnabled(account.id, next)} />
      {tags.length ? (
        <div className='status-tags'>
          {tags.map((tag, index) => (
            <Badge key={`${tag.kind}-${index}`} shape='tag'
              variant={tag.kind === 'bad' ? 'destructive' : tag.kind === 'warn' ? 'warning' : 'secondary'}
              title={tag.title}>{tag.text}</Badge>
          ))}
        </div>
      ) : null}
    </>
  )
}

/* ─── 限流列 ────────────────────────────────── */

/**
 * 限流：这个账号**当前限流中的模型**。限额在后端按「账号 × 模型」记，四家通用 ——
 * 所以这一列对四家都成立，不再需要「选个模型看队列」的筛选器。
 * 有限流时是一枚可点的读数条（点开行下的明细弹层，见 accounts-limit-detail），
 * 正常时是绿点「正常」。
 *
 * 「已限流」分段把限制器的跳过档也算进来（isLimitedNow 的口径），这一列必须同口径：
 * 没有模型限额但被限制器拦下的账号不亮绿点，在限流列直接给出精简短标签（余额列不再重复挂载）。
 *
 * 三家形态的判据都是「有没有生效中的限额记录」，不为任何一家开特例 ——
 * 记录怎么来（429 / 限额码 / 上游的 Retry-After）是转发层的事，界面只认这一份。
 */
export function LimitsCell({ account, onClear }: {
  account: AccountRecord
  onClear: (model: string) => void
}) {
  const entries = activeLimits(account)
  const cooldown = upstreamCooldownOf(account)
  const suspendedReason = upstreamSuspendedReasonOf(account)
  if (suspendedReason) {
    return <Badge variant='destructive' shape='tag' className='limiter-badge' title={suspendedReason}>{t('上游受限')}</Badge>
  }
  if (!entries.length && !cooldown) {
    if (Array.isArray(account.limiterGroups) && limiterHit(account, undefined, 'any')) {
      return <LimiterStatus account={account} onOpen={() => openSettingsDialog(account.id)} />
    }
    if (balanceBlockedOf(account, usageEntryOf(account))) {
      return (
        <Badge variant='warning' shape='tag' className='limiter-badge'
          title={t('余额低于限制器的阈值，转发时会跳过该账号（余额回升自动恢复）')}>
          {t('余额不足')}
        </Badge>
      )
    }
    if (tokenBlockedOf(account, tokenUsageOf(account))) {
      return (
        <Badge variant='warning' shape='tag' className='limiter-badge'
          title={t('本周期 Token 消耗达到限制器的上限，转发时会跳过该账号（窗口重置自动恢复）')}>
          {t('Token 限额')}
        </Badge>
      )
    }
    return (
      <Badge variant='success' shape='tag' className='limiter-badge' title={t('当前没有任何模型处于限流中')}>
        <BadgeDot />{t('正常')}
      </Badge>
    )
  }
  return (
    <LimitDetailButton
      accountName={displayNameOf(account)}
      rows={limitRowsOf(account)}
      count={entries.length}
      cooldown={cooldown}
      soonest={formatResetText(cooldown ? cooldown.resetAt : entries[0].resetAt)}
      onClear={onClear}
    />
  )
}

/* ─── 有效期 / 连接数 / 余额列 ──────────────── */

/**
 * 有效期：按「这家有没有版本概念」选字段（workbuddy 是 expiresAt，其余是
 * tokenExpiresAt），与域层的 tokenExpiryOf 同口径。文案收短成「30 天后」，
 * 完整句留在 title —— 列宽有限。
 *
 * 读数经域层 `expiryMillis` **先归一到毫秒**再判：落盘的到期值在秒与毫秒之间漂过
 * （Trae 的凭据是从 CPA 的 auth 文件与手工粘贴进来的，那里是 10 位秒；别家与上游
 * 刷新响应都是 13 位毫秒），不归一时 `1791009732` 当毫秒读就是 1970-01-21，账号一进
 * 面板就红着显示「已过期」。归一规则与理由写在 accounts-domain.ts 那一处，
 * 后端 `providers::trae::Credential::expires_at_ms` 是同一个口径。
 *
 * ── 「长期有效」与「—」是两件事 ────────────────────────────
 * 主凭证本来就没有到期时刻的家（Antigravity 的 Google refresh token、智谱清言、
 * ModelScope、Command Code）显示「长期有效」—— 它回答的是「要不要担心过期」。
 * 而「—」只表示「这条记录里读不到到期时间」（KukuAI 的 BDUSS 就是这种：读不出
 * 时刻，但上游随时可能作废）。判据是能力表的 `longLived` 位，不是「字段为空」。
 */
export function ExpiryCell({ account }: { account: AccountRecord }) {
  if (account.needsRelogin) {
    return (
      <Badge variant='destructive' shape='tag' title={accountReloginText(account)}>
        {t('已失效')}
      </Badge>
    )
  }
  const features = providerFeatures(providerOf(account))
  const expiresAt = features.edition ? expiryMillis(account.expiresAt) : tokenExpiryOf(account)
  const rows = credentialExpiryRowsOf(account, expiresAt)
  if (rows.length) return <div className='flex flex-col items-center gap-1'>
    {rows.map(row => <CredentialExpiryLine key={row.label} row={row} />)}
  </div>
  if (features.longLived) {
    return <span title={t('主凭证没有固定到期时刻，到期由网关自动续期或本来就不会过期')}>{t('长期有效')}</span>
  }
  if (!expiresAt) return <span className='muted' title={t('记录里没有过期时间')}>—</span>
  const left = expiresAt - Date.now()
  if (left <= 0) return <Badge variant='destructive' shape='tag' title={t('凭证已过期；能否续期取决于登录方式，本机引用需由原客户端处理')}>{t('已过期')}</Badge>
  const text = left < 3600e3 ? t('{n} 分钟后', { n: Math.max(1, Math.round(left / 60e3)) })
    : left < 48 * 3600e3 ? t('{n} 小时后', { n: (left / 3600e3).toFixed(1) })
      : t('{n} 天后', { n: Math.floor(left / 24 / 3600e3) })
  // 完整时间点只在解析得出时补进 title：formatTime 对非法时间戳返回空串，
  // 直接拼会留下一个空的「（）」
  const full = formatTime(expiresAt)
  return <span title={full ? t('{text}过期（{full}）', { text, full }) : t('{text}过期', { text })}>{text}</span>
}

/**
 * 双凭证的一行：标签与读数紧挨着居中排（`Access Token · 317 天后`）。
 *
 * 刻意**不用** `justify-between` 把标签推到最左、读数推到最右 —— 那样会在
 * 列里拉出一条横跨整列的空白，与同表其余列（状态 / 限流 / 余额）的居中口径
 * 也不一致。标签与读数紧挨、整体居中，读起来才是「一个账号的两种凭证」。
 *
 * 标签字号压到 9px 是为了让「Refresh Token + 读数」在 132px 列里同排放得下；
 * 完整凭证名与到期时刻都在 title 里，读不全也不会丢信息。
 */
function CredentialExpiryLine({ row }: { row: CredentialExpiryRow }) {
  const expired = row.expiresAt !== null && row.expiresAt <= Date.now()
  const title = row.expiresAt === null ? t('记录里没有过期时间') : formatTime(row.expiresAt)
  return <div className='flex items-center justify-center gap-1.5 whitespace-nowrap' title={`${row.label} · ${title}`}>
    <span className='text-[9px] text-subtle' translate='no'>{row.label}</span>
    {expired ? <Badge variant='destructive' shape='tag'>{t('已过期')}</Badge>
      : <span className={row.expiresAt === null && !row.longLived ? 'muted' : undefined}>{credentialExpiryText(row, t)}</span>}
  </div>
}

/**
 * 连接数：此刻正在使用这个账号的请求数。
 * 口径与 OmniProxy 上游管理页的「连接」列一致 —— 有连接时显示数字、为 0 时**什么都不
 * 显示**（留空）。满屏的 0 会把少数几个真正在跑的账号淹没；要看「谁是 0」时空白本身
 * 就是答案。计数缺失（还没拉到、后端不可达）与 0 同样处理：把一个尚未知的值渲染成 0
 * 会读成「这个账号没在用」，而事实可能是「数据还没到」。
 */
export function ConnectionsCell({ account }: { account: AccountRecord }) {
  const value = React.useSyncExternalStore(subscribe, () => connectionsOf(account.id))
  if (value <= 0) return null
  return (
    <span className='conn-count' title={t('{n} 个请求正在使用该账号（含还在下发内容的流式请求）', { n: value })}>
      {value}
    </span>
  )
}

/**
 * 余额读数 → 明细弹层头部那一行（套餐 / 状态 / 到期 / 余量）。
 *
 * 与悬停提示共用 `subscriptionText`：那一行的措辞是既有产物，弹层里再写一份
 * 迟早会与悬停说的不一样（同一份数据两种说法，用户只能猜哪个对）。
 * 形状判据照旧按字段探测（不是按 provider）。
 */
function creditSubscriptionOf(entry: UsageEntry): string {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return ''
  return subscriptionText((entry as Record<string, unknown>).subscription)
}

/**
 * 订阅信息 → 摘要 title 里的一段文字（统一形状的 `subscription`）。
 * `expireAt` 各家的类型不同（小浣熊给的是上游原样的字符串日期，AutoClaw 可能给时间戳）：
 * 能解析成日期的按本地时间格式化，否则原样显示 —— 不猜、不丢。
 */
function subscriptionText(subscription: unknown): string {
  if (!subscription || typeof subscription !== 'object') return ''
  const info = subscription as Record<string, unknown>
  const parts: string[] = []
  if (info.planName) parts.push(t('套餐 {name}', { name: String(info.planName) }))
  if (info.status) parts.push(t('状态 {status}', { status: String(info.status) }))
  // 三态里的非「生效中」档要说清楚：代表套餐可能是**待生效**的（刚领到还没到生效
  // 时间的活动包，见后端 `plan_state`），只写「套餐 X 到期 …」会被读成现在就在用
  if (info.state && String(info.state) !== 'active') {
    parts.push(zcodePlanStateLabel(info.state))
  }
  const expireAt = info.expireAt
  if (expireAt !== null && expireAt !== undefined && expireAt !== '') {
    const asNumber = Number(expireAt)
    const text = Number.isFinite(asNumber) && asNumber > 1e11 ? formatTime(asNumber) : String(expireAt)
    if (text) parts.push(t('到期 {time}', { time: text }))
  }
  if (Number.isFinite(Number(info.remainQuota))) parts.push(t('余量 {value}', { value: numberText(info.remainQuota) }))
  if (Number.isFinite(Number(info.totalQuota))) parts.push(t('总量 {value}', { value: numberText(info.totalQuota) }))
  return parts.join(' ')
}

/**
 * 读数里**待生效**的套餐（`plans` 数组里 `state === 'pending'` 的那些）。
 * 没有这个数组的家（其余全部）与旧后端一律返回空数组 —— 判据只看字段，不看 provider。
 *
 * 为什么单独把这一档拎出来：活动套餐常常不是立刻生效的（官方客户端显示
 * 「待生效 今天 23:00 · 过期时间 10月12日 09:00」），刚领到的那笔额度还没开始算。
 * 余额列上什么都不显示，用户会以为没领上；一条徽章回答「领到了、还没到生效时间」。
 */
export function pendingPlans(entry: UsageEntry): Array<Record<string, unknown>> {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return []
  const plans = (entry as Record<string, unknown>).plans
  if (!Array.isArray(plans)) return []
  return plans.filter(item => item && typeof item === 'object'
    && String((item as Record<string, unknown>).state || '') === 'pending') as Array<Record<string, unknown>>
}

/**
 * 待生效套餐的悬停说明：逐份列「名字（生效时间）」——时间可能在读数里缺失，那就只说名字。
 *
 * 用后端的 `pendingUntil`（最早一条还没到点的**权益生效时间**，口径见后端
 * `plan_effective_times`）；它缺失时才退回 `startsAt`（那是领取时间，只在没有
 * 权益的套餐上才等于生效时间）。
 */
export function pendingPlansTitle(plans: Array<Record<string, unknown>>): string {
  const lines = plans.map(plan => {
    const name = String(plan.name || plan.planId || t('套餐'))
    const starts = Number(plan.pendingUntil ?? plan.startsAt)
    return Number.isFinite(starts) && starts > 0
      ? t('{name}（{time} 起生效）', { name, time: formatTime(starts * 1000) })
      : name
  })
  return t('已领到、还没到生效时间的套餐（生效后余额列会按它显示）：\n{lines}', { lines: lines.join('\n') })
}

/**
 * 余额结果 → 一行摘要（`{text, kind, title}`）。
 *
 * 形状探测按**字段**而不是按 provider（`totalLeft` 键 = workbuddy 既有形状，否则看
 * `available` / `wallets`）：provider 只决定「谁去查」，不决定「查回来长什么样」。
 * 失败与「未配置」的分流走 usageFailureOf（判据的唯一入口，与查询动作那边的 toast 同源）。
 * 摘要文案刻意压到「数字 + 单位」，完整句（各钱包 / 套餐 / 到期）放进 title ——
 * 余额列是这张表里最窄的几列之一。
 */
export function usageSummary(entry: UsageEntry): { text: string; kind: string; title: string; noQuota?: boolean } {
  if (entry === undefined) return { text: t('未查询'), kind: 'muted', title: t('尚未查询该账号的余额') }
  if (entry === null) return { text: '—', kind: 'muted', title: '' }
  const failure = usageFailureOf(entry)
  if (failure) {
    return failure.notice
      ? { text: failure.notice, kind: failure.noticeTone, title: failure.message }
      : { text: t('查询失败'), kind: 'bad', title: failure.message }
  }
  if (typeof entry !== 'object' || entry === null) return { text: t('无数据'), kind: 'muted', title: String(entry) }
  const data = entry as Record<string, unknown>
  const empty = usageEmptyStateOf(data, t)
  if (empty) return { text: empty.text, kind: 'muted', title: empty.detail }
  if (Object.prototype.hasOwnProperty.call(data, 'totalLeft')) {
    const total = data.unlimited ? '∞' : numberText(data.totalLeft)
    return {
      text: t('可用 {total}', { total }),
      kind: 'ok',
      title: t('总剩余 {total} · 套餐 {plan} · 奖励 {bonus}', {
        total, plan: numberText(data.planLeft), bonus: numberText(data.bonusLeft),
      }),
    }
  }
  if (Array.isArray(data.windows) && data.windows.length) {
    const windows = data.windows as Array<Record<string, unknown>>
    const modelRows = usageModelQuotasOf(data)
    const missing = usageWarningsOf(data)
    const headline = usageHeadlineAmountOf(data)
    const unit = headline?.unit ? usageUnitLabel(headline.unit, t) : ''
    const headlineText = headline && !headline.unlimited && headline.value !== null
      ? t('可用 {value} {unit}', { value: numberText(headline.value), unit }).trim()
      : headline?.unlimited
        ? t('可用 {total}', { total: '∞' })
        : t('分窗口额度')
    return {
      text: headlineText,
      kind: missing.length ? 'warn' : 'ok',
      title: [...new Set([
        headlineText !== t('分窗口额度') ? headlineText : '',
        ...usageSupplementReadingsOf(data, t, numberText),
        subscriptionText(data.subscription),
        ...windows.filter(row => row && typeof row === 'object').map(row => [usageWindowLabel(row.label, t), usageWindowView(row, t, numberText)].filter(Boolean).join(' ')),
        ...modelRows.map(item => [item.name || item.id, usageWindowView(item.row, t, numberText)].filter(Boolean).join(' ')),
        ...missing.map(line => t(line)),
      ].filter(Boolean))].join(' · '),
    }
  }
  if (Object.prototype.hasOwnProperty.call(data, 'available') || Array.isArray(data.wallets)) {
    const unit = usageUnitLabel(String(data.unit || t('积分')), t)
    const wallets = creditStatisticsWalletsOf(data) ?? (Array.isArray(data.wallets) ? data.wallets as Array<Record<string, unknown>> : [])
    // 上游给的展示串优先（带千分位 / 单位的格式化），没有才按数值拼
    const detail = wallets
      .filter(wallet => !isSnapshotWallet(wallet))
      .map(wallet => `${wallet?.displayName || wallet?.type || t('明细')} `
        + `${wallet?.balanceView ? String(wallet.balanceView) : numberText(wallet?.balance)}`)
      .join(' · ')
    const readings = snapshotReadingsOf(data, t, numberText)
      .map(reading => `${reading.name} ${reading.view}`)
      .join(' · ')
    const subscription = subscriptionText(data.subscription)
    // ── 没有额度桶时的口径说明（两档，判据都是**结构**不是文案）───────
    // 这种账号（额度记在活动套餐那条通道上）余额列会退回套餐权益：权益里带着
    // 已用/总量就画真条，只有发放额就报「权益 x」不画条 —— 两种情况都要说明，
    // 否则「权益 3亿 token」会被读成「还剩 3 亿」。
    // 另外：额度窗口若是从开放平台监控通道补来的（`walletsFrom`），也要说一句
    // ——那是**另一条通道**的口径（每 N 小时 / 每周的剩余比例），与套餐到期无关。
    const notes: string[] = []
    if (wallets.length === 0 && Array.isArray(data.plans) && data.plans.length > 0) {
      const plan = leadPlan(data)
      notes.push(plan && grantUsage(plan)
        ? t('读数里没有额度桶，这里按套餐权益里的已用 / 总量显示（上游给的数）')
        : t('上游的余额读数里没有这个套餐的额度桶，剩余量读不到；余额列显示的是套餐发放的权益额度，不是剩余量'))
    }
    if (String(data.walletsFrom || '') === 'monitor') {
      notes.push(t('额度窗口读数来自开放平台监控通道（套餐 JWT 那条通道没有额度桶）：读的是每 N 小时 / 每周窗口的剩余比例'))
    }
    // 展示串优先：ZCode 的额度单位是 token（1 亿 = 9 位数字），而余额列只有几十
    // 像素宽 —— 后端因此给了 `availableView`（`1亿 token` 这类紧凑串）。没有这个
    // 字段的家（其余全部）走的仍是「数值 + 单位」那条老路，行为一字未变。
    // `available` 为 null 是「上游只有比例、没有绝对剩余量」的形状（Accio 的
    // `usagePercent`：issue #242 的「可用 — %」）—— 此时读**钱包里的实际读数**
    // （`balance` + 自己的 `unit`），有可读的钱包就不再拼「—」。钱包也没有
    // （真读空了）才落回「—」，如实说没读到。
    const fallbackWallet = data.available == null ? balanceWalletOf(wallets) : null
    const availableView = usageAvailableViewOf(data, t)
    const available = availableView
      ? availableView
      : fallbackWallet
        ? t('可用 {value} {unit}', {
            value: numberText(fallbackWallet.balance),
            unit: usageUnitLabel(String(fallbackWallet.unit || unit), t),
          })
        : t('可用 {value} {unit}', { value: numberText(data.available), unit })
    // 部分读数缺失时保留已知余额，并显示查询警告。
    const missing = [
      ...usageWarningsOf(data).map(line => t(line)),
      data.statisticsError ? t('订阅统计未读到：{error}', { error: String(data.statisticsError) }) : '',
    ].filter(Boolean)
    const supplement = usageSupplementReadingsOf(data, t, numberText)
    const noQuota = isUsageNoQuota(data)
    const missingNumber = numberOrNull(data.available) === null && !fallbackWallet && (!data.availableView || noQuota)
    const knownView = missingNumber && supplement.length && !noQuota ? supplement[0] : available
    return {
      text: knownView + (missing.length ? ' ⚠' : ''),
      kind: missing.length ? 'warn' : missingNumber ? 'muted' : 'ok',
      noQuota,
      title: [...new Set([knownView, data.availableView ? String(data.availableView) : '', detail, readings, subscription, ...supplement, ...notes, ...missing].filter(Boolean))].join(' · '),
    }
  }
  return { text: t('无数据'), kind: 'muted', title: t('未返回可识别的余额数据') }
}

/**
 * 读数里「代表这个账号」的套餐：生效中优先，其次待生效（与后端 `pick_plan` 同一
 * 优先级 —— 一份刚领到、还没生效的套餐比一份已经不提供权益的旧套餐更该代表这个
 * 账号）。认不出状态的条目（缺失 / 上游新取值）放在最后 —— 有总比没有强。
 */
function leadPlan(data: Record<string, unknown>): Record<string, unknown> | null {
  const plans = Array.isArray(data.plans) ? data.plans as Array<Record<string, unknown>> : []
  const stateOf = (plan: Record<string, unknown>) => String(plan?.state || '')
  return plans.find(plan => stateOf(plan) === 'active')
    || plans.find(plan => stateOf(plan) === 'pending')
    || plans[0]
    || null
}

/**
 * 套餐里最大的一笔**发放额度**（`{units, unit}`；一笔可读的都没有时 null）。
 *
 * 只用来给「没有额度桶」的账号在余额列兜一个读数 —— 那是**权益额度**不是剩余量，
 * 所以调用处把它标成「权益」并且不画进度条（见 `usagePool` 的兜底分支）。
 */
function biggestGrant(plan: Record<string, unknown>): { units: number; unit: string } | null {
  const items = Array.isArray(plan.entitlements) ? plan.entitlements as Array<Record<string, unknown>> : []
  let best: { units: number; unit: string } | null = null
  for (const item of items) {
    const units = Number(item?.grantUnits)
    if (!Number.isFinite(units) || units <= 0) continue
    const unit = String(item?.unitType || '').trim()
    if (!best || units > best.units) best = { units, unit }
  }
  return best
}

/**
 * 套餐权益里**能算比例**的用量（`{used, total, unit}`；给不出时 null）。
 *
 * 上游并不一定给（`used_units` / `total_units` / `remaining_units` 都是可选键，
 * 后端原样带出来，缺失是 null）—— 给了就画一条真进度条，没给就退回「权益额度」
 * 那种干读数（见 `usagePool` 的兜底分支）。取**第一笔总量为正**的权益：
 * 多笔权益各画各的条是明细弹窗的事，这一列只回答「主额度还剩多少」。
 */
function grantUsage(plan: Record<string, unknown>): { used: number; total: number; unit: string } | null {
  const items = Array.isArray(plan.entitlements) ? plan.entitlements as Array<Record<string, unknown>> : []
  for (const item of items) {
    const total = numberOrNull(item?.totalUnits)
    if (total === null || total <= 0) continue
    const used = numberOrNull(item?.usedUnits)
    const remaining = numberOrNull(item?.remainingUnits)
    const usedValue = used === null
      ? (remaining === null ? null : Math.max(0, total - remaining))
      : used
    if (usedValue === null) continue
    return { used: usedValue, total, unit: String(item?.unitType || '').trim() }
  }
  return null
}

/**
 * 余额里的「主额度桶」：界面用它画套餐名与进度条（`UsageCell` 的两行形态）。
 *
 * ── 三档取值（按「能画出什么」排）────────────────────────────
 *   ① **有总量的桶**里取总量最大的那个（现状）；
 *   ② 一个「有总量」的都没有时，取**只有比例**的窗口里剩余最少（最紧张）的那个
 *      —— 监控通道那条链回的常是纯比例（2026-02 起上游大多不再给绝对量，
 *      见后端 `monitor.rs`），而这一列问的是「还够不够用」，最紧张的那个才是答案；
 *   ③ 连比例都没有（活动套餐的额度不落在任何桶里）时，退回套餐的权益：
 *      权益里带着已用/总量就画**真**进度条（读数「剩 x / y」），只有发放额
 *      就只报「权益 x」并且**不画条** —— 那是发放额不是剩余量，画一条满格的
 *      条会被读成「还剩这么多」。
 * 三档都取不到（免费账号没领过）返回 null，那一列显示「无额度」是对的。
 *
 * ── 为什么取「总量最大的那个桶」──────────────────────────────
 * 一个账号常常同时挂着好几份额度：活动发的大额包（ZCode Trust Build 的 1 亿）
 * 与每天续发的小额包（Start Plan 的 300 万）。用户点开这一列想看的是**大额那份**
 * 还剩多少，而「总量最大」正是它 —— 也顺带避开了每日桶在一天之内反复回满
 * 导致进度条乱跳。总量缺一个都不参与这一档的比较（没有总量就画不出「用了多少」），
 * 于是没有结构化验数据的家（其余全部）自然退回上面那套纯读数呈现。
 *
 * ── 缺失一律当「不知道」─────────────────────────────────────
 * `remainingPercent` 缺失时**不画进度条**（但名字与读数照给），
 * 不拿 0 或 100 冒充 —— 一条满格的进度条与一条空进度条读起来是相反的意思，
 * 而它们都可能是错的。
 */
export function usagePool(entry: UsageEntry): { planName: string; text: string; percent: number | null } | null {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return null
  const data = entry as Record<string, unknown>
  const wallets = Array.isArray(data.wallets)
    ? (data.wallets as Array<Record<string, unknown>>).filter(wallet => !isSnapshotWallet(wallet))
    : []
  let lead: Record<string, unknown> | null = null
  for (const wallet of wallets) {
    const total = Number(wallet?.total)
    if (!Number.isFinite(total) || total <= 0) continue
    if (!lead || total > Number(lead.total)) lead = wallet
  }
  const subscription = (data.subscription && typeof data.subscription === 'object'
    ? data.subscription
    : {}) as Record<string, unknown>
  if (!lead) {
    // ② 只有比例的窗口（监控通道）：取剩余最少的那个
    let tightest: { wallet: Record<string, unknown>; percent: number } | null = null
    for (const wallet of wallets) {
      const percent = numberOrNull(wallet?.remainingPercent)
      if (percent === null) continue
      if (!tightest || percent < tightest.percent) tightest = { wallet, percent }
    }
    if (tightest) {
      const percent = Math.max(0, Math.min(100, tightest.percent))
      // 单元格只要**前半句**：监控通道的展示串是「剩 72% · 10-11 03:00 重置」，
      // 重置时刻那一半在悬停提示里（`usageSummary` 的 detail 用完整串）——
      // 这一格只有几十像素宽，塞进去会把列挤变形。分隔符「 · 」是后端
      // `monitor::wallet_view` 拼的（那两段之间唯一的那个），前面那段就是读数。
      const view = String(tightest.wallet.balanceView || '').split(' · ')[0].trim()
      return {
        planName: String(tightest.wallet.planName || subscription.planName || ''),
        text: view || t('剩余 {percent}%', { percent: Math.round(percent) }),
        percent,
      }
    }
    // ③ 连比例都没有：退回套餐权益（有已用/总量就画真条，只有发放额就只报数）
    const plan = leadPlan(data)
    if (!plan) return null
    const usage = grantUsage(plan)
    const planName = String(plan.name || plan.planId || subscription.planName || '')
    if (usage) {
      const remaining = Math.max(0, usage.total - usage.used)
      return {
        planName,
        text: t('剩 {left} / {total}{unit}', {
          left: compactNumber(remaining),
          total: compactNumber(usage.total),
          unit: usage.unit ? ` ${usage.unit}` : '',
        }),
        percent: Math.max(0, Math.min(100, (remaining / usage.total) * 100)),
      }
    }
    const grant = biggestGrant(plan)
    if (!grant) return null
    return {
      planName,
      text: grant.unit
        ? t('权益 {value} {unit}', { value: compactNumber(grant.units), unit: grant.unit })
        : t('权益 {value}', { value: compactNumber(grant.units) }),
      // 权益额度不是剩余量：不画条（口径见上面那段文档）
      percent: null,
    }
  }
  // 套餐名优先取这个桶自己的（`wallet.planName`），退回账号级那份 ——
  // 桶认不出归属时（上游没给 plan_id）至少还有订阅里的名字可显示
  const planName = String(lead.planName || subscription.planName || lead.displayName || '')
  const remaining = numberOrNull(lead.balance)
  const total = numberOrNull(lead.total)
  const percent = numberOrNull(lead.remainingPercent)
    ?? (remaining !== null && total !== null && total > 0 ? remaining / total * 100 : null)
  const text = remaining !== null && total !== null && total > 0
    ? t('剩 {remaining} / {total}', { remaining: compactNumber(remaining), total: compactNumber(total) })
    : t('可用 {value} {unit}', { value: numberText(lead.balance), unit: usageUnitLabel(String(lead.unit || ''), t) }).trim()
  return {
    planName,
    text: String(lead.balanceView || text),
    percent: percent === null ? null : Math.max(0, Math.min(100, percent)),
  }
}

/**
 * 数值字段 → number 或 null。
 *
 * 必须显式判 null/undefined/空串：`Number(null)` 是 0（不是 NaN），照直转换会把
 * 「上游没给这个数」变成「这个数是 0」—— 进度条会画成一条空条，与「剩余 0%」
 * 读起来一模一样，而那是两件事（见 `usagePool` 的缺失口径）。
 */
function numberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '') return null
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : null
}

/* ─── 余额明细弹层（usageDetail 能力位的那几家，现役只有 CodeArts）─── */

/** 明细弹层里的一行读数（`UsageDetailCell` 的渲染输入） */
type UsageDetailRow = {
  name: string
  /** 右侧读数：积分类「剩 x / y」，token 类用后端的 balanceView（口径在后端） */
  view: string
  tone: 'ok' | 'warn' | 'bad' | 'muted'
  /** **剩余**百分比（条画的是剩余，与 usage-pool 同方向）；null = 不画条 */
  percent: number | null
  /** 超额：条画满走红 + 数值变红（上游到达上限后仍继续计数，如实显示） */
  over: boolean
  /** 悬停说明（为什么没条 / 超额口径 / 4004 的含义 —— 界面上不放长句的原因） */
  title?: string
}

/**
 * 余额格里的一条读数（逐窗口读数、token 池、主额度桶共用这一种形状）。
 *
 * 标签与读数分成两段：**标签可省**（同一家的几条共用一个组名时只写一次），
 * **窗口码与读数不吃压缩** —— 同一组下几条唯一的差别就在窗口码那半段，
 * 跟组名拼成一串一起省略会让它们长得一样、分不出哪条是哪条。
 */
type UsageFlatRow = {
  /** 组名（专名原样；无组名的档留空 —— 比如 OpenCode 只有窗口没有组） */
  name: string
  /** 窗口码短名（`5h` / `每周` / `每月`），单独一段 */
  win?: string
  /** 读数（万/亿缩写；没有百分比时直接显示它） */
  view: string
  /** 百分比读数（`72%`）：与线同源，有就优先于 `view` */
  percentText?: string
  tone: 'ok' | 'warn' | 'bad' | 'muted'
  /** **剩余**百分比（线画的是剩余，与读数同向）；null = 上游没给，不画线 */
  percent: number | null
  /** 超额：线走红 */
  over: boolean
  /** 悬停全文（后端 balanceView + 行的口径说明） */
  title?: string
  /** React 键：窗口的稳定标识（后端 `windows[].key`，如 `gemini-5h`）。
   *  没有 id 的档退回 name —— 键只用在一处，缺了也不报错 */
  id?: string
}

/** 没有剩余比例时只显示读数，不用空轨道代替未知值。 */
function UsageFlatRowView({ row, trailing }: { row: UsageFlatRow; trailing?: React.ReactNode }) {
  const value = row.percentText || row.view
  return (
    <span className={`usage-meter ${row.tone}`} title={row.title}>
      <span className='usage-meter-head'>
        {row.name ? <span className='usage-meter-name'>{row.name}</span> : null}
        {row.win ? <span className='usage-meter-win'>{row.win}</span> : null}
        <span className='usage-meter-val'>{value}</span>
        {trailing}
      </span>
      {row.percent !== null ? (
        <Meter value={row.percent} variant={row.over || row.tone === 'bad' ? 'destructive' : row.tone === 'ok' ? 'success' : row.tone === 'warn' ? 'warning' : 'muted'}
          className='mt-1' trackClassName='h-[3px]' aria-label={t('剩余 {percent}%', { percent: Math.round(row.percent) })} />
      ) : null}
    </span>
  )
}

/** 明细弹层的数据形状（`usageDetailOf` 的产物） */
type UsageDetail = {
  credit: UsageDetailRow[]
  /** 可用合计（各积分池剩余之和；读不出数时 null，不画合计行） */
  total: number | null
  unit: string
  /** 套餐徽标文案（试用版 / 免费版 / 原名）与积分重置日期 */
  plan: string
  /** 上游原始套餐名是否 free（`plan-chip.free` 样式类按它判 —— 不能比 plan 展示文案，
   *  后者随界面语言变，见 accounts-domain 的 isFreePlan） */
  free: boolean
  resetDate: string
  /** 部分读数缺失的说明。 */
  missing: string[]
}

/** units.js 的公开面：量级词（万 / 亿 与 k / M）按界面语言在桥内统一处理。 */
type UnitsBridge = {
  formatTokens?: (value: unknown) => string
}

/**
 * 数值 → 紧凑读数（token 数常是七位八位的整数，余额列只有 148px，读的是量级）：
 * 量级词与分档全交给 units.js 的 formatTokens（简体「354万」、英文「354k」，
 * 设置页那个开关拨一下两处一起变）；拿不到桥时退回裸数字。
 *
 * 进桥之前先按两位小数归一次：`formatTokens` 对一万以内的数走千分位，而
 * `toLocaleString` 保留三位小数（`39.4321` → 「39.432」）—— 与 `numberText`
 * 的小数上限口径不一致，同一份读数在两处会显示成不同位数。
 */
function compactNumber(value: number): string {
  const rounded = Number.isFinite(value) ? Number(value.toFixed(2)) : value
  const api = (window as unknown as { wbUnits?: UnitsBridge }).wbUnits
  return api?.formatTokens ? api.formatTokens(rounded) : String(rounded)
}

/**
 * 余额文档 → 积分明细。只做字段归一，提供商能力由调用方判定。
 *
 * ── 为什么积分类的读数在前端拼 ─────────────────────────────
 * 后端 `Meter::view()` 对「只有剩余没有总量」的行（赠送积分常这样）会回落成
 * 「已用 0%」—— 那是它的已知边界（见 balance.rs 那边的 TODO 注释）。弹层这边
 * 自行按 creditTotal / creditRemaining 拼「剩 x / y」，把口径收拢在积分字段上，
 * 不依赖那条展示串。
 *
 * ── 语义色的口径 ───────────────────────────────────────────
 * 条画**剩余**比例（与 usage-pool 同向）：≥20% 绿、<20% 黄（贴底要留意）、
 * 超额红。剩 0 而没有超额的（按需付费积分未开通）是灰 —— 「0 但不是故障」；
 * 无总量不画条（画不出比例就不装作有），上游没给就是没给。
 */
function usageDetailOf(entry: UsageEntry): UsageDetail | null {
  if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return null
  const data = entry as Record<string, unknown>
  const wallets = Array.isArray(data.wallets) ? data.wallets as Array<Record<string, unknown>> : []
  if (!wallets.length) return null
  const unit = usageUnitLabel(String(data.unit || '积分'), t)
  const credit: UsageDetailRow[] = []
  for (const wallet of wallets) {
    const name = String(wallet.displayName || wallet.type || t('明细'))
    const remaining = numberOrNull(wallet.creditRemaining)
    const total = numberOrNull(wallet.creditTotal)
    if (remaining === null && total === null && wallet.creditUsed == null) continue
    if (remaining !== null) {
      // 积分类（套餐赠送积分口径）：总量缺失时不画条
      const hasTotal = total !== null && total > 0
      const percent = hasTotal ? Math.max(0, Math.min(100, remaining / total * 100)) : null
      credit.push({
        name,
        view: hasTotal
          ? t('剩 {remaining} / {total}', { remaining: numberText(remaining), total: numberText(total) })
          : t('剩 {remaining}', { remaining: numberText(remaining) }),
        tone: remaining <= 0 ? 'muted' : percent !== null && percent < 20 ? 'warn' : 'ok',
        percent,
        over: false,
        title: hasTotal ? undefined : t('上游未给总量，画不出剩余比例'),
      })
      continue
    }
    credit.push({ name, view: wallet.creditUsed == null ? t('总量 {value}', { value: numberText(total) })
      : t('已用 {used}', { used: numberText(wallet.creditUsed) }), tone: 'muted', percent: null, over: false })
  }
  const subscription = (data.subscription && typeof data.subscription === 'object'
    ? data.subscription : {}) as Record<string, unknown>
  const missing = [
    data.statisticsError ? t('订阅统计未读到：{error}', { error: String(data.statisticsError) }) : '',
  ].filter(Boolean)
  return {
    credit,
    total: numberOrNull(data.available),
    unit,
    plan: planBadgeLabel(subscription.planName),
    free: isFreePlan(subscription.planName),
    resetDate: String(subscription.resetDate || ''),
    missing,
  }
}

/**
 * 余额列：**只放读数**（不可点）—— 查询按钮住在操作列，这一列纯粹是
 * 「一眼看出还剩多少」。刻意不换成组件库的 Badge：它是读数而不是状态徽章，
 * 样式全在 `.usage-sum` 里（四档语义色：ok / bad / muted / warn —— `warn` 是
 * 「读到了但不完整」那一档，见上面 `usageSummary` 的半次失败分支）。
 *
 * ── 两行形态一：主额度桶（`usagePool`，ZCode 那家）──────────
 * 第一行是套餐名（用户问得最多的一句是「这 1 亿是哪个活动给的」），
 * 第二行是进度条 + 「剩余 / 总量」。进度条画的是**剩余**比例 ——
 * 与相邻的读数同一方向，否则「条快满了」与「剩 8800 万」会互相打架。
 * 完整明细（每个桶、到期、可用合计）仍在悬停提示里，这里只抢最基本的两个问题：
 * 哪个套餐、还剩多少。
 *
 * ── 两行形态二：套餐徽标 + 明细弹层（`usageDetail` 能力位，CodeArts）──
 * 套餐徽标说明权益，总积分读数可点击查看各项积分的构成。
 */
/**
 * 余额格里 Token 限制器的**第二行读数**：配了 Token 规则的账号显示
 * 「周期 Token 已用 / 上限 · 剩 N 分」。多条规则取「最值得关注的那条」——
 * 已触发的优先，否则取用量比例最高的一条；其余规则在设置弹窗里看全貌。
 */
function prominentTokenLimit(account: AccountRecord): React.ReactNode {
  const readings = tokenUsageOf(account)
  let best: { rule: LimiterRule; reading: TokenReading; ratio: number } | null = null
  for (const rule of tokenRulesOf(account)) {
    if (rule.enabled === false) continue
    const reading = tokenReadingForRule(rule, readings)
    if (!reading) continue
    const ratio = rule.threshold > 0 ? reading.used / rule.threshold : 0
    if (ratio >= 1) {
      best = { rule, reading, ratio }
      break
    }
    if (!best || ratio > best.ratio) best = { rule, reading, ratio }
  }
  if (!best) return null
  const { rule, reading } = best
  const hit = reading.used >= rule.threshold
  const info = tokenWindowInfo(rule)
  const countdown = !hit ? ` · ${tokenCountdownText(info.remainingMs, info.daily)}` : ''
  const scope = info.daily ? t('今日已用') : t('周期 Token')
  const windowText = rule.reset === 'daily' ? t('今天（本地 0 点重置）') : t('{period}窗口', { period: formatIntervalSeconds(rule.period ?? 0) })
  const title = t('限制器：{window}已用 {used} / {threshold} Token', {
    window: windowText,
    used: Math.round(reading.used).toLocaleString('en-US'),
    threshold: Math.round(rule.threshold).toLocaleString('en-US'),
  })
    + (hit ? t('，已达到上限') : t('，{countdown}重置', { countdown: tokenCountdownText(info.remainingMs, info.daily) }))
  return (
    <span className='usage-token-sub' title={title}>
      {scope} <span className={hit ? 'hit' : undefined}>{formatTokenCount(reading.used)}</span>
      {' '}/ {formatTokenCount(rule.threshold)}{countdown}
    </span>
  )
}

export function UsageCell({ account }: { account: AccountRecord }) {
  const retry = React.useCallback(() => { void queryUsageOnce(account.id) }, [account.id])
  const feedback = useUsageFeedbackState(account, retry)
  if (!supportsUsage(account)) {
    return (
      <span className='muted'
        title={account.isGuest === true
          ? t('访客账号没有积分体系，因此不查询余额（登录账号可以查）')
          : t('该提供商尚未接入余额查询')}>—</span>
    )
  }
  const entry = usageEntryOf(account)
  const failureStatus = usageFailureStatusOf(account)
  const lastUsage = failureStatus && entry && typeof entry === 'object' ? entry.lastUsage : null
  // 保留历史读数；查询中或失败时不清空旧值，也不在下方新增第二行，避免行高跳动
  const reading = lastUsage && typeof lastUsage === 'object' && !Array.isArray(lastUsage)
    ? lastUsage as Record<string, unknown>
    : entry
  return <UsageReadingCell account={account} entry={reading} feedback={feedback} />
}

function UsageReadingCell({ account, entry, feedback }: {
  account: AccountRecord
  entry: UsageEntry
  feedback: UsageFeedbackState
}) {
  const now = feedback.now
  const entryFailure = usageFailureOf(entry)
  const rawSummary = usageSummary(entry)
  const hasReading = !entryFailure && (rawSummary.kind === 'ok' || rawSummary.kind === 'warn' || rawSummary.noQuota === true)
  const creditRows = supportsCreditDetail(account) && !entryFailure ? creditRowsOf(entry, now) : []
  const expiring = creditExpirySummaryOf(creditRows.flatMap(row => row.expiry ? [row.expiry] : []), now)
  const expiryText = creditExpiryText(expiring, t, numberText, creditExpiryUnitOf(entry))
  const summary = expiryText.detail ? { ...rawSummary, title: [rawSummary.title, expiryText.detail].filter(Boolean).join(' · ') } : rawSummary
  const tokenSub = prominentTokenLimit(account)
  const pending = hasReading ? pendingPlans(entry) : []
  const pendingBadge = pending.length ? (
    <Badge variant='warning' shape='tag' title={pendingPlansTitle(pending)}>
      {t('待生效 {n} 份', { n: pending.length })}
    </Badge>
  ) : null
  const creditDetail = creditRows.length
    ? {
      rows: creditRows,
      now,
      expiryUnit: creditExpiryUnitOf(entry),
      creditExpirySupported: supportsCreditExpiry(providerOf(account)),
      subscriptionLine: creditSubscriptionOf(entry),
      aggregate: usageAggregateOf(entry, t),
      kind: summary.kind,
      title: summary.title,
      feedback,
    }
    : null
  const isRemoteMode = Boolean(window.wbServerConnection)
  const serverActiveClients = Array.isArray(account.localActiveClients)
    ? account.localActiveClients.map(item => String(item || '').trim()).filter(Boolean)
    : []
  const remoteLocalClients = useRemoteLocalActiveClients(account)
  const remoteIsolatedClients = useRemoteLocalIsolatedClients(account)
  const codexLocalActive = useCodexLocalActive(account)
  const activeBadgeText = isRemoteMode
    ? (remoteLocalClients.length && serverActiveClients.length
        ? t('本机/远程当前')
        : serverActiveClients.length
          ? t('远程当前')
          : remoteLocalClients.length
            ? t('本机当前')
            : codexLocalActive
              ? t('当前账号')
              : '')
    : (serverActiveClients.length || codexLocalActive ? t('当前账号') : '')
  const activeBadgeTitle = isRemoteMode
    ? (remoteLocalClients.length && serverActiveClients.length
        ? t('本机：{local}；远程服务器：{remote}', { local: remoteLocalClients.join(' / '), remote: serverActiveClients.join(' / ') })
        : serverActiveClients.length
          ? t('远程服务器当前登录账号：{clients}', { clients: serverActiveClients.join(' / ') })
          : remoteLocalClients.length
            ? t('本机当前登录账号：{clients}', { clients: remoteLocalClients.join(' / ') })
            : codexLocalActive
              ? t('当前 Codex 客户端正在登录该账号')
              : '')
    : (serverActiveClients.length
        ? t('本机当前登录账号：{clients}', { clients: serverActiveClients.join(' / ') })
        : codexLocalActive
          ? t('当前 Codex 客户端正在登录该账号')
          : '')
  const localPrimaryBadge = activeBadgeText ? (
    <Badge
      variant='success'
      shape='tag'
      className='usage-window-current'
      title={activeBadgeTitle}
    >
      {activeBadgeText}
    </Badge>
  ) : null
  const localIsolatedClients = isRemoteMode
    ? remoteIsolatedClients
    : (Array.isArray(account.localIsolatedClients)
        ? account.localIsolatedClients.filter(item => item && typeof item.client === 'string' && item.client.trim())
        : [])
  const hasIsolatedBadges = localIsolatedClients.length > 0
  const localActiveBadge = localPrimaryBadge && hasIsolatedBadges ? (
    <span className='inline-flex items-center gap-1'>
      {localPrimaryBadge}
      <IsolatedActiveBadges account={account} items={localIsolatedClients} />
    </span>
  ) : localPrimaryBadge ? localPrimaryBadge : hasIsolatedBadges ? (
    <IsolatedActiveBadges account={account} items={localIsolatedClients} />
  ) : null
  const resetCreditsBadge = hasReading ? <CodexResetCreditsBadge account={account} entry={entry} now={now} /> : null
  const windows = hasReading ? usageWindows(entry, now) : []
  if (windows.length && !isSingleScalarBalanceWindows(entry, windows)) {
    const detail = creditDetail ? (
      <CreditDetailButton variant='sum' {...creditDetail} feedback={undefined}>{t('积分明细')}</CreditDetailButton>
    ) : null
    return (
      <UsageWindowsCell entry={entry} rows={windows} updatedAt={usageUpdatedAtOf(account)} now={now} creditDetail={detail} topBadge={localActiveBadge} feedback={feedback}>
        {resetCreditsBadge}
        {pendingBadge}
        {tokenSub}
      </UsageWindowsCell>
    )
  }
  if (supportsUsageDetail(account)) {
    const detail = hasReading ? usageDetailOf(entry) : null
    if (detail) {
      return <UsageDetailCell summary={summary} detail={detail} feedback={feedback} tokenSub={tokenSub} />
    }
    return (
      <span className='usage-sum-wrap flex min-h-8 flex-col items-center justify-center gap-1'>
        <UsagePlainInlinePill
          text={summary.text}
          kind={summary.kind}
          title={summary.title}
          empty={!hasReading}
          noQuota={Boolean(summary.noQuota)}
          notice={Boolean(entryFailure?.notice)}
          feedback={feedback}
        />
        {localActiveBadge}
        {pendingBadge}
        {tokenSub}
      </span>
    )
  }
  const pool = hasReading ? usagePool(entry) : null
  if (!pool) {
    return (
      <span className='usage-sum-wrap flex min-h-8 flex-col items-center justify-center gap-1'>
        {creditDetail ? (
          <CreditDetailButton variant='sum' {...creditDetail}>{summary.text}</CreditDetailButton>
        ) : (
          <UsagePlainInlinePill
            text={summary.text}
            kind={summary.kind}
            title={summary.title}
            empty={!hasReading}
            noQuota={Boolean(summary.noQuota)}
            notice={Boolean(entryFailure?.notice)}
            feedback={feedback}
          />
        )}
        {localActiveBadge}
        {pendingBadge}
        {tokenSub}
      </span>
    )
  }
  const poolRow: UsageFlatRow = {
    name: pool.planName || '',
    view: pool.text,
    tone: summary.kind === 'warn' ? 'warn' : 'ok',
    percent: pool.percent,
    over: false,
    title: summary.title,
  }
  const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
  const poolStatusActive = isRunning
    || feedback.phase === 'queued'
    || feedback.configChanged
    || feedback.cancelled
    || feedback.flashOk
  return (
    <span className='usage-cell' title={summary.title}>
      {creditDetail ? (
        <CreditDetailButton variant='pool' {...creditDetail}>
          <UsageFlatRowView
            row={poolRow}
            trailing={expiryText.badge || poolStatusActive ? null : <span className='uq-pill-caret' aria-hidden='true'>▾</span>}
          />
          {expiryText.badge || poolStatusActive ? (
            <span className='uq-pool-foot'>
              {expiryText.badge ? (
                <span className={cn('uq-pill-soon', expiring.todayCount > 0 && 'is-today')}>{expiryText.badge}</span>
              ) : <span />}
              <span className='uq-pill-right'>
                <UsageInlineRightStatus feedback={feedback} showCaret separator={false} />
              </span>
            </span>
          ) : null}
        </CreditDetailButton>
      ) : (
        <div
          className={cn(
            'uq-pool-shell',
            isRunning && 'is-running',
            feedback.hasFailure && 'is-failed',
            feedback.flashOk && 'is-flash-ok',
            feedback.flashErr && 'is-flash-err',
          )}
        >
          <div className='uq-pool-main'>
            <UsageFlatRowView row={poolRow} />
            {poolStatusActive ? (
              <span className='uq-pool-foot'>
                <span />
                <span className='uq-pill-right'>
                  <UsageInlineRightStatus feedback={feedback} showCaret={false} separator={false} />
                </span>
              </span>
            ) : null}
          </div>
          {feedback.hasFailure ? (
            <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
          ) : null}
          {isRunning ? (
            <div className='uq-shimmer-track' aria-hidden='true'>
              <div className='uq-shimmer-bar' />
            </div>
          ) : null}
        </div>
      )}
      {pendingBadge}
      {tokenSub}
    </span>
  )
}

function UsageDetailCell({ summary, detail, feedback, tokenSub }: {
  summary: { text: string; kind: string; title: string }
  detail: UsageDetail
  feedback: UsageFeedbackState
  /** Token 限制器的周期读数（余额格第二行；配了规则才有） */
  tokenSub: React.ReactNode
}) {
  const [open, setOpen] = React.useState(false)
  const usable = summary.kind === 'ok' || summary.kind === 'warn'
  const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
  const isQueued = feedback.phase === 'queued'
  return (
    <span className={open ? 'usage-cell open' : 'usage-cell'}>
      <span className='usage-plan'>
        {detail.plan
          ? <Badge variant={detail.free ? 'secondary' : 'brand'} shape='tag' className={`plan-chip${detail.free ? ' free' : ''}`}>{detail.plan}</Badge>
          : null}
        {detail.resetDate
          ? <span className='plan-sub' title={t('套餐积分的重置日期')}>{t('重置 {date}', { date: detail.resetDate })}</span>
          : null}
      </span>
      <div
        className={cn(
          'uq-pill-shell',
          isRunning && 'is-running',
          isQueued && 'is-queued',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
      >
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            render={
              <button
                type='button'
                className='uq-pill-main'
                title={feedback.lastSuccessAt
                  ? [summary.title, t('上次成功查询：{time}', { time: formatTime(feedback.lastSuccessAt) })].filter(Boolean).join('\n')
                  : summary.title}
                aria-label={t('积分明细')}
              />
            }
          >
            <span className='uq-pill-left'>
              <span className={cn('uq-pill-val', summary.kind)}>{summary.text}</span>
              <UsageDeltaChip feedback={feedback} />
            </span>
            <span className='uq-pill-right'>
              <UsageInlineRightStatus feedback={feedback} showCaret separator={false} />
            </span>
          </PopoverTrigger>
          <PopoverContent align='center' sideOffset={6} className='usage-pop w-[288px]'>
            {detail.total !== null ? (
              <div className='usage-pop-total'>
                <span className='k'>{t('总积分')}</span>
                <span className='v'>{numberText(detail.total)} <small>{detail.unit}</small></span>
              </div>
            ) : null}
            {usable && detail.missing.length
              ? detail.missing.map(line => <div key={line} className='usage-pop-missing' title={line}>{line}</div>)
              : null}
            {detail.credit.length ? (
              <>
                <div className='usage-pop-group'>{t('积分')}</div>
                {detail.credit.map(row => <UsageDetailRowView key={row.name} row={row} />)}
              </>
            ) : null}
            {!detail.credit.length && detail.total === null ? (
              <Empty className='usage-pop-empty'>{t('未返回可识别的余额数据')}</Empty>
            ) : null}
            {feedback.lastSuccessAt ? (
              <div className='mt-2 border-t border-hairline pt-2 text-[10.5px] text-subtle'>
                {t('上次成功查询：{time}', { time: formatTime(feedback.lastSuccessAt) })}
              </div>
            ) : null}
          </PopoverContent>
        </Popover>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
      {tokenSub}
    </span>
  )
}

/** 明细弹层里的一行（名称 + 读数 + 可选的剩余细线；长说明只在悬停里）。
 *  线与余额格里的读数是同一种形态（3px、语义色），弹层里只是字号大一号 ——
 *  同一个「剩余比例」在格子里与弹层里不该是两种长相。 */
function UsageDetailRowView({ row }: { row: UsageDetailRow }) {
  return (
    <div className='usage-pop-row' title={row.title}>
      <div className='usage-pop-line'>
        <span className='usage-pop-name'>{row.name}</span>
        <span className={`usage-pop-view ${row.tone}`}>{row.view}</span>
      </div>
      {row.percent !== null ? (
        <Meter value={row.percent} variant={row.over || row.tone === 'bad' ? 'destructive' : row.tone === 'ok' ? 'success' : row.tone === 'warn' ? 'warning' : 'muted'}
          className='mt-1.5' trackClassName='h-[3px]' aria-label={t('剩余 {percent}%', { percent: Math.round(row.percent) })} />
      ) : null}
    </div>
  )
}

/* ─── 账号 / 提供商 / 代理列 ─────────────────── */

/**
 * 账号：第一行名称，第二行邮箱（有才渲染），第三行只在异常时出现（代理不可用原因）。
 *
 * 主名走 displayNameOf 的纯 nameCustom 分流：显式设置过备注名（打标）的账号
 * 备注名恒为主名；未打标的账号维持历史口径 —— 邮箱系三家（Qoder / AutoClaw
 * 国际版 / Accio）邮箱当主名，其余昵称优先。更新前设置的旧备注没有标记，
 * 到设置里把备注名改一次值（同值提交不打标）即生效。
 *
 * 悬停气泡就是这一列的「详细信息」面板：**一行一条**，组件库 Tooltip 即现
 * （原生 title 由浏览器控制出现时机与断行，两样都不合用），带指向箭头 ——
 * 邮箱、标识、备注名（未生效时气泡可查）、上游昵称、更新时间、来源。
 * 标识（UID / userId）与 Token 尾号不上屏也不进气泡：对「这条账号能不能用」
 * 没有信息量（Token 尾号曾试过放在气泡里，用户实测反馈去掉）。
 * 隐藏账号名开关打开时邮箱 / 昵称在气泡里同样打码 ——
 * 不给「悬停一下就绕过打码」的口子。
 */
export function AccountCell({ account, namesHidden }: { account: AccountRecord; namesHidden: boolean }) {
  const ident = identifierOf(account)
  const name = displayNameOf(account) || t('未命名账号')
  const email = String(account.email || '').trim()
  const nickname = String(account.nickname || '').trim()
  // 记录里原样的备注名（未经 displayNameOf 的兜底链）：未设备注时它建号时就有种子值，
  // 主名被邮箱 / 昵称占着，这里让它在气泡里可查
  const rawName = String(account.name || '').trim()
  const mask = (value: string): string => (namesHidden ? maskName(value) : value)
  const titleLines = [
    email && email !== name ? t('邮箱 {email}', { email: mask(email) }) : '',
    ident ? `${identifierKeyOf(account) || 'id'} ${ident}` : '',
    !account.nameCustom && rawName && rawName !== email && rawName !== nickname
      ? t('备注名 {name}', { name: mask(rawName) })
      : '',
    nickname && nickname !== name && nickname !== email ? t('昵称 {name}', { name: mask(nickname) }) : '',
    isDesktopAccount(account) ? t('桌面端实时登录态（凭证每次从客户端登录态文件读取）') : '',
    account.updatedAt ? t('更新于 {time}', { time: formatTime(account.updatedAt) }) : '',
    account.needsRelogin ? accountReloginText(account) : '',
    account.source ? t('来源 {source}', { source: account.source === 'imported' ? t('旧数据导入') : t('手动添加') }) : '',
  ].filter(Boolean)

  const showEmail = email && email !== name
  const proxyError = account.proxy?.error
  // 原生 title 的出现时机由浏览器/系统定（悬停约一秒才出，改不了），换成组件库
  // Tooltip：Provider delay=0 悬停即现；Portal 渲染不被表格滚动容器裁剪；
  // 内容一行一个 div（用户要的「一行一个信息」）。
  const nameNode = titleLines.length ? (
    <TooltipProvider delay={0}>
      <Tooltip>
        <TooltipTrigger render={<div className='acct-name' />}>
          <span className='name'>{mask(name)}</span>
        </TooltipTrigger>
        <TooltipContent>
          <TooltipArrow />
          {titleLines.map((line, index) => <div key={index}>{line}</div>)}
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  ) : (
    <div className='acct-name'>
      <span className='name'>{mask(name)}</span>
    </div>
  )
  return (
    <>
      {nameNode}
      {showEmail ? (
        <div className='acct-sub'>
          <span className='acct-email' title={t('账号邮箱')}>{mask(email)}</span>
        </div>
      ) : null}
      {account.needsRelogin ? <div className='acct-note bad'>{accountReloginText(account)}</div> : null}
      {proxyError ? (
        <div className='acct-note bad'
          title={t('代理不可用：{error}', { error: proxyError })}>{t('代理不可用：{error}', { error: proxyError })}</div>
      ) : null}
    </>
  )
}


export function ProxyCell({ account }: { account: AccountRecord }) {
  React.useSyncExternalStore(subscribeProxyPool, () => JSON.stringify([proxyPoolSnapshot(), poolError()]))
  const proxy = account.proxy
  const source = proxy?.config?.source || proxy?.source
  const label = proxy?.label || (source === 'custom' ? t('自定义代理') : t('已设置'))
  const broken = proxy?.error
  const pool = proxyPoolSnapshot()
  const poolItems = Array.isArray(pool) ? pool : []

  // 当前值映射回下拉的值域：未设 / system → ''（系统代理）；direct → 显式直连；
  // 池条目用 `pool:<id>`、其余（Clash 直引 / custom / 轮询 / 坏形状）落到补位项 ——
  // 绝不能回落成默认项：那会把「配置坏了」显示成「系统代理」
  let current = ''
  if (source === 'direct') current = PROXY_DIRECT_VALUE
  else if (source === 'pool' && proxy?.config?.proxyId) current = `${POOL_VALUE_PREFIX}${proxy.config.proxyId}`
  else if (proxy && source !== 'system') current = PROXY_CUSTOM_CURRENT

  const items: Array<{ value: string; label: string; disabled?: boolean }> = [
    { value: '', label: t('系统代理') },
    { value: PROXY_DIRECT_VALUE, label: t('直连') },
  ]
  for (const item of poolItems) {
    // 文案是「名字（协议 主机:端口）」—— 名字是用户在「网络代理」页起的，
    // 地址是后端解析出来的实时值（见 poolItemLabel）。同一格里多条目同名时
    // 地址是唯一能分辨它们的读数，不能只写名字。
    //
    // 禁用项置灰不可选，避免保存后才因代理解析失败中断请求。
    // 要启用请去「网络代理」页。
    // （当前值恰好是禁用项时照常显示 —— 触发器读的是这一项的 label，含「已禁用」）
    items.push({
      value: `${POOL_VALUE_PREFIX}${item.id}`,
      label: poolItemLabel(item),
      disabled: item.enabled === false,
    })
  }
  if (pool === null) {
    // 还没读到（首帧 / 自愈 effect 尚未跑完）：给一句「读取中」而不是
    // 「还没有代理」—— 后者会让用户以为池是空的
    items.push({ value: '__hint_pool__', label: t('正在读取代理列表…'), disabled: true })
  } else if (!poolItems.length) {
    // 池为空 / 读取失败各说明一句：后者是故障（页面侧在节流重试），前者是
    // 「还没配」—— 两种都不该静默成「只有直连」
    items.push({
      value: '__hint_pool__',
      label: poolError() ? t('代理列表读取失败（重试中）') : t('还没有代理（去「网络代理」页添加）'),
      disabled: true,
    })
  }
  if (current === PROXY_CUSTOM_CURRENT) {
    // 补位项：不带动任何写操作（PROXY_CUSTOM_CURRENT 在 applyProxyPick 里被忽略），
    // 只是把当前值原样显示出来。轮询档不加前缀 —— 后端给的 label 本身就是
    // 「轮询全部代理（N 个出口）」这种完整一句话（见 describe_account_proxy）
    const prefix = source === 'clash' ? t('EasyClash 出口：') : source === 'custom' ? t('自定义：') : ''
    items.push({ value: PROXY_CUSTOM_CURRENT, label: `${prefix}${label}${broken ? t('（不可用）') : ''}` })
  } else if (source === 'pool' && !poolItems.some(item => `${POOL_VALUE_PREFIX}${item.id}` === current)) {
    // 池引用但条目已不在池里（被删 / EasyClash 侧删了出口）：补位显示当前值
    items.push({ value: current, label: `${label}${broken ? t('（不可用）') : ''}` })
  }
  items.push({ value: PROXY_CUSTOM_EDIT, label: t('自定义代理…') })

  const title = broken
    ? t('代理不可用：{error}（不会自动改为直连）；选「自定义代理…」去修改', { error: broken })
    : source === 'rotate'
      ? t('当前：{label}（每条请求换一个出口）；「自定义代理…」打开完整设置', { label })
      : source === 'clash'
        ? t('当前：{label}（EasyClash 直接引用）；可在「网络代理」页同步端点后改选', { label })
        : source === 'custom'
          ? t('当前：{label}（未经过代理池 —— 可在「网络代理」页添加相同地址后来这里改选）', { label })
          : t('当前：{label}；选项来自「网络代理」页；「自定义代理…」打开完整设置', {
          label: source === 'direct' ? t('直连') : (proxy && source !== 'system' ? label : t('系统代理')),
        })
  const selected = items.find(item => item.value === current)

  return (
    <Select value={current} onValueChange={value => void applyProxyPick(account.id, value, current)}>
      {/* 代理解析失败时整格标红：旧实现靠 `.cell-proxy.err .select-trigger` 那条 CSS，
          换成组件库的 Select 之后触发器没有 .select-trigger 这个类名（它走 data-slot），
          所以把描边色直接写在工具类上（见最终报告里变死的 CSS） */}
      <SelectTrigger className={cn('w-full', broken && 'border-destructive-bd')}
        title={title} aria-label={t('出网代理')}>
        <SelectValue>{selected?.label || t('系统代理')}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        {items.map(item => (
          <SelectItem key={item.value} value={item.value} disabled={item.disabled}>{item.label}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  )
}

/* ─── 操作列 ────────────────────────────────── */

/**
 * 操作：余额 / 设置 / ⋯，顺序固定。
 *
 * 顺序按「点的频次」排，按钮的显隐会随账号状态变，但**顺序不跟着变**。
 * 「设为首选」不在这里：它在 ⋯ 菜单的第二项（行上留一颗按钮去重复隔壁优先级列的
 * 信息，代价是操作列多留 50px，而那 50px 全是从账号列挤出来的）。
 *
 * （签到曾是这排的第一颗按钮，已随签到功能整体迁到「签到中心」——
 * checkin-page.tsx 的每日签到卡承接了它的职责，含单账号签到与重签。
 * CodeArts 的「领福利」同一场收敛：入口只留签到中心的「活动福利」卡
 * （领取状态也在那里标记），账号页不再放第二颗一样的按钮。
 * ZCode 的「领套餐」同理：签到中心「活动福利」卡的那一行既是状态（今天领了几份）
 * 也是入口（点开同一个套餐明细弹窗），账号页这颗是重复的。）
 */
export function ActionsCell({ account, atFront }: { account: AccountRecord; atFront: boolean }) {
  const store = getStore()
  const task = store.usageTasks.get(account.id)
  const usageStarting = store.usageStarting.has(account.id)
  const isRunning = usageStarting || task?.status === 'running'
  const isQueued = !isRunning && task?.status === 'queued'
  const canUsage = supportsUsage(account)
  const hasFailure = canUsage && !isRunning && !isQueued && (
    task?.status === 'timeout'
    || task?.status === 'failed'
    || task?.status === 'config_changed'
    || Boolean(usageFailureStatusOf(account))
  )
  const settlement = canUsage ? usageSettlementOf(account.id) : undefined
  const isSuccessSettlement = Boolean(
    settlement && (settlement.outcome === 'updated' || settlement.outcome === 'unchanged'),
  )
  const needsButtonClock = canUsage && !isRunning && !isQueued && !hasFailure && isSuccessSettlement
    && Boolean(settlement && Date.now() - settlement.settledAt < USAGE_BUTTON_FLASH_MS + 350)
  const flashNow = useUsageLiveClock(needsButtonClock)
  const justDoneOk = canUsage && !isRunning && !isQueued && !hasFailure && isSuccessSettlement
    && Boolean(settlement && flashNow - settlement.settledAt < USAGE_BUTTON_FLASH_MS)

  const handleUsageClick = () => {
    if (isRunning || isQueued) {
      if (!usageStarting) void cancelUsageQuery(account.id)
      return
    }
    void queryUsageOnce(account.id)
  }

  return (
    <div className='acct-actions'>
      <DesktopLaunchButton account={account} />
      <CodexSwitchButton account={account} />
      {canUsage ? (
        <Button
          variant='outline'
          size='xs'
          disabled={usageStarting}
          className={cn(
            'uq-act-usage',
            usageStarting && 'is-starting',
            !usageStarting && isRunning && 'is-running is-cancellable',
            isQueued && 'is-queued is-cancellable',
            justDoneOk && 'is-done-ok',
            hasFailure && 'is-retry',
          )}
          title={
            usageStarting
              ? t('正在启动余额查询…')
              : isRunning
                ? t('正在查询余额，点击可取消本次查询')
                : isQueued
                  ? t('排队等待查询，点击可移出队列')
                  : justDoneOk
                    ? t('已更新')
                    : hasFailure
                      ? t('上次查询未成功，点击重新查询余额')
                      : t('查询该账号剩余余额（读数显示在余额列）')
          }
          onClick={handleUsageClick}
        >
          <span className='uq-btn-sizer' aria-hidden='true'>{t('余额')}</span>
          {isRunning ? (
            <span className='uq-btn-track' aria-hidden='true'>
              <span className='uq-btn-shimmer' />
            </span>
          ) : null}
          {usageStarting ? (
            <span className='uq-btn-face'>
              <Spinner className='size-3' />
            </span>
          ) : isRunning ? (
            <>
              <span className='uq-btn-face uq-btn-idle'>
                <Spinner className='size-3' />
              </span>
              <span className='uq-btn-face uq-btn-hover'>
                <span>{t('取消')}</span>
              </span>
            </>
          ) : isQueued ? (
            <>
              <span className='uq-btn-face uq-btn-idle'>
                <ClockSmallIcon size={12} />
              </span>
              <span className='uq-btn-face uq-btn-hover'>
                <span>{t('取消')}</span>
              </span>
            </>
          ) : justDoneOk ? (
            <span className='uq-btn-face'>
              <CheckMarkSmallIcon size={12.5} />
            </span>
          ) : hasFailure ? (
            <span className='uq-btn-face'>
              <span>{t('重查')}</span>
            </span>
          ) : (
            <span className='uq-btn-face'>
              <span>{t('余额')}</span>
            </span>
          )}
        </Button>
      ) : null}
      <Button variant='outline' size='xs' title={t('备注名 / 启用 / 代理')}
        onClick={() => openSettingsDialog(account.id)}>{t('设置')}</Button>
      <MoreMenu account={account} atFront={atFront} />
    </div>
  )
}

/* ─── ⋯ 菜单 ───────────────────────────────── */

/**
 * ⋯ 菜单（原先是「点击才把 div.more-menu 插进 .cell-actions」的命令式实现，还要自己
 * 量几何决定向上还是向下弹）。现在走组件库的 Popover：锚点、翻转、贴边、点外部关闭、
 * Esc、焦点归位都由 Base UI 的 floating-ui 那层负责，滚动时自动跟位。
 *
 * 菜单按「对转发的影响面」从大到小排：启用/禁用最重，故在最前；「设为首选」只改队列
 * 顺序（不改启用状态），排在它之后；「并发上限」是账号属性（标签里带当前值）；
 * 「删除账号」同样最重，排在最后并加一条分隔线。首尾两项都标 danger：它们会立刻改变
 * 转发可用性。
 */
export function MoreMenu({ account, atFront }: { account: AccountRecord; atFront: boolean }) {
  const [open, setOpen] = React.useState(false)
  const enabled = isEnabled(account)
  const sortActive = activeGroupSortRules(providerOf(account), groupSortRules(providerOf(account))).length > 0
  const maxConcurrent = Number(account.maxConcurrent) || 0
  const maxRpm = Number(account.maxRpm) || 0
  const itemClass = 'w-full justify-start px-2 font-normal'
  const dangerClass = `${itemClass} text-destructive hover:text-destructive`

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger render={<Button variant='outline' size='xs' title={t('更多操作')} />}>⋯</PopoverTrigger>
      <PopoverContent align='end' sideOffset={4} className='w-[172px] p-1.5'>
        <div className='flex flex-col gap-0.5'>
          {usageTaskPending(getStore().usageTasks.get(account.id)) ? (
            <>
              <Button variant='ghost' size='sm' className={itemClass}
                onClick={() => { setOpen(false); void cancelUsageQuery(account.id) }}>{t('取消余额查询')}</Button>
              <Button variant='ghost' size='sm' className={itemClass}
                title={t('停止旧查询，按当前配置重新查询余额')}
                onClick={() => { setOpen(false); void queryUsageOnce(account.id) }}>{t('中断并重新查询')}</Button>
            </>
          ) : null}
          <Button variant='ghost' size='sm' className={dangerClass}
            onClick={() => { setOpen(false); void setAccountEnabled(account.id, !enabled) }}>
            {enabled ? t('禁用') : t('启用')}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass} disabled={atFront || sortActive}
            title={sortActive ? t('自动消耗排序已启用，请先关闭规则再手动调整') : atFront ? t('已在全局队列第一位') : t('仅将优先级调整到全局第一位，不改变启用状态')}
            onClick={() => { setOpen(false); shared().wbApp?.runAccountAction?.('switch', account.id) }}>
            {t('设为首选')}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('在账号设置的「基本」分组里设置该账号同时最多处理的请求数')}
            onClick={() => { setOpen(false); openSettingsDialog(account.id) }}>
            {t('并发上限：{value}', { value: maxConcurrent > 0 ? maxConcurrent : t('不限') })}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('在账号设置的「基本」分组里设置该账号每分钟最大请求数（RPM）与排队等待时长')}
            onClick={() => { setOpen(false); openSettingsDialog(account.id) }}>
            {t('请求速率：{value}', { value: maxRpm > 0 ? t('{n} 次/分', { n: maxRpm }) : t('不限') })}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass} disabled={!enabled}
            title={enabled ? t('发送一次极简对话以启动该账号的重置倒计时') : t('已禁用的账号无法预热')}
            onClick={() => {
              setOpen(false)
              openManualWarmupDialog(t('预热账号 · {name}', { name: displayNameOf(account) || account.id }), [account.id])
            }}>
            {t('立即预热')}
          </Button>
          <Button variant='ghost' size='sm' className={itemClass}
            onClick={() => { setOpen(false); shared().wbApp?.runAccountAction?.('refresh', account.id) }}>
            {t('刷新 Token')}
          </Button>
          {providerOf(account) === 'codex-subscription' ? (
            <Button variant='ghost' size='sm' className={itemClass}
              title={t('查看该账号的 Codex 额度重置卡明细并手动使用')}
              onClick={() => { setOpen(false); openCodexResetCreditsDialog(account) }}>
              {t('重置卡')}
            </Button>
          ) : null}
          <Button variant='ghost' size='sm' className={itemClass}
            title={t('将这个账号及其登录凭证保存为单独的 JSON 文件')}
            onClick={() => { setOpen(false); void exportAccountFiles({ id: account.id }) }}>
            {t('导出账号')}
          </Button>
          <div className='my-1 h-px bg-hairline' />
          <Button variant='ghost' size='sm' className={dangerClass}
            title={isDesktopAccount(account)
              ? t('删除这条账号记录（不会影响客户端自己的登录态；之后可再点「导入桌面端登录态」加回来）')
              : undefined}
            onClick={() => { setOpen(false); shared().wbApp?.runAccountAction?.('remove', account.id) }}>
            {t('删除账号')}
          </Button>
        </div>
      </PopoverContent>
    </Popover>
  )
}

/* ─── 表头 ──────────────────────────────────── */

/**
 * 表头行。**字面量 JSX、顺序固定、不随任何状态变化**：列的显隐与顺序由
 * `wbColSettings.syncStaticHead` 就地重排既有元素（隐藏的列是从 DOM 里摘掉而不是
 * display:none），不能按状态重建 —— `<col>` 上带着列宽拖拽的 inline 宽度，`<th>` 里
 * 插着列宽把手，重建会把两者一起丢掉。React 只在「同一位置、同一类型的子节点」上做
 * 属性 diff，这些 th 的 props 与文本逐字不变，重渲染时一次 DOM 写都不会发生。
 *
 * 各列的对齐类（ta-*）由 syncStaticHead 统一贴（它按用户配置给），所以这里不写 ——
 * 写了反而会与它的结果打架。数据行相反：完全按 visibleColumns() 逐列渲染。
 */
export function TableHead({ namesHidden, allPicked, somePicked, disabled, onToggleAll, selectionLabel, burnSortDesc, onToggleBurnSort }: {
  namesHidden: boolean
  allPicked: boolean
  somePicked: boolean
  disabled: boolean
  onToggleAll: (picked: boolean) => void
  selectionLabel?: string
  burnSortDesc?: boolean
  onToggleBurnSort?: () => void
}) {
  const grip = <span className='col-grip' title={t('拖动调整列宽（双击还原）')} />
  return (
    <TableHeader>
      <TableRow>
        <UiTableHead className='cell-pick' data-col='pick'>
          {/* 表头这颗「全选」与批量栏那颗是**同一个选择**（表头入口是表格化之后补的） */}
          <Checkbox id='acct-select-all' checked={allPicked} indeterminate={!allPicked && somePicked}
            disabled={disabled} aria-label={selectionLabel || t('选择本页账号')}
            title={selectionLabel || t('选择本页账号')}
            onCheckedChange={next => onToggleAll(next)} />
        </UiTableHead>
        <UiTableHead className='cell-order' data-col='order'>
          <span className='th-label' title={t('组内先后：按住左边的把手上下拖动即可调整；整组的先后拖分组带的把手')}>
            {t('顺序')}
          </span>
          {grip}
        </UiTableHead>
        <UiTableHead className='cell-account' data-col='account'>
          <span className='th-label'>
            {t('账号')}
            <NameEyeButton hidden={namesHidden} />
          </span>
          {grip}
        </UiTableHead>
        <UiTableHead className='cell-proxy' data-col='proxy'>
          <span className='th-label' title={t('该账号出网走的代理（已保存的代理 / 自定义 / 直连）；点击可修改')}>{t('代理')}</span>
          {grip}
        </UiTableHead>
        <UiTableHead className='cell-connections' data-col='connections'>
          <span className='th-label' title={t('此刻正在使用这个账号的请求数（含还在下发内容的流式请求）；为 0 时不显示')}>{t('连接数')}</span>
          {grip}
        </UiTableHead>
        <UiTableHead className='cell-status' data-col='status'>
          <span className='th-label'>{t('状态')}</span>{grip}
        </UiTableHead>
        <UiTableHead className='cell-limits' data-col='limits'>
          <span className='th-label' title={t('该账号当前限流中的模型；点徽章看明细')}>
            {t('限流')}
          </span>
          {grip}
        </UiTableHead>
        <UiTableHead className='cell-expiry' data-col='expiry'>
          <span className='th-label'>{t('有效期')}</span>{grip}
        </UiTableHead>
        <UiTableHead className='cell-usage' data-col='usage'>
          <span className='th-label'>{t('余额')}</span>{grip}
        </UiTableHead>
        <UiTableHead className='cell-dailyburn' data-col='dailyburn'>
          <button
            type='button'
            className={cn('dcb-th-sort', burnSortDesc && 'is-active')}
            title={burnSortDesc
              ? t('当前按今日消耗从高到低查看（不改转发顺位），点击恢复默认顺序')
              : t('点击按今日消耗从高到低查看（仅调整当前视图展示，不改转发顺位）')}
            aria-pressed={burnSortDesc}
            onClick={() => onToggleBurnSort?.()}
          >
            <span>{t('今日消耗')}</span>
            <span aria-hidden='true'>{burnSortDesc ? '↓' : '⇅'}</span>
          </button>
          {grip}
        </UiTableHead>
        {/* 末列同样可拖宽：由 syncHead 给最后一列的把手挂 col-grip-end（right: 0），避免顶出横向滚动条 */}
        <UiTableHead className='cell-actions' data-col='actions'><span className='th-label'>{t('操作')}</span>{grip}</UiTableHead>
      </TableRow>
    </TableHeader>
  )
}

/**
 * 表头的「隐藏账号名」眼睛（只在账号列出现）：点一下整列名字变星号，
 * 截图 / 演示时不必逐个打码。图标随状态换睁眼 / 闭眼，隐藏生效时常亮主色 ——
 * 「现在处于打码状态」不用悬停就能看出来。
 */
export function NameEyeButton({ hidden }: { hidden: boolean }) {
  const label = hidden ? t('显示账号名') : t('隐藏账号名（名字显示为星号）')
  return (
    <Button size='default' variant='ghost' type='button' className={`name-eye${hidden ? ' on' : ''}`} title={label} aria-label={label}
      aria-pressed={hidden} onClick={() => toggleNamesHidden()}
      dangerouslySetInnerHTML={{ __html: iconHtml(hidden ? 'eyeOff' : 'eye', 13) }} />
  )
}
