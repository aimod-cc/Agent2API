import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  effectiveParallelFor,
  fetchRoutingParallel,
  findTargetOverride,
  isTargetEnabled,
  parallelPolicyValidation,
  saveRoutingParallel,
  withTargetOverride,
  type ParallelOverride,
  type ParallelPolicyView,
  type ParallelSettings,
  type ParallelSpreadMode,
  type ParallelTarget,
  type ParallelTriggerMode,
} from '../core/api'
import { t } from '../core/i18n'
import { store, useStore } from '../core/store'
import {
  BottomSheet,
  CommonCard,
  CommonSwitch,
  EmptyBlock,
  ListGroup,
  ListItem,
  SectionHeader,
  TonalChip,
} from '../ui/components'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'

export function RoutingParallelPanel({ refreshNonce }: { refreshNonce: number }) {
  const { server } = useStore()
  const [view, setView] = useState<ParallelPolicyView | null>(null)
  const [draft, setDraft] = useState<ParallelSettings | null>(null)
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [errText, setErrText] = useState('')
  const [search, setSearch] = useState('')
  const [picker, setPicker] = useState<'concurrency' | 'refill' | 'spread' | 'trigger' | null>(null)
  const [editingTarget, setEditingTarget] = useState<ParallelTarget | null>(null)
  const [overrideMode, setOverrideMode] = useState<'inherit' | 'custom'>('inherit')
  const [ovConcurrency, setOvConcurrency] = useState(2)
  const [ovRefill, setOvRefill] = useState(4)
  const [ovTrigger, setOvTrigger] = useState<ParallelTriggerMode>('immediate')
  const [ovHedge, setOvHedge] = useState(3)

  const load = useCallback(async (signal?: AbortSignal) => {
    setLoading(true)
    setErrText('')
    try {
      const res = await fetchRoutingParallel(signal)
      setView(res)
      setDraft(structuredClone(res.settings))
    } catch (err) {
      if (!signal?.aborted) {
        setErrText(err instanceof Error ? err.message : String(err))
      }
    } finally {
      if (!signal?.aborted) setLoading(false)
    }
  }, [])

  useEffect(() => {
    const ac = new AbortController()
    void load(ac.signal)
    return () => ac.abort()
  }, [load, refreshNonce, server?.base])

  const dirty = Boolean(view && draft && JSON.stringify(view.settings) !== JSON.stringify(draft))

  const patchDraft = (patch: Partial<ParallelSettings>) => {
    setDraft(prev => (prev ? { ...prev, ...patch } : prev))
  }

  const saveAll = async () => {
    if (!view || !draft || saving) return
    const invalid = parallelPolicyValidation(draft, t)
    if (invalid) {
      setErrText(invalid)
      store.toast(invalid, 'danger')
      return
    }
    setSaving(true)
    setErrText('')
    try {
      const next = await saveRoutingParallel(draft, view.revision)
      setView(next)
      setDraft(structuredClone(next.settings))
      store.toast(t('并发请求设置已保存，下一个请求生效'), 'success')
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      setErrText(msg)
      store.toast(msg, 'danger')
    } finally {
      setSaving(false)
    }
  }

  const spreadLabels: Record<ParallelSpreadMode, string> = {
    queue_order: t('严格按路由顺序'),
    prefer_cross_provider: t('优先跨提供商'),
    cross_provider_only: t('仅跨提供商'),
  }

  const triggerLabels: Record<ParallelTriggerMode, string> = {
    immediate: t('立即并发'),
    hedged: t('慢请求补发'),
  }

  const concurrencyOptions: ReadonlyArray<PickerOption> = [
    { value: '2', label: t('2 路（推荐）'), subtitle: t('平衡响应速度与额度开销') },
    { value: '3', label: t('3 路'), subtitle: t('更高提速，单次最多消耗 3 倍配额') },
    { value: '4', label: t('4 路'), subtitle: t('适合大账号池对冲极高延迟') },
    { value: '5', label: t('5 路（上限）'), subtitle: t('最大并发窗口，消耗较高') },
  ]

  const refillOptions: ReadonlyArray<PickerOption> = [
    { value: '0', label: t('0 次（不补位）'), subtitle: t('仅首发并发，失败后不再追加') },
    { value: '2', label: t('2 次'), subtitle: t('首发失败时最多补发 2 个候选') },
    { value: '4', label: t('4 次（推荐）'), subtitle: t('兼顾可用性与上游压力') },
    { value: '6', label: t('6 次'), subtitle: t('适合限流较多的候选池') },
    { value: '8', label: t('8 次（上限）'), subtitle: t('最大补位次数') },
  ]

  const spreadOptions: ReadonlyArray<PickerOption> = [
    {
      value: 'queue_order',
      label: spreadLabels.queue_order,
      subtitle: t('完全按路由排序依次发出，最贴合账号优先级'),
    },
    {
      value: 'prefer_cross_provider',
      label: spreadLabels.prefer_cross_provider,
      subtitle: t('先从不同提供商各挑 1 个，不够再同提供商补足'),
    },
    {
      value: 'cross_provider_only',
      label: spreadLabels.cross_provider_only,
      subtitle: t('同一时刻每个提供商只发 1 路，降低单家限流风险'),
    },
  ]

  const triggerOptions: ReadonlyArray<PickerOption> = [
    {
      value: 'immediate',
      label: triggerLabels.immediate,
      subtitle: t('请求一到达立刻并发发出多路，延迟最低'),
    },
    {
      value: 'hedged',
      label: triggerLabels.hedged,
      subtitle: t('先单发首选，超过等待时间未响应再并发补发'),
    },
  ]

  const targets = useMemo(() => {
    const list = view?.targets || []
    const q = search.trim().toLowerCase()
    if (!q) return list
    return list.filter(
      item =>
        item.label.toLowerCase().includes(q)
        || item.id.toLowerCase().includes(q)
        || (item.modelId && item.modelId.toLowerCase().includes(q)),
    )
  }, [view?.targets, search])

  const openTargetOverride = (target: ParallelTarget) => {
    if (!draft) return
    const existing = findTargetOverride(draft, target.id)
    setOverrideMode(existing ? 'custom' : 'inherit')
    setOvConcurrency(existing?.concurrency ?? draft.concurrency)
    setOvRefill(existing?.refillAttempts ?? draft.refillAttempts)
    setOvTrigger(existing?.triggerMode ?? draft.triggerMode)
    setOvHedge(existing?.hedgeDelaySeconds ?? draft.hedgeDelaySeconds)
    setEditingTarget(target)
  }

  const applyTargetOverride = () => {
    if (!draft || !editingTarget) return
    const enabled = isTargetEnabled(draft, editingTarget.id)
    const override: ParallelOverride | null =
      overrideMode === 'custom'
        ? {
            concurrency: Math.min(5, Math.max(2, Math.round(ovConcurrency) || 2)),
            refillAttempts: Math.min(8, Math.max(0, Math.round(ovRefill) || 0)),
            triggerMode: ovTrigger,
            hedgeDelaySeconds: Math.min(30, Math.max(1, Math.round(ovHedge) || draft.hedgeDelaySeconds)),
          }
        : null
    setDraft(withTargetOverride(draft, editingTarget.id, enabled, override))
    setEditingTarget(null)
  }

  if (loading && !draft) {
    return <EmptyBlock icon='clock' title={t('正在加载并发请求配置…')} />
  }

  if (!view || !draft) {
    return (
      <EmptyBlock
        icon='alert'
        title={t('读取并发请求配置失败')}
        description={errText}
        action={
          <button type='button' className='fc-btn is-primary is-sm' onClick={() => void load()}>
            {t('重试')}
          </button>
        }
      />
    )
  }

  const enabledCount = draft.enabledTargets.length

  return (
    <>
      <ListGroup>
        <ListItem
          icon='bolt'
          title={t('开启并发请求')}
          subtitle={t('同时向多个候选发车，取最先返回有效内容的响应；会增加配额消耗')}
          trailing={
            <CommonSwitch
              checked={draft.enabled}
              disabled={saving}
              onChange={next => patchDraft({ enabled: next })}
            />
          }
        />
      </ListGroup>

      <SectionHeader title={t('默认策略')} />
      <CommonCard>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('并发路数')}
            </div>
            <PickerTrigger
              valueLabel={t('{n} 路', { n: draft.concurrency })}
              disabled={saving}
              onClick={() => setPicker('concurrency')}
              ariaLabel={t('并发路数')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('失败补位次数')}
            </div>
            <PickerTrigger
              valueLabel={draft.refillAttempts > 0 ? t('{n} 次', { n: draft.refillAttempts }) : t('不补位')}
              disabled={saving}
              onClick={() => setPicker('refill')}
              ariaLabel={t('失败补位次数')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('候选分布')}
            </div>
            <PickerTrigger
              valueLabel={spreadLabels[draft.spreadMode] || draft.spreadMode}
              disabled={saving}
              onClick={() => setPicker('spread')}
              ariaLabel={t('候选分布')}
            />
          </div>

          <div>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', fontWeight: 600, marginBottom: 6 }}>
              {t('发车时机')}
            </div>
            <PickerTrigger
              valueLabel={triggerLabels[draft.triggerMode] || draft.triggerMode}
              disabled={saving}
              onClick={() => setPicker('trigger')}
              ariaLabel={t('发车时机')}
            />
          </div>

          <div style={{ display: 'grid', gridTemplateColumns: draft.triggerMode === 'hedged' ? '1fr 1fr' : '1fr', gap: 8 }}>
            <div>
              <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                {t('补位间隔（秒）')}
              </div>
              <input
                className='fc-input fc-mono'
                type='number'
                min={0}
                max={30}
                value={draft.refillIntervalSeconds}
                disabled={saving}
                onChange={e => patchDraft({ refillIntervalSeconds: Math.max(0, Math.min(30, Number(e.target.value) || 0)) })}
              />
            </div>
            {draft.triggerMode === 'hedged' ? (
              <div>
                <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                  {t('首路等待（秒）')}
                </div>
                <input
                  className='fc-input fc-mono'
                  type='number'
                  min={1}
                  max={30}
                  value={draft.hedgeDelaySeconds}
                  disabled={saving}
                  onChange={e => patchDraft({ hedgeDelaySeconds: Math.max(1, Math.min(30, Number(e.target.value) || 1)) })}
                />
              </div>
            ) : null}
          </div>
        </div>
      </CommonCard>

      <ListGroup>
        <ListItem
          icon='history'
          title={t('命中会话粘滞时先单发')}
          subtitle={t('命中健康粘滞账号时先发 1 路以保持缓存命中，失败再展开并发')}
          trailing={
            <CommonSwitch
              checked={draft.bypassWhenStickyHit}
              disabled={saving}
              onChange={next => patchDraft({ bypassWhenStickyHit: next })}
            />
          }
        />
      </ListGroup>

      <SectionHeader
        title={t('生效模型与路由组')}
        trailing={<TonalChip tone={enabledCount > 0 ? 'primary' : 'neutral'}>{t('{n} 项启用', { n: enabledCount })}</TonalChip>}
      />

      <CommonCard>
        <input
          type='text'
          className='fc-input'
          style={{ height: 38, fontSize: 13 }}
          value={search}
          onChange={e => setSearch(e.target.value)}
          placeholder={t('搜索模型或路由组')}
        />
      </CommonCard>

      {targets.length === 0 ? (
        <EmptyBlock icon='route' title={t('没有匹配的模型或路由组')} />
      ) : (
        <ListGroup>
          {targets.map(target => {
            const listed = isTargetEnabled(draft, target.id)
            const eff = effectiveParallelFor(draft, target.id)
            const metaText = `${target.kind === 'group' ? t('路由组') : t('模型')} · ${t('{providers} 家 / {accounts} 账号', {
              providers: target.providerCount,
              accounts: target.accountCount,
            })}`
            const specText = listed
              ? `${t('{n} 路', { n: eff.concurrency })} · ${t('补位 {n}', { n: eff.refillAttempts })}${eff.isOverride ? ` · ${t('单独配置')}` : ''}`
              : t('已关闭')
            return (
              <ListItem
                key={target.id}
                title={target.label}
                subtitle={`${metaText} · ${specText}`}
                onClick={() => openTargetOverride(target)}
                trailing={
                  <div onClick={e => e.stopPropagation()}>
                    <CommonSwitch
                      checked={listed}
                      disabled={saving}
                      onChange={next => setDraft(withTargetOverride(draft, target.id, next, findTargetOverride(draft, target.id) || null))}
                    />
                  </div>
                }
              />
            )
          })}
        </ListGroup>
      )}

      <CommonCard>
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.6 }}>
          {t('生图/视频、模型测试、图片兼容与特殊路由会自动跳过并发；其余未胜出路被主动取消后不计入失败冷却与熔断。')}
        </div>
      </CommonCard>

      {errText ? (
        <CommonCard>
          <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{errText}</div>
        </CommonCard>
      ) : null}

      <div style={{ display: 'flex', gap: 10, paddingBottom: 12 }}>
        <button
          type='button'
          className='fc-btn is-tonal'
          style={{ flex: 1 }}
          disabled={saving}
          onClick={() => setDraft(structuredClone(view.defaults))}
        >
          {t('恢复默认')}
        </button>
        <button
          type='button'
          className='fc-btn is-primary'
          style={{ flex: 2 }}
          disabled={saving || !dirty}
          onClick={() => void saveAll()}
        >
          {saving ? t('保存中…') : dirty ? t('保存并发设置') : t('已保存')}
        </button>
      </div>

      <PickerSheet
        open={picker === 'concurrency'}
        title={t('选择默认并发路数')}
        options={concurrencyOptions}
        value={String(draft.concurrency)}
        onSelect={next => patchDraft({ concurrency: Number(next) || 2 })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'refill'}
        title={t('选择失败补位次数')}
        options={refillOptions}
        value={String(draft.refillAttempts)}
        onSelect={next => patchDraft({ refillAttempts: Number(next) || 0 })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'spread'}
        title={t('选择候选分布方式')}
        options={spreadOptions}
        value={draft.spreadMode}
        onSelect={next => patchDraft({ spreadMode: next as ParallelSpreadMode })}
        onClose={() => setPicker(null)}
      />

      <PickerSheet
        open={picker === 'trigger'}
        title={t('选择发车时机')}
        options={triggerOptions}
        value={draft.triggerMode}
        onSelect={next => patchDraft({ triggerMode: next as ParallelTriggerMode })}
        onClose={() => setPicker(null)}
      />

      <BottomSheet
        open={Boolean(editingTarget)}
        title={editingTarget ? t('{name} · 单独参数', { name: editingTarget.label }) : ''}
        onClose={() => setEditingTarget(null)}
      >
        {editingTarget ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
            <ListGroup>
              <ListItem
                title={t('使用单独参数')}
                subtitle={t('关闭时沿用默认并发参数')}
                trailing={
                  <CommonSwitch
                    checked={overrideMode === 'custom'}
                    onChange={checked => setOverrideMode(checked ? 'custom' : 'inherit')}
                  />
                }
              />
            </ListGroup>
            {overrideMode === 'custom' ? (
              <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
                <div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                    {t('并发路数（2–5）')}
                  </div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    min={2}
                    max={5}
                    value={ovConcurrency}
                    onChange={e => setOvConcurrency(Number(e.target.value) || 2)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                    {t('失败补位（0–8）')}
                  </div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    min={0}
                    max={8}
                    value={ovRefill}
                    onChange={e => setOvRefill(Number(e.target.value) || 0)}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                    {t('发车时机')}
                  </div>
                  <select
                    className='fc-input'
                    value={ovTrigger}
                    onChange={e => setOvTrigger(e.target.value as ParallelTriggerMode)}
                  >
                    <option value='immediate'>{triggerLabels.immediate}</option>
                    <option value='hedged'>{triggerLabels.hedged}</option>
                  </select>
                </div>
                {ovTrigger === 'hedged' ? (
                  <div>
                    <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>
                      {t('首路等待（秒）')}
                    </div>
                    <input
                      className='fc-input fc-mono'
                      type='number'
                      min={1}
                      max={30}
                      value={ovHedge}
                      onChange={e => setOvHedge(Number(e.target.value) || 3)}
                    />
                  </div>
                ) : null}
              </div>
            ) : null}
            <button type='button' className='fc-btn is-primary' onClick={applyTargetOverride}>
              {t('应用到草稿')}
            </button>
          </div>
        ) : null}
      </BottomSheet>
    </>
  )
}
