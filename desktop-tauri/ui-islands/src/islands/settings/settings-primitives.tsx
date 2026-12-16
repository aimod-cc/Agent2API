import * as React from 'react'
import {
  Badge,
  Button,
  Card,
  CardHeader,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Input,
  Label,
  Switch,
} from '@ui'
import { t } from '../../i18n'
import { shared, type NumberField } from '../settings-model'
import type { NumericState } from '../settings-state'

export type SettingsMode = 'basic' | 'expert'

export const SETTINGS_MODE_KEY = 'workbuddy-desktop-settings-mode'

export function readSettingsMode(): SettingsMode {
  try {
    return localStorage.getItem(SETTINGS_MODE_KEY) === 'expert' ? 'expert' : 'basic'
  } catch {
    return 'basic'
  }
}

export function writeSettingsMode(mode: SettingsMode): void {
  try {
    localStorage.setItem(SETTINGS_MODE_KEY, mode)
  } catch {
    // 忽略隐私模式或配额异常
  }
}

/** 常用模式下：提示当前分类还有若干进阶设置被收纳，提供一键切到专家模式的入口。 */
export function ExpertHiddenBanner({
  count,
  onSwitchExpert,
}: {
  count: number
  onSwitchExpert: () => void
}) {
  if (count <= 0) return null
  return (
    <div className='mt-1 flex items-center justify-between gap-3 rounded-lg border border-dashed border-border bg-surface-2/40 px-4 py-2.5 text-[12.5px] text-muted-foreground'>
      <span>{t('已收纳 {count} 项专家设置', { count })}</span>
      <Button type='button' variant='outline' size='sm' onClick={onSwitchExpert}>
        {t('切到专家模式')}
      </Button>
    </div>
  )
}

/* ─── 小组件 ───────────────────────────────── */

/**
 * 图标（icons.js 的内联 SVG 串）：整站共用一份图标集，这里只做注入。
 * 图标在 set（左栏分类）里都已存在于 icons.js；取不到时返回空串（图标位留空，
 * 不影响文字与点击 —— 按名字取不到是开发期错误，不该把页面弄崩）。
 */
export function iconHtml(name: string, size: number): string {
  return shared().wbIcons?.icon?.(name, size) || ''
}

/** 三态徽章：`.badge`（检测中…）/ `.badge.ok` / `.badge.bad` → Badge 的 variant */
export function StatusBadge({ tone, children }: { tone: 'idle' | 'ok' | 'bad'; children: React.ReactNode }) {
  const variant = tone === 'ok' ? 'success' : tone === 'bad' ? 'destructive' : 'outline'
  return <Badge variant={variant}>{children}</Badge>
}

export type PanelHeadProps = {
  title: string
  /** 标题右侧问号的说明全文（沿用 `[data-tip]`） */
  tip?: string
  badge?: React.ReactNode
  actions?: React.ReactNode
}

/** 面板标题栏：标题 + 问号 + 徽章 + 右侧操作（DOM 顺序与静态骨架一致） */
export function PanelHead({ title, tip, badge, actions }: PanelHeadProps) {
  return (
    <CardHeader className='panel-head'>
      <h2>{title}</h2>
      {tip ? <span className='tip-q' data-tip={tip}></span> : null}
      {badge}
      {actions ? <div className='head-actions'>{actions}</div> : null}
    </CardHeader>
  )
}

/** 折叠不卸载正文，避免丢失尚未提交的设置草稿。 */
export function CollapsiblePanel({ title, tip, badge, actions, children }: PanelHeadProps & { children: React.ReactNode }) {
  return <Collapsible render={<Card />} className='panel panel-fold group/fold'>
    <CardHeader className='panel-head'>
      <CollapsibleTrigger className='h-auto flex-1 justify-start gap-2 px-0 text-left'>
        <span className='transition-transform group-data-open/fold:rotate-90' aria-hidden dangerouslySetInnerHTML={{ __html: iconHtml('caretRight', 14) }} />
        <h2>{title}</h2>
      </CollapsibleTrigger>
      {tip ? <span className='tip-q' data-tip={tip} /> : null}
      {badge}
      {actions ? <div className='head-actions'>{actions}</div> : null}
    </CardHeader>
    <CollapsibleContent keepMounted>{children}</CollapsibleContent>
  </Collapsible>
}

export type SwitchRowProps = {
  id: string
  label: string
  checked: boolean
  disabled?: boolean
  /** 行内问号提示（与 PanelHead 同款 `[data-tip]`，desktop-tooltip.tsx 统一服务） */
  tip?: string
  onCheckedChange: (next: boolean) => void
}

/**
 * 一行开关。开关与文字同在一个 `<label class="switch">` 里（与旧模板同构）：Base UI 的
 * Switch 会渲染一个隐藏 checkbox，label 的原生激活行为照样把点击转给它 —— 点文字也能拨动。
 */
export function SwitchRow({ id, label, checked, disabled, tip, onCheckedChange }: SwitchRowProps) {
  return (
    <Label className='switch'>
      <Switch id={id} checked={checked} disabled={disabled} onCheckedChange={next => onCheckedChange(next)} />
      <span>{label}</span>
      {tip ? <span className='tip-q' data-tip={tip}></span> : null}
    </Label>
  )
}

export type NumberRowProps = {
  field: NumberField
  /** 生效值；null = 没读到（输入框保持禁用，旧实现同） */
  value: number | null
  /** 面板忙碌（提交在途）：本次操作期间禁用，与旧实现置 DOM disabled 等价 */
  disabled: boolean
  onCommit: (raw: string) => Promise<void>
}

/**
 * 一行数字设置（保留期 / 重试 / 超时共用）。
 *
 * 未提交的编辑是**本组件的草稿**：聚焦时把生效值抄进草稿，失焦 / 回车提交，提交结束
 * （无论成败）把草稿收掉、显示回到生效值 —— 这就是旧实现那套「正在编辑的那一项不回填 +
 * 失败回滚 + 保存后按后端值规范化」的等价物，只是状态只存在于这一处。
 */
export function NumberRow({ field, value, disabled, onCommit }: NumberRowProps) {
  const [draft, setDraft] = React.useState<string | null>(null)
  const text = draft !== null ? draft : value === null ? '' : String(value)

  async function commit(): Promise<void> {
    const raw = draft
    if (raw === null) return
    try { await onCommit(raw) } finally { setDraft(null) }
  }

  return (
    <div className='retention-row'>
      <Label htmlFor={field.id}>{field.label}</Label>
      <span className='retention-input'>
        <Input
          id={field.id}
          type='number'
          min={field.min}
          max={field.max}
          step={1}
          inputMode='numeric'
          className={field.max > 99999
            ? 'w-[132px] max-w-[132px] text-center tabular-nums'
            : 'w-[92px] max-w-[92px] text-center tabular-nums'}
          value={text}
          disabled={disabled || value === null}
          onChange={event => setDraft(event.target.value)}
          onFocus={() => setDraft(String(value ?? ''))}
          onBlur={() => void commit()}
          // 回车等价于「失焦提交」：不同内核里 Enter 是否派发 change 并不一致，
          // 这里主动 blur 一次把它统一成「值已提交」这一条路径
          onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur() }}
        />
        <span className='unit'>{field.unit}</span>
      </span>
      <div className='hint'>{field.hint}</div>
    </div>
  )
}

/** 数字面板的徽章：首屏「检测中…」、读到「已生效」、读不到「不可用」 */
export function numericBadge(state: NumericState): React.ReactNode {
  if (state.status === 'ready') return <StatusBadge tone='ok'>{t('已生效')}</StatusBadge>
  if (state.status === 'unavailable') return <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
  return <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>
}

/** 刷新按钮（无修饰的 button → Button 的 outline 档，与静态骨架的观感一致） */
export function RefreshButton({ id, onClick }: { id: string; onClick: () => void }) {
  return <Button id={id} variant='outline' onClick={onClick}>{t('刷新')}</Button>
}

