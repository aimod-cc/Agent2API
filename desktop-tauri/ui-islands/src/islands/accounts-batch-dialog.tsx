/** 分组设置与顶栏勾选账号共用的批量操作面板与弹窗。 */

import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader,
  DialogTitle, Input, Progress, ProgressIndicator, ProgressTrack,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
  Tooltip, TooltipContent, TooltipProvider, TooltipTrigger,
  Field, FieldLabel, FieldSet,
} from '@ui'
import '../styles/accounts-group-settings.css'
import { t } from '../i18n'
import {
  ACCOUNT_CONCURRENCY_MAX as CONC_MAX,
  ACCOUNT_RPM_MAX as RPM_MAX,
  ACCOUNT_RPM_WAIT_DEFAULT as RPM_WAIT_DEFAULT,
  ACCOUNT_RPM_WAIT_MAX as RPM_WAIT_MAX,
  errorMessage, esc, shared, toast,
  type AccountRecord, type BatchAccountsPayload, type BatchAccountsResult, type BatchLimiterMode, type LimiterGroup,
} from './accounts-shared'
import {
  displayNameOf, providerFeatures, providerOf, supportsProxyRotate, supportsUsage,
} from './accounts-domain'
import { allAccounts, findAccount, syncBalancesSnapshot } from './accounts-data'
import { confirmBatchResult, refreshSavedAccounts } from './accounts-update'
import { refreshAccountTokens, type BatchTokenRefreshProgress } from './accounts-batch-refresh'
import {
  hasSelectedWarmupTargets, startManualWarmupRun, useWarmupOptionsForAccounts, WarmupConfigPicker,
} from './accounts-warmup'
import { limiterDraftOf, LimiterSection } from './accounts-dialog-limiter'
import { readUsageDraft, UsageSettingsSection, usageDraftOf, type UsageDraft } from './accounts-dialog-usage'
import { draftOfProxy, ProxyForm, readProxyDraft, type ProxyDraft } from './accounts-proxy-form'

export type BatchPanelFooterState = {
  busy: boolean
  canExecute: boolean
  destructive: boolean
  verb: string
}

const BATCH_ACTIONS = [
  { value: 'proxy', label: () => t('修改代理') },
  { value: 'concurrency', label: () => t('并发上限') },
  { value: 'rateLimit', label: () => t('请求速率') },
  { value: 'usageQuery', label: () => t('查询设置') },
  { value: 'limiters', label: () => t('限制器') },
  { value: 'refresh', label: () => t('刷新 Token') },
  { value: 'enable', label: () => t('启用') },
  { value: 'disable', label: () => t('禁用') },
  { value: 'warmup', label: () => t('预热') },
  { value: 'remove', label: () => t('删除'), danger: true },
] as const

const LIMITER_MODES: Array<{ value: BatchLimiterMode; label: () => string }> = [
  { value: 'append', label: () => t('追加规则（保留原有）') },
  { value: 'replace', label: () => t('替换全部规则') },
  { value: 'enable', label: () => t('启用全部规则') },
  { value: 'disable', label: () => t('停用全部规则') },
  { value: 'clear', label: () => t('清空全部规则') },
]

function labelOf(account: AccountRecord | null | undefined): string {
  return displayNameOf(account) || account?.id || ''
}

function BatchInfoIcon() {
  return (
    <span
      className='inline-flex shrink-0'
      aria-hidden='true'
      dangerouslySetInnerHTML={{
        __html: shared().wbIcons?.icon?.('info', 12)
          || '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="12" cy="12" r="8.4"/><path d="M12 11v5.2M12 7.8v.2"/></svg>',
      }}
    />
  )
}

export function BatchOperationsPanel({
  ids,
  action,
  provider,
  closeOnSuccess = false,
  runRef,
  onDone,
  onAllRemoved,
  onStateChange,
}: {
  ids: string[]
  action: string
  provider?: string
  closeOnSuccess?: boolean
  runRef: React.MutableRefObject<(() => void) | null>
  onDone?: () => void
  onAllRemoved?: () => void
  onStateChange?: (state: BatchPanelFooterState) => void
}) {
  const [current, setCurrent] = React.useState(BATCH_ACTIONS.some(item => item.value === action) ? action : 'proxy')
  const [showTargets, setShowTargets] = React.useState(false)
  const [proxyDraft, setProxyDraft] = React.useState<ProxyDraft>(() => draftOfProxy(null))
  const [concDraft, setConcDraft] = React.useState('')
  const [rpmDraft, setRpmDraft] = React.useState('')
  const [rpmWaitDraft, setRpmWaitDraft] = React.useState(String(RPM_WAIT_DEFAULT))
  // 混选时没有共同的间隔；不预填，避免直接执行就覆盖整组配置。
  const [usageDraft, setUsageDraft] = React.useState<UsageDraft>(() => ({ ...usageDraftOf(null), intervalInput: '' }))
  const [limiterMode, setLimiterMode] = React.useState<BatchLimiterMode>('append')
  const [limiterDraft, setLimiterDraft] = React.useState<LimiterGroup[]>([])
  const [sourceId, setSourceId] = React.useState('')
  const [busy, setBusy] = React.useState(false)
  const [result, setResult] = React.useState<React.ReactNode>('')
  const [refreshProgress, setRefreshProgress] = React.useState<BatchTokenRefreshProgress | null>(null)
  const running = React.useRef(false)

  const accounts = ids.map(id => findAccount(id)).filter((account): account is AccountRecord => account !== null)
  const enabledAccounts = accounts.filter(account => account.enabled !== false)
  const warmupState = useWarmupOptionsForAccounts(current === 'warmup' ? enabledAccounts.map(a => a.id) : [])
  const usageAccounts = accounts.filter(supportsUsage)
  const providerUsageUnsupported = Boolean(provider) && accounts.length > 0 && usageAccounts.length === 0
  const editingRules = current === 'limiters' && (limiterMode === 'append' || limiterMode === 'replace')
  const needsBalance = editingRules && limiterDraft.some(group => group.conditions.some(condition => condition.metric !== 'tokens' && condition.metric !== 'requests'))
  const targets = current === 'usageQuery' || needsBalance ? usageAccounts : current === 'warmup' ? enabledAccounts : accounts
  const targetIds = new Set(targets.map(account => account.id))
  const skippedAccounts = accounts.filter(account => !targetIds.has(account.id))
  const copyOptions = current === 'usageQuery' ? usageAccounts : accounts
  const source = copyOptions.find(account => account.id === sourceId)
  const concHardCap = accounts.reduce(
    (cap, account) => Math.max(cap, Number(providerFeatures(providerOf(account)).concurrencyDefault) || 0), 0,
  )
  const allowRotate = accounts.length > 0 && accounts.every(supportsProxyRotate)
  const destructive = current === 'remove' || (current === 'limiters' && (limiterMode === 'replace' || limiterMode === 'clear'))
  const verb = current === 'limiters'
    ? (limiterMode === 'append' ? t('追加限制规则') : LIMITER_MODES.find(item => item.value === limiterMode)!.label())
    : BATCH_ACTIONS.find(item => item.value === current)!.label()

  React.useEffect(() => {
    if (providerUsageUnsupported && current === 'usageQuery') setCurrent('proxy')
  }, [providerUsageUnsupported, current])

  function copySettings(): void {
    if (!source) return
    if (current === 'usageQuery') setUsageDraft(usageDraftOf(source))
    else setLimiterDraft(limiterDraftOf(source))
    setResult('')
    toast(t('已复制到草稿，执行后才会应用到所选账号'))
  }

  async function confirmOperation(): Promise<boolean> {
    const ask = shared().wbConfirm?.ask
    if (current === 'remove') {
      const ok = await Promise.resolve(ask?.({
        title: t('删除选中的账号'),
        html: t('确定删除选中的 <strong>{count}</strong> 个账号？此操作不可恢复，账号的登录态会一并移除。', { count: ids.length }),
        okText: t('删除'), okClass: 'danger',
      }) ?? false)
      if (!ok) return false
    }
    if (current === 'disable' || current === 'remove') {
      const picked = new Set(ids)
      const survivors = allAccounts().filter(account => account.enabled !== false && !picked.has(account.id))
      if (!survivors.length) {
        const what = current === 'remove' ? t('删除') : t('禁用')
        return Promise.resolve(ask?.({
          title: t('全部启用中的账号将被{what}', { what }),
          html: t('这会<strong>{what}</strong>所有启用中的账号，转发将不可用。确定继续？', { what }),
          okText: what, okClass: current === 'remove' ? 'danger' : 'primary',
        }) ?? false)
      }
    }
    if (current === 'limiters' && limiterMode === 'replace') {
      return Promise.resolve(ask?.({
        title: t('替换选中账号的限制规则'),
        html: t('将用草稿中的 <strong>{rules}</strong> 条规则替换 <strong>{count}</strong> 个账号的全部限制规则，原有规则不会保留。确定继续？', {
          rules: limiterDraft.length, count: targets.length,
        }) + (skippedAccounts.length ? `<p>${t('以下 {count} 个账号不支持余额查询，本次会跳过：{names}', {
          count: skippedAccounts.length, names: esc(skippedAccounts.map(labelOf).join(t('、'))),
        })}</p>` : ''),
        okText: t('替换全部规则'), okClass: 'danger',
      }) ?? false)
    }
    if (current === 'limiters' && limiterMode === 'clear') {
      return Promise.resolve(ask?.({
        title: t('清空选中账号的限制规则'),
        html: t('确定清空 <strong>{count}</strong> 个账号的全部限制规则？余额与 Token 将不再设限；已禁用的账号不会自动启用。', { count: targets.length }),
        okText: t('清空全部规则'), okClass: 'danger',
      }) ?? false)
    }
    return true
  }

  async function run(): Promise<void> {
    if (running.current) return
    if (!ids.length) { toast(t('没有选中的账号'), 'err'); return }
    if (!targets.length) { toast(t('没有适用于本次操作的账号'), 'err'); return }
    if (current === 'warmup') {
      if (warmupState.error) {
        setResult(<span className='text-destructive'>{warmupState.error}</span>)
        toast(warmupState.error, 'err')
        return
      }
      if (!hasSelectedWarmupTargets(warmupState.draft)) {
        const msg = t('请至少勾选一个要预热的配额分组')
        setResult(<span className='text-destructive'>{msg}</span>)
        toast(msg, 'err')
        return
      }
      running.current = true
      setBusy(true)
      const ok = await startManualWarmupRun(
        t('批量预热（{count}）', { count: enabledAccounts.length }),
        enabledAccounts.map(a => a.id),
        warmupState.draft,
      )
      running.current = false
      setBusy(false)
      if (ok) onDone?.()
      return
    }
    const payload: BatchAccountsPayload = { action: current, ids }
    try {
      if (current === 'proxy') payload.proxy = readProxyDraft(proxyDraft)
      if (current === 'concurrency') {
        const raw = Number(concDraft.trim())
        if (!concDraft.trim() || !Number.isFinite(raw) || raw < 0) {
          throw new Error(t('并发上限必须是 0~{max} 的整数', { max: CONC_MAX }))
        }
        payload.maxConcurrent = Math.min(CONC_MAX, Math.round(raw))
      }
      if (current === 'rateLimit') {
        const raw = Number(rpmDraft.trim())
        if (!rpmDraft.trim() || !Number.isFinite(raw) || !Number.isInteger(raw) || raw < 0 || raw > RPM_MAX) {
          throw new Error(t('请求速率上限必须是 0~{max} 的整数', { max: RPM_MAX }))
        }
        payload.maxRpm = raw
        if (raw > 0) {
          const waitRaw = Number(rpmWaitDraft.trim() || '0')
          if (!Number.isFinite(waitRaw) || !Number.isInteger(waitRaw) || waitRaw < 0 || waitRaw > RPM_WAIT_MAX) {
            throw new Error(t('超速最长等待必须是 0~{max} 的整数秒', { max: RPM_WAIT_MAX }))
          }
          payload.rpmWaitSeconds = waitRaw
        }
      }
      if (current === 'usageQuery') {
        const changes = readUsageDraft(usageDraft)
        if ('error' in changes) throw new Error(changes.error)
        payload.usageQuery = changes.value
      }
      if (current === 'limiters') {
        payload.limiterMode = limiterMode
        if (editingRules) {
          if (!limiterDraft.length) throw new Error(t('请至少添加一条限制规则；清空请使用清空操作'))
          if (limiterDraft.some(group => group.conditions.some(condition =>
            condition.sourceId !== '' && condition.sourceId !== 'local' && condition.sourceId !== 'account'))) {
            throw new Error(t('套餐实例不能跨账号复制，请改用通用额度或本地保护条件'))
          }
          payload.limiterGroups = structuredClone(limiterDraft)
        }
      }
    } catch (error) {
      setResult(<span className='text-destructive'>{errorMessage(error)}</span>)
      toast(errorMessage(error), 'err')
      return
    }

    running.current = true
    setBusy(true)
    setResult('')
    setRefreshProgress(null)
    try {
      if (!(await confirmOperation())) return
      let data: BatchAccountsResult
      if (current === 'refresh') {
        data = await refreshAccountTokens(ids, setRefreshProgress)
      } else {
        const bridge = shared().workbuddyDesktop
        if (!bridge?.batchAccounts) throw new Error(t('批量操作接口不可用，请重新打开页面'))
        data = confirmBatchResult(await bridge.batchAccounts(payload), payload)
      }
      const accepted = data.ok || []
      const changed = current === 'remove' ? (data.removed || []).length
        : current === 'refresh' ? accepted.length : accepted.filter(item => item.changes?.length).length
      const unchanged = current === 'remove' ? 0 : accepted.length - changed
      const failed = data.failed || []
      const skipped = data.skipped || []
      const summary = current === 'refresh'
        ? t('刷新 Token 完成：成功 {ok} 个，跳过 {skip} 个，失败 {fail} 个', {
          ok: changed, skip: skipped.length, fail: failed.length,
        })
        : t('{verb}完成：成功 {ok} 个，未变更 {unchanged} 个，跳过 {skip} 个，失败 {fail} 个', {
          verb, ok: changed, unchanged, skip: skipped.length, fail: failed.length,
        })
      toast(summary, failed.length ? 'err' : 'ok')
      if (failed.length || skipped.length) {
        setResult(<div role='status' className='space-y-1.5 rounded-sm border border-hairline bg-surface-inset px-3 py-2'>
          <p className='m-0 font-medium text-foreground'>{summary}</p>
          {skipped.length ? <p className='m-0'>{t('跳过 {count} 个：', { count: skipped.length })}
            {skipped.map(item => `${labelOf(findAccount(String(item.id))) || item.name || item.id}（${item.reason}）`).join(t('；'))}
          </p> : null}
          {failed.length ? <p className='m-0 text-destructive'>{t('失败 {count} 个：', { count: failed.length })}
            {failed.map(item => `${labelOf(findAccount(String(item.id))) || item.id}（${item.error}）`).join(t('；'))}
          </p> : null}
        </div>)
      } else if (current === 'remove' && changed >= ids.length) {
        ;(onAllRemoved || onDone)?.()
      } else if (closeOnSuccess) {
        onDone?.()
      } else {
        setResult(<div role='status' className='rounded-sm border border-hairline bg-surface-inset px-3 py-2 text-foreground'>
          {summary}
        </div>)
      }
      try {
        await refreshSavedAccounts()
        await syncBalancesSnapshot()
      } catch (error) {
        toast(t('批量操作已保存，但列表刷新失败：{error}', { error: errorMessage(error) }), 'err')
      }
    } catch (error) {
      setResult(<span className='text-destructive'>{errorMessage(error)}</span>)
      toast(t('批量操作失败：{error}', { error: errorMessage(error) }), 'err')
    } finally {
      running.current = false
      setBusy(false)
      setRefreshProgress(null)
    }
  }

  runRef.current = () => { void run() }

  const canExecute = !busy && targets.length > 0 && !(providerUsageUnsupported && current === 'usageQuery')
  React.useEffect(() => {
    onStateChange?.({ busy, canExecute, destructive, verb })
  }, [busy, canExecute, destructive, verb, onStateChange])

  const progressPct = refreshProgress && refreshProgress.total > 0
    ? Math.round((refreshProgress.completed / refreshProgress.total) * 100)
    : 0

  return (
    <TooltipProvider delay={160}>
      <FieldSet disabled={busy} className='m-0 flex min-w-0 flex-col gap-3 border-0 p-0'>
        {/* 紧凑单行作用对象条：默认截断展示，按需展开名单 */}
        <div className='space-y-1.5'>
          <div className='grp-target-strip'>
            <span className='flex-none font-medium text-foreground'>
              {t('作用 {count} 个账号', { count: targets.length })}
            </span>
            <span className='grp-target-names' title={targets.map(labelOf).join(t('、'))}>
              {targets.map(labelOf).join(t('、')) || t('没有适用于本次操作的账号')}
            </span>
            {skippedAccounts.length ? (
              <Badge variant='warning' shape='tag' className='flex-none text-[10px]'
                title={skippedAccounts.map(labelOf).join(t('、'))}>
                {t('跳过 {count}', { count: skippedAccounts.length })}
              </Badge>
            ) : null}
            {accounts.length > 0 ? (
              <Button variant='ghost' size='xs' type='button'
                className='h-6 flex-none px-1.5 text-[11px] font-normal text-primary-fg'
                onClick={() => setShowTargets(v => !v)}>
                {showTargets ? t('收起') : t('名单')}
              </Button>
            ) : null}
            {provider ? (
              <Tooltip>
                <TooltipTrigger render={
                  <Button variant='ghost' size='xs' type='button'
                    className='h-6 flex-none gap-1 px-1.5 text-[11px] font-normal text-subtle hover:text-foreground'
                    aria-label={t('作用范围说明')} />
                }>
                  <BatchInfoIcon />
                  <span>{t('范围')}</span>
                </TooltipTrigger>
                <TooltipContent className='max-w-[300px] leading-relaxed'>
                  {t('仅一次性作用于本组当前已有的账号（含被筛选隐藏的），不会作为后续新增账号的默认配置。')}
                </TooltipContent>
              </Tooltip>
            ) : null}
          </div>
          {showTargets ? (
            <div className='grp-target-list'>
              <div>{t('生效：{names}', { names: targets.map(labelOf).join(t('、')) || t('无') })}</div>
              {skippedAccounts.length ? (
                <div className='mt-0.5 text-warning'>
                  {current === 'warmup'
                    ? t('已禁用跳过：{names}', { names: skippedAccounts.map(labelOf).join(t('、')) })
                    : t('不支持余额查询跳过：{names}', { names: skippedAccounts.map(labelOf).join(t('、')) })}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>

        {/* 10 项批量动作：紧凑胶囊单选 */}
        <div className='grp-action-chips' role='radiogroup' aria-label={t('批量动作')}>
          {BATCH_ACTIONS.map(item => {
            const disabledReason = providerUsageUnsupported && item.value === 'usageQuery'
              ? t('该提供商不支持余额查询') : undefined
            const active = current === item.value
            return (
              <button
                key={item.value}
                type='button'
                role='radio'
                aria-checked={active}
                disabled={busy || Boolean(disabledReason)}
                title={disabledReason}
                data-active={active ? 'true' : undefined}
                data-danger={'danger' in item && item.danger ? 'true' : undefined}
                className='grp-action-chip'
                onClick={() => { setCurrent(item.value); setResult('') }}
              >
                {item.label()}
              </button>
            )
          })}
        </div>

        {/* 参数表单区 */}
        <div className='grp-param-box'>
          {current === 'proxy' ? (
            <ProxyForm draft={proxyDraft} onChange={setProxyDraft} idPrefix='batch-proxy' allowRotate={allowRotate} />
          ) : null}

          {current === 'concurrency' ? (
            <div className='space-y-1.5'>
              <Field orientation='horizontal' className='field-row'>
                <FieldLabel htmlFor='batch-conc-input'>{t('并发上限')}</FieldLabel>
                <Input id='batch-conc-input' type='number' min={0} max={CONC_MAX} step={1}
                  className='max-w-[110px]' placeholder={t('并发上限')} value={concDraft}
                  onChange={event => setConcDraft(event.currentTarget.value)} />
                <span className='detail'>
                  {concHardCap > 0 ? t('0 = 按本家默认 {default}', { default: concHardCap }) : t('0 = 不限')}
                </span>
              </Field>
            </div>
          ) : null}

          {current === 'rateLimit' ? (
            <div className='space-y-2.5'>
              <Field orientation='horizontal' className='field-row'>
                <FieldLabel htmlFor='batch-rpm-input'>{t('请求速率上限（RPM）')}</FieldLabel>
                <Input id='batch-rpm-input' type='number' min={0} max={RPM_MAX} step={1}
                  className='max-w-[130px]' placeholder={t('每分钟次数')} value={rpmDraft}
                  onChange={event => setRpmDraft(event.currentTarget.value)} />
                <span className='detail'>{t('0 = 不限')}</span>
              </Field>
              {Number(rpmDraft) > 0 ? (
                <Field orientation='horizontal' className='field-row'>
                  <FieldLabel htmlFor='batch-rpm-wait-input'>{t('超速最长等待（秒）')}</FieldLabel>
                  <Input id='batch-rpm-wait-input' type='number' min={0} max={RPM_WAIT_MAX} step={1}
                    className='max-w-[130px]' placeholder={String(RPM_WAIT_DEFAULT)} value={rpmWaitDraft}
                    onChange={event => setRpmWaitDraft(event.currentTarget.value)} />
                  <span className='detail'>{t('0 = 不等待')}</span>
                </Field>
              ) : null}
            </div>
          ) : null}

          {current === 'warmup' ? (
            <div>
              {warmupState.loading ? (
                <p className='detail m-0'>{t('正在读取可预热的配额分组…')}</p>
              ) : warmupState.error ? (
                <p className='detail m-0 text-destructive'>{warmupState.error}</p>
              ) : (
                <WarmupConfigPicker
                  providers={warmupState.providers}
                  draft={warmupState.draft}
                  onChange={warmupState.setDraft}
                  disabled={busy}
                />
              )}
            </div>
          ) : null}

          {current === 'limiters' ? (
            <div className='space-y-2.5'>
              <Field orientation='horizontal' className='field-row'>
                <FieldLabel htmlFor='batch-limiter-mode'>{t('规则操作')}</FieldLabel>
                <Select value={limiterMode} onValueChange={value => { setLimiterMode(value as BatchLimiterMode); setResult('') }}>
                  <SelectTrigger id='batch-limiter-mode' className='min-w-[210px]'>
                    <SelectValue>{LIMITER_MODES.find(item => item.value === limiterMode)!.label()}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>{LIMITER_MODES.map(item => <SelectItem key={item.value} value={item.value}>{item.label()}</SelectItem>)}</SelectContent>
                </Select>
              </Field>
              {!editingRules ? (
                <p className='detail m-0'>
                  {limiterMode === 'clear'
                    ? t('删除各账号的全部限制规则，执行前会再次确认。')
                    : t('仅统一修改现有规则开关，不改变账号启用状态。')}
                </p>
              ) : null}
            </div>
          ) : null}

          {current === 'usageQuery' || editingRules ? (
            <div className={current === 'limiters' ? 'mt-3 space-y-2.5' : 'space-y-2.5'}>
              <Field orientation='horizontal' className='field-row'>
                <FieldLabel htmlFor='batch-settings-source'>{t('复制自账号')}</FieldLabel>
                <Select value={source?.id || ''} disabled={!copyOptions.length} onValueChange={value => setSourceId(String(value))}>
                  <SelectTrigger id='batch-settings-source' className='min-w-0 flex-1'>
                    <SelectValue>{source ? labelOf(source) : t('选择所选账号作为模板（可选）')}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>{copyOptions.map(account => <SelectItem key={account.id} value={account.id}>{labelOf(account)}</SelectItem>)}</SelectContent>
                </Select>
                <Button variant='outline' size='sm' disabled={!source} onClick={copySettings}>{t('填充')}</Button>
              </Field>
              {current === 'usageQuery' ? (
                <>
                  <UsageSettingsSection draft={usageDraft} onChange={setUsageDraft} idPrefix='batch-usage' />
                  {!usageDraft.enabled ? (
                    <p className='detail m-0'>{t('关闭自动查询后，余额限制器只能使用上次读数；手动查询仍可用。')}</p>
                  ) : null}
                </>
              ) : (
                <LimiterSection provider={provider} draft={limiterDraft} onChange={setLimiterDraft} allowBalance={usageAccounts.length > 0} />
              )}
            </div>
          ) : null}

          {current === 'refresh' ? (
            <p className='detail m-0'>{t('逐个刷新 {count} 个账号的 Token（未到期也会尝试），不改其他配置。', { count: targets.length })}</p>
          ) : null}

          {current === 'enable' ? (
            <p className='detail m-0'>{t('启用全部 {count} 个账号并恢复参与转发。', { count: targets.length })}</p>
          ) : null}

          {current === 'disable' ? (
            <p className='detail m-0'>{t('禁用全部 {count} 个账号，保留凭证与配置。', { count: targets.length })}</p>
          ) : null}

          {current === 'remove' ? (
            <p className='detail m-0 text-destructive'>{t('永久删除 {count} 个账号及登录态，执行前会再次确认。', { count: targets.length })}</p>
          ) : null}
        </div>
      </FieldSet>

      {refreshProgress ? (
        <div role='status' className='mt-2.5 space-y-1'>
          <div className='flex items-center justify-between text-[11px] text-subtle'>
            <span>{t('刷新 Token：已处理 {completed}/{total} 个，当前账号：{name}', refreshProgress)}</span>
            <span className='tabular-nums'>{progressPct}%</span>
          </div>
          <Progress value={progressPct}>
            <ProgressTrack><ProgressIndicator /></ProgressTrack>
          </Progress>
        </div>
      ) : null}

      {result ? <div className='detail mt-2.5'>{result}</div> : null}
    </TooltipProvider>
  )
}

export function BatchDialog({ ids, action, onClose }: { ids: string[]; action: string; onClose: () => void }) {
  const runRef = React.useRef<(() => void) | null>(null)
  const [footer, setFooter] = React.useState<BatchPanelFooterState>({
    busy: false,
    canExecute: ids.length > 0,
    destructive: action === 'remove',
    verb: BATCH_ACTIONS.find(item => item.value === action)?.label() || t('启用'),
  })

  return (
    <Dialog open onOpenChange={next => { if (next || footer.busy) return; onClose() }}>
      <DialogContent className='grp-batch-dialog' showCloseButton={!footer.busy}>
        <DialogHeader><DialogTitle>{t('批量操作 · 已选 {count} 个账号', { count: ids.length })}</DialogTitle></DialogHeader>
        <DialogBody className='overflow-y-auto'>
          <BatchOperationsPanel
            ids={ids}
            action={action}
            closeOnSuccess
            runRef={runRef}
            onDone={onClose}
            onStateChange={setFooter}
          />
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button variant='outline' disabled={footer.busy} onClick={onClose}>{t('取消')}</Button>
          <Button variant={footer.destructive ? 'destructive' : 'default'} disabled={!footer.canExecute}
            onClick={() => runRef.current?.()}>
            {footer.busy ? t('执行中…') : t('执行（{action}）', { action: footer.verb })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
