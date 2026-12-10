import * as React from 'react'
import { Alert, Badge, Button, Input, Label, SegmentedControl, type SegmentedControlOption } from '@ui'
import type { ScriptBunMode, ScriptOperation, ScriptRuntimeState } from '../../../ui-shared/plugins'
import { formatBunRuntimeBadge } from '../../../ui-shared/plugins'
import { waitScriptOperation, type PluginRequest } from '../../../ui-shared/plugins-batch-runner'
import { refreshPluginStartup } from '../../../ui-shared/plugin-startup'
import { target as desktopRemoteTarget } from './desktop-connection'
import { api, toast } from './plugins-shared'
import { t } from '../i18n'

type RuntimeTestResponse = {
  ok?: boolean
  mode?: ScriptBunMode
  installed?: boolean
  path?: string
  version?: string
  message?: string
}

type RuntimeSaveResponse = {
  saved?: boolean
  reloaded?: boolean
  overriddenByEnv?: boolean
  operation?: ScriptOperation
  runtime?: ScriptRuntimeState
}

type DesktopBunPicker = {
  pickBunExecutable?: (defaultPath?: string | null) => Promise<{ canceled?: boolean; path?: string }>
}

function desktopPicker(): DesktopBunPicker | undefined {
  return (window as unknown as { workbuddyDesktop?: DesktopBunPicker }).workbuddyDesktop
}

function sourceLabel(source: ScriptRuntimeState['effectiveSource']): string {
  if (source === 'env') return t('环境变量')
  if (source === 'system') return t('系统已安装')
  if (source === 'custom') return t('手动指定路径')
  return t('软件托管')
}

export function PluginBunRuntimePane({
  onChanged,
}: {
  onChanged: () => Promise<void>
}) {
  const isRemote = Boolean(desktopRemoteTarget())
  const canPickLocal = !isRemote && typeof desktopPicker()?.pickBunExecutable === 'function'
  const [runtime, setRuntime] = React.useState<ScriptRuntimeState | null>(null)
  const [mode, setMode] = React.useState<ScriptBunMode>('managed')
  const [customPath, setCustomPath] = React.useState('')
  const [loading, setLoading] = React.useState(true)
  const [unsupported, setUnsupported] = React.useState(false)
  const [testing, setTesting] = React.useState(false)
  const [saving, setSaving] = React.useState(false)
  const [picking, setPicking] = React.useState(false)
  const [feedback, setFeedback] = React.useState<{ kind: 'ok' | 'err' | 'info'; message: string } | null>(null)
  const inputId = React.useId()

  const modeOptions = React.useMemo<readonly SegmentedControlOption<ScriptBunMode>[]>(() => [
    { value: 'managed', label: t('软件托管') },
    { value: 'system', label: t('系统已安装') },
    { value: 'custom', label: t('手动指定路径') },
  ], [])

  const load = React.useCallback(async () => {
    setLoading(true)
    setUnsupported(false)
    try {
      const data = await api<ScriptRuntimeState>('GET', '/api/plugins/scripts/runtime')
      setRuntime(data)
      setMode(data.mode || 'managed')
      setCustomPath(data.customPath || '')
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (/404|not found/i.test(message)) {
        setUnsupported(true)
      } else {
        setFeedback({ kind: 'err', message: t('读取 Bun 运行环境失败：{error}', { error: message }) })
      }
    } finally {
      setLoading(false)
    }
  }, [])

  React.useEffect(() => {
    void load()
  }, [load])

  const busy = loading || testing || saving || picking
  const dirty = Boolean(
    runtime && (mode !== (runtime.mode || 'managed') || (mode === 'custom' && customPath.trim() !== (runtime.customPath || ''))),
  )

  async function handlePickFile(): Promise<void> {
    const picker = desktopPicker()?.pickBunExecutable
    if (!picker || busy) return
    setPicking(true)
    try {
      const fallback = customPath.trim() || runtime?.detectedSystemPath || ''
      const result = await picker(fallback || null)
      if (!result?.canceled && result?.path) {
        setMode('custom')
        setCustomPath(result.path)
        setFeedback(null)
      }
    } catch (error) {
      toast(error instanceof Error ? error.message : String(error), 'err')
    } finally {
      setPicking(false)
    }
  }

  async function handleTest(): Promise<void> {
    if (busy) return
    if (mode === 'custom' && !customPath.trim()) {
      setFeedback({ kind: 'err', message: t('请先填写本机 Bun 的绝对路径') })
      return
    }
    setTesting(true)
    setFeedback(null)
    try {
      const result = await api<RuntimeTestResponse>('POST', '/api/plugins/scripts/runtime/test', {
        mode,
        customPath: customPath.trim(),
      })
      if (result.message) {
        setFeedback({ kind: 'info', message: result.message })
      } else {
        setFeedback({
          kind: 'ok',
          message: t('检测通过：Bun {version}（{path}）', {
            version: result.version || '',
            path: result.path || '',
          }),
        })
      }
    } catch (error) {
      setFeedback({
        kind: 'err',
        message: error instanceof Error ? error.message : String(error),
      })
    } finally {
      setTesting(false)
    }
  }

  async function handleSave(): Promise<void> {
    if (busy) return
    if (mode === 'custom' && !customPath.trim()) {
      setFeedback({ kind: 'err', message: t('请先填写本机 Bun 的绝对路径') })
      return
    }
    setSaving(true)
    setFeedback(null)
    try {
      const result = await api<RuntimeSaveResponse>('POST', '/api/plugins/scripts/runtime', {
        mode,
        customPath: customPath.trim(),
      })
      if (result.runtime) {
        setRuntime(result.runtime)
        setMode(result.runtime.mode || mode)
        setCustomPath(result.runtime.customPath || '')
      }
      if (result.saved === false) {
        toast(t('设置已生效，但写入磁盘失败（重启后会恢复原设置）'), 'err')
      } else if (result.overriddenByEnv) {
        toast(t('配置已保存，当前仍由环境变量 {env} 生效', { env: runtime?.envVar || 'AGENT2API_BUN_PATH' }), 'ok')
      } else if (result.reloaded && result.operation) {
        toast(t('已保存，正在切换到新的 Bun 运行环境…'), 'ok')
        const finalOp = await waitScriptOperation(result.operation, api as PluginRequest, t)
        if (finalOp.error || finalOp.stage === 'failed') {
          setFeedback({ kind: 'err', message: finalOp.error || t('切换 Bun 运行环境失败') })
        } else {
          setFeedback({ kind: 'ok', message: t('已保存并切换至新的 Bun 运行环境') })
        }
        refreshPluginStartup()
      } else {
        toast(t('Bun 运行环境已保存'), 'ok')
        setFeedback({ kind: 'ok', message: t('Bun 运行环境已保存并生效') })
      }
      await load()
      await onChanged()
    } catch (error) {
      setFeedback({
        kind: 'err',
        message: error instanceof Error ? error.message : String(error),
      })
    } finally {
      setSaving(false)
    }
  }

  if (unsupported) {
    return (
      <div>
        <div className='settings-dlg-pane-head'>
          <h3>{t('Bun 运行环境')}</h3>
        </div>
        <Alert variant='warning'>
          {t('当前连接的服务端版本暂不支持自定义 Bun 运行环境，请升级服务端后再配置。')}
        </Alert>
      </div>
    )
  }

  const envActive = runtime?.effectiveSource === 'env'
  const minVersion = runtime?.minVersion || '1.2.0'
  const managedVersion = runtime?.managedVersion || runtime?.version || '1.4.2'

  return (
    <div>
      <div className='settings-dlg-pane-head'>
        <h3>{t('Bun 运行环境')}</h3>
        <p>{t('仅用于运行第三方兼容脚本插件（OpenCode / Pi / Magpie）。本机或环境变量指定时要求 Bun {min} 及以上版本。', { min: minVersion })}</p>
      </div>

      <div className='settings-dlg-fields'>
        {runtime ? (
          <div className='flex flex-wrap items-center gap-2'>
            <Badge variant='outline'>{formatBunRuntimeBadge(runtime, t)}</Badge>
            <span className='text-[12px] text-subtle'>
              {t('当前生效：{source}', { source: sourceLabel(runtime.effectiveSource) })}
            </span>
          </div>
        ) : null}

        {envActive ? (
          <Alert variant='warning'>
            <div className='space-y-1 text-[12px]'>
              <div>
                {t('当前由服务端环境变量 {env} 指定，优先级高于界面配置。如需改用界面设置，请移除该环境变量并重启服务。', {
                  env: runtime?.envVar || 'AGENT2API_BUN_PATH',
                })}
              </div>
              {runtime?.envPath ? <code className='block break-all text-[11.5px]'>{runtime.envPath}</code> : null}
            </div>
          </Alert>
        ) : null}

        <div className='space-y-2'>
          <Label>{t('运行方式')}</Label>
          <SegmentedControl<ScriptBunMode>
            options={modeOptions}
            value={mode}
            onValueChange={next => {
              setMode(next)
              setFeedback(null)
            }}
            aria-label={t('Bun 运行方式')}
          />
        </div>

        {mode === 'managed' ? (
          <div className='space-y-1.5 rounded-md border border-hairline bg-surface-inset px-3 py-2.5 text-[12px] text-subtle'>
            <div className='text-foreground'>
              {runtime?.managedInstalled
                ? t('托管版 Bun {version} 已下载就绪。', { version: managedVersion })
                : t('托管版 Bun {version} 尚未下载，将在安装或启用脚本插件时按需自动下载并校验。', { version: managedVersion })}
            </div>
            {runtime?.managedPath ? <code className='block break-all text-[11.5px]'>{runtime.managedPath}</code> : null}
          </div>
        ) : null}

        {mode === 'system' ? (
          <div className='space-y-1.5 rounded-md border border-hairline bg-surface-inset px-3 py-2.5 text-[12px] text-subtle'>
            {runtime?.detectedSystemPath ? (
              <>
                <div className='text-foreground'>{t('已检测到系统安装的 Bun：')}</div>
                <code className='block break-all text-[11.5px]'>{runtime.detectedSystemPath}</code>
              </>
            ) : (
              <div className='text-warning'>
                {t('未在系统 PATH 或常见安装目录中找到本机 Bun，可改用「手动指定路径」或「软件托管」。')}
              </div>
            )}
          </div>
        ) : null}

        {mode === 'custom' ? (
          <div className='space-y-2'>
            <Label htmlFor={inputId}>{t('Bun 可执行文件路径')}</Label>
            <div className='flex items-center gap-2'>
              <Input
                id={inputId}
                value={customPath}
                disabled={busy}
                autoComplete='off'
                className='flex-1 font-mono text-[12px]'
                placeholder={isRemote ? '/root/.bun/bin/bun' : t('例如 C:\\Users\\...\\bun.exe 或 /usr/local/bin/bun')}
                onChange={event => {
                  setCustomPath(event.currentTarget.value)
                  setFeedback(null)
                }}
              />
              {canPickLocal ? (
                <Button type='button' variant='outline' size='sm' disabled={busy} onClick={() => void handlePickFile()}>
                  {picking ? t('选择中…') : t('选择文件')}
                </Button>
              ) : null}
            </div>
            {isRemote ? (
              <p className='m-0 text-[12px] text-subtle'>
                {t('当前连接远端服务器，请填写服务器上的 Bun 绝对路径。')}
              </p>
            ) : (
              <p className='m-0 text-[12px] text-subtle'>
                {t('使用自定义 Bun 时软件仅校验启动与版本号，请确保指定文件来源可信。')}
              </p>
            )}
          </div>
        ) : null}

        {runtime?.activeRunning && runtime.activePath ? (
          <div className='text-[12px] text-subtle'>
            {t('当前脚本宿主运行中：')}
            <code className='ml-1 break-all text-[11.5px]'>{runtime.activePath}</code>
          </div>
        ) : null}

        <div className='flex flex-wrap items-center gap-2 pt-1'>
          <Button type='button' variant='outline' size='sm' disabled={busy} onClick={() => void handleTest()}>
            {testing ? t('检测中…') : t('检测可用性')}
          </Button>
          <Button
            type='button'
            size='sm'
            disabled={busy || (!dirty && !runtime?.error && runtime?.installed)}
            onClick={() => void handleSave()}
          >
            {saving ? t('保存中…') : t('保存并应用')}
          </Button>
        </div>

        {feedback ? (
          <Alert variant={feedback.kind === 'err' ? 'destructive' : feedback.kind === 'ok' ? 'success' : 'default'}>
            <div className='max-h-40 overflow-y-auto whitespace-pre-wrap break-words text-[12px]'>
              {feedback.message}
            </div>
          </Alert>
        ) : null}

        {!feedback && runtime?.error ? (
          <Alert variant='destructive'>
            <div className='max-h-40 overflow-y-auto whitespace-pre-wrap break-words text-[12px]'>
              {runtime.error}
            </div>
          </Alert>
        ) : null}
      </div>
    </div>
  )
}
