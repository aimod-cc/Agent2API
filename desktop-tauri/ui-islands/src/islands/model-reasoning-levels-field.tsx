/**
 * 模型「思考档位」编辑区块（能力弹窗与右侧抽屉共用）。
 *
 * 允许显式声明或覆盖模型向 `/v1/models` 通告的思考档位列表（`reasoningLevels`），
 * 同时展示当前生效档位与 `models.dev` 匹配来源，方便在多提供商枚举分歧时快速定位与修正。
 */

import * as React from 'react'
import { Button, Input, Label, cn } from '@ui'
import { t } from '../i18n'
import {
  MAX_REASONING_LEVELS,
  MAX_REASONING_LEVEL_CHARS,
  STANDARD_REASONING_LEVELS,
  modelsDevOriginLabel,
  normalizeReasoningLevel,
  type ReasoningLevelsMeta,
} from './model-capability'

export type ReasoningLevelsDraft = {
  mode: 'inherit' | 'override'
  levels: string[]
}

export function buildReasoningLevelsDraft(meta: ReasoningLevelsMeta): ReasoningLevelsDraft {
  return meta.overridden
    ? { mode: 'override', levels: [...meta.levels] }
    : { mode: 'inherit', levels: [] }
}

export function reasoningLevelsPatchValue(draft: ReasoningLevelsDraft): string[] | null {
  return draft.mode === 'override' ? [...draft.levels] : null
}

function sameLevel(left: string, right: string): boolean {
  return left.toLowerCase() === right.toLowerCase()
}

function orderLevels(levels: string[]): string[] {
  const standardRank = (level: string): number =>
    STANDARD_REASONING_LEVELS.findIndex(item => sameLevel(item, level))
  return [...levels].sort((a, b) => {
    const rankA = standardRank(a)
    const rankB = standardRank(b)
    if (rankA >= 0 && rankB >= 0) return rankA - rankB
    if (rankA >= 0) return -1
    if (rankB >= 0) return 1
    return 0
  })
}

export function ModelReasoningLevelsField({
  meta,
  draft,
  custom,
  disabled,
  reasoningDisabled,
  onChange,
}: {
  meta: ReasoningLevelsMeta
  draft: ReasoningLevelsDraft
  custom: boolean
  disabled?: boolean
  reasoningDisabled?: boolean
  onChange: (next: ReasoningLevelsDraft) => void
}) {
  const [inputValue, setInputValue] = React.useState('')
  const [inputError, setInputError] = React.useState('')

  const clearLabel = custom ? t('恢复默认') : t('恢复继承')
  const activeLevels = draft.mode === 'override' ? draft.levels : meta.levels
  const customLevels = activeLevels.filter(
    level => !STANDARD_REASONING_LEVELS.some(standard => sameLevel(standard, level)),
  )
  const originLabel = modelsDevOriginLabel(meta.canonical, meta.levelsProvider)

  function toggleLevel(level: string): void {
    if (disabled || reasoningDisabled) return
    setInputError('')
    const exists = activeLevels.some(item => sameLevel(item, level))
    const next = exists
      ? activeLevels.filter(item => !sameLevel(item, level))
      : orderLevels([...activeLevels, level])
    if (next.length > MAX_REASONING_LEVELS) {
      setInputError(t('最多只能设置 {max} 个思考档位', { max: MAX_REASONING_LEVELS }))
      return
    }
    onChange({ mode: 'override', levels: next })
  }

  function addCustomLevel(): void {
    if (disabled || reasoningDisabled) return
    const raw = inputValue.trim()
    if (!raw) return
    const normalized = normalizeReasoningLevel(raw)
    if (!normalized) {
      setInputError(t('档位名不能含空格或控制字符，且不超过 {max} 个字符', { max: MAX_REASONING_LEVEL_CHARS }))
      return
    }
    if (activeLevels.some(item => sameLevel(item, normalized))) {
      setInputValue('')
      setInputError('')
      if (draft.mode !== 'override') {
        onChange({ mode: 'override', levels: [...activeLevels] })
      }
      return
    }
    if (activeLevels.length >= MAX_REASONING_LEVELS) {
      setInputError(t('最多只能设置 {max} 个思考档位', { max: MAX_REASONING_LEVELS }))
      return
    }
    setInputValue('')
    setInputError('')
    onChange({ mode: 'override', levels: orderLevels([...activeLevels, normalized]) })
  }

  function statusSummary(): string {
    if (reasoningDisabled) {
      return t('已设为不支持思考，不会向客户端声明思考档位。')
    }
    if (draft.mode === 'override') {
      return draft.levels.length > 0
        ? t('已手动声明：{levels}', { levels: draft.levels.join(' / ') })
        : t('已手动清空：不向客户端声明思考档位')
    }
    if (meta.fixedLevel) {
      return t('固定思考档位：{level}', { level: meta.fixedLevel })
    }
    if (meta.source === 'modelsdev' && meta.levels.length > 0) {
      return originLabel
        ? t('来自 models.dev（{origin}）：{levels}', { origin: originLabel, levels: meta.levels.join(' / ') })
        : t('来自 models.dev：{levels}', { levels: meta.levels.join(' / ') })
    }
    if (meta.source === 'upstream' && meta.levels.length > 0) {
      return meta.defaultLevel
        ? t('来自上游目录：{levels}（默认 {level}）', { levels: meta.levels.join(' / '), level: meta.defaultLevel })
        : t('来自上游目录：{levels}', { levels: meta.levels.join(' / ') })
    }
    return custom ? t('未声明（客户端按默认档位处理）') : t('上游未声明（客户端按默认档位处理）')
  }

  const showCanonicalNote = Boolean(
    meta.canonical
    && (draft.mode === 'override' || meta.source !== 'modelsdev' || !meta.levels.length),
  )

  return (
    <div className='flex flex-col gap-2 rounded-md border border-border bg-surface-inset px-3 py-2.5'>
      <div className='flex items-center justify-between gap-2'>
        <Label className='text-xs font-medium'>{t('思考档位')}</Label>
        <div className='flex items-center gap-1'>
          {!reasoningDisabled && (activeLevels.length > 0 || draft.mode !== 'override') ? (
            <Button
              type='button'
              variant='ghost'
              size='2xs'
              disabled={disabled}
              onClick={() => {
                setInputError('')
                onChange({ mode: 'override', levels: [] })
              }}
            >
              {t('清空档位')}
            </Button>
          ) : null}
          {draft.mode === 'override' ? (
            <Button
              type='button'
              variant='ghost'
              size='2xs'
              disabled={disabled}
              onClick={() => {
                setInputError('')
                onChange({ mode: 'inherit', levels: [] })
              }}
            >
              {clearLabel}
            </Button>
          ) : null}
        </div>
      </div>

      {!reasoningDisabled ? (
        <>
          <div className='flex flex-wrap gap-1.5'>
            {STANDARD_REASONING_LEVELS.map(level => {
              const active = activeLevels.some(item => sameLevel(item, level))
              return (
                <button
                  key={level}
                  type='button'
                  disabled={disabled}
                  onClick={() => toggleLevel(level)}
                  className={cn(
                    'inline-flex h-6 items-center rounded-md border px-2 font-mono text-[11.5px] transition-colors',
                    active
                      ? (draft.mode === 'override'
                        ? 'border-primary bg-primary/15 text-primary-fg font-medium'
                        : 'border-border-strong bg-surface text-foreground')
                      : 'border-hairline bg-transparent text-muted-foreground hover:border-border hover:text-foreground',
                    disabled && 'cursor-not-allowed opacity-50',
                  )}
                >
                  {level}
                </button>
              )
            })}
            {customLevels.map(level => (
              <button
                key={level}
                type='button'
                disabled={disabled}
                title={t('点击移除档位 {level}', { level })}
                onClick={() => toggleLevel(level)}
                className={cn(
                  'inline-flex h-6 items-center gap-1 rounded-md border px-2 font-mono text-[11.5px] transition-colors',
                  draft.mode === 'override'
                    ? 'border-primary bg-primary/15 text-primary-fg font-medium'
                    : 'border-border-strong bg-surface text-foreground',
                  disabled && 'cursor-not-allowed opacity-50',
                )}
              >
                <span>{level}</span>
                <span aria-hidden='true' className='text-[10px] opacity-70'>×</span>
              </button>
            ))}
          </div>

          <div className='flex items-center gap-1.5'>
            <Input
              value={inputValue}
              disabled={disabled}
              maxLength={MAX_REASONING_LEVEL_CHARS}
              autoComplete='off'
              spellCheck={false}
              placeholder={t('补充其他档位名并回车')}
              className='h-7 font-mono text-xs'
              onChange={event => {
                setInputValue(event.currentTarget.value)
                if (inputError) setInputError('')
              }}
              onKeyDown={event => {
                if (event.key === 'Enter') {
                  event.preventDefault()
                  addCustomLevel()
                }
              }}
            />
            <Button
              type='button'
              variant='outline'
              size='xs'
              disabled={disabled || !inputValue.trim()}
              onClick={addCustomLevel}
            >
              {t('添加')}
            </Button>
          </div>
        </>
      ) : null}

      {inputError ? <div className='text-[11px] text-destructive'>{inputError}</div> : null}

      <div className='space-y-0.5 text-[11.5px] leading-[1.55] text-subtle'>
        <div>{statusSummary()}</div>
        {showCanonicalNote ? (
          <div className='font-mono text-[11px] text-muted-foreground'>
            {t('models.dev 匹配条目：{origin}', { origin: originLabel })}
          </div>
        ) : null}
      </div>
    </div>
  )
}
