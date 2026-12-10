import { apiCall } from './client'
import type { ErrorPolicyView, ErrorSettings } from '../../../ui-shared/routing-errors-types'
import type { ParallelPolicyView, ParallelSettings } from '../../../ui-shared/routing-parallel-types'

export type {
  CooldownMode,
  CooldownScope,
  ErrorAction,
  ErrorKind,
  ErrorPolicyView,
  ErrorRule,
  ErrorRuleScene,
  ErrorSettings,
  PluginErrorRule,
  ProviderRuleEntry,
  RateLimitMatchMode,
} from '../../../ui-shared/routing-errors-types'

export {
  actionLabels,
  autoRuleName,
  cooldownSummary,
  describeRulePlain,
  errorPolicyValidation,
  kindLabels,
  matchesPluginRuleOverride,
  mergeProviderRules,
  providerRuleSummary,
  rateMatchModeOf,
  ruleLabel,
  rulePresets,
  ruleSceneOf,
  sceneOptions,
  scopeLabels,
  toErrorRule,
  upsertErrorOverride,
} from '../../../ui-shared/routing-errors-types'

export type {
  ParallelCandidate,
  ParallelOverride,
  ParallelPolicyView,
  ParallelSettings,
  ParallelSpreadMode,
  ParallelTarget,
  ParallelTriggerMode,
} from '../../../ui-shared/routing-parallel-types'

export {
  effectiveParallelFor,
  findTargetOverride,
  isTargetEnabled,
  parallelPolicyValidation,
  withTargetOverride,
} from '../../../ui-shared/routing-parallel-types'

export type StickyEntry = {
  id: string
  model: string
  accountId: string
  accountName: string
  provider: string
  providerLabel: string
  source: string
  keyPreview: string
  hits: number
  lastSeen: number
  expiresAt: number
}

export type StickyPayload = {
  entries: StickyEntry[]
  now: number
  sticky: string
}

export function fetchRoutingSticky(model?: string, signal?: AbortSignal): Promise<StickyPayload> {
  const query = model?.trim() ? `?model=${encodeURIComponent(model.trim())}` : ''
  return apiCall<StickyPayload>(`/api/routing/sticky${query}`, { signal })
}

export function clearRoutingSticky(body: {
  id?: string
  model?: string
  all?: boolean
}): Promise<{ cleared: number; success: boolean }> {
  return apiCall('/api/routing/sticky/clear', { method: 'POST', body })
}

export function fetchRoutingErrors(signal?: AbortSignal): Promise<ErrorPolicyView> {
  return apiCall<ErrorPolicyView>('/api/routing/errors', { signal })
}

export function saveRoutingErrors(settings: ErrorSettings, revision: string): Promise<ErrorPolicyView> {
  return apiCall<ErrorPolicyView>('/api/routing/errors', {
    method: 'PUT',
    body: { settings, revision },
  })
}

export function fetchRoutingParallel(signal?: AbortSignal): Promise<ParallelPolicyView> {
  return apiCall<ParallelPolicyView>('/api/routing/parallel', { signal })
}

export function saveRoutingParallel(settings: ParallelSettings, revision: string): Promise<ParallelPolicyView> {
  return apiCall<ParallelPolicyView>('/api/routing/parallel', {
    method: 'PUT',
    body: { settings, revision },
  })
}
