import * as React from 'react'
import {
  SegmentedControl, Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
} from '@ui'
import { t } from '../i18n'

/** 搜索框在桌面工具栏里保留的舒适最小宽度（避免占位文案被过度压缩） */
const TOOLBAR_SEARCH_COMFORT_WIDTH = 152
/** 筛选区与右侧操作区之间的呼吸留白 */
const TOOLBAR_BREATHING_ROOM = 12
/** 收起后重新展开的滞后缓冲，防止窗口处于临界宽度时来回闪烁 */
const TOOLBAR_EXPAND_HYSTERESIS = 16
/** 桌面端工具栏相邻控件的水平间距（对应 page-accounts.css 中的 gap: 7px 8px） */
const TOOLBAR_ITEM_GAP = 8

export type AccountsFilterCounts = {
  enabledAll?: number
  enabled?: number
  disabled?: number
  limitAll?: number
  normal?: number
  limited?: number
}

/** 判定桌面工具栏「状态 / 限额」筛选是否应同时收起为下拉框（方案 A） */
export function shouldCompactToolbarFilters(params: {
  availableWidth: number
  fixedSiblingsWidth: number
  statusSegWidth: number
  limitSegWidth: number
  itemCount: number
  currentlyCompact: boolean
}): boolean {
  const {
    availableWidth,
    fixedSiblingsWidth,
    statusSegWidth,
    limitSegWidth,
    itemCount,
    currentlyCompact,
  } = params
  const totalGaps = Math.max(0, itemCount - 1) * TOOLBAR_ITEM_GAP
  const needExpanded = Math.ceil(
    fixedSiblingsWidth
      + TOOLBAR_SEARCH_COMFORT_WIDTH
      + statusSegWidth
      + limitSegWidth
      + totalGaps
      + TOOLBAR_BREATHING_ROOM,
  )
  return currentlyCompact
    ? availableWidth < needExpanded + TOOLBAR_EXPAND_HYSTERESIS
    : availableWidth < needExpanded
}

/** 按桌面工具栏真实剩余像素自动切换「双平铺 ↔ 双下拉」 */
export function useAccountsToolbarCompact(params: {
  toolbarRef: React.RefObject<HTMLDivElement | null>
  probeStatusRef: React.RefObject<HTMLDivElement | null>
  probeLimitRef: React.RefObject<HTMLDivElement | null>
  narrow: boolean
  hasCustomGroups: boolean
  measureKey: string
}): boolean {
  const { toolbarRef, probeStatusRef, probeLimitRef, narrow, hasCustomGroups, measureKey } = params
  const [compact, setCompact] = React.useState(false)
  const compactRef = React.useRef(false)
  compactRef.current = compact

  const measure = React.useCallback(() => {
    if (narrow) return
    const toolbarEl = toolbarRef.current
    if (!toolbarEl) return

    const toolbarWidth = toolbarEl.getBoundingClientRect().width
    // 账号页切走后处于 display: none，宽度为 0 时必须跳过，防止切回时误闪下拉框
    if (toolbarWidth <= 0) return

    const statusSegWidth = probeStatusRef.current?.getBoundingClientRect().width ?? 0
    const limitSegWidth = probeLimitRef.current?.getBoundingClientRect().width ?? 0
    if (statusSegWidth <= 0 || limitSegWidth <= 0) return

    const styles = window.getComputedStyle(toolbarEl)
    const padL = parseFloat(styles.paddingLeft) || 0
    const padR = parseFloat(styles.paddingRight) || 0
    const availableWidth = Math.max(0, toolbarWidth - padL - padR)

    const groupEl = hasCustomGroups ? toolbarEl.querySelector<HTMLElement>('[data-custom-group="1"]') : null
    const providerEl = toolbarEl.querySelector<HTMLElement>('[data-provider-group="1"]')
    const actionsEl = toolbarEl.querySelector<HTMLElement>(':scope > .actions')

    const fixedSiblingsWidth = (groupEl?.getBoundingClientRect().width ?? 0)
      + (providerEl?.getBoundingClientRect().width ?? 0)
      + (actionsEl?.getBoundingClientRect().width ?? 0)
    const itemCount = hasCustomGroups ? 6 : 5

    const nextCompact = shouldCompactToolbarFilters({
      availableWidth,
      fixedSiblingsWidth,
      statusSegWidth,
      limitSegWidth,
      itemCount,
      currentlyCompact: compactRef.current,
    })

    if (nextCompact !== compactRef.current) {
      compactRef.current = nextCompact
      setCompact(nextCompact)
    }
  }, [narrow, toolbarRef, probeStatusRef, probeLimitRef, hasCustomGroups])

  React.useLayoutEffect(() => {
    measure()
  }, [measure, measureKey])

  React.useEffect(() => {
    if (narrow) return
    const toolbarEl = toolbarRef.current
    if (!toolbarEl) return

    let observer: ResizeObserver | null = null
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(() => {
        measure()
      })
      observer.observe(toolbarEl)
      const groupEl = hasCustomGroups ? toolbarEl.querySelector<HTMLElement>('[data-custom-group="1"]') : null
      const providerEl = toolbarEl.querySelector<HTMLElement>('[data-provider-group="1"]')
      const actionsEl = toolbarEl.querySelector<HTMLElement>(':scope > .actions')
      if (groupEl) observer.observe(groupEl)
      if (providerEl) observer.observe(providerEl)
      if (actionsEl) observer.observe(actionsEl)
    }

    let cancelled = false
    void document.fonts?.ready?.then(() => {
      if (!cancelled) measure()
    })

    return () => {
      cancelled = true
      observer?.disconnect()
    }
  }, [narrow, toolbarRef, hasCustomGroups, measure])

  return compact
}

/** 静态测宽镜像（对齐 @ui SegmentedControl 视觉尺寸，不挂载额外交互与无障碍节点） */
function SegmentedMeasureMirror({
  items,
}: {
  items: ReadonlyArray<{ label: string; count: number }>
}) {
  return (
    <div className='relative inline-flex gap-0.5 rounded-md border border-hairline bg-control p-0.5 shadow-none'>
      {items.map(item => (
        <span
          key={item.label}
          className='inline-flex h-6 items-center gap-[5px] rounded-sm px-2.5 text-xs font-normal whitespace-nowrap'
        >
          <span>{item.label}</span>
          <span className='min-w-4 rounded-pill px-[5px] text-center text-[10.5px] font-semibold tabular-nums'>
            {item.count}
          </span>
        </span>
      ))}
    </div>
  )
}

/** 桌面端离屏测宽探针：用于读取「状态 / 限额」平铺分段按钮的真实渲染宽度 */
export function AccountsToolbarMeasureProbe({
  narrow,
  counts,
  statusRef,
  limitRef,
}: {
  narrow: boolean
  counts: AccountsFilterCounts
  statusRef: React.RefObject<HTMLDivElement | null>
  limitRef: React.RefObject<HTMLDivElement | null>
}) {
  if (narrow) return null

  return (
    <div className='acct-toolbar-probe' aria-hidden='true'>
      <div ref={statusRef} className='inline-flex'>
        <SegmentedMeasureMirror
          items={[
            { label: t('全部'), count: counts.enabledAll ?? 0 },
            { label: t('启用'), count: counts.enabled ?? 0 },
            { label: t('禁用'), count: counts.disabled ?? 0 },
          ]}
        />
      </div>
      <div ref={limitRef} className='inline-flex'>
        <SegmentedMeasureMirror
          items={[
            { label: t('全部'), count: counts.limitAll ?? 0 },
            { label: t('正常'), count: counts.normal ?? 0 },
            { label: t('已限流'), count: counts.limited ?? 0 },
          ]}
        />
      </div>
    </div>
  )
}

/** 账号页「状态」与「限额」筛选控件：宽屏及手机抽屉平铺，桌面窄屏自动收起为下拉框 */
export function AccountsStatusLimitFilters({
  compact,
  narrow,
  enabled,
  limit,
  counts,
  onEnabledChange,
  onLimitChange,
}: {
  compact: boolean
  narrow: boolean
  enabled: string
  limit: string
  counts: AccountsFilterCounts
  onEnabledChange: (value: string) => void
  onLimitChange: (value: string) => void
}) {
  const useCompactSelect = !narrow && compact
  const limitDisabled = enabled === 'disabled'

  const statusSelectOptions = [
    { value: 'all', label: t('状态：全部（{n}）', { n: counts.enabledAll ?? 0 }) },
    { value: 'enabled', label: t('状态：启用（{n}）', { n: counts.enabled ?? 0 }) },
    { value: 'disabled', label: t('状态：禁用（{n}）', { n: counts.disabled ?? 0 }) },
  ]
  const currentStatusLabel = statusSelectOptions.find(item => item.value === enabled)?.label || statusSelectOptions[0].label

  const limitSelectOptions = [
    { value: 'all', label: t('限额：全部（{n}）', { n: counts.limitAll ?? 0 }) },
    { value: 'normal', label: t('限额：正常（{n}）', { n: counts.normal ?? 0 }) },
    { value: 'limited', label: t('限额：已限流（{n}）', { n: counts.limited ?? 0 }) },
  ]
  const currentLimitLabel = limitSelectOptions.find(item => item.value === limit)?.label || limitSelectOptions[0].label

  if (useCompactSelect) {
    return (
      <>
        <div className='group min-[768px]:shrink-0'>
          <span className='label min-[768px]:hidden'>{t('状态')}</span>
          <Select value={enabled} onValueChange={value => value && onEnabledChange(String(value))}>
            <SelectTrigger className='w-full min-[768px]:w-auto min-[768px]:min-w-[116px]' aria-label={t('启用状态')}>
              <SelectValue>{currentStatusLabel}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {statusSelectOptions.map(option => (
                <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>

        <div className='group min-[768px]:shrink-0'>
          <span className='label min-[768px]:hidden'>{t('限额')}</span>
          <Select
            value={limit}
            disabled={limitDisabled}
            onValueChange={value => value && onLimitChange(String(value))}
          >
            <SelectTrigger className='w-full min-[768px]:w-auto min-[768px]:min-w-[116px]' aria-label={t('限额状态')}>
              <SelectValue>{currentLimitLabel}</SelectValue>
            </SelectTrigger>
            <SelectContent>
              {limitSelectOptions.map(option => (
                <SelectItem
                  key={option.value}
                  value={option.value}
                  disabled={option.value !== 'all' && limitDisabled}
                >
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      </>
    )
  }

  return (
    <>
      <div className='group min-[768px]:shrink-0'>
        <span className='label min-[768px]:hidden'>{t('状态')}</span>
        <SegmentedControl
          options={[
            { value: 'all', label: t('全部'), count: counts.enabledAll ?? 0 },
            { value: 'enabled', label: t('启用'), count: counts.enabled ?? 0 },
            { value: 'disabled', label: t('禁用'), count: counts.disabled ?? 0 },
          ]}
          value={enabled}
          onValueChange={onEnabledChange}
          aria-label={t('启用状态')}
        />
      </div>

      <div className='group min-[768px]:shrink-0'>
        <span className='label min-[768px]:hidden'>{t('限额')}</span>
        <SegmentedControl
          options={[
            { value: 'all', label: t('全部'), count: counts.limitAll ?? 0 },
            { value: 'normal', label: t('正常'), count: counts.normal ?? 0, disabled: limitDisabled },
            { value: 'limited', label: t('已限流'), count: counts.limited ?? 0, disabled: limitDisabled },
          ]}
          value={limit}
          onValueChange={onLimitChange}
          aria-label={t('限额状态')}
        />
      </div>
    </>
  )
}
