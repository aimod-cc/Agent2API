import * as React from 'react'
import { t } from '../../i18n'
import { ProcessSignalIcon, type SignalIconKind } from './request-signal-icons'

export type RequestSummary = {
  total: number
  completed: number
  ok: number
  failed: number
  running: number
  stream: number
  nonStream: number
  retried: number
  sensitive: number
  privacy: number
  costUsd: number | null
}

function FacetButton({
  label,
  count,
  active,
  icon,
  toneClass = '',
  title,
  onClick,
}: {
  label: string
  count: number
  active: boolean
  icon?: SignalIconKind
  toneClass?: string
  title?: string
  onClick: () => void
}) {
  const classes = ['req-facet-btn']
  if (toneClass) classes.push(toneClass)
  if (active) classes.push('is-active')
  if (count === 0 && !active) classes.push('is-zero')
  return (
    <button
      type='button'
      className={classes.join(' ')}
      aria-pressed={active}
      title={title}
      onClick={onClick}
    >
      {icon ? <ProcessSignalIcon kind={icon} size={11} className='req-facet-ico' /> : null}
      <span>{label}</span>
      <span className='req-facet-cnt'>{count.toLocaleString('zh-CN')}</span>
    </button>
  )
}

export function RequestQuickFacets({
  summary,
  status,
  stream,
  event,
  runningOnly,
  onToggleFailed,
  onToggleNonStream,
  onToggleEvent,
}: {
  summary: RequestSummary
  status: string
  stream: string
  event: string
  runningOnly: boolean
  onToggleFailed: () => void
  onToggleNonStream: () => void
  onToggleEvent: (kind: 'retry' | 'sensitive' | 'privacy') => void
}) {
  return (
    <div className='req-facet-strip' role='group' aria-label={t('快速筛选')}>
      <FacetButton
        label={t('失败')}
        count={summary.failed}
        active={!runningOnly && status === 'error'}
        toneClass='is-danger'
        onClick={onToggleFailed}
      />
      <FacetButton
        label={t('非流式')}
        count={summary.nonStream}
        active={stream === 'non_stream'}
        onClick={onToggleNonStream}
      />
      <FacetButton
        label={t('重试')}
        icon='retry'
        count={summary.retried}
        active={event === 'retry'}
        onClick={() => onToggleEvent('retry')}
      />
      <FacetButton
        label={t('替换')}
        icon='sensitive'
        count={summary.sensitive}
        active={event === 'sensitive'}
        onClick={() => onToggleEvent('sensitive')}
      />
      <FacetButton
        label={t('脱敏/拦截')}
        icon='privacy_mask'
        count={summary.privacy}
        active={event === 'privacy'}
        toneClass='is-danger'
        onClick={() => onToggleEvent('privacy')}
      />
    </div>
  )
}
