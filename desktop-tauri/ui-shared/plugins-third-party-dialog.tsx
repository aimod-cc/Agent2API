import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  HtmlContent,
  Spinner,
  StatusDot,
  cn,
} from '@ui'
import type { ThirdPartyPrepareResult } from './plugins'
import type { PluginTranslate } from './plugins-store'
import { pluginReleasePageUrl } from './updates'

const CAPABILITY_LABELS: Record<string, string> = {
  'http.v1': '发起白名单内的网络请求',
  'http.timeout.v1': '自定义请求超时',
  'http.account-origin.v1': '按账号配置访问受控域名',
  'websocket.v1': '建立 WebSocket 长连接',
  'chat.stream.v1': '流式对话转发',
  'accounts.cas.v1': '读写该插件的账号凭据',
  'accounts.identity.v1': '读取该插件的账号标识',
  'catalog.v1': '同步与刷新模型目录',
  'catalog.accounts.v1': '按账号拉取可用模型目录',
  'login.forms.v1': '提供登录表单流程',
  'login.interaction.v1': '交互式登录步骤',
  'login.device.v1': '设备码登录流程',
  'login.sms.v1': '短信验证码登录流程',
  'login.sms.alicom4.v1': '短信人机验证（阿里号码认证）',
  'login.captcha.aliyun.v1': '人机验证（阿里云 V2/V3）',
  'login.captcha.geetest.v1': '人机验证（极验三代）',
  'login.captcha.alicom4.v1': '人机验证（阿里号码认证）',
  'login.captcha.tcaptcha.v1': '人机验证（腾讯验证码）',
  'login.captcha.geetest4.v1': '人机验证（极验四代）',
  'login.captcha.yidun.v1': '人机验证（网易易盾）',
  'login.captcha.dingxiang.v1': '人机验证（顶象）',
  'login.captcha.turnstile.v1': '人机验证（Cloudflare Turnstile）',
  'login.captcha.recaptcha.v1': '人机验证（Google reCAPTCHA v2）',
  'login.captcha.hcaptcha.v1': '人机验证（hCaptcha）',
  'login.managed.v1': '托管浏览器登录',
  'login.callback.v1': '本地回调登录',
  'settings.v1': '读写该插件的设置项',
  'settings.schema.v1': '声明可视化设置表单',
  'sessions.v1': '维护短期会话状态',
  'state.v1': '读写该插件独立状态',
  'resources.v1': '大体积内容分片通道',
  'resources.fetch-public.v1': '读取公开图片或附件资源',
  'images.v1': '图片处理与生图能力',
  'tasks.v1': '签到与活动任务执行',
  'checkin.rolling.v1': '滚动签到记录',
  'protocol.convert.v1': '协议格式转换',
  'clock.v1': '读取系统时间',
  'random.v1': '生成安全随机数',
  'locks.v1': '并发互斥锁',
  'errors.v1': '结构化错误上报',
  'collector.fs.v1': '只读白名单目录中的会话文件',
  'collector.sqlite.v1': '只读查询白名单中的本地数据库',
  'runtime.platform.v1': '读取当前操作系统类型',
}

/**
 * 首次安装时直接展示给用户的「值得感知的核心能力」，
 * 其余常规沙箱基础能力（系统时间、随机数、错误上报、超时、分片通道等）收入折叠区，避免刷屏。
 */
const NOTABLE_CAPABILITY_KEYS = new Set<string>([
  'accounts.cas.v1',
  'login.managed.v1',
  'login.callback.v1',
  'login.device.v1',
  'login.sms.v1',
  'http.account-origin.v1',
  'websocket.v1',
  'resources.fetch-public.v1',
  'images.v1',
  'tasks.v1',
  'collector.fs.v1',
  'collector.sqlite.v1',
])

type ThirdPartyPack = ThirdPartyPrepareResult['pack']
type ThirdPartyKind = NonNullable<ThirdPartyPack['kind']>

type MarkdownBridge = {
  wbMarkdown?: { render?: (text: string) => string }
}

export function capabilityDisplayLabel(capability: string, t: PluginTranslate): string {
  const mapped = CAPABILITY_LABELS[capability]
  return mapped ? t(mapped) : capability
}

function renderReleaseNotesHtml(notes: string): string {
  if (typeof window === 'undefined') return ''
  return (window as unknown as MarkdownBridge).wbMarkdown?.render?.(notes) || ''
}

function formatPublishedAt(value?: string | null): string {
  const raw = typeof value === 'string' ? value.trim() : ''
  if (!raw) return ''
  const parsed = Date.parse(raw)
  if (!Number.isFinite(parsed)) return ''
  const date = new Date(parsed)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`
}

function ChevronIcon({ open }: { open: boolean }) {
  return (
    <svg
      width='14'
      height='14'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className={cn('shrink-0 transition-transform duration-150', open && 'rotate-180')}
    >
      <path d='m6 9 6 6 6-6' />
    </svg>
  )
}

function ExternalLinkIcon() {
  return (
    <svg
      width='12'
      height='12'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='shrink-0'
    >
      <path d='M15 3h6v6' />
      <path d='M10 14 21 3' />
      <path d='M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6' />
    </svg>
  )
}

function ShieldNoteIcon() {
  return (
    <svg
      width='13'
      height='13'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.9'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
      className='mt-[2px] shrink-0 text-muted-foreground'
    >
      <path d='M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10' />
      <path d='m9 12 2 2 4-4' />
    </svg>
  )
}

function FullPermissionsDetail({
  pack,
  kind,
  t,
}: {
  pack: ThirdPartyPack
  kind: ThirdPartyKind
  t: PluginTranslate
}) {
  const addedOriginSet = React.useMemo(() => new Set(pack.addedOrigins || []), [pack.addedOrigins])
  const addedRequireSet = React.useMemo(() => new Set(pack.addedRequires || []), [pack.addedRequires])
  const addedRootSet = React.useMemo(() => new Set(pack.addedRoots || []), [pack.addedRoots])
  const addedDomainSet = React.useMemo(() => new Set(pack.addedDomains || []), [pack.addedDomains])

  if (kind === 'local_collector') {
    const roots = pack.allowedRootLabels || []
    return (
      <div className='flex flex-col gap-3 pt-2.5'>
        <div className='flex flex-col gap-1.5'>
          <div className='text-[11.5px] font-medium text-muted-foreground'>
            {t('允许只读访问的本机目录范围（{count}）', { count: roots.length })}
          </div>
          {roots.length > 0 ? (
            <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
              {roots.map(label => {
                const added = addedRootSet.has(label)
                return (
                  <Badge
                    key={label}
                    variant={added ? 'warning' : 'outline'}
                    shape='tag'
                    className='max-w-full break-all font-mono text-[11px] font-normal'
                  >
                    {label}
                    {added ? ` · ${t('新增')}` : ''}
                  </Badge>
                )
              })}
            </div>
          ) : (
            <div className='text-[12px] text-muted-foreground'>{t('未声明本机目录')}</div>
          )}
        </div>
        <div className='flex flex-col gap-1.5'>
          <div className='text-[11.5px] font-medium text-muted-foreground'>
            {t('申请的只读能力（{count}）', { count: pack.requires.length })}
          </div>
          <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
            <Badge variant='success' shape='tag' className='font-normal'>
              {t('彻底断网（禁止联网）')}
            </Badge>
            {pack.requires.map(cap => {
              const added = addedRequireSet.has(cap)
              return (
                <Badge
                  key={cap}
                  variant={added ? 'warning' : 'secondary'}
                  shape='tag'
                  className='font-normal'
                >
                  {capabilityDisplayLabel(cap, t)}
                  {added ? ` · ${t('新增')}` : ''}
                </Badge>
              )
            })}
          </div>
        </div>
      </div>
    )
  }

  if (kind === 'scheduled_task') {
    const domains = pack.domains || []
    return (
      <div className='flex flex-col gap-3 pt-2.5'>
        <div className='flex flex-col gap-1.5'>
          <div className='text-[11.5px] font-medium text-muted-foreground'>
            {t('允许访问的网址白名单（{count}）', { count: domains.length })}
          </div>
          {domains.length > 0 ? (
            <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
              {domains.map(domain => {
                const added = addedDomainSet.has(domain)
                const wildcardAll = domain === '*'
                return (
                  <Badge
                    key={domain}
                    variant={added || wildcardAll ? 'warning' : 'outline'}
                    shape='tag'
                    className='max-w-full break-all font-mono text-[11px] font-normal'
                  >
                    {wildcardAll ? t('*（任意公网域名）') : domain}
                    {added ? ` · ${t('新增')}` : ''}
                  </Badge>
                )
              })}
            </div>
          ) : (
            <div className='text-[12px] text-muted-foreground'>{t('未声明外部联网域名（仅本地纯计算）')}</div>
          )}
        </div>
        <div className='flex flex-wrap gap-1.5'>
          <Badge
            variant={pack.notifyAdded ? 'warning' : pack.declaresNotify ? 'secondary' : 'outline'}
            shape='tag'
            className='font-normal'
          >
            {pack.declaresNotify ? t('申请发送系统通知') : t('不发送系统通知')}
            {pack.notifyAdded ? ` · ${t('新增')}` : ''}
          </Badge>
          <Badge variant='outline' shape='tag' className='font-normal'>
            {t('{fields} 个输入项 · {actions} 个按钮', {
              fields: pack.fieldsCount ?? 0,
              actions: pack.actionsCount ?? 0,
            })}
          </Badge>
        </div>
      </div>
    )
  }

  return (
    <div className='flex flex-col gap-3 pt-2.5'>
      <div className='flex flex-col gap-1.5'>
        <div className='text-[11.5px] font-medium text-muted-foreground'>
          {t('允许访问的网络域名（{count}）', { count: pack.origins.length })}
        </div>
        {pack.origins.length > 0 ? (
          <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
            {pack.origins.map(origin => {
              const added = addedOriginSet.has(origin)
              return (
                <Badge
                  key={origin}
                  variant={added ? 'warning' : 'outline'}
                  shape='tag'
                  className='max-w-full break-all font-mono text-[11px] font-normal'
                >
                  {origin}
                  {added ? ` · ${t('新增')}` : ''}
                </Badge>
              )
            })}
          </div>
        ) : (
          <div className='text-[12px] text-muted-foreground'>{t('未申请外部网络访问')}</div>
        )}
      </div>
      <div className='flex flex-col gap-1.5'>
        <div className='text-[11.5px] font-medium text-muted-foreground'>
          {t('全部沙箱能力声明（{count}）', { count: pack.requires.length })}
        </div>
        {pack.requires.length > 0 ? (
          <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
            {pack.requires.map(cap => {
              const added = addedRequireSet.has(cap)
              return (
                <Badge
                  key={cap}
                  variant={added ? 'warning' : 'secondary'}
                  shape='tag'
                  className='font-normal'
                >
                  {capabilityDisplayLabel(cap, t)}
                  {added ? ` · ${t('新增')}` : ''}
                </Badge>
              )
            })}
          </div>
        ) : (
          <div className='text-[12px] text-muted-foreground'>{t('未申请额外宿主能力')}</div>
        )}
      </div>
    </div>
  )
}

function permissionsSummaryLine(pack: ThirdPartyPack, kind: ThirdPartyKind, t: PluginTranslate): string {
  if (kind === 'local_collector') {
    return t('彻底断网 · 沿用 {roots} 个只读目录与 {caps} 项能力', {
      roots: pack.allowedRootLabels?.length ?? 0,
      caps: pack.requires.length,
    })
  }
  if (kind === 'scheduled_task') {
    const domains = pack.domains?.length ?? 0
    return pack.declaresNotify
      ? t('沿用 {domains} 个网址白名单 · 含系统通知', { domains })
      : t('沿用 {domains} 个网址白名单', { domains })
  }
  return t('沿用已授权的 {origins} 个联网域名与 {caps} 项沙箱能力', {
    origins: pack.origins.length,
    caps: pack.requires.length,
  })
}

function sandboxFootnote(kind: ThirdPartyKind, t: PluginTranslate): string {
  if (kind === 'local_collector') {
    return t('离线断网沙箱运行，仅可只读白名单目录；第三方代码未经官方逐行审计。')
  }
  if (kind === 'scheduled_task') {
    return t('隔离脚本沙箱运行，禁止读写本机文件或访问内网；第三方代码未经官方逐行审计。')
  }
  return t('隔离沙箱运行，无法读写本机文件或执行系统命令；第三方代码未经官方逐行审计。')
}

export function ThirdPartyPermissionsBody({
  preview,
  onOpenExternal,
  t,
}: {
  preview: ThirdPartyPrepareResult
  onOpenExternal?: (url: string) => void
  t: PluginTranslate
}) {
  const pack = preview.pack
  const kind: ThirdPartyKind = pack.kind ?? 'provider'
  const isUpdate = Boolean(pack.previousVersion)
  const [permOpen, setPermOpen] = React.useState(false)

  React.useEffect(() => {
    setPermOpen(false)
  }, [preview.token, pack.id, pack.version, pack.previousVersion])

  const kindLabel = kind === 'local_collector'
    ? t('本机采集')
    : kind === 'scheduled_task'
      ? t('定时任务')
      : t('提供商')

  const releasePageUrl = React.useMemo(
    () => pluginReleasePageUrl(pack.releasePage) || pluginReleasePageUrl(pack.homepage),
    [pack.releasePage, pack.homepage],
  )
  const notesRaw = pack.releaseNotes?.trim() || ''
  const notesHtml = React.useMemo(() => (notesRaw ? renderReleaseNotesHtml(notesRaw) : ''), [notesRaw])
  const publishedDate = React.useMemo(() => formatPublishedAt(pack.publishedAt), [pack.publishedAt])

  const handleNotesClick = React.useCallback((event: React.MouseEvent<HTMLElement>) => {
    if (!onOpenExternal) return
    const target = event.target as HTMLElement | null
    const trigger = target?.closest?.('[data-external]') as HTMLElement | null
    if (!trigger) return
    event.preventDefault()
    const href = trigger.dataset.external || ''
    if (href) onOpenExternal(href)
  }, [onOpenExternal])

  const addedItems = React.useMemo(() => {
    const list: Array<{ text: string; mono?: boolean }> = []
    ;(pack.addedOrigins || []).forEach(origin => list.push({ text: origin, mono: true }))
    ;(pack.addedRoots || []).forEach(root => list.push({ text: root, mono: true }))
    ;(pack.addedDomains || []).forEach(domain => list.push({
      text: domain === '*' ? t('*（任意公网域名）') : domain,
      mono: true,
    }))
    if (pack.notifyAdded) list.push({ text: t('发送系统通知') })
    ;(pack.addedRequires || []).forEach(cap => list.push({ text: capabilityDisplayLabel(cap, t) }))
    return list
  }, [pack.addedOrigins, pack.addedRoots, pack.addedDomains, pack.notifyAdded, pack.addedRequires, t])

  const notableCaps = React.useMemo(
    () => pack.requires.filter(cap => NOTABLE_CAPABILITY_KEYS.has(cap)),
    [pack.requires],
  )
  const routineCaps = React.useMemo(
    () => pack.requires.filter(cap => !NOTABLE_CAPABILITY_KEYS.has(cap)),
    [pack.requires],
  )

  return (
    <>
      {/* 1. 紧凑身份栏：名称 + 签名标识 + 版本跃迁 + 来源/仓库 */}
      <div className='flex flex-col gap-1.5 rounded-lg border border-hairline bg-surface px-3.5 py-3'>
        <div className='flex flex-wrap items-center justify-between gap-2'>
          <div className='flex min-w-0 items-center gap-2'>
            <span className='truncate text-[14.5px] font-semibold text-foreground'>{pack.name}</span>
            <Badge variant={pack.signed ? 'success' : 'secondary'} shape='tag' className='text-[11px]'>
              {pack.signed ? t('官方签名') : t('非官方')}
            </Badge>
            {pack.prerelease ? (
              <Badge variant='warning' shape='tag' className='text-[11px]'>{t('beta 版')}</Badge>
            ) : null}
          </div>
          <div className='flex shrink-0 items-center gap-1.5 font-mono text-[12px]'>
            {isUpdate ? (
              <>
                <span className='text-muted-foreground'>v{pack.previousVersion}</span>
                <span className='text-muted-foreground/70' aria-hidden='true'>→</span>
                <Badge variant='brand' shape='tag' className='font-mono text-[11.5px]'>
                  v{pack.version}
                </Badge>
              </>
            ) : (
              <Badge variant='outline' shape='tag' className='font-mono text-[11.5px]'>
                v{pack.version}
              </Badge>
            )}
          </div>
        </div>

        <div className='flex flex-wrap items-center gap-x-2 gap-y-1 text-[12px] text-muted-foreground'>
          <span>{kindLabel}</span>
          <span aria-hidden='true'>·</span>
          <span>{preview.sourceLabel}</span>
          {pack.repository ? (
            <>
              <span aria-hidden='true'>·</span>
              {onOpenExternal && pack.homepage ? (
                <button
                  type='button'
                  className='inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-[12px] text-primary underline-offset-2 hover:underline'
                  onClick={() => onOpenExternal(pack.homepage!)}
                >
                  <span>{pack.repository}</span>
                  <ExternalLinkIcon />
                </button>
              ) : (
                <span>{pack.repository}</span>
              )}
            </>
          ) : null}
        </div>

        {!isUpdate && pack.description ? (
          <p className='m-0 mt-1 text-[12px] leading-relaxed text-subtle'>{pack.description}</p>
        ) : null}
      </div>

      {/* 2. 更新态第一主角：更新日志 */}
      {isUpdate ? (
        <div className='flex flex-col gap-2 rounded-lg border border-hairline bg-surface/50 px-3.5 py-3'>
          <div className='flex items-center justify-between gap-2'>
            <div className='flex items-center gap-2'>
              <span className='text-[12.5px] font-semibold text-foreground'>{t('更新日志')}</span>
              {publishedDate ? (
                <span className='text-[11.5px] text-muted-foreground tabular-nums'>{publishedDate}</span>
              ) : null}
            </div>
            {onOpenExternal && releasePageUrl ? (
              <button
                type='button'
                className='inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-[11.5px] text-muted-foreground transition-colors hover:text-primary'
                onClick={() => onOpenExternal(releasePageUrl)}
              >
                <span>{t('完整发布页')}</span>
                <ExternalLinkIcon />
              </button>
            ) : null}
          </div>

          {notesRaw ? (
            <div
              className='max-h-[220px] overflow-y-auto overscroll-contain pr-1'
              onClick={handleNotesClick}
            >
              {notesHtml ? (
                <HtmlContent className='md-body text-[12.5px]' html={notesHtml} />
              ) : (
                <div className='whitespace-pre-wrap text-[12.5px] leading-relaxed text-foreground/90'>
                  {notesRaw}
                </div>
              )}
            </div>
          ) : (
            <div className='flex items-center justify-between gap-2 py-0.5 text-[12px] text-muted-foreground'>
              <span>{t('作者未在本次发布中填写更新日志。')}</span>
              {onOpenExternal && releasePageUrl ? (
                <button
                  type='button'
                  className='shrink-0 cursor-pointer border-0 bg-transparent p-0 text-[12px] text-primary hover:underline'
                  onClick={() => onOpenExternal(releasePageUrl)}
                >
                  {t('去仓库查看')}
                </button>
              ) : null}
            </div>
          )}
        </div>
      ) : null}

      {/* 3. 权限区块：区分「更新新增」「更新无变化」「首次安装」 */}
      {isUpdate ? (
        pack.permissionsExpanded && addedItems.length > 0 ? (
          <div className='flex flex-col gap-2.5 rounded-lg border border-warning/35 bg-warning/8 px-3.5 py-3'>
            <div className='flex items-start justify-between gap-2'>
              <div className='flex items-center gap-2'>
                <StatusDot variant='warning' />
                <span className='text-[12.5px] font-semibold text-foreground'>
                  {t('本次更新新增了 {count} 项权限', { count: addedItems.length })}
                </span>
              </div>
              <Badge variant='warning' shape='tag' className='text-[10.5px]'>{t('请核对')}</Badge>
            </div>

            <div className='flex flex-wrap gap-1.5'>
              {addedItems.map((item, idx) => (
                <Badge
                  key={`${item.text}-${idx}`}
                  variant='warning'
                  shape='tag'
                  className={cn(
                    'max-w-full break-all font-normal',
                    item.mono ? 'font-mono text-[11px]' : 'text-[11.5px]',
                  )}
                >
                  + {item.text}
                </Badge>
              ))}
            </div>

            <Collapsible open={permOpen} onOpenChange={setPermOpen}>
              <CollapsibleTrigger
                render={
                  <button
                    type='button'
                    className='flex w-full cursor-pointer items-center justify-between border-0 border-t border-warning/20 bg-transparent pt-2 text-left text-[11.5px] text-muted-foreground transition-colors hover:text-foreground'
                  />
                }
              >
                <span>{t('查看全部已声明权限（含原有权限）')}</span>
                <ChevronIcon open={permOpen} />
              </CollapsibleTrigger>
              <CollapsibleContent>
                <FullPermissionsDetail pack={pack} kind={kind} t={t} />
              </CollapsibleContent>
            </Collapsible>
          </div>
        ) : (
          <Collapsible
            open={permOpen}
            onOpenChange={setPermOpen}
            className='rounded-lg border border-hairline bg-surface/40 px-3.5 py-2.5'
          >
            <CollapsibleTrigger
              render={
                <button
                  type='button'
                  className='flex w-full cursor-pointer items-center justify-between gap-2 border-0 bg-transparent p-0 text-left'
                />
              }
            >
              <div className='flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5'>
                <StatusDot variant='success' />
                <span className='text-[12.5px] font-medium text-foreground'>{t('权限无变化')}</span>
                <span className='truncate text-[11.5px] text-muted-foreground'>
                  {permissionsSummaryLine(pack, kind, t)}
                </span>
              </div>
              <span className='inline-flex shrink-0 items-center gap-1 text-[11.5px] text-muted-foreground'>
                <span>{permOpen ? t('收起') : t('查看')}</span>
                <ChevronIcon open={permOpen} />
              </span>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <div className='mt-2 border-t border-hairline'>
                <FullPermissionsDetail pack={pack} kind={kind} t={t} />
              </div>
            </CollapsibleContent>
          </Collapsible>
        )
      ) : kind === 'provider' ? (
        <div className='flex flex-col gap-3 rounded-lg border border-hairline bg-surface/50 px-3.5 py-3'>
          <div className='flex flex-col gap-1.5'>
            <div className='text-[12px] font-semibold text-foreground'>
              {t('允许访问的网络域名（{count}）', { count: pack.origins.length })}
            </div>
            {pack.origins.length > 0 ? (
              <div className='flex max-h-[120px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
                {pack.origins.map(origin => (
                  <Badge
                    key={origin}
                    variant='outline'
                    shape='tag'
                    className='max-w-full break-all font-mono text-[11px] font-normal'
                  >
                    {origin}
                  </Badge>
                ))}
              </div>
            ) : (
              <div className='text-[12px] text-muted-foreground'>{t('未申请外部网络访问')}</div>
            )}
          </div>

          <div className='flex flex-col gap-1.5 border-t border-hairline pt-2.5'>
            <div className='text-[12px] font-semibold text-foreground'>{t('核心权限概览')}</div>
            {notableCaps.length > 0 ? (
              <div className='flex flex-wrap gap-1.5'>
                {notableCaps.map(cap => (
                  <Badge key={cap} variant='secondary' shape='tag' className='font-normal'>
                    {capabilityDisplayLabel(cap, t)}
                  </Badge>
                ))}
              </div>
            ) : (
              <div className='text-[12px] text-muted-foreground'>
                {pack.requires.length > 0 ? t('仅使用常规沙箱基础能力') : t('未申请额外宿主能力')}
              </div>
            )}

            {routineCaps.length > 0 ? (
              <Collapsible open={permOpen} onOpenChange={setPermOpen} className='mt-0.5'>
                <CollapsibleTrigger
                  render={
                    <button
                      type='button'
                      className='inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-[11.5px] text-muted-foreground transition-colors hover:text-foreground'
                    />
                  }
                >
                  <span>
                    {permOpen
                      ? t('收起常规基础能力')
                      : t('查看其余 {count} 项常规沙箱基础能力', { count: routineCaps.length })}
                  </span>
                  <ChevronIcon open={permOpen} />
                </CollapsibleTrigger>
                <CollapsibleContent>
                  <div className='mt-2 flex max-h-[120px] flex-wrap gap-1.5 overflow-y-auto pr-1'>
                    {routineCaps.map(cap => (
                      <Badge key={cap} variant='outline' shape='tag' className='font-normal text-muted-foreground'>
                        {capabilityDisplayLabel(cap, t)}
                      </Badge>
                    ))}
                  </div>
                </CollapsibleContent>
              </Collapsible>
            ) : null}
          </div>
        </div>
      ) : (
        <div className='rounded-lg border border-hairline bg-surface/50 px-3.5 pb-3 pt-0.5'>
          <FullPermissionsDetail pack={pack} kind={kind} t={t} />
        </div>
      )}

      {/* 4. 轻量安全底注 */}
      <div className='flex items-start gap-2 px-0.5 text-[11.5px] leading-relaxed text-muted-foreground'>
        <ShieldNoteIcon />
        <span>{sandboxFootnote(kind, t)}</span>
      </div>
    </>
  )
}

export function ThirdPartyInstallPreviewDialog({
  open,
  loading,
  submitting,
  error,
  preview,
  onConfirm,
  onClose,
  onOpenExternal,
  t,
}: {
  open: boolean
  loading: boolean
  submitting: boolean
  error: string
  preview: ThirdPartyPrepareResult | null
  onConfirm: () => void
  onClose: () => void
  onOpenExternal?: (url: string) => void
  t: PluginTranslate
}) {
  const pack = preview?.pack
  const isUpdate = Boolean(pack?.previousVersion)

  return (
    <Dialog open={open} onOpenChange={next => { if (!next && !submitting) onClose() }}>
      <DialogContent className='max-w-[540px] text-foreground'>
        <DialogHeader>
          <DialogTitle>
            {isUpdate ? t('更新第三方插件') : t('安装第三方插件')}
          </DialogTitle>
        </DialogHeader>
        <DialogBody className='gap-3.5 text-[13px]'>
          {loading ? (
            <div className='flex items-center gap-2.5 py-6 text-subtle'>
              <Spinner className='size-4' />
              <span>{t('正在下载并校验沙箱插件包，读取权限声明…')}</span>
            </div>
          ) : error ? (
            <Alert variant='destructive'>{error}</Alert>
          ) : preview ? (
            <ThirdPartyPermissionsBody preview={preview} onOpenExternal={onOpenExternal} t={t} />
          ) : null}
        </DialogBody>
        <DialogFooter>
          <span className='flex-1' />
          <Button variant='outline' disabled={submitting} onClick={onClose}>{t('取消')}</Button>
          {pack && !loading && !error ? (
            <Button disabled={submitting} onClick={onConfirm}>
              {submitting ? (
                <>
                  <Spinner className='size-3.5' />
                  <span>{isUpdate ? t('正在更新…') : t('正在安装…')}</span>
                </>
              ) : (
                isUpdate ? t('确认更新') : t('确认安装')
              )}
            </Button>
          ) : null}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

