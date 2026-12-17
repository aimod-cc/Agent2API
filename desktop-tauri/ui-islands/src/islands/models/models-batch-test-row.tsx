import * as React from 'react'
import { Badge, BadgeDot, Spinner, cn } from '@ui'
import type { ManageModel } from '../models-custom-source'
import { providerLabelOf } from '../models-panel-state'
import { fingerprintVerdictMeta } from '../model-fingerprint-store'
import { t } from '../../i18n'
import {
  isNonChatModel,
  type ConnItemState,
  type FpItemState,
} from './models-batch-test-helpers'

function CheckCircleIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2.3' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function AlertCircleIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2.2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='12' cy='12' r='10' />
      <path d='M12 8v4M12 16h.01' />
    </svg>
  )
}

function FingerprintIcon({ size = 14 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M12 10a2 2 0 0 0-2 2c0 1.02-.1 2.51-.26 4' />
      <path d='M14 13.12c0 2.38 0 6.38-1 8.88' />
      <path d='M17.29 21.02c.12-.6.43-2.3.5-3.02' />
      <path d='M2 12a10 10 0 0 1 18-6' />
      <path d='M2 16h.01' />
      <path d='M21.8 16c.2-2 .131-5.354 0-6' />
      <path d='M5 19.5C5.5 18 6 15 6 12a6 6 0 0 1 .34-2' />
      <path d='M8.65 22c.21-.66.45-1.32.57-2' />
      <path d='M9 6.8a6 6 0 0 1 9 5.2v2' />
    </svg>
  )
}

export function ConnectivityBatchRow({
  model,
  state,
  preflightHint,
}: {
  model: ManageModel
  state?: ConnItemState
  preflightHint?: string
}) {
  const provLabel = model.providerLabel || providerLabelOf(model.provider || '')
  const status = state?.status || 'idle'
  const detailText = state?.detail || (status === 'idle' ? preflightHint : '')

  return (
    <div className='flex flex-col gap-1 rounded-lg border border-border bg-surface px-3 py-2'>
      <div className='flex items-center justify-between gap-2'>
        <div className='flex min-w-0 items-center gap-2'>
          {status === 'running' ? (
            <Spinner className='size-3.5 flex-none text-[var(--primary)]' />
          ) : status === 'ok' ? (
            <span className='flex-none text-[var(--ok,#16a34a)]'><CheckCircleIcon /></span>
          ) : status === 'fail' ? (
            <span className='flex-none text-[var(--err,#dc2626)]'><AlertCircleIcon /></span>
          ) : (
            <BadgeDot className='flex-none bg-[var(--text-3)]' />
          )}
          <span className='truncate font-mono text-xs font-semibold'>{model.id}</span>
          <span className='flex-none text-[11px] text-subtle'>{provLabel}</span>
        </div>
        <div className='flex flex-none items-center gap-2'>
          {status === 'ok' ? (
            <Badge variant='success' shape='tag'>{state?.ttftMs ? `${state.ttftMs}ms` : t('通过')}</Badge>
          ) : status === 'fail' ? (
            <Badge variant='destructive' shape='tag'>{t('失败')}</Badge>
          ) : status === 'skipped' ? (
            <Badge variant='outline' shape='tag'>{t('已跳过')}</Badge>
          ) : status === 'running' ? (
            <Badge variant='brand' shape='tag'>{t('测试中…')}</Badge>
          ) : status === 'queued' ? (
            <Badge variant='outline' shape='tag'>{t('排队中')}</Badge>
          ) : preflightHint ? (
            <Badge variant='warning' shape='tag'>{t('不可测')}</Badge>
          ) : (
            <Badge variant='outline' shape='tag'>{t('待测试')}</Badge>
          )}
        </div>
      </div>
      {detailText ? (
        <div className={cn('pl-5 text-[11.5px]', status === 'fail' ? 'text-[var(--err,#dc2626)]' : 'text-subtle')}>
          {detailText}
        </div>
      ) : null}
    </div>
  )
}

export function FingerprintBatchRow({
  model,
  state,
  preflightHint,
  expanded,
  onToggleExpand,
}: {
  model: ManageModel
  state?: FpItemState
  preflightHint?: string
  expanded: boolean
  onToggleExpand: () => void
}) {
  const provLabel = model.providerLabel || providerLabelOf(model.provider || '')
  const status = state?.status || 'idle'
  const hasCandidates = Boolean(state?.candidates && state.candidates.length > 0)
  const subText = state?.skipReason || state?.summary || (status === 'idle' ? preflightHint : '')

  return (
    <div
      className={cn(
        'flex flex-col gap-1.5 rounded-lg border border-border bg-surface px-3 py-2',
        hasCandidates && 'cursor-pointer hover:border-[var(--primary)]',
      )}
      onClick={() => {
        if (hasCandidates) onToggleExpand()
      }}
    >
      <div className='flex items-center justify-between gap-2'>
        <div className='flex min-w-0 items-center gap-2'>
          {status === 'running' ? (
            <Spinner className='size-3.5 flex-none text-[var(--primary)]' />
          ) : (
            <FingerprintIcon size={14} />
          )}
          <span className='truncate font-mono text-xs font-semibold'>{model.id}</span>
          <span className='flex-none text-[11px] text-subtle'>{provLabel}</span>
        </div>
        <div className='flex flex-none items-center gap-2'>
          {status === 'running' ? (
            <Badge variant='brand' shape='tag'>{t('第 {r}/{t} 轮…', { r: state?.round || 1, t: state?.totalRounds || 3 })}</Badge>
          ) : status === 'skipped' ? (
            <Badge variant='outline' shape='tag'>{t('已跳过')}</Badge>
          ) : status === 'done' || status === 'fail' ? (() => {
            const meta = fingerprintVerdictMeta(state?.verdict || 'error')
            const label = (state?.verdict === 'mismatch' || state?.verdict === 'blind') && state?.topModel
              ? `${meta.label} · ${state.topModel}`
              : meta.label
            return (
              <>
                {typeof state?.probability === 'number' ? (
                  <span className='font-mono text-[11px] text-subtle'>
                    {Math.round(state.probability * 100)}%
                  </span>
                ) : null}
                <Badge variant={meta.variant} shape='tag'>{label}</Badge>
              </>
            )
          })() : status === 'queued' ? (
            <Badge variant='outline' shape='tag'>{t('排队中')}</Badge>
          ) : preflightHint ? (
            <Badge variant='warning' shape='tag'>{t('不可测')}</Badge>
          ) : isNonChatModel(model) ? (
            <Badge variant='outline' shape='tag'>{t('非对话模型')}</Badge>
          ) : (
            <Badge variant='outline' shape='tag'>{t('待检测')}</Badge>
          )}
        </div>
      </div>
      {subText ? (
        <div className='pl-5 text-[11.5px] text-subtle'>
          {subText}
          {hasCandidates ? (
            <span className='ml-2 text-[var(--primary)]'>
              {expanded ? t('收起分布 ▴') : t('查看候选分布 ▾')}
            </span>
          ) : null}
        </div>
      ) : null}
      {expanded && state?.candidates?.length ? (
        <div className='ml-5 flex flex-col gap-1.5 rounded-md border border-hairline bg-surface-2 p-2'>
          {state.candidates.map(c => (
            <div key={c.model} className='grid grid-cols-[140px_minmax(0,1fr)_40px] items-center gap-2 text-[11px]'>
              <span className='truncate font-mono'>{c.model}</span>
              <div className='h-1.5 overflow-hidden rounded-full bg-border'>
                <div className='h-full rounded-full bg-[var(--primary)]' style={{ width: `${Math.min(100, Math.max(0, c.share))}%` }} />
              </div>
              <span className='text-right font-mono text-subtle'>{c.share}%</span>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  )
}
