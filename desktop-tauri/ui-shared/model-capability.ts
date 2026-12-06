export const CAPABILITY_KEYS = [
  'maxInputTokens',
  'maxOutputTokens',
  'supportsToolCall',
  'supportsImages',
  'supportsVideo',
  'supportsReasoning',
] as const

export const REASONING_LEVELS_KEY = 'reasoningLevels' as const

export type CapabilityKey = (typeof CAPABILITY_KEYS)[number]
export type CapabilityOverrideKey = CapabilityKey | typeof REASONING_LEVELS_KEY
export type Capabilities = Partial<Record<CapabilityKey, number | boolean | null>>
export type CapabilityPatchValue = number | boolean | string[] | null
export type CapabilitySource = 'upstream' | 'modelsdev' | 'user' | 'gateway'

export const TOKEN_KEYS: readonly CapabilityKey[] = ['maxInputTokens', 'maxOutputTokens']
export const BOOLEAN_KEYS: readonly CapabilityKey[] = [
  'supportsToolCall', 'supportsImages', 'supportsVideo', 'supportsReasoning',
]
export const STANDARD_REASONING_LEVELS = [
  'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max',
] as const

// 与后端 core::capability 保持一致。
export const MAX_TOKEN_VALUE = 100_000_000
export const MAX_REASONING_LEVELS = 16
export const MAX_REASONING_LEVEL_CHARS = 32

export function isTokenKey(key: CapabilityKey): boolean {
  return TOKEN_KEYS.includes(key)
}

export function normalizeReasoningLevel(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const text = raw.trim()
  if (!text || text.length > MAX_REASONING_LEVEL_CHARS) return null
  if (/[\s\u0000-\u001f\u007f]/.test(text)) return null
  return text
}

export function normalizeReasoningLevels(raw: unknown): string[] | null {
  if (!Array.isArray(raw)) return null
  const result: string[] = []
  for (const item of raw) {
    const level = normalizeReasoningLevel(item)
    if (!level) return null
    if (!result.some(existing => existing.toLowerCase() === level.toLowerCase())) {
      result.push(level)
    }
    if (result.length > MAX_REASONING_LEVELS) return null
  }
  return result
}

export function normalizeCapability(key: CapabilityKey, value: unknown): number | boolean | null {
  if (isTokenKey(key)) {
    const number = typeof value === 'number' ? value : Number(value)
    if (!Number.isFinite(number) || number < 1 || number > MAX_TOKEN_VALUE) return null
    return Math.trunc(number)
  }
  return typeof value === 'boolean' ? value : null
}

export function normalizeCapabilities(raw: unknown): Capabilities {
  const result: Capabilities = {}
  if (!raw || typeof raw !== 'object') return result
  const source = raw as Record<string, unknown>
  for (const key of CAPABILITY_KEYS) {
    const value = normalizeCapability(key, source[key])
    if (value !== null) result[key] = value
  }
  return result
}

export function normalizeOverrides(raw: unknown): CapabilityKey[] {
  if (!Array.isArray(raw)) return []
  return CAPABILITY_KEYS.filter(key => raw.some(item => item === key))
}

export function hasReasoningLevelsOverride(raw: unknown): boolean {
  return Array.isArray(raw) && raw.some(item => item === REASONING_LEVELS_KEY)
}

export function capSourceOf(
  model: { capSources?: unknown } | null | undefined,
  key: CapabilityKey,
): CapabilitySource | '' {
  const raw = (model?.capSources as Record<string, unknown> | undefined)?.[key]
  return raw === 'upstream' || raw === 'modelsdev' || raw === 'user' || raw === 'gateway' ? raw : ''
}
