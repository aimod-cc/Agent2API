import * as React from 'react'
import {
  Alert, Badge, Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle, Spinner,
} from '@ui'
import type { ThirdPartyPrepareResult } from './plugins'
import type { PluginTranslate } from './plugins-store'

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

export function capabilityDisplayLabel(capability: string, t: PluginTranslate): string {
  const mapped = CAPABILITY_LABELS[capability]
  return mapped ? t(mapped) : capability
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
  const kind = pack.kind ?? 'provider'
  const isUpdate = Boolean(pack.previousVersion)
  const addedOriginSet = React.useMemo(() => new Set(pack.addedOrigins || []), [pack.addedOrigins])
  const addedRequireSet = React.useMemo(() => new Set(pack.addedRequires || []), [pack.addedRequires])
  const addedRootSet = React.useMemo(() => new Set(pack.addedRoots || []), [pack.addedRoots])
  const addedDomainSet = React.useMemo(() => new Set(pack.addedDomains || []), [pack.addedDomains])

  const kindLabel = kind === 'local_collector'
    ? t('本机采集')
    : kind === 'scheduled_task'
      ? t('定时任务')
      : t('提供商')

  return (
    <>
      <div className='flex flex-col gap-1.5 rounded-md border border-hairline bg-surface p-3'>
        <div className='flex flex-wrap items-center gap-1.5'>
          <span className='text-[14px] font-semibold text-foreground'>{pack.name}</span>
          <Badge variant='secondary' shape='tag'>{kindLabel}</Badge>
          <Badge variant='outline' shape='tag'>{preview.sourceLabel}</Badge>
          <Badge variant={pack.signed ? 'success' : 'secondary'} shape='tag'>
            {pack.signed ? t('官方签名') : t('非官方出品')}
          </Badge>
        </div>
        <div className='flex flex-wrap items-center gap-x-2 gap-y-1 text-[12px] text-muted-foreground'>
          <span>
            {pack.previousVersion
              ? `v${pack.previousVersion} → v${pack.version}`
              : `v${pack.version}`}
          </span>
          {pack.repository ? (
            <>
              <span aria-hidden='true'>·</span>
              {onOpenExternal && pack.homepage ? (
                <button
                  type='button'
                  className='cursor-pointer border-0 bg-transparent p-0 text-[12px] text-primary underline-offset-2 hover:underline'
                  onClick={() => onOpenExternal(pack.homepage!)}
                >
                  {pack.repository}
                </button>
              ) : (
                <span>{pack.repository}</span>
              )}
            </>
          ) : null}
        </div>
        {pack.description ? (
          <p className='m-0 mt-1 text-[12px] leading-relaxed text-subtle'>{pack.description}</p>
        ) : null}
      </div>

      {isUpdate && pack.permissionsExpanded ? (
        <Alert variant='warning'>
          {kind === 'local_collector'
            ? t('本次更新新增了本机读取目录或只读能力，请仔细核对下方标注「新增」的权限后再确认。')
            : kind === 'scheduled_task'
              ? t('本次更新新增了访问域名或系统通知权限，请仔细核对下方标注「新增」的权限后再确认。')
              : t('本次更新新增了联网白名单或宿主能力，请仔细核对下方标注「新增」的权限后再确认。')}
        </Alert>
      ) : null}

      {kind === 'local_collector' ? (
        <>
          <div className='flex flex-col gap-1.5'>
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('允许只读访问的本机目录范围（{count}）', { count: pack.allowedRootLabels?.length ?? 0 })}
            </div>
            {pack.allowedRootLabels && pack.allowedRootLabels.length > 0 ? (
              <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface/60 p-2.5'>
                {pack.allowedRootLabels.map(label => {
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
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('申请的只读能力（{count}）', { count: pack.requires.length })}
            </div>
            <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface/60 p-2.5'>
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

          <Alert>
            {t('该插件运行在离线断网沙箱中，不能发起网络请求或修改文件，仅能只读读取以上目录内的本地记录；但第三方代码未经官方逐行审计，请确认来源可信后再继续。')}
          </Alert>
        </>
      ) : kind === 'scheduled_task' ? (
        <>
          <div className='flex flex-col gap-1.5'>
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('允许访问的网址白名单（{count}）', { count: pack.domains?.length ?? 0 })}
            </div>
            {pack.domains && pack.domains.length > 0 ? (
              <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface/60 p-2.5'>
                {pack.domains.map(domain => {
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

          <div className='flex flex-col gap-1.5'>
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('沙箱能力与界面声明')}
            </div>
            <div className='flex flex-wrap gap-1.5 rounded-md border border-hairline bg-surface/60 p-2.5'>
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

          <Alert>
            {t('该定时任务运行在隔离脚本沙箱中，无法读写本机任意文件、执行系统命令或访问内网；但会按以上白名单发起联网请求或推送通知，请确认来源可信后再继续。')}
          </Alert>
        </>
      ) : (
        <>
          <div className='flex flex-col gap-1.5'>
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('允许访问的网络域名（{count}）', { count: pack.origins.length })}
            </div>
            {pack.origins.length > 0 ? (
              <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface/60 p-2.5'>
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
            <div className='text-[12.5px] font-medium text-foreground'>
              {t('申请的沙箱能力（{count}）', { count: pack.requires.length })}
            </div>
            {pack.requires.length > 0 ? (
              <div className='flex max-h-[140px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface/60 p-2.5'>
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

          <Alert>
            {t('该插件运行在隔离沙箱中，不能读写本机任意文件或执行系统命令，联网被严格限制在上述域名内；但第三方代码未经官方逐行审计，请确认来源可信后再继续。')}
          </Alert>
        </>
      )}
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
            {isUpdate ? t('确认更新第三方插件') : t('确认安装第三方插件')}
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
              {submitting
                ? t('正在提交…')
                : isUpdate ? t('确认更新') : t('确认安装')}
            </Button>
          ) : null}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
