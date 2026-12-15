import * as React from 'react'
import { Alert, Badge, Button, Empty, SegmentedControl, Spinner, cn } from '@ui'
import { t } from '../i18n'
import { basenameOf, computeSourceLineDiff, filterDiffChanges, quickSyntaxCheck } from './agent-source-diff'
import type { AgentPreviewFile } from './agent-types'

export type EditableSourceEntry = AgentPreviewFile & {
  /** 用户当前在编辑器里的最新文本 */
  editedText: string
}

export function AgentSourceEditor({
  files,
  activePath,
  clientFormat,
  loading,
  error,
  disabled,
  manualDirty,
  onSelectPath,
  onChangeText,
  onResetFromForm,
  onRetry,
}: {
  files: EditableSourceEntry[]
  activePath: string
  clientFormat: string
  loading: boolean
  error: string
  disabled: boolean
  manualDirty: boolean
  onSelectPath: (path: string) => void
  onChangeText: (path: string, nextText: string) => void
  onResetFromForm: () => void
  onRetry: () => void
}) {
  const [diffMode, setDiffMode] = React.useState<'full' | 'changes'>('full')
  const gutterRef = React.useRef<HTMLDivElement>(null)

  const activeFile = files.find(item => item.path === activePath) || files[0]

  const fileStats = React.useMemo(() => {
    const map = new Map<string, { added: number; removed: number; syntaxError: string | null }>()
    for (const file of files) {
      const diff = computeSourceLineDiff(file.before, file.deleted ? '' : file.editedText)
      const syntaxError = file.deleted ? null : quickSyntaxCheck(file.path, file.editedText, clientFormat)
      map.set(file.path, { added: diff.added, removed: diff.removed, syntaxError })
    }
    return map
  }, [files, clientFormat])

  const activeDiff = React.useMemo(() => {
    if (!activeFile) return { lines: [], added: 0, removed: 0 }
    return computeSourceLineDiff(activeFile.before, activeFile.deleted ? '' : activeFile.editedText)
  }, [activeFile])

  const visibleDiffRows = React.useMemo(
    () => (diffMode === 'full' ? activeDiff.lines : filterDiffChanges(activeDiff.lines, 2)),
    [activeDiff.lines, diffMode]
  )

  const editorLineNumbers = React.useMemo(() => {
    if (!activeFile) return [1]
    const count = Math.max(1, activeFile.editedText.replace(/\r\n/g, '\n').split('\n').length)
    return Array.from({ length: count }, (_, idx) => idx + 1)
  }, [activeFile])

  if (loading) {
    return (
      <Empty className='my-auto py-12'>
        <Spinner className='size-5 text-primary' />
        <span className='mt-2 text-xs text-subtle'>{t('正在读取配置文件与改动对比…')}</span>
      </Empty>
    )
  }

  if (error && !files.length) {
    return (
      <Empty className='my-auto py-12'>
        <span className='max-w-md text-center text-xs text-destructive'>{error}</span>
        <Button variant='outline' size='sm' className='mt-3' onClick={onRetry}>{t('重试')}</Button>
      </Empty>
    )
  }

  if (!activeFile) {
    return (
      <Empty className='my-auto py-12'>
        <span className='text-xs text-subtle'>{t('当前没有可编辑的配置文件')}</span>
      </Empty>
    )
  }

  const activeError = fileStats.get(activeFile.path)?.syntaxError || null

  const handleKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== 'Tab') return
    event.preventDefault()
    const target = event.currentTarget
    const start = target.selectionStart
    const end = target.selectionEnd
    const next = `${activeFile.editedText.slice(0, start)}  ${activeFile.editedText.slice(end)}`
    onChangeText(activeFile.path, next)
    window.requestAnimationFrame(() => {
      target.selectionStart = start + 2
      target.selectionEnd = start + 2
    })
  }

  return (
    <div className='agent-source-stage'>
      <div className='agent-source-bar'>
        <div className='agent-file-tabs' role='tablist' aria-label={t('配置文件列表')}>
          {files.map(file => {
            const stat = fileStats.get(file.path)
            const selected = file.path === activeFile.path
            const hasChanges = Boolean(stat && (stat.added > 0 || stat.removed > 0))
            return (
              <button
                key={file.path}
                type='button'
                role='tab'
                aria-selected={selected}
                className={cn('agent-file-tab', selected && 'is-active', stat?.syntaxError && 'has-error')}
                title={file.path}
                onClick={() => onSelectPath(file.path)}
              >
                <span className='font-mono text-[12px]'>{basenameOf(file.path)}</span>
                {file.created ? (
                  <Badge variant='info' shape='tag' className='px-1.5 py-0 text-[10px]'>{t('新建')}</Badge>
                ) : file.deleted ? (
                  <Badge variant='destructive' shape='tag' className='px-1.5 py-0 text-[10px]'>{t('删除')}</Badge>
                ) : null}
                {stat?.syntaxError ? (
                  <Badge variant='destructive' shape='tag' className='px-1.5 py-0 text-[10px]'>{t('语法有误')}</Badge>
                ) : hasChanges ? (
                  <span className='agent-stat-inline tabular-nums'>
                    {stat!.added > 0 ? <span className='is-add'>+{stat!.added}</span> : null}
                    {stat!.removed > 0 ? <span className='is-del'>−{stat!.removed}</span> : null}
                  </span>
                ) : null}
              </button>
            )
          })}
        </div>

        <div className='ml-auto flex shrink-0 items-center gap-2'>
          {manualDirty ? (
            <Button variant='ghost' size='xs' disabled={disabled} onClick={onResetFromForm}>
              {t('还原为图形化内容')}
            </Button>
          ) : null}
          <SegmentedControl<'full' | 'changes'>
            value={diffMode}
            aria-label={t('对比显示范围')}
            options={[
              { value: 'full', label: t('完整对比') },
              { value: 'changes', label: t('仅看改动') },
            ]}
            onValueChange={setDiffMode}
          />
        </div>
      </div>

      <div className='agent-source-split'>
        <div className='agent-source-pane'>
          <div className='agent-source-pane-head'>
            <span className='font-medium text-foreground'>{t('编辑源文件')}</span>
            <code className='min-w-0 flex-1 truncate text-[11px] text-subtle' title={activeFile.path}>
              {activeFile.path}
            </code>
          </div>

          {activeFile.deleted ? (
            <div className='agent-diff-empty'>
              {t('应用当前配置后将移除此新建文件。')}
            </div>
          ) : (
            <div className='agent-editor-wrap'>
              <div ref={gutterRef} className='agent-editor-gutter' aria-hidden='true'>
                {editorLineNumbers.map(no => (
                  <div key={no} className='agent-editor-gutter-ln'>{no}</div>
                ))}
              </div>
              <textarea
                className='agent-editor-input'
                value={activeFile.editedText}
                disabled={disabled}
                spellCheck={false}
                wrap='off'
                aria-label={t('编辑 {name}', { name: basenameOf(activeFile.path) })}
                onKeyDown={handleKeyDown}
                onScroll={event => {
                  if (gutterRef.current) gutterRef.current.scrollTop = event.currentTarget.scrollTop
                }}
                onChange={event => onChangeText(activeFile.path, event.currentTarget.value)}
              />
            </div>
          )}
        </div>

        <div className='agent-source-pane'>
          <div className='agent-source-pane-head'>
            <span className='font-medium text-foreground'>{t('实时改动预览')}</span>
            <span className='ml-auto flex items-center gap-2 text-[11.5px] tabular-nums'>
              {activeDiff.added === 0 && activeDiff.removed === 0 ? (
                <span className='text-subtle'>{t('与当前文件一致，暂无改动')}</span>
              ) : (
                <>
                  <span className='agent-legend-add'>+{activeDiff.added} {t('新增')}</span>
                  <span className='agent-legend-del'>−{activeDiff.removed} {t('删除')}</span>
                </>
              )}
            </span>
          </div>

          <div className='agent-live-diff' aria-label={t('实时文件改动对比')}>
            {activeDiff.added === 0 && activeDiff.removed === 0 ? (
              <div className='agent-diff-empty'>
                {t('在左侧直接编辑源文件，或切回图形化修改配置后，这里会实时用绿色标出新增行、红色标出删除行。密钥已脱敏，未改动时会自动保留原值。')}
              </div>
            ) : (
              <pre className='agent-diff-code'>
                {visibleDiffRows.map((row, index) => {
                  if (row.kind === 'fold') {
                    return (
                      <span key={`fold-${index}`} className='agent-diff-fold'>
                        {t('⋯ 已折叠 {n} 行未改动内容 ⋯', { n: row.skipped })}
                      </span>
                    )
                  }
                  return (
                    <span
                      key={index}
                      className={cn(
                        'agent-diff-line',
                        row.kind === 'added' && 'is-added',
                        row.kind === 'removed' && 'is-removed'
                      )}
                    >
                      <span className='agent-diff-ln'>{row.newLine ?? row.oldLine ?? ''}</span>
                      <span className='agent-diff-sign' aria-hidden='true'>
                        {row.kind === 'added' ? '+' : row.kind === 'removed' ? '−' : ' '}
                      </span>
                      <span>{row.text || ' '}</span>
                    </span>
                  )
                })}
              </pre>
            )}
          </div>
        </div>
      </div>

      {activeError ? (
        <Alert variant='destructive' className='shrink-0 py-2 text-xs'>
          {activeError}
        </Alert>
      ) : null}
    </div>
  )
}
