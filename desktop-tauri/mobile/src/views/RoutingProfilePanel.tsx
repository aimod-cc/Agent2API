import { useEffect, useMemo, useState } from 'react'
import {
  workspaceAccountProvider,
  type RouteProfile,
  type RouteSettings,
  type RoutingWorkspace,
} from '../core/api'
import { t } from '../core/i18n'
import {
  CommonCard,
  CommonSwitch,
  ListGroup,
  ListItem,
  SectionHeader,
  TonalChip,
} from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { RoutingProviderSection } from './RoutingProviderSection'
import { RoutingConfirmSheet } from './RoutingScopeSheet'

const STRATEGY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'order', label: '顺序优先（按账号优先级）', subtitle: '优先使用排在前面的健康账号，最稳定' },
  { value: 'rotate', label: '全局轮询（所有账号轮转）', subtitle: '按请求依次轮流分发到不同账号' },
  { value: 'provider', label: '提供商内轮询（家内轮转）', subtitle: '先定提供商顺序，再在同家账号内轮转' },
]

const STICKY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'auto', label: '自动识别会话粘性', subtitle: '自动识别多轮对话并尽量固定同一账号' },
  { value: 'session', label: '整段会话固定账号', subtitle: '同一对话期间优先始终绑定同一个账号' },
  { value: 'turn', label: '单轮工具链内固定', subtitle: '同一轮工具调用内固定账号，下轮重新选' },
  { value: 'off', label: '关闭粘性（逐请求选路）', subtitle: '每次请求都重新按策略选号' },
]

const PRIORITY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'sticky', label: '会话粘滞 > 消耗顺序', subtitle: '同一对话优先留在原账号，保持缓存命中' },
  { value: 'consumption', label: '消耗顺序 > 会话粘滞', subtitle: '队首临期积分或高优账号变化时立即切号' },
]

const BUSY_POLICY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'switch', label: '立即切换空闲', subtitle: '主力满载时直接切换至其他空闲提供商或账号' },
  { value: 'queue_primary', label: '优先主力排队', subtitle: '顺序优先或家内轮询下先在主力排队，队满或超时再溢流备用' },
]

const PROVIDER_SCOPE_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'all', label: '全部自动参与', subtitle: '新增提供商自动参与；移出本路由的不会自动加回' },
  { value: 'selected', label: '仅加入的参与', subtitle: '只有加入的提供商参与，新增提供商需手动加入' },
]

function optionShortLabel(options: ReadonlyArray<PickerOption>, value?: string): string {
  const found = options.find(o => o.value === value)
  return found ? t(found.label) : value || ''
}

export function RoutingProfilePanel({
  scope,
  workspace,
  profile,
  mode,
  dirty,
  busy,
  savingSettings,
  error,
  onMutate,
  onSave,
  onDiscard,
  onCreateIndependent,
  onDeleteIndependent,
  onToggleGlobalAccounts,
  onMigrateLegacy,
  onPatchGlobalSettings,
  onOpenSticky,
}: {
  scope: string
  workspace: RoutingWorkspace
  profile: RouteProfile
  mode: 'inherit' | 'custom'
  dirty: boolean
  busy: boolean
  savingSettings: boolean
  error: string
  onMutate: (fn: (draft: RouteProfile) => void) => void
  onSave: () => void
  onDiscard: () => void
  onCreateIndependent: () => void
  onDeleteIndependent: () => void
  onToggleGlobalAccounts: (ids: string[], enabled: boolean) => Promise<void>
  onMigrateLegacy: (revision: string) => void
  onPatchGlobalSettings: (patch: Partial<RouteSettings>, okMsg?: string) => void
  onOpenSticky: () => void
}) {
  const [picker, setPicker] = useState<'strategy' | 'sticky' | 'priority' | 'busyPolicy' | 'scope' | null>(null)
  const [confirmKind, setConfirmKind] = useState<'delete' | 'empty-save' | 'migrate' | null>(null)

  const globalAccounts = !scope
  const inherited = Boolean(scope) && mode === 'inherit'
  const legacy = globalAccounts ? workspace.legacyGlobalParticipation : null
  const globalBlocked = globalAccounts && (!workspace.globalAccountControl || Boolean(legacy))
  const locked = busy || inherited || globalBlocked
  const settings = workspace.settings

  const [breakerThreshold, setBreakerThreshold] = useState(() =>
    settings.routingBreakerThreshold !== undefined ? String(settings.routingBreakerThreshold) : '3',
  )
  const [breakerTimeout, setBreakerTimeout] = useState(() =>
    settings.routingBreakerTimeoutSeconds !== undefined ? String(settings.routingBreakerTimeoutSeconds) : '60',
  )
  const [breakerSuccess, setBreakerSuccess] = useState(() =>
    settings.routingBreakerSuccessThreshold !== undefined ? String(settings.routingBreakerSuccessThreshold) : '1',
  )

  useEffect(() => {
    if (settings.routingBreakerThreshold !== undefined) setBreakerThreshold(String(settings.routingBreakerThreshold))
    if (settings.routingBreakerTimeoutSeconds !== undefined) setBreakerTimeout(String(settings.routingBreakerTimeoutSeconds))
    if (settings.routingBreakerSuccessThreshold !== undefined) setBreakerSuccess(String(settings.routingBreakerSuccessThreshold))
  }, [settings.routingBreakerThreshold, settings.routingBreakerTimeoutSeconds, settings.routingBreakerSuccessThreshold])

  const allProviders = useMemo(
    () => [...new Set([...profile.providers, ...workspace.providers.map(p => p.id)])],
    [profile.providers, workspace.providers],
  )

  const participantCount = useMemo(() => {
    if (globalAccounts) return workspace.accounts.filter(acc => acc.enabled !== false).length
    const excludedSet = new Set(profile.excludedAccounts)
    return workspace.accounts.filter(acc => {
      const p = workspaceAccountProvider(acc)
      const pIncluded =
        (profile.providerScope === 'all' || profile.providers.includes(p)) &&
        !profile.disabledProviders.includes(p)
      return pIncluded && !excludedSet.has(acc.id)
    }).length
  }, [globalAccounts, workspace.accounts, profile])

  const globalStrategy = workspace.globalSettings?.routingStrategy || settings.routingStrategy || 'order'
  const globalSticky = workspace.globalSettings?.routingSticky || settings.routingSticky || 'auto'
  const globalPriority = workspace.globalSettings?.routingPriority || settings.routingPriority || 'sticky'
  const globalBusyPolicy = workspace.globalSettings?.routingBusyPolicy || settings.routingBusyPolicy || 'switch'

  const strategyValue = scope ? (profile.strategy || '__inherit') : (profile.strategy || globalStrategy)
  const stickyValue = scope ? (profile.sticky || '__inherit') : (profile.sticky || globalSticky)
  const priorityValue = scope ? (profile.priority || '__inherit') : (profile.priority || globalPriority)
  const busyPolicyValue = scope ? (profile.busyPolicy || '__inherit') : (profile.busyPolicy || globalBusyPolicy)
  const effectiveBusyPolicy = profile.busyPolicy || globalBusyPolicy
  const effectiveStrategy = profile.strategy || globalStrategy
  const providerScopeValue = profile.providerScope || 'all'

  const buildScopedOptions = (
    base: ReadonlyArray<PickerOption>,
    fallbackValue: string,
  ): PickerOption[] => {
    const localized = base.map(o => ({
      ...o,
      label: t(o.label),
      subtitle: o.subtitle ? t(o.subtitle) : undefined,
    }))
    if (!scope) return localized
    return [
      {
        value: '__inherit',
        label: t('继承全局：{value}', { value: optionShortLabel(base, fallbackValue) }),
      },
      ...localized,
    ]
  }

  const strategyOptions = buildScopedOptions(STRATEGY_OPTIONS, globalStrategy)
  const stickyOptions = buildScopedOptions(STICKY_OPTIONS, globalSticky)
  const priorityOptions = buildScopedOptions(PRIORITY_OPTIONS, globalPriority)
  const busyPolicyOptions = buildScopedOptions(BUSY_POLICY_OPTIONS, globalBusyPolicy)
  const providerScopeOptions = PROVIDER_SCOPE_OPTIONS.map(o => ({
    ...o,
    label: t(o.label),
    subtitle: o.subtitle ? t(o.subtitle) : undefined,
  }))

  const displayLabel = (opts: ReadonlyArray<PickerOption>, value: string) =>
    opts.find(o => o.value === value)?.label || value

  const requestSave = () => {
    if (!globalAccounts && participantCount === 0) {
      setConfirmKind('empty-save')
      return
    }
    onSave()
  }

  const saveBreaker = () => {
    onPatchGlobalSettings(
      {
        routingBreakerThreshold: Number(breakerThreshold) || 3,
        routingBreakerTimeoutSeconds: Number(breakerTimeout) || 60,
        routingBreakerSuccessThreshold: Number(breakerSuccess) || 1,
      },
      t('熔断器参数已保存'),
    )
  }

  return (
    <>
      {scope && inherited ? (
        <CommonCard>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
              <TonalChip>{t('继承全局')}</TonalChip>
              <span className='fc-mono' style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>
                {scope}
              </span>
            </div>
            <div style={{ fontSize: 13, color: 'var(--fc-text-secondary)', lineHeight: 1.5 }}>
              {t('没有独立配置的模型沿用全局路由。')}
            </div>
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              style={{ width: '100%' }}
              disabled={busy}
              onClick={onCreateIndependent}
            >
              {t('创建独立配置')}
            </button>
          </div>
        </CommonCard>
      ) : scope && workspace.customized ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}>
            <div style={{ minWidth: 0, flex: 1 }}>
              <div style={{ display: 'flex', alignItems: 'center', gap: 6, marginBottom: 3 }}>
                <TonalChip tone='primary'>{t('独立配置')}</TonalChip>
                <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                  {t('{n} 个参与账号', { n: participantCount })}
                </span>
              </div>
              <div
                className='fc-mono'
                style={{
                  fontSize: 13.5,
                  fontWeight: 700,
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  whiteSpace: 'nowrap',
                }}
              >
                {scope}
              </div>
            </div>
            <button
              type='button'
              className='fc-btn is-danger is-sm'
              style={{ flex: 'none' }}
              disabled={busy}
              onClick={() => setConfirmKind('delete')}
            >
              <GlyphIcon name='trash' size={14} />
              <span>{t('删除')}</span>
            </button>
          </div>
        </CommonCard>
      ) : null}

      {globalAccounts && !workspace.globalAccountControl ? (
        <CommonCard>
          <div style={{ fontSize: 13, color: 'var(--fc-warning)', lineHeight: 1.5 }}>
            {t('当前网关尚不支持全局账号启停，请更新网关后重新读取。')}
          </div>
        </CommonCard>
      ) : null}

      {globalAccounts && legacy ? (
        <CommonCard>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
            <div style={{ fontSize: 13, color: 'var(--fc-warning)', lineHeight: 1.5 }}>
              {t('检测到旧版全局参与设置，请先确认转换，再管理账号启停。')}
            </div>
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              disabled={busy}
              onClick={() => setConfirmKind('migrate')}
            >
              {t('转换旧版设置')}
            </button>
          </div>
        </CommonCard>
      ) : null}

      <CommonCard>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('账号选路策略')}
            </div>
            <PickerTrigger
              valueLabel={displayLabel(strategyOptions, strategyValue)}
              disabled={locked}
              onClick={() => setPicker('strategy')}
              ariaLabel={t('账号选路策略')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('会话粘性（保持同一账号）')}
            </div>
            <PickerTrigger
              valueLabel={displayLabel(stickyOptions, stickyValue)}
              disabled={locked}
              onClick={() => setPicker('sticky')}
              ariaLabel={t('会话粘性')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('生效优先级')}
            </div>
            <PickerTrigger
              valueLabel={displayLabel(priorityOptions, priorityValue)}
              disabled={locked}
              onClick={() => setPicker('priority')}
              ariaLabel={t('生效优先级')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('主力满载')}
            </div>
            <PickerTrigger
              valueLabel={displayLabel(busyPolicyOptions, busyPolicyValue)}
              disabled={locked}
              onClick={() => setPicker('busyPolicy')}
              ariaLabel={t('主力满载')}
            />
            {effectiveBusyPolicy === 'queue_primary' ? (
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', marginTop: 6 }}>
                {effectiveStrategy === 'rotate'
                  ? t('当前为负载均衡，优先主力排队仅在顺序优先或家内轮询下生效。')
                  : t('主力并发或速率满载时先按到达顺序排队，队满、超时或故障时再切换备用。')}
              </div>
            ) : null}
          </div>

          {!globalAccounts ? (
            <div>
              <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
                {t('参与方式')}
              </div>
              <PickerTrigger
                valueLabel={displayLabel(providerScopeOptions, providerScopeValue)}
                disabled={locked}
                onClick={() => setPicker('scope')}
                ariaLabel={t('参与方式')}
              />
              <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)', marginTop: 6 }}>
                {providerScopeValue === 'all'
                  ? t('新增提供商自动参与；移出本路由的不会自动加回。')
                  : t('只有加入的提供商参与，新增提供商需要手动加入。')}
              </div>
            </div>
          ) : null}
        </div>
      </CommonCard>

      <ListGroup>
        <ListItem
          icon='history'
          title={t('查看活跃粘性会话')}
          subtitle={t('可检查或解除当前已绑定账号的会话')}
          chevron
          onClick={onOpenSticky}
        />
      </ListGroup>

      {dirty || error ? (
        <div className={`fc-routing-save-bar ${error ? 'is-error' : ''}`}>
          {error ? (
            <div style={{ fontSize: 12.5, color: 'var(--fc-danger)', lineHeight: 1.45 }}>{error}</div>
          ) : (
            <div style={{ fontSize: 12.5, color: 'var(--fc-warning)', fontWeight: 600 }}>
              {t('有未保存的修改')}
            </div>
          )}
          <div className='fc-routing-save-actions'>
            <button
              type='button'
              className='fc-btn is-tonal is-sm'
              style={{ flex: 1 }}
              disabled={busy || !dirty}
              onClick={onDiscard}
            >
              {t('放弃修改')}
            </button>
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              style={{ flex: 2 }}
              disabled={busy || globalBlocked || !dirty}
              onClick={requestSave}
            >
              {busy ? t('保存中…') : t('保存路由配置')}
            </button>
          </div>
        </div>
      ) : null}

      <RoutingProviderSection
        workspace={workspace}
        profile={profile}
        globalAccounts={globalAccounts}
        independent={Boolean(scope) && workspace.customized && !inherited}
        locked={locked}
        busy={busy}
        onMutate={onMutate}
        onToggleGlobalAccounts={onToggleGlobalAccounts}
      />

      {globalAccounts ? (
        <>
          <SectionHeader title={t('容错与保护')} />
          <ListGroup>
            <ListItem
              icon='globe'
              title={t('供应商后缀模型名')}
              subtitle={t('额外输出「模型名/供应商名」格式用于定向调用')}
              trailing={
                <CommonSwitch
                  checked={Boolean(settings.providerPrefixedModels)}
                  disabled={savingSettings}
                  onChange={next => onPatchGlobalSettings({ providerPrefixedModels: next })}
                />
              }
            />
            <ListItem
              icon='shield'
              title={t('失败退避冷却')}
              subtitle={t('请求报错后按退避时长短暂跳过该账号')}
              trailing={
                <CommonSwitch
                  checked={Boolean(settings.routingFailoverBackoff)}
                  disabled={savingSettings}
                  onChange={next => onPatchGlobalSettings({ routingFailoverBackoff: next })}
                />
              }
            />
            <ListItem
              icon='bolt'
              title={t('报错账号自动下沉')}
              subtitle={t('异常账号自动排到候选队尾，优先使用健康账号')}
              trailing={
                <CommonSwitch
                  checked={Boolean(settings.routingSink)}
                  disabled={savingSettings}
                  onChange={next => onPatchGlobalSettings({ routingSink: next })}
                />
              }
            />
            <ListItem
              icon='alert'
              title={t('连续失败熔断保护')}
              subtitle={t('达到阈值后隔离保护，到期后半开探测恢复')}
              trailing={
                <CommonSwitch
                  checked={Boolean(settings.routingBreakerEnabled)}
                  disabled={savingSettings}
                  onChange={next => onPatchGlobalSettings({ routingBreakerEnabled: next })}
                />
              }
            />
          </ListGroup>

          {settings.routingBreakerEnabled ? (
            <CommonCard>
              <div style={{ fontSize: 14, fontWeight: 700, marginBottom: 10 }}>{t('熔断器阈值设置')}</div>
              <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr 1fr', gap: 8 }}>
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('连续失败(次)')}</div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    value={breakerThreshold}
                    onChange={e => setBreakerThreshold(e.target.value)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('隔离冷却(秒)')}</div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    value={breakerTimeout}
                    onChange={e => setBreakerTimeout(e.target.value)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('恢复成功(次)')}</div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    value={breakerSuccess}
                    onChange={e => setBreakerSuccess(e.target.value)}
                  />
                </div>
              </div>
              <button
                type='button'
                className='fc-btn is-primary is-sm'
                style={{ width: '100%', marginTop: 10 }}
                disabled={savingSettings}
                onClick={saveBreaker}
              >
                {savingSettings ? t('保存中…') : t('保存熔断器参数')}
              </button>
            </CommonCard>
          ) : null}
        </>
      ) : null}

      <PickerSheet
        open={picker === 'strategy'}
        title={t('选择账号选路策略')}
        options={strategyOptions}
        value={strategyValue}
        onSelect={next => onMutate(draft => { draft.strategy = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'sticky'}
        title={t('选择会话粘性档位')}
        options={stickyOptions}
        value={stickyValue}
        onSelect={next => onMutate(draft => { draft.sticky = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'priority'}
        title={t('选择生效优先级')}
        options={priorityOptions}
        value={priorityValue}
        onSelect={next => onMutate(draft => { draft.priority = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'busyPolicy'}
        title={t('选择主力满载策略')}
        options={busyPolicyOptions}
        value={busyPolicyValue}
        onSelect={next => onMutate(draft => { draft.busyPolicy = next === '__inherit' ? undefined : next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'scope'}
        title={t('选择参与方式')}
        options={providerScopeOptions}
        value={providerScopeValue}
        onSelect={next =>
          onMutate(draft => {
            const excluded = allProviders.filter(
              id =>
                !(
                  (draft.providerScope === 'all' || draft.providers.includes(id)) &&
                  !draft.disabledProviders.includes(id)
                ),
            )
            draft.providerScope = next === 'selected' ? 'selected' : 'all'
            draft.providers = allProviders
            draft.disabledProviders = excluded
          })
        }
        onClose={() => setPicker(null)}
      />

      <RoutingConfirmSheet
        open={confirmKind === 'delete'}
        title={t('删除独立配置')}
        description={t('删除后这个模型会重新跟随全局配置，已保存的独立设置和当前未保存修改都会被移除。')}
        confirmLabel={t('删除')}
        destructive
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          setConfirmKind(null)
          onDeleteIndependent()
        }}
      />

      <RoutingConfirmSheet
        open={confirmKind === 'empty-save'}
        title={t('保存空路由')}
        description={t('此入口没有参与路由的账号。保存后请求将明确失败，不会回退全局或自动恢复参与名单。')}
        confirmLabel={t('仍然保存')}
        destructive
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          setConfirmKind(null)
          onSave()
        }}
      />

      <RoutingConfirmSheet
        open={confirmKind === 'migrate'}
        title={t('转换旧版全局参与设置')}
        description={t('将原本被全局路由排除的 {n} 个账号设为禁用，所有路由都不能再选用；原有独立路由的参与名单保留。', {
          n: legacy?.accounts.length || 0,
        })}
        confirmLabel={t('确认转换')}
        destructive={Boolean(legacy?.accounts.length)}
        busy={busy}
        onClose={() => setConfirmKind(null)}
        onConfirm={() => {
          if (!legacy) return
          const rev = legacy.revision
          setConfirmKind(null)
          onMigrateLegacy(rev)
        }}
      />
    </>
  )
}
