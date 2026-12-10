export type UsageScheduleMode = 'global' | 'fixed'

export type UsageQuerySettings = {
  enabled: boolean
  interval: number
  retries: number
  timeoutSeconds?: number
  scheduleMode?: UsageScheduleMode
}

export const USAGE_QUERY_MIN_SECONDS = 30
export const USAGE_QUERY_MAX_SECONDS = 86_400
export const DEFAULT_USAGE_INTERVAL_SECONDS = 600
export const DEFAULT_USAGE_RETRIES = 3
export const USAGE_QUERY_MAX_RETRIES = 10
export const USAGE_QUERY_DEFAULT_TIMEOUT = 60
export const USAGE_QUERY_MAX_TIMEOUT = 180
export const DEFAULT_USAGE_SCHEDULE_MODE: UsageScheduleMode = 'global'

export function normalizeUsageScheduleMode(value: unknown): UsageScheduleMode {
  return value === 'fixed' ? 'fixed' : 'global'
}

export function usageQueryOf(account: { usageQuery?: Partial<UsageQuerySettings> } | null | undefined): UsageQuerySettings {
  const config = account?.usageQuery
  const enabled = config?.enabled === undefined ? true : config.enabled === true
  const interval = Number(config?.interval) || 0
  const valid = interval >= USAGE_QUERY_MIN_SECONDS && interval <= USAGE_QUERY_MAX_SECONDS
  const retries = config?.retries
  return {
    enabled,
    interval: enabled && !valid ? DEFAULT_USAGE_INTERVAL_SECONDS : interval,
    retries: typeof retries === 'number' && Number.isInteger(retries) && retries >= 0 && retries <= USAGE_QUERY_MAX_RETRIES
      ? retries : DEFAULT_USAGE_RETRIES,
    timeoutSeconds: typeof config?.timeoutSeconds === 'number' && Number.isInteger(config.timeoutSeconds)
      && config.timeoutSeconds >= 15 && config.timeoutSeconds <= USAGE_QUERY_MAX_TIMEOUT ? config.timeoutSeconds : USAGE_QUERY_DEFAULT_TIMEOUT,
    scheduleMode: normalizeUsageScheduleMode(config?.scheduleMode),
  }
}

export type DisabledAccountScheduleMode = 'throttle' | 'followAccount' | 'skip'

export type UsageScheduleSettings = {
  activeRecheckEnabled: boolean
  activeWindowMinutes: number
  activeRecheckSeconds: number
  activeSettleSeconds: number
  idleThrottleEnabled: boolean
  idleMinIntervalMinutes: number
  sharedEgressIdleMinMinutes: number
  disabledMode: DisabledAccountScheduleMode
  disabledMinIntervalMinutes: number
  sharedEgressStaggerEnabled: boolean
  sharedEgressStaggerSeconds: number
}

export const USAGE_SCHEDULE_LIMITS = {
  activeWindowMinutes: { min: 1, max: 1440 },
  activeRecheckSeconds: { min: 30, max: 3600 },
  activeSettleSeconds: { min: 0, max: 300 },
  idleMinIntervalMinutes: { min: 1, max: 1440 },
  sharedEgressIdleMinMinutes: { min: 1, max: 1440 },
  disabledMinIntervalMinutes: { min: 1, max: 1440 },
  sharedEgressStaggerSeconds: { min: 5, max: 600 },
} as const

export const DEFAULT_USAGE_SCHEDULE: UsageScheduleSettings = {
  activeRecheckEnabled: true,
  activeWindowMinutes: 10,
  activeRecheckSeconds: 60,
  activeSettleSeconds: 10,
  idleThrottleEnabled: true,
  idleMinIntervalMinutes: 10,
  sharedEgressIdleMinMinutes: 15,
  disabledMode: 'throttle',
  disabledMinIntervalMinutes: 20,
  sharedEgressStaggerEnabled: true,
  sharedEgressStaggerSeconds: 10,
}

export type UsageSchedulePresetId = 'balanced' | 'conservative' | 'fixed'
export type DetectedUsageSchedulePreset = UsageSchedulePresetId | 'custom'

/** 同出口多账号空闲最短间隔：按独享空闲间隔放宽 1.5 倍（上限 1440 分钟）。 */
export function deriveSharedEgressIdleMinutes(idleMinIntervalMinutes: number): number {
  return Math.min(
    USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.max,
    Math.max(idleMinIntervalMinutes, Math.ceil(idleMinIntervalMinutes * 1.5)),
  )
}

/** 切换调度预设时保留用户的「已禁用账号」策略与降频间隔。 */
export function applyUsageSchedulePreset(
  current: UsageScheduleSettings,
  preset: UsageSchedulePresetId,
): UsageScheduleSettings {
  if (preset === 'balanced') {
    return {
      ...current,
      activeRecheckEnabled: true,
      activeWindowMinutes: 10,
      activeRecheckSeconds: 60,
      activeSettleSeconds: 10,
      idleThrottleEnabled: true,
      idleMinIntervalMinutes: 10,
      sharedEgressIdleMinMinutes: 15,
      sharedEgressStaggerEnabled: true,
      sharedEgressStaggerSeconds: 10,
    }
  }
  if (preset === 'conservative') {
    return {
      ...current,
      activeRecheckEnabled: true,
      activeWindowMinutes: 10,
      activeRecheckSeconds: 120,
      activeSettleSeconds: 10,
      idleThrottleEnabled: true,
      idleMinIntervalMinutes: 20,
      sharedEgressIdleMinMinutes: 30,
      sharedEgressStaggerEnabled: true,
      sharedEgressStaggerSeconds: 20,
    }
  }
  return {
    ...current,
    activeRecheckEnabled: false,
    idleThrottleEnabled: false,
    sharedEgressStaggerEnabled: false,
  }
}

export function detectUsageSchedulePreset(settings: UsageScheduleSettings): DetectedUsageSchedulePreset {
  if (
    !settings.activeRecheckEnabled
    && !settings.idleThrottleEnabled
    && !settings.sharedEgressStaggerEnabled
  ) {
    return 'fixed'
  }
  if (
    settings.activeRecheckEnabled
    && settings.activeWindowMinutes === 10
    && settings.activeRecheckSeconds === 60
    && settings.idleThrottleEnabled
    && settings.idleMinIntervalMinutes === 10
    && settings.sharedEgressIdleMinMinutes === 15
    && settings.sharedEgressStaggerEnabled
    && settings.sharedEgressStaggerSeconds === 10
  ) {
    return 'balanced'
  }
  if (
    settings.activeRecheckEnabled
    && settings.activeWindowMinutes === 10
    && settings.activeRecheckSeconds === 120
    && settings.idleThrottleEnabled
    && settings.idleMinIntervalMinutes === 20
    && settings.sharedEgressIdleMinMinutes === 30
    && settings.sharedEgressStaggerEnabled
    && settings.sharedEgressStaggerSeconds === 20
  ) {
    return 'conservative'
  }
  return 'custom'
}

/**
 * 判断失败是否来自「旧版远端服务端未实现 /api/usage-schedule（HTTP 404）」。
 * 服务端 404 JSON 拆包后的文案形如 `Not found: GET /api/usage-schedule`（不含 404），
 * 与 Rust 侧 `remote::client_agents::looks_like_not_found` 口径保持一致。
 */
export function looksLikeUsageScheduleUnsupported(error: unknown): boolean {
  const raw = error instanceof Error ? error.message : String(error ?? '')
  const trimmed = raw.trim()
  if (!trimmed) return false
  const lower = trimmed.toLowerCase()
  return (
    trimmed.includes('404')
    || trimmed.includes('接口不存在')
    || trimmed.includes('不支持余额调度')
    || lower === 'not found'
    || lower.includes('not found:')
  )
}

function intOr(value: unknown, min: number, max: number, fallback: number): number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max
    ? value
    : fallback
}

export function normalizeUsageSchedule(raw: unknown): UsageScheduleSettings {
  const obj = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : {}
  const modeRaw = obj.disabledMode
  const disabledMode: DisabledAccountScheduleMode =
    modeRaw === 'followAccount' || modeRaw === 'skip' || modeRaw === 'throttle'
      ? modeRaw
      : DEFAULT_USAGE_SCHEDULE.disabledMode
  return {
    activeRecheckEnabled: typeof obj.activeRecheckEnabled === 'boolean'
      ? obj.activeRecheckEnabled : DEFAULT_USAGE_SCHEDULE.activeRecheckEnabled,
    activeWindowMinutes: intOr(
      obj.activeWindowMinutes,
      USAGE_SCHEDULE_LIMITS.activeWindowMinutes.min,
      USAGE_SCHEDULE_LIMITS.activeWindowMinutes.max,
      DEFAULT_USAGE_SCHEDULE.activeWindowMinutes,
    ),
    activeRecheckSeconds: intOr(
      obj.activeRecheckSeconds,
      USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.min,
      USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.max,
      DEFAULT_USAGE_SCHEDULE.activeRecheckSeconds,
    ),
    activeSettleSeconds: intOr(
      obj.activeSettleSeconds,
      USAGE_SCHEDULE_LIMITS.activeSettleSeconds.min,
      USAGE_SCHEDULE_LIMITS.activeSettleSeconds.max,
      DEFAULT_USAGE_SCHEDULE.activeSettleSeconds,
    ),
    idleThrottleEnabled: typeof obj.idleThrottleEnabled === 'boolean'
      ? obj.idleThrottleEnabled : DEFAULT_USAGE_SCHEDULE.idleThrottleEnabled,
    idleMinIntervalMinutes: intOr(
      obj.idleMinIntervalMinutes,
      USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.min,
      USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.max,
      DEFAULT_USAGE_SCHEDULE.idleMinIntervalMinutes,
    ),
    sharedEgressIdleMinMinutes: intOr(
      obj.sharedEgressIdleMinMinutes,
      USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.min,
      USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.max,
      DEFAULT_USAGE_SCHEDULE.sharedEgressIdleMinMinutes,
    ),
    disabledMode,
    disabledMinIntervalMinutes: intOr(
      obj.disabledMinIntervalMinutes,
      USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.min,
      USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.max,
      DEFAULT_USAGE_SCHEDULE.disabledMinIntervalMinutes,
    ),
    sharedEgressStaggerEnabled: typeof obj.sharedEgressStaggerEnabled === 'boolean'
      ? obj.sharedEgressStaggerEnabled : DEFAULT_USAGE_SCHEDULE.sharedEgressStaggerEnabled,
    sharedEgressStaggerSeconds: intOr(
      obj.sharedEgressStaggerSeconds,
      USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.min,
      USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.max,
      DEFAULT_USAGE_SCHEDULE.sharedEgressStaggerSeconds,
    ),
  }
}

export function usageScheduleEquals(a: UsageScheduleSettings, b: UsageScheduleSettings): boolean {
  return a.activeRecheckEnabled === b.activeRecheckEnabled
    && a.activeWindowMinutes === b.activeWindowMinutes
    && a.activeRecheckSeconds === b.activeRecheckSeconds
    && a.activeSettleSeconds === b.activeSettleSeconds
    && a.idleThrottleEnabled === b.idleThrottleEnabled
    && a.idleMinIntervalMinutes === b.idleMinIntervalMinutes
    && a.sharedEgressIdleMinMinutes === b.sharedEgressIdleMinMinutes
    && a.disabledMode === b.disabledMode
    && a.disabledMinIntervalMinutes === b.disabledMinIntervalMinutes
    && a.sharedEgressStaggerEnabled === b.sharedEgressStaggerEnabled
    && a.sharedEgressStaggerSeconds === b.sharedEgressStaggerSeconds
}

type Translate = (key: string, params?: Record<string, string | number>) => string

export function validateUsageSchedule(
  draft: UsageScheduleSettings,
  t: Translate,
): string | null {
  const check = (value: number, min: number, max: number, label: string, unit: string): string | null => {
    if (!Number.isInteger(value) || value < min || value > max) {
      return t('{label}必须是 {min}~{max} {unit}的整数', { label, min, max, unit })
    }
    return null
  }
  return (
    check(draft.activeWindowMinutes, USAGE_SCHEDULE_LIMITS.activeWindowMinutes.min, USAGE_SCHEDULE_LIMITS.activeWindowMinutes.max, t('活跃时间窗口'), t('分钟'))
    || check(draft.activeRecheckSeconds, USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.min, USAGE_SCHEDULE_LIMITS.activeRecheckSeconds.max, t('调用后补查间隔'), t('秒'))
    || check(draft.activeSettleSeconds, USAGE_SCHEDULE_LIMITS.activeSettleSeconds.min, USAGE_SCHEDULE_LIMITS.activeSettleSeconds.max, t('调用落账缓冲'), t('秒'))
    || check(draft.idleMinIntervalMinutes, USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.min, USAGE_SCHEDULE_LIMITS.idleMinIntervalMinutes.max, t('空闲最短间隔'), t('分钟'))
    || check(draft.sharedEgressIdleMinMinutes, USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.min, USAGE_SCHEDULE_LIMITS.sharedEgressIdleMinMinutes.max, t('同出口空闲最短间隔'), t('分钟'))
    || check(draft.disabledMinIntervalMinutes, USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.min, USAGE_SCHEDULE_LIMITS.disabledMinIntervalMinutes.max, t('已禁用账号最短间隔'), t('分钟'))
    || check(draft.sharedEgressStaggerSeconds, USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.min, USAGE_SCHEDULE_LIMITS.sharedEgressStaggerSeconds.max, t('同出口错峰间隔'), t('秒'))
  )
}
