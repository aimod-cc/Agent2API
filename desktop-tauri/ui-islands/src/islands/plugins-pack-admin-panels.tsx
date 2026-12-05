/**
 * 从原「设置 → 提供商」迁入对应插件详情弹窗的专属管理面板：
 * - ZCode / ZCode 国际版：验证码令牌池
 * - Cline 免费模型：Cline 伪装头
 */

import * as React from 'react'
import { Badge, Button, Card, Input, Label } from '@ui'
import { t } from '../i18n'
import {
  CAPTCHA_POOL_FIELDS,
  NOTES,
  STATES,
  type NumberField,
} from './settings-model'
import {
  refreshCaptchaPool,
  refreshClineHeaders,
  saveCaptchaPoolField,
  saveClineHeaders,
  useSettings,
  type ClineHeadersState,
} from './settings-state'

function PluginNumberRow({
  field,
  value,
  disabled,
  onCommit,
}: {
  field: NumberField
  value: number | null
  disabled: boolean
  onCommit: (raw: string) => Promise<void>
}) {
  const [draft, setDraft] = React.useState(value == null ? '' : String(value))
  const [focused, setFocused] = React.useState(false)

  React.useEffect(() => {
    if (!focused) setDraft(value == null ? '' : String(value))
  }, [value, focused])

  const commit = () => {
    if (disabled) return
    void onCommit(draft)
  }

  return (
    <div className='flex flex-wrap items-center justify-between gap-2 py-2 first:pt-0 last:pb-0'>
      <div className='min-w-0 flex-1'>
        <Label htmlFor={`plugin-${field.id}`} className='text-[12.5px] font-medium text-foreground'>
          {field.label}
        </Label>
        {field.hint ? (
          <p className='m-0 mt-0.5 text-[11.5px] text-muted-foreground'>{field.hint}</p>
        ) : null}
      </div>
      <div className='flex shrink-0 items-center gap-1.5'>
        <Input
          id={`plugin-${field.id}`}
          type='number'
          className='h-8 w-24 text-right tabular-nums'
          value={draft}
          min={field.min}
          max={field.max}
          step={1}
          disabled={disabled}
          onFocus={() => setFocused(true)}
          onChange={event => setDraft(event.target.value)}
          onBlur={() => {
            setFocused(false)
            commit()
          }}
          onKeyDown={event => {
            if (event.key === 'Enter') {
              event.currentTarget.blur()
            }
          }}
        />
        {field.unit ? (
          <span className='min-w-7 text-[12px] text-muted-foreground'>{field.unit}</span>
        ) : null}
      </div>
    </div>
  )
}

export function ZCodeCaptchaPoolSection({ disabled }: { disabled: boolean }) {
  const snap = useSettings()
  const state = snap.captchaPool

  React.useEffect(() => {
    void refreshCaptchaPool()
  }, [])

  const busy = disabled || snap.busy === 'captchaPool'

  return (
    <Card className='min-w-0 overflow-hidden'>
      <div className='flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-3.5 py-2.5'>
        <div className='flex items-center gap-2'>
          <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('验证码令牌池')}</h3>
          <Badge variant='outline' shape='tag'>
            {state.status === 'ready' ? t('已生效') : state.status === 'unavailable' ? t('不可用') : t('检测中…')}
          </Badge>
        </div>
        <Button type='button' size='sm' variant='ghost' disabled={busy} onClick={() => void refreshCaptchaPool()}>
          {t('刷新')}
        </Button>
      </div>
      <div className='flex flex-col gap-2.5 px-3.5 py-3'>
        <div className='divide-y divide-hairline'>
          {CAPTCHA_POOL_FIELDS.map(field => (
            <PluginNumberRow
              key={field.key}
              field={field}
              value={state.values?.[field.key] ?? null}
              disabled={busy}
              onCommit={raw => saveCaptchaPoolField(field, raw)}
            />
          ))}
        </div>
        <p className='m-0 text-[11.5px] leading-relaxed text-muted-foreground'>{NOTES.captchaPool}</p>
      </div>
    </Card>
  )
}

type ClineHeaderRow = { key: string; value: string; isDefault: boolean }

function clineRowsFrom(state: ClineHeadersState): ClineHeaderRow[] {
  const rows: ClineHeaderRow[] = Object.entries(state.defaults).map(([key, value]) => ({
    key,
    value: key in state.overrides ? state.overrides[key] : value,
    isDefault: true,
  }))
  for (const [key, value] of Object.entries(state.overrides)) {
    if (!(key in state.defaults)) rows.push({ key, value, isDefault: false })
  }
  return rows
}

function sameOverrides(a: Record<string, string>, b: Record<string, string>): boolean {
  const keys = Object.keys(a)
  if (keys.length !== Object.keys(b).length) return false
  return keys.every(key => a[key] === b[key])
}

export function ClineHeadersSection({ disabled }: { disabled: boolean }) {
  const snap = useSettings()
  const state = snap.clineHeaders
  const [rows, setRows] = React.useState<ClineHeaderRow[]>(() => clineRowsFrom(state))

  React.useEffect(() => {
    void refreshClineHeaders()
  }, [])

  React.useEffect(() => {
    setRows(clineRowsFrom(state))
  }, [state])

  const busy = disabled || snap.busy === 'clineHeaders'
  const ready = state.status === 'ready'

  function updateRow(index: number, patch: Partial<ClineHeaderRow>): void {
    setRows(current => current.map((row, i) => (i === index ? { ...row, ...patch } : row)))
  }

  function buildOverrides(): Record<string, string> {
    const out: Record<string, string> = {}
    for (const row of rows) {
      const key = row.key.trim()
      if (!key) continue
      if (row.isDefault) {
        if (row.value !== (state.defaults[key] ?? '')) out[key] = row.value
      } else if (row.value !== '') {
        out[key] = row.value
      }
    }
    return out
  }

  const dirty = ready && !sameOverrides(buildOverrides(), state.overrides)

  return (
    <Card className='min-w-0 overflow-hidden'>
      <div className='flex flex-wrap items-center justify-between gap-2 border-b border-hairline px-3.5 py-2.5'>
        <div className='flex items-center gap-2'>
          <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('Cline 伪装头')}</h3>
          <Badge variant='outline' shape='tag'>
            {state.status === 'ready' ? t('已生效') : state.status === 'unavailable' ? t('不可用') : t('检测中…')}
          </Badge>
        </div>
        <Button type='button' size='sm' variant='ghost' disabled={busy} onClick={() => void refreshClineHeaders()}>
          {t('刷新')}
        </Button>
      </div>
      <div className='flex flex-col gap-2.5 px-3.5 py-3'>
        {ready ? (
          <div className='flex flex-col gap-2'>
            {rows.map((row, index) => (
              <div key={String(index)} className='flex items-center gap-2'>
                <Input
                  className='h-8 w-[160px] shrink-0 font-mono text-[12px]'
                  value={row.key}
                  readOnly={row.isDefault}
                  disabled={busy}
                  placeholder='X-Custom-Header'
                  onChange={event => updateRow(index, { key: event.target.value })}
                />
                <Input
                  className='h-8 flex-1 font-mono text-[12px]'
                  value={row.value}
                  disabled={busy}
                  placeholder={row.isDefault ? t('值（留空 = 不发送）') : t('值')}
                  onChange={event => updateRow(index, { value: event.target.value })}
                />
                <Button
                  type='button'
                  size='sm'
                  variant='ghost'
                  disabled={busy}
                  onClick={() => {
                    if (row.isDefault) {
                      updateRow(index, { value: state.defaults[row.key] ?? '' })
                    } else {
                      setRows(current => current.filter((_, i) => i !== index))
                    }
                  }}
                >
                  {row.isDefault ? t('还原') : t('删除')}
                </Button>
              </div>
            ))}
            <div className='flex flex-wrap items-center gap-2 pt-1'>
              <Button
                type='button'
                size='sm'
                variant='outline'
                disabled={busy || !ready}
                onClick={() => setRows(current => [...current, { key: '', value: '', isDefault: false }])}
              >
                {t('添加自定义头')}
              </Button>
              <div className='flex-1' />
              <Button
                type='button'
                size='sm'
                variant='ghost'
                disabled={busy || !ready || Object.keys(state.overrides).length === 0}
                onClick={() => void saveClineHeaders({})}
              >
                {t('恢复默认')}
              </Button>
              <Button
                type='button'
                size='sm'
                disabled={busy || !ready || !dirty}
                onClick={() => void saveClineHeaders(buildOverrides())}
              >
                {t('保存')}
              </Button>
            </div>
          </div>
        ) : (
          <p className='m-0 text-[12px] text-muted-foreground'>
            {state.status === 'loading' ? STATES.appLoading : t('未能读取 Cline 伪装头设置，请稍后重试')}
          </p>
        )}
      </div>
    </Card>
  )
}
