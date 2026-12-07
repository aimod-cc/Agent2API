import * as React from 'react'
import {
  Alert,
  AlertDescription,
  AlertTitle,
  Badge,
  BadgeDot,
  Button,
  Card,
  CardAction,
  CardContent,
  CardFooter,
  CardHeader,
  CardTitle,
  Empty,
  EmptyDescription,
  EmptyTitle,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemGroup,
  ItemMedia,
  ItemTitle,
  Spinner,
  Switch,
} from '@ui'
import { t } from '../i18n'
import { toast, shared } from './settings-model'
import {
  action,
  connectionBridge,
  displayName,
  message,
  openAboutSettings,
  openRemoteInBrowser,
  type ServerEntry,
  type ServerState,
  type Probe,
} from './desktop-connection'
import { publishRemoteCompatibility } from '../remote-compat-notice'
import { RemoteLogin, ServerForm } from './desktop-server-dialogs'

type Status = {
  ready: boolean
  phase?: string
  probe?: Probe
  detail?: string
  failure?: { label?: string; message?: string } | null
}
type Outcome = { probe?: Probe; error?: string }
const grouped = 'divide-y divide-hairline overflow-hidden rounded-md border border-border bg-surface'
function Icon({ name, size = 15 }: { name: string; size?: number }) {
  return (
    <span
      className='inline-flex shrink-0 items-center'
      aria-hidden
      dangerouslySetInnerHTML={{ __html: shared().wbIcons?.icon?.(name, size) || '' }}
    />
  )
}
function IconBox({ local, active }: { local: boolean; active: boolean }) {
  return (
    <span
      className={`flex size-8 shrink-0 items-center justify-center rounded-sm border ${active ? 'border-primary/40 bg-primary-soft text-primary' : 'border-hairline bg-surface-2 text-subtle'}`}
    >
      <Icon name={local ? 'display' : 'database'} size={17} />
    </span>
  )
}
function Address({ label, value }: { label: string; value: string }) {
  return (
    <div className='flex min-w-0 items-center justify-between gap-2 rounded-sm border border-border bg-surface-2/60 px-2.5 py-1.5'>
      <div className='min-w-0'>
        <div className='text-[11px] text-muted-foreground'>{label}</div>
        <code className='block truncate select-all font-mono text-xs'>{value}</code>
      </div>
      <Button
        size='icon-xs'
        variant='ghost'
        title={t('复制地址')}
        aria-label={t('复制{label}', { label })}
        onClick={() =>
          void navigator.clipboard
            .writeText(value)
            .then(() => toast(t('已复制')))
            .catch(() => toast(t('复制失败，请手动选择复制'), 'err'))
        }
      >
        <RowIcon kind='copy' />
      </Button>
    </div>
  )
}
function RowIcon({ kind }: { kind: 'edit' | 'delete' | 'copy' | 'plus' }) {
  return (
    <svg
      aria-hidden
      width='14'
      height='14'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.7'
      strokeLinecap='round'
      strokeLinejoin='round'
    >
      {kind === 'edit' ? (
        <>
          <path d='m15.5 4.5 4 4M4 20l4.7-1 12-12a2.8 2.8 0 0 0-4-4l-12 12z' />
        </>
      ) : kind === 'delete' ? (
        <>
          <path d='M3 6h18M9 6V4h6v2M6 6l1 14h10l1-14M10 10v6m4-6v6' />
        </>
      ) : kind === 'copy' ? (
        <>
          <rect x='8' y='8' width='12' height='13' rx='2' />
          <path d='M16 5V4a1 1 0 0 0-1-1H5a2 2 0 0 0-2 2v10a1 1 0 0 0 1 1h1' />
        </>
      ) : (
        <path d='M12 5v14M5 12h14' />
      )}
    </svg>
  )
}
function Pref({
  label,
  hint,
  checked,
  disabled,
  change,
}: {
  label: string
  hint: string
  checked: boolean
  disabled: boolean
  change(value: boolean): void
}) {
  const id = React.useId()
  return (
    <Item className='rounded-none px-3.5 py-2.5'>
      <ItemContent>
        <label htmlFor={id}>
          <ItemTitle>{label}</ItemTitle>
          <ItemDescription>{hint}</ItemDescription>
        </label>
      </ItemContent>
      <ItemActions>
        <Switch id={id} aria-label={label} checked={checked} disabled={disabled} onCheckedChange={change} />
      </ItemActions>
    </Item>
  )
}
export function DesktopServers() {
  const [state, setState] = React.useState<ServerState>(),
    [status, setStatus] = React.useState<Status>()
  const [results, setResults] = React.useState<Record<string, Outcome>>({}),
    [busy, setBusy] = React.useState(''),
    [error, setError] = React.useState('')
  const [form, setForm] = React.useState<ServerEntry | null | undefined>(),
    [login, setLogin] = React.useState(false)
  const busyRef = React.useRef(false),
    alive = React.useRef(true)
  const current = state?.servers.find((p) => p.id === state.activeServerId),
    local = state?.activeServerId === 'local'
  const sync = React.useCallback(async () => {
    const s = await action<ServerState>('state')
    if (!alive.current) return
    setState(s)
    const info = (await connectionBridge()?.getBackendStatus?.()) as Status | undefined
    if (alive.current) {
      setStatus(info)
      if (info?.probe?.compatibility) publishRemoteCompatibility(info.probe.compatibility)
      if (info?.probe && current) setResults((prev) => ({ ...prev, [current.base]: { probe: info.probe } }))
    }
  }, [current?.base])
  React.useEffect(() => {
    alive.current = true
    const refresh = () => {
      if (!document.hidden && !busyRef.current)
        void sync().catch((e) => {
          if (alive.current) setError(message(e))
        })
    }
    refresh()
    const timer = setInterval(refresh, 15000)
    window.addEventListener('wb:management-session-changed', refresh)
    window.addEventListener('wb:backend-reconnected', refresh)
    return () => {
      alive.current = false
      clearInterval(timer)
      window.removeEventListener('wb:management-session-changed', refresh)
      window.removeEventListener('wb:backend-reconnected', refresh)
    }
  }, [sync])
  async function run(label: string, fn: () => Promise<void>) {
    if (busyRef.current) return
    busyRef.current = true
    setBusy(label)
    setError('')
    try {
      await fn()
    } catch (e) {
      setError(message(e))
    } finally {
      busyRef.current = false
      setBusy('')
    }
  }
  async function test(entry: ServerEntry) {
    try {
      const probe = await action<Probe>('probe', { base: entry.base })
      setResults((prev) => ({ ...prev, [entry.base]: { probe } }))
      return true
    } catch (e) {
      setResults((prev) => ({ ...prev, [entry.base]: { error: message(e) } }))
      return false
    }
  }
  const ask = (title: string, text: string, okText: string, danger = false) =>
    (window as unknown as { wbConfirm?: { ask(o: unknown): Promise<boolean> } }).wbConfirm?.ask({
      title,
      text,
      okText,
      okClass: danger ? 'danger' : '',
    })
  async function select(id: string, remove?: string, saved?: ServerEntry) {
    if (!state || (id === state.activeServerId && !remove)) return
    const p = saved || state.servers.find((e) => e.id === id)
    if (p) {
      const ok = await test(p)
      if (!ok) throw new Error(t('目标服务器不可达，当前连接未改变。'))
    }
    if (!remove && (local || id === 'local')) {
      const ok = await ask(
        id === 'local' ? t('切回本机服务？') : t('切换到「{name}」？', { name: p ? displayName(p) : id }),
        id === 'local'
          ? t('将断开远端连接，自动重新打开桌面端并启动本机网关。')
          : t('本机网关将停止转发（端口 {port}），使用此网关的客户端将断开。桌面端会自动重新打开并连接到远端。', {
              port: state.localPort,
            }),
        t('确认切换'),
      )
      if (!ok) return
    }
    const res = await action<{ restart: boolean; page: string }>('select', { id, remove })
    if (!res.restart) window.location.replace(res.page)
  }
  async function remove(p: ServerEntry) {
    const active = p.id === state?.activeServerId
    if (
      !(await ask(
        t('删除「{name}」？', { name: displayName(p) }),
        active
          ? t('将移除这台服务器及保存的登录状态，并重新打开桌面端切回本机。远端数据不会删除。')
          : t('仅删除此电脑上的连接及登录状态，不会删除服务器上的数据。'),
        t('删除'),
        true,
      ))
    )
      return
    if (active) await select('local', p.id)
    else setState(await action<ServerState>('delete', { id: p.id }))
  }
  if (!state)
    return (
      <Card>
        <CardContent>
          {error ? (
            <Alert variant='destructive'>
              {error}
              <Button size='sm' variant='outline' onClick={() => void run('sync', sync)}>
                {t('重试')}
              </Button>
            </Alert>
          ) : (
            <Spinner />
          )}
        </CardContent>
      </Card>
    )
  const base = current?.base || `http://127.0.0.1:${state.localPort}`,
    phase = status?.phase,
    needsLogin = phase === 'login',
    failed = local && (Boolean(status?.failure) || phase === 'failed' || phase === 'stopped'),
    starting = local && !status?.ready && !failed && phase === 'starting',
    offline = phase === 'offline' || phase === 'error'
  const metric = status?.probe?.latencyMs,
    label = current ? displayName(current) : t('本机服务')
  const statusText = failed
    ? t('启动失败')
    : offline
      ? t('连接失败')
      : needsLogin
        ? t('需要登录')
        : status?.ready
          ? local
            ? t('运行中')
            : t('已连接')
          : starting
            ? t('启动中…')
            : t('检测中…')
  const locked = !!busy
  const testCurrent = () =>
    void run('test', async () => {
      await sync()
      window.dispatchEvent(new Event('wb:connection-checked'))
    })
  const auth = (p: ServerEntry) =>
    p.authKind === 'api-key'
      ? `Key ${p.authLabel}`
      : p.authKind === 'admin'
        ? t('管理员 {name}', { name: p.authLabel || '' })
        : t('未登录')
  return (
    <div className='flex min-w-0 flex-col gap-3.5'>
      {error && (
        <Alert variant='destructive' role='alert'>
          {error}
        </Alert>
      )}
      <Card render={<section />}>
        <CardHeader>
          <div className='flex flex-wrap items-center gap-2'>
            <CardTitle>{t('当前连接')}</CardTitle>
            <Badge variant={failed || offline ? 'destructive' : needsLogin ? 'warning' : status?.ready ? 'success' : 'outline'}>
              <BadgeDot />
              {statusText}
              {!local && status?.ready && metric ? ` · ${metric} ms` : ''}
            </Badge>
          </div>
          {current && (
            <CardAction>
              <Button size='sm' variant='outline' disabled={locked} onClick={() => void openRemoteInBrowser()}>
                {t('浏览器打开')}
              </Button>
              <Button size='sm' variant='outline' disabled={locked} onClick={testCurrent}>
                <Icon name='refresh' />
                {t('测试连接')}
              </Button>
              {current.authKind && (
                <Button
                  size='sm'
                  variant='outline'
                  disabled={locked}
                  onClick={() =>
                    void run('logout', async () => {
                      await action('logout')
                      location.reload()
                    })
                  }
                >
                  {t('退出登录')}
                </Button>
              )}
              <Button size='sm' variant='secondary' disabled={locked} onClick={() => void run('switch', () => select('local'))}>
                {t('切回本机')}
              </Button>
            </CardAction>
          )}
        </CardHeader>
        <CardContent className='flex flex-col gap-3'>
          <div className='flex items-center gap-3'>
            <IconBox local={local} active />
            <div className='min-w-0'>
              <div className='flex flex-wrap items-center gap-2'>
                <strong>{label}</strong>
                <small className='font-mono text-muted-foreground'>
                  {local ? `v${state.localVersion}` : status?.probe?.version && `v${status.probe.version}`}
                </small>
                {!local && state.localVersion ? (
                  <Badge variant={status?.probe?.compatibility?.status?.startsWith('client_outdated') ? 'warning' : 'outline'} shape='tag'>
                    {t('客户端 v{version}', { version: state.localVersion })}
                  </Badge>
                ) : null}
                {current?.authKind && <Badge variant='outline'>{auth(current)}</Badge>}
              </div>
              <p className='text-xs text-muted-foreground'>
                {local ? t('界面直接管理本机数据。') : t('本机内置网关已停止，当前管理远端服务器。')}
              </p>
            </div>
          </div>
          {local && failed && (
            <Alert variant='destructive'>
              <AlertTitle>{status?.failure?.label || t('网关启动失败')}</AlertTitle>
              <AlertDescription>
                {status?.failure?.message || t('本地网关启动失败，请检查端口占用或查看运行日志。')}
              </AlertDescription>
            </Alert>
          )}
          {current && (offline || needsLogin) && (
            <Alert variant={offline ? 'destructive' : 'warning'}>
              <AlertTitle>{offline ? t('无法连接到「{name}」', { name: label }) : t('需要登录验证')}</AlertTitle>
              <AlertDescription>
                {status?.detail ||
                  (offline ? t('请确认服务器已启动，且地址和端口可访问。') : t('验证后即可管理远端账号、模型与日志。'))}
              </AlertDescription>
              <div className='mt-2 flex gap-2'>
                {offline ? (
                  <>
                    <Button size='sm' variant='outline' disabled={locked} onClick={testCurrent}>
                      {t('重试连接')}
                    </Button>
                    <Button size='sm' variant='outline' onClick={() => setForm(current)}>
                      {t('修改地址')}
                    </Button>
                  </>
                ) : (
                  <Button size='sm' onClick={() => setLogin(true)}>
                    {t('立即登录')}
                  </Button>
                )}
              </div>
            </Alert>
          )}
          {!local && status?.probe?.compatibility && status.probe.compatibility.severity !== 'none' && (
            <Alert variant={status.probe.compatibility.severity === 'block' ? 'destructive' : 'warning'}>
              <AlertTitle>
                {status.probe.compatibility.status === 'client_outdated_blocking'
                  ? t('桌面客户端版本过旧（最低要求 v{min}）', { min: status.probe.compatibility.minClientVersion || '' })
                  : status.probe.compatibility.status === 'client_outdated'
                    ? t('桌面客户端版本低于当前服务器')
                    : t('当前服务器版本低于桌面客户端')}
              </AlertTitle>
              <AlertDescription>
                {status.probe.compatibility.status.startsWith('client_outdated')
                  ? t('当前桌面客户端 v{client}，服务器 v{server}。建议更新桌面客户端，或直接用浏览器打开服务端网页。', {
                    client: status.probe.compatibility.clientVersion,
                    server: status.probe.compatibility.serverVersion || '',
                  })
                  : t('当前桌面客户端 v{client}，服务器 v{server}。可在「关于与更新」中升级远端服务端。', {
                    client: status.probe.compatibility.clientVersion,
                    server: status.probe.compatibility.serverVersion || '',
                  })}
              </AlertDescription>
              <div className='mt-2 flex flex-wrap gap-2'>
                {status.probe.compatibility.status.startsWith('client_outdated') ? (
                  <>
                    <Button size='sm' onClick={() => openAboutSettings({ startClientUpdate: true })}>
                      {t('更新客户端')}
                    </Button>
                    <Button size='sm' variant='outline' onClick={() => void openRemoteInBrowser()}>
                      {t('用浏览器打开')}
                    </Button>
                  </>
                ) : (
                  <Button size='sm' variant='outline' onClick={() => openAboutSettings()}>
                    {t('去更新服务端')}
                  </Button>
                )}
              </div>
            </Alert>
          )}
          <div className='grid min-w-0 grid-cols-1 gap-2 sm:grid-cols-2'>
            <Address label={t('API 接口地址')} value={`${base}/v1`} />
            <Address label={local ? t('本机网关地址') : t('服务器地址')} value={base} />
          </div>
        </CardContent>
        {!local && <CardFooter>{t('本机专属操作在远端模式下不可用；切回本机后会重新启动本机网关。')}</CardFooter>}
      </Card>
      <Card render={<section />}>
        <CardHeader>
          <div className='flex flex-wrap items-center gap-2'>
            <CardTitle>{t('服务器列表')}</CardTitle>
            <Badge variant='outline' shape='tag'>
              {t('本机 + {n} 台远端', { n: state.servers.length })}
            </Badge>
          </div>
          <CardAction>
            {state.servers.length > 0 && (
              <Button
                size='sm'
                variant='outline'
                disabled={locked}
                onClick={() =>
                  void run('all', async () => {
                    let online = 0
                    for (const p of state.servers) if (await test(p)) online++
                    toast(t('检测完成：{online} / {total} 台远端在线', { online, total: state.servers.length }))
                    await sync()
                  })
                }
              >
                {busy === 'all' ? <Spinner /> : <Icon name='refresh' />}
                {t('检测全部')}
              </Button>
            )}
            <Button size='sm' disabled={locked} onClick={() => setForm(null)}>
              <RowIcon kind='plus' />
              {t('添加服务器')}
            </Button>
          </CardAction>
        </CardHeader>
        <CardContent className='flex flex-col gap-3'>
          <ItemGroup className={grouped}>
            {[{ id: 'local', name: t('本机服务'), base: `http://127.0.0.1:${state.localPort}` }, ...state.servers].map((p) => {
              const home = p.id === 'local',
                active = p.id === state.activeServerId,
                result = results[p.base],
                name = displayName(p)
              return (
                <Item
                  key={p.id}
                  className={`flex-wrap rounded-none px-3.5 py-3 ${active ? 'bg-primary-soft/40' : 'hover:bg-surface-2/60'}`}
                >
                  <ItemMedia>
                    <IconBox local={home} active={active} />
                  </ItemMedia>
                  <ItemContent className='min-w-36'>
                    <ItemTitle className='flex flex-wrap items-center gap-2'>
                      <span className='break-all'>{name}</span>
                      {active ? (
                        <Badge variant={offline ? 'destructive' : needsLogin ? 'warning' : 'success'}>
                          <BadgeDot />
                          {offline ? t('连接断开') : needsLogin ? t('需登录') : t('当前使用')}
                        </Badge>
                      ) : home ? (
                        <Badge variant='outline'>{t('已停止')}</Badge>
                      ) : result?.error ? (
                        <Badge variant='destructive'>{t('离线')}</Badge>
                      ) : result?.probe ? (
                        <Badge variant='outline'>{result.probe.latencyMs} ms</Badge>
                      ) : null}
                    </ItemTitle>
                    <ItemDescription className='break-all'>
                      <code>{p.base}</code> · {home ? (local ? t('免密直连') : t('切回时自动启动本机网关')) : auth(p)}
                      {result?.probe?.version ? ` · v${result.probe.version}` : ''}
                    </ItemDescription>
                  </ItemContent>
                  <ItemActions>
                    {!active && (
                      <Button
                        size='sm'
                        variant='outline'
                        disabled={locked}
                        onClick={() => void run('switch', () => select(p.id))}
                      >
                        {home ? t('切换') : t('连接')}
                      </Button>
                    )}
                    {!home && (
                      <>
                        <Button
                          size='icon-sm'
                          variant='ghost'
                          title={t('测试连接')}
                          aria-label={t('检测 {name}', { name })}
                          disabled={locked}
                          onClick={() =>
                            void run(p.id, async () => {
                              if (active) await sync()
                              else if (!(await test(p))) throw new Error(t('无法连接到「{name}」', { name }))
                            })
                          }
                        >
                          {busy === p.id ? <Spinner /> : <Icon name='refresh' />}
                        </Button>
                        <Button
                          size='icon-sm'
                          variant='ghost'
                          title={t('编辑')}
                          aria-label={t('编辑 {name}', { name })}
                          disabled={locked}
                          onClick={() => setForm(p)}
                        >
                          <RowIcon kind='edit' />
                        </Button>
                        <Button
                          size='icon-sm'
                          variant='ghost'
                          title={t('删除')}
                          aria-label={t('删除 {name}', { name })}
                          disabled={locked}
                          onClick={() => void run('delete', () => remove(p))}
                        >
                          <RowIcon kind='delete' />
                        </Button>
                      </>
                    )}
                  </ItemActions>
                </Item>
              )
            })}
          </ItemGroup>
          {!state.servers.length && (
            <Empty className='rounded-md border border-dashed border-border py-5'>
              <EmptyTitle>{t('还没有添加远端服务器')}</EmptyTitle>
              <EmptyDescription>{t('添加 NAS、Docker 或其他主机上的 Agent2API 地址。')}</EmptyDescription>
            </Empty>
          )}
        </CardContent>
      </Card>
      <Card render={<section />}>
        <CardHeader>
          <CardTitle>{t('启动与连接偏好')}</CardTitle>
        </CardHeader>
        <CardContent>
          <ItemGroup className={grouped}>
            <Pref
              label={t('启动时自动连接上次使用的服务器')}
              hint={
                state.autoConnectLast
                  ? t('若上次使用远端，下次启动将直接连接，不启动本机网关。')
                  : t('每次打开软件时启动并连接本机网关。')
              }
              checked={state.autoConnectLast}
              disabled={locked}
              change={(last) =>
                void run('prefs', async () =>
                  setState(await action('prefs', { autoConnectLast: last, rememberRemoteSession: state.rememberRemoteSession })),
                )
              }
            />
            <Pref
              label={t('记住远端服务器登录状态')}
              hint={t('按服务器分开保存登录状态。关闭后，切换或重启需要重新验证。')}
              checked={state.rememberRemoteSession}
              disabled={locked}
              change={(remember) =>
                void run('prefs', async () =>
                  setState(await action('prefs', { autoConnectLast: state.autoConnectLast, rememberRemoteSession: remember })),
                )
              }
            />
          </ItemGroup>
        </CardContent>
      </Card>
      {form !== undefined && (
        <ServerForm
          entry={form}
          close={() => setForm(undefined)}
          saved={(res, connect, probe) => {
            setForm(undefined)
            setState(res.state)
            const p = res.state.servers.find((s) => s.id === res.id)!
            if (probe) setResults((prev) => ({ ...prev, [p.base]: { probe } }))
            if (res.id === state.activeServerId) {
              location.replace(res.page)
              return
            }
            if (connect) void run('switch', () => select(p.id, undefined, p))
            else toast(t('已保存'))
          }}
        />
      )}
      {login && current && status?.probe && (
        <RemoteLogin entry={current} panel={status.probe.panel} close={() => setLogin(false)} done={() => location.reload()} />
      )}
    </div>
  )
}
