import * as React from 'react'
import { mountOnPage } from '../island-lazy'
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
import {
  PROTOCOL_DESC, PROTOCOL_LABELS, customMcpTransportLabel, fetchInstallTargets, fetchServices,
  isDesktopShell, patchServer, serviceDisplayDesc, serviceDisplayName,
  type InstallTarget, type ToolProtocol, type ToolService,
} from './tools-data'

type Tab = 'all' | 'skill' | 'mcp'

function protocolBadge(protocol: ToolProtocol) {
  const variant = protocol === 'skill' ? 'brand' : protocol === 'mcp' ? 'info' : 'outline'
  return <Badge variant={variant}>{PROTOCOL_LABELS[protocol]}</Badge>
}

export function ToolsPage() {
  const desktop = isDesktopShell()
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

  const load = React.useCallback(async () => {
    setLoading(true); setError('')
    try {
      const rows = await fetchServices()
      // API 是固定对外的接口，不再作为「MCP & Skills」页的协议条目展示；
      // 说明在「文档」页，运行时路由不受影响。
      const visibleRows = rows.filter(row => row.protocol !== 'api')
      setServices(visibleRows)
      setDetail(current => current ? visibleRows.find(row => row.key === current.key) || null : null)
      if (desktop) void loadTargets(visibleRows)
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setLoading(false)
    }
  }, [desktop])

  const loadTargets = async (rows: ToolService[]) => {
    const entries = await Promise.all(rows.filter(row => row.protocol !== 'api').map(async row => {
      try {
        const result = await fetchInstallTargets(row.id, row.protocol === 'skill' ? 'skill' : 'mcp')
        return [row.key, result.targets || []] as const
      } catch {
        return [row.key, []] as const
      }
    }))
    setTargets(Object.fromEntries(entries))
  }

  React.useEffect(() => { void load() }, [load])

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
    const detailInstalled = (targets[detail.key] || []).filter(target => target.installed).length
    return <ToolDetail
      service={detail}
      installedCount={detailInstalled}
      onBack={() => { setDetail(null); void load() }}
      onChanged={() => { void load() }}
    />
  }

  return <div className='flex flex-col gap-3'>
    <Card>
      <CardHeader>
        <CardTitle>{t('MCP & Skills')}</CardTitle>
        <p className='ml-3 text-xs text-subtle'>{t('将搜索、视觉等能力通过 MCP 或 Skills 接入客户端。')}</p>
        {desktop ? <Button size='sm' variant='outline' className='ml-auto' onClick={() => (window as unknown as { wbApp?: { showPage?: (page: string) => void } }).wbApp?.showPage?.('agent')}>{t('客户端环境')}</Button> : null}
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
            <Button size='sm' variant='ghost' disabled={loading} onClick={() => void load()}>{loading ? <Spinner /> : null}{t('刷新')}</Button>
          </div>
        </div>
        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
        {loading && !services.length ? <div className='flex items-center gap-2 py-8 text-sm text-subtle'><Spinner />{t('正在加载工具服务…')}</div>
          : visible.length ? <div className='overflow-x-auto'>
            <Table>
              <TableHeader><TableRow>
                <TableHead>{t('服务名称')}</TableHead>
                <TableHead>{t('接入协议')}</TableHead>
                <TableHead>{t('状态')}</TableHead>
                <TableHead>{t('能力数量')}</TableHead>
                <TableHead>{t('版本')}</TableHead>
                <TableHead>{t('服务入口')}</TableHead>
                <TableHead>{t('操作')}</TableHead>
                {desktop ? <TableHead>{t('本机接入')}</TableHead> : null}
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
                    <TableCell>
                      <div className='flex items-center gap-2'>
                        <Badge variant={service.enabled ? 'success' : 'outline'}>{service.enabled ? t('已启用') : t('已停用')}</Badge>
                        <Switch checked={service.enabled} disabled={toggling === service.key} onCheckedChange={checked => void toggle(service, checked === true)} aria-label={t('启用 / 停用此服务')} />
                      </div>
                    </TableCell>
                    <TableCell>{service.custom ? '—' : service.capability_count}</TableCell>
                    <TableCell>{service.version ? <Badge variant='outline'>v{service.version}</Badge> : '—'}</TableCell>
                    <TableCell>
                      <code className='inline-block max-w-[260px] truncate whitespace-nowrap align-bottom text-[11.5px]' title={entryText}>{entryText}</code>
                    </TableCell>
                    <TableCell>
                      <div className='flex items-center gap-1'>
                        <Button size='sm' variant='ghost' onClick={() => setDetail(service)}>{t('详情')}</Button>
                        {service.custom ? <Button size='sm' variant='ghost' className='text-destructive hover:text-destructive' onClick={() => setDeleting(service)}>{t('删除')}</Button> : null}
                      </div>
                    </TableCell>
                    {desktop ? <TableCell>
                      <div className='flex flex-wrap gap-1.5'>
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
      onClose={() => setAddingMcp(false)}
      onSaved={() => { void load() }}
    />}
    {uploadingSkill && <CustomSkillUploadDialog
      onClose={() => setUploadingSkill(false)}
      onUploaded={() => { void load() }}
    />}
    {deleting && <ToolDeleteDialog
      service={deleting}
      installedCount={(targets[deleting.key] || []).filter(target => target.installed).length}
      onClose={() => setDeleting(null)}
      onDeleted={() => { void load() }}
    />}
    {install && <ToolInstallDialog service={install.service} mode={install.mode}
      onClose={() => setInstall(null)}
      onDone={() => { void load(); setInstall(current => current ? { ...current } : null) }} />}
    {uninstall && <ToolUninstallDialog service={uninstall.service} mode={uninstall.mode}
      onClose={() => setUninstall(null)}
      onDone={() => { void load(); setUninstall(current => current ? { ...current } : null) }} />}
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
  void import('react-dom/client').then(({ createRoot }) => createRoot(section).render(<ToolsPage />))
}

mountOnPage('tools', PAGE_SELECTOR, mount)
