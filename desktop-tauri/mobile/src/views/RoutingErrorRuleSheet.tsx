import { useEffect, useState } from 'react'
import {
  autoRuleName,
  describeRulePlain,
  rateMatchModeOf,
  ruleLabel,
  rulePresets,
  ruleSceneOf,
  sceneOptions,
  scopeLabels,
  toErrorRule,
  type CooldownMode,
  type CooldownScope,
  type ErrorAction,
  type ErrorRule,
  type ErrorRuleScene,
  type ErrorSettings,
  type PluginErrorRule,
  type RateLimitMatchMode,
} from '../core/api'
import { t } from '../core/i18n'
import { BottomSheet, CommonSwitch, SegmentedControl, TonalChip } from '../ui/components'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'

function cooldownHint(mode: CooldownMode): { hint: string; label?: string } {
  if (mode === 'none') return { hint: t('不冻结账号也不降权，后续请求随时继续可用。') }
  if (mode === 'upstream') return { hint: t('优先按上游返回时间冷却；未给时间时用兜底时长。'), label: t('兜底冷却(秒)') }
  if (mode === 'fixed') return { hint: t('出错后休息固定秒数，到点自动恢复参与。'), label: t('固定冷却(秒)') }
  if (mode === 'deprioritize') return { hint: t('不冻结账号，仅暂排到队尾，成功一次立即恢复。'), label: t('降级时长(秒)') }
  return { hint: t('跟随「失败保护」里的退避与熔断节奏自动休息。') }
}

export function RoutingErrorRuleSheet({
  open,
  rule,
  settings,
  exception,
  pluginDefault,
  isNewCustom,
  providers,
  onClose,
  onSave,
  onRemove,
}: {
  open: boolean
  rule: ErrorRule | null
  settings: ErrorSettings
  exception: boolean
  pluginDefault?: PluginErrorRule
  isNewCustom?: boolean
  providers: Array<{ id: string; label: string }>
  onClose: () => void
  onSave: (rule: ErrorRule) => void
  onRemove?: () => void
}) {
  const [draft, setDraft] = useState<ErrorRule | null>(rule)
  const [customName, setCustomName] = useState(false)
  const [statuses, setStatuses] = useState('')
  const [activePreset, setActivePreset] = useState<string | null>(null)
  const [advancedOpen, setAdvancedOpen] = useState(false)
  const [error, setError] = useState('')
  const [picker, setPicker] = useState<'provider' | 'scene' | 'action' | 'scope' | 'rateMatch' | null>(null)

  useEffect(() => {
    if (!open || !rule) return
    setDraft(structuredClone(rule))
    setCustomName(!isNewCustom)
    setStatuses((rule.statuses || []).join(', '))
    setActivePreset(isNewCustom && rule.kind === 'rate_limit' && rule.cooldown === 'none' ? 'retry-429-no-cool' : null)
    setAdvancedOpen(false)
    setError('')
  }, [open, rule, isNewCustom])

  if (!open || !draft) return null

  const providerNameOf = (id: string) =>
    id === '*' ? t('全部提供商') : providers.find(p => p.id === id)?.label || id

  const patch = (next: Partial<ErrorRule>, fromPreset = false) => {
    if (!fromPreset) setActivePreset(null)
    setDraft(prev => {
      if (!prev) return prev
      const updated = { ...prev, ...next }
      if (updated.kind !== 'auth' && updated.action === 'refresh_then_switch') {
        updated.action = 'switch_account'
      }
      if (updated.fallbackCapSeconds < updated.fallbackSeconds) {
        updated.fallbackCapSeconds = updated.fallbackSeconds
      }
      if (exception && !customName && !fromPreset) {
        updated.name = autoRuleName(providerNameOf(updated.provider), updated, t)
      }
      return updated
    })
  }

  const presets = rulePresets(t)
  const scenes = sceneOptions(t)
  const scopes = scopeLabels(t)
  const currentScene = ruleSceneOf(draft)
  const rateMode = rateMatchModeOf(draft)
  const hasCustomRetry = draft.resends != null || draft.intervalSeconds != null

  const applyPreset = (presetId: string) => {
    const preset = presets.find(item => item.id === presetId)
    if (!preset) return
    const built = preset.build(draft.provider, providerNameOf(draft.provider), draft.id)
    setActivePreset(presetId)
    setCustomName(false)
    setStatuses(built.statuses.join(', '))
    setDraft(built)
    setError('')
  }

  const handleSceneChange = (scene: ErrorRuleScene) => {
    const item = scenes.find(entry => entry.value === scene)
    if (!item) return
    setStatuses(item.statuses.join(', '))
    const nextAction: ErrorAction =
      item.kind === 'auth'
        ? 'refresh_then_switch'
        : draft.action === 'refresh_then_switch'
          ? 'switch_account'
          : draft.action
    const nextCooldown: CooldownMode =
      item.kind !== 'transient' && draft.cooldown === 'protection' ? 'upstream' : draft.cooldown
    patch({
      kind: item.kind,
      extraKinds: [...item.extraKinds],
      statuses: [...item.statuses],
      action: nextAction,
      cooldown: nextCooldown,
    })
  }

  const handleRateModeChange = (mode: RateLimitMatchMode) => {
    if (mode === 'all_429') patch({ kind: 'rate_limit', extraKinds: ['quota'] })
    else if (mode === 'rate_only') patch({ kind: 'rate_limit', extraKinds: [] })
    else patch({ kind: 'quota', extraKinds: [] })
  }

  const providerOptions: PickerOption[] = [
    { value: '*', label: t('全部提供商') },
    ...providers.map(p => ({ value: p.id, label: p.label || p.id })),
  ]
  const scenePickerOptions: PickerOption<ErrorRuleScene>[] = scenes.map(item => ({
    value: item.value,
    label: item.label,
  }))
  const actionOptions: PickerOption<ErrorAction>[] = draft.kind === 'auth'
    ? [
        { value: 'refresh_then_switch', label: t('先自动续期 1 次，失败再换号') },
        { value: 'switch_account', label: t('直接换下一个账号') },
        { value: 'switch_provider', label: t('跳过这家提供商，换其他家') },
        { value: 'return_error', label: t('直接返回错误给客户端') },
      ]
    : [
        { value: 'retry_then_switch', label: t('原账号先重发，仍失败再换号') },
        { value: 'switch_account', label: t('直接换下一个账号') },
        { value: 'switch_provider', label: t('跳过这家提供商，换其他家') },
        { value: 'return_error', label: t('直接返回错误给客户端') },
      ]

  const cooldownSegments: Array<{ id: CooldownMode; label: string }> = draft.kind === 'transient'
    ? [
        { id: 'none', label: t('不冷却') },
        { id: 'protection', label: t('失败保护') },
        { id: 'fixed', label: t('固定时长') },
        { id: 'deprioritize', label: t('降优先级') },
      ]
    : [
        { id: 'none', label: t('不冷却') },
        { id: 'upstream', label: t('按上游提示') },
        { id: 'fixed', label: t('固定时长') },
        { id: 'deprioritize', label: t('降优先级') },
      ]

  const rateMatchOptions: PickerOption<RateLimitMatchMode>[] = [
    { value: 'all_429', label: t('全部 429（同时涵盖限流与额度耗尽）') },
    { value: 'rate_only', label: t('仅请求限流（不含额度耗尽）') },
    { value: 'quota_only', label: t('仅额度耗尽') },
  ]
  const scopeOptions: PickerOption<CooldownScope>[] = (Object.entries(scopes) as Array<[CooldownScope, string]>).map(
    ([id, label]) => ({ value: id, label }),
  )

  const coolInfo = cooldownHint(draft.cooldown)

  const save = () => {
    const finalName = draft.name.trim() || autoRuleName(providerNameOf(draft.provider), draft, t)
    const vals = statuses.split(/[,，\s]+/).filter(Boolean)
    if (exception && currentScene === 'custom' && vals.length === 0 && !draft.code.trim()) {
      setError(t('请至少填写一个状态码（例如 429 或 529）或业务码。'))
      return
    }
    if (vals.some(v => !/^\d{3}$/.test(v) || Number(v) < 400 || Number(v) > 599)) {
      setError(t('状态码请填写 400–599 整数，多个用逗号分隔。'))
      return
    }
    if (
      ![draft.fallbackSeconds, draft.fallbackCapSeconds].every(v => Number.isInteger(v) && v >= 1 && v <= 86400) ||
      draft.fallbackCapSeconds < draft.fallbackSeconds
    ) {
      setError(t('冷却时间需为 1–86400 秒，上限不能小于首次时间。'))
      return
    }
    onSave(toErrorRule({
      ...draft,
      name: finalName,
      provider: draft.provider.trim(),
      code: draft.code.trim(),
      model: draft.model.trim(),
      statuses: [...new Set(vals.map(Number))],
    }))
    onClose()
  }

  return (
    <BottomSheet
      open={open}
      title={
        exception
          ? isNewCustom ? t('添加提供商处理规则') : `${t('编辑规则')} · ${providerNameOf(draft.provider)}`
          : `${t('编辑全局规则')} · ${ruleLabel(draft, t)}`
      }
      onClose={onClose}
      footer={
        <div style={{ display: 'flex', gap: 10, width: '100%' }}>
          {onRemove ? (
            <button
              type='button'
              className='fc-btn is-danger'
              onClick={() => {
                onRemove()
                onClose()
              }}
            >
              {pluginDefault ? t('恢复默认') : t('删除')}
            </button>
          ) : null}
          <button type='button' className='fc-btn' style={{ flex: 1 }} onClick={onClose}>
            {t('取消')}
          </button>
          <button type='button' className='fc-btn is-primary' style={{ flex: 1 }} onClick={save}>
            {exception && isNewCustom ? t('添加规则') : t('应用')}
          </button>
        </div>
      }
    >
      {pluginDefault?.reason ? (
        <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', padding: '0 2px' }}>
          {pluginDefault.reason}
        </div>
      ) : null}

      {exception && isNewCustom ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('常用预设')}</div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
            {presets.map(preset => (
              <button
                key={preset.id}
                type='button'
                className={`fc-btn is-sm ${activePreset === preset.id ? 'is-primary' : ''}`}
                style={{ borderRadius: 999 }}
                onClick={() => applyPreset(preset.id)}
              >
                {preset.title}
              </button>
            ))}
          </div>
        </div>
      ) : null}

      {exception ? (
        <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 10, padding: 12 }}>
          <div style={{ fontSize: 12.5, fontWeight: 700 }}>{`1. ${t('触发条件')}`}</div>
          <div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('提供商')}</div>
            <PickerTrigger
              valueLabel={providerNameOf(draft.provider)}
              disabled={Boolean(pluginDefault && !isNewCustom)}
              onClick={() => setPicker('provider')}
            />
          </div>
          <div>
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('遇到什么错误')}</div>
            <PickerTrigger
              valueLabel={scenes.find(s => s.value === currentScene)?.label || currentScene}
              onClick={() => setPicker('scene')}
            />
          </div>
          {currentScene === 'custom' ? (
            <div>
              <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('上游状态码')}</div>
              <input
                className='fc-input fc-mono'
                value={statuses}
                placeholder={t('例如 529，多个用逗号分隔')}
                onChange={e => {
                  const text = e.target.value
                  setStatuses(text)
                  const nums = text.split(/[,，\s]+/).filter(Boolean).map(Number).filter(n => Number.isInteger(n) && n >= 400 && n <= 599)
                  patch({ statuses: [...new Set(nums)] })
                }}
              />
            </div>
          ) : null}
        </div>
      ) : (
        <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
          <TonalChip>{draft.statuses.join(', ') || t('提供商已识别')}</TonalChip>
        </div>
      )}

      <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 10, padding: 12 }}>
        <div style={{ fontSize: 12.5, fontWeight: 700 }}>
          {exception ? `2. ${t('处理策略')}` : `1. ${t('默认处理策略')}`}
        </div>
        <div>
          <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('遇到错误时')}</div>
          <PickerTrigger
            valueLabel={actionOptions.find(a => a.value === draft.action)?.label || draft.action}
            onClick={() => setPicker('action')}
          />
        </div>

        {exception && draft.action === 'retry_then_switch' ? (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
              <span style={{ fontSize: 13, fontWeight: 600 }}>{t('单独指定重发次数')}</span>
              <CommonSwitch
                checked={hasCustomRetry}
                onChange={checked =>
                  patch(
                    checked
                      ? { resends: draft.resends ?? Math.max(settings.resends, 5), intervalSeconds: draft.intervalSeconds ?? settings.intervalSeconds }
                      : { resends: null, intervalSeconds: null },
                  )
                }
              />
            </div>
            {hasCustomRetry ? (
              <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
                <div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('原账号重发(次)')}</div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    min={1}
                    max={10}
                    value={draft.resends ?? settings.resends}
                    onChange={e => patch({ resends: Math.max(1, Math.min(10, Number(e.target.value) || 1)) })}
                  />
                </div>
                <div>
                  <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('重发间隔(秒)')}</div>
                  <input
                    className='fc-input fc-mono'
                    type='number'
                    min={0}
                    max={300}
                    value={draft.intervalSeconds ?? settings.intervalSeconds}
                    onChange={e => patch({ intervalSeconds: Math.max(0, Math.min(300, Number(e.target.value) || 0)) })}
                  />
                </div>
              </div>
            ) : (
              <div style={{ fontSize: 12, color: 'var(--fc-text-muted)' }}>
                {t('跟随全局（最多 {n} 次，间隔 {gap} 秒）', { n: settings.resends, gap: settings.intervalSeconds })}
              </div>
            )}
          </div>
        ) : null}

        <div style={{ borderTop: '1px solid var(--fc-divider)', paddingTop: 10, display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('账号冷却')}</div>
          <SegmentedControl<CooldownMode>
            value={draft.cooldown}
            onChange={cooldown => patch({ cooldown })}
            options={cooldownSegments}
          />
          <div style={{ fontSize: 12, color: 'var(--fc-text-muted)', lineHeight: 1.5 }}>{coolInfo.hint}</div>
          {coolInfo.label ? (
            <div>
              <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{coolInfo.label}</div>
              <input
                className='fc-input fc-mono'
                type='number'
                min={1}
                max={86400}
                value={draft.fallbackSeconds}
                onChange={e => patch({ fallbackSeconds: Math.max(1, Number(e.target.value) || 1) })}
              />
            </div>
          ) : null}
        </div>
      </div>

      {exception ? (
        <div
          className='fc-inner-block'
          style={{
            padding: '9px 12px',
            borderLeft: '3px solid var(--fc-primary)',
            fontSize: 12.5,
            lineHeight: 1.55,
            color: 'var(--fc-text-secondary)',
          }}
        >
          <strong style={{ color: 'var(--fc-text)' }}>{t('生效预览：')}</strong>
          {describeRulePlain(draft, settings, providerNameOf(draft.provider), t)}
        </div>
      ) : null}

      {exception || draft.cooldown !== 'none' ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <button
            type='button'
            className='fc-btn is-sm'
            style={{ alignSelf: 'flex-start' }}
            onClick={() => setAdvancedOpen(v => !v)}
          >
            {advancedOpen ? t('收起高级选项') : t('展开高级选项')}
          </button>

          {advancedOpen ? (
            <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 10, padding: 12 }}>
              {exception ? (
                <>
                  <div>
                    <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('规则名称')}</div>
                    <input
                      className='fc-input'
                      value={draft.name}
                      onChange={e => {
                        setCustomName(true)
                        patch({ name: e.target.value })
                      }}
                    />
                  </div>
                  {currentScene === 'rate_429' ? (
                    <div>
                      <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('429 匹配范围')}</div>
                      <PickerTrigger
                        valueLabel={rateMatchOptions.find(o => o.value === rateMode)?.label || rateMode}
                        onClick={() => setPicker('rateMatch')}
                      />
                    </div>
                  ) : null}
                  <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 8 }}>
                    <div>
                      <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('状态码(选填)')}</div>
                      <input className='fc-input fc-mono' value={statuses} onChange={e => setStatuses(e.target.value)} placeholder='429, 503' />
                    </div>
                    <div>
                      <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('业务码(选填)')}</div>
                      <input className='fc-input fc-mono' value={draft.code} onChange={e => patch({ code: e.target.value })} />
                    </div>
                  </div>
                  <div>
                    <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('指定模型(选填)')}</div>
                    <input className='fc-input fc-mono' value={draft.model} onChange={e => patch({ model: e.target.value })} placeholder={t('留空适用全部模型')} />
                  </div>
                </>
              ) : null}

              {draft.cooldown !== 'none' ? (
                <>
                  <div>
                    <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('影响范围')}</div>
                    <PickerTrigger valueLabel={scopes[draft.scope]} onClick={() => setPicker('scope')} />
                  </div>
                  {draft.cooldown !== 'protection' ? (
                    <>
                      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '4px 2px' }}>
                        <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t('连续失败翻倍延长')}</span>
                        <CommonSwitch checked={draft.exponential} onChange={exponential => patch({ exponential })} />
                      </div>
                      {draft.exponential ? (
                        <div>
                          <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', marginBottom: 4 }}>{t('上限时长(秒)')}</div>
                          <input
                            className='fc-input fc-mono'
                            type='number'
                            value={draft.fallbackCapSeconds}
                            onChange={e => patch({ fallbackCapSeconds: Math.max(draft.fallbackSeconds, Number(e.target.value) || draft.fallbackSeconds) })}
                          />
                        </div>
                      ) : null}
                    </>
                  ) : null}
                </>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {error ? <div style={{ fontSize: 12.5, color: 'var(--fc-danger)' }}>{error}</div> : null}

      <PickerSheet
        open={picker === 'provider'}
        title={t('选择提供商')}
        searchable
        options={providerOptions}
        value={draft.provider}
        onSelect={provider => patch({ provider })}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'scene'}
        title={t('遇到什么错误')}
        options={scenePickerOptions}
        value={currentScene}
        onSelect={handleSceneChange}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'action'}
        title={t('遇到错误时')}
        options={actionOptions}
        value={draft.action}
        onSelect={action => patch({ action })}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'rateMatch'}
        title={t('429 匹配范围')}
        options={rateMatchOptions}
        value={rateMode}
        onSelect={handleRateModeChange}
        onClose={() => setPicker(null)}
      />
      <PickerSheet
        open={picker === 'scope'}
        title={t('选择影响范围')}
        options={scopeOptions}
        value={draft.scope}
        onSelect={scope => patch({ scope })}
        onClose={() => setPicker(null)}
      />
    </BottomSheet>
  )
}
