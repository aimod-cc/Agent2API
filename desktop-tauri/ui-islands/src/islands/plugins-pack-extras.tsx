/**
 * 插件详情弹窗内的扩展区域：把原本散落在「设置 → 提供商」和「自动维护 → 插件维护任务」里的内容
 * 按插件归属统一收拢到这里，让用户在一个弹窗里完成该插件的全部配置与环境维护。
 */

import * as React from 'react'
import { Alert, Button, Card, Collapsible, CollapsibleContent, CollapsibleTrigger, Input, Label, Spinner, Switch } from '@ui'
import { t } from '../i18n'
import { api } from './plugins-shared'
import type { PackSummary } from './plugins-types'
import { ProviderSettingsCard } from '../../../ui-shared/provider-settings-card'
import {
  matchesProviderSettings,
  providerSettingsKey,
  type ProviderSettingsRow,
  type ProviderSettingValue,
  type UpstreamSyncStatus,
} from '../../../ui-shared/provider-settings'
import {
  isCheckinTask,
  pluginTaskRunning,
  type PluginTaskRow,
} from '../../../ui-shared/plugin-task-types'
import { ClineHeadersSection, ZCodeCaptchaPoolSection } from './plugins-pack-admin-panels'

/** Antigravity 的 CLI 检测与下载属于按需环境操作，不需要定时开关和 86400 秒间隔展示 */
function isEnvironmentActionTask(row: PluginTaskRow): boolean {
  return row.provider === 'antigravity' && (row.task.id === 'check_cli' || row.task.id === 'install_cli')
}

function actionButtonLabel(row: PluginTaskRow, running: boolean): string {
  if (running) return t('执行中…')
  if (row.task.id === 'check_cli') return t('检测状态')
  if (row.task.id === 'install_cli') return t('下载 / 更新')
  return t('立即执行')
}

function latestRunSummary(row: PluginTaskRow, running: boolean): { text: string; isError: boolean } {
  if (running) return { text: t('执行中…'), isError: false }
  if (row.unavailable) return { text: row.unavailable, isError: true }
  if (row.operation?.error) return { text: row.operation.error, isError: true }
  const latest = row.runs.reduce<PluginTaskRow['runs'][number] | null>((best, run) => {
    if (!best) return run
    return (run.lastRunAt || 0) >= (best.lastRunAt || 0) ? run : best
  }, null)
  if (latest) {
    if (latest.running) return { text: t('执行中…'), isError: false }
    if (latest.error) return { text: latest.error, isError: true }
    if (latest.result) {
      const time = latest.lastRunAt > 0 ? ` · ${new Date(latest.lastRunAt).toLocaleString()}` : ''
      return { text: `${latest.result}${time}`, isError: false }
    }
  }
  return { text: t('尚未执行'), isError: false }
}

function PluginPackTasksSection({
  tasks,
  disabled,
  refresh,
}: {
  tasks: PluginTaskRow[]
  disabled: boolean
  refresh: () => Promise<void>
}) {
  const [busyKey, setBusyKey] = React.useState('')
  const [error, setError] = React.useState('')
  const [notice, setNotice] = React.useState('')
  const [timesDraft, setTimesDraft] = React.useState<Record<string, string>>({})
  const alive = React.useRef(true)
  const locked = React.useRef(false)

  React.useEffect(() => {
    alive.current = true
    return () => { alive.current = false }
  }, [])

  async function execute(row: PluginTaskRow, settings?: { enabled?: boolean; times?: string[] }, account?: string) {
    const taskKey = `${row.provider}:${row.task.id}`
    const key = account ? `${taskKey}:${account}` : taskKey
    const alreadyRunning = account
      ? row.runs.some(item => item.account === account && item.running)
      : pluginTaskRunning(row)
    if (disabled || row.unavailable || locked.current || (!settings && alreadyRunning)) return
    locked.current = true
    setBusyKey(key)
    setError('')
    setNotice('')
    try {
      const result = await api<{ accepted?: boolean }>(
        settings ? 'PATCH' : 'POST',
        settings ? '/api/plugins/tasks' : '/api/plugins/tasks/run',
        {
          provider: row.provider,
          task: row.task.id,
          ...(settings ? { settings } : account ? { account, background: true } : { background: true }),
        },
      )
      if (!alive.current) return
      if (settings?.times) {
        setTimesDraft(prev => {
          const next = { ...prev }
          delete next[key]
          return next
        })
      }
      if (result?.accepted === true) {
        setNotice(t('已开始执行，结果会自动更新。'))
      }
      await refresh()
    } catch (cause) {
      if (alive.current) setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      locked.current = false
      if (alive.current) setBusyKey('')
    }
  }

  if (!tasks.length) return null

  const envActions = tasks.filter(isEnvironmentActionTask)
  const periodicTasks = tasks.filter(row => !isEnvironmentActionTask(row))

  return (
    <div className='flex flex-col gap-3'>
      {error ? <Alert variant='destructive' className='whitespace-pre-wrap break-words'>{error}</Alert> : null}
      {notice ? <p role='status' className='m-0 text-xs text-muted-foreground'>{notice}</p> : null}

      {envActions.length > 0 ? (
        <Card className='min-w-0 overflow-hidden'>
          <div className='border-b border-hairline px-3.5 py-2.5'>
            <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('运行环境')}</h3>
          </div>
          <div className='divide-y divide-hairline'>
            {envActions.map(row => {
              const key = `${row.provider}:${row.task.id}`
              const running = pluginTaskRunning(row) || busyKey === key
              const blocked = disabled || Boolean(busyKey) || Boolean(row.unavailable)
              const summary = latestRunSummary(row, running)
              return (
                <div key={key} className='flex flex-col gap-1.5 px-3.5 py-3'>
                  <div className='flex flex-wrap items-center justify-between gap-2'>
                    <span className='text-[13px] font-medium text-foreground'>{t(row.task.label)}</span>
                    <Button
                      type='button'
                      size='sm'
                      variant='outline'
                      disabled={blocked || running}
                      onClick={() => void execute(row)}
                    >
                      {actionButtonLabel(row, running)}
                    </Button>
                  </div>
                  <p
                    className={`m-0 whitespace-pre-wrap break-words text-[12px] ${
                      summary.isError ? 'text-destructive' : 'text-muted-foreground'
                    }`}
                  >
                    {summary.text}
                  </p>
                </div>
              )
            })}
          </div>
        </Card>
      ) : null}

      {periodicTasks.length > 0 ? (
        <Card className='min-w-0 overflow-hidden'>
          <div className='border-b border-hairline px-3.5 py-2.5'>
            <h3 className='m-0 text-[13px] font-semibold text-foreground'>{t('后台维护任务')}</h3>
          </div>
          <div className='divide-y divide-hairline'>
            {periodicTasks.map(row => {
              const key = `${row.provider}:${row.task.id}`
              const running = pluginTaskRunning(row) || busyKey === key
              const blocked = disabled || Boolean(busyKey) || Boolean(row.unavailable)
              const last = row.runs.reduce((at, run) => Math.max(at, run.lastRunAt || 0), row.operation?.at || 0)
              return (
                <div key={key} className='flex flex-col gap-2 px-3.5 py-3'>
                  <div className='flex flex-wrap items-center gap-3'>
                    <Label className='flex min-w-0 flex-1 items-center gap-2 text-[13px]'>
                      <Switch
                        checked={row.task.enabled}
                        disabled={blocked}
                        onCheckedChange={enabled => void execute(row, { enabled })}
                      />
                      <span className='break-words'>{t(row.task.label)}</span>
                    </Label>
                    <Button
                      type='button'
                      size='sm'
                      variant='outline'
                      disabled={blocked || running}
                      onClick={() => void execute(row)}
                    >
                      {running ? t('执行中…') : t('立即执行')}
                    </Button>
                  </div>
                  {row.task.times.length > 0 ? (
                    <div className='flex flex-wrap items-center gap-2'>
                      <Input
                        className='h-8 min-w-36 flex-1'
                        aria-label={t('执行时刻')}
                        disabled={blocked}
                        value={timesDraft[key] ?? row.task.times.join(', ')}
                        onChange={event => {
                          const value = event.currentTarget.value
                          setTimesDraft(prev => ({ ...prev, [key]: value }))
                        }}
                      />
                      <span className='text-xs text-muted-foreground'>
                        UTC {row.task.utc_offset_minutes >= 0 ? '+' : ''}{row.task.utc_offset_minutes / 60}
                      </span>
                      <Button
                        type='button'
                        size='sm'
                        disabled={blocked || timesDraft[key] === undefined}
                        onClick={() => void execute(row, {
                          times: (timesDraft[key] ?? row.task.times.join(','))
                            .split(/[,，\s]+/)
                            .map(v => v.trim())
                            .filter(Boolean),
                        })}
                      >
                        {t('保存')}
                      </Button>
                    </div>
                  ) : row.task.interval_ms ? (
                    <p className='m-0 text-xs text-muted-foreground'>
                      {t('执行间隔：{seconds} 秒', { seconds: row.task.interval_ms / 1000 })}
                    </p>
                  ) : null}
                  {row.unavailable ? (
                    <p role='status' className='m-0 whitespace-pre-wrap break-words text-xs text-destructive'>
                      {row.unavailable}
                    </p>
                  ) : null}
                  {row.operation?.error ? (
                    <p className='m-0 whitespace-pre-wrap break-words text-xs text-destructive'>
                      {row.operation.error}
                    </p>
                  ) : null}
                  {row.runs.length > 0 ? (
                    <Collapsible>
                      <CollapsibleTrigger className='h-auto px-0 py-0.5 text-xs text-muted-foreground'>
                        {t('查看最近执行结果')}{last > 0 ? ` · ${new Date(last).toLocaleString()}` : ''}
                      </CollapsibleTrigger>
                      <CollapsibleContent className='mt-1 flex max-h-48 flex-col gap-1.5 overflow-y-auto'>
                        {row.runs.map(run => {
                          const accountKey = `${row.provider}:${row.task.id}:${run.account}`
                          const accountRunning = run.running || busyKey === accountKey
                          const isIssue = Boolean(run.error || run.interrupted)
                          return (
                            <div key={run.account} className='flex items-center justify-between gap-2 text-xs text-muted-foreground'>
                              <p className='m-0 min-w-0 flex-1 break-words'>
                                <span className='font-medium text-foreground'>{run.name || run.account}</span> · {run.running ? t('执行中…') : run.error || run.result || t('尚未执行')}
                              </p>
                              <Button
                                type='button'
                                size='xs'
                                variant={isIssue || accountRunning ? 'outline' : 'ghost'}
                                className='h-6 shrink-0 px-2 text-[11px]'
                                disabled={blocked || accountRunning}
                                onClick={() => void execute(row, undefined, run.account)}
                              >
                                {accountRunning ? (
                                  <>
                                    <Spinner className='size-2.5' />
                                    <span>{t('运行中')}</span>
                                  </>
                                ) : t('重试')}
                              </Button>
                            </div>
                          )
                        })}
                      </CollapsibleContent>
                    </Collapsible>
                  ) : (
                    <p className='m-0 text-xs text-muted-foreground'>
                      {running ? t('执行中…') : row.unavailable || row.operation?.error ? t('结果未确认') : t('尚未执行')}
                    </p>
                  )}
                </div>
              )
            })}
          </div>
        </Card>
      ) : null}
    </div>
  )
}

export function PluginPackExtras({
  pack,
  disabled,
}: {
  pack: PackSummary
  disabled: boolean
}) {
  const providerIds = React.useMemo(() => pack.providers.map(p => p.id), [pack.providers])
  const providerSet = React.useMemo(() => new Set(providerIds), [providerIds])
  const active = pack.enabled && pack.supportState !== 'legacy_unsupported' && providerIds.length > 0
  const locale = window.wbI18n?.locale?.() || 'zh-CN'

  const [settingsRows, setSettingsRows] = React.useState<ProviderSettingsRow[]>([])
  const [taskRows, setTaskRows] = React.useState<PluginTaskRow[]>([])
  const endpointRef = React.useRef('/api/provider-settings')
  const aliveRef = React.useRef(true)

  React.useEffect(() => {
    aliveRef.current = true
    return () => { aliveRef.current = false }
  }, [])

  const loadSettings = React.useCallback(async () => {
    if (!active) {
      if (aliveRef.current) setSettingsRows([])
      return
    }
    try {
      let result: { settings?: ProviderSettingsRow[] }
      try {
        result = await api<{ settings?: ProviderSettingsRow[] }>('GET', endpointRef.current)
      } catch (cause) {
        const status = cause && typeof cause === 'object' && 'status' in cause ? cause.status : undefined
        if (endpointRef.current !== '/api/provider-settings' || status !== 404) throw cause
        result = await api<{ settings?: ProviderSettingsRow[] }>('GET', '/api/plugins/provider-settings')
        endpointRef.current = '/api/plugins/provider-settings'
      }
      if (!aliveRef.current || !Array.isArray(result?.settings)) return
      const seen = new Set<string>()
      const matched: ProviderSettingsRow[] = []
      for (const row of result.settings) {
        if (!providerIds.some(id => matchesProviderSettings(row, id))) continue
        const key = providerSettingsKey(row)
        if (seen.has(key)) continue
        seen.add(key)
        matched.push(row)
      }
      setSettingsRows(matched)
    } catch {
      // 插件尚未就绪或无专属设置时静默保持空列表，避免阻塞详情弹窗展示
    }
  }, [active, providerIds])

  const loadTasks = React.useCallback(async () => {
    if (!active) {
      if (aliveRef.current) setTaskRows([])
      return
    }
    try {
      const result = await api<{ tasks?: PluginTaskRow[] }>('GET', '/api/plugins/tasks')
      if (!aliveRef.current || !Array.isArray(result?.tasks)) return
      setTaskRows(result.tasks.filter(row => !isCheckinTask(row) && providerSet.has(row.provider)))
    } catch {
      // 无维护任务或网关暂未就绪时静默忽略
    }
  }, [active, providerSet])

  React.useEffect(() => {
    void loadSettings()
    void loadTasks()
  }, [loadSettings, loadTasks])

  // 当插件内的环境操作或维护任务正在执行时自动轮询，实时刷新执行结果
  const anyTaskRunning = taskRows.some(pluginTaskRunning)
  React.useEffect(() => {
    if (!active || !anyTaskRunning) return
    const timer = window.setInterval(() => {
      if (!document.hidden) void loadTasks()
    }, 2500)
    return () => window.clearInterval(timer)
  }, [active, anyTaskRunning, loadTasks])

  const saveValues = React.useCallback(async (
    row: ProviderSettingsRow,
    values: Record<string, ProviderSettingValue>,
  ): Promise<ProviderSettingsRow> => {
    const result = await api<ProviderSettingsRow>('PATCH', endpointRef.current, {
      provider: row.provider,
      revision: row.revision,
      values,
    })
    if (aliveRef.current) {
      setSettingsRows(prev => prev.map(item => (
        providerSettingsKey(item) === providerSettingsKey(row)
          ? { ...result, label: item.label, group: result.group || item.group }
          : item
      )))
    }
    return result
  }, [])

  const syncUpstream = React.useCallback(async (
    sourceId: string,
  ): Promise<{ version?: string | null; status?: UpstreamSyncStatus }> => {
    const syncPath = endpointRef.current === '/api/plugins/provider-settings'
      ? '/api/plugins/provider-settings/upstream-sync'
      : '/api/provider-settings/upstream-sync'
    try {
      return await api<{ version?: string | null; status?: UpstreamSyncStatus }>('POST', syncPath, { sourceId })
    } catch (cause) {
      const status = cause && typeof cause === 'object' && 'status' in cause ? cause.status : undefined
      if (syncPath !== '/api/provider-settings/upstream-sync' || status !== 404) throw cause
      return await api<{ version?: string | null; status?: UpstreamSyncStatus }>(
        'POST',
        '/api/plugins/provider-settings/upstream-sync',
        { sourceId },
      )
    }
  }, [])

  if (!active) return null

  const verificationProviders = ((window as unknown as {
    wbApp?: { getState?: () => { accountVerificationProviders?: string[] } }
  }).wbApp?.getState?.()?.accountVerificationProviders) ?? []
  const showZCodePool = providerSet.has('zcode') || providerSet.has('zcode-intl')
    || verificationProviders.some(id => providerSet.has(id))
  const showClineHeaders = providerSet.has('cline-free') || providerSet.has('cline')

  if (!settingsRows.length && !taskRows.length && !showZCodePool && !showClineHeaders) {
    return null
  }

  return (
    <div className='flex flex-col gap-3'>
      {settingsRows.map(row => (
        <ProviderSettingsCard
          key={providerSettingsKey(row)}
          row={row}
          t={t}
          locale={locale}
          saveValues={saveValues}
          syncUpstream={syncUpstream}
          refresh={loadSettings}
          onDirtyChange={() => {}}
        />
      ))}
      <PluginPackTasksSection tasks={taskRows} disabled={disabled} refresh={loadTasks} />
      {showZCodePool ? <ZCodeCaptchaPoolSection disabled={disabled} /> : null}
      {showClineHeaders ? <ClineHeadersSection disabled={disabled} /> : null}
    </div>
  )
}
