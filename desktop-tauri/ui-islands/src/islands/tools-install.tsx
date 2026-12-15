import * as React from 'react'
import {
  Alert, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader,
  DialogTitle, Empty, Field, FieldDescription, FieldLabel, Select, SelectContent, SelectItem,
  SelectTrigger, SelectValue, SegmentedControl, Spinner, Input, Textarea,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from './desktop-connection'
import {
  customMcpTransportLabel, fetchApiKeys, fetchInstallTargets, installMcp, installSkill,
  isLocalInstallScope, isRemoteDesktopShell, serviceDisplayName, uninstallMcp, uninstallSkill,
  type ApiKeyOption, type InstallOutcome, type InstallTarget, type ToolInstallScope, type ToolService,
} from './tools-data'

type Mode = 'skill' | 'mcp'

function targetLabel(target: InstallTarget): string {
  if (!target.detected) return t('未检测到')
  return target.installed ? t('已安装') : t('已检测到')
}

function KeyPicker({ keys, value, onChange }: { keys: ApiKeyOption[]; value: string; onChange: (value: string) => void }) {
  const selected = keys.find(key => key.id === value)
  const label = selected ? `${selected.name}（${selected.masked}）` : keys.length ? t('请选择 API Key') : t('没有可用的网关 Key')
  return <Field>
    <FieldLabel>{t('调用用的 API Key')}</FieldLabel>
    <Select value={value} onValueChange={next => { if (typeof next === 'string') onChange(next) }}>
      <SelectTrigger className='w-full' disabled={!keys.length}><SelectValue>{label}</SelectValue></SelectTrigger>
      <SelectContent>{keys.map(key => <SelectItem key={key.id} value={key.id}>{key.name}（{key.masked}）</SelectItem>)}</SelectContent>
    </Select>
    <FieldDescription>{t('Key 明文只会写入所选客户端的本机配置文件。')}</FieldDescription>
  </Field>
}

function TargetList({ targets, selected, onToggle }: { targets: InstallTarget[]; selected: string[]; onToggle: (key: string) => void }) {
  if (!targets.length) return <Empty>{t('当前没有可用的安装目标')}</Empty>
  return <div className='flex max-h-[320px] flex-col gap-1 overflow-auto rounded-md border border-border p-2'>
    {targets.map(target => <label key={target.key} className='flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-sm hover:bg-nav-hover'>
      <Checkbox checked={selected.includes(target.key)} disabled={target.supported === false} onCheckedChange={() => onToggle(target.key)} />
      <span className='min-w-0 flex-1'>
        <span className='font-medium'>{target.label}</span>
        <span className='ml-2 text-xs text-subtle'>{targetLabel(target)}</span>
        <span className='block truncate text-[11px] text-subtle' title={target.path}>{target.path}</span>
        {target.note && <span className='block text-xs text-warning'>{t(target.note)}</span>}
      </span>
    </label>)}
  </div>
}

function outcomesMessage(results: InstallOutcome[]): { ok: number; failed: InstallOutcome[] } {
  return { ok: results.filter(item => item.ok).length, failed: results.filter(item => !item.ok) }
}

export function ToolInstallDialog({ service, mode, scope = 'server', onClose, onDone }: {
  service: ToolService; mode: Mode; scope?: ToolInstallScope; onClose: () => void; onDone: () => void
}) {
  const remoteMode = isRemoteDesktopShell()
  const remoteTarget = desktopRemoteTarget()
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const isLocalTarget = isLocalInstallScope(scope)
  const [targets, setTargets] = React.useState<InstallTarget[]>([])
  const [keys, setKeys] = React.useState<ApiKeyOption[]>([])
  const [selected, setSelected] = React.useState<string[]>([])
  const [keyId, setKeyId] = React.useState('')
  const [variant, setVariant] = React.useState(service.recommended_variant === 'python' ? 'python' : 'node')
  const standaloneSkill = mode === 'skill' && (service.standalone === true || service.requires_api_key === false || service.id === 'plugin-builder')
  const customMcp = mode === 'mcp' && service.custom === true
  const customSkill = mode === 'skill' && service.custom === true
  const noApiKeyNeeded = standaloneSkill || customMcp
  const imageService = service.id === 'image-generation'
  const [mcpMode, setMcpMode] = React.useState<'bridge' | 'http'>(service.id === 'vision' || imageService ? 'bridge' : 'http')
  const [outputDirectory, setOutputDirectory] = React.useState('')
  const [referenceDirectories, setReferenceDirectories] = React.useState('')
  const [loading, setLoading] = React.useState(true)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [results, setResults] = React.useState<InstallOutcome[] | null>(null)

  React.useEffect(() => {
    let alive = true
    setLoading(true); setError('')
    Promise.all([
      fetchInstallTargets(service.id, mode, { scope, packageName: service.package_name, transport: service.transport }),
      noApiKeyNeeded ? Promise.resolve({ keys: [] as ApiKeyOption[] }) : fetchApiKeys(),
    ])
      .then(([targetsResult, keysResult]) => {
        if (!alive) return
        setTargets(targetsResult.targets || [])
        setKeys(keysResult.keys || [])
        setSelected((targetsResult.targets || []).filter(target => target.detected && target.supported !== false).map(target => target.key))
        setKeyId(keysResult.keys?.[0]?.id || '')
      })
      .catch(failure => { if (alive) setError(failure instanceof Error ? failure.message : String(failure)) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [service.id, service.package_name, service.transport, mode, scope, noApiKeyNeeded])

  const toggle = (key: string) => setSelected(current => current.includes(key) ? current.filter(item => item !== key) : [...current, key])
  const availableTargets = targets.filter(target => target.supported !== false)
  const allSelected = availableTargets.length > 0 && availableTargets.every(target => selected.includes(target.key))
  const toggleAll = () => setSelected(allSelected ? [] : availableTargets.map(target => target.key))

  const submit = async () => {
    if (!selected.length) { setError(t('请至少选择一个目标')); return }
    if (customSkill && service.package_missing) { setError(t('本地 Skill 包文件缺失，请先在详情页重新上传')); return }
    if (!noApiKeyNeeded && !keyId) { setError(t('请先选择 API Key')); return }
    if (imageService && mcpMode === 'bridge' && !outputDirectory.trim()) { setError(t('请选择图片输出目录')); return }
    setBusy(true); setError(''); setResults(null)
    try {
      const response = mode === 'skill'
        ? (standaloneSkill
          ? await installSkill({ service_id: service.id, clients: selected }, scope)
          : await installSkill({ service_id: service.id, variant, api_key_id: keyId, clients: selected }, scope))
        : (customMcp
          ? await installMcp({ service_id: service.id, clients: selected }, scope)
          : await installMcp({ service_id: service.id, mode: mcpMode, api_key_id: keyId, clients: selected,
            ...(imageService && mcpMode === 'bridge' ? { output_directory: outputDirectory.trim(),
              reference_directories: referenceDirectories.split('\n').map(value => value.trim()).filter(Boolean) } : {}) }, scope))
      const { ok, failed } = outcomesMessage(response.results || [])
      setResults(response.results || [])
      if (ok > 0) {
        toast(mode === 'skill' ? t('已安装到 {count} 个客户端', { count: ok }) : t('已写入 {count} 个客户端配置', { count: ok }), 'ok')
        onDone()
        if (!failed.length) onClose()
      }
      if (failed.length) setError(failed.map(item => `${item.label}：${item.error || t('写入失败')}`).join('\n'))
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setBusy(false)
    }
  }

  const serviceLabel = serviceDisplayName(service)
  const title = mode === 'skill'
    ? t('安装 {name}', { name: serviceLabel })
    : t('{name} 接入客户端', { name: serviceLabel })

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy) details.cancel(); else onClose() } }}>
    <DialogContent className='max-w-2xl'>
      <DialogHeader><DialogTitle>{title}</DialogTitle></DialogHeader>
      <DialogBody className='flex flex-col gap-3'>
        {remoteMode ? <Alert>{scope === 'client'
          ? t('操作目标：当前电脑（服务地址将指向远程服务器「{name}」）', { name: remoteServerName || t('远程服务器') })
          : t('操作目标：远程服务器「{name}」本机', { name: remoteServerName || t('远程服务器') })}</Alert> : null}
        <p className='text-xs text-subtle'>{customSkill
          ? t('选择要安装此自定义 Skill 的本机 AI 客户端，文件将写入各客户端的 skills 目录。')
          : standaloneSkill
            ? t('选择要安装此 Skill 的本机 AI 客户端。该 Skill 仅包含本地开发规范与模板文件，无需网关 Key。')
            : customMcp
              ? t('选择要写入自定义 MCP 配置的客户端，将按各客户端格式自动转换并只修改这一项。')
              : mode === 'skill'
                ? t('选择安装目标、运行时与调用用的 API Key。Skill 包与密钥只写入所选客户端的本机目录。')
                : t('选择要写入 MCP 配置的客户端。配置只动本服务那一项，客户端原有的其它 MCP 服务保持不变。')}</p>
        {customMcp && <div className='rounded-md border border-border bg-surface-2/40 px-3 py-2 text-xs text-subtle'>
          <span>{t('配置标识')}：<code className='text-fg'>{service.package_name}</code></span>
          <span className='mx-2'>·</span>
          <span>{customMcpTransportLabel(service.transport)}</span>
          {service.endpoint ? <span className='mt-1 block truncate' title={service.endpoint}><code>{service.endpoint}</code></span> : null}
        </div>}
        {customSkill && service.package_missing && <Alert variant='destructive'>{t('本地 Skill 包文件缺失，请先在详情页重新上传后再安装。')}</Alert>}
        {loading ? <div className='flex items-center gap-2 py-6 text-sm text-subtle'><Spinner />{t('正在加载安装目标…')}</div> : <>
          <div className='flex items-center gap-2'>
            <span className='text-sm font-medium'>{t('安装目标')}</span>
            <span className='text-xs text-subtle'>{t('已选择 {count} / {total} 个', { count: selected.length, total: targets.length })}</span>
            <Button variant='ghost' size='sm' className='ml-auto' onClick={toggleAll}>{allSelected ? t('取消全选') : t('全选')}</Button>
          </div>
          <TargetList targets={targets} selected={selected} onToggle={toggle} />
          {mode === 'mcp' && selected.includes('dsh') && <Alert>{t('DSH 使用 Agent 页当前选择的配置目标。写入后请在 DSH 中确认工具是否出现，必要时重启对应客户端。')}</Alert>}
          {mode === 'mcp' && selected.includes('claude-desktop') && <Alert>{t('Claude Desktop 仅支持本地命令（stdio）MCP，远程 HTTP 服务会自动通过本机 Node.js 桥接转发；写入后需完全退出并重启 Claude Desktop 生效。')}</Alert>}
          {mode === 'skill' && !standaloneSkill && <Field>
            <FieldLabel>{t('运行时')}</FieldLabel>
            <SegmentedControl value={variant} onValueChange={value => { if (typeof value === 'string') setVariant(value) }} aria-label={t('运行时')} options={[
              { value: 'node', label: 'Node.js' }, { value: 'python', label: 'Python' },
            ]} />
            <FieldDescription>{t('Node.js 无需额外依赖，推荐使用；Python 需要本机有 python。')}</FieldDescription>
          </Field>}
          {mode === 'mcp' && (service.id === 'vision' || imageService) && <Field>
            <FieldLabel>{t('接入方式')}</FieldLabel>
            <SegmentedControl value={mcpMode} onValueChange={value => { if (value === 'bridge' || value === 'http') setMcpMode(value) }} aria-label={t('接入方式')} options={[
              { value: 'bridge', label: t('本地桥接') }, { value: 'http', label: t('远程 HTTP') },
            ]} />
            <FieldDescription>{imageService
              ? t('本地桥接需要 Node.js 18 或更新版本，自动读取授权目录的参考图并保存生成结果；HTTP 接入只返回下载地址。')
              : mcpMode === 'bridge'
                ? t('本地桥接会在本机运行一个 node 脚本，支持直接传本地图片路径，推荐在桌面端使用。')
                : t('远程 HTTP 只接受图片 URL 或 data URI，不需要本机安装 node。')}</FieldDescription>
          </Field>}
          {imageService && mcpMode === 'bridge' ? <>
            <Field>
              <FieldLabel>{t('图片输出目录')}</FieldLabel>
              <div className='flex gap-2'><Input value={outputDirectory} onChange={event => setOutputDirectory(event.currentTarget.value)} placeholder={t('选择已有目录，图片只会写入此目录及其子目录')} />
                {isLocalTarget && <Button variant='outline' onClick={() => {
                  const bridge = (window as unknown as { workbuddyDesktop?: { pickFolder?: (initial?: string) => Promise<{ path?: string }> } }).workbuddyDesktop
                  void bridge?.pickFolder?.(outputDirectory).then(result => { if (result.path) setOutputDirectory(result.path) })
                    .catch(failure => setError(failure instanceof Error ? failure.message : String(failure)))
                }}>{t('选择目录')}</Button>}</div>
            </Field>
            <Field>
              <FieldLabel>{t('参考图允许读取的目录')}</FieldLabel>
              <Textarea value={referenceDirectories} rows={3} onChange={event => setReferenceDirectories(event.currentTarget.value)} />
              <FieldDescription>{t('可选，每行一个已有绝对目录。输出目录默认允许读取；其他位置的文件不会读取或上传。')}</FieldDescription>
            </Field>
            <Alert>{t('只保存新文件，不覆盖已有不同内容。目录权限写入客户端配置，更新配置时需要重新确认。')}</Alert>
          </> : null}
          {!noApiKeyNeeded ? <KeyPicker keys={keys} value={keyId} onChange={setKeyId} /> : null}
          {standaloneSkill ? null
            : imageService ? <Alert>{t('客户端调用超时设为 120 秒；后台生成超时由服务配置控制，未完成时通过任务编号查询。')}</Alert>
            : service.timeout_seconds ? <Alert>{t('将按服务的工具执行超时（{seconds} 秒）同步写入客户端配置。', { seconds: service.timeout_seconds })}</Alert> : null}
          {results && <Alert variant='success'>{t('已完成 {count} 个目标', { count: results.filter(item => item.ok).length })}</Alert>}
          {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
        </>}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
        <Button disabled={busy || loading || !selected.length || (!noApiKeyNeeded && !keyId) || (customSkill && service.package_missing)} onClick={() => void submit()}>
          {busy ? <Spinner /> : null}{mode === 'skill' ? t('安装') : t('写入配置')}
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
}

export function ToolUninstallDialog({ service, mode, scope = 'server', onClose, onDone }: {
  service: ToolService; mode: Mode; scope?: ToolInstallScope; onClose: () => void; onDone: () => void
}) {
  const remoteMode = isRemoteDesktopShell()
  const remoteTarget = desktopRemoteTarget()
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const [targets, setTargets] = React.useState<InstallTarget[]>([])
  const [selected, setSelected] = React.useState<string[]>([])
  const [loading, setLoading] = React.useState(true)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')

  React.useEffect(() => {
    let alive = true
    fetchInstallTargets(service.id, mode, { scope, packageName: service.package_name, transport: service.transport })
      .then(result => {
        if (!alive) return
        const installed = (result.targets || []).filter(target => target.installed)
        setTargets(installed)
        setSelected(installed.map(target => target.key))
      })
      .catch(failure => { if (alive) setError(failure instanceof Error ? failure.message : String(failure)) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [service.id, service.package_name, service.transport, mode, scope])

  const toggle = (key: string) => setSelected(current => current.includes(key) ? current.filter(item => item !== key) : [...current, key])

  const submit = async () => {
    if (!selected.length) { setError(t('请至少选择一个目标')); return }
    setBusy(true); setError('')
    try {
      const response = mode === 'skill'
        ? await uninstallSkill({ service_id: service.id, package_name: service.package_name, clients: selected }, scope)
        : await uninstallMcp({ service_id: service.id, package_name: service.package_name, clients: selected }, scope)
      const { ok, failed } = outcomesMessage(response.results || [])
      if (ok > 0) {
        toast(t('已处理 {count} 个目标', { count: ok }), 'ok')
        onDone()
        if (!failed.length) onClose()
      }
      if (failed.length) setError(failed.map(item => `${item.label}：${item.error || t('卸载失败')}`).join('\n'))
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setBusy(false)
    }
  }

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy) details.cancel(); else onClose() } }}>
    <DialogContent className='max-w-xl'>
      <DialogHeader><DialogTitle>{t('移除 {name} 配置', { name: serviceDisplayName(service) })}</DialogTitle></DialogHeader>
      <DialogBody className='flex flex-col gap-3'>
        {remoteMode ? <Alert>{scope === 'client'
          ? t('操作目标：当前电脑')
          : t('操作目标：远程服务器「{name}」本机', { name: remoteServerName || t('远程服务器') })}</Alert> : null}
        <p className='text-xs text-subtle'>{t('选择要从中移除的客户端，未勾选的客户端保持不变。')}</p>
        {loading ? <div className='flex items-center gap-2 py-6 text-sm text-subtle'><Spinner />{t('正在加载安装目标…')}</div>
          : targets.length ? <TargetList targets={targets} selected={selected} onToggle={toggle} /> : <Empty>{t('当前没有已安装/已配置的目标')}</Empty>}
        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
        <Button variant='destructive' disabled={busy || !selected.length} onClick={() => void submit()}>{t('卸载')}</Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
}
