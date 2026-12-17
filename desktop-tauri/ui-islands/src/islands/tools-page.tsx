import * as React from 'react'
import { createRoot } from 'react-dom/client'
import { mountOnPage } from '../island-lazy'
import { IslandErrorBoundary } from '../island-error-boundary'
import {
  Alert, Badge, Button, Card, CardContent, CardHeader, CardTitle, Empty, SegmentedControl, Spinner,
  Switch, Table, TableBody, TableCell, TableHead, TableHeader, TableRow,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import { ToolDetail } from './tools-detail'
import { ToolInstallDialog, ToolUninstallDialog } from './tools-install'
import { CustomMcpDialog } from './tools-custom-mcp-dialog'
import { CustomSkillUploadDialog } from './tools-custom-skill-dialog'
import { ToolDeleteDialog } from './tools-delete-dialog'
import { setAgentScope } from './agent-state'
import { displayName as remoteDisplayName, target as desktopRemoteTarget } from './desktop-connection'
import {
  PROTOCOL_DESC, PROTOCOL_LABELS, customMcpTransportLabel, fetchInstallTargets, fetchServices,
  isDesktopShell, isRemoteDesktopShell, patchServer, serviceDisplayDesc, serviceDisplayName,
  type InstallTarget, type ToolInstallScope, type ToolProtocol, type ToolService,
} from './tools-data'

type Tab = 'all' | 'skill' | 'mcp'

function protocolBadge(protocol: ToolProtocol) {
  const variant = protocol === 'skill' ? 'brand' : protocol === 'mcp' ? 'info' : 'outline'
  return <Badge variant={variant}>{PROTOCOL_LABELS[protocol]}</Badge>
}

export function ToolsPage() {
  const desktop = isDesktopShell()
  const remoteTarget = desktopRemoteTarget()
  const remoteMode = isRemoteDesktopShell()
  const remoteServerName = remoteTarget ? remoteDisplayName(remoteTarget) : ''
  const [scope, setScope] = React.useState<ToolInstallScope>(remoteMode ? 'client' : 'server')
  const [services, setServices] = React.useState<ToolService[]>([])
  const [targets, setTargets] = React.useState<Record<string, InstallTarget[]>>({})
  const [tab, setTab] = React.useState<Tab>('all')
  const [loading, setLoading] = React.useState(true)
  const [error, setError] = React.useState('')
  const [toggling, setToggling] = React.useState('')
  const [detail, setDetail] = React.useState<ToolService | null>(null)
  const [install, setInstall] = React.useState<{ service: ToolService; mode: 'skill' | 'mcp' } | null>(null)
  const [uninstall, setUninstall] = React.useState<{ service: ToolService; mode: 'skill' | 'mcp' } | null>(null)
  const [addingMcp, setAddingMcp] = React.useState(false)
  const [uploadingSkill, setUploadingSkill] = React.useState(false)
  const [deleting, setDeleting] = React.useState<ToolService | null>(null)
  const targetsRequest = React.useRef(0)

  const loadTargets = React.useCallback(async (rows: ToolService[], targetScope: ToolInstallScope) => {
    const requestId = ++targetsRequest.current
    const entries = await Promise.all(rows.filter(row => row.protocol !== 'api').map(async row => {
      try {
        const result = await fetchInstallTargets(row.id, row.protocol === 'skill' ? 'skill' : 'mcp', {
          scope: targetScope,
          packageName: row.package_name,
          transport: row.transport,
        })
        return [row.key, result.targets || []] as const
      } catch {
        return [row.key, []] as const
      }
    }))
    if (requestId !== targetsRequest.current) return
    setTargets(Object.fromEntries(entries))
  }, [])

  const load = React.useCallback(async (targetScope: ToolInstallScope = scope) => {
    setLoading(true); setError('')
    try {
      const rows = await fetchServices()
      // API 是固定对外的接口，不再作为「MCP & Skills」页的协议条目展示；
      // 说明在「文档」页，运行时路由不受影响。
      const visibleRows = rows.filter(row => row.protocol !== 'api')
      setServices(visibleRows)
      setDetail(current => current ? visibleRows.find(row => row.key === current.key) || null : null)
      if (desktop) void loadTargets(visibleRows, targetScope)
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setLoading(false)
    }
  }, [desktop, loadTargets, scope])

  React.useEffect(() => { void load(scope) }, [load, scope])

  const handleScopeChange = (next: ToolInstallScope) => {
    const resolved: ToolInstallScope = remoteMode ? next : 'server'
    if (resolved === scope) return
    setTargets({})
    setScope(resolved)
  }

  const toggle = async (service: ToolService, enabled: boolean) => {
    setToggling(service.key); setError('')
    try {
      await patchServer(service.id, { protocol: service.protocol, enabled })
      toast(t('服务状态已更新'), 'ok')
      await load()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
      await load()
    } finally {
      setToggling('')
    }
  }

  const visible = tab === 'all' ? services : services.filter(service => service.protocol === tab)

  if (detail) {
    const detailTargets = targets[detail.key] || []
    const detailInstalled = detailTargets.filter(target => target.installed)
    return <ToolDetail
      service={detail}
      scope={scope}
      installedCount={detailInstalled.length}
      installedClients={detailInstalled.map(target => target.key)}
      onBack={() => { setDetail(null); void load(scope) }}
      onChanged={() => { void load(scope) }}
    />
  }

  const remoteScopeLabel = remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器')

  return <div className='flex flex-col gap-3'>
    {remoteMode ? <div className='flex flex-wrap items-center gap-3'>
      <SegmentedControl<ToolInstallScope>
        aria-label={t('客户端接入位置')}
        value={scope}
        onValueChange={handleScopeChange}
        options={[
          { value: 'client', label: t('当前电脑') },
          { value: 'server', label: remoteScopeLabel },
        ]}
      />
      <span className='text-xs text-subtle'>
        {scope === 'client'
          ? t('检测并安装到当前电脑上的客户端，调用地址指向远程服务器「{name}」', { name: remoteServerName || t('远程服务器') })
          : t('检测并安装到远程服务器「{name}」本机上的客户端', { name: remoteServerName || t('远程服务器') })}
      </span>
    </div> : null}
    <Card>
      <CardHeader>
        <CardTitle>{t('MCP & Skills')}</CardTitle>
        <p className='ml-3 text-xs text-subtle'>{t('将搜索、视觉等能力通过 MCP 或 Skills 接入客户端。')}</p>
        {desktop ? <Button size='sm' variant='outline' className='ml-auto' onClick={() => {
          if (remoteMode) setAgentScope(scope)
          ;(window as unknown as { wbApp?: { showPage?: (page: string) => void } }).wbApp?.showPage?.('agent')
        }}>{t('客户端环境')}</Button> : null}
      </CardHeader>
      <CardContent className='flex flex-col gap-3'>
        <div className='flex flex-wrap items-center gap-2'>
          <SegmentedControl value={tab} onValueChange={value => setTab(value as Tab)} options={[
            { value: 'all', label: t('全部') },
            { value: 'skill', label: 'Skill' },
            { value: 'mcp', label: 'MCP' },
          ]} aria-label={t('接入协议')} />
          <div className='ml-auto flex flex-wrap items-center gap-2'>
            <Button size='sm' variant='outline' onClick={() => setUploadingSkill(true)}>{t('上传 Skill')}</Button>
            <Button size='sm' onClick={() => setAddingMcp(true)}>{t('添加自定义 MCP')}</Button>
            <Button size='sm' variant='ghost' disabled={loading} onClick={() => void load(scope)}>{loading ? <Spinner /> : null}{t('刷新')}</Button>
          </div>
        </div>
        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
        {loading && !services.length ? <div className='flex items-center gap-2 py-8 text-sm text-subtle'><Spinner />{t('正在加载工具服务…')}</div>
          : visible.length ? <div className='overflow-x-auto'>
            <Table id='tools-services-table' container={false} className='table-fixed'>
              <colgroup>
                <col data-col='name' className='w-[24%]' />
                <col data-col='protocol' className='w-[14%]' />
                <col data-col='status' className='w-[11%]' />
                <col data-col='count' className='w-[7%]' />
                <col data-col='version' className='w-[8%]' />
                <col data-col='endpoint' className='w-[16%]' />
                <col data-col='actions' className='w-[9%]' />
                {desktop ? <col data-col='install' className='w-[11%]' /> : null}
              </colgroup>
              <TableHeader><TableRow>
                <TableHead data-col='name'>{t('服务名称')}</TableHead>
                <TableHead data-col='protocol'>{t('接入协议')}</TableHead>
                <TableHead data-col='status'>{t('状态')}</TableHead>
                <TableHead data-col='count'>{t('能力数量')}</TableHead>
                <TableHead data-col='version'>{t('版本')}</TableHead>
                <TableHead data-col='endpoint'>{t('服务入口')}</TableHead>
                <TableHead data-col='actions'>{t('操作')}</TableHead>
                {desktop ? <TableHead data-col='install'>{remoteMode ? (scope === 'client' ? t('当前电脑接入') : t('服务器接入')) : t('本机接入')}</TableHead> : null}
              </TableRow></TableHeader>
              <TableBody>
                {visible.map(service => {
                  const serviceTargets = targets[service.key] || []
                  const installed = serviceTargets.filter(target => target.installed).length
                  const entryText = service.endpoint || service.package_name
                  const displayName = serviceDisplayName(service)
                  const displayDesc = serviceDisplayDesc(service)
                  return <TableRow key={service.key}>
                    <TableCell>
                      <div className='flex flex-wrap items-center gap-1.5 font-semibold'>
                        <span>{displayName}</span>
                        {service.custom ? <Badge variant='outline'>{t('自定义')}</Badge> : null}
                      </div>
                      {displayDesc ? <div className='max-w-[420px] text-[11.5px] text-subtle'>{displayDesc}</div> : null}
                    </TableCell>
                    <TableCell>
                      <div className='flex flex-col gap-1'>
                        <div className='flex flex-wrap items-center gap-1'>
                          {protocolBadge(service.protocol)}
                          {service.custom && service.protocol === 'mcp' && service.transport
                            ? <Badge variant='outline'>{customMcpTransportLabel(service.transport)}</Badge>
                            : null}
                        </div>
                        {service.custom
                          ? (service.protocol === 'skill'
                            ? (service.package_missing
                              ? <span className='text-[11px] text-destructive'>{t('本地包文件缺失，请重新上传')}</span>
                              : <span className='text-[11px] text-subtle'>{t('共 {count} 个文件', { count: service.file_count ?? service.files?.length ?? 1 })}</span>)
                            : null)
                          : <span className='max-w-[220px] text-[11px] text-subtle'>{PROTOCOL_DESC[service.protocol]}</span>}
                      </div>
                    </TableCell>
                    <TableCell className='text-center'>
                      <div className='flex items-center justify-center gap-2'>
                        <Badge variant={service.enabled ? 'success' : 'outline'}>{service.enabled ? t('已启用') : t('已停用')}</Badge>
                        <Switch checked={service.enabled} disabled={toggling === service.key} onCheckedChange={checked => void toggle(service, checked === true)} aria-label={t('启用 / 停用此服务')} />
                      </div>
                    </TableCell>
                    <TableCell className='text-center'>{service.custom ? '—' : service.capability_count}</TableCell>
                    <TableCell className='text-center'>{service.version ? <Badge variant='outline'>v{service.version}</Badge> : '—'}</TableCell>
                    <TableCell>
                      <code className='inline-block max-w-full truncate whitespace-nowrap align-bottom text-[11.5px]' title={entryText}>{entryText}</code>
                    </TableCell>
                    <TableCell className='text-center'>
                      <div className='flex items-center justify-center gap-1'>
                        <Button size='sm' variant='ghost' onClick={() => setDetail(service)}>{t('详情')}</Button>
                        {service.custom ? <Button size='sm' variant='ghost' className='text-destructive hover:text-destructive' onClick={() => setDeleting(service)}>{t('删除')}</Button> : null}
                      </div>
                    </TableCell>
                    {desktop ? <TableCell className='text-center'>
                      <div className='flex flex-wrap justify-center gap-1.5'>
                        <Button size='sm' variant='outline' disabled={!service.enabled || Boolean(service.package_missing) || toggling === service.key}
                          onClick={() => setInstall({ service, mode: service.protocol === 'mcp' ? 'mcp' : 'skill' })}>
                          {installed > 0 ? t('更新') : t('安装')}
                        </Button>
                        <Button size='sm' variant='ghost' disabled={!installed} onClick={() => setUninstall({ service, mode: service.protocol === 'mcp' ? 'mcp' : 'skill' })}>{t('卸载')}</Button>
                        {installed > 0 ? <span className='self-center text-[11px] text-subtle' title={t('已接入 {count} 个目标', { count: installed })}>{installed}</span> : null}
                      </div>
                    </TableCell> : null}
                  </TableRow>
                })}
              </TableBody>
            </Table>
          </div> : <Empty>{t('没有匹配的工具服务')}</Empty>}
      </CardContent>
    </Card>

    {addingMcp && <CustomMcpDialog
      scope={scope}
      onClose={() => setAddingMcp(false)}
      onSaved={() => { void load(scope) }}
    />}
    {uploadingSkill && <CustomSkillUploadDialog
      onClose={() => setUploadingSkill(false)}
      onUploaded={() => { void load(scope) }}
    />}
    {deleting && <ToolDeleteDialog
      service={deleting}
      scope={scope}
      installedCount={(targets[deleting.key] || []).filter(target => target.installed).length}
      installedClients={(targets[deleting.key] || []).filter(target => target.installed).map(target => target.key)}
      onClose={() => setDeleting(null)}
      onDeleted={() => { void load(scope) }}
    />}
    {install && <ToolInstallDialog service={install.service} mode={install.mode} scope={scope}
      onClose={() => setInstall(null)}
      onDone={() => { void load(scope); setInstall(current => current ? { ...current } : null) }} />}
    {uninstall && <ToolUninstallDialog service={uninstall.service} mode={uninstall.mode} scope={scope}
      onClose={() => setUninstall(null)}
      onDone={() => { void load(scope); setUninstall(current => current ? { ...current } : null) }} />}
  </div>
}

const PAGE_SELECTOR = '.page[data-page="tools"]'
let mounted = false

function mount(): void {
  if (mounted) return
  const section = document.querySelector<HTMLElement>(PAGE_SELECTOR)
  if (!section) return
  mounted = true
  section.replaceChildren()
  createRoot(section).render(
    <IslandErrorBoundary mode='page' scope='ToolsPage'>
      <ToolsPage />
    </IslandErrorBoundary>,
  )
}

mountOnPage('tools', PAGE_SELECTOR, mount)
