import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { t } from '../core/i18n'
import { readFileAsDataUrl } from '../../../ui-shared/file-read'
import {
  analyzeCredentialText,
  formatFileSize,
  inspectSoftwareExport,
  MAX_SELECTED_FILES,
  NATIVE_TEXT_LIMIT,
  SOFTWARE_EXPORT_LIMIT,
  summarizeUploadedTextDetail,
  type CredentialUploadItem,
} from '../../../ui-shared/plugin-credential-analysis'

export type MobileCredentialSpec = {
  field: string
  accept: string
  maxBytes: number
  binary: boolean
  declared: boolean
}

function fileSignature(file: File): string {
  return `${file.name}:${file.size}:${file.lastModified}`
}

async function readMobileCredentialFile(
  file: File,
  spec: MobileCredentialSpec,
  id: string,
): Promise<CredentialUploadItem> {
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

export function MobileCredentialField({
  label,
  placeholder,
  spec,
  secret = true,
  multiple = true,
  resetKey,
  value,
  uploads,
  disabled,
  onChange,
  onUploads,
}: {
  label: string
  placeholder?: string
  spec: MobileCredentialSpec
  secret?: boolean
  multiple?: boolean
  resetKey?: string
  value: string
  uploads?: CredentialUploadItem[]
  disabled?: boolean
  onChange(value: string): void
  onUploads?(items: CredentialUploadItem[]): void
}) {
  const inputId = useId()
  const fileRef = useRef<HTMLInputElement>(null)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const [localUploads, setLocalUploads] = useState<CredentialUploadItem[]>([])
  const [revealed, setRevealed] = useState(false)
  const [reading, setReading] = useState(false)
  const [error, setError] = useState('')
  const generation = useRef(0)

  const managed = Boolean(multiple && onUploads)
  const activeUploads = managed ? (uploads || []) : localUploads
  const setActiveUploads = useCallback((next: CredentialUploadItem[]) => {
    if (managed) onUploads?.(next)
    else setLocalUploads(next)
  }, [managed, onUploads])

  useEffect(() => {
    setRevealed(false)
    setLocalUploads([])
    setError('')
  }, [resetKey])

  useEffect(() => {
    if (!managed && localUploads.length === 1 && localUploads[0].text !== value) {
      setLocalUploads([])
    }
  }, [managed, localUploads, value])

  const applyUploads = useCallback((next: CredentialUploadItem[]) => {
    setActiveUploads(next)
    if (next.length === 1 && next[0].text !== undefined) onChange(next[0].text)
    else onChange('')
  }, [onChange, setActiveUploads])

  const selectFiles = async (files: File[]) => {
    if (!files.length || disabled) return
    const token = ++generation.current
    setError('')
    setReading(true)
    const existing = multiple ? [...activeUploads] : []
    const existingIds = new Set(existing.map(item => item.id))
    const picked = multiple ? files : files.slice(0, 1)
    const added: CredentialUploadItem[] = []
    const failures: string[] = []
    let limitHit = false
    try {
      for (const file of picked) {
        if (token !== generation.current) return
        const sig = fileSignature(file)
        if (existingIds.has(sig)) continue
        if (existing.length + added.length >= MAX_SELECTED_FILES) {
          limitHit = true
          break
        }
        try {
          const item = await readMobileCredentialFile(file, spec, sig)
          if (token !== generation.current) return
          existingIds.add(sig)
          added.push(item)
        } catch (cause) {
          const reason = cause instanceof Error ? cause.message : t('文件读取失败')
          failures.push(picked.length > 1 ? t('{name}：{reason}', { name: file.name, reason }) : reason)
        }
      }
      if (token !== generation.current) return
      if (added.length) applyUploads(multiple ? [...existing, ...added] : added.slice(0, 1))
      if (limitHit) {
        failures.push(t('单次最多选择 {n} 个文件，超出部分已忽略', { n: MAX_SELECTED_FILES }))
      }
      if (failures.length) {
        setError(failures.slice(0, 3).join('\n'))
      }
    } finally {
      if (token === generation.current) setReading(false)
    }
  }

  const hasFiles = activeUploads.length > 0
  const analysis = useMemo(() => analyzeCredentialText(value), [value])
  const hasSealed = activeUploads.some(item => item.sealedKind === 'zcode-switch')
  const totalAccounts = activeUploads.reduce((sum, item) => sum + Math.max(1, item.accountCount ?? 1), 0)
  const busy = Boolean(disabled || reading)

  const handleEditOrPaste = () => {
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

  return (
    <div className='fc-cred-field'>
      <div className='fc-cred-head'>
        <label htmlFor={inputId} className='fc-cred-label'>{label}</label>
        <div className='fc-cred-head-actions'>
          {!hasFiles && secret ? (
            <button
              type='button'
              className='fc-cred-link'
              disabled={busy}
              onClick={() => setRevealed(prev => !prev)}
            >
              {revealed ? t('隐藏内容') : t('显示内容')}
            </button>
          ) : null}
          {hasFiles || value.trim() ? (
            <button
              type='button'
              className='fc-cred-link'
              disabled={busy}
              onClick={() => {
                setError('')
                applyUploads([])
              }}
            >
              {t('清空')}
            </button>
          ) : null}
        </div>
      </div>

      <input
        ref={fileRef}
        type='file'
        multiple={multiple}
        accept={spec.accept}
        tabIndex={-1}
        aria-hidden='true'
        className='fc-sr-only'
        disabled={busy}
        onChange={event => {
          const picked = Array.from(event.currentTarget.files || [])
          event.currentTarget.value = ''
          if (picked.length) void selectFiles(picked)
        }}
      />

      <div className={`fc-cred-box${!hasFiles && analysis.state === 'warn' ? ' is-invalid' : ''}`}>
        {hasFiles ? (
          <div className='fc-cred-files'>
            {activeUploads.map(item => (
              <div key={item.id} className='fc-cred-file-row'>
                <div className='fc-cred-file-info'>
                  <div className='fc-cred-file-title'>
                    <span className='fc-cred-file-name'>{item.name}</span>
                    {item.sealedKind === 'zcode-switch' ? (
                      <span className='fc-cred-badge'>
                        {t('加密导出包')}
                      </span>
                    ) : item.exportKind === 'multi' ? (
                      <span className='fc-cred-badge'>
                        {t('含 {count} 个账号', { count: item.accountCount ?? 0 })}
                      </span>
                    ) : null}
                  </div>
                  <div className='fc-cred-file-meta'>
                    {formatFileSize(item.size)}{item.detail ? ` · ${item.detail}` : ''}
                  </div>
                </div>
                <button
                  type='button'
                  className='fc-cred-remove'
                  disabled={busy}
                  aria-label={t('移除文件 {name}', { name: item.name })}
                  onClick={() => {
                    setError('')
                    applyUploads(activeUploads.filter(entry => entry.id !== item.id))
                  }}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
        ) : (
          <textarea
            ref={textareaRef}
            id={inputId}
            rows={4}
            className={`fc-cred-textarea${secret && !revealed ? ' is-concealed' : ''}`}
            disabled={busy}
            autoComplete='off'
            autoCapitalize='none'
            spellCheck={false}
            placeholder={placeholder || t('请输入 {label}', { label })}
            value={value}
            onChange={event => {
              setError('')
              onChange(event.currentTarget.value)
            }}
          />
        )}

        <div className='fc-cred-bar'>
          <div
            className={`fc-cred-status${
              hasFiles || analysis.state === 'ok'
                ? ' is-ok'
                : analysis.state === 'warn'
                  ? ' is-warn'
                  : ''
            }`}
          >
            {reading
              ? t('正在读取文件…')
              : hasFiles
                ? (!hasSealed && totalAccounts > 1
                    ? t('已选 {count} 个文件 · 共 {accounts} 个账号', { count: activeUploads.length, accounts: totalAccounts })
                    : t('已选 {count} 个文件', { count: activeUploads.length }))
                : analysis.state === 'ok' || analysis.state === 'warn' || analysis.state === 'plain'
                  ? analysis.summary
                  : t('支持粘贴内容或上传凭据文件')}
          </div>
          <div className='fc-cred-bar-actions'>
            {hasFiles ? (
              <button
                type='button'
                className='fc-cred-bar-btn is-ghost'
                disabled={busy}
                onClick={handleEditOrPaste}
              >
                {activeUploads.length === 1 && activeUploads[0].text !== undefined
                  ? t('查看 / 编辑')
                  : t('改用粘贴')}
              </button>
            ) : null}
            <button
              type='button'
              className='fc-cred-bar-btn'
              disabled={busy}
              onClick={() => fileRef.current?.click()}
            >
              {hasFiles && multiple ? t('添加文件') : t('上传文件')}
            </button>
          </div>
        </div>
      </div>

      {error ? <div className='fc-cred-error'>{error}</div> : null}
    </div>
  )
}
