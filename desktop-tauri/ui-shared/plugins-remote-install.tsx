import * as React from 'react'
import {
  Alert, Badge, Button, Collapsible, CollapsibleContent, CollapsibleTrigger,
  Input, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Spinner, cn,
} from '@ui'
import type { PluginOperation, ScriptPluginsState, ThirdPartyPrepareResult } from './plugins'
import type { PluginRequest } from './plugins-batch-runner'
import { refreshPluginStartup } from './plugin-startup'
import { capabilityDisplayLabel } from './plugins-third-party-dialog'
import type { PluginTranslate } from './plugins-store'

export type RemoteParseMode = 'auto' | 'sandbox' | 'script'

type RemotePreviewState =
  | { kind: 'wasm'; data: ThirdPartyPrepareResult }
  | { kind: 'script'; source: string; version: string; isGithub: boolean; isMagpie: boolean; autoFallback: boolean }
  | { kind: 'custom-source'; url: string }

function errorMessage(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

function isCatalogJsonUrl(raw: string): boolean {
  return /^https?:\/\/(?!github\.com\/).+\.json(\?.*)?$/i.test(raw)
}

function isGithubInput(raw: string): boolean {
  if (!raw || raw.startsWith('@') || /^magpie:/i.test(raw) || /^file:/i.test(raw)) return false
  if (/^(https?:\/\/github\.com\/|github:)/i.test(raw)) return true
  return /^[a-z0-9_.-]+\/[a-z0-9_.-]+$/i.test(raw)
}

function normalizeGithubUrlForScript(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '')
  if (/^https?:\/\/github\.com\//i.test(trimmed)) return trimmed
  if (/^github:/i.test(trimmed)) return `https://github.com/${trimmed.slice(7).replace(/^\/+/, '')}`
  return `https://github.com/${trimmed}`
}

function isNoSandboxReleaseError(message: string): boolean {
  return /没有找到合规的\s*WASM|未发布可用的\s*Release|Release\s*中没有找到|缺少合规的沙箱安装包/i.test(message)
}

function suggestSourceName(url: string, t: PluginTranslate): string {
  try {
    const host = new URL(url).hostname.replace(/^www\./i, '')
    return host || t('自定义插件源')
  } catch {
    return t('自定义插件源')
  }
}

export function detectRemoteHint(raw: string, t: PluginTranslate): { badge: string; detail: string; isCatalog?: boolean } | null {
  const trimmed = raw.trim()
  if (!trimmed) return null
  if (isCatalogJsonUrl(trimmed)) {
    return { badge: t('疑似插件源目录'), detail: t('可添加为自定义插件源，浏览并安装目录中的插件'), isCatalog: true }
  }
  if (/^magpie:/i.test(trimmed)) {
    return { badge: t('Magpie 社区包'), detail: t('将按兼容脚本插件核验完整性并安装') }
  }
  if (/^file:/i.test(trimmed)) {
    return { badge: t('网关本机路径'), detail: t('将从网关电脑复制安装兼容脚本插件') }
  }
  if (isGithubInput(trimmed)) {
    return { badge: t('GitHub 仓库'), detail: t('自动优先检查 Release 沙箱包，未找到时可按兼容脚本安装') }
  }
  return { badge: t('npm 包'), detail: t('将按 OpenCode / Magpie 兼容脚本插件拉取') }
}

export function usePluginRemoteInstall({
  request,
  scripts,
  disabled,
  onStartedThirdParty,
  onRefresh,
  onSourceAdded,
  onCompleted,
  t,
}: {
  request: PluginRequest
  scripts?: ScriptPluginsState | null
  disabled: boolean
  onStartedThirdParty?: (operation: PluginOperation) => void
  onRefresh: () => Promise<void>
  onSourceAdded?: () => Promise<void> | void
  onCompleted: () => void
  t: PluginTranslate
}) {
  const [address, setAddress] = React.useState('')
  const [version, setVersion] = React.useState('')
  const [mode, setMode] = React.useState<RemoteParseMode>('auto')
  const [step, setStep] = React.useState<'input' | 'inspecting' | 'preview' | 'submitting'>('input')
  const [preview, setPreview] = React.useState<RemotePreviewState | null>(null)
  const [sourceName, setSourceName] = React.useState('')
  const [error, setError] = React.useState('')
  const aliveRef = React.useRef(true)
  const sessionRef = React.useRef(0)

  React.useEffect(() => {
    aliveRef.current = true
    return () => { aliveRef.current = false }
  }, [])

  const scriptsAvailable = Boolean(scripts)
  const busy = step === 'inspecting' || step === 'submitting'

  const reset = React.useCallback(() => {
    sessionRef.current += 1
    setAddress('')
    setVersion('')
    setMode('auto')
    setStep('input')
    setPreview(null)
    setSourceName('')
    setError('')
  }, [])

  const backToInput = React.useCallback(() => {
    if (busy) return
    sessionRef.current += 1
    setStep('input')
    setPreview(null)
    setError('')
  }, [busy])

  const inspect = React.useCallback(async () => {
    const trimmed = address.trim()
    if (!trimmed || busy || disabled) return
    const session = ++sessionRef.current
    setError('')

    if (isCatalogJsonUrl(trimmed) && mode === 'auto') {
      setSourceName(suggestSourceName(trimmed, t))
      setPreview({ kind: 'custom-source', url: trimmed })
      setStep('preview')
      return
    }

    const github = isGithubInput(trimmed)
    const wantScriptDirectly = mode === 'script' || !github

    if (wantScriptDirectly) {
      if (!scriptsAvailable) {
        setError(t('当前网关未启用脚本插件运行时，仅支持安装沙箱插件包。'))
        return
      }
      setPreview({
        kind: 'script',
        source: github ? normalizeGithubUrlForScript(trimmed) : trimmed,
        version: version.trim(),
        isGithub: github,
        isMagpie: /^magpie:/i.test(trimmed),
        autoFallback: false,
      })
      setStep('preview')
      return
    }

    setStep('inspecting')
    try {
      const data = await request<ThirdPartyPrepareResult>(
        'POST',
        '/api/plugins/third-party/prepare',
        { sourceKind: 'github_repo', repository: trimmed },
        { retry: 'never' },
      )
      if (!aliveRef.current || sessionRef.current !== session) return
      setPreview({ kind: 'wasm', data })
      setStep('preview')
    } catch (cause) {
      if (!aliveRef.current || sessionRef.current !== session) return
      const msg = errorMessage(cause)
      if (mode === 'auto' && scriptsAvailable && isNoSandboxReleaseError(msg)) {
        setPreview({
          kind: 'script',
          source: normalizeGithubUrlForScript(trimmed),
          version: version.trim(),
          isGithub: true,
          isMagpie: false,
          autoFallback: true,
        })
        setStep('preview')
        return
      }
      setError(msg)
      setStep('input')
    }
  }, [address, version, mode, busy, disabled, scriptsAvailable, request, t])

  const confirm = React.useCallback(async () => {
    if (!preview || busy || disabled) return
    const session = ++sessionRef.current
    setError('')
    setStep('submitting')
    try {
      if (preview.kind === 'wasm') {
        const result = await request<{ operation: PluginOperation }>(
          'POST',
          '/api/plugins/third-party/confirm',
          { token: preview.data.token, sha256: preview.data.pack.sha256 },
          { retry: 'never' },
        )
        if (!aliveRef.current || sessionRef.current !== session) return
        onStartedThirdParty?.(result.operation)
        reset()
        onCompleted()
        return
      }
      if (preview.kind === 'script') {
        await request(
          'POST',
          '/api/plugins/scripts/install',
          {
            name: preview.source,
            source: preview.source,
            version: preview.version,
            trusted: true,
            checkinAllowed: true,
          },
          { retry: 'never' },
        )
        refreshPluginStartup()
        await onRefresh()
        if (!aliveRef.current || sessionRef.current !== session) return
        reset()
        onCompleted()
        return
      }
      if (preview.kind === 'custom-source') {
        const cleanName = sourceName.trim()
        if (!cleanName) {
          setError(t('请输入插件源名称'))
          setStep('preview')
          return
        }
        const res = await request<{ refreshError?: string | null }>(
          'POST',
          '/api/plugins/sources',
          { name: cleanName, url: preview.url },
          { retry: 'never' },
        )
        await onSourceAdded?.()
        await onRefresh()
        if (!aliveRef.current || sessionRef.current !== session) return
        if (res?.refreshError) {
          setError(t('插件源已添加，但首次拉取失败：{error}', { error: res.refreshError }))
          setStep('preview')
          return
        }
        reset()
        onCompleted()
      }
    } catch (cause) {
      if (!aliveRef.current || sessionRef.current !== session) return
      setError(errorMessage(cause))
      setStep('preview')
    }
  }, [preview, busy, disabled, sourceName, request, onStartedThirdParty, onRefresh, onSourceAdded, onCompleted, reset, t])

  return {
    address,
    setAddress,
    version,
    setVersion,
    mode,
    setMode,
    step,
    preview,
    sourceName,
    setSourceName,
    error,
    busy,
    scriptsAvailable,
    inspect,
    confirm,
    backToInput,
    reset,
  }
}

export type PluginRemoteInstallModel = ReturnType<typeof usePluginRemoteInstall>

export function PluginRemoteInstallPanel({
  model,
  scripts,
  disabled,
  onOpenExternal,
  t,
}: {
  model: PluginRemoteInstallModel
  scripts?: ScriptPluginsState | null
  disabled: boolean
  onOpenExternal?: (url: string) => void
  t: PluginTranslate
}) {
  const [advancedOpen, setAdvancedOpen] = React.useState(false)
  const prefix = React.useId()
  const hint = detectRemoteHint(model.address, t)

  const parseModeLabels: Record<RemoteParseMode, string> = {
    auto: t('自动识别（推荐）'),
    sandbox: t('按沙箱插件包（GitHub Release）'),
    script: t('按兼容脚本插件（Bun 运行时）'),
  }

  if (model.step === 'inspecting') {
    return (
      <div className='flex flex-col items-center justify-center gap-3 py-10 text-subtle'>
        <Spinner className='size-5' />
        <div className='text-[13px] font-medium text-foreground'>{t('正在读取来源并校验权限声明…')}</div>
        <div className='max-w-full truncate font-mono text-xs text-muted-foreground'>{model.address.trim()}</div>
      </div>
    )
  }

  if (model.preview) {
    if (model.preview.kind === 'custom-source') {
      return (
        <div className='flex flex-col gap-3'>
          <div className='flex items-center justify-between gap-2'>
            <span className='text-xs text-muted-foreground'>{t('已识别为自定义插件源目录')}</span>
            <Button type='button' variant='link' size='xs' disabled={model.busy} onClick={model.backToInput}>
              ← {t('修改地址')}
            </Button>
          </div>
          <Alert>{t('这是一个第三方插件目录索引，不是单个插件包。添加到自定义插件源后，可在商店中浏览和安装里面的插件。')}</Alert>
          <div className='flex flex-col gap-2.5 rounded-md border border-hairline bg-surface p-3.5'>
            <div className='break-all font-mono text-xs text-muted-foreground'>{model.preview.url}</div>
            <div className='flex flex-col gap-1.5'>
              <Label htmlFor={`${prefix}-src-name`} className='text-xs'>{t('插件源名称')}</Label>
              <Input
                id={`${prefix}-src-name`}
                value={model.sourceName}
                disabled={model.busy}
                placeholder={t('例如：团队内部插件源')}
                onChange={event => model.setSourceName(event.currentTarget.value)}
              />
            </div>
          </div>
          {model.error ? <Alert variant='destructive'>{model.error}</Alert> : null}
        </div>
      )
    }

    if (model.preview.kind === 'wasm') {
      const data = model.preview.data
      const pack = data.pack
      const isUpdate = Boolean(pack.previousVersion)
      const addedOriginSet = new Set(pack.addedOrigins || [])
      const addedRequireSet = new Set(pack.addedRequires || [])
      return (
        <div className='flex flex-col gap-3 text-[13px]'>
          <div className='flex items-center justify-between gap-2'>
            <span className='text-xs text-muted-foreground'>{t('已识别为隔离沙箱插件，请核对权限后安装')}</span>
            <Button type='button' variant='link' size='xs' disabled={model.busy} onClick={model.backToInput}>
              ← {t('修改地址')}
            </Button>
          </div>

          <div className='flex flex-col gap-1.5 rounded-md border border-hairline bg-surface p-3'>
            <div className='flex flex-wrap items-center gap-1.5'>
              <span className='text-[14px] font-semibold text-foreground'>{pack.name}</span>
              <Badge variant='outline' shape='tag'>{data.sourceLabel}</Badge>
              <Badge variant={pack.signed ? 'success' : 'warning'} shape='tag'>
                {pack.signed ? t('官方签名') : t('第三方未签名')}
              </Badge>
            </div>
            <div className='flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground'>
              <span>{pack.previousVersion ? `v${pack.previousVersion} → v${pack.version}` : `v${pack.version}`}</span>
              {pack.repository ? (
                <>
                  <span aria-hidden='true'>·</span>
                  {onOpenExternal && pack.homepage ? (
                    <button
                      type='button'
                      className='cursor-pointer border-0 bg-transparent p-0 text-xs text-primary underline-offset-2 hover:underline'
                      onClick={() => onOpenExternal(pack.homepage!)}
                    >
                      {pack.repository}
                    </button>
                  ) : <span>{pack.repository}</span>}
                </>
              ) : null}
            </div>
            {pack.description ? <p className='m-0 mt-1 text-xs leading-relaxed text-subtle'>{pack.description}</p> : null}
          </div>

          {isUpdate && pack.permissionsExpanded ? (
            <Alert variant='warning'>
              {t('本次更新新增了联网白名单或宿主能力，请仔细核对下方标注「新增」的权限后再确认。')}
            </Alert>
          ) : null}

          <div className='flex flex-col gap-1.5'>
            <div className='text-xs font-medium text-foreground'>
              {t('允许访问的网络域名（{count}）', { count: pack.origins.length })}
            </div>
            {pack.origins.length > 0 ? (
              <div className='flex max-h-[124px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface-2 p-2.5'>
                {pack.origins.map(origin => {
                  const added = addedOriginSet.has(origin)
                  return (
                    <Badge key={origin} variant={added ? 'warning' : 'outline'} shape='tag' className='max-w-full break-all font-mono text-[11px] font-normal'>
                      {origin}{added ? ` · ${t('新增')}` : ''}
                    </Badge>
                  )
                })}
              </div>
            ) : (
              <div className='text-xs text-muted-foreground'>{t('未申请外部网络访问')}</div>
            )}
          </div>

          <div className='flex flex-col gap-1.5'>
            <div className='text-xs font-medium text-foreground'>
              {t('申请的沙箱能力（{count}）', { count: pack.requires.length })}
            </div>
            {pack.requires.length > 0 ? (
              <div className='flex max-h-[124px] flex-wrap gap-1.5 overflow-y-auto rounded-md border border-hairline bg-surface-2 p-2.5'>
                {pack.requires.map(cap => {
                  const added = addedRequireSet.has(cap)
                  return (
                    <Badge key={cap} variant={added ? 'warning' : 'secondary'} shape='tag' className='font-normal'>
                      {capabilityDisplayLabel(cap, t)}{added ? ` · ${t('新增')}` : ''}
                    </Badge>
                  )
                })}
              </div>
            ) : (
              <div className='text-xs text-muted-foreground'>{t('未申请额外宿主能力')}</div>
            )}
          </div>

          <Alert>
            {t('该插件运行在隔离沙箱中，不能读写本机任意文件或执行系统命令，联网被严格限制在上述域名内；但第三方代码未经官方逐行审计，请确认来源可信后再继续。')}
          </Alert>
          {model.error ? <Alert variant='destructive'>{model.error}</Alert> : null}
        </div>
      )
    }

    const scriptPreview = model.preview
    return (
      <div className='flex flex-col gap-3 text-xs'>
        <div className='flex items-center justify-between gap-2'>
          <span className='text-muted-foreground'>{t('已识别为兼容脚本插件，请确认安全风险')}</span>
          <Button type='button' variant='link' size='xs' disabled={model.busy} onClick={model.backToInput}>
            ← {t('修改地址')}
          </Button>
        </div>

        {scriptPreview.autoFallback ? (
          <Alert>
            {t('该仓库的 Release 中未发现沙箱插件包，已自动按兼容脚本仓库准备安装。')}
          </Alert>
        ) : null}

        <div className='flex flex-col gap-1.5 rounded-md border border-hairline bg-surface p-3'>
          <div className='flex flex-wrap items-center gap-1.5'>
            <span className='break-all text-[13.5px] font-semibold text-foreground'>{scriptPreview.source}</span>
            <Badge variant='warning' shape='tag' className='font-normal'>{t('兼容脚本 · 非沙箱')}</Badge>
          </div>
          <div className='text-muted-foreground'>
            {scriptPreview.version
              ? (scriptPreview.isGithub ? t('分支 / 标签 / 提交：{v}', { v: scriptPreview.version }) : t('指定版本：{v}', { v: scriptPreview.version }))
              : (scriptPreview.isGithub ? t('使用仓库默认分支') : t('使用最新版本（latest）'))}
          </div>
          {scripts ? (
            <div className='pt-1'>
              <Badge variant='outline' shape='tag' className='font-normal'>
                Bun {scripts.runtime.version} · {scripts.runtime.installed ? t('已下载') : t('首次按需下载')}
              </Badge>
            </div>
          ) : null}
        </div>

        <Alert variant='warning'>
          {t('脚本不是安全沙箱，可以访问网关所在电脑的文件和网络。不要安装来历不明的插件。')}
        </Alert>

        <div className='space-y-1.5 rounded-md border border-hairline bg-surface-2 px-3.5 py-2.5 leading-relaxed text-subtle'>
          <p className='m-0 font-medium text-foreground'>{t('OpenCode / Magpie 脚本插件以兼容方式接入，不保证 100% 可用。')}</p>
          <p className='m-0'>
            {scriptPreview.isGithub
              ? t('从 GitHub 下载固定提交，安装运行依赖，但不执行第三方构建与安装钩子脚本。')
              : scriptPreview.isMagpie
                ? t('从 Magpie 社区分发目录下载并核验完整性。')
                : t('若 npm 未发布，将尝试 Magpie 社区分发源，不绕过完整性校验。')}
          </p>
          <p className='m-0 text-muted-foreground'>{t('签到及附带任务默认允许，实际执行遵循签到中心开关；部分附带任务可能消耗额度或发送对话。')}</p>
        </div>

        {model.error ? <Alert variant='destructive'>{model.error}</Alert> : null}
      </div>
    )
  }

  return (
    <div className='flex flex-col gap-3.5'>
      <div className='flex flex-col gap-2'>
        <Label htmlFor={`${prefix}-remote`} className='text-xs font-medium text-foreground'>
          {t('仓库地址或包名')}
        </Label>
        <div className='flex items-center gap-2'>
          <Input
            id={`${prefix}-remote`}
            autoFocus
            value={model.address}
            disabled={disabled || model.busy}
            autoComplete='off'
            placeholder={model.scriptsAvailable
              ? 'owner/repo、https://github.com/...、@scope/plugin 或 magpie:包名'
              : 'owner/repo 或 https://github.com/owner/repo'}
            onChange={event => model.setAddress(event.currentTarget.value)}
            onKeyDown={event => {
              if (event.key === 'Enter' && model.address.trim()) {
                event.preventDefault()
                void model.inspect()
              }
            }}
          />
          <Button type='button' disabled={disabled || model.busy || !model.address.trim()} onClick={() => void model.inspect()}>
            {t('检测并预览')}
          </Button>
        </div>

        {hint ? (
          <div className='flex flex-wrap items-center gap-2 text-xs text-muted-foreground'>
            <Badge variant={hint.isCatalog ? 'warning' : 'secondary'} shape='tag' className='font-normal'>
              {hint.badge}
            </Badge>
            <span>{hint.detail}</span>
          </div>
        ) : (
          <p className='m-0 text-xs leading-relaxed text-muted-foreground'>
            {model.scriptsAvailable
              ? t('支持 GitHub 沙箱插件仓库，以及 npm / GitHub / Magpie 兼容脚本插件；输入后自动识别并在安装前展示权限与风险。')
              : t('输入公开 GitHub 仓库地址，自动读取最新 Release 中的沙箱插件包并展示权限白名单，经你确认后再安装。')}
          </p>
        )}
      </div>

      {model.scriptsAvailable ? (
        <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
          <CollapsibleTrigger className='inline-flex cursor-pointer items-center gap-1 border-0 bg-transparent p-0 text-xs text-muted-foreground hover:text-foreground'>
            <svg
              viewBox='0 0 24 24'
              className={cn('size-3.5 transition-transform', !advancedOpen && '-rotate-90')}
              fill='none'
              stroke='currentColor'
              strokeWidth='1.8'
              strokeLinecap='round'
              strokeLinejoin='round'
              aria-hidden='true'
            >
              <path d='m6 9 6 6 6-6' />
            </svg>
            <span>{t('版本、分支与解析方式（可选）')}</span>
          </CollapsibleTrigger>
          <CollapsibleContent className='mt-2.5 grid grid-cols-1 gap-3 rounded-md border border-hairline bg-surface-2/60 p-3 sm:grid-cols-2'>
            <div className='flex flex-col gap-1.5'>
              <Label htmlFor={`${prefix}-ver`} className='text-xs'>{t('版本 / 分支 / 标签')}</Label>
              <Input
                id={`${prefix}-ver`}
                value={model.version}
                disabled={disabled || model.busy}
                autoComplete='off'
                placeholder={t('留空使用最新稳定版 / 默认分支')}
                onChange={event => model.setVersion(event.currentTarget.value)}
              />
            </div>
            <div className='flex flex-col gap-1.5'>
              <Label className='text-xs'>{t('解析方式')}</Label>
              <Select value={model.mode} onValueChange={next => { if (next) model.setMode(next as RemoteParseMode) }}>
                <SelectTrigger className='h-[32px] w-full text-xs' aria-label={t('解析方式')}>
                  <SelectValue>{parseModeLabels[model.mode]}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value='auto'>{parseModeLabels.auto}</SelectItem>
                  <SelectItem value='sandbox'>{parseModeLabels.sandbox}</SelectItem>
                  <SelectItem value='script'>{parseModeLabels.script}</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </CollapsibleContent>
        </Collapsible>
      ) : null}

      {model.error ? <Alert variant='destructive'>{model.error}</Alert> : null}
    </div>
  )
}
