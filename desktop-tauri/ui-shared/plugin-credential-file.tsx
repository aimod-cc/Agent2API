import * as React from 'react'
import { Alert, Badge, Button, Label, Spinner, Textarea } from '@ui'
import { t } from '../ui-kit/src/i18n'
import type { CredentialFile } from '../ui-islands/src/islands/add-account-dynamic-fields'
import { readFileAsDataUrl } from './file-read'
import {
  analyzeCredentialText,
  formatFileSize,
  inspectSoftwareExport,
  MAX_SELECTED_FILES,
  NATIVE_TEXT_LIMIT,
  SOFTWARE_EXPORT_LIMIT,
  summarizeUploadedTextDetail,
  type CredentialUploadItem,
} from './plugin-credential-analysis'

export {
  analyzeCredentialText,
  credentialFilePayloadForItem,
  credentialInputMethod,
  effectiveCredentialFile,
  formatFileSize,
  inspectSoftwareExport,
  isKeyPairPemPrompt,
  multilineLoginPrompt,
  needsBundlePassword,
  summarizeUploadedTextDetail,
  totalAccountCount,
  type CredentialTextAnalysis,
  type CredentialUploadItem,
  type EffectiveCredentialFile,
  type SoftwareExportInfo,
} from './plugin-credential-analysis'

function fileSignature(file: File): string {
  return `${file.name}:${file.size}:${file.lastModified}`
}

async function readCredentialFile(file: File, spec: CredentialFile, id: string): Promise<CredentialUploadItem> {
  if (!file.size) throw new Error(t('文件为空'))
  const header = new Uint8Array(await file.slice(0, 16).arrayBuffer())
  const sqlite = String.fromCharCode(...header) === 'SQLite format 3\0'
  if (sqlite) {
    if (!spec.binary) throw new Error(t('此登录方式只接受文本凭据文件'))
    if (file.size > spec.maxBytes) {
      throw new Error(t('请选择非空且不超过 {n} MiB 的凭据文件', { n: spec.maxBytes / 1048576 }))
    }
    const data = await readFileAsDataUrl(file, t('文件读取失败'))
    return {
      id,
      name: file.name,
      size: file.size,
      base64: data.slice(data.indexOf(',') + 1),
      detail: t('SQLite 登录库'),
    }
  }
  if (file.size > SOFTWARE_EXPORT_LIMIT) {
    throw new Error(t('凭据文件不能超过 16 MiB'))
  }
  const text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer()).replace(/^\uFEFF/, '')
  if (!text.trim() || text.includes('\0')) throw new Error(t('请选择有效的文本凭据文件'))
  const exportInfo = inspectSoftwareExport(text)
  const nativeLimit = Math.min(spec.maxBytes, NATIVE_TEXT_LIMIT)
  if (file.size > nativeLimit && !exportInfo) {
    throw new Error(t('文本凭据文件不能超过 256 KiB'))
  }
  return {
    id,
    name: file.name,
    size: file.size,
    text,
    detail: summarizeUploadedTextDetail(text),
    ...(exportInfo
      ? {
          exportKind: exportInfo.kind,
          accountCount: exportInfo.accountCount,
          ...(exportInfo.sealedKind ? { sealedKind: exportInfo.sealedKind } : {}),
        }
      : {}),
  }
}

function UploadIcon({ size = 13 }: { size?: number }): React.ReactElement {
  return (
    <svg width={size} height={size} viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.9'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4' />
      <polyline points='17 8 12 3 7 8' />
      <line x1='12' y1='3' x2='12' y2='15' />
    </svg>
  )
}

function FileDocIcon(): React.ReactElement {
  return (
    <svg width='15' height='15' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.85'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z' />
      <polyline points='14 2 14 8 20 8' />
      <path d='M9 14h6M9 17.5h4' />
    </svg>
  )
}

function EyeIcon({ revealed }: { revealed: boolean }): React.ReactElement {
  return (
    <svg width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.8'
      strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12Z' />
      <circle cx='12' cy='12' r='3' />
      {revealed ? <path d='m3 3 18 18' /> : null}
    </svg>
  )
}

export function PluginCredentialFile({
  spec,
  id,
  label,
  placeholder,
  secret = true,
  resetKey,
  multiple = true,
  value,
  uploads,
  disabled,
  onChange,
  onUploads,
  onReading,
}: {
  spec: CredentialFile
  id?: string
  label?: React.ReactNode
  placeholder?: string
  secret?: boolean
  resetKey?: string
  multiple?: boolean
  value: string
  uploads?: CredentialUploadItem[]
  disabled?: boolean
  onChange(value: string): void
  onUploads?(value: CredentialUploadItem[]): void
  onReading?(value: boolean): void
}): React.ReactElement {
  const generatedId = React.useId()
  const inputId = id || generatedId
  const fileInputRef = React.useRef<HTMLInputElement>(null)
  const textareaRef = React.useRef<HTMLTextAreaElement>(null)
  const [localUploads, setLocalUploads] = React.useState<CredentialUploadItem[]>([])
  const [revealed, setRevealed] = React.useState(false)
  const [dragDepth, setDragDepth] = React.useState(0)
  const [error, setError] = React.useState('')
  const [reading, setReading] = React.useState(false)
  const generation = React.useRef(0)
  const alive = React.useRef(true)

  const managed = Boolean(multiple && onUploads)
  const activeUploads = managed ? (uploads || []) : localUploads
  const setActiveUploads = React.useCallback((next: CredentialUploadItem[]) => {
    if (managed) onUploads?.(next)
    else setLocalUploads(next)
  }, [managed, onUploads])

  const latest = React.useRef({ disabled, activeUploads, onChange, setActiveUploads, multiple })
  latest.current = { disabled, activeUploads, onChange, setActiveUploads, multiple }

  React.useEffect(() => { onReading?.(reading); return () => onReading?.(false) }, [reading, onReading])
  React.useEffect(() => { alive.current = true; return () => { alive.current = false; generation.current++ } }, [])
  React.useEffect(() => {
    setRevealed(false)
    setLocalUploads([])
    setError('')
    setDragDepth(0)
  }, [resetKey])
  React.useEffect(() => {
    if (disabled) {
      generation.current++
      setReading(false)
      setDragDepth(0)
    }
  }, [disabled])
  React.useEffect(() => {
    if (!managed && localUploads.length === 1 && localUploads[0].text !== value) {
      setLocalUploads([])
    }
  }, [managed, localUploads, value])

  function applyUploads(next: CredentialUploadItem[]): void {
    latest.current.setActiveUploads(next)
    if (next.length === 1 && next[0].text !== undefined) {
      latest.current.onChange(next[0].text)
    } else {
      latest.current.onChange('')
    }
  }

  async function selectFiles(files: File[]): Promise<void> {
    if (!files.length || latest.current.disabled) return
    const token = ++generation.current
    setError('')
    setReading(true)
    const current = () => alive.current && token === generation.current && !latest.current.disabled
    const allowMultiple = latest.current.multiple
    const existing = allowMultiple ? [...latest.current.activeUploads] : []
    const existingIds = new Set(existing.map(item => item.id))
    const pickedFiles = allowMultiple ? files : files.slice(0, 1)
    const added: CredentialUploadItem[] = []
    const failures: string[] = []
    let limitHit = false
    try {
      for (const file of pickedFiles) {
        if (!current()) return
        const sig = fileSignature(file)
        if (existingIds.has(sig)) continue
        if (existing.length + added.length >= MAX_SELECTED_FILES) {
          limitHit = true
          break
        }
        try {
          const item = await readCredentialFile(file, spec, sig)
          if (!current()) return
          existingIds.add(sig)
          added.push(item)
        } catch (cause) {
          if (!current()) return
          const reason = cause instanceof Error ? cause.message : t('文件读取失败')
          failures.push(pickedFiles.length > 1 ? t('{name}：{reason}', { name: file.name, reason }) : reason)
        }
      }
      if (!current()) return
      if (added.length) applyUploads(allowMultiple ? [...existing, ...added] : added.slice(0, 1))
      if (limitHit) {
        failures.push(t('单次最多选择 {n} 个文件，超出部分已忽略', { n: MAX_SELECTED_FILES }))
      }
      if (failures.length) {
        const preview = failures.slice(0, 3).join('\n')
        const tail = failures.length > 3 ? `\n${t('其余 {n} 个文件未添加', { n: failures.length - 3 })}` : ''
        setError(`${preview}${tail}`)
      }
    } finally {
      if (current()) setReading(false)
    }
  }

  function removeUpload(itemId: string): void {
    generation.current++
    setError('')
    applyUploads(activeUploads.filter(item => item.id !== itemId))
  }

  function clearAll(): void {
    generation.current++
    setError('')
    applyUploads([])
    requestAnimationFrame(() => textareaRef.current?.focus())
  }

  function editSingleFileInline(): void {
    generation.current++
    setError('')
    if (activeUploads.length === 1 && activeUploads[0].text !== undefined) {
      const text = activeUploads[0].text
      setActiveUploads([])
      onChange(text)
      setRevealed(true)
      requestAnimationFrame(() => textareaRef.current?.focus())
    } else {
      applyUploads([])
      requestAnimationFrame(() => textareaRef.current?.focus())
    }
  }

  const hasFiles = activeUploads.length > 0
  const analysis = React.useMemo(() => analyzeCredentialText(value), [value])
  const textBytes = React.useMemo(() => value ? new TextEncoder().encode(value).length : 0, [value])
  const pastedExport = React.useMemo(() => !hasFiles && value ? inspectSoftwareExport(value) : undefined, [hasFiles, value])
  const textLimit = pastedExport ? SOFTWARE_EXPORT_LIMIT : Math.min(spec.maxBytes, NATIVE_TEXT_LIMIT)
  const overLimit = !hasFiles && textBytes > textLimit
  const hasSealed = activeUploads.some(item => item.sealedKind === 'zcode-switch')
  const totalAccounts = activeUploads.reduce((sum, item) => sum + Math.max(1, item.accountCount ?? 1), 0)
  const isDragOver = dragDepth > 0 && !disabled && !reading
  const isInvalid = !hasFiles && (overLimit || analysis.state === 'warn')
  const busy = Boolean(disabled || reading)

  return (
    <div className='cred-field'>
      <div className='cred-label-row'>
        {label ? <Label htmlFor={inputId}>{label}</Label> : <span />}
        <div className='cred-label-actions'>
          {!hasFiles && secret ? (
            <Button
              type='button'
              variant='ghost'
              size='xs'
              className='cred-label-btn'
              disabled={busy}
              aria-controls={inputId}
              aria-pressed={revealed}
              onClick={() => setRevealed(prev => !prev)}
            >
              <EyeIcon revealed={revealed} />
              {revealed ? t('隐藏内容') : t('显示内容')}
            </Button>
          ) : null}
          {hasFiles || value.trim() ? (
            <Button
              type='button'
              variant='ghost'
              size='xs'
              className='cred-label-btn'
              disabled={busy}
              onClick={clearAll}
            >
              {t('清空')}
            </Button>
          ) : null}
        </div>
      </div>

      <input
        ref={fileInputRef}
        type='file'
        multiple={multiple}
        accept={spec.accept}
        tabIndex={-1}
        aria-hidden='true'
        className='sr-only'
        disabled={busy}
        onChange={event => {
          const picked = Array.from(event.currentTarget.files || [])
          event.currentTarget.value = ''
          if (picked.length) void selectFiles(picked)
        }}
      />

      <div
        className={`cred-box${isDragOver ? ' is-dragover' : ''}${isInvalid ? ' is-invalid' : ''}`}
        onDragEnter={event => {
          if (busy) return
          event.preventDefault()
          setDragDepth(d => d + 1)
        }}
        onDragOver={event => {
          if (busy) return
          event.preventDefault()
          event.dataTransfer.dropEffect = 'copy'
        }}
        onDragLeave={event => {
          if (busy) return
          event.preventDefault()
          setDragDepth(d => Math.max(0, d - 1))
        }}
        onDrop={event => {
          event.preventDefault()
          setDragDepth(0)
          if (busy) return
          const dropped = Array.from(event.dataTransfer.files || [])
          if (dropped.length) void selectFiles(dropped)
        }}
      >
        {hasFiles ? (
          <div className='cred-files'>
            {activeUploads.map(item => {
              const isMulti = item.exportKind === 'multi'
              const isSealed = item.sealedKind === 'zcode-switch'
              const itemDetail = item.detail || (item.base64 ? t('SQLite 登录库') : undefined)
              return (
                <div key={item.id} className='cred-file-row'>
                  <span className={`cred-file-ico${isMulti ? ' is-multi' : ''}`}>
                    <FileDocIcon />
                  </span>
                  <div className='cred-file-info'>
                    <div className='cred-file-title-row'>
                      <span className='cred-file-name' title={item.name}>{item.name}</span>
                      {isSealed ? (
                        <Badge variant='secondary' shape='tag'>
                          {t('加密导出包')}
                        </Badge>
                      ) : isMulti ? (
                        <Badge variant='success' shape='tag'>
                          {t('含 {count} 个账号', { count: item.accountCount ?? 0 })}
                        </Badge>
                      ) : null}
                    </div>
                    <span className='cred-file-meta'>
                      {formatFileSize(item.size)}{itemDetail ? ` · ${itemDetail}` : ''}
                    </span>
                  </div>
                  <Button
                    type='button'
                    variant='ghost'
                    size='icon-xs'
                    disabled={busy}
                    aria-label={t('移除文件 {name}', { name: item.name })}
                    onClick={() => removeUpload(item.id)}
                  >
                    <svg viewBox='0 0 16 16' className='size-3.5' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' aria-hidden='true'>
                      <path d='m4 4 8 8M12 4l-8 8' />
                    </svg>
                  </Button>
                </div>
              )
            })}
          </div>
        ) : (
          <div className='cred-textarea-wrap'>
            <Textarea
              ref={textareaRef}
              id={inputId}
              rows={5}
              value={value}
              disabled={busy}
              autoComplete='off'
              autoCapitalize='none'
              spellCheck={false}
              placeholder={placeholder}
              className={`cred-textarea${secret && !revealed ? ' is-concealed' : ''}`}
              onChange={event => {
                setError('')
                onChange(event.currentTarget.value)
              }}
            />
          </div>
        )}

        <div className='cred-bar'>
          {reading ? (
            <div className='cred-bar-status'>
              <Spinner />
              <span>{t('正在读取文件…')}</span>
            </div>
          ) : hasFiles ? (
            <div className='cred-bar-status is-ok'>
              <span className='cred-status-dot' />
              <span>
                {!hasSealed && totalAccounts > 1
                  ? t('已选 {count} 个文件 · 共 {accounts} 个账号', { count: activeUploads.length, accounts: totalAccounts })
                  : t('已选 {count} 个文件', { count: activeUploads.length })}
              </span>
            </div>
          ) : overLimit ? (
            <div className='cred-bar-status is-warn'>
              <span className='cred-status-dot' />
              <span>{pastedExport ? t('凭据内容不能超过 16 MiB') : t('凭据内容不能超过 256 KiB')}</span>
            </div>
          ) : analysis.state === 'ok' ? (
            <div className='cred-bar-status is-ok'>
              <span className='cred-status-dot' />
              <span>{analysis.summary}</span>
            </div>
          ) : analysis.state === 'warn' ? (
            <div className='cred-bar-status is-warn'>
              <span className='cred-status-dot' />
              <span>{analysis.summary}</span>
            </div>
          ) : analysis.state === 'plain' ? (
            <div className='cred-bar-status'>
              <span>{analysis.summary}</span>
            </div>
          ) : (
            <div className='cred-bar-status'>
              <UploadIcon size={13} />
              <span>
                {multiple
                  ? t('拖放文件到此处，或从本地上传（支持多选）')
                  : t('拖放文件到此处，或从本地上传')}
              </span>
            </div>
          )}

          <div className='cred-bar-actions'>
            {hasFiles ? (
              <>
                <Button
                  type='button'
                  variant='ghost'
                  size='xs'
                  className='cred-bar-btn'
                  disabled={busy}
                  onClick={editSingleFileInline}
                >
                  {activeUploads.length === 1 && activeUploads[0].text !== undefined
                    ? t('查看 / 编辑')
                    : t('改用粘贴')}
                </Button>
                <Button
                  type='button'
                  variant='outline'
                  size='xs'
                  className='cred-bar-btn'
                  disabled={busy}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <UploadIcon size={12.5} />
                  {multiple ? t('添加文件') : t('上传文件')}
                </Button>
              </>
            ) : (
              <Button
                type='button'
                variant='outline'
                size='xs'
                className='cred-bar-btn'
                disabled={busy}
                onClick={() => fileInputRef.current?.click()}
              >
                <UploadIcon size={12.5} />
                {t('上传文件')}
              </Button>
            )}
          </div>
        </div>

        {isDragOver ? (
          <div className='cred-drop-overlay'>
            <UploadIcon size={22} />
            <span>{t('松开以导入凭据文件')}</span>
            <span>{multiple ? t('支持单个或多个凭据文件') : t('支持本地凭据文本文件')}</span>
          </div>
        ) : null}
      </div>

      {error ? <Alert variant='destructive' className='whitespace-pre-wrap break-words'>{error}</Alert> : null}
    </div>
  )
}
