import * as React from 'react'
import {
  Alert, Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Input, SegmentedControl, Spinner, cn,
} from '@ui'
import { DIALOG_SEG_CLASS } from './dialog-segmented'
import { capabilityDisplayLabel } from './plugins-third-party-dialog'
import { PluginTaskRemoveButton } from './plugins-task-dialog'
import type { PluginTranslate } from './plugins-store'
import {
  DEFAULT_MAX_SCRIPT_PACK_BYTES,
  summarizeFileInstall,
  type LocalFileState,
  type PluginFileInstallModel,
  type PluginFileResult,
} from './plugins-file-install'

const MIB = 1024 * 1024
const formatSize = (bytes: number) => (bytes >= MIB ? `${(bytes / MIB).toFixed(1)} MiB` : `${Math.max(1, Math.round(bytes / 1024))} KiB`)

type FileFilter = 'all' | 'ready' | 'installed' | 'failed'
const isPendingFile = (item: PluginFileResult) => item.state === 'ready' || item.state === 'installing'
const isInstalledFile = (item: PluginFileResult) => item.state === 'installed' || item.state === 'warning'
const isFailedFile = (item: PluginFileResult) => item.state === 'failed' || item.state === 'invalid' || item.state === 'unconfirmed'

export function PluginLocalInstallPanel({
  model,
  maxPackBytes,
  maxScriptPackBytes = DEFAULT_MAX_SCRIPT_PACK_BYTES,
  scriptsAvailable,
  onPickLocalFolder,
  t,
}: {
  model: PluginFileInstallModel
  maxPackBytes: number
  maxScriptPackBytes?: number
  scriptsAvailable: boolean
  onPickLocalFolder?: (currentPath?: string) => Promise<string | null>
  t: PluginTranslate
}) {
  const inputRef = React.useRef<HTMLInputElement>(null)
  const rowsRef = React.useRef<HTMLDivElement>(null)
  const [dragging, setDragging] = React.useState(false)
  const [filter, setFilter] = React.useState<FileFilter>('all')
  const [expandedKeys, setExpandedKeys] = React.useState<Set<string>>(() => new Set())
  const [pathOpen, setPathOpen] = React.useState(false)
  const [localPath, setLocalPath] = React.useState('')
  const [pickingFolder, setPickingFolder] = React.useState(false)

  const { skipped, unconfirmed } = summarizeFileInstall(model.results)
  const pendingCount = model.results.filter(isPendingFile).length
  const installedCount = model.results.filter(isInstalledFile).length
  const failedCount = model.results.filter(isFailedFile).length

  React.useEffect(() => {
    if (!model.results.length) {
      setFilter('all')
      setExpandedKeys(new Set())
    }
  }, [model.results.length])

  React.useEffect(() => {
    if (filter === 'failed' && failedCount === 0) setFilter('all')
  }, [filter, failedCount])

  const visibleResults = filter === 'ready'
    ? model.results.filter(isPendingFile)
    : filter === 'installed'
      ? model.results.filter(isInstalledFile)
      : filter === 'failed'
        ? model.results.filter(isFailedFile)
        : model.results

  const toggleExpand = (key: string) => {
    setExpandedKeys(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const labels: Record<LocalFileState, string> = {
    preparing: t('正在校验…'),
    ready: t('待安装'),
    installing: t('正在安装…'),
    installed: t('已安装'),
    warning: t('已安装，需检查'),
    unconfirmed: t('结果待确认'),
    failed: t('安装失败'),
    invalid: t('无法安装'),
    duplicate: t('已跳过'),
  }

  const filterOptions: Array<{ value: FileFilter; label: string; count: number }> = [
    { value: 'all', label: t('全部'), count: model.results.length },
    { value: 'ready', label: t('待安装'), count: pendingCount },
    { value: 'installed', label: t('已安装'), count: installedCount },
    ...(failedCount > 0 ? [{ value: 'failed' as const, label: t('失败'), count: failedCount }] : []),
  ]

  const submitLocalPath = () => {
    const trimmed = localPath.trim()
    if (!trimmed || model.running) return
    model.addLocalScriptPath(trimmed)
    setLocalPath('')
  }

  const pickLocalFolder = async () => {
    if (!onPickLocalFolder || model.running || pickingFolder) return
    setPickingFolder(true)
    try {
      const selected = await onPickLocalFolder(localPath.trim() || undefined)
      if (selected) setLocalPath(selected)
    } finally {
      setPickingFolder(false)
    }
  }

  const fileAccept = scriptsAvailable
    ? '.zip,.tgz,.tar.gz,.tar,.js,.mjs,.txt,application/zip,application/gzip,application/x-gzip,application/x-tar'
    : '.zip,.js,.mjs,.txt,application/zip'

  return (
    <div className='flex min-h-0 flex-1 flex-col gap-3'>
      {model.phase === 'ready' || model.phase === 'preparing' ? (
        <>
          <Input
            type='file'
            ref={inputRef}
            multiple
            accept={fileAccept}
            className='hidden'
            onChange={event => {
              const files = Array.from(event.currentTarget.files || [])
              event.currentTarget.value = ''
              void model.addFiles(files)
            }}
          />
          <Button
            type='button'
            variant='outline'
            className={`plugins-file-drop ${dragging ? 'is-dragging' : ''}`}
            disabled={model.running}
            onClick={() => inputRef.current?.click()}
            onDragOver={event => { event.preventDefault(); setDragging(true) }}
            onDragLeave={() => setDragging(false)}
            onDrop={event => {
              event.preventDefault()
              setDragging(false)
              void model.addFiles(Array.from(event.dataTransfer.files))
            }}
          >
            <svg viewBox='0 0 24 24' className='size-6 shrink-0 text-muted-foreground' fill='none' stroke='currentColor' strokeWidth='1.7' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
              <path d='M12 16V4m0 0L7.5 8.5M12 4l4.5 4.5M4.5 15v4.5h15V15' />
            </svg>
            <span className='text-left'>
              <span className='block text-sm'>{t('拖入插件包或脚本文件，或点击选择')}</span>
              <span className='mt-1 block text-xs font-normal text-muted-foreground'>
                {scriptsAvailable
                  ? t('支持 .zip（≤ {zip} MiB）、.tgz / .tar.gz / .tar 脚本包（≤ {script} MiB）及 .js / .mjs / .txt 定时任务脚本', {
                    zip: maxPackBytes / MIB,
                    script: maxScriptPackBytes / MIB,
                  })
                  : t('支持 .zip 插件包（≤ {n} MiB）与 .js / .mjs / .txt 定时任务脚本 · 自动识别类型', {
                    n: maxPackBytes / MIB,
                  })}
              </span>
            </span>
          </Button>
        </>
      ) : null}

      {model.results.length > 0 ? (
        <>
          {model.results.length > 1 ? (
            <div className='shrink-0'>
              <SegmentedControl<FileFilter>
                aria-label={t('按状态筛选')}
                className={DIALOG_SEG_CLASS}
                value={filter}
                onValueChange={next => {
                  setFilter(next)
                  if (rowsRef.current) rowsRef.current.scrollTop = 0
                }}
                options={filterOptions}
              />
            </div>
          ) : null}

          <div className='plugins-file-list min-h-[150px] flex-1'>
            <div className='plugins-file-list-head'>
              <span>
                {t('已选 {count} 项', { count: model.results.length })}
                {skipped ? ` · ${t('跳过 {count} 项', { count: skipped })}` : ''}
              </span>
              {!model.running && model.phase !== 'done' ? (
                <Button type='button' variant='link' size='xs' onClick={model.reset}>{t('清空列表')}</Button>
              ) : null}
            </div>
            <div ref={rowsRef} className='plugins-file-rows'>
              {visibleResults.map(item => {
                const preview = item.preview
                const kind = preview?.kind || 'provider'
                const expanded = expandedKeys.has(item.key)
                const domains = kind === 'task_script' ? (preview?.domains || []) : (preview?.origins || [])
                const requires = preview?.requires || []
                const roots = preview?.allowedRoots || []
                const hasPermissionDetails = Boolean(
                  preview && (domains.length > 0 || requires.length > 0 || roots.length > 0),
                )
                const isScriptKind = kind === 'script_local_path' || kind === 'script_archive'
                return (
                  <div key={item.key} className='plugins-file-row items-start'>
                    <svg viewBox='0 0 24 24' className='mt-0.5 size-5 shrink-0 text-muted-foreground' fill='none' stroke='currentColor' strokeWidth='1.6' aria-hidden='true'>
                      <path d='M6 3h7l5 5v13H6V3ZM13 3v5h5' />
                    </svg>
                    <div className='min-w-0 flex-1'>
                      <p className='m-0 flex flex-wrap items-center gap-1.5 text-sm'>
                        <span>{preview?.name || item.fileName}</span>
                        {preview ? (
                          <>
                            <Badge variant='secondary' shape='tag' className='font-normal'>
                              {kind === 'task_script' ? t('定时任务')
                                : kind === 'local_collector' ? t('本机采集')
                                  : t('提供商')}
                            </Badge>
                            {isScriptKind ? (
                              <Badge variant='warning' shape='tag' className='font-normal'>{t('兼容脚本 · 非沙箱')}</Badge>
                            ) : preview.offlineOnly ? (
                              <Badge variant='outline' shape='tag' className='font-normal'>{t('离线只读')}</Badge>
                            ) : null}
                            {!isScriptKind ? (
                              <Badge variant={preview.signed ? 'outline' : 'warning'} shape='tag' className='font-normal'>
                                {preview.signed ? t('已签名') : t('未签名')}
                              </Badge>
                            ) : null}
                          </>
                        ) : null}
                      </p>

                      <p className='m-0 mt-1 break-all text-xs text-muted-foreground'>
                        {preview && !preview.previousVersion && kind !== 'script_local_path' ? `v${preview.version} · ` : ''}
                        {item.fileName}
                      </p>

                      {preview?.previousVersion ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>
                          {t('已装版本 v{current} → 新版本 v{next}', { current: preview.previousVersion, next: preview.version })}
                        </p>
                      ) : null}

                      {kind === 'local_collector' && roots.length > 0 ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>
                          {t('只读目录范围：{roots}', {
                            roots: roots.filter(r => !r.auxiliary).map(r => r.label).join('、') || roots.map(r => r.label).join('、'),
                          })}
                        </p>
                      ) : null}

                      {kind === 'task_script' && preview ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>
                          {domains.length > 0 ? t('允许访问 {n} 个域名', { n: domains.length }) : t('未声明外部联网域名')}
                          {preview.declaresNotify ? ` · ${t('申请系统通知权限')}` : ''}
                        </p>
                      ) : null}

                      {kind === 'provider' && preview && (domains.length > 0 || requires.length > 0) ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>
                          {t('联网域名 {o} 个 · 沙箱能力 {r} 项', { o: domains.length, r: requires.length })}
                        </p>
                      ) : null}

                      {kind === 'script_archive' ? (
                        <p className='m-0 mt-1 text-xs text-warning'>
                          {t('非安全沙箱脚本，可访问网关所在电脑的文件和网络，安装前请确认来源可信。')}
                        </p>
                      ) : null}

                      {kind === 'script_local_path' ? (
                        <p className='m-0 mt-1 text-xs text-warning'>
                          {t('非安全沙箱脚本，会复制到插件目录运行，不修改源目录。')}
                        </p>
                      ) : null}

                      {hasPermissionDetails ? (
                        <div className='mt-1'>
                          <button
                            type='button'
                            className='cursor-pointer border-0 bg-transparent p-0 text-[11.5px] text-primary hover:underline'
                            onClick={() => toggleExpand(item.key)}
                          >
                            {expanded ? t('收起权限明细') : t('查看权限明细')}
                          </button>
                          {expanded ? (
                            <div className='mt-1.5 flex flex-col gap-1.5 rounded-md border border-hairline bg-surface-2 p-2.5 text-[11.5px]'>
                              {domains.length > 0 ? (
                                <div className='flex flex-wrap items-center gap-1'>
                                  <span className='text-muted-foreground'>{t('联网白名单：')}</span>
                                  {domains.map(origin => (
                                    <Badge key={origin} variant='outline' shape='tag' className='max-w-full break-all font-mono text-[10.5px] font-normal'>
                                      {origin}
                                    </Badge>
                                  ))}
                                </div>
                              ) : null}
                              {requires.length > 0 ? (
                                <div className='flex flex-wrap items-center gap-1'>
                                  <span className='text-muted-foreground'>{t('沙箱能力：')}</span>
                                  {requires.map(cap => (
                                    <Badge key={cap} variant='secondary' shape='tag' className='font-normal'>
                                      {capabilityDisplayLabel(cap, t)}
                                    </Badge>
                                  ))}
                                </div>
                              ) : null}
                              {roots.length > 0 ? (
                                <div className='flex flex-wrap items-center gap-1'>
                                  <span className='text-muted-foreground'>{t('只读目录：')}</span>
                                  {roots.map(root => (
                                    <Badge key={`${root.label}:${root.rel || ''}`} variant='outline' shape='tag' className='font-normal'>
                                      {root.label}
                                    </Badge>
                                  ))}
                                </div>
                              ) : null}
                            </div>
                          ) : null}
                        </div>
                      ) : null}

                      {preview?.enabled === false ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>{t('安装后保留原有停用状态')}</p>
                      ) : null}
                      {kind === 'task_script' && item.state === 'installed' ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>{t('已安装至「定时任务 → 任务插件」')}</p>
                      ) : null}
                      {kind === 'local_collector' && item.state === 'installed' ? (
                        <p className='m-0 mt-1 text-xs text-muted-foreground'>{t('已安装至「Agent 配置 → 本机直连采集」')}</p>
                      ) : null}
                      {item.error ? (
                        <p className={`m-0 mt-1 break-words text-xs ${item.state === 'failed' || item.state === 'invalid' ? 'text-destructive' : 'text-warning'}`}>
                          {item.error}
                        </p>
                      ) : null}
                    </div>

                    <div className='plugins-file-state'>
                      <span
                        className={
                          item.state === 'installed' ? 'text-success'
                            : item.state === 'failed' || item.state === 'invalid' ? 'text-destructive'
                              : item.state === 'unconfirmed' || item.state === 'warning' ? 'text-warning'
                                : 'text-muted-foreground'
                        }
                      >
                        {item.state === 'preparing' || item.state === 'installing' ? <Spinner className='inline-block size-3' /> : null}{' '}
                        {labels[item.state]}
                      </span>
                      <span className='mt-1 block text-muted-foreground'>
                        {item.sourceKind === 'script-local-path' ? t('本机路径') : formatSize(item.fileSize)}
                      </span>
                    </div>

                    {!model.running && model.phase !== 'done' ? (
                      <PluginTaskRemoveButton label={t('移除 {name}', { name: item.fileName })} onClick={() => model.remove(item.key)} />
                    ) : null}
                  </div>
                )
              })}
              {!visibleResults.length ? (
                <p className='m-0 py-6 text-center text-xs text-muted-foreground'>{t('没有符合筛选条件的项目')}</p>
              ) : null}
            </div>
          </div>

          {unconfirmed ? (
            <Alert variant='warning' className='shrink-0'>{t('本批已暂停，请先确认插件状态，再处理剩余文件。')}</Alert>
          ) : null}
        </>
      ) : null}

      {scriptsAvailable && (model.phase === 'ready' || model.phase === 'preparing') ? (
        <Collapsible open={pathOpen} onOpenChange={setPathOpen} className='shrink-0'>
          <CollapsibleTrigger className='inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-xs text-muted-foreground hover:text-foreground'>
            <svg
              viewBox='0 0 24 24'
              className={cn('size-3.5 transition-transform', !pathOpen && '-rotate-90')}
              fill='none'
              stroke='currentColor'
              strokeWidth='1.8'
              strokeLinecap='round'
              strokeLinejoin='round'
              aria-hidden='true'
            >
              <path d='m6 9 6 6 6-6' />
            </svg>
            <span>{t('从网关电脑本地目录或路径安装脚本插件（高级）')}</span>
          </CollapsibleTrigger>
          <CollapsibleContent className='mt-2'>
            <div className='flex items-center gap-2'>
              <Input
                value={localPath}
                disabled={model.running}
                placeholder={t('例如：/opt/plugins/my-provider 或 D:\\plugins\\pkg.tgz')}
                aria-label={t('网关本机插件路径')}
                onChange={event => setLocalPath(event.currentTarget.value)}
                onKeyDown={event => {
                  if (event.key === 'Enter' && localPath.trim()) {
                    event.preventDefault()
                    submitLocalPath()
                  }
                }}
              />
              {onPickLocalFolder ? (
                <Button
                  type='button'
                  variant='outline'
                  size='sm'
                  disabled={model.running || pickingFolder}
                  onClick={() => void pickLocalFolder()}
                >
                  {pickingFolder ? t('正在选择…') : t('选择目录')}
                </Button>
              ) : null}
              <Button type='button' variant='outline' size='sm' disabled={model.running || !localPath.trim()} onClick={submitLocalPath}>
                {t('加入清单')}
              </Button>
            </div>
          </CollapsibleContent>
        </Collapsible>
      ) : null}
    </div>
  )
}
