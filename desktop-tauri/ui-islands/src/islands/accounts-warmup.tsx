import * as React from 'react'
import {
  Button, Checkbox, Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter,
  DialogHeader, DialogTitle, Field, FieldLabel, Input, SegmentedControl, Select, SelectContent,
  SelectItem, SelectTrigger, SelectValue, Spinner, Switch, cn,
} from '@ui'
import { t } from '../i18n'
import { errorMessage, shared, toast } from './accounts-shared'
import { syncBalancesSnapshot } from './accounts-data'
import type {
  MaintenanceDetail, WarmupConfigPayload, WarmupProviderOption, WarmupWindowTarget,
} from '../../../ui-shared/maintenance-types'

export type ManualWarmupDraft = {
  /** providerId -> (groupId -> model) */
  targets: Record<string, Record<string, string>>
  onlyFullWindow: boolean
  windowTarget: WarmupWindowTarget
  prompt: string
}

type WarmupBannerState = {
  runId: string
  label: string
  status: 'running' | 'completed' | 'partial' | 'failed' | 'skipped' | 'interrupted'
  refreshed: number
  skipped: number
  failed: number
  total: number
  error?: string
}

type WarmupUiState = {
  dialog: { title: string; accountIds: string[] } | null
  banner: WarmupBannerState | null
}

let uiState: WarmupUiState = { dialog: null, banner: null }
const listeners = new Set<() => void>()
let pollTimer = 0

function emit(): void {
  for (const listener of listeners) listener()
}

function setUiState(patch: Partial<WarmupUiState>): void {
  uiState = { ...uiState, ...patch }
  emit()
}

function subscribeWarmup(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

export function openManualWarmupDialog(title: string, accountIds: string[]): void {
  if (!accountIds.length) {
    toast(t('没有可预热的启用账号'), 'err')
    return
  }
  setUiState({ dialog: { title, accountIds } })
}

export function closeManualWarmupDialog(): void {
  setUiState({ dialog: null })
}

export function dismissWarmupBanner(): void {
  if (pollTimer) {
    window.clearInterval(pollTimer)
    pollTimer = 0
  }
  setUiState({ banner: null })
}

function pollWarmupRun(runId: string, label: string): void {
  if (pollTimer) {
    window.clearInterval(pollTimer)
    pollTimer = 0
  }
  const check = async () => {
    const bridge = shared().workbuddyDesktop
    if (!bridge?.getMaintenanceRecord) {
      if (pollTimer) { window.clearInterval(pollTimer); pollTimer = 0 }
      return
    }
    try {
      const detail: MaintenanceDetail = await bridge.getMaintenanceRecord(runId)
      const finished = detail.status !== 'running'
      setUiState({
        banner: {
          runId,
          label,
          status: detail.status,
          refreshed: detail.refreshed,
          skipped: detail.skipped,
          failed: detail.failed,
          total: detail.total,
          error: detail.error || undefined,
        },
      })
      if (finished) {
        if (pollTimer) { window.clearInterval(pollTimer); pollTimer = 0 }
        const kind = detail.failed > 0 ? 'err' : 'ok'
        toast(
          t('{label}完成：成功 {ok} 项，跳过 {skip}，失败 {fail}', {
            label,
            ok: detail.refreshed,
            skip: detail.skipped,
            fail: detail.failed,
          }),
          kind,
        )
        void syncBalancesSnapshot()
      }
    } catch {
      /* 下次轮询重试 */
    }
  }
  pollTimer = window.setInterval(() => { void check() }, 1800)
}

export async function startManualWarmupRun(
  label: string,
  accountIds: string[],
  draft: ManualWarmupDraft,
): Promise<boolean> {
  const bridge = shared().workbuddyDesktop
  if (!bridge?.runManualWarmup) {
    toast(t('预热接口不可用，请更新网关并重新打开页面'), 'err')
    return false
  }
  try {
    const detail = await bridge.runManualWarmup({
      accountIds,
      targets: draft.targets,
      onlyFullWindow: draft.onlyFullWindow,
      windowTarget: draft.windowTarget,
      prompt: draft.prompt.trim() || '你好',
    })
    setUiState({
      banner: {
        runId: detail.id,
        label,
        status: detail.status,
        refreshed: detail.refreshed,
        skipped: detail.skipped,
        failed: detail.failed,
        total: detail.total,
      },
    })
    if (detail.status === 'running') {
      toast(t('已开始预热，完成后会自动刷新余额'), 'ok')
      pollWarmupRun(detail.id, label)
    } else {
      void syncBalancesSnapshot()
    }
    return true
  } catch (cause) {
    toast(errorMessage(cause), 'err')
    return false
  }
}

export function useWarmupOptionsForAccounts(accountIds: string[]): {
  loading: boolean
  error: string
  providers: WarmupProviderOption[]
  draft: ManualWarmupDraft
  setDraft: React.Dispatch<React.SetStateAction<ManualWarmupDraft>>
} {
  const [loading, setLoading] = React.useState(true)
  const [error, setError] = React.useState('')
  const [providers, setProviders] = React.useState<WarmupProviderOption[]>([])
  const [draft, setDraft] = React.useState<ManualWarmupDraft>({
    targets: {},
    onlyFullWindow: true,
    windowTarget: 'weekly',
    prompt: '你好',
  })
  const idsKey = accountIds.join(',')

  React.useEffect(() => {
    let alive = true
    const load = async () => {
      const bridge = shared().workbuddyDesktop
      if (!bridge?.getWarmupConfig) {
        setError(t('当前网关不支持账号预热，请先更新网关'))
        setLoading(false)
        return
      }
      setLoading(true)
      try {
        const data: WarmupConfigPayload = await bridge.getWarmupConfig()
        if (!alive) return
        const idSet = new Set(accountIds)
        const matched = (data.providers || [])
          .map(p => ({ ...p, accounts: p.accounts.filter(a => idSet.has(a.id) && a.enabled) }))
          .filter(p => p.accounts.length > 0)
        const initialTargets: Record<string, Record<string, string>> = {}
        for (const p of matched) {
          const savedRule = data.config.providers?.[p.id]
          const map: Record<string, string> = {}
          for (const g of p.groups) {
            const preferred = savedRule?.targets?.[g.id] || g.defaultModel || g.models[0] || ''
            if (preferred) map[g.id] = preferred
          }
          if (Object.keys(map).length > 0) initialTargets[p.id] = map
        }
        setProviders(matched)
        setDraft({
          targets: initialTargets,
          onlyFullWindow: data.config.onlyFullWindow ?? true,
          windowTarget: data.config.windowTarget || 'weekly',
          prompt: data.config.prompt || '你好',
        })
        setError('')
      } catch (cause) {
        if (alive) setError(errorMessage(cause))
      } finally {
        if (alive) setLoading(false)
      }
    }
    void load()
    return () => { alive = false }
  }, [idsKey])

  return { loading, error, providers, draft, setDraft }
}

export function WarmupConfigPicker({
  providers,
  draft,
  onChange,
  disabled = false,
}: {
  providers: WarmupProviderOption[]
  draft: ManualWarmupDraft
  onChange: React.Dispatch<React.SetStateAction<ManualWarmupDraft>>
  disabled?: boolean
}) {
  const showProviderPrefix = providers.length > 1

  const toggleGroup = (providerId: string, groupId: string, defaultModel: string, checked: boolean) => {
    onChange(prev => {
      const providerTargets = { ...(prev.targets[providerId] || {}) }
      if (checked) {
        if (defaultModel) providerTargets[groupId] = providerTargets[groupId] || defaultModel
      } else {
        delete providerTargets[groupId]
      }
      const nextTargets = { ...prev.targets }
      if (Object.keys(providerTargets).length > 0) nextTargets[providerId] = providerTargets
      else delete nextTargets[providerId]
      return { ...prev, targets: nextTargets }
    })
  }

  const changeModel = (providerId: string, groupId: string, model: string) => {
    onChange(prev => ({
      ...prev,
      targets: {
        ...prev.targets,
        [providerId]: {
          ...(prev.targets[providerId] || {}),
          [groupId]: model,
        },
      },
    }))
  }

  return (
    <div className='flex flex-col gap-3'>
      <div className='flex flex-col gap-1.5'>
        <span className='text-xs font-medium'>{t('预热配额组与模型')}</span>
        {providers.flatMap(provider => provider.groups.map(group => {
          const checked = Boolean(draft.targets[provider.id]?.[group.id])
          const currentModel = draft.targets[provider.id]?.[group.id] || group.defaultModel || group.models[0] || ''
          const modelList = group.models.length ? group.models : (currentModel ? [currentModel] : [])
          const label = showProviderPrefix ? `${provider.label} · ${group.name}` : group.name
          return (
            <div
              key={`${provider.id}:${group.id}`}
              className='flex items-center justify-between gap-2 rounded-sm border border-hairline bg-surface-2 px-3 py-2 text-xs'
            >
              <label className='flex cursor-pointer items-center gap-2'>
                <Checkbox
                  checked={checked}
                  disabled={disabled || (!currentModel && modelList.length === 0)}
                  onCheckedChange={v => toggleGroup(provider.id, group.id, currentModel, v === true)}
                />
                <span className='font-medium'>{label}</span>
              </label>
              {modelList.length > 0 ? (
                <Select
                  value={currentModel}
                  disabled={disabled || !checked}
                  onValueChange={val => { if (val) changeModel(provider.id, group.id, val) }}
                >
                  <SelectTrigger className='h-6 w-[196px] font-mono text-[11px]' aria-label={label}>
                    <SelectValue>{currentModel || t('选择模型')}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    {modelList.map(m => <SelectItem key={m} value={m}>{m}</SelectItem>)}
                  </SelectContent>
                </Select>
              ) : (
                <span className='text-[11px] text-muted-foreground'>{t('暂无可用对话模型')}</span>
              )}
            </div>
          )
        }))}
      </div>

      <Field>
        <FieldLabel>{t('预热提示词')}</FieldLabel>
        <Input
          value={draft.prompt}
          disabled={disabled}
          placeholder='你好'
          onChange={e => onChange(prev => ({ ...prev, prompt: e.target.value }))}
        />
      </Field>

      <div className='flex flex-col gap-2.5 rounded-sm border border-hairline bg-surface-2 px-3 py-2.5 text-xs'>
        <div className='flex items-center justify-between gap-3'>
          <div>
            <div className='font-medium'>{t('仅预热满额（100%）未计时窗口')}</div>
            <div className='text-[11px] text-muted-foreground'>{t('已在倒计时中的自动跳过')}</div>
          </div>
          <Switch
            checked={draft.onlyFullWindow}
            disabled={disabled}
            onCheckedChange={onlyFullWindow => onChange(prev => ({ ...prev, onlyFullWindow }))}
            aria-label={t('仅预热满额未计时窗口')}
          />
        </div>
        {draft.onlyFullWindow ? (
          <div className='flex items-center justify-between gap-2 border-t border-hairline pt-2'>
            <span className='text-[11.5px] text-muted-foreground'>{t('判定依据')}</span>
            <SegmentedControl<WarmupWindowTarget>
              aria-label={t('满额判定窗口')}
              value={draft.windowTarget}
              onValueChange={windowTarget => onChange(prev => ({ ...prev, windowTarget }))}
              options={[
                { value: 'weekly', label: t('每周') },
                { value: '5h', label: t('5 小时') },
                { value: 'either', label: t('任一') },
              ]}
            />
          </div>
        ) : null}
      </div>
    </div>
  )
}

export function hasSelectedWarmupTargets(draft: ManualWarmupDraft): boolean {
  return Object.values(draft.targets).some(map => Object.values(map).some(model => Boolean(model.trim())))
}

export function AccountWarmupDialogHost() {
  const state = React.useSyncExternalStore(subscribeWarmup, () => uiState)
  if (!state.dialog) return null
  return <ManualWarmupModal title={state.dialog.title} accountIds={state.dialog.accountIds} onClose={closeManualWarmupDialog} />
}

function ManualWarmupModal({ title, accountIds, onClose }: {
  title: string
  accountIds: string[]
  onClose: () => void
}) {
  const { loading, error, providers, draft, setDraft } = useWarmupOptionsForAccounts(accountIds)
  const [submitting, setSubmitting] = React.useState(false)
  const enabledCount = providers.reduce((sum, p) => sum + p.accounts.length, 0)
  const canStart = !loading && !submitting && !error && enabledCount > 0 && hasSelectedWarmupTargets(draft)

  const handleStart = async () => {
    if (!canStart) return
    setSubmitting(true)
    const ok = await startManualWarmupRun(title, accountIds, draft)
    setSubmitting(false)
    if (ok) onClose()
  }

  return (
    <Dialog open onOpenChange={open => { if (!open && !submitting) onClose() }}>
      <DialogContent className='w-[min(500px,calc(100vw-32px))]' showCloseButton={!submitting}>
        <DialogHeader className='flex-col items-start gap-1'>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription className='text-xs text-muted-foreground'>
            {loading
              ? t('正在读取可预热的配额分组…')
              : t('共 {n} 个启用账号，发送极简对话以启动重置倒计时。', { n: enabledCount })}
          </DialogDescription>
        </DialogHeader>

        <DialogBody>
          {loading ? (
            <div className='flex items-center gap-2 py-4 text-xs text-muted-foreground'>
              <Spinner />
              <span>{t('正在加载…')}</span>
            </div>
          ) : error ? (
            <p className='text-xs text-destructive'>{error}</p>
          ) : enabledCount === 0 ? (
            <p className='text-xs text-muted-foreground'>{t('所选账号均已禁用或暂无可用配置，无法预热。')}</p>
          ) : (
            <WarmupConfigPicker providers={providers} draft={draft} onChange={setDraft} disabled={submitting} />
          )}
        </DialogBody>

        <DialogFooter>
          <Button type='button' variant='ghost' disabled={submitting} onClick={onClose}>{t('取消')}</Button>
          <Button type='button' variant='default' disabled={!canStart} onClick={() => void handleStart()}>
            {submitting ? <Spinner /> : null}
            {submitting ? t('启动中…') : t('开始预热')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function AccountWarmupBanner() {
  const banner = React.useSyncExternalStore(subscribeWarmup, () => uiState.banner)
  if (!banner) return null
  const running = banner.status === 'running'
  const failed = banner.failed > 0 || banner.status === 'failed'

  const openInMaintenance = () => {
    shared().wbApp?.showPage?.('tasks')
    window.dispatchEvent(new CustomEvent('wb:maintenance-focus', {
      detail: { taskId: 'accountWarmup', runId: banner.runId },
    }))
  }

  return (
    <div
      role='status'
      className={cn(
        'flex items-center justify-between gap-3 border-b border-hairline px-3.5 py-2 text-xs',
        running ? 'bg-primary-soft/50' : failed ? 'bg-destructive-soft/50' : 'bg-success-soft/50',
      )}
    >
      <div className='flex min-w-0 items-center gap-2 tabular-nums'>
        {running ? <Spinner className='size-3.5 text-primary' /> : null}
        <span className='truncate'>
          {running
            ? t('{label}：正在预热中，完成后将自动刷新余额…', { label: banner.label })
            : t('{label}完成：成功 {ok} 项，跳过 {skip}，失败 {fail}', {
              label: banner.label,
              ok: banner.refreshed,
              skip: banner.skipped,
              fail: banner.failed,
            })}
        </span>
      </div>
      <div className='flex shrink-0 items-center gap-1.5'>
        <Button type='button' variant='ghost' size='xs' onClick={openInMaintenance}>
          {t('在自动维护中查看记录')}
        </Button>
        {!running ? (
          <Button type='button' variant='ghost' size='xs' onClick={dismissWarmupBanner}>
            {t('关闭')}
          </Button>
        ) : null}
      </div>
    </div>
  )
}
