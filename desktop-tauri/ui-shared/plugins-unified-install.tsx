import * as React from 'react'
import {
  Alert, AlertDialog, AlertDialogBody, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle, Button, Dialog, DialogBody,
  DialogContent, DialogFooter, DialogHeader, DialogTitle, Progress, SegmentedControl,
} from '@ui'
import type { PluginOperation, ScriptPluginsState } from './plugins'
import type { PluginRequest } from './plugins-batch-runner'
import { summarizeFileInstall, type LocalFileState, type PluginFileInstallModel } from './plugins-file-install'
import { PluginLocalInstallPanel } from './plugins-local-install-panel'
import { PluginRemoteInstallPanel, usePluginRemoteInstall } from './plugins-remote-install'
import type { PluginTranslate } from './plugins-store'

export type UnifiedInstallTab = 'file' | 'remote'
export type UnifiedInstallTarget = 'server' | 'client'

type PendingLocalAction = 'install' | 'retry'

export function UnifiedPluginInstallDialog({
  fileModel,
  initialTab = 'file',
  tabRequest = 0,
  installTarget = 'server',
  onInstallTargetChange,
  remoteServerName,
  maxPackBytes,
  maxScriptPackBytes,
  onPickLocalFolder,
  request,
  scripts,
  disabled,
  onStartedThirdParty,
  onTaskPluginInstalled,
  onCollectorInstalled,
  onRefresh,
  onSourceAdded,
  onOpenScheduledTasks,
  onOpenLocalDirect,
  onOpenExternal,
  t,
}: {
  fileModel: PluginFileInstallModel
  initialTab?: UnifiedInstallTab
  tabRequest?: number
  installTarget?: UnifiedInstallTarget
  onInstallTargetChange?: (next: UnifiedInstallTarget) => void
  remoteServerName?: string
  maxPackBytes: number
  maxScriptPackBytes?: number
  onPickLocalFolder?: (currentPath?: string) => Promise<string | null>
  request: PluginRequest
  scripts?: ScriptPluginsState | null
  disabled: boolean
  onStartedThirdParty?: (operation: PluginOperation) => void
  onTaskPluginInstalled?: () => Promise<void> | void
  onCollectorInstalled?: () => Promise<void> | void
  onRefresh: () => Promise<void>
  onSourceAdded?: () => Promise<void> | void
  onOpenScheduledTasks?: () => void
  onOpenLocalDirect?: () => void
  onOpenExternal?: (url: string) => void
  t: PluginTranslate
}) {
  const [tab, setTab] = React.useState<UnifiedInstallTab>(initialTab)
  const [confirmAction, setConfirmAction] = React.useState<PendingLocalAction | null>(null)
  const cancelConfirmRef = React.useRef<HTMLButtonElement>(null)
  const lastTabRequest = React.useRef(tabRequest)

  const remoteModel = usePluginRemoteInstall({
    request,
    scripts,
    disabled,
    onStartedThirdParty,
    onTaskPluginInstalled,
    onCollectorInstalled,
    onRefresh,
    onSourceAdded,
    onCompleted: () => {
      fileModel.close()
    },
    t,
  })

  React.useEffect(() => {
    if (tabRequest !== lastTabRequest.current) {
      lastTabRequest.current = tabRequest
      if (!fileModel.running && !remoteModel.busy) {
        setTab(initialTab)
      }
    }
  }, [tabRequest, initialTab, fileModel.running, remoteModel.busy])

  React.useEffect(() => {
    if (!fileModel.open) {
      setConfirmAction(null)
      remoteModel.reset()
    }
  }, [fileModel.open, remoteModel.reset])

  const lastTargetRef = React.useRef(installTarget)
  React.useEffect(() => {
    if (lastTargetRef.current !== installTarget) {
      lastTargetRef.current = installTarget
      setConfirmAction(null)
      remoteModel.reset()
    }
  }, [installTarget, remoteModel.reset])

  const { ready, failed, succeeded, done, total, current, unconfirmed } = summarizeFileInstall(fileModel.results)
  const installedTaskPlugins = fileModel.results.some(item => item.state === 'installed' && item.preview?.kind === 'task_script')
  const installedCollectors = fileModel.results.some(item => item.state === 'installed' && item.preview?.kind === 'local_collector')
  const tabLocked = fileModel.running || remoteModel.busy

  const pendingConfirmHasScriptPath = React.useMemo(() => {
    if (!confirmAction) return false
    const targetState: LocalFileState = confirmAction === 'retry' ? 'failed' : 'ready'
    return fileModel.results.some(
      item => item.state === targetState
        && (item.preview?.kind === 'script_local_path' || item.preview?.kind === 'script_archive'),
    )
  }, [confirmAction, fileModel.results])

  const requestLocalStart = (action: PendingLocalAction) => {
    const targetState: LocalFileState = action === 'retry' ? 'failed' : 'ready'
    const needsConfirm = fileModel.results.some(
      item => item.state === targetState && (
        item.preview?.signed === false
        || item.preview?.kind === 'script_local_path'
        || item.preview?.kind === 'script_archive'
      ),
    )
    if (needsConfirm) {
      setConfirmAction(action)
      return
    }
    void fileModel.start(action === 'retry')
  }

  const confirmLocalStart = () => {
    if (!confirmAction) return
    const retry = confirmAction === 'retry'
    setConfirmAction(null)
    void fileModel.start(retry)
  }

  const handleClose = () => {
    if (remoteModel.step === 'submitting') return
    remoteModel.reset()
    fileModel.close()
  }

  const hasLocalRows = tab === 'file' && fileModel.results.length > 0

  return (
    <Dialog
      open={fileModel.open}
      onOpenChange={(next, details) => {
        if (next) fileModel.setOpen(true)
        else if (confirmAction !== null || remoteModel.step === 'submitting') details.cancel()
        else handleClose()
      }}
    >
      <DialogContent
        className={
          hasLocalRows
            ? 'flex h-[min(700px,calc(100vh-48px))] w-[min(740px,calc(100vw-32px))] flex-col text-foreground'
            : 'flex max-h-[min(700px,calc(100vh-48px))] w-[min(660px,calc(100vw-32px))] flex-col text-foreground'
        }
      >
        <DialogHeader className='shrink-0'>
          <div className='min-w-0'>
            <DialogTitle>{t('安装插件')}</DialogTitle>
            <p className='m-0 mt-1 text-xs text-muted-foreground'>
              {installTarget === 'client'
                ? t('安装到当前电脑（仅支持本机采集插件），采集后自动同步到远程服务器')
                : t('统一支持提供商、定时任务与本机采集插件，自动识别类型并展示权限')}
            </p>
          </div>
        </DialogHeader>

        <div className='flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-hairline px-5 py-2.5'>
          <SegmentedControl<UnifiedInstallTab>
            aria-label={t('选择安装方式')}
            value={tab}
            onValueChange={next => {
              if (!tabLocked) setTab(next)
            }}
            options={[
              { value: 'file', label: t('本地文件'), count: fileModel.results.length > 0 ? fileModel.results.length : undefined },
              { value: 'remote', label: t('在线地址') },
            ]}
          />
          {onInstallTargetChange ? (
            <SegmentedControl<UnifiedInstallTarget>
              aria-label={t('选择安装位置')}
              value={installTarget}
              onValueChange={next => {
                if (!tabLocked) onInstallTargetChange(next)
              }}
              options={[
                { value: 'server', label: remoteServerName ? t('远程 · {name}', { name: remoteServerName }) : t('远程服务器') },
                { value: 'client', label: t('当前电脑') },
              ]}
            />
          ) : null}
        </div>

        <DialogBody className='min-h-0 flex-1 gap-3 overflow-y-auto'>
          {tab === 'file' ? (
            <PluginLocalInstallPanel
              model={fileModel}
              maxPackBytes={maxPackBytes}
              maxScriptPackBytes={maxScriptPackBytes}
              scriptsAvailable={Boolean(scripts)}
              onPickLocalFolder={onPickLocalFolder}
              t={t}
            />
          ) : (
            <PluginRemoteInstallPanel
              model={remoteModel}
              scripts={scripts}
              disabled={disabled}
              onOpenExternal={onOpenExternal}
              t={t}
            />
          )}
        </DialogBody>

        <DialogFooter className='shrink-0 flex-wrap'>
          {tab === 'file' ? (
            <>
              <div className='mr-auto min-w-[160px] text-xs text-muted-foreground'>
                {fileModel.phase === 'running' ? (
                  <>
                    <p className='m-0 mb-1.5'>{current?.preview?.name || current?.fileName} · {done}/{total}</p>
                    <Progress value={done} max={Math.max(1, total)} aria-label={t('插件安装进度')} />
                  </>
                ) : fileModel.phase === 'done' ? (
                  t('安装结束：{done} 个完成，{failed} 个失败', { done: succeeded, failed })
                ) : fileModel.phase === 'preparing' ? (
                  t('正在校验文件内容…')
                ) : ready > 0 ? (
                  t('待安装 {count} 项 · 单项失败不会中断其余项', { count: ready })
                ) : (
                  t('支持多选，账号和原有设置均保留')
                )}
              </div>
              <Button type='button' variant='outline' onClick={handleClose}>
                {fileModel.installing ? t('收起') : fileModel.phase === 'done' ? t('完成') : t('取消')}
              </Button>
              {fileModel.phase === 'done' && installedTaskPlugins && onOpenScheduledTasks ? (
                <Button type='button' variant='outline' onClick={onOpenScheduledTasks}>{t('前往定时任务')}</Button>
              ) : null}
              {fileModel.phase === 'done' && installedCollectors && onOpenLocalDirect ? (
                <Button type='button' variant='outline' onClick={onOpenLocalDirect}>{t('前往本机直连采集')}</Button>
              ) : null}
              {!fileModel.running && failed > 0 && !unconfirmed ? (
                <Button type='button' variant='outline' onClick={() => requestLocalStart('retry')}>{t('重试失败项')}</Button>
              ) : null}
              {!fileModel.running && ready > 0 && !unconfirmed ? (
                <Button type='button' onClick={() => requestLocalStart('install')}>
                  {t('开始安装（{count}）', { count: ready })}
                </Button>
              ) : null}
            </>
          ) : (
            <>
              <span className='mr-auto text-xs text-muted-foreground'>
                {remoteModel.preview?.kind === 'wasm'
                  ? remoteModel.preview.data.pack.kind === 'local_collector'
                    ? t('请核对声明的本机目录与权限后确认')
                    : remoteModel.preview.data.pack.kind === 'scheduled_task'
                      ? t('请核对域名白名单与通知权限后确认')
                      : t('请核对联网域名与沙箱能力后确认')
                  : remoteModel.preview?.kind === 'script'
                    ? t('脚本插件非安全沙箱，确认信任后继续')
                    : remoteModel.preview?.kind === 'custom-source'
                      ? t('添加后可在商店中查看目录内插件')
                      : t('安装前会先展示权限与来源信息')}
              </span>
              <Button type='button' variant='outline' disabled={remoteModel.step === 'submitting'} onClick={handleClose}>
                {t('取消')}
              </Button>
              {remoteModel.preview ? (
                <Button
                  type='button'
                  disabled={disabled || remoteModel.busy || (remoteModel.preview.kind === 'custom-source' && !remoteModel.sourceName.trim())}
                  onClick={() => void remoteModel.confirm()}
                >
                  {remoteModel.step === 'submitting'
                    ? t('正在处理…')
                    : remoteModel.preview.kind === 'custom-source'
                      ? t('添加插件源')
                      : remoteModel.preview.kind === 'script'
                        ? t('信任并安装')
                        : remoteModel.preview.data.pack.previousVersion
                          ? t('确认更新')
                          : t('确认安装')}
                </Button>
              ) : null}
            </>
          )}
        </DialogFooter>

        <AlertDialog open={confirmAction !== null} onOpenChange={open => { if (!open) setConfirmAction(null) }}>
          <AlertDialogContent overlayForceRender className='max-w-[460px] text-foreground' initialFocus={cancelConfirmRef}>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {pendingConfirmHasScriptPath ? t('确认安装未签名或脚本插件') : t('确认安装未签名插件')}
              </AlertDialogTitle>
            </AlertDialogHeader>
            <AlertDialogBody className='gap-2.5'>
              {pendingConfirmHasScriptPath ? (
                <Alert variant='warning'>
                  {t('兼容脚本插件不是安全沙箱，可以访问网关所在电脑的文件和网络。不要安装来历不明的插件。')}
                </Alert>
              ) : null}
              <AlertDialogDescription className='m-0 text-[13px] leading-relaxed text-foreground'>
                {t('我信任本次所选的插件来源，并确认继续安装。')}
              </AlertDialogDescription>
            </AlertDialogBody>
            <AlertDialogFooter>
              <Button ref={cancelConfirmRef} type='button' variant='outline' onClick={() => setConfirmAction(null)}>
                {t('取消')}
              </Button>
              <Button type='button' onClick={confirmLocalStart}>{t('继续安装')}</Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </DialogContent>
    </Dialog>
  )
}
