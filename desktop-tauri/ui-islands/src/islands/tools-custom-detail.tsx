import * as React from 'react'
import {
  Alert, Badge, Button, Card, CardContent, CardHeader, CardTitle, Field, FieldLabel,
  Input, Spinner, Switch, Textarea,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import { CustomMcpDialog } from './tools-custom-mcp-dialog'
import { CustomSkillUploadDialog } from './tools-custom-skill-dialog'
import { ToolDeleteDialog } from './tools-delete-dialog'
import {
  customMcpTransportLabel, fetchInstallInfo, formatBytes, patchServer, serviceDisplayDesc,
  serviceDisplayName, updateCustomSkill, type InstallInfo, type ToolInstallScope, type ToolService,
} from './tools-data'

function copyText(text: string) {
  if (navigator.clipboard?.writeText) {
    return navigator.clipboard.writeText(text).then(() => true).catch(() => false)
  }
  return Promise.resolve(false)
}

export function CustomToolDetail({
  service,
  scope = 'server',
  installedCount,
  installedClients = [],
  onBack,
  onChanged,
  onDeleted,
}: {
  service: ToolService
  scope?: ToolInstallScope
  installedCount: number
  installedClients?: string[]
  onBack: () => void
  onChanged: () => void
  onDeleted: () => void
}) {
  const [info, setInfo] = React.useState<InstallInfo | null>(null)
  const [loading, setLoading] = React.useState(true)
  const [error, setError] = React.useState('')
  const [enabled, setEnabled] = React.useState(service.enabled)
  const [toggling, setToggling] = React.useState(false)
  const [editingMcp, setEditingMcp] = React.useState(false)
  const [reuploadingSkill, setReuploadingSkill] = React.useState(false)
  const [deleting, setDeleting] = React.useState(false)
  const [reloadTick, setReloadTick] = React.useState(0)

  // Skill 内联编辑状态
  const [editingSkill, setEditingSkill] = React.useState(false)
  const [skillNameDraft, setSkillNameDraft] = React.useState('')
  const [skillVersionDraft, setSkillVersionDraft] = React.useState('')
  const [skillDescDraft, setSkillDescDraft] = React.useState('')
  const [skillMdDraft, setSkillMdDraft] = React.useState('')
  const [savingSkill, setSavingSkill] = React.useState(false)

  React.useEffect(() => { setEnabled(service.enabled) }, [service.enabled])

  React.useEffect(() => {
    let alive = true
    setLoading(true); setError('')
    fetchInstallInfo(service.id)
      .then(result => {
        if (!alive) return
        setInfo(result)
        if (result.skill) {
          setSkillNameDraft(result.skill.display_name || serviceDisplayName(service))
          setSkillVersionDraft(result.skill.version || service.version || '1.0.0')
          setSkillDescDraft(result.skill.description || serviceDisplayDesc(service))
          setSkillMdDraft(result.skill.skill_md || '')
        }
      })
      .catch(failure => { if (alive) setError(failure instanceof Error ? failure.message : String(failure)) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [service.id, service.updated_at, reloadTick])

  const toggle = async (next: boolean) => {
    setToggling(true); setError('')
    try {
      await patchServer(service.id, { protocol: service.protocol, enabled: next })
      setEnabled(next)
      toast(t('服务状态已更新'), 'ok')
      onChanged()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setToggling(false)
    }
  }

  const saveSkillEdit = async () => {
    if (!skillMdDraft.trim()) { setError(t('SKILL.md 内容不能为空')); return }
    setSavingSkill(true); setError('')
    try {
      await updateCustomSkill(service.id, {
        name: skillNameDraft.trim() || serviceDisplayName(service),
        version: skillVersionDraft.trim() || '1.0.0',
        description: skillDescDraft.trim(),
        skill_md: skillMdDraft,
      })
      toast(t('自定义 Skill 已保存'), 'ok')
      setEditingSkill(false)
      setReloadTick(n => n + 1)
      onChanged()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setSavingSkill(false)
    }
  }

  const isMcp = service.protocol === 'mcp'
  const mcp = info?.custom_mcp
  const skill = info?.skill
  const snippet = mcp?.snippet_config ? JSON.stringify(mcp.snippet_config, null, 2) : ''

  return <div className='flex flex-col gap-4'>
    <Button variant='ghost' size='sm' className='self-start' onClick={onBack}>← {t('返回列表')}</Button>

    <Card>
      <CardHeader>
        <CardTitle>{serviceDisplayName(service)}</CardTitle>
        <div className='ml-2 flex flex-wrap items-center gap-2'>
          <Badge variant={isMcp ? 'info' : 'brand'}>{isMcp ? 'MCP' : 'Skill'}</Badge>
          <Badge variant='outline'>{t('自定义')}</Badge>
          {isMcp && service.transport ? <Badge variant='outline'>{customMcpTransportLabel(service.transport)}</Badge> : null}
          {!isMcp && service.version ? <Badge variant='outline'>v{service.version}</Badge> : null}
          <Badge variant={enabled ? 'success' : 'outline'}>{enabled ? t('已启用') : t('已停用')}</Badge>
        </div>
        <div className='ml-auto flex flex-wrap items-center gap-2'>
          {isMcp
            ? <Button size='sm' variant='outline' onClick={() => setEditingMcp(true)}>{t('编辑配置')}</Button>
            : <Button size='sm' variant='outline' onClick={() => setReuploadingSkill(true)}>{t('重新上传包')}</Button>}
          <Button size='sm' variant='ghost' className='text-destructive hover:text-destructive' onClick={() => setDeleting(true)}>{t('删除')}</Button>
          <Switch checked={enabled} disabled={toggling} onCheckedChange={checked => void toggle(checked === true)} aria-label={t('启用 / 停用此服务')} />
        </div>
      </CardHeader>
      <CardContent className='flex flex-col gap-2'>
        {serviceDisplayDesc(service) ? <p className='text-xs text-subtle'>{serviceDisplayDesc(service)}</p> : null}
        <div className='flex flex-wrap items-center gap-4 text-xs text-subtle'>
          <span>{isMcp ? t('配置标识') : t('目录标识')}：<code className='rounded-sm bg-surface-2 px-1.5 py-0.5 text-fg'>{service.package_name}</code></span>
          {isMcp ? <span>{t('执行超时')}：{service.timeout_seconds > 0 ? `${service.timeout_seconds} ${t('秒')}` : t('跟随客户端默认')}</span> : null}
          {!isMcp && skill ? <span>{t('包大小')}：{formatBytes(skill.total_bytes)}</span> : null}
        </div>
        {!enabled && <Alert variant='warning'>{t('该项已停用，重新启用后才可安装或更新到客户端。')}</Alert>}
        {!isMcp && skill?.package_missing && <Alert variant='destructive'>{t('本地 Skill 包文件缺失，请点击右上角「重新上传包」恢复后再安装到客户端。')}</Alert>}
        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      </CardContent>
    </Card>

    {loading ? <div className='flex items-center gap-2 text-sm text-subtle'><Spinner />{t('正在加载详情…')}</div>
      : isMcp && mcp ? <>
        <Card>
          <CardHeader><CardTitle>{t('连接配置')}</CardTitle></CardHeader>
          <CardContent className='flex flex-col gap-3 text-sm'>
            {mcp.transport === 'stdio' ? <>
              <div>
                <div className='text-xs text-subtle'>{t('启动命令')}</div>
                <code className='mt-1 inline-block rounded-sm bg-surface-2 px-2 py-1 text-xs'>{mcp.command}</code>
              </div>
              {mcp.args.length > 0 && <div>
                <div className='text-xs text-subtle'>{t('命令参数')}</div>
                <div className='mt-1 flex flex-wrap gap-1.5'>
                  {mcp.args.map((arg, index) => <code key={`${index}:${arg}`} className='rounded-sm bg-surface-2 px-2 py-0.5 text-xs'>{arg}</code>)}
                </div>
              </div>}
              {mcp.cwd && <div>
                <div className='text-xs text-subtle'>{t('工作目录')}</div>
                <code className='mt-1 inline-block break-all rounded-sm bg-surface-2 px-2 py-1 text-xs'>{mcp.cwd}</code>
              </div>}
              {mcp.env.length > 0 && <div>
                <div className='text-xs text-subtle'>{t('环境变量（已加密保存）')}</div>
                <div className='mt-1 flex flex-col gap-1'>
                  {mcp.env.map(item => <div key={item.key} className='flex items-center gap-2 text-xs'>
                    <code className='rounded-sm bg-surface-2 px-1.5 py-0.5'>{item.key}</code>
                    <span className='text-subtle'>{item.masked_value}</span>
                  </div>)}
                </div>
              </div>}
            </> : <>
              <div>
                <div className='text-xs text-subtle'>{t('服务地址')}</div>
                <div className='mt-1 flex items-center gap-2'>
                  <code className='min-w-0 flex-1 break-all rounded-sm bg-surface-2 px-2 py-1 text-xs'>{mcp.url}</code>
                  <Button size='sm' variant='outline' onClick={() => void copyText(mcp.url).then(ok => toast(ok ? t('已复制') : t('复制失败，请手动选择后复制'), ok ? 'ok' : 'err'))}>{t('复制')}</Button>
                </div>
              </div>
              {mcp.headers.length > 0 && <div>
                <div className='text-xs text-subtle'>{t('请求头（已加密保存）')}</div>
                <div className='mt-1 flex flex-col gap-1'>
                  {mcp.headers.map(item => <div key={item.key} className='flex items-center gap-2 text-xs'>
                    <code className='rounded-sm bg-surface-2 px-1.5 py-0.5'>{item.key}</code>
                    <span className='text-subtle'>{item.masked_value}</span>
                  </div>)}
                </div>
              </div>}
            </>}
          </CardContent>
        </Card>

        {snippet && <Card>
          <CardHeader>
            <CardTitle>{t('客户端配置示例')}</CardTitle>
            <Button size='sm' variant='outline' className='ml-auto' onClick={() => void copyText(snippet).then(ok => toast(ok ? t('已复制') : t('复制失败，请手动选择后复制'), ok ? 'ok' : 'err'))}>{t('复制')}</Button>
          </CardHeader>
          <CardContent className='flex flex-col gap-2'>
            <p className='text-xs text-subtle'>{t('敏感请求头与环境变量已脱敏；在列表页点击「安装 / 更新」一键接入客户端时会自动写入完整配置。')}</p>
            <pre className='max-h-72 overflow-auto rounded-md bg-surface-2 p-3 text-[11.5px] leading-relaxed'>{snippet}</pre>
          </CardContent>
        </Card>}
      </>
      : !isMcp && skill ? <Card>
        <CardHeader>
          <CardTitle>{t('Skill 包内容')}</CardTitle>
          <div className='ml-auto flex items-center gap-2'>
            {!editingSkill && skill.skill_md ? <Button size='sm' variant='outline' onClick={() => void copyText(skill.skill_md || '').then(ok => toast(ok ? t('已复制') : t('复制失败，请手动选择后复制'), ok ? 'ok' : 'err'))}>{t('复制 SKILL.md')}</Button> : null}
            {!editingSkill ? <Button size='sm' variant='outline' onClick={() => setEditingSkill(true)}>{t('编辑内容')}</Button> : null}
          </div>
        </CardHeader>
        <CardContent className='flex flex-col gap-3'>
          {skill.files?.length ? <div>
            <div className='text-sm font-medium'>{t('包含文件')}</div>
            <div className='mt-1.5 flex flex-wrap gap-1.5'>
              {skill.files.map(file => <code key={file} className='rounded-sm bg-surface-2 px-2 py-0.5 text-xs'>{file}</code>)}
            </div>
          </div> : null}

          {editingSkill ? <div className='flex flex-col gap-3'>
            <div className='grid grid-cols-1 gap-3 sm:grid-cols-2'>
              <Field>
                <FieldLabel>{t('显示名称')}</FieldLabel>
                <Input value={skillNameDraft} onChange={event => setSkillNameDraft(event.currentTarget.value)} />
              </Field>
              <Field>
                <FieldLabel>{t('版本号')}</FieldLabel>
                <Input value={skillVersionDraft} onChange={event => setSkillVersionDraft(event.currentTarget.value)} />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t('简介')}</FieldLabel>
              <Input value={skillDescDraft} onChange={event => setSkillDescDraft(event.currentTarget.value)} />
            </Field>
            <Field>
              <FieldLabel>SKILL.md</FieldLabel>
              <Textarea
                rows={14}
                className='font-mono text-xs'
                value={skillMdDraft}
                onChange={event => setSkillMdDraft(event.currentTarget.value)}
              />
            </Field>
            <div className='flex justify-end gap-2'>
              <Button variant='outline' size='sm' disabled={savingSkill} onClick={() => setEditingSkill(false)}>{t('取消')}</Button>
              <Button size='sm' disabled={savingSkill} onClick={() => void saveSkillEdit()}>
                {savingSkill ? <Spinner /> : null}{t('保存修改')}
              </Button>
            </div>
          </div> : skill.skill_md ? (
            <pre className='max-h-[420px] overflow-auto rounded-md bg-surface-2 p-3 text-[11.5px] leading-relaxed'>{skill.skill_md}</pre>
          ) : null}
        </CardContent>
      </Card> : null}

    {editingMcp && <CustomMcpDialog
      editingId={service.id}
      scope={scope}
      onClose={() => setEditingMcp(false)}
      onSaved={() => { setReloadTick(n => n + 1); onChanged() }}
    />}

    {reuploadingSkill && <CustomSkillUploadDialog
      replacing={{
        id: service.id,
        slug: service.package_name,
        name: serviceDisplayName(service),
        description: serviceDisplayDesc(service),
        version: service.version || '1.0.0',
      }}
      onClose={() => setReuploadingSkill(false)}
      onUploaded={() => { setReloadTick(n => n + 1); onChanged() }}
    />}

    {deleting && <ToolDeleteDialog
      service={service}
      scope={scope}
      installedCount={installedCount}
      installedClients={installedClients}
      onClose={() => setDeleting(false)}
      onDeleted={onDeleted}
    />}
  </div>
}
