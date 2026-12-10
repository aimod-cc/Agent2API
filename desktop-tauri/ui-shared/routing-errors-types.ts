export type ErrorKind = 'rate_limit' | 'quota' | 'auth' | 'balance' | 'transient' | 'unsupported' | 'bad_request' | 'content' | 'unknown'
export type ErrorAction = 'switch_account' | 'retry_then_switch' | 'refresh_then_switch' | 'switch_provider' | 'return_error'
export type CooldownMode = 'upstream' | 'fixed' | 'protection' | 'deprioritize' | 'none'
export type CooldownScope = 'auto' | 'model' | 'account' | 'provider'

export type ErrorRuleScene =
  | 'rate_429'
  | 'transient_5xx'
  | 'auth_401'
  | 'balance_402'
  | 'unsupported_501'
  | 'bad_request'
  | 'content'
  | 'custom'

export type RateLimitMatchMode = 'all_429' | 'rate_only' | 'quota_only'

export type ErrorRule = {
  id: string
  name: string
  kind: ErrorKind
  extraKinds?: ErrorKind[]
  statuses: number[]
  code: string
  provider: string
  model: string
  enabled: boolean
  action: ErrorAction
  resends?: number | null
  intervalSeconds?: number | null
  cooldown: CooldownMode
  fallbackSeconds: number
  exponential: boolean
  fallbackCapSeconds: number
  scope: CooldownScope
}
export type PluginErrorRule = ErrorRule & {
  pluginRuleId: string
  reason: string
}
export type ProviderRuleEntry = {
  id: string
  rule: ErrorRule
  custom: boolean
  pluginDefault?: PluginErrorRule
  overridden: boolean
  overrideIndex: number
}
export type ErrorSettings = {
  resends: number
  switches: number
  intervalSeconds: number
  waitBudgetSeconds: number
  cooldownFloorSeconds: number
  backoff: boolean
  backoffSeconds: number
  backoffCapSeconds: number
  sink: boolean
  sinkSeconds: number
  breaker: boolean
  breakerFailures: number
  breakerSeconds: number
  breakerSuccesses: number
  rules: ErrorRule[]
  overrides: ErrorRule[]
}
export type ErrorPolicyView = {
  settings: ErrorSettings
  defaults: ErrorSettings
  revision: string
  configured: boolean
  legacy: boolean
  providers: { id: string; label: string }[]
  providerRules?: PluginErrorRule[]
}
export type ErrorPolicyApi = {
  load(): Promise<ErrorPolicyView>
  save(payload: { settings: ErrorSettings; revision: string }): Promise<ErrorPolicyView>
}
export type ErrorPolicyRecord = {
  ruleId?: string
  ruleName?: string
  source?: 'override' | 'plugin' | 'global'
  kind?: ErrorKind
  action?: ErrorAction
  scope?: CooldownScope
  cooldownMode?: CooldownMode
  resetAt?: number | null
  timeSource?: 'upstream' | 'fallback' | 'sink' | 'none'
  exception?: boolean
  reason?: string
}
export type ErrorTranslate = (key: string, variables?: Record<string, string | number>) => string
export const ERROR_POLICY_CHANGED = 'wb:routing-errors-changed'

export function kindLabels(t: ErrorTranslate): Record<ErrorKind, string> {
  return {
    rate_limit: t('请求限流'),
    quota: t('额度耗尽'),
    auth: t('登录失效'),
    balance: t('余额不足'),
    transient: t('连接或服务异常'),
    unsupported: t('能力不支持'),
    bad_request: t('请求有误'),
    content: t('内容被拒绝'),
    unknown: t('其他错误'),
  }
}

export function actionLabels(t: ErrorTranslate): Record<ErrorAction, string> {
  return {
    switch_account: t('直接换账号'),
    retry_then_switch: t('先重发，再换账号'),
    refresh_then_switch: t('续期一次，失败再换号'),
    switch_provider: t('跳过提供商'),
    return_error: t('直接返回错误'),
  }
}

export function scopeLabels(t: ErrorTranslate): Record<CooldownScope, string> {
  return {
    auto: t('跟随上游限制范围'),
    model: t('当前账号的当前模型'),
    account: t('当前账号的全部模型'),
    provider: t('整个提供商'),
  }
}

export function sceneOptions(t: ErrorTranslate): Array<{
  value: ErrorRuleScene
  label: string
  short: string
  kind: ErrorKind
  extraKinds: ErrorKind[]
  statuses: number[]
}> {
  return [
    { value: 'rate_429', label: t('429 · 限流或额度不足'), short: '429', kind: 'rate_limit', extraKinds: ['quota'], statuses: [429] },
    { value: 'transient_5xx', label: t('5xx · 连接或服务异常'), short: '5xx', kind: 'transient', extraKinds: [], statuses: [408, 500, 502, 503, 504] },
    { value: 'auth_401', label: t('401 · 登录失效'), short: '401', kind: 'auth', extraKinds: [], statuses: [401] },
    { value: 'balance_402', label: t('402 · 余额不足'), short: '402', kind: 'balance', extraKinds: [], statuses: [402] },
    { value: 'unsupported_501', label: t('501 · 能力不支持'), short: '501', kind: 'unsupported', extraKinds: [], statuses: [501] },
    { value: 'bad_request', label: t('400 · 请求有误'), short: '400', kind: 'bad_request', extraKinds: [], statuses: [400, 413, 422] },
    { value: 'content', label: t('内容被拒绝'), short: t('内容被拒绝'), kind: 'content', extraKinds: [], statuses: [] },
    { value: 'custom', label: t('其他状态码'), short: t('自定义状态码'), kind: 'unknown', extraKinds: [], statuses: [] },
  ]
}

export function ruleSceneOf(rule: Pick<ErrorRule, 'kind'>): ErrorRuleScene {
  if (rule.kind === 'rate_limit' || rule.kind === 'quota') return 'rate_429'
  if (rule.kind === 'transient') return 'transient_5xx'
  if (rule.kind === 'auth') return 'auth_401'
  if (rule.kind === 'balance') return 'balance_402'
  if (rule.kind === 'unsupported') return 'unsupported_501'
  if (rule.kind === 'bad_request') return 'bad_request'
  if (rule.kind === 'content') return 'content'
  return 'custom'
}

export function rateMatchModeOf(rule: Pick<ErrorRule, 'kind' | 'extraKinds'>): RateLimitMatchMode {
  if (rule.kind === 'quota') {
    return rule.extraKinds?.includes('rate_limit') ? 'all_429' : 'quota_only'
  }
  return rule.extraKinds?.includes('quota') ? 'all_429' : 'rate_only'
}

export function ruleMatchesKind(rule: Pick<ErrorRule, 'kind' | 'extraKinds'>, kind: ErrorKind): boolean {
  return rule.kind === kind || Boolean(rule.extraKinds?.includes(kind))
}

export type RulePreset = {
  id: string
  title: string
  description: string
  build(provider: string, providerName: string, id: string): ErrorRule
}

export function autoRuleName(
  providerName: string,
  rule: Pick<ErrorRule, 'kind' | 'action' | 'cooldown'>,
  t: ErrorTranslate,
): string {
  const scene = ruleSceneOf(rule)
  const short = sceneOptions(t).find(item => item.value === scene)?.short || kindLabels(t)[rule.kind]
  if (scene === 'rate_429' && rule.action === 'retry_then_switch' && rule.cooldown === 'none') {
    return t('{provider} · 429 持续重试', { provider: providerName })
  }
  if (rule.cooldown === 'none') return t('{provider} · {scene} 不冷却', { provider: providerName, scene: short })
  if (rule.cooldown === 'deprioritize') return t('{provider} · {scene} 暂排后面', { provider: providerName, scene: short })
  if (rule.action === 'switch_provider') return t('{provider} · {scene} 跳过', { provider: providerName, scene: short })
  return t('{provider} · {scene} 处理规则', { provider: providerName, scene: short })
}

export function rulePresets(t: ErrorTranslate): RulePreset[] {
  return [
    {
      id: 'retry-429-no-cool',
      title: t('429 持续重试'),
      description: t('不冷却账号，原账号连续多试几次'),
      build: (provider, providerName, id) => ({
        id,
        name: t('{provider} · 429 持续重试', { provider: providerName }),
        kind: 'rate_limit',
        extraKinds: ['quota'],
        statuses: [429],
        code: '',
        provider,
        model: '',
        enabled: true,
        action: 'retry_then_switch',
        resends: 10,
        intervalSeconds: 1,
        cooldown: 'none',
        fallbackSeconds: 60,
        exponential: false,
        fallbackCapSeconds: 1800,
        scope: 'auto',
      }),
    },
    {
      id: 'switch-429-upstream',
      title: t('429 立即换号'),
      description: t('遇限流直接换下一个账号并按上游冷却'),
      build: (provider, providerName, id) => ({
        id,
        name: t('{provider} · 429 立即换号', { provider: providerName }),
        kind: 'rate_limit',
        extraKinds: ['quota'],
        statuses: [429],
        code: '',
        provider,
        model: '',
        enabled: true,
        action: 'switch_account',
        cooldown: 'upstream',
        fallbackSeconds: 60,
        exponential: false,
        fallbackCapSeconds: 1800,
        scope: 'auto',
      }),
    },
    {
      id: 'deprioritize-429',
      title: t('429 暂排后面'),
      description: t('不冻结账号，仅先排到队尾让别的号先跑'),
      build: (provider, providerName, id) => ({
        id,
        name: t('{provider} · 429 暂排后面', { provider: providerName }),
        kind: 'rate_limit',
        extraKinds: ['quota'],
        statuses: [429],
        code: '',
        provider,
        model: '',
        enabled: true,
        action: 'switch_account',
        cooldown: 'deprioritize',
        fallbackSeconds: 60,
        exponential: false,
        fallbackCapSeconds: 600,
        scope: 'auto',
      }),
    },
    {
      id: 'retry-5xx',
      title: t('服务异常重试'),
      description: t('500/502/503/504 先原账号重发，失败再换号'),
      build: (provider, providerName, id) => ({
        id,
        name: t('{provider} · 5xx 服务异常重试', { provider: providerName }),
        kind: 'transient',
        statuses: [408, 500, 502, 503, 504],
        code: '',
        provider,
        model: '',
        enabled: true,
        action: 'retry_then_switch',
        cooldown: 'protection',
        fallbackSeconds: 60,
        exponential: false,
        fallbackCapSeconds: 1800,
        scope: 'auto',
      }),
    },
  ]
}

export function ruleLabel(rule: ErrorRule, t: ErrorTranslate): string {
  return rule.id === rule.kind ? kindLabels(t)[rule.kind] : rule.name
}

export function toErrorRule(rule: ErrorRule): ErrorRule {
  const extraKinds = (rule.extraKinds || []).filter((item, idx, arr) => item !== rule.kind && arr.indexOf(item) === idx)
  const out: ErrorRule = {
    id: rule.id,
    name: rule.name,
    kind: rule.kind,
    statuses: [...rule.statuses],
    code: rule.code,
    provider: rule.provider,
    model: rule.model,
    enabled: rule.enabled,
    action: rule.action,
    cooldown: rule.cooldown,
    fallbackSeconds: rule.fallbackSeconds,
    exponential: rule.exponential,
    fallbackCapSeconds: rule.fallbackCapSeconds,
    scope: rule.scope,
  }
  if (extraKinds.length > 0) out.extraKinds = extraKinds
  if (rule.action === 'retry_then_switch') {
    if (typeof rule.resends === 'number' && Number.isInteger(rule.resends)) out.resends = rule.resends
    if (typeof rule.intervalSeconds === 'number' && Number.isInteger(rule.intervalSeconds)) out.intervalSeconds = rule.intervalSeconds
  }
  return out
}

export function matchesPluginRuleOverride(rule: ErrorRule, pluginRule: PluginErrorRule): boolean {
  return rule.id === pluginRule.id || (rule.provider === pluginRule.provider && rule.id === pluginRule.pluginRuleId)
}

/**
 * 新增或更新提供商/自定义覆盖规则：
 * - 编辑已有规则：原地更新，保留原有优先级顺序；
 * - 新增自定义规则：默认插入最前（最高优先级，并在列表中排在最前）；
 * - 首次修改插件默认规则：追加在自定义规则之后，避免盖过用户自定义规则。
 */
export function upsertErrorOverride(
  overrides: ErrorRule[],
  rule: ErrorRule,
  pluginDefault?: PluginErrorRule,
): ErrorRule[] {
  const matches = (item: ErrorRule) => (pluginDefault ? matchesPluginRuleOverride(item, pluginDefault) : item.id === rule.id)
  if (overrides.some(matches)) return overrides.map(item => (matches(item) ? rule : item))
  return pluginDefault ? [...overrides, rule] : [rule, ...overrides]
}

/** 合并用户自定义覆盖规则与插件默认规则，避免同一插件规则在界面上重复计数。 */
export function mergeProviderRules(settings: ErrorSettings, providerRules: PluginErrorRule[] = []): ProviderRuleEntry[] {
  const consumed = new Set<number>()
  const overriddenPluginEntries: ProviderRuleEntry[] = []
  const defaultPluginEntries: ProviderRuleEntry[] = []
  for (const pluginRule of providerRules) {
    const overrideIndex = settings.overrides.findIndex(
      (item, index) => !consumed.has(index) && matchesPluginRuleOverride(item, pluginRule),
    )
    if (overrideIndex >= 0) consumed.add(overrideIndex)
    const overrideRule = overrideIndex >= 0 ? settings.overrides[overrideIndex] : undefined
    const entry: ProviderRuleEntry = {
      id: pluginRule.id,
      rule: toErrorRule(overrideRule ?? pluginRule),
      custom: false,
      pluginDefault: pluginRule,
      overridden: Boolean(overrideRule),
      overrideIndex,
    }
    if (overrideRule) overriddenPluginEntries.push(entry)
    else defaultPluginEntries.push(entry)
  }
  const customEntries: ProviderRuleEntry[] = []
  settings.overrides.forEach((overrideRule, overrideIndex) => {
    if (!consumed.has(overrideIndex)) {
      customEntries.push({
        id: overrideRule.id,
        rule: toErrorRule(overrideRule),
        custom: true,
        overridden: false,
        overrideIndex,
      })
    }
  })
  return [...customEntries, ...overriddenPluginEntries, ...defaultPluginEntries]
}

/** 排列提供商处理规则分组：含自定义规则的分组排最前，其次是已修改过的插件分组，最后是未修改的默认分组。 */
export function orderProviderGroupIds(
  providers: readonly { id: string }[],
  mergedEntries: readonly ProviderRuleEntry[],
): string[] {
  const seen = new Set<string>()
  const ordered: string[] = []
  const present = new Set(mergedEntries.map(item => item.rule.provider || '*'))
  const overriddenProviders = new Set(
    mergedEntries.filter(item => item.overridden).map(item => item.rule.provider || '*'),
  )
  const push = (id: string) => {
    if (id && present.has(id) && !seen.has(id)) {
      seen.add(id)
      ordered.push(id)
    }
  }
  for (const item of mergedEntries) if (item.custom) push(item.rule.provider || '*')
  for (const item of providers) if (overriddenProviders.has(item.id)) push(item.id)
  for (const id of overriddenProviders) push(id)
  for (const item of providers) push(item.id)
  for (const item of mergedEntries) push(item.rule.provider || '*')
  return ordered
}

export function duration(seconds: number, t: ErrorTranslate): string {
  if (!seconds) return t('不冷却')
  if (seconds >= 3600 && seconds % 3600 === 0) return t('{n} 小时', { n: seconds / 3600 })
  if (seconds >= 60 && seconds % 60 === 0) return t('{n} 分钟', { n: seconds / 60 })
  return t('{n} 秒', { n: seconds })
}

export function cooldownSummary(rule: ErrorRule, settings: ErrorSettings, t: ErrorTranslate): string {
  if (rule.cooldown === 'none') return t('不冷却')
  if (rule.cooldown === 'deprioritize') return t('优先级调到最低（{time} 后恢复）', { time: duration(rule.fallbackSeconds, t) })
  if (rule.cooldown === 'protection') return settings.backoff ? t('失败后休息 {time}', { time: duration(settings.backoffSeconds, t) }) : t('不冷却')
  if (rule.cooldown === 'fixed') return t('固定 {time}', { time: duration(rule.fallbackSeconds, t) })
  return t('上游时间，缺失用 {time}', { time: duration(rule.fallbackSeconds, t) })
}

export function providerRuleSummary(rule: ErrorRule, settings: ErrorSettings, t: ErrorTranslate): string {
  const parts: string[] = [rule.statuses.join(', ') || kindLabels(t)[rule.kind]]
  if (rule.code) parts.push(rule.code)
  if (rule.model) parts.push(rule.model)
  if (rule.action === 'retry_then_switch' && (rule.resends != null || rule.intervalSeconds != null)) {
    const times = rule.resends ?? settings.resends
    const gap = rule.intervalSeconds ?? settings.intervalSeconds
    parts.push(t('原账号重发 {n} 次（{gap} 秒）', { n: times, gap }))
  } else {
    parts.push(actionLabels(t)[rule.action])
  }
  parts.push(cooldownSummary(rule, settings, t))
  return parts.filter(Boolean).join(' · ')
}

export function describeRulePlain(
  rule: ErrorRule,
  settings: ErrorSettings,
  providerName: string,
  t: ErrorTranslate,
): string {
  const errText = rule.statuses.length ? rule.statuses.join(' / ') : kindLabels(t)[rule.kind]
  let actionText = ''
  if (rule.action === 'retry_then_switch') {
    const times = rule.resends ?? settings.resends
    const gap = rule.intervalSeconds ?? settings.intervalSeconds
    actionText = t('原账号最多重发 {n} 次（间隔 {gap} 秒），仍失败再换号', { n: times, gap })
  } else if (rule.action === 'switch_account') {
    actionText = t('直接换下一个账号')
  } else if (rule.action === 'refresh_then_switch') {
    actionText = t('先续期一次，失败再换号')
  } else if (rule.action === 'switch_provider') {
    actionText = t('跳过这家提供商')
  } else {
    actionText = t('直接返回错误')
  }

  let coolText = ''
  if (rule.cooldown === 'none') {
    coolText = t('不冷却账号，后续请求随时继续可用')
  } else if (rule.cooldown === 'deprioritize') {
    coolText = t('不冻结账号，仅先排到后面 {time}（成功一次恢复）', { time: duration(rule.fallbackSeconds, t) })
  } else if (rule.cooldown === 'fixed') {
    coolText = t('固定冷却 {time} 后恢复', { time: duration(rule.fallbackSeconds, t) })
  } else if (rule.cooldown === 'protection') {
    coolText = settings.backoff
      ? t('按失败保护休息 {time} 起', { time: duration(settings.backoffSeconds, t) })
      : t('不额外冷却')
  } else {
    coolText = t('按上游提示冷却（未给时间时用 {time}）', { time: duration(rule.fallbackSeconds, t) })
  }

  return t('当 {provider} 返回 {error} 时：{action}；{cooldown}。', {
    provider: providerName,
    error: errText,
    action: actionText,
    cooldown: coolText,
  })
}

export function errorPolicyValidation(settings: ErrorSettings, t: ErrorTranslate): string | null {
  const fields: [number, number, number, string][] = [
    [settings.resends, 0, 10, t('原账号重发')],
    [settings.switches, 0, 100, t('最多再换账号')],
    [settings.intervalSeconds, 0, 300, t('重发间隔')],
    [settings.waitBudgetSeconds, 0, 300, t('累计等待上限')],
    [settings.cooldownFloorSeconds, 1, 60, t('最短限流冷却')],
    [settings.backoffSeconds, 1, 3600, t('首次休息时间')],
    [settings.backoffCapSeconds, settings.backoffSeconds, 3600, t('连续失败最长休息')],
    [settings.sinkSeconds, 30, 3600, t('最长保留时间')],
    [settings.breakerFailures, 1, 20, t('连续失败阈值')],
    [settings.breakerSeconds, 10, 600, t('保护时长')],
    [settings.breakerSuccesses, 1, 10, t('恢复所需成功次数')],
  ]
  for (const [value, min, max, name] of fields) {
    if (!Number.isInteger(value) || value < min || value > max) {
      return t('{name}必须是 {min}–{max} 的整数', { name, min, max })
    }
  }
  for (const rule of [...settings.rules, ...settings.overrides]) {
    if (!rule.name.trim()) return t('请填写规则名称。')
    if (rule.fallbackCapSeconds < rule.fallbackSeconds) return t('冷却上限不能短于首次冷却时间。')
    if (rule.resends != null && (!Number.isInteger(rule.resends) || rule.resends < 0 || rule.resends > 10)) {
      return t('规则单独重发次数必须是 0–10 的整数')
    }
    if (rule.intervalSeconds != null && (!Number.isInteger(rule.intervalSeconds) || rule.intervalSeconds < 0 || rule.intervalSeconds > 300)) {
      return t('规则单独重发间隔必须是 0–300 的整数')
    }
  }
  return null
}
