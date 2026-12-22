import { shared } from '../settings-model'

export type SettingsBootstrapPayload = {
  retention?: unknown
  timeouts?: unknown
  streamKeepalive?: unknown
  queue?: unknown
  imageCompress?: unknown
  debug?: unknown
  sanitize?: unknown
  privacy?: unknown
  developerRoleCompat?: unknown
  reasoningCollapse?: unknown
  cors?: unknown
  quotaApi?: unknown
  storage?: unknown
  panelAccount?: unknown
  modelsMetadata?: unknown
  modelPricing?: unknown
  backupProgress?: unknown
  config?: unknown
  webToolEmulation?: unknown
  captcha?: unknown
  oauthSettings?: unknown
  notifications?: unknown
  cloudSync?: unknown
  clientIdentification?: unknown
  usageSchedule?: unknown
  promptRules?: unknown
}

const BOOTSTRAP_TTL_MS = 5_000

let inflight: Promise<SettingsBootstrapPayload | null> | null = null
let cachedPayload: SettingsBootstrapPayload | null = null
let cachedAt = 0
const consumedKeys = new Set<keyof SettingsBootstrapPayload>()

export function beginSettingsBootstrap(): Promise<SettingsBootstrapPayload | null> {
  if (inflight) return inflight
  const getter = (shared().workbuddyDesktop as { getSettingsBootstrap?: () => Promise<unknown> } | undefined)?.getSettingsBootstrap
  if (typeof getter !== 'function') {
    cachedPayload = null
    cachedAt = 0
    consumedKeys.clear()
    return Promise.resolve(null)
  }
  consumedKeys.clear()
  inflight = Promise.resolve(getter())
    .then(data => {
      if (!data || typeof data !== 'object' || Array.isArray(data)) return null
      const payload = data as SettingsBootstrapPayload
      cachedPayload = payload
      cachedAt = Date.now()
      return payload
    })
    .catch(() => {
      cachedPayload = null
      cachedAt = 0
      return null
    })
    .finally(() => {
      inflight = null
    })
  return inflight
}

export async function consumeBootstrapSection<T>(
  key: keyof SettingsBootstrapPayload,
  fallback: () => Promise<T> | undefined,
): Promise<T> {
  if (inflight) {
    await inflight.catch(() => null)
  }
  if (
    cachedPayload
    && Date.now() - cachedAt <= BOOTSTRAP_TTL_MS
    && !consumedKeys.has(key)
  ) {
    const value = cachedPayload[key]
    if (value !== undefined && value !== null) {
      consumedKeys.add(key)
      return value as T
    }
  }
  const result = fallback()
  return result === undefined ? (undefined as T) : result
}

export function markBootstrapSectionConsumed(key: keyof SettingsBootstrapPayload): void {
  consumedKeys.add(key)
}
