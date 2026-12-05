import * as React from 'react'
import { Select as BaseSelect } from '@base-ui/react/select'
import { createChangeEventDetails } from '@base-ui/react/internals/createBaseUIEventDetails'
import { useRender } from '@base-ui/react/use-render'
import { cn } from './lib/cn'
import { useSelectBoundary } from './lib/select-boundary'

/**
 * 下拉选择。
 *
 * 视觉对齐 ui/css/select.css：触发器 30px 高、控件底、1px 控件描边、--r-md 圆角、
 * 12.5px 字号、无投影（与同行的 input 齐平）；浮层 z-35、--r-lg 圆角、
 * 浮层底（--ui-raised）+ 强描边 + --shadow-3，选项 28px 高、选中走品牌浅底。
 *
 * 与既有 select.js 的关系：那个是「增强原生 `<select>`」——保留原生控件当唯一
 * 数据源与宽度锚，只为未迁移的页面服务。组件库这份是完整自绘（Base UI 的 Select），
 * 键盘输入筛选、方向键、typeahead、`aria-activedescendant` 全内建，
 * 新界面直接用它；既有页面等迁移时再换，两者可以并存。
 *
 * 用法：
 *   <Select value={v} onValueChange={setV}>
 *     <SelectTrigger><SelectValue /></SelectTrigger>
 *     <SelectContent>
 *       <SelectItem value="a">选项 A</SelectItem>
 *     </SelectContent>
 *   </Select>
 */

const SelectContext = React.createContext<{
  open: boolean
  trigger: HTMLButtonElement | null
  setTrigger: React.Dispatch<React.SetStateAction<HTMLButtonElement | null>>
  closeOnAnchorHidden: () => void
  closedOnAnchorHidden: boolean
} | null>(null)

function Select<Value, Multiple extends boolean | undefined = false>({
  open: controlledOpen, defaultOpen = false, onOpenChange, children, ...props
}: BaseSelect.Root.Props<Value, Multiple>) {
  const [internalOpen, setInternalOpen] = React.useState(defaultOpen)
  const [trigger, setTrigger] = React.useState<HTMLButtonElement | null>(null)
  const [closedOnAnchorHidden, setClosedOnAnchorHidden] = React.useState(false)
  const open = controlledOpen ?? internalOpen
  React.useLayoutEffect(() => {
    if (open) setClosedOnAnchorHidden(false)
  }, [open])

  const changeOpen = React.useCallback((next: boolean, details: BaseSelect.Root.ChangeEventDetails) => {
    onOpenChange?.(next, details)
    if (details.isCanceled) return
    if (next) setClosedOnAnchorHidden(false)
    setInternalOpen(next)
  }, [onOpenChange])

  const closeOnAnchorHidden = React.useCallback(() => {
    if (!open || closedOnAnchorHidden) return
    const details = createChangeEventDetails('none', undefined, trigger ?? undefined)
    changeOpen(false, details)
    if (!details.isCanceled) setClosedOnAnchorHidden(true)
  }, [open, closedOnAnchorHidden, trigger, changeOpen])

  const context = React.useMemo(() => ({
    open, trigger, setTrigger, closeOnAnchorHidden, closedOnAnchorHidden,
  }), [open, trigger, closeOnAnchorHidden, closedOnAnchorHidden])

  return (
    <SelectContext.Provider value={context}>
      <BaseSelect.Root {...props} open={open} onOpenChange={changeOpen}>{children}</BaseSelect.Root>
    </SelectContext.Provider>
  )
}

function SelectPositionerElement({ anchorHidden, open, ...props }: React.ComponentProps<'div'> & {
  anchorHidden: boolean
  open: boolean
}) {
  const context = React.useContext(SelectContext)
  const closeOnAnchorHidden = context?.closeOnAnchorHidden
  React.useLayoutEffect(() => {
    if (open && anchorHidden) closeOnAnchorHidden?.()
  }, [open, anchorHidden, closeOnAnchorHidden])
  return <div {...props} />
}

const SelectValue = BaseSelect.Value
const SelectGroup = BaseSelect.Group
/** 分组标题：shadcn 里叫 SelectLabel（Base UI 原语叫 GroupLabel） */
const SelectLabel = BaseSelect.GroupLabel
const SelectSeparator = BaseSelect.Separator

type SelectTriggerProps = Omit<React.ComponentProps<typeof BaseSelect.Trigger>, 'className'> & {
  className?: string
}

function SelectTrigger({ className, children, ref, ...props }: SelectTriggerProps) {
  const context = React.useContext(SelectContext)
  return useRender({
    render: <BaseSelect.Trigger />,
    ref: [ref ?? null, context?.setTrigger ?? null],
    props: {
      ...props,
      'data-slot': 'select-trigger',
      className: cn(
        'inline-flex h-[30px] min-w-0 cursor-pointer items-center justify-between gap-1.5 rounded-md border border-transparent bg-control px-2.5',
        '[&>span]:min-w-0 [&>span]:truncate',
        'text-[12.5px] font-normal text-foreground max-[767px]:h-10 max-[767px]:text-base',
        'transition-[background-color,box-shadow] duration-150 ease-out',
        'hover:bg-control-hover',
        'focus-visible:shadow-focus focus-visible:outline-none data-popup-open:shadow-focus',
        'data-disabled:cursor-not-allowed data-disabled:bg-surface-3 data-disabled:text-muted-foreground data-disabled:opacity-55',
        className
      ),
      children: <>
        {children}
        <BaseSelect.Icon className='flex flex-none text-muted-foreground transition-transform duration-[180ms] data-popup-open:rotate-180'>
          <svg viewBox='0 0 10 6' className='size-2.5' aria-hidden='true'>
            <path d='M1 1l4 4 4-4' stroke='currentColor' strokeWidth='1.4' fill='none' strokeLinecap='round' strokeLinejoin='round' />
          </svg>
        </BaseSelect.Icon>
      </>,
    },
  })
}

type SelectContentProps = Omit<React.ComponentProps<typeof BaseSelect.Popup>, 'className'> & {
  className?: string
  /** 与触发器的间距 */
  sideOffset?: number
}

function SelectContent({ className, sideOffset = 4, children, finalFocus, ...props }: SelectContentProps) {
  const context = React.useContext(SelectContext)
  const boundary = useSelectBoundary(context?.trigger ?? null, context?.open ?? false)

  return (
    <BaseSelect.Portal>
      {/* alignItemWithTrigger={false}：关闭 Base UI 默认的「选中项对齐触发器」定位。
          那个模式由组件自己接管弹层的高度与 top/bottom（fixed + 从视口顶边起算），
          与我们在 Popup 上写的 max-h 固定上限互相打架：当选中项落在长列表深处、
          触发器又靠近视口底部时（账号页代理列实测 —— 轮询账号的补位项排在
          40+ 项的末尾），弹层会被钉到视口顶部，离触发器十万八千里。
          关掉后回到标准锚定定位：贴着触发器下方弹出、空间不够向上翻转，
          弹层内部自行滚动到选中项。官方对默认模式的说明与关闭方式见
          base-ui.com/react/components/select 的 Positioning 一节。 */}
      <BaseSelect.Positioner sideOffset={sideOffset} alignItemWithTrigger={false}
        collisionBoundary={boundary} className='z-[35] data-anchor-hidden:invisible data-anchor-hidden:pointer-events-none'
        render={(positionerProps, state) => <SelectPositionerElement {...positionerProps}
          anchorHidden={state.anchorHidden} open={state.open} />}>
        <BaseSelect.Popup
          data-slot='select-content'
          className={cn(
            'max-h-[min(260px,var(--available-height))] min-w-[min(var(--anchor-width),var(--available-width))] max-w-[var(--available-width)] overflow-y-auto overscroll-contain rounded-xl border border-transparent bg-raised p-1.5 shadow-3',
            'outline-none',
            // 只淡入不做位移/缩放：打开后要立刻量尺寸摆位置，transform 会污染坐标
            'data-open:animate-in data-open:fade-in-0',
            'data-closed:animate-out data-closed:fade-out-0',
            className
          )}
          // 自动收起时不聚焦已滚出视野的触发器，避免滚动位置被浏览器拉回。
          finalFocus={context?.closedOnAnchorHidden ? false : finalFocus}
          {...props}
        >
          {children}
        </BaseSelect.Popup>
      </BaseSelect.Positioner>
    </BaseSelect.Portal>
  )
}

type SelectItemProps = Omit<React.ComponentProps<typeof BaseSelect.Item>, 'className'> & {
  className?: string
}

function SelectItem({ className, children, ...props }: SelectItemProps) {
  return (
    <BaseSelect.Item
      data-slot='select-item'
      className={cn(
        'flex min-h-[30px] cursor-pointer items-center gap-2 rounded-md px-2.5 text-[12.5px] leading-[1.4] text-foreground select-none',
        'transition-[background-color,transform] duration-150 ease-out active:scale-[0.98]',
        'data-[highlighted]:bg-control',
        'data-[selected]:font-medium data-[selected]:text-foreground',
        'data-[highlighted]:data-[selected]:bg-control',
        'data-disabled:pointer-events-none data-disabled:font-normal data-disabled:text-muted-foreground data-disabled:opacity-50',
        className
      )}
      {...props}
    >
      <BaseSelect.ItemText className='min-w-0 flex-1 truncate'>{children}</BaseSelect.ItemText>
      <BaseSelect.ItemIndicator className='flex flex-none text-foreground'>
        <svg viewBox='0 0 12 12' className='size-3' aria-hidden='true'>
          <path d='M2.5 6.2 4.8 8.5 9.5 3.8' stroke='currentColor' strokeWidth='1.8' fill='none' strokeLinecap='round' strokeLinejoin='round' />
        </svg>
      </BaseSelect.ItemIndicator>
    </BaseSelect.Item>
  )
}

export {
  Select,
  SelectTrigger,
  SelectValue,
  SelectContent,
  SelectItem,
  SelectGroup,
  SelectLabel,
  SelectSeparator,
}
