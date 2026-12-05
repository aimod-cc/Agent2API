import * as React from 'react'
import {
  Alert, Badge, Button, Dialog, DialogBody, DialogContent, DialogFooter,
  DialogHeader, DialogTitle, Field, FieldDescription, FieldLabel, Input, Spinner,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import { readBase64 } from './plugins-shared'
import {
  formatBytes, inspectCustomSkill, updateCustomSkill, uploadCustomSkill,
  type CustomSkillInspectResult, type ToolService,
} from './tools-data'

const MAX_ZIP_BYTES = 10 * 1024 * 1024
const MAX_MD_BYTES = 1024 * 1024

type StagedFile = {
  format: 'zip' | 'markdown'
  filename: string
  size: number
  content_base64?: string
  content_text?: string
}

export type ReplacingSkillTarget = {
  id: string
  slug: string
  name: string
  description: string
  version: string
}

export function CustomSkillUploadDialog({
  replacing,
  onClose,
  onUploaded,
}: {
  replacing?: ReplacingSkillTarget | null
  onClose: () => void
  onUploaded: (service?: ToolService) => void
}) {
  const inputRef = React.useRef<HTMLInputElement | null>(null)
  const [dragging, setDragging] = React.useState(false)
  const [staged, setStaged] = React.useState<StagedFile | null>(null)
  const [inspected, setInspected] = React.useState<CustomSkillInspectResult | null>(null)
  const [inspecting, setInspecting] = React.useState(false)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')

  const [slug, setSlug] = React.useState(replacing?.slug || '')
  const [name, setName] = React.useState(replacing?.name || '')
  const [version, setVersion] = React.useState(replacing?.version || '1.0.0')
  const [description, setDescription] = React.useState(replacing?.description || '')

  const handleFile = async (file: File) => {
    setError('')
    const lower = file.name.toLowerCase()
    const isZip = lower.endsWith('.zip')
    const isMd = lower.endsWith('.md')
    if (!isZip && !isMd) {
      setError(t('仅支持上传 .zip 压缩包或 .md（SKILL.md）文件'))
      return
    }
    if (isZip && file.size > MAX_ZIP_BYTES) {
      setError(t('Skill 压缩包不能超过 10 MB'))
      return
    }
    if (isMd && file.size > MAX_MD_BYTES) {
      setError(t('SKILL.md 文件不能超过 1 MB'))
      return
    }
    setInspecting(true)
    try {
      const payload: StagedFile = isZip
        ? { format: 'zip', filename: file.name, size: file.size, content_base64: await readBase64(file) }
        : { format: 'markdown', filename: file.name, size: file.size, content_text: await file.text() }
      const result = await inspectCustomSkill({
        filename: payload.filename,
        format: payload.format,
        content_base64: payload.content_base64,
        content_text: payload.content_text,
      })
      setStaged(payload)
      setInspected(result)
      if (!replacing) {
        setSlug(result.suggested_slug || '')
        setName(result.name || result.suggested_slug || '')
        setVersion(result.version || '1.0.0')
        setDescription(result.description || '')
      } else {
        if (result.version) setVersion(result.version)
        if (!name.trim() && result.name) setName(result.name)
        if (!description.trim() && result.description) setDescription(result.description)
      }
    } catch (failure) {
      setStaged(null)
      setInspected(null)
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setInspecting(false)
    }
  }

  const onDrop = (event: React.DragEvent<HTMLDivElement>) => {
    event.preventDefault()
    setDragging(false)
    if (inspecting || busy) return
    const file = event.dataTransfer.files?.[0]
    if (file) void handleFile(file)
  }

  const submit = async () => {
    if (!staged) { setError(t('请先选择 ZIP 压缩包或 SKILL.md 文件')); return }
    const cleanSlug = slug.trim()
    if (!replacing && !cleanSlug) { setError(t('请填写目录标识')); return }
    setBusy(true); setError('')
    try {
      if (replacing) {
        const result = await updateCustomSkill(replacing.id, {
          name: name.trim() || replacing.name,
          description: description.trim(),
          version: version.trim() || replacing.version,
          replace_package: {
            format: staged.format,
            filename: staged.filename,
            content_base64: staged.content_base64,
            content_text: staged.content_text,
          },
        })
        toast(t('Skill 包已更新'), 'ok')
        onUploaded(result.service)
      } else {
        const result = await uploadCustomSkill({
          slug: cleanSlug,
          name: name.trim() || cleanSlug,
          description: description.trim(),
          version: version.trim() || '1.0.0',
          format: staged.format,
          filename: staged.filename,
          content_base64: staged.content_base64,
          content_text: staged.content_text,
        })
        toast(t('自定义 Skill 已上传'), 'ok')
        onUploaded(result.service)
      }
      onClose()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setBusy(false)
    }
  }

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy || inspecting) details.cancel(); else onClose() } }}>
    <DialogContent className='max-w-xl'>
      <DialogHeader>
        <DialogTitle>{replacing ? t('重新上传 Skill 包') : t('上传自定义 Skill')}</DialogTitle>
      </DialogHeader>
      <DialogBody className='flex max-h-[70vh] flex-col gap-3 overflow-y-auto'>
        <input
          ref={inputRef}
          type='file'
          accept='.zip,.md,text/markdown,application/zip'
          className='hidden'
          onChange={event => {
            const file = event.currentTarget.files?.[0]
            event.currentTarget.value = ''
            if (file) void handleFile(file)
          }}
        />
        <div
          onDragOver={event => { event.preventDefault(); if (!inspecting && !busy) setDragging(true) }}
          onDragLeave={() => setDragging(false)}
          onDrop={onDrop}
          onClick={() => { if (!inspecting && !busy) inputRef.current?.click() }}
          className={`flex cursor-pointer flex-col items-center justify-center gap-1.5 rounded-md border border-dashed px-4 py-6 text-center transition-colors ${
            dragging ? 'border-primary bg-primary/5' : 'border-border hover:border-primary/60 hover:bg-surface-2/60'
          }`}
        >
          {inspecting ? <div className='flex items-center gap-2 text-sm text-subtle'><Spinner />{t('正在解析 Skill 文件…')}</div> : <>
            <div className='text-sm font-medium'>
              {staged ? staged.filename : t('点击选择或拖拽 ZIP 压缩包 / SKILL.md 到此处')}
            </div>
            <div className='text-xs text-subtle'>
              {staged
                ? t('{kind} · {size} · 点击可重新选择', {
                  kind: staged.format === 'zip' ? t('ZIP 压缩包') : 'SKILL.md',
                  size: formatBytes(staged.size),
                })
                : t('ZIP 包内需包含 SKILL.md（≤ 10 MB）；单文件 .md ≤ 1 MB')}
            </div>
          </>}
        </div>

        {inspected && <>
          <div className='rounded-md border border-border bg-surface-2/40 p-3'>
            <div className='flex flex-wrap items-center gap-2 text-xs'>
              <Badge variant='brand'>{inspected.format === 'zip' ? 'ZIP' : 'Markdown'}</Badge>
              <span className='text-subtle'>{t('共 {count} 个文件，{size}', { count: inspected.files.length, size: formatBytes(inspected.total_bytes) })}</span>
            </div>
            <div className='mt-2 flex max-h-24 flex-wrap gap-1.5 overflow-auto'>
              {inspected.files.slice(0, 30).map(file => (
                <code key={file} className='rounded-sm bg-surface-2 px-1.5 py-0.5 text-[11px]'>{file}</code>
              ))}
              {inspected.files.length > 30 && <span className='text-[11px] text-subtle'>+{inspected.files.length - 30}</span>}
            </div>
          </div>

          {!inspected.has_frontmatter && (
            <Alert variant='warning'>
              {inspected.format === 'markdown'
                ? t('该 Markdown 未包含标准头部元信息，上传时将按下方名称与简介自动补齐，以便各客户端识别。')
                : t('压缩包里的 SKILL.md 缺少标准头部元信息（name / description），部分客户端可能无法识别。')}
            </Alert>
          )}

          <div className='grid grid-cols-1 gap-3 sm:grid-cols-2'>
            <Field>
              <FieldLabel>{t('目录标识')}</FieldLabel>
              <Input
                value={slug}
                disabled={Boolean(replacing)}
                placeholder='my-skill'
                onChange={event => setSlug(event.currentTarget.value)}
              />
              <FieldDescription>{replacing ? t('目录标识不可修改') : t('安装到客户端 skills 目录的文件夹名')}</FieldDescription>
            </Field>
            <Field>
              <FieldLabel>{t('版本号')}</FieldLabel>
              <Input value={version} placeholder='1.0.0' onChange={event => setVersion(event.currentTarget.value)} />
            </Field>
          </div>

          <Field>
            <FieldLabel>{t('显示名称')}</FieldLabel>
            <Input value={name} placeholder={t('展示在列表中的名称')} onChange={event => setName(event.currentTarget.value)} />
          </Field>

          <Field>
            <FieldLabel>{t('简介')}</FieldLabel>
            <Input value={description} placeholder={t('简要说明此 Skill 的用途')} onChange={event => setDescription(event.currentTarget.value)} />
          </Field>
        </>}

        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={busy || inspecting} onClick={onClose}>{t('取消')}</Button>
        <Button disabled={busy || inspecting || !staged} onClick={() => void submit()}>
          {busy ? <Spinner /> : null}{replacing ? t('更新包') : t('确认上传')}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
}
