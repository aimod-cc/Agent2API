import * as React from 'react'
import {
  Alert,
  AlertDialog,
  AlertDialogBody,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Empty,
  Spinner,
  cn,
} from '@ui'
import { t } from '../i18n'
import { applyProfile, errorMessage, requestPreview, restoreClient } from './agent-state'
import { AgentIcon } from './agent-actions'
import type { AgentClient, AgentOperation, AgentPreview, AgentProfile } from './agent-types'

export function WritePreview({ preview, showWarnings = false }: { preview: AgentPreview; showWarnings?: boolean }) {
  const warnings = showWarnings ? (preview.confirmWarnings?.length ? preview.confirmWarnings : preview.notices || []) : []
  return (
    <div className='flex flex-col gap-3'>
      {warnings.map((warning, index) => (
        <Alert key={index} variant='warning'>{warning}</Alert>
      ))}
      <p className='m-0 text-xs text-subtle'>{t('密钥已隐藏；绿色为新增，红色为删除。')}</p>
      {preview.files.map(file => (
        <div key={file.path} className='agent-preview-file'>
          <div className='flex flex-wrap items-center gap-2 pb-2 text-xs'>
            <code className='min-w-0 flex-1 break-all'>{file.path}</code>
            <Badge variant={file.created ? 'info' : file.deleted ? 'destructive' : 'secondary'} shape='tag' className='shrink-0'>
              {file.created ? t('新建文件') : file.deleted ? t('删除文件') : file.changed ? t('有改动') : t('无改动')}
            </Badge>
          </div>
          <pre className='agent-code' aria-label={t('配置差异')}>
            {file.diff.map((line, index) => (
              <span
                key={index}
                className={cn(
                  'agent-line',
                  line.kind === 'added' && 'is-added',
                  line.kind === 'removed' && 'is-removed'
                )}
              >
                <span className='agent-line-no'>{line.newLine ?? line.oldLine ?? ''}</span>
                <span className='agent-line-sign' aria-hidden='true'>
                  {line.kind === 'added' ? '+' : line.kind === 'removed' ? '−' : ' '}
                </span>
                <span className='agent-line-text'>{line.text || ' '}</span>
              </span>
            ))}
          </pre>
        </div>
      ))}
    </div>
  )
}

/** 精简覆盖风险确认框：仅在后端检测到会覆盖已有条目时触发 */
export function RiskConfirmDialog({
  open,
  title,
  description,
  warnings,
  preview,
  confirmLabel,
  destructive = false,
  busy = false,
  error = '',
  onConfirm,
  onClose,
}: {
  open: boolean
  title: string
  description: string
  warnings: string[]
  preview: AgentPreview | null
  confirmLabel: string
  destructive?: boolean
  busy?: boolean
  error?: string
  onConfirm: () => void
  onClose: () => void
}) {
  const [showFiles, setShowFiles] = React.useState(false)

  React.useEffect(() => {
    if (!open) setShowFiles(false)
  }, [open])

  if (!open) return null

  const fileCount = preview?.files.length || 0

  return (
    <AlertDialog open onOpenChange={next => { if (!next && !busy) onClose() }}>
      <AlertDialogContent className={cn('agent-risk-dialog', showFiles && 'is-wide')}>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogBody className='flex flex-col gap-3'>
          {warnings.map((warning, index) => (
            <Alert key={index} variant='warning'>{warning}</Alert>
          ))}
          {preview && fileCount > 0 ? (
            <Collapsible open={showFiles} onOpenChange={setShowFiles}>
              <CollapsibleTrigger render={<Button variant='ghost' size='sm' className='pl-0 text-subtle' />}>
                <span className={cn('agent-chevron', showFiles && 'is-open')}><AgentIcon name='chevron' size={14} /></span>
                {showFiles ? t('收起涉及的文件') : t('查看涉及的文件（{n} 个）', { n: fileCount })}
              </CollapsibleTrigger>
              <CollapsibleContent>
                <div className='agent-risk-diff-wrap'>
                  <WritePreview preview={preview} showWarnings={false} />
                </div>
              </CollapsibleContent>
            </Collapsible>
          ) : null}
          {error ? <Alert variant='destructive'>{error}</Alert> : null}
        </AlertDialogBody>
        <AlertDialogFooter>
          <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
          <Button variant={destructive ? 'destructive' : 'default'} disabled={busy} onClick={onConfirm}>
            {busy ? <Spinner className='size-3.5' /> : null}
            {busy ? t('处理中…') : confirmLabel}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

/** 高风险操作精简确认弹窗（仅用于删除使用中配置、撤销上次应用、解除接入本网关） */
export function ApplyDialog({ client, profile, operation, onClose }: {
  client: AgentClient
  profile?: AgentProfile
  operation: AgentOperation
  mode?: 'sync'
  onClose: () => void
}) {
  const [preview, setPreview] = React.useState<AgentPreview | null>(null)
  const [error, setError] = React.useState('')
  const [loading, setLoading] = React.useState(true)
  const [saving, setSaving] = React.useState(false)
  const [showFiles, setShowFiles] = React.useState(false)
  const nativeRevision = React.useRef(client.nativeRevision)
  const revision = React.useRef(client.revision)
  const configPath = React.useRef(client.configPath)
  const unified = operation.startsWith('config-')
  const deleting = operation === 'native-delete' || operation === 'config-delete'
  const destructive = deleting || operation === 'disconnect'
  const previewClient = operation.startsWith('native-') || unified
    ? { ...client, nativeRevision: nativeRevision.current, revision: revision.current, configPath: configPath.current }
    : client

  const title = deleting
    ? t('删除使用中的配置？')
    : operation === 'disconnect'
      ? t('解除 {name} 接入本网关？', { name: client.name })
      : operation === 'restore'
        ? t('撤销 {name} 上次应用？', { name: client.name })
        : `${t('确认修改')} · ${client.name}`

  const description = deleting
    ? t('将从 {name} 中移除「{profile}」，其他配置与登录凭证不受影响，移除前会自动备份。', {
        name: client.name,
        profile: profile?.name || profile?.id || '',
      })
    : operation === 'disconnect'
      ? t('将还原首次接入本网关前的原始配置文件，你之后仍可随时重新应用。')
      : t('将使用上次自动备份还原配置文件，不会覆盖其他程序的新修改。')

  React.useEffect(() => {
    let alive = true
    setLoading(true); setPreview(null); setError('')
    void requestPreview(previewClient, profile, operation)
      .then(result => { if (alive) setPreview(result) })
      .catch(err => { if (alive) setError(errorMessage(err)) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [client.id, profile, operation])

  const apply = async () => {
    if (!preview || saving || loading) return
    setSaving(true); setError('')
    try {
      if (operation === 'restore' || operation === 'disconnect') await restoreClient(client, operation, preview)
      else if (profile) await applyProfile(previewClient, profile, operation, preview)
      else throw new Error(t('没有选中配置'))
      onClose()
    } catch (err) {
      setError(errorMessage(err))
      setSaving(false)
    }
  }

  const keyWarnings = preview
    ? [...(preview.confirmWarnings || []), ...(preview.notices || [])].filter(Boolean)
    : []
  const fileCount = preview?.files.length || 0

  return (
    <AlertDialog open onOpenChange={next => { if (!next && !saving) onClose() }}>
      <AlertDialogContent className={cn('agent-risk-dialog', showFiles && 'is-wide')}>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogBody className='flex flex-col gap-3'>
          {loading ? (
            <Empty className='py-6'>
              <Spinner className='size-4 text-primary' />
              <span className='mt-2 text-xs text-subtle'>{t('正在检查配置文件…')}</span>
            </Empty>
          ) : (
            <>
              {keyWarnings.map((warning, index) => (
                <Alert key={index} variant='warning'>{warning}</Alert>
              ))}
              {preview && fileCount > 0 ? (
                <Collapsible open={showFiles} onOpenChange={setShowFiles}>
                  <CollapsibleTrigger render={<Button variant='ghost' size='sm' className='pl-0 text-subtle' />}>
                    <span className={cn('agent-chevron', showFiles && 'is-open')}><AgentIcon name='chevron' size={14} /></span>
                    {showFiles ? t('收起涉及的文件') : t('查看涉及的文件（{n} 个）', { n: fileCount })}
                  </CollapsibleTrigger>
                  <CollapsibleContent>
                    <div className='agent-risk-diff-wrap'>
                      <WritePreview preview={preview} showWarnings={false} />
                    </div>
                  </CollapsibleContent>
                </Collapsible>
              ) : null}
            </>
          )}
          {error ? <Alert variant='destructive'>{error}</Alert> : null}
        </AlertDialogBody>
        <AlertDialogFooter>
          <Button variant='outline' disabled={saving} onClick={onClose}>{t('取消')}</Button>
          <Button
            variant={destructive ? 'destructive' : 'default'}
            disabled={!preview || loading || saving}
            onClick={() => void apply()}
          >
            {saving ? <Spinner className='size-3.5' /> : null}
            {saving
              ? t('处理中…')
              : deleting
                ? t('确认删除')
                : operation === 'disconnect'
                  ? t('确认解除')
                  : t('确认撤销')}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
