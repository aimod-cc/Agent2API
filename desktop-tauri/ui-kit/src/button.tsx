import * as React from 'react'
import { Button as BaseButton } from '@base-ui/react/button'
import { cva, type VariantProps } from 'class-variance-authority'
import { cn } from './lib/cn'

/**
 * 按钮。
 *
 * 形态与 shadcn/ui 的 Button 对齐：variant 取 default / outline / secondary /
 * ghost / destructive / link，size 取 default / xs / sm / lg / icon / icon-xs /
 * icon-sm / icon-lg —— 名字与档位都照标准来，按 shadcn 的习惯写就能命中。
 * 样式值取项目令牌（见 styles/theme.css），观感与既有界面一致。
 *
 * 两处本项目的扩展（shadcn 标准里没有，但既有界面需要）：
 *   · `variant='dashed'` 虚线描边，表达「入口」而不是「操作」；
 *   · `size='2xs'` / `'icon-2xs'` 16px 小件档，给药丸（chip）内部用。
 * 它们仍然是 variant / size 的取值，不另起 prop。
 *
 * 与 ui/css/components.css 那套类名的对应：button.primary → default，
 * 基础 button → outline，button.danger → destructive，button.sm → sm，button.icon → icon。
 *
 * 交互层交给 Base UI 的 Button：原生 `<button>` 的薄封装，补了 data-pressed /
 * data-disabled 等状态属性。
 */

const buttonVariants = cva(
  [
    'group/button inline-flex shrink-0 items-center justify-center gap-1.5 whitespace-nowrap border [font-family:inherit]',
    'font-medium transition-[background-color,border-color,color,transform,box-shadow] duration-200 ease-out',
    'outline-none select-none active:scale-[0.97] focus-visible:shadow-focus',
    'disabled:pointer-events-none disabled:opacity-45 disabled:shadow-none',
    '[&_svg]:pointer-events-none [&_svg]:shrink-0',
  ],
  {
    variants: {
      variant: {
        /** 主按钮：Hero UI 干净主蓝 + 雪白文字，去刺眼外发光 */
        default:
          'border-transparent bg-primary font-medium text-primary-on shadow-none hover:bg-primary-hover',
        /** 默认次级按钮：Hero UI 柔和浅灰填充 + 极淡清晰边界 */
        outline:
          'border-border/80 bg-control text-foreground shadow-[0_1px_2px_rgba(0,0,0,0.03)] hover:bg-control-hover dark:border-white/10 dark:shadow-none',
        secondary: 'border-transparent bg-secondary text-secondary-foreground hover:bg-control-hover',
        ghost:
          'border-transparent bg-transparent text-subtle shadow-none hover:bg-control hover:text-foreground',
        /** 危险按钮：Hero UI 无硬框语义柔红底 */
        destructive:
          'border-transparent bg-destructive-soft text-destructive hover:bg-destructive-hover',
        /** 虚线入口按钮 */
        dashed:
          'border-dashed border-border-strong bg-transparent text-muted-foreground shadow-none hover:border-primary hover:text-primary-fg',
        link: 'border-transparent bg-transparent text-primary shadow-none underline-offset-4 hover:underline active:scale-100',
      },
      size: {
        default: 'h-[30px] rounded-pill px-3.5 text-[12.5px]',
        '2xs': 'h-4 rounded-pill px-1.5 text-[10px]',
        xs: 'h-6 rounded-pill px-2.5 text-[11.5px]',
        sm: 'h-[26px] rounded-pill px-3 text-[12px]',
        lg: 'h-9 rounded-pill px-4.5 text-[13px]',
        icon: 'h-[30px] w-[30px] rounded-pill p-0',
        'icon-2xs': 'size-4 rounded-pill p-0',
        'icon-xs': 'size-6 rounded-pill p-0',
        'icon-sm': 'h-[26px] w-[26px] rounded-pill p-0',
        'icon-lg': 'size-9 rounded-pill p-0',
        touch: 'h-[46px] rounded-pill px-4 text-[14px]',
        'touch-sm': 'h-[34px] rounded-pill px-3 text-[12.5px]',
        'icon-touch': 'size-9 rounded-pill p-0',
      },
    },
    defaultVariants: { variant: 'default', size: 'default' },
  }
)

type ButtonProps = Omit<React.ComponentProps<typeof BaseButton>, 'className'> &
  VariantProps<typeof buttonVariants> & {
    className?: string
  }

function Button({ className, variant, size, ...props }: ButtonProps) {
  return <BaseButton data-slot='button' className={cn(buttonVariants({ variant, size }), className)} {...props} />
}

export { Button, buttonVariants, type ButtonProps }
