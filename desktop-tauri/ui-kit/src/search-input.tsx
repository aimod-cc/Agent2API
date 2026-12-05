import * as React from 'react'
import { t } from './i18n'
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from './input-group'

/**
 * 统一搜索框放大镜图标（与 InputGroup 控件高度与内衬尺寸匹配）。
 */
function SearchInputGlyph() {
  return (
    <svg
      width='14'
      height='14'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <circle cx='10.5' cy='10.5' r='6.5' />
      <path d='m16 16 4 4' />
    </svg>
  )
}

function mergeRefs<T>(
  ...refs: Array<React.Ref<T> | undefined>
): React.RefCallback<T> {
  return node => {
    for (const ref of refs) {
      if (typeof ref === 'function') ref(node)
      else if (ref && typeof ref === 'object') (ref as React.RefObject<T | null>).current = node
    }
  }
}

type SearchInputProps = Omit<React.ComponentProps<'input'>, 'value' | 'onChange' | 'type'> & {
  /** 当前搜索文本（受控） */
  value: string
  /** 文本变化或点击清空时触发；若清空需额外动作可另传 onClear */
  onValueChange?: (value: string) => void
  onChange?: React.ChangeEventHandler<HTMLInputElement>
  /** 自定义清空动作（默认调用 onValueChange('')） */
  onClear?: () => void
  /** 清空按钮的无障碍文案 */
  clearLabel?: string
  /** 挂在内部 <input> 元素上的类名 */
  inputClassName?: string
  /** 挂在外层 InputGroup 容器上的 id（当布局选择器绑定到容器而非 input 时使用） */
  groupId?: string
  type?: 'search' | 'text'
}

/**
 * 全站统一搜索框：标准 InputGroup 容器 + 左侧线条放大镜 + 右侧单叉清空按钮。
 *
 * 浏览器原生的 search 清除叉号已在全局基础样式里禁用，避免出现双叉号；
 * 清空按钮仅在非空且未禁用时出现，点击后恢复输入框焦点。
 */
function SearchInput({
  value,
  onValueChange,
  onChange,
  onClear,
  clearLabel,
  className,
  inputClassName,
  groupId,
  disabled,
  autoComplete = 'off',
  type = 'search',
  ref,
  ...props
}: SearchInputProps) {
  const innerRef = React.useRef<HTMLInputElement | null>(null)
  const label = clearLabel ?? t('清空搜索')

  function handleChange(event: React.ChangeEvent<HTMLInputElement>) {
    onValueChange?.(event.currentTarget.value)
    onChange?.(event)
  }

  function handleClear() {
    if (disabled) return
    if (onClear) onClear()
    else onValueChange?.('')
    innerRef.current?.focus()
  }

  return (
    <InputGroup id={groupId} className={className} data-disabled={disabled ? 'true' : undefined}>
      <InputGroupInput
        ref={mergeRefs(innerRef, ref)}
        type={type}
        value={value}
        disabled={disabled}
        autoComplete={autoComplete}
        className={inputClassName}
        onChange={handleChange}
        {...props}
      />
      <InputGroupAddon aria-hidden='true'>
        <SearchInputGlyph />
      </InputGroupAddon>
      {value && !disabled ? (
        <InputGroupAddon align='inline-end'>
          <InputGroupButton
            size='icon-xs'
            aria-label={label}
            title={clearLabel}
            onClick={handleClear}
          >
            ×
          </InputGroupButton>
        </InputGroupAddon>
      ) : null}
    </InputGroup>
  )
}

export { SearchInput, SearchInputGlyph, type SearchInputProps }
