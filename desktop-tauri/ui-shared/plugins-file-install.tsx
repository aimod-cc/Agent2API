import * as React from 'react'
import { pluginInstallFailure, type PluginMutation, type PluginOperation, type PluginsPayload, type ScriptOperation } from './plugins'
import { PluginOperationUnconfirmed, waitPackOperation, waitScriptOperation, type PluginRequest } from './plugins-batch-runner'
import { refreshPluginStartup } from './plugin-startup'
import type { PluginTranslate } from './plugins-store'
import { readFileAsDataUrl } from './file-read'
import { PluginTaskProgressBar } from './plugins-task-dialog'

const errorMessage = (cause: unknown) => cause instanceof Error ? cause.message : String(cause)

const MIB = 1024 * 1024
const MAX_TASK_SCRIPT_BYTES = 256 * 1024
export const LEGACY_MAX_PACK_BYTES = 24 * MIB
const HARD_MAX_PACK_BYTES = 96 * MIB
export const DEFAULT_MAX_SCRIPT_PACK_BYTES = 32 * MIB
const HARD_MAX_SCRIPT_PACK_BYTES = 64 * MIB

export function clampMaxPackBytes(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? Math.min(value, HARD_MAX_PACK_BYTES) : LEGACY_MAX_PACK_BYTES
}

export function clampMaxScriptPackBytes(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0
    ? Math.min(value, HARD_MAX_SCRIPT_PACK_BYTES)
    : DEFAULT_MAX_SCRIPT_PACK_BYTES
}

export type LocalPackPreview = {
  id: string
  name: string
  version: string
  description?: string
  signed: boolean
  sha256: string
  previousVersion?: string | null
  enabled: boolean
  kind?: 'provider' | 'task_script' | 'local_collector' | 'script_archive' | 'script_local_path'
  offlineOnly?: boolean
  origins?: string[]
  requires?: string[]
  domains?: string[]
  declaresNotify?: boolean
  allowedRoots?: Array<{ label: string; rel?: string; wsl?: boolean; auxiliary?: boolean }>
}

type TaskInstallResult = { kind: 'task_script'; taskPlugin: { id: string; name: string; version: string } }
type CollectorInstallResult = { kind: 'local_collector'; collectorPack: { id: string; collectorId: string; name: string; version: string } }
type TaskParseResponse = {
  plugin: {
    id: string
    name: string
    version: string
    description?: string
    domains?: string[]
    declaresNotify?: boolean
  }
}

export type LocalFileState = 'preparing' | 'ready' | 'installing' | 'installed' | 'warning' | 'unconfirmed' | 'failed' | 'invalid' | 'duplicate'
export type LocalSourceKind = 'zip' | 'task-script-file' | 'script-archive' | 'script-local-path'

export type PluginFileResult = {
  key: string
  sourceKind: LocalSourceKind
  file?: File
  fileName: string
  fileSize: number
  rawScript?: string
  localPath?: string
  state: LocalFileState
  preview?: LocalPackPreview
  error?: string
  percent?: number | null
}

async function readBase64Archive(file: File, maxBytes: number, limitMessage: string, t: PluginTranslate): Promise<string> {
  if (!file.size || file.size > maxBytes) {
    throw new Error(limitMessage)
  }
  const data = await readFileAsDataUrl(file, t('读取文件失败'))
  const encoded = data.slice(data.indexOf('base64,') + 7)
  if (encoded.length > Math.ceil(maxBytes / 3) * 4) {
    throw new Error(limitMessage)
  }
  return encoded
}

async function readZipPack(file: File, maxPackBytes: number, t: PluginTranslate): Promise<string> {
  const limitMessage = t('请选择非空且不超过 {n} MiB 的 zip 插件包', { n: maxPackBytes / MIB })
  if (!file.name.toLowerCase().endsWith('.zip')) {
    throw new Error(limitMessage)
  }
  return readBase64Archive(file, maxPackBytes, limitMessage, t)
}

async function readScriptArchive(file: File, maxScriptPackBytes: number, t: PluginTranslate): Promise<string> {
  const limitMessage = t('请选择非空且不超过 {n} MiB 的 .tgz / .tar.gz / .tar 脚本插件包', { n: maxScriptPackBytes / MIB })
  if (!isScriptArchiveFileName(file.name)) {
    throw new Error(limitMessage)
  }
  return readBase64Archive(file, maxScriptPackBytes, limitMessage, t)
}

function isTaskScriptFileName(name: string): boolean {
  return /\.(js|mjs|txt)$/i.test(name)
}

export function isScriptArchiveFileName(name: string): boolean {
  return /\.(tar\.gz|tgz|tar)$/i.test(name)
}

export type FileInstallSummary = {
  ready: number
  failed: number
  warnings: number
  succeeded: number
  done: number
  total: number
  skipped: number
  current?: PluginFileResult
  unconfirmed: boolean
}

export function summarizeFileInstall(results: PluginFileResult[]): FileInstallSummary {
  return {
    ready: results.filter(item => item.state === 'ready').length,
    failed: results.filter(item => item.state === 'failed').length,
    warnings: results.filter(item => item.state === 'warning' || item.state === 'unconfirmed').length,
    succeeded: results.filter(item => item.state === 'installed' || item.state === 'warning').length,
    done: results.filter(item => ['installed', 'warning', 'failed', 'unconfirmed'].includes(item.state)).length,
    total: results.filter(item => !['invalid', 'duplicate'].includes(item.state)).length,
    skipped: results.filter(item => ['invalid', 'duplicate'].includes(item.state)).length,
    current: results.find(item => item.state === 'installing'),
    unconfirmed: results.some(item => item.state === 'unconfirmed'),
  }
}

export function usePluginFileInstall({
  maxPackBytes,
  maxScriptPackBytes = DEFAULT_MAX_SCRIPT_PACK_BYTES,
  scriptsAvailable = true,
  previewAvailable,
  disabled,
  accept,
  onTaskPluginInstalled,
  onCollectorInstalled,
  refresh,
  remember,
  request,
  t,
  scope = '',
}: {
  request: PluginRequest
  t: PluginTranslate
  scope?: string
  maxPackBytes: number
  maxScriptPackBytes?: number
  scriptsAvailable?: boolean
  previewAvailable: boolean
  disabled: boolean
  accept(result: PluginMutation): Promise<void>
  onTaskPluginInstalled?(): Promise<void> | void
  onCollectorInstalled?(): Promise<void> | void
  refresh(): Promise<void>
  remember(operation: PluginOperation): void
}) {
  const [open, setOpen] = React.useState(false)
  const [results, setResults] = React.useState<PluginFileResult[]>([])
  const [phase, setPhase] = React.useState<'ready' | 'preparing' | 'running' | 'done'>('ready')
  const phaseRef = React.useRef<'ready' | 'preparing' | 'running' | 'done'>('ready')
  const rows = React.useRef<PluginFileResult[]>([])
  const lock = React.useRef(false)
  const sessionRef = React.useRef(0)
  const sequence = React.useRef(0)
  const alive = React.useRef(true)
  const scopeRef = React.useRef(scope)

  const setPhaseState = (next: 'ready' | 'preparing' | 'running' | 'done') => {
    phaseRef.current = next
    setPhase(next)
  }

  React.useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  React.useEffect(() => {
    if (scopeRef.current === scope) return
    scopeRef.current = scope
    if (phaseRef.current !== 'running') {
      sessionRef.current += 1
      lock.current = false
      rows.current = []
      setResults([])
      setPhaseState('ready')
    }
  }, [scope])

  const publish = () => {
    if (alive.current && scopeRef.current === scope) setResults([...rows.current])
  }

  const update = (key: string, patch: Partial<PluginFileResult>) => {
    rows.current = rows.current.map(item => (item.key === key ? { ...item, ...patch } : item))
    publish()
  }

  const addFiles = async (files: File[]) => {
    if (disabled || lock.current || !files.length) return
    const session = ++sessionRef.current
    lock.current = true
    setPhaseState('preparing')
    setOpen(true)
    try {
      for (const file of files) {
        if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
        const key = `${Date.now()}:${sequence.current++}`
        const duplicate = rows.current.some(item =>
          item.file && item.file.name === file.name && item.file.size === file.size && item.file.lastModified === file.lastModified,
        )
        const lower = file.name.toLowerCase()
        const sourceKind: LocalSourceKind = isTaskScriptFileName(lower)
          ? 'task-script-file'
          : isScriptArchiveFileName(lower)
            ? 'script-archive'
            : 'zip'
        rows.current.push({
          key,
          sourceKind,
          file,
          fileName: file.name,
          fileSize: file.size,
          state: duplicate ? 'duplicate' : 'preparing',
          error: duplicate ? t('重复文件，已跳过') : undefined,
        })
        publish()
        if (duplicate) continue

        try {
          if (sourceKind === 'task-script-file') {
            if (!file.size || file.size > MAX_TASK_SCRIPT_BYTES) {
              throw new Error(t('请选择非空且不超过 256 KiB 的定时任务脚本文件'))
            }
            const rawScript = await file.text()
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            const parsed = await request<TaskParseResponse>('POST', '/api/task-plugins/parse', { rawScript }, { retry: 'never' })
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            if (!parsed?.plugin?.id) throw new Error(t('无法解析定时任务脚本声明'))
            const preview: LocalPackPreview = {
              id: parsed.plugin.id,
              name: parsed.plugin.name || parsed.plugin.id,
              version: parsed.plugin.version || '1.0.0',
              description: parsed.plugin.description,
              signed: false,
              sha256: '',
              enabled: true,
              kind: 'task_script',
              domains: parsed.plugin.domains || [],
              declaresNotify: Boolean(parsed.plugin.declaresNotify),
            }
            const same = rows.current.some(item =>
              item.key !== key && item.preview?.kind === 'task_script'
              && item.preview?.id === preview.id && item.preview?.version === preview.version
              && !['invalid', 'failed', 'duplicate'].includes(item.state),
            )
            update(key, {
              rawScript,
              preview,
              state: same ? 'duplicate' : 'ready',
              error: same ? t('同一插件的相同版本，已跳过') : undefined,
            })
            continue
          }

          if (sourceKind === 'script-archive') {
            if (!scriptsAvailable) {
              throw new Error(
                scope === 'client'
                  ? t('当前安装位置为「当前电脑」，仅支持本机采集插件；如需安装脚本插件，请将安装位置切到「远程服务器」')
                  : t('当前网关暂不支持脚本插件，无法安装 .tgz / .tar.gz / .tar 压缩包'),
              )
            }
            const archiveB64 = await readScriptArchive(file, maxScriptPackBytes, t)
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            const response = await request<{ preview: LocalPackPreview }>(
              'POST',
              '/api/plugins/scripts/install-archive?preview=true',
              { archiveB64, fileName: file.name },
              { retry: 'never' },
            )
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            if (!response?.preview?.id) throw new Error(t('无法读取脚本插件压缩包信息，请更新网关后重试'))
            const same = rows.current.some(item =>
              item.key !== key
              && item.preview?.kind === 'script_archive'
              && item.preview?.id === response.preview.id
              && item.preview?.version === response.preview.version
              && !['invalid', 'failed', 'duplicate'].includes(item.state),
            )
            update(key, {
              preview: response.preview,
              state: same ? 'duplicate' : 'ready',
              error: same ? t('同一插件的相同版本，已跳过') : undefined,
            })
            continue
          }

          if (!lower.endsWith('.zip')) {
            throw new Error(
              scriptsAvailable
                ? t('仅支持 .zip 插件包、.tgz / .tar.gz / .tar 脚本插件包，或 .js / .mjs / .txt 定时任务单文件脚本')
                : t('仅支持 .zip 插件包，或 .js / .mjs / .txt 定时任务单文件脚本'),
            )
          }
          if (!previewAvailable) throw new Error(t('当前网关不支持安装前预览，请更新网关后重试'))
          const packB64 = await readZipPack(file, maxPackBytes, t)
          if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
          const response = await request<{ preview: LocalPackPreview }>('POST', '/api/plugins/install?preview=true', { packB64 }, { retry: 'never' })
          if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
          if (!response?.preview?.id) throw new Error(t('无法读取插件包信息，请更新网关后重试'))
          const same = rows.current.some(item =>
            item.key !== key
            && (item.preview?.kind || 'provider') === (response.preview.kind || 'provider')
            && item.preview?.id === response.preview.id
            && item.preview?.version === response.preview.version
            && !['invalid', 'failed', 'duplicate'].includes(item.state),
          )
          update(key, {
            preview: response.preview,
            state: same ? 'duplicate' : 'ready',
            error: same ? t('同一插件的相同版本，已跳过') : undefined,
          })
        } catch (cause) {
          if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
          update(key, { state: 'invalid', error: errorMessage(cause) })
        }
      }
    } finally {
      if (sessionRef.current === session) {
        lock.current = false
        if (alive.current) {
          if (scopeRef.current !== scope) { rows.current = []; setResults([]); setOpen(false) }
          setPhaseState('ready')
        }
      }
    }
  }

  const addLocalScriptPath = (rawInput: string) => {
    if (disabled || lock.current) return
    const trimmed = rawInput.trim()
    if (!trimmed) return
    const source = /^file:/i.test(trimmed) ? trimmed : `file:${trimmed}`
    const displayPath = source.slice(5)
    const duplicate = rows.current.some(item => item.sourceKind === 'script-local-path' && item.localPath === source)
    const key = `${Date.now()}:${sequence.current++}`
    const seg = displayPath.split(/[\\/]/).filter(Boolean).pop() || displayPath
    rows.current.push({
      key,
      sourceKind: 'script-local-path',
      fileName: source,
      fileSize: 0,
      localPath: source,
      state: duplicate ? 'duplicate' : 'ready',
      error: duplicate ? t('重复路径，已跳过') : undefined,
      preview: duplicate ? undefined : {
        id: source,
        name: seg.replace(/\.(tar\.gz|tgz|tar)$/i, ''),
        version: t('本机路径'),
        signed: false,
        sha256: '',
        enabled: true,
        kind: 'script_local_path',
      },
    })
    publish()
    setOpen(true)
  }

  const start = async (retry = false) => {
    if (disabled || lock.current || rows.current.some(item => item.state === 'unconfirmed')) return
    const pending = rows.current.filter(item => item.state === (retry ? 'failed' : 'ready'))
    if (!pending.length) return
    const session = ++sessionRef.current
    lock.current = true
    setPhaseState('running')
    try {
      for (const item of pending) {
        if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
        update(item.key, { state: 'installing', error: undefined, percent: null })
        try {
          if (item.sourceKind === 'task-script-file') {
            if (!item.rawScript) throw new Error(t('脚本内容为空，请重新选择文件'))
            await request('POST', '/api/task-plugins/import', { rawScript: item.rawScript }, { retry: 'never' })
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            try { await onTaskPluginInstalled?.() } catch { /* ignore */ }
            update(item.key, { state: 'installed', error: undefined, percent: 100 })
            try { await refresh() } catch { /* ignore */ }
            continue
          }

          if (item.sourceKind === 'script-archive') {
            if (!item.file || !item.preview) throw new Error(t('无法读取脚本插件压缩包信息，请重新选择文件'))
            const archiveB64 = await readScriptArchive(item.file, maxScriptPackBytes, t)
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            const response = await request<{ operation?: ScriptOperation }>('POST', '/api/plugins/scripts/install-archive', {
              archiveB64,
              fileName: item.fileName,
              trusted: true,
              expectedId: item.preview.id,
              expectedName: item.preview.name,
              expectedVersion: item.preview.version,
              expectedSha256: item.preview.sha256,
            }, { retry: 'never' })
            if (response?.operation) {
              const finalOp = await waitScriptOperation(response.operation, request, t)
              if (finalOp.error || finalOp.stage === 'failed') {
                throw new Error(finalOp.error || t('脚本插件安装失败'))
              }
            }
            refreshPluginStartup()
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            update(item.key, { state: 'installed', error: undefined, percent: 100 })
            try { await refresh() } catch { /* ignore */ }
            continue
          }

          if (item.sourceKind === 'script-local-path') {
            const source = item.localPath || ''
            if (!source) throw new Error(t('缺少插件本机路径'))
            const response = await request<{ operation?: ScriptOperation }>('POST', '/api/plugins/scripts/install', {
              name: source,
              source,
              version: '',
              trusted: true,
              checkinAllowed: true,
            }, { retry: 'never' })
            if (response?.operation) {
              const finalOp = await waitScriptOperation(response.operation, request, t)
              if (finalOp.error || finalOp.stage === 'failed') {
                throw new Error(finalOp.error || t('脚本插件安装失败'))
              }
            }
            refreshPluginStartup()
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            update(item.key, { state: 'installed', error: undefined, percent: 100 })
            try { await refresh() } catch { /* ignore */ }
            continue
          }

          if (!item.file || !item.preview) throw new Error(t('无法读取插件包信息，请更新网关后重试'))
          const packB64 = await readZipPack(item.file, maxPackBytes, t)
          if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
          let response: PluginMutation | { operation: PluginOperation } | TaskInstallResult | CollectorInstallResult
          const query = new URLSearchParams({
            background: 'true',
            expected_id: item.preview.id,
            expected_version: item.preview.version,
            expected_sha256: item.preview.sha256,
          })
          try {
            response = await request('POST', `/api/plugins/install?${query}`, { packB64 }, { retry: 'never' })
          } catch (cause) {
            if (/超时|timeout|timed out|network|fetch|连接|网络/i.test(errorMessage(cause))) {
              throw new PluginOperationUnconfirmed(t('安装结果尚未确认，请查看插件状态后再重试'))
            }
            throw cause
          }
          if ('taskPlugin' in response) {
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            try { await onTaskPluginInstalled?.() } catch { /* ignore */ }
            update(item.key, { state: 'installed', error: undefined, percent: 100 })
            try { await refresh() } catch { /* ignore */ }
            continue
          }
          if ('collectorPack' in response) {
            if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
            try { await onCollectorInstalled?.() } catch { /* ignore */ }
            update(item.key, { state: 'installed', error: undefined, percent: 100 })
            try { await refresh() } catch { /* ignore */ }
            continue
          }
          let result: PluginMutation
          if ('operation' in response) {
            if (!response.operation) throw new PluginOperationUnconfirmed(t('安装结果尚未确认，请查看插件状态后再重试'))
            const operation = await waitPackOperation(response.operation, request, t, op => {
              remember(op)
              update(item.key, { percent: op.stage === 'downloading' ? op.percent : null })
            })
            if (operation.error) throw new Error(pluginInstallFailure(operation, t))
            if (!operation.done && !operation.hostError) throw new Error(t('插件安装未完成'))
            let state: PluginsPayload
            try { state = await request('GET', '/api/plugins?scope=installed&icons=url') }
            catch { throw new PluginOperationUnconfirmed(t('插件已安装，但读取状态失败，请刷新后查看结果')) }
            result = { ...state, pack: operation.result?.pack, hostError: operation.hostError, installNotice: operation.result?.installNotice }
          } else {
            result = response
          }
          let notice = result.hostError || result.installNotice || result.pack?.unavailableReason || ''
          if (!alive.current || scopeRef.current !== scope || sessionRef.current !== session) return
          try { await accept(result) }
          catch (cause) { notice = t('插件已安装，但刷新界面失败：{error}', { error: errorMessage(cause) }) }
          update(item.key, { state: notice ? 'warning' : 'installed', error: notice || undefined, percent: 100 })
        } catch (cause) {
          const unconfirmed = cause instanceof PluginOperationUnconfirmed
          update(item.key, { state: unconfirmed ? 'unconfirmed' : 'failed', error: errorMessage(cause), percent: null })
          if (unconfirmed) break
        }
        try { await refresh() } catch { /* ignore */ }
      }
    } finally {
      if (sessionRef.current === session) {
        lock.current = false
        if (alive.current) {
          if (scopeRef.current !== scope) {
            rows.current = []
            setResults([])
            setOpen(false)
            setPhaseState('ready')
          } else {
            setPhaseState('done')
          }
        }
      }
    }
  }

  const reset = () => {
    if (phaseRef.current === 'running') return
    sessionRef.current += 1
    lock.current = false
    rows.current = []
    publish()
    setPhaseState('ready')
  }

  const close = () => {
    if (phaseRef.current === 'running') { setOpen(false); return }
    reset()
    setOpen(false)
  }

  return {
    open,
    setOpen,
    close,
    results,
    phase,
    installing: phase === 'running',
    running: phase === 'running' || phase === 'preparing',
    backgroundVisible: !open && (phase === 'running' || phase === 'done') && results.length > 0,
    addFiles,
    addLocalScriptPath,
    start,
    reset,
    show: () => {
      if (disabled && phaseRef.current !== 'running') return
      if (phaseRef.current === 'done') reset()
      setOpen(true)
    },
    remove: (key: string) => {
      if (!lock.current) {
        rows.current = rows.current.filter(item => item.key !== key)
        publish()
      }
    },
  }
}

export type PluginFileInstallModel = ReturnType<typeof usePluginFileInstall>

export function PluginFileInstallProgress({ model, t }: { model: PluginFileInstallModel; t: PluginTranslate }) {
  if (!model.backgroundVisible) return null
  const { done, total, succeeded, failed, warnings, current, unconfirmed } = summarizeFileInstall(model.results)
  const running = model.installing
  return (
    <PluginTaskProgressBar
      running={running}
      title={running ? t('正在安装本地插件…') : unconfirmed ? t('本批已暂停，请先确认插件状态，再处理剩余文件。') : t('本地安装结果')}
      done={done}
      total={total}
      detail={
        current
          ? current.preview?.name || current.fileName
          : !running
            ? t('完成 {done} 个 · 失败 {failed} 个 · 需检查 {warnings} 个', { done: succeeded, failed, warnings })
            : undefined
      }
      progressLabel={t('插件安装进度')}
      onInspect={() => model.setOpen(true)}
      onClose={running ? undefined : model.reset}
      t={t}
    />
  )
}
