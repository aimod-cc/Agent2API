import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
  SegmentedControl,
  Spinner,
  cn,
} from '@ui'
import { t } from '../i18n'
import { applyCodexContext, previewCodexContext, type CodexContextPayload } from './agent-state'
import type { AgentClient, AgentPreview, AgentPreviewFile } from './agent-types'

type ContextMode = 'per-model' | 'global'
type DialogStep = 'edit' | 'confirm'

const CONTEXT_PRESETS = [
  { label: '128K', value: 128000 },
  { label: '200K', value: 200000 },
  { label: '272K', value: 272000 },
  { label: '400K', value: 400000 },
  { label: '1M', value: 1000000 },
]

const COMPACT_PRESETS = [
  { label: '100K', value: 100000 },
  { label: '180K', value: 180000 },
  { label: '220K', value: 220000 },
  { label: '340K', value: 340000 },
]

function formatNum(value: number | null | undefined): string {
  return typeof value === 'number' && value > 0 ? value.toLocaleString('en-US') : t('未设置')
}

function parsePositiveInt(raw: string): number | null {
  const cleaned = raw.replace(/[,\s_]/g, '').trim()
  if (!cleaned) return null
  if (!/^\d+$/.test(cleaned)) return Number.NaN
  const num = Number(cleaned)
  return Number.isSafeInteger(num) && num > 0 ? num : Number.NaN
}

function compactDiffLines(file: AgentPreviewFile) {
  const lines = file.diff || []
  const changedIndices: number[] = []
  lines.forEach((line, idx) => {
    if (line.kind !== 'same') changedIndices.push(idx)
  })
  if (!changedIndices.length) return lines.slice(0, 12)
  const keep = new Set<number>()
  for (const idx of changedIndices) {
    for (let i = Math.max(0, idx - 2); i <= Math.min(lines.length - 1, idx + 2); i += 1) {
      keep.add(i)
    }
  }
  const result: Array<{ kind: 'same' | 'added' | 'removed' | 'ellipsis'; text: string }> = []
  let prev = -1
  for (const idx of Array.from(keep).sort((a, b) => a - b)) {
    if (prev !== -1 && idx > prev + 1) {
      result.push({ kind: 'ellipsis', text: '…' })
    }
    const line = lines[idx]
    result.push({ kind: line.kind, text: line.text })
    prev = idx
  }
  return result
}

export function CodexContextDialog({
  client,
  initialAction,
  onClose,
}: {
  client: AgentClient
  initialAction: 'edit' | 'remove'
  onClose: () => void
}) {
  const current = client.codexContext
  const hasSavedOverride = Boolean(current?.hasOverride)
  const initialCtx = current?.modelContextWindow ?? null
  const initialCompact = current?.modelAutoCompactTokenLimit ?? null

  const [step, setStep] = React.useState<DialogStep>(initialAction === 'remove' ? 'confirm' : 'edit')
  const [mode, setMode] = React.useState<ContextMode>(hasSavedOverride ? 'global' : 'per-model')
  const [contextInput, setContextInput] = React.useState<string>(initialCtx !== null ? String(initialCtx) : '')
  const [compactInput, setCompactInput] = React.useState<string>(initialCompact !== null ? String(initialCompact) : '')

  const [pendingPayload, setPendingPayload] = React.useState<CodexContextPayload | null>(
    initialAction === 'remove' ? { modelContextWindow: null, modelAutoCompactTokenLimit: null } : null,
  )
  const [preview, setPreview] = React.useState<AgentPreview | null>(null)
  const [loadingPreview, setLoadingPreview] = React.useState(false)
  const [saving, setSaving] = React.useState(false)
  const [error, setError] = React.useState('')

  const activeConfig = React.useMemo(() => {
    return client.configurations.find(c => c.status === 'active')
      || client.configurations.find(c => c.models.length > 0)
      || client.configurations[0]
      || null
  }, [client.configurations])

  const parsedContext = parsePositiveInt(contextInput)
  const parsedCompact = parsePositiveInt(compactInput)

  const validationError = React.useMemo(() => {
    if (mode === 'per-model') return ''
    if (Number.isNaN(parsedContext)) return t('全局上下文窗口必须是正整数，或留空表示不覆盖。')
    if (Number.isNaN(parsedCompact)) return t('全局自动压缩上限必须是正整数，或留空表示不覆盖。')
    if (parsedContext !== null && parsedCompact !== null && parsedCompact >= parsedContext) {
      return t('自动压缩上限应小于上下文窗口，否则会来不及触发自动压缩。')
    }
    return ''
  }, [mode, parsedContext, parsedCompact])

  const draftPayload: CodexContextPayload = React.useMemo(() => {
    if (mode === 'per-model') {
      return { modelContextWindow: null, modelAutoCompactTokenLimit: null }
    }
    return {
      modelContextWindow: Number.isNaN(parsedContext) ? null : parsedContext,
      modelAutoCompactTokenLimit: Number.isNaN(parsedCompact) ? null : parsedCompact,
    }
  }, [mode, parsedContext, parsedCompact])

  const isDirty = React.useMemo(() => {
    if (draftPayload.modelContextWindow === null && draftPayload.modelAutoCompactTokenLimit === null) {
      return hasSavedOverride
    }
    return draftPayload.modelContextWindow !== initialCtx
      || draftPayload.modelAutoCompactTokenLimit !== initialCompact
  }, [draftPayload, hasSavedOverride, initialCtx, initialCompact])

  const loadPreviewFor = React.useCallback(async (payload: CodexContextPayload) => {
    setError('')
    setLoadingPreview(true)
    setPendingPayload(payload)
    setStep('confirm')
    try {
      const next = await previewCodexContext(client, payload)
      setPreview(next)
    } catch (err) {
      setPreview(null)
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setLoadingPreview(false)
    }
  }, [client])

  React.useEffect(() => {
    if (initialAction === 'remove') {
      void loadPreviewFor({ modelContextWindow: null, modelAutoCompactTokenLimit: null })
    }
  }, [initialAction, loadPreviewFor])

  const handleConfirmApply = async () => {
    if (!pendingPayload || !preview) return
    setError('')
    setSaving(true)
    try {
      await applyCodexContext(client, pendingPayload, preview)
      onClose()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSaving(false)
    }
  }

  const scopeLabel = current?.profile
    ? `${client.resolvedPath || 'config.toml'} [profiles.${current.profile}]`
    : (client.resolvedPath || '~/.codex/config.toml')

  const isRemoving = pendingPayload
    ? pendingPayload.modelContextWindow === null && pendingPayload.modelAutoCompactTokenLimit === null
    : mode === 'per-model'

  return (
    <Dialog open onOpenChange={open => { if (!open && !saving) onClose() }}>
      <DialogContent className='agent-codex-ctx-dialog' showCloseButton={!saving}>
        <DialogHeader>
          <div className='flex flex-wrap items-center gap-2 pr-6'>
            <DialogTitle>
              {step === 'confirm'
                ? (isRemoving ? t('确认移除 Codex 全局覆盖') : t('确认保存 Codex 全局设置'))
                : t('全局上下文与自动压缩 · Codex')}
            </DialogTitle>
            {step === 'edit' ? (
              <Badge variant={hasSavedOverride ? 'warning' : 'success'} shape='tag'>
                {hasSavedOverride ? t('当前：全局覆盖中') : t('当前：按模型分别生效')}
              </Badge>
            ) : null}
          </div>
        </DialogHeader>

        <DialogBody className='flex flex-col gap-3.5'>
          {step === 'edit' ? (
            <>
              <div className='flex flex-wrap items-center justify-between gap-2'>
                <p className='m-0 text-xs leading-relaxed text-subtle'>
                  {t('作用于整个 Codex（{scope}），优先级高于多模型目录。', { scope: scopeLabel })}
                </p>
                <SegmentedControl<ContextMode>
                  value={mode}
                  aria-label={t('上下文生效方式')}
                  onValueChange={next => {
                    setMode(next)
                    setError('')
                  }}
                  options={[
                    { value: 'per-model', label: t('按模型分别生效（推荐）') },
                    { value: 'global', label: t('全局统一上限') },
                  ]}
                />
              </div>

              {mode === 'per-model' ? (
                <>
                  <p className='m-0 text-xs leading-relaxed text-muted'>
                    {t('不写入全局 model_context_window 与 model_auto_compact_token_limit，切换模型时自动按多模型目录中各模型的真实上下文窗口与压缩阈值生效。')}
                  </p>
                  {activeConfig && activeConfig.models.length > 0 ? (
                    <div className='agent-codex-ctx-table'>
                      <div className='agent-codex-ctx-row is-head'>
                        <span>{t('当前配置已选模型')}</span>
                        <span>{t('上下文窗口')}</span>
                        <span>{t('自动压缩阈值')}</span>
                      </div>
                      {activeConfig.models.map(model => (
                        <div key={model.id} className='agent-codex-ctx-row'>
                          <span className='agent-codex-ctx-mono truncate font-medium'>{model.name || model.id}</span>
                          <span className='agent-codex-ctx-mono'>
                            {model.contextWindow ? `${model.contextWindow.toLocaleString('en-US')} tokens` : t('按目录默认')}
                          </span>
                          <span className='agent-codex-ctx-mono text-subtle'>{t('按模型目录自动')}</span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div className='rounded-md border border-dashed border-border px-3 py-4 text-center text-xs text-subtle'>
                      {t('当前尚未选择多模型目录条目，移除全局覆盖后将使用 Codex 各模型内置默认值。')}
                    </div>
                  )}
                </>
              ) : (
                <>
                  <div className='agent-codex-ctx-grid'>
                    <Field className='gap-1.5'>
                      <FieldLabel className='text-xs'>
                        {t('全局上下文窗口')} <span className='agent-codex-ctx-mono text-subtle'>(model_context_window)</span>
                      </FieldLabel>
                      <Input
                        value={contextInput}
                        autoComplete='off'
                        placeholder={t('留空表示不覆盖，如 272000')}
                        onChange={e => setContextInput(e.currentTarget.value)}
                      />
                      <div className='agent-codex-ctx-presets'>
                        {CONTEXT_PRESETS.map(p => (
                          <button
                            key={p.label}
                            type='button'
                            className={cn('agent-codex-ctx-preset', parsedContext === p.value && 'is-active')}
                            onClick={() => setContextInput(String(p.value))}
                          >
                            {p.label}
                          </button>
                        ))}
                        <button
                          type='button'
                          className={cn('agent-codex-ctx-preset', !contextInput.trim() && 'is-active')}
                          onClick={() => setContextInput('')}
                        >
                          {t('不限制')}
                        </button>
                      </div>
                    </Field>

                    <Field className='gap-1.5'>
                      <FieldLabel className='text-xs'>
                        {t('全局自动压缩上限')} <span className='agent-codex-ctx-mono text-subtle'>(model_auto_compact_token_limit)</span>
                      </FieldLabel>
                      <Input
                        value={compactInput}
                        autoComplete='off'
                        placeholder={t('留空表示不覆盖，如 220000')}
                        onChange={e => setCompactInput(e.currentTarget.value)}
                      />
                      <div className='agent-codex-ctx-presets'>
                        {COMPACT_PRESETS.map(p => (
                          <button
                            key={p.label}
                            type='button'
                            className={cn('agent-codex-ctx-preset', parsedCompact === p.value && 'is-active')}
                            onClick={() => setCompactInput(String(p.value))}
                          >
                            {p.label}
                          </button>
                        ))}
                        <button
                          type='button'
                          className={cn('agent-codex-ctx-preset', !compactInput.trim() && 'is-active')}
                          onClick={() => setCompactInput('')}
                        >
                          {t('不限制')}
                        </button>
                      </div>
                    </Field>
                  </div>

                  {validationError ? (
                    <Alert variant='warning' className='py-2 text-xs'>{validationError}</Alert>
                  ) : (
                    <p className='m-0 text-xs text-subtle'>
                      {t('提示：全局上限会对所有模型生效并覆盖多模型目录；如果在多个不同窗口大小的模型间切换，推荐切回「按模型分别生效」。')}
                    </p>
                  )}
                </>
              )}

              {error ? <Alert variant='destructive' className='py-2 text-xs'>{error}</Alert> : null}
            </>
          ) : (
            <>
              <p className='m-0 text-xs leading-relaxed text-muted'>
                {isRemoving
                  ? t('将从 Codex 配置文件中移除全局上下文与压缩上限，改由多模型目录按模型分别生效；写入前自动备份。')
                  : t('将把以下全局上下文设置写入 Codex 配置文件，保留其它条目与认证信息；写入前自动备份。')}
              </p>

              {loadingPreview ? (
                <div className='flex items-center justify-center gap-2 py-8 text-xs text-subtle'>
                  <Spinner className='size-4' />
                  <span>{t('正在生成配置文件变更预览…')}</span>
                </div>
              ) : error ? (
                <Alert variant='destructive' className='py-2 text-xs'>{error}</Alert>
              ) : preview ? (
                <div className='agent-codex-ctx-diff'>
                  <div className='agent-codex-ctx-diff-head'>
                    <span className='truncate'>{preview.files[0]?.path || scopeLabel}</span>
                    <span className='shrink-0'>{t('仅修改全局上下文相关键')}</span>
                  </div>
                  <div className='agent-codex-ctx-diff-body'>
                    {preview.files[0] && preview.files[0].changed ? (
                      compactDiffLines(preview.files[0]).map((line, idx) => (
                        <div
                          key={idx}
                          className={cn(
                            'agent-codex-ctx-diff-line',
                            line.kind === 'removed' && 'is-del',
                            line.kind === 'added' && 'is-add',
                            (line.kind === 'same' || line.kind === 'ellipsis') && 'is-ctx',
                          )}
                        >
                          {line.kind === 'removed' ? `- ${line.text}` : line.kind === 'added' ? `+ ${line.text}` : `  ${line.text}`}
                        </div>
                      ))
                    ) : (
                      <div className='px-3 py-4 text-center text-xs text-subtle'>
                        {t('目标配置已与当前文件一致，无需修改。')}
                      </div>
                    )}
                  </div>
                </div>
              ) : null}
            </>
          )}
        </DialogBody>

        <DialogFooter className='flex flex-wrap items-center justify-between gap-2'>
          {step === 'edit' ? (
            <>
              <span className='text-xs text-subtle'>
                {hasSavedOverride
                  ? t('当前生效：窗口 {w} · 压缩 {c}', { w: formatNum(initialCtx), c: formatNum(initialCompact) })
                  : t('当前未设置全局覆盖')}
              </span>
              <div className='flex items-center gap-2'>
                <Button variant='outline' size='sm' onClick={onClose}>{t('取消')}</Button>
                <Button
                  variant='default'
                  size='sm'
                  disabled={Boolean(validationError) || !isDirty || loadingPreview}
                  onClick={() => void loadPreviewFor(draftPayload)}
                >
                  {mode === 'per-model' ? t('移除全局覆盖并预览') : t('预览并应用')}
                </Button>
              </div>
            </>
          ) : (
            <>
              <Button
                variant='ghost'
                size='sm'
                disabled={saving}
                onClick={() => {
                  setStep('edit')
                  setError('')
                }}
              >
                {t('返回调整设置')}
              </Button>
              <div className='flex items-center gap-2'>
                <Button variant='outline' size='sm' disabled={saving} onClick={onClose}>
                  {t('取消')}
                </Button>
                <Button
                  variant='default'
                  size='sm'
                  disabled={saving || loadingPreview || !preview || !preview.hasChanges}
                  onClick={() => void handleConfirmApply()}
                >
                  {saving ? t('正在应用…') : (isRemoving ? t('确认移除并生效') : t('确认保存并生效'))}
                </Button>
              </div>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
