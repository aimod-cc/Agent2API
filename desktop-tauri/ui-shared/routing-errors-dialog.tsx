import * as React from 'react'
import {
  Badge,
  Button,
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogSection,
  DialogTitle,
  Field,
  FieldLabel,
  Input,
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
  SegmentedControl,
  Switch,
} from '@ui'
import { ErrorChoice, ErrorIcon } from './routing-errors-controls'
import { SearchableSelect } from './searchable-select'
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
  type ErrorTranslate,
  type PluginErrorRule,
  type RateLimitMatchMode,
} from './routing-errors-types'

function MiniNumber({
  label,
  unit,
  value,
  min = 0,
  max = 86400,
  onChange,
}: {
  label: string
  unit: string
  value: number
  min?: number
  max?: number
  onChange(value: number): void
}) {
  return (
    <div className='re-mini-num'>
      <span>{label}</span>
      <InputGroup>
        <InputGroupInput
          aria-label={label}
          type='number'
          min={min}
          max={max}
          step={1}
          value={value}
          onChange={event => {
            const next = Number(event.currentTarget.value)
            if (Number.isFinite(next)) onChange(Math.max(min, Math.min(max, Math.round(next))))
          }}
        />
        <InputGroupAddon align='inline-end'>{unit}</InputGroupAddon>
      </InputGroup>
    </div>
  )
}

function SectionHeading({ step, title, sub }: { step: string; title: string; sub?: string }) {
  return (
    <div className='re-group-head'>
      <span className='re-step-num'>{step}</span>
      <h3 className='re-group-title'>{title}</h3>
      {sub ? <span className='re-group-sub'>{sub}</span> : null}
    </div>
  )
}

function cooldownExplain(mode: CooldownMode, t: ErrorTranslate): { hint: string; inputLabel?: string } {
  if (mode === 'none') return { hint: t('不冻结账号也不降权，后续请求随时继续可用。') }
  if (mode === 'upstream') return { hint: t('优先按上游返回时间冷却；未给时间时用兜底时长。'), inputLabel: t('兜底') }
  if (mode === 'fixed') return { hint: t('出错后休息固定秒数，到点自动恢复参与。'), inputLabel: t('休息') }
  if (mode === 'deprioritize') return { hint: t('不冻结账号，仅暂排到队尾，成功一次立即恢复。'), inputLabel: t('保留') }
  return { hint: t('跟随「失败保护」里的退避与熔断节奏自动休息。') }
}

export function ErrorRuleEditor({
  rule,
  settings,
  providers,
  t,
  exception,
  isNew = false,
  pluginDefault,
  onClose,
  onSave,
}: {
  rule: ErrorRule
  settings: ErrorSettings
  providers: { id: string; label: string }[]
  t: ErrorTranslate
  exception: boolean
  isNew?: boolean
  pluginDefault?: PluginErrorRule
  onClose(): void
  onSave(rule: ErrorRule): void
}) {
  const [draft, setDraft] = React.useState<ErrorRule>(() => structuredClone(rule))
  const [customName, setCustomName] = React.useState(() => !isNew)
  const [statuses, setStatuses] = React.useState(() => rule.statuses.join(', '))
  const [activePreset, setActivePreset] = React.useState<string | null>(
    isNew && rule.kind === 'rate_limit' && rule.cooldown === 'none' ? 'retry-429-no-cool' : null,
  )
  const [advancedOpen, setAdvancedOpen] = React.useState(false)
  const [error, setError] = React.useState('')

  const providerNameOf = React.useCallback(
    (id: string) => (id === '*' ? t('全部提供商') : providers.find(item => item.id === id)?.label || id),
    [providers, t],
  )

  const patch = (next: Partial<ErrorRule>, fromPreset = false) => {
    if (!fromPreset) setActivePreset(null)
    setDraft(current => {
      const updated = { ...current, ...next }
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

  const presets = React.useMemo(() => rulePresets(t), [t])
  const scenes = React.useMemo(() => sceneOptions(t), [t])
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

  const actionOptions: { value: ErrorAction; label: string }[] = draft.kind === 'auth'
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

  const cooldownSegments: { value: CooldownMode; label: string }[] = draft.kind === 'transient'
    ? [
        { value: 'none', label: t('不冷却') },
        { value: 'protection', label: t('失败保护') },
        { value: 'fixed', label: t('固定时长') },
        { value: 'deprioritize', label: t('降优先级') },
      ]
    : [
        { value: 'none', label: t('不冷却') },
        { value: 'upstream', label: t('按上游提示') },
        { value: 'fixed', label: t('固定时长') },
        { value: 'deprioritize', label: t('降优先级') },
      ]

  const coolInfo = cooldownExplain(draft.cooldown, t)

  const providerOptions = React.useMemo(
    () => [
      { value: '*', label: t('全部提供商') },
      ...providers.map(item => ({ value: item.id, label: item.label })),
    ],
    [providers, t],
  )

  const advancedCount = [
    exception && customName && !isNew,
    Boolean(draft.model.trim()),
    Boolean(draft.code.trim()),
    exception && currentScene === 'rate_429' && rateMode !== 'all_429',
    draft.scope !== 'auto',
    draft.exponential,
  ].filter(Boolean).length

  const save = () => {
    const finalName = draft.name.trim() || autoRuleName(providerNameOf(draft.provider), draft, t)
    const values = statuses.split(/[,，\s]+/).filter(Boolean)
    if (exception && currentScene === 'custom' && values.length === 0 && !draft.code.trim()) {
      setError(t('请至少填写一个状态码（例如 429 或 529）或业务码。'))
      return
    }
    if (values.some(text => !/^\d{3}$/.test(text) || Number(text) < 400 || Number(text) > 599)) {
      setError(t('状态码请填写 400–599 的整数，多个值用逗号分隔。'))
      return
    }
    if (![draft.fallbackSeconds, draft.fallbackCapSeconds].every(value => Number.isInteger(value) && value >= 1 && value <= 86400)
      || draft.fallbackCapSeconds < draft.fallbackSeconds) {
      setError(t('冷却时间必须在 1–86400 秒范围，上限不能短于首次时间。'))
      return
    }
    onSave(toErrorRule({
      ...draft,
      name: finalName,
      provider: draft.provider.trim(),
      code: draft.code.trim(),
      model: draft.model.trim(),
      statuses: [...new Set(values.map(Number))],
    }))
    onClose()
  }

  return (
    <Dialog open onOpenChange={open => { if (!open) onClose() }}>
      <DialogContent className='re-rule-dialog'>
        <DialogHeader>
          <ErrorIcon name='settings' />
          <DialogTitle>
            {exception
              ? isNew ? t('添加提供商处理规则') : `${t('编辑规则')} · ${providerNameOf(draft.provider)}`
              : `${t('编辑全局规则')} · ${ruleLabel(rule, t)}`}
          </DialogTitle>
          {!exception ? <Badge variant='outline' shape='tag'>{rule.statuses.join(', ') || t('提供商已识别')}</Badge> : null}
        </DialogHeader>

        <DialogBody>
          {pluginDefault?.reason ? (
            <p className='re-note'>
              <ErrorIcon name='info' size={14} />
              {pluginDefault.reason}
            </p>
          ) : null}

          {exception && isNew ? (
            <div className='re-preset-bar'>
              <span className='re-preset-label'>{t('常用预设')}</span>
              <div className='re-preset-chips'>
                {presets.map(preset => (
                  <button
                    key={preset.id}
                    type='button'
                    className={`re-preset-chip${activePreset === preset.id ? ' is-active' : ''}`}
                    title={preset.description}
                    onClick={() => applyPreset(preset.id)}
                  >
                    {preset.title}
                  </button>
                ))}
              </div>
            </div>
          ) : null}

          {exception ? (
            <div className='re-group'>
              <SectionHeading step='1' title={t('触发条件')} sub={t('满足以下条件时按本规则处理')} />
              <DialogSection className='re-section'>
                <div className='re-form-grid'>
                  <Field>
                    <FieldLabel>{t('提供商')}</FieldLabel>
                    <SearchableSelect
                      value={draft.provider}
                      disabled={Boolean(pluginDefault)}
                      options={providerOptions}
                      displayValue={providerNameOf(draft.provider)}
                      searchPlaceholder={t('搜索提供商…')}
                      emptyHint={t('没有匹配的选项')}
                      className='re-select'
                      aria-label={t('规则适用提供商')}
                      onValueChange={provider => patch({ provider })}
                    />
                  </Field>
                  <Field>
                    <FieldLabel>{t('遇到什么错误')}</FieldLabel>
                    <ErrorChoice
                      label={t('规则错误类型')}
                      value={currentScene}
                      options={scenes.map(item => ({ value: item.value, label: item.label }))}
                      onChange={handleSceneChange}
                    />
                  </Field>
                </div>

                {currentScene === 'custom' ? (
                  <Field>
                    <FieldLabel>{t('上游状态码')}</FieldLabel>
                    <Input
                      aria-label={t('上游状态码')}
                      placeholder={t('例如 529，多个用逗号分隔')}
                      value={statuses}
                      onChange={event => {
                        const text = event.currentTarget.value
                        setStatuses(text)
                        const nums = text
                          .split(/[,，\s]+/)
                          .filter(Boolean)
                          .map(Number)
                          .filter(n => Number.isInteger(n) && n >= 400 && n <= 599)
                        patch({ statuses: [...new Set(nums)] })
                      }}
                    />
                  </Field>
                ) : null}
              </DialogSection>
            </div>
          ) : null}

          <div className='re-group'>
            <SectionHeading
              step={exception ? '2' : '1'}
              title={exception ? t('处理策略') : t('默认处理策略')}
              sub={exception ? t('先决定是否重发，再决定是否冷却') : t('未配置单独规则的提供商均按此执行')}
            />
            <DialogSection className='re-section'>
              <Field>
                <FieldLabel>{t('遇到错误时')}</FieldLabel>
                <ErrorChoice
                  label={t('错误处置方式')}
                  value={draft.action}
                  options={actionOptions}
                  onChange={action => patch({ action })}
                />
              </Field>

              {exception && draft.action === 'retry_then_switch' ? (
                <div className='re-sub-row'>
                  <div className='re-sub-switch'>
                    <Switch
                      id='re-custom-retry'
                      checked={hasCustomRetry}
                      onCheckedChange={checked =>
                        patch(
                          checked
                            ? { resends: draft.resends ?? Math.max(settings.resends, 5), intervalSeconds: draft.intervalSeconds ?? settings.intervalSeconds }
                            : { resends: null, intervalSeconds: null },
                        )
                      }
                    />
                    <label htmlFor='re-custom-retry'>{t('单独指定重发次数')}</label>
                  </div>
                  {hasCustomRetry ? (
                    <div className='re-inline-inputs'>
                      <MiniNumber
                        label={t('最多')}
                        unit={t('次')}
                        min={1}
                        max={10}
                        value={draft.resends ?? settings.resends}
                        onChange={resends => patch({ resends })}
                      />
                      <MiniNumber
                        label={t('间隔')}
                        unit={t('秒')}
                        min={0}
                        max={300}
                        value={draft.intervalSeconds ?? settings.intervalSeconds}
                        onChange={intervalSeconds => patch({ intervalSeconds })}
                      />
                    </div>
                  ) : (
                    <span className='re-sub-muted'>
                      {t('跟随全局（最多 {n} 次，间隔 {gap} 秒）', { n: settings.resends, gap: settings.intervalSeconds })}
                    </span>
                  )}
                </div>
              ) : null}

              <div className='re-section-divider' />

              <Field className='re-cool-seg'>
                <FieldLabel>{t('账号冷却')}</FieldLabel>
                <SegmentedControl<CooldownMode>
                  aria-label={t('冷却方式')}
                  value={draft.cooldown}
                  onValueChange={cooldown => patch({ cooldown })}
                  options={cooldownSegments}
                />
              </Field>

              <div className='re-cool-detail'>
                <p className='re-cool-hint'>{coolInfo.hint}</p>
                {coolInfo.inputLabel ? (
                  <MiniNumber
                    label={coolInfo.inputLabel}
                    unit={t('秒')}
                    min={1}
                    max={86400}
                    value={draft.fallbackSeconds}
                    onChange={fallbackSeconds => patch({ fallbackSeconds })}
                  />
                ) : null}
              </div>
            </DialogSection>
          </div>

          {exception ? (
            <div className='re-footer-summary' aria-live='polite'>
              <div>
                <strong>{t('生效预览：')}</strong>
                {describeRulePlain(draft, settings, providerNameOf(draft.provider), t)}
              </div>
            </div>
          ) : null}

          {exception || draft.cooldown !== 'none' ? (
            <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen} className='re-advanced-wrap'>
              <CollapsibleTrigger className='re-advanced-link'>
                <span>
                  {exception
                    ? t('高级选项（名称、限定模型、业务码、影响范围）')
                    : t('高级选项（影响范围、连续失败延长）')}
                </span>
                {advancedCount > 0 ? <Badge variant='secondary' shape='tag'>{t('已改 {n} 项', { n: advancedCount })}</Badge> : null}
                <ErrorIcon name='chevron' size={14} />
              </CollapsibleTrigger>
              <CollapsibleContent>
                <DialogSection className='re-advanced-section'>
                  {exception ? (
                    <>
                      <Field>
                        <FieldLabel>{t('规则名称')}</FieldLabel>
                        <Input
                          aria-label={t('规则名称')}
                          value={draft.name}
                          onChange={event => {
                            setCustomName(true)
                            patch({ name: event.currentTarget.value })
                          }}
                        />
                      </Field>

                      {currentScene === 'rate_429' ? (
                        <Field>
                          <FieldLabel>{t('429 匹配范围')}</FieldLabel>
                          <ErrorChoice<RateLimitMatchMode>
                            label={t('429 匹配范围')}
                            value={rateMode}
                            options={[
                              { value: 'all_429', label: t('全部 429（同时涵盖限流与额度耗尽）') },
                              { value: 'rate_only', label: t('仅请求限流（不含额度耗尽）') },
                              { value: 'quota_only', label: t('仅额度耗尽') },
                            ]}
                            onChange={handleRateModeChange}
                          />
                        </Field>
                      ) : null}

                      <div className='re-form-grid'>
                        <Field>
                          <FieldLabel>{t('限定模型（可选）')}</FieldLabel>
                          <Input
                            aria-label={t('限定模型（可选）')}
                            placeholder={t('留空适用全部模型')}
                            value={draft.model}
                            onChange={event => patch({ model: event.currentTarget.value })}
                          />
                        </Field>
                        <Field>
                          <FieldLabel>{t('业务码（可选）')}</FieldLabel>
                          <Input
                            aria-label={t('业务码（可选）')}
                            placeholder={t('准确匹配，不按错误文案猜测')}
                            value={draft.code}
                            onChange={event => patch({ code: event.currentTarget.value })}
                          />
                        </Field>
                      </div>

                      {currentScene !== 'custom' ? (
                        <Field>
                          <FieldLabel>{t('上游状态码')}</FieldLabel>
                          <Input
                            aria-label={t('上游状态码')}
                            placeholder={t('留空匹配此类全部状态码')}
                            value={statuses}
                            onChange={event => {
                              const text = event.currentTarget.value
                              setStatuses(text)
                              const nums = text
                                .split(/[,，\s]+/)
                                .filter(Boolean)
                                .map(Number)
                                .filter(n => Number.isInteger(n) && n >= 400 && n <= 599)
                              patch({ statuses: [...new Set(nums)] })
                            }}
                          />
                        </Field>
                      ) : null}
                    </>
                  ) : null}

                  {draft.cooldown !== 'none' ? (
                    <>
                      {exception ? <div className='re-section-divider' /> : null}
                      <Field>
                        <FieldLabel>{t('影响范围')}</FieldLabel>
                        <ErrorChoice
                          label={t('冷却影响范围')}
                          value={draft.scope}
                          options={Object.entries(scopeLabels(t)).map(([value, label]) => ({
                            value: value as CooldownScope,
                            label,
                          }))}
                          onChange={scope => patch({ scope })}
                        />
                      </Field>
                      {draft.cooldown !== 'protection' ? (
                        <div className='re-sub-row'>
                          <div className='re-sub-switch'>
                            <Switch
                              id='re-exp-switch'
                              checked={draft.exponential}
                              onCheckedChange={exponential => patch({ exponential })}
                            />
                            <label htmlFor='re-exp-switch'>
                              {draft.cooldown === 'deprioritize' ? t('连续失败延长降级') : t('连续失败延长冷却')}
                            </label>
                          </div>
                          {draft.exponential ? (
                            <MiniNumber
                              label={t('上限')}
                              unit={t('秒')}
                              min={draft.fallbackSeconds}
                              max={86400}
                              value={draft.fallbackCapSeconds}
                              onChange={fallbackCapSeconds => patch({ fallbackCapSeconds })}
                            />
                          ) : null}
                        </div>
                      ) : null}
                    </>
                  ) : null}
                </DialogSection>
              </CollapsibleContent>
            </Collapsible>
          ) : null}

          {!exception ? (
            <p className='re-note'>
              <ErrorIcon name='shield' size={14} />
              {t('已经输出、任务结果不确定、本机校验或风控安全边界仍会停止；提供商专属规则优先于此。')}
            </p>
          ) : null}

          {error ? <p role='alert' className='re-warning'>{error}</p> : null}
        </DialogBody>

        <DialogFooter>
          <Button variant='outline' onClick={onClose}>{t('取消')}</Button>
          <Button onClick={save}>{exception && isNew ? t('添加规则') : t('应用')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
