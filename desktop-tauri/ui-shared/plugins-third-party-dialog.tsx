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
}

export function capabilityDisplayLabel(capability: string, t: PluginTranslate): string {
  const mapped = CAPABILITY_LABELS[capability]
  return mapped ? t(mapped) : capability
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
  const addedOriginSet = React.useMemo(() => new Set(pack?.addedOrigins || []), [pack?.addedOrigins])
  const addedRequireSet = React.useMemo(() => new Set(pack?.addedRequires || []), [pack?.addedRequires])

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
          ) : pack && preview ? (
            <>
              <div className='flex flex-col gap-1.5 rounded-md border border-hairline bg-surface p-3'>
                <div className='flex flex-wrap items-center gap-2'>
                  <span className='text-[14px] font-semibold text-foreground'>{pack.name}</span>
                  <Badge variant='outline' shape='tag'>{preview.sourceLabel}</Badge>
                  <Badge variant={pack.signed ? 'success' : 'warning'} shape='tag'>
                    {pack.signed ? t('官方签名') : t('第三方未签名')}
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
                  {t('本次更新新增了联网白名单或宿主能力，请仔细核对下方标注「新增」的权限后再确认。')}
                </Alert>
              ) : null}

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
