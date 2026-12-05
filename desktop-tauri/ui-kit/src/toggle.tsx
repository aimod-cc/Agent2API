import * as React from 'react'
import { Toggle as BaseToggle } from '@base-ui/react/toggle'
import { cva, type VariantProps } from 'class-variance-authority'
import { cn } from './lib/cn'

/**
 * 开关按钮（标准形态，与 shadcn/ui 的 Toggle 一致）。
 *
 * 与 Switch 的分工：Switch 是「设置项开着还是关着」（有独立标签、放在表单里），
 * Toggle 是「这一条筛选/这个视图现在生效吗」（按钮本身就是要筛的东西，
 * 按下去就是生效）。两者语义不同，不要互相顶替。
 *
 * 与 SegmentedControl 的分工：那个是「多档里选一档」，不可取消；
 * Toggle 只有两态、且**可以按回未激活** —— 「仅看进行中」这类开关型筛选要的正是这个。
 *
 * 形态与 shadcn 对齐：variant 取 default / outline，size 取 default / sm / xs / lg。
 * 激活态统一走品牌浅底（--ui-primary-soft + --ui-primary-fg + --ui-primary-bd），
 * 与分段控件、导航项的选中态是同一套观感。
 *
 * 交互交给 Base UI 的 Toggle：`<button aria-pressed>`，键盘 Space/Enter 内建。
 */

const toggleVariants = cva(
  [
    'inline-flex shrink-0 cursor-pointer items-center justify-center gap-1.5 whitespace-nowrap border',
    'font-medium transition-[background-color,border-color,color,transform] duration-200 ease-out active:scale-[0.97]',
    'outline-none select-none disabled:pointer-events-none disabled:opacity-45',
    '[&_svg]:pointer-events-none [&_svg]:shrink-0',
    'data-pressed:border-transparent data-pressed:bg-primary-soft data-pressed:font-medium data-pressed:text-primary-fg',
    'data-pressed:hover:bg-primary-tint',
  ],
  {
    variants: {
      variant: {
        default: 'border-transparent bg-transparent text-subtle hover:bg-control hover:text-foreground',
        outline:
          'border-border/80 bg-control text-foreground shadow-none hover:bg-control-hover dark:border-white/10',
      },
      size: {
        default: 'h-[30px] rounded-pill px-3.5 text-[12.5px]',
        xs: 'h-6 rounded-pill px-2.5 text-[11.5px]',
        sm: 'h-[26px] rounded-pill px-3 text-[12px]',
        lg: 'h-9 rounded-pill px-4.5 text-[13px]',
      },
    },
    defaultVariants: { variant: 'default', size: 'default' },
  }
)

type ToggleProps = Omit<React.ComponentProps<typeof BaseToggle>, 'className'> &
  VariantProps<typeof toggleVariants> & {
    className?: string
  }

function Toggle({ className, variant, size, ...props }: ToggleProps) {
  return (
    <BaseToggle
      data-slot='toggle'
      className={cn(toggleVariants({ variant, size }), className)}
      {...props}
    />
  )
}

export { Toggle, toggleVariants, type ToggleProps }
