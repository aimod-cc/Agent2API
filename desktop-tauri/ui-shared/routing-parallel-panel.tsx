import * as React from 'react'
import {
  Alert,
  Badge,
  Button,
  Card,
  CardAction,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
  Empty,
  Field,
  FieldLabel,
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  Popover,
  PopoverContent,
  PopoverTrigger,
  SegmentedControl,
  Spinner,
  Switch,
  cn,
  confirmDialog,
} from '@ui'
import { ErrorIcon, ErrorNumber } from './routing-errors-controls'
import { ParallelSelect, RoutingParallelTargetDialog } from './routing-parallel-dialog'
import {
  PARALLEL_POLICY_CHANGED,
  effectiveParallelFor,
  isTargetEnabled,
  parallelPolicyValidation,
  simulateParallel,
  summarizeTargetParallel,
  withTargetOverride,
  type ParallelOverride,
  type ParallelPolicyApi,
  type ParallelPolicyView,
  type ParallelSettings,
  type ParallelSimScenario,
  type ParallelSpreadMode,
  type ParallelTarget,
  type ParallelTranslate,
  type ParallelTriggerMode,
} from './routing-parallel-types'
import './routing-parallel.css'

export function RoutingParallelPanel({
  api,
  t,
  active = true,
  identity = '',
  reloadToken = 0,
  initialView = null,
  onDirty,
  onSaved,
}: {
  api: ParallelPolicyApi
  t: ParallelTranslate
  active?: boolean
  identity?: string
  reloadToken?: number
  initialView?: ParallelPolicyView | null
  onDirty?(dirty: boolean): void
  onSaved?(view: ParallelPolicyView): void
}) {
  const [view, setView] = React.useState<ParallelPolicyView | null>(() => initialView)
  const [draft, setDraft] = React.useState<ParallelSettings | null>(() => (initialView ? structuredClone(initialView.settings) : null))
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [message, setMessage] = React.useState('')
  const [search, setSearch] = React.useState('')
  const [onlyEnabled, setOnlyEnabled] = React.useState(false)
  const [editingTarget, setEditingTarget] = React.useState<ParallelTarget | null>(null)
  const [previewTargetId, setPreviewTargetId] = React.useState(() => {
    if (!initialView) return ''
    const preferred = initialView.targets.find(item => isTargetEnabled(initialView.settings, item.id) && item.accountCount >= 2)
      || initialView.targets.find(item => item.accountCount >= 2)
      || initialView.targets[0]
    return preferred?.id || ''
  })
  const [scenario, setScenario] = React.useState<ParallelSimScenario>('slow-first')

  const generation = React.useRef(0)
  const pending = React.useRef(false)
  const dirtyRef = React.useRef(false)
  const hasViewRef = React.useRef(Boolean(initialView))
  const currentApi = React.useRef(api)
  currentApi.current = api
  hasViewRef.current = Boolean(view)

  const dirty = Boolean(view && draft && JSON.stringify(view.settings) !== JSON.stringify(draft))
  dirtyRef.current = dirty
  React.useEffect(() => { onDirty?.(dirty) }, [dirty, onDirty])

  const adopt = React.useCallback((next: ParallelPolicyView) => {
    setView(next)
    setDraft(structuredClone(next.settings))
    setError('')
    dirtyRef.current = false
    setPreviewTargetId(current => {
      if (current && next.targets.some(item => item.id === current)) return current
      const preferred = next.targets.find(item => isTargetEnabled(next.settings, item.id) && item.accountCount >= 2)
        || next.targets.find(item => item.accountCount >= 2)
        || next.targets[0]
      return preferred?.id || ''
    })
  }, [])

  const load = React.useCallback(async (force = false) => {
    if (pending.current || (!force && dirtyRef.current)) return
    const id = generation.current
    pending.current = true
    setBusy(true)
    try {
      const next = await currentApi.current.load()
      if (generation.current === id) adopt(next)
    } catch (cause) {
      if (generation.current === id) setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      if (generation.current === id) {
        pending.current = false
        setBusy(false)
      }
    }
  }, [adopt])

  React.useEffect(() => () => { generation.current++ }, [])

  const firstIdentity = React.useRef(true)
  React.useEffect(() => {
    if (firstIdentity.current) {
      firstIdentity.current = false
      return
    }
    generation.current++
    pending.current = false
    dirtyRef.current = false
    hasViewRef.current = false
    setView(null)
    setDraft(null)
    setError('')
    setMessage('')
  }, [identity])

  React.useEffect(() => {
    if (!initialView || dirtyRef.current) return
    if (!hasViewRef.current || (view && view.revision !== initialView.revision)) {
      adopt(initialView)
    }
  }, [initialView, view, adopt])

  React.useEffect(() => {
    if (active && !hasViewRef.current) void load()
  }, [active, identity, load])
  React.useEffect(() => { if (reloadToken) void load(true) }, [reloadToken, load])
  React.useEffect(() => {
    const reload = (event: Event) => {
      const detail = (event as CustomEvent<ParallelPolicyView | undefined>).detail
      if (detail && typeof detail === 'object' && 'settings' in detail && Array.isArray(detail.targets)) {
        if (!dirtyRef.current) adopt(detail)
        return
      }
      if (active) void load()
    }
    window.addEventListener(PARALLEL_POLICY_CHANGED, reload)
    return () => window.removeEventListener(PARALLEL_POLICY_CHANGED, reload)
  }, [active, adopt, load])
  React.useEffect(() => {
    const protectDraft = (event: BeforeUnloadEvent) => { if (dirtyRef.current) event.preventDefault() }
    window.addEventListener('beforeunload', protectDraft)
    return () => window.removeEventListener('beforeunload', protectDraft)
  }, [])

  async function save() {
    if (!view || !draft || pending.current) return
    const validation = parallelPolicyValidation(draft, t)
    if (validation) {
      setError(validation)
      return
    }
    const id = generation.current
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const next = await currentApi.current.save({ settings: draft, revision: view.revision })
      if (generation.current !== id) return
      adopt(next)
      setMessage(t('并发请求设置已保存，下一个请求生效'))
      window.dispatchEvent(new CustomEvent<ParallelPolicyView>(PARALLEL_POLICY_CHANGED, { detail: next }))
      onSaved?.(next)
    } catch (cause) {
      if (generation.current === id) setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      if (generation.current === id) {
        pending.current = false
        setBusy(false)
      }
    }
  }

  const patch = (next: Partial<ParallelSettings>) => {
    if (!draft) return
    setDraft({ ...draft, ...next })
    setMessage('')
  }

  const toggleTarget = (targetId: string, on: boolean) => {
    if (!draft) return
    const existing = on ? undefined : null
    const override = on ? (draft.overrides[targetId] ?? null) : existing ?? null
    setDraft(withTargetOverride(draft, targetId, on, override))
    setMessage('')
  }

  const saveOverride = (targetId: string, enabled: boolean, override: ParallelOverride | null) => {
    if (!draft) return
    setDraft(withTargetOverride(draft, targetId, enabled, override))
    setEditingTarget(null)
    setMessage('')
  }

  const sortedTargets = React.useMemo(() => {
    if (!view) return []
    const lastUsed = view.modelLastUsed || {}
    return [...view.targets].sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === 'group' ? -1 : 1
      const aUsed = lastUsed[a.modelId] || 0
      const bUsed = lastUsed[b.modelId] || 0
      if (aUsed !== bUsed) return bUsed - aUsed
      return a.label.localeCompare(b.label)
    })
  }, [view])

  const query = search.trim().toLowerCase()
  const visibleTargets = React.useMemo(() => {
    if (!draft) return []
    return sortedTargets.filter(item => {
      if (onlyEnabled && !isTargetEnabled(draft, item.id)) return false
      if (!query) return true
      return item.label.toLowerCase().includes(query) || item.modelId.toLowerCase().includes(query)
    })
  }, [sortedTargets, draft, onlyEnabled, query])

  const previewTarget = React.useMemo(
    () => sortedTargets.find(item => item.id === previewTargetId) || sortedTargets[0],
    [sortedTargets, previewTargetId],
  )

  const sim = React.useMemo(
    () => (draft ? simulateParallel(draft, previewTarget, scenario, t) : null),
    [draft, previewTarget, scenario, t],
  )

  if (!view || !draft) {
    return (
      <div className='rp-par-panel'>
        <div className='rp-par-loading'>
          {busy ? <Spinner /> : <Button variant='outline' onClick={() => void load(true)}>{t('重新读取')}</Button>}
        </div>
        {error ? <Alert variant='destructive'>{error}</Alert> : null}
      </div>
    )
  }

  const spreadOptions: ReadonlyArray<readonly [ParallelSpreadMode, string]> = [
    ['queue_order', t('严格按路由顺序')],
    ['prefer_cross_provider', t('优先不同提供商')],
    ['cross_provider_only', t('仅不同提供商')],
  ]

  const triggerOptions: ReadonlyArray<readonly [ParallelTriggerMode, string]> = [
    ['immediate', t('立即同时发起')],
    ['hedged', t('超时后再补发')],
  ]

  const spreadHint = draft.spreadMode === 'queue_order'
    ? t('严格按路由队列顺序取最前面的可用账号同时发起。')
    : draft.spreadMode === 'prefer_cross_provider'
      ? t('先挑选不同提供商并发；提供商不足时再用同提供商其他账号补齐。')
      : t('每路必须来自不同提供商，避免同一家服务同时触发限流。')

  const triggerHint = draft.triggerMode === 'immediate'
    ? t('请求到达立即同时发多路，优先压低等待时间与失败率。')
    : t('先发 1 路；超过 {sec} 秒仍无首字响应再补发其余路，常规情况下不增加额度消耗。', { sec: draft.hedgeDelaySeconds })

  const enabledCount = draft.enabledTargets.length
  const totalAttempts = draft.concurrency + draft.refillAttempts

  return (
    <section className='rp-par-panel' aria-label={t('并发请求')} hidden={!active}>
      <div className='rp-par-head'>
        <div className='rp-par-head-copy'>
          <div className='rp-par-title-row'>
            <h2>{t('并发请求')}</h2>
            <Switch
              checked={draft.enabled}
              disabled={busy}
              aria-label={t('启用并发请求')}
              onCheckedChange={enabled => patch({ enabled })}
            />
            <span className='text-xs text-muted-foreground'>
              {draft.enabled ? t('已启用') : t('已停用')}
            </span>
          </div>
          <p className='rp-par-sub'>
            {t('同时向多个可用候选发起请求，首个成功后立即取消其余请求；仅对下方开启的模型或路由组生效。')}
          </p>
        </div>
        <div className='rp-par-actions'>
          <Button
            type='button'
            variant='ghost'
            size='sm'
            disabled={busy}
            onClick={async () => {
              if (await confirmDialog(
                t('将恢复并发请求建议值（总开关关闭、默认严格按路由顺序），保存后才生效。'),
                { title: t('恢复建议值'), confirmText: t('恢复') },
              )) {
                setDraft(structuredClone(view.defaults))
                setMessage('')
              }
            }}
          >
            {t('恢复建议值')}
          </Button>
          <Button type='button' size='sm' disabled={!dirty || busy} onClick={() => void save()}>
            <ErrorIcon name='check' size={14} />
            {busy ? t('保存中…') : t('保存修改')}
          </Button>
        </div>
      </div>

      <div className='re-limit-strip' role='group' aria-label={t('默认并发参数')}>
        <div className='re-compact-fields'>
          <ErrorNumber
            compact
            label={t('同时发起')}
            unit={t('路')}
            value={draft.concurrency}
            min={2}
            max={10}
            disabled={busy || !draft.enabled}
            onChange={concurrency => patch({ concurrency: Math.min(10, Math.max(2, Math.trunc(concurrency))) })}
          />
          <ErrorNumber
            compact
            label={t('失败补位')}
            unit={t('次')}
            value={draft.refillAttempts}
            min={0}
            max={20}
            disabled={busy || !draft.enabled}
            onChange={refillAttempts => patch({ refillAttempts: Math.min(20, Math.max(0, Math.trunc(refillAttempts))) })}
          />
          <ErrorNumber
            compact
            label={t('补位间隔')}
            unit={t('秒')}
            value={draft.refillIntervalSeconds}
            min={0}
            max={30}
            disabled={busy || !draft.enabled}
            onChange={refillIntervalSeconds => patch({ refillIntervalSeconds: Math.min(30, Math.max(0, Math.trunc(refillIntervalSeconds))) })}
          />
          <span className='rp-par-strip-summary'>
            {t('单次最多尝试 {n} 路', { n: totalAttempts })}
            {draft.refillAttempts === 0 ? t('（不补位）') : ''}
          </span>
        </div>
        <Popover>
          <PopoverTrigger render={<Button type='button' variant='ghost' size='icon-sm' aria-label={t('并发计数说明')} />}>
            <ErrorIcon name='info' size={14} />
          </PopoverTrigger>
          <PopoverContent className='re-limit-help' align='end'>
            <p>{t('单次最多尝试 = 同时发起数 + 失败补位次数。可用候选不足时按实际数量发起，不会重复请求同一在途账号。')}</p>
            <p>{t('被主动取消的在途请求不计入失败保护，不会触发限流冷却或熔断。')}</p>
          </PopoverContent>
        </Popover>
      </div>

      {error ? <Alert variant='destructive' className='mb-2'>{error}</Alert> : null}
      {message ? <p className='rp-par-saved' role='status'>{message}</p> : null}

      <div className='rp-par-grid'>
        <div className='rp-par-left'>
          {draft.enabled && enabledCount === 0 ? (
            <Alert variant='warning'>
              {t('尚未开启任何模型或路由组，当前所有请求仍走常规串行流程。请在下方按需开启。')}
            </Alert>
          ) : null}

          <Card>
            <CardHeader>
              <CardTitle>{t('调度策略')}</CardTitle>
            </CardHeader>
            <CardContent>
              <div className='rp-par-strategy-grid'>
                <Field>
                  <FieldLabel>{t('候选分布')}</FieldLabel>
                  <ParallelSelect<ParallelSpreadMode>
                    label={t('候选分布')}
                    value={draft.spreadMode}
                    disabled={busy || !draft.enabled}
                    options={spreadOptions}
                    onChange={spreadMode => patch({ spreadMode })}
                  />
                  <p className='rp-par-hint'>{spreadHint}</p>
                </Field>

                <Field>
                  <FieldLabel>{t('发起时机')}</FieldLabel>
                  <ParallelSelect<ParallelTriggerMode>
                    label={t('发起时机')}
                    value={draft.triggerMode}
                    disabled={busy || !draft.enabled}
                    options={triggerOptions}
                    onChange={triggerMode => patch({ triggerMode })}
                  />
                  <p className='rp-par-hint'>{triggerHint}</p>
                </Field>

                {draft.triggerMode === 'hedged' ? (
                  <Field>
                    <FieldLabel>{t('首字等待阈值')}</FieldLabel>
                    <InputGroup>
                      <InputGroupInput
                        aria-label={t('首字等待阈值')}
                        type='number'
                        min={1}
                        max={30}
                        value={draft.hedgeDelaySeconds}
                        disabled={busy || !draft.enabled}
                        onChange={e => {
                          const v = Number(e.currentTarget.value)
                          if (Number.isFinite(v)) patch({ hedgeDelaySeconds: Math.min(30, Math.max(1, Math.trunc(v))) })
                        }}
                      />
                      <InputGroupAddon align='inline-end'>{t('秒')}</InputGroupAddon>
                    </InputGroup>
                    <p className='rp-par-hint'>{t('首路超过此时间仍未收到有效响应时，自动并发补发其余路。')}</p>
                  </Field>
                ) : null}
              </div>

              <div className='rp-par-sticky-row'>
                <div>
                  <b>{t('命中会话粘滞时优先单路发送')}</b>
                  <p>{t('同一对话命中上次粘滞的健康账号时先单发，保留上下文缓存并节省额度；该账号异常时再自动并发补发。')}</p>
                </div>
                <Switch
                  checked={draft.bypassWhenStickyHit}
                  disabled={busy || !draft.enabled}
                  aria-label={t('命中会话粘滞时优先单路发送')}
                  onCheckedChange={bypassWhenStickyHit => patch({ bypassWhenStickyHit })}
                />
              </div>
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <div>
                <CardTitle>{t('生效范围')}</CardTitle>
                <CardDescription>
                  {t('仅选中的模型和路由组启用并发（已开 {on} / {total}），新增模型默认关闭。', {
                    on: enabledCount,
                    total: sortedTargets.length,
                  })}
                </CardDescription>
              </div>
              <CardAction className='rp-par-target-tools'>
                <InputGroup className='rp-par-target-search'>
                  <InputGroupInput
                    value={search}
                    placeholder={t('搜索模型或路由组')}
                    aria-label={t('搜索模型或路由组')}
                    onChange={e => setSearch(e.currentTarget.value)}
                  />
                </InputGroup>
                <Button
                  type='button'
                  variant={onlyEnabled ? 'secondary' : 'ghost'}
                  size='sm'
                  onClick={() => setOnlyEnabled(v => !v)}
                >
                  {t('仅看已开')}
                </Button>
                <Button
                  type='button'
                  variant='ghost'
                  size='sm'
                  disabled={busy || enabledCount === 0}
                  onClick={() => patch({ enabledTargets: [], overrides: {} })}
                >
                  {t('全部关闭')}
                </Button>
              </CardAction>
            </CardHeader>
            <CardContent className='p-0'>
              {visibleTargets.length ? (
                <div className='rp-par-target-list'>
                  {visibleTargets.map(target => {
                    const isOn = isTargetEnabled(draft, target.id)
                    const eff = effectiveParallelFor(draft, target.id)
                    const insufficient =
                      target.accountCount < 2 || (draft.spreadMode === 'cross_provider_only' && target.providerCount < 2)
                    return (
                      <div key={target.id} className={cn('rp-par-target-row', (!draft.enabled || !isOn) && 'is-dim')}>
                        <Switch
                          checked={isOn}
                          disabled={busy || !draft.enabled}
                          aria-label={t('为 {name} 启用并发请求', { name: target.label })}
                          onCheckedChange={checked => toggleTarget(target.id, checked)}
                        />
                        <div className='rp-par-target-main'>
                          <div className='rp-par-target-name'>
                            <b>{target.label}</b>
                            {target.kind === 'group' ? <Badge variant='brand' shape='tag'>{t('路由组')}</Badge> : null}
                            {target.missing ? <Badge variant='outline' shape='tag'>{t('暂不可用')}</Badge> : null}
                          </div>
                          <div className={cn('rp-par-target-meta', isOn && insufficient && 'is-warn')}>
                            {insufficient
                              ? t('仅 {a} 个可用账号（{p} 家提供商）· 候选不足时自动单路', { a: target.accountCount, p: target.providerCount })
                              : t('{p} 家提供商 · {a} 个可用账号', { p: target.providerCount, a: target.accountCount })}
                          </div>
                        </div>
                        <div className='rp-par-target-spec'>
                          {isOn ? (
                            <>
                              <span className={cn('rp-par-spec-text', eff.isOverride && 'is-custom')}>
                                {eff.isOverride ? `${t('独立')} · ` : ''}
                                {summarizeTargetParallel(draft, target.id, t)}
                              </span>
                              <Button
                                type='button'
                                variant='ghost'
                                size='sm'
                                disabled={busy || !draft.enabled}
                                onClick={() => setEditingTarget(target)}
                              >
                                {t('调整')}
                              </Button>
                            </>
                          ) : (
                            <span className='rp-par-spec-text'>{t('串行')}</span>
                          )}
                        </div>
                      </div>
                    )
                  })}
                </div>
              ) : (
                <Empty>{t('没有匹配的模型或路由组')}</Empty>
              )}
            </CardContent>
          </Card>

          <Card>
            <CardHeader>
              <CardTitle>{t('消耗提醒与安全边界')}</CardTitle>
            </CardHeader>
            <CardContent>
              <div className='rp-par-boundaries'>
                <div className='rp-par-boundary is-warn'>
                  <b>{t('可能产生多倍请求与额度消耗')}</b>
                  <p>{t('被取消的在途请求仍可能已被上游计次或计费；建议只对核心或波动模型开启，或改用「超时后再补发」。')}</p>
                </div>
                <div className='rp-par-boundary'>
                  <b>{t('不适用任务自动单路执行')}</b>
                  <p>{t('图片生成、视频生成、图片兼容接管与模型连通性测试始终单路发送，不会触发多路并发。')}</p>
                </div>
                <div className='rp-par-boundary'>
                  <b>{t('先响应先采纳，绝不混拼')}</b>
                  <p>{t('任一路开始输出有效内容即锁定该路并中止其余请求，客户端只会收到完整的一份回答。')}</p>
                </div>
                <div className='rp-par-boundary'>
                  <b>{t('主动取消不计入失败保护')}</b>
                  <p>{t('被取消的在途路线不会触发限流冷却或连续失败熔断，只有真实上游报错才计入错误处理。')}</p>
                </div>
              </div>
            </CardContent>
          </Card>
        </div>

        <aside className='rp-par-right' aria-label={t('过程推演')}>
          <Card>
            <CardHeader>
              <CardTitle>{t('过程推演')}</CardTitle>
              {sortedTargets.length ? (
                <CardAction>
                  <ParallelSelect<string>
                    label={t('选择推演模型')}
                    value={previewTarget?.id || ''}
                    className='h-[26px] w-[156px] text-[11.5px]'
                    options={sortedTargets.map(item => [item.id, item.label])}
                    onChange={setPreviewTargetId}
                  />
                </CardAction>
              ) : null}
            </CardHeader>
            {sim ? (
              <div className='rp-par-preview-scroll'>
                <SegmentedControl<ParallelSimScenario>
                  aria-label={t('推演场景')}
                  className='grid w-full grid-cols-3'
                  value={scenario}
                  onValueChange={setScenario}
                  options={[
                    { value: 'slow-first', label: t('首路偏慢') },
                    { value: 'rate-limit-refill', label: t('遇 429 补位') },
                    { value: 'all-failed', label: t('全员失败') },
                  ]}
                />
                <div className={cn('re-result', sim.tone !== 'ok' && 'is-stopped')}>
                  <div className='text-[13px] font-semibold'>{sim.headline}</div>
                  <p className='mt-1 mb-0 text-[11.5px] leading-relaxed opacity-90'>{sim.summary}</p>
                </div>
                <div className='rp-par-stats'>
                  <div className='rp-par-stat'><span>{t('同时发起')}</span><b>{t('{n} 路', { n: sim.initialCount })}</b></div>
                  <div className='rp-par-stat'><span>{t('尝试上限')}</span><b>{t('{n} 路', { n: sim.maxAttempts })}</b></div>
                  <div className='rp-par-stat'><span>{t('预计额度开销')}</span><b>{sim.costLabel}</b></div>
                </div>
                <div className='rp-par-lanes'>
                  {sim.lanes.map(lane => {
                    const leftPct = Math.min(92, (lane.startSec / sim.maxTimelineSec) * 100)
                    const widthPct = Math.max(8, Math.min(100 - leftPct, ((lane.endSec - lane.startSec) / sim.maxTimelineSec) * 100))
                    const variant = lane.status === 'winner' ? 'success' : lane.status === 'rate-limit' ? 'warning' : lane.status === 'error' ? 'destructive' : 'outline'
                    return (
                      <div key={lane.id} className={cn('rp-par-lane', lane.status === 'winner' && 'is-winner')}>
                        <div className='rp-par-lane-head'>
                          <span className='rp-par-lane-batch'>{lane.batchLabel}</span>
                          <span className='rp-par-lane-name' title={lane.accountName}>{lane.accountName}</span>
                          <Badge variant={variant} shape='tag'>{lane.statusText}</Badge>
                        </div>
                        <div className='rp-par-track' aria-hidden='true'>
                          <div className={cn('rp-par-bar', `is-${lane.status}`)} style={{ left: `${leftPct}%`, width: `${widthPct}%` }} />
                        </div>
                        <p className='rp-par-lane-detail'>{lane.detail}</p>
                      </div>
                    )
                  })}
                </div>
              </div>
            ) : null}
            <CardFooter>{t('左侧调整参数后，此处按当前真实路由候选实时推演并发过程。')}</CardFooter>
          </Card>
        </aside>
      </div>

      {editingTarget ? (
        <RoutingParallelTargetDialog
          target={editingTarget}
          settings={draft}
          t={t}
          onSave={(enabled, override) => saveOverride(editingTarget.id, enabled, override)}
          onClose={() => setEditingTarget(null)}
        />
      ) : null}
    </section>
  )
}
