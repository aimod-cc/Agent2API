import { useCallback, useEffect, useState } from 'react'
import {
  fetchRoutingQueue,
  saveRoutingConfig,
  type RouteQueuePayload,
  type RouteSettings,
} from '../core/api'
import { formatRelativeTime, providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import {
  getCachedRoutingConfig,
  getCachedRoutingQueue,
  isRoutingCacheFresh,
  loadCachedRouting,
  subscribePageCache,
  updateCachedRoutingConfig,
  updateCachedRoutingQueue,
} from '../core/page-cache'
import { serverIdentity } from '../core/servers'
import { store, useStore } from '../core/store'
import {
  CommonCard,
  CommonScaffold,
  CommonSwitch,
  DashboardCard,
  EmptyBlock,
  ListGroup,
  ListItem,
  SectionHeader,
  SegmentedControl,
  TonalChip,
  TonalIconButton,
} from '../ui/components'
import { ProviderAvatar } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import { RoutingErrorsPanel } from './RoutingErrorsPanel'
import { RoutingParallelPanel } from './RoutingParallelPanel'
import { RoutingStickySheet } from './RoutingStickySheet'

type RoutingTab = 'strategy' | 'queue' | 'parallel' | 'errors'

const STRATEGY_OPTIONS: ReadonlyArray<PickerOption> = [
  { value: 'order', label: '顺序优先（按账号优先级）', subtitle: '优先使用排在前面的健康账号，最稳定' },
  { value: 'rotate', label: '全局轮询（所有账号轮转）', subtitle: '按请求依次轮流分发到不同账号' },
  { value: 'provider_rotate', label: '提供商内轮询（家内轮转）', subtitle: '先定提供商顺序，再在同家账号内轮转' },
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

const QUEUE_PAGE_SIZE = 50

export function RoutingView({ active = true }: { active?: boolean }) {
  const { server, refreshSeq, navTabs } = useStore()
  const [tab, setTab] = useState<RoutingTab>('strategy')
  const [routing, setRouting] = useState<RouteSettings | null>(() => getCachedRoutingConfig())
  const [queue, setQueue] = useState<RouteQueuePayload | null>(() => getCachedRoutingQueue(''))
  const [queueModel, setQueueModel] = useState('')
  const [shownOrdered, setShownOrdered] = useState(QUEUE_PAGE_SIZE)
  const [shownBlocked, setShownBlocked] = useState(QUEUE_PAGE_SIZE)
  const [loading, setLoading] = useState(() => !getCachedRoutingConfig() && Boolean(server?.base))
  const [saving, setSaving] = useState(false)
  const [picker, setPicker] = useState<'strategy' | 'sticky' | 'priority' | null>(null)
  const [stickySheetOpen, setStickySheetOpen] = useState(false)
  const [errorsNonce, setErrorsNonce] = useState(0)
  const [parallelNonce, setParallelNonce] = useState(0)

  const [breakerThreshold, setBreakerThreshold] = useState(() => {
    const cfg = getCachedRoutingConfig()
    return cfg?.routingBreakerThreshold !== undefined ? String(cfg.routingBreakerThreshold) : '3'
  })
  const [breakerTimeout, setBreakerTimeout] = useState(() => {
    const cfg = getCachedRoutingConfig()
    return cfg?.routingBreakerTimeoutSeconds !== undefined ? String(cfg.routingBreakerTimeoutSeconds) : '60'
  })
  const [breakerSuccess, setBreakerSuccess] = useState(() => {
    const cfg = getCachedRoutingConfig()
    return cfg?.routingBreakerSuccessThreshold !== undefined ? String(cfg.routingBreakerSuccessThreshold) : '1'
  })

  const applyRoutingState = useCallback((cfg: RouteSettings, q: RouteQueuePayload) => {
    setRouting(cfg)
    setQueue(q)
    setShownOrdered(QUEUE_PAGE_SIZE)
    setShownBlocked(QUEUE_PAGE_SIZE)
    if (cfg.routingBreakerThreshold !== undefined) setBreakerThreshold(String(cfg.routingBreakerThreshold))
    if (cfg.routingBreakerTimeoutSeconds !== undefined) setBreakerTimeout(String(cfg.routingBreakerTimeoutSeconds))
    if (cfg.routingBreakerSuccessThreshold !== undefined) setBreakerSuccess(String(cfg.routingBreakerSuccessThreshold))
  }, [])

  useEffect(() => {
    return subscribePageCache(() => {
      const cfg = getCachedRoutingConfig()
      const q = getCachedRoutingQueue(queueModel)
      if (cfg) setRouting(cfg)
      if (q) setQueue(q)
    })
  }, [queueModel])

  const loadRouting = useCallback(async (force = false) => {
    const id = serverIdentity()
    if (!server?.base) {
      setLoading(false)
      return
    }
    const cachedCfg = getCachedRoutingConfig()
    const cachedQ = getCachedRoutingQueue(queueModel)
    if (cachedCfg) setRouting(cachedCfg)
    if (cachedQ) setQueue(cachedQ)
    if (!force && isRoutingCacheFresh(queueModel)) {
      setLoading(false)
      return
    }
    setLoading(true)
    try {
      const { config, queue: q } = await loadCachedRouting(queueModel, { force })
      if (serverIdentity() !== id) return
      applyRoutingState(config, q)
    } catch (err) {
      if (serverIdentity() === id) {
        store.toast(err instanceof Error ? err.message : t('加载路由配置失败'), 'danger')
      }
    } finally {
      if (serverIdentity() === id) setLoading(false)
    }
  }, [queueModel, server?.base, applyRoutingState])

  useEffect(() => {
    if (!active || !server?.base) return
    void loadRouting(false)
  }, [active, loadRouting, refreshSeq, server?.base])

  const patchSetting = async (patch: Partial<RouteSettings>, okMsg = t('路由策略已保存')) => {
    if (saving) return
    setSaving(true)
    try {
      const saved = await saveRoutingConfig(patch)
      setRouting(saved)
      updateCachedRoutingConfig(saved)
      const freshQueue = await fetchRoutingQueue(queueModel.trim() || undefined).catch(() => null)
      if (freshQueue) {
        setQueue(freshQueue)
        updateCachedRoutingQueue(queueModel, freshQueue)
      }
      store.toast(okMsg, 'success')
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('保存策略失败'), 'danger')
    } finally {
      setSaving(false)
    }
  }

  const saveBreaker = () => {
    void patchSetting(
      {
        routingBreakerThreshold: Number(breakerThreshold) || 3,
        routingBreakerTimeoutSeconds: Number(breakerTimeout) || 60,
        routingBreakerSuccessThreshold: Number(breakerSuccess) || 1,
      },
      t('熔断器参数已保存'),
    )
  }

  const currentStrategy = routing?.routingStrategy || 'order'
  const currentSticky = routing?.routingSticky || 'auto'
  const currentPriority = routing?.routingPriority || 'sticky'
  const strategyLabel =
    STRATEGY_OPTIONS.find(o => o.value === currentStrategy)?.label || currentStrategy
  const stickyLabel =
    STICKY_OPTIONS.find(o => o.value === currentSticky)?.label || currentSticky
  const priorityLabel =
    PRIORITY_OPTIONS.find(o => o.value === currentPriority)?.label || currentPriority

  const stickyHeader = (
    <>
      <SegmentedControl<RoutingTab>
        value={tab}
        onChange={setTab}
        options={[
          { id: 'strategy', label: t('调度策略') },
          { id: 'queue', label: t('候选队列') },
          { id: 'parallel', label: t('并发请求') },
          { id: 'errors', label: t('错误处理') },
        ]}
      />
      {tab === 'queue' ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ display: 'flex', gap: 8 }}>
            <input
              type='text'
              className='fc-input fc-mono'
              style={{ height: 40 }}
              value={queueModel}
              onChange={e => setQueueModel(e.target.value)}
              placeholder={t('输入模型名预演候选队列（留空查全局）')}
            />
            <button
              type='button'
              className='fc-btn is-primary is-sm'
              style={{ height: 40, flex: 'none' }}
              onClick={() => void loadRouting(true)}
            >
              {t('预演')}
            </button>
          </div>
          {queue?.lastRequestModel && !queueModel ? (
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '0 4px' }}>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                {t('最近请求模型')}：<span className='fc-mono'>{queue.lastRequestModel}</span>
              </span>
              <button
                type='button'
                style={{
                  border: 'none',
                  background: 'transparent',
                  color: 'var(--fc-primary)',
                  fontSize: 12,
                  fontWeight: 600,
                  cursor: 'pointer',
                  padding: 0,
                }}
                onClick={() => setQueueModel(queue.lastRequestModel || '')}
              >
                {t('按此模型预演')}
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </>
  )

  return (
    <CommonScaffold
      title={t('路由')}
      onBack={navTabs.includes('routing') ? undefined : () => store.returnFromSubPage()}
      stickyHeader={stickyHeader}
      actions={
        <>
          <TonalIconButton
            icon='sliders'
            label={t('参数')}
            onClick={() => store.openSheet({ kind: 'forwarding-config' })}
          />
          <TonalIconButton
            icon='refresh'
            disabled={loading}
            spinning={loading}
            onClick={() => {
              if (tab === 'errors') setErrorsNonce(n => n + 1)
              else if (tab === 'parallel') setParallelNonce(n => n + 1)
              else void loadRouting(true)
            }}
            title={t('刷新')}
          />
        </>
      }
    >
      {tab === 'strategy' ? (
        loading && !routing ? (
          <EmptyBlock icon='route' title={t('正在加载路由设置…')} />
        ) : (
          <>
            <CommonCard>
              <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
                <div>
                  <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
                    {t('账号选路策略')}
                  </div>
                  <PickerTrigger
                    valueLabel={t(strategyLabel)}
                    disabled={saving}
                    onClick={() => setPicker('strategy')}
                    ariaLabel={t('账号选路策略')}
                  />
                </div>

                <div>
                  <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
                    {t('会话粘性（保持同一账号）')}
                  </div>
                  <PickerTrigger
                    valueLabel={t(stickyLabel)}
                    disabled={saving}
                    onClick={() => setPicker('sticky')}
                    ariaLabel={t('会话粘性')}
                  />
                </div>

                <div>
                  <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
                    {t('生效优先级')}
                  </div>
                  <PickerTrigger
                    valueLabel={t(priorityLabel)}
                    disabled={saving}
                    onClick={() => setPicker('priority')}
                    ariaLabel={t('生效优先级')}
                  />
                </div>
              </div>
            </CommonCard>

            <ListGroup>
              <ListItem
                icon='history'
                title={t('查看活跃粘性会话')}
                subtitle={t('可检查或解除当前已绑定账号的会话')}
                chevron
                onClick={() => setStickySheetOpen(true)}
              />
            </ListGroup>

            <SectionHeader title={t('容错与保护')} />
            <ListGroup>
              <ListItem
                icon='shield'
                title={t('失败退避冷却')}
                subtitle={t('请求报错后按退避时长短暂跳过该账号')}
                trailing={
                  <CommonSwitch
                    checked={Boolean(routing?.routingFailoverBackoff)}
                    disabled={saving}
                    onChange={next => void patchSetting({ routingFailoverBackoff: next })}
                  />
                }
              />
              <ListItem
                icon='bolt'
                title={t('报错账号自动下沉')}
                subtitle={t('异常账号自动排到候选队尾，优先使用健康账号')}
                trailing={
                  <CommonSwitch
                    checked={Boolean(routing?.routingSink)}
                    disabled={saving}
                    onChange={next => void patchSetting({ routingSink: next })}
                  />
                }
              />
              <ListItem
                icon='alert'
                title={t('连续失败熔断保护')}
                subtitle={t('达到阈值后隔离保护，到期后半开探测恢复')}
                trailing={
                  <CommonSwitch
                    checked={Boolean(routing?.routingBreakerEnabled)}
                    disabled={saving}
                    onChange={next => void patchSetting({ routingBreakerEnabled: next })}
                  />
                }
              />
            </ListGroup>

            {routing?.routingBreakerEnabled ? (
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
                  disabled={saving}
                  onClick={saveBreaker}
                >
                  {saving ? t('保存中…') : t('保存熔断器参数')}
                </button>
              </CommonCard>
            ) : null}
          </>
        )
      ) : tab === 'queue' ? (
        <>
          <DashboardCard
            icon='accounts'
            title={t('可用候选顺序')}
            subtitle={
              queue?.model
                ? t('按模型 {model} 预演', { model: queue.model })
                : t('当前下一次请求将按此顺序选号')
            }
            trailing={<TonalChip tone='primary'>{queue?.ordered?.length || 0}</TonalChip>}
          >
            {(queue?.ordered || []).length === 0 ? (
              <div
                className='fc-inner-block'
                style={{ fontSize: 13, color: 'var(--fc-text-secondary)', textAlign: 'center' }}
              >
                {t('当前暂无可用的就绪候选账号')}
              </div>
            ) : (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                {(queue?.ordered || []).slice(0, shownOrdered).map((entry, idx) => {
                  const isPicked = queue?.pickedId === entry.id || idx === 0
                  return (
                    <div
                      key={entry.id}
                      className='fc-inner-block'
                      style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 10 }}
                    >
                      <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
                        <ProviderAvatar provider={entry.provider} label={entry.providerLabel} size={30} />
                        <div style={{ minWidth: 0, flex: 1 }}>
                          <div
                            style={{
                              fontSize: 13.5,
                              fontWeight: 700,
                              overflow: 'hidden',
                              textOverflow: 'ellipsis',
                              whiteSpace: 'nowrap',
                            }}
                          >
                            {entry.name || entry.id}
                          </div>
                          <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)' }}>
                            {providerDisplayName(entry.provider, entry.providerLabel)}
                            {entry.reason ? ` · ${entry.reason}` : ''}
                          </div>
                        </div>
                      </div>
                      <TonalChip tone={isPicked ? 'primary' : 'neutral'}>
                        {isPicked ? t('首选') : `#${idx + 1}`}
                      </TonalChip>
                    </div>
                  )
                })}
                {(queue?.ordered?.length || 0) > shownOrdered ? (
                  <button
                    type='button'
                    className='fc-btn is-tonal is-sm'
                    style={{ width: '100%' }}
                    onClick={() => setShownOrdered(count => count + QUEUE_PAGE_SIZE)}
                  >
                    {t('加载更多（已显示 {shown} / {total}）', {
                      shown: Math.min(shownOrdered, queue?.ordered?.length || 0),
                      total: queue?.ordered?.length || 0,
                    })}
                  </button>
                ) : null}
              </div>
            )}
          </DashboardCard>

          {(queue?.blocked || []).length > 0 ? (
            <DashboardCard
              icon='alert'
              title={t('已跳过 / 暂不可用')}
              trailing={<TonalChip tone='warning'>{queue?.blocked?.length || 0}</TonalChip>}
            >
              <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
                {(queue?.blocked || []).slice(0, shownBlocked).map(entry => (
                  <div
                    key={entry.id}
                    className='fc-inner-block'
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      gap: 8,
                      fontSize: 12.5,
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ fontWeight: 600 }}>{entry.name || entry.id}</div>
                      <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)' }}>
                        {providerDisplayName(entry.provider, entry.providerLabel)}
                      </div>
                    </div>
                    <div style={{ fontSize: 12, color: 'var(--fc-warning)', textAlign: 'right' }}>
                      {entry.reason || t('冷却中')}
                      {entry.resetAt ? ` · ${formatRelativeTime(entry.resetAt)}` : ''}
                    </div>
                  </div>
                ))}
                {(queue?.blocked?.length || 0) > shownBlocked ? (
                  <button
                    type='button'
                    className='fc-btn is-tonal is-sm'
                    style={{ width: '100%' }}
                    onClick={() => setShownBlocked(count => count + QUEUE_PAGE_SIZE)}
                  >
                    {t('加载更多（已显示 {shown} / {total}）', {
                      shown: Math.min(shownBlocked, queue?.blocked?.length || 0),
                      total: queue?.blocked?.length || 0,
                    })}
                  </button>
                ) : null}
              </div>
            </DashboardCard>
          ) : null}
        </>
      ) : tab === 'parallel' ? (
        <RoutingParallelPanel refreshNonce={parallelNonce} />
      ) : (
        <RoutingErrorsPanel refreshNonce={errorsNonce} />
      )}

      <PickerSheet
        open={picker === 'strategy'}
        title={t('选择账号选路策略')}
        options={STRATEGY_OPTIONS.map(o => ({ ...o, label: t(o.label), subtitle: o.subtitle ? t(o.subtitle) : undefined }))}
        value={currentStrategy}
        onSelect={next => void patchSetting({ routingStrategy: next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'sticky'}
        title={t('选择会话粘性档位')}
        options={STICKY_OPTIONS.map(o => ({ ...o, label: t(o.label), subtitle: o.subtitle ? t(o.subtitle) : undefined }))}
        value={currentSticky}
        onSelect={next => void patchSetting({ routingSticky: next })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'priority'}
        title={t('选择生效优先级')}
        options={PRIORITY_OPTIONS.map(o => ({ ...o, label: t(o.label), subtitle: o.subtitle ? t(o.subtitle) : undefined }))}
        value={currentPriority}
        onSelect={next => void patchSetting({ routingPriority: next })}
        onClose={() => setPicker(null)}
      />

      <RoutingStickySheet
        open={stickySheetOpen}
        model={queueModel}
        onClose={() => setStickySheetOpen(false)}
        onChanged={() => void loadRouting()}
      />
    </CommonScaffold>
  )
}
