import * as React from 'react'
import {
  Badge,
  Button,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Toggle,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ui'
import { t } from '../i18n'
import type { CatalogModel } from './agent-catalog'
import {
  allowedReasoningLevels,
  commonReasoningLevels,
  modelLevels,
  reasoningLevelHint,
  sameReasoningLevels,
  supportsModelDefaultEffort,
} from './agent-model-config'
import type { AgentClient, AgentModel } from './agent-types'

export function ReasoningLevelsSummary({
  client,
  protocol,
  levels,
  effort,
  supportsReasoning,
}: {
  client: AgentClient
  protocol?: string
  levels: string[]
  effort: string
  supportsReasoning?: boolean | null
}) {
  const ordered = modelLevels(client, levels, protocol)
  const showDefault = supportsModelDefaultEffort(client)
  if (ordered.length === 0) {
    return (
      <span>
        {t('思考')}{' '}
        <strong className={supportsReasoning === false ? 'text-subtle' : 'font-medium text-warning'}>
          {supportsReasoning === false ? t('关闭') : t('未配置')}
        </strong>
      </span>
    )
  }
  return (
    <span className='agent-reasoning-summary'>
      <span>{t('思考')}</span>
      {ordered.map(level => {
        const isDefault = showDefault && effort === level
        return (
          <span
            key={level}
            className={cn('agent-reasoning-pill', isDefault && 'is-default')}
            title={isDefault ? t('默认思考等级：{level}', { level }) : level}
          >
            {level}{isDefault ? '★' : ''}
          </span>
        )
      })}
    </span>
  )
}

export function ReasoningLevelsEditor({
  client,
  protocol,
  model,
  known,
  disabled,
  onChangeLevels,
  onChangeEffort,
}: {
  client: AgentClient
  protocol?: string
  model: AgentModel
  known?: CatalogModel
  disabled: boolean
  onChangeLevels: (levels: string[]) => void
  onChangeEffort: (effort: string) => void
}) {
  const allowed = allowedReasoningLevels(client, protocol)
  const common = commonReasoningLevels(client, protocol)
  const selected = modelLevels(client, model.reasoningLevels, protocol)
  const selectedSet = new Set(selected)
  const allOptions = [...new Set([...allowed, ...selected])]
  const catalogDefault = known ? modelLevels(client, known.reasoningLevels, protocol) : null
  const isCustomized = catalogDefault !== null && !sameReasoningLevels(client, selected, catalogDefault, protocol)
  const isCommon = sameReasoningLevels(client, selected, common, protocol)
  const isAll = allowed.every(level => selectedSet.has(level))
  const showDefaultEffort = supportsModelDefaultEffort(client)

  const toggleLevel = (levelId: string, pressed: boolean) => {
    const next = pressed
      ? modelLevels(client, [...selected, levelId], protocol)
      : selected.filter(item => item !== levelId)
    onChangeLevels(next)
  }

  const effectiveEffort = model.effort && selectedSet.has(model.effort) ? model.effort : ''
  const effortLabel = effectiveEffort ? t('默认：{level}', { level: effectiveEffort }) : t('模型默认（不指定）')

  return (
    <div className='agent-reasoning-box sm:col-span-2'>
      <div className='agent-reasoning-head'>
        <div className='flex flex-wrap items-center gap-1.5'>
          <span className='text-[11.5px] font-medium text-foreground'>{t('支持的思考等级')}</span>
          <Badge variant={selected.length > 0 ? 'brand' : 'outline'} shape='tag'>
            {selected.length > 0 ? t('已选 {n} 档', { n: selected.length }) : t('未配置')}
          </Badge>
          {isCustomized ? <Badge variant='warning' shape='tag'>{t('已自定义')}</Badge> : null}
        </div>
        <div className='agent-reasoning-actions'>
          <Button
            type='button'
            variant='ghost'
            size='xs'
            disabled={disabled || isCommon}
            onClick={() => onChangeLevels(common)}
          >
            {t('常用 {n} 档', { n: common.length })}
          </Button>
          <Button
            type='button'
            variant='ghost'
            size='xs'
            disabled={disabled || isAll}
            onClick={() => onChangeLevels(allowed)}
          >
            {t('全选')}
          </Button>
          <Button
            type='button'
            variant='ghost'
            size='xs'
            disabled={disabled || selected.length === 0}
            onClick={() => onChangeLevels([])}
          >
            {t('清空')}
          </Button>
          {isCustomized && catalogDefault ? (
            <Button
              type='button'
              variant='outline'
              size='xs'
              disabled={disabled}
              onClick={() => onChangeLevels(catalogDefault)}
            >
              {t('恢复网关默认')}
            </Button>
          ) : null}
        </div>
      </div>

      <div className='agent-reasoning-grid' role='group' aria-label={t('支持的思考等级')}>
        {allOptions.map(level => {
          const active = selectedSet.has(level)
          const hint = reasoningLevelHint(level)
          return (
            <Tooltip key={level}>
              <TooltipTrigger
                render={
                  <Toggle
                    variant='outline'
                    size='xs'
                    className='agent-reasoning-chip'
                    disabled={disabled}
                    pressed={active}
                    onPressedChange={pressed => toggleLevel(level, pressed)}
                  >
                    {level}
                  </Toggle>
                }
              />
              <TooltipContent side='top'>
                {hint === level ? level : `${level} · ${hint}`}
              </TooltipContent>
            </Tooltip>
          )
        })}
      </div>

      {selected.length > 0 ? (
        showDefaultEffort ? (
          <div className='mt-0.5 flex flex-wrap items-center justify-between gap-2 border-t border-hairline pt-2'>
            <span className='text-[11.5px] text-muted-foreground'>{t('模型默认思考等级')}</span>
            <Select
              value={effectiveEffort || '__default__'}
              disabled={disabled}
              onValueChange={next => onChangeEffort(next === '__default__' ? '' : String(next))}
            >
              <SelectTrigger className='h-7 w-[180px] text-xs'>
                <SelectValue>{effortLabel}</SelectValue>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value='__default__'>{t('模型默认（不指定）')}</SelectItem>
                {selected.map(level => (
                  <SelectItem key={level} value={level}>
                    {t('默认：{level}', { level })}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        ) : null
      ) : (
        <p className='agent-reasoning-hint'>
          {client.id === 'kimi-code'
            ? t('未选择任何档位：不会向 Kimi Code 写入额外思考档位声明。')
            : t('未选择任何档位：客户端中该模型将不显示思考等级选项。')}
        </p>
      )}
    </div>
  )
}
