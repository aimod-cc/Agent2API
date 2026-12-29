import { t } from '../i18n'
import type { AccountRecord, AccountSorting, BatchAccountsPayload, BatchAccountsResult } from './accounts-shared'

export type RouteOrderChange = { kind: 'provider' } | { kind: 'account'; provider: string }

export type RouteProviderScope = 'all' | 'selected'
export type RouteMemberAccountScope = 'all' | 'selected'
export type RouteAccountOrderMode = 'followGroup' | 'manual'
export type RoutePriority = 'sticky' | 'consumption'
export type RouteBusyPolicy = 'switch' | 'queue_primary'

export type RouteProfile = {
  providerScope?: RouteProviderScope
  providers: string[]
  disabledProviders: string[]
  accountOrder: Record<string, string[]>
  accountOrderMode?: Record<string, RouteAccountOrderMode>
  excludedAccounts: string[]
  strategy?: string
  sticky?: string
  priority?: string
  busyPolicy?: string
}
export type RouteMember = { id: string; provider: string; model: string; included: boolean; accountScope?: RouteMemberAccountScope; accounts: string[]; excludedAccounts?: string[]; accountOrderMode?: RouteAccountOrderMode }
export type RouteModelMatcher = { mode: 'exact' | 'prefix' | 'suffix' | 'contains'; pattern: string }
export type RouteGroup = { id: string; name: string; model: string; description: string; ownedBy?: string; matchers?: RouteModelMatcher[]; strategy: string; sticky: string; priority?: string; busyPolicy?: string; members: RouteMember[] }
export type RouteModelChoice = { provider: string; providerLabel: string; model: string; name: string; accountCount: number; enabled?: boolean; isAlias?: boolean; targetModel?: string; reasoning?: string; serviceTier?: string;
  capabilities: { supportsToolCall?: boolean | null; supportsImages?: boolean | null; supportsVideo?: boolean | null; supportsReasoning?: boolean | null; maxInputTokens?: number | null; maxOutputTokens?: number | null } }
export type RouteGroups = { groups: Array<{ group: RouteGroup; revision: string }>; newRevision: string; catalog: RouteModelChoice[] }
export type RoutePreviewInput = { model: string; group?: RouteGroup; profile?: RouteProfile; global?: boolean; needs?: { tools?: boolean; images?: boolean; video?: boolean }; failFirst?: boolean }
export type RoutePreview = Pick<RoutingWorkspace, 'model' | 'customized' | 'settings' | 'queue'> & { group?: RouteGroup | null; preview: boolean }

export type RouteEntry = {
  candidateId?: string
  memberId?: string | null
  model?: string | null
  memberModel?: string | null
  targetModel?: string | null
  id: string
  name: string
  provider: string
  providerLabel?: string
  state: string
  reason: string
  resetAt?: number | null
  priority?: number
}
export type RouteDecision = {
  strategy?: string
  sticky?: string
  priority?: string
  busyPolicy?: string
  primaryBusyQueued?: boolean
  stickyHit?: boolean
  picked?: string
  pickedCandidate?: string
  scope?: string
  stickyId?: string
  sessionId?: string
  sessionSource?: string
  configSnapshot?: { groupId?: string; groupName?: string; members?: Array<Omit<RouteMember, 'accounts'> & { accountCount: number }>; capturedAt: number; scope: string; strategy: string; sticky: string; priority?: string; busyPolicy?: string; providerScope?: RouteProviderScope; accountCount?: number; providerCount?: number }
  orderedTotal?: number
  blockedTotal?: number
  queuedTotal?: number
  blockedByReason?: Record<string, number>
  ordered?: RouteEntry[]
  blocked?: RouteEntry[]
  localQueueWaitMs?: number
  localQueueReason?: string
  localQueueOutcome?: string
  parallel?: {
    enabled?: boolean
    targetKey?: string
    concurrency?: number
    refillAttempts?: number
    spreadMode?: string
    triggerMode?: string
    attemptsStarted?: number
    failedCount?: number
    cancelledCount?: number
    winnerBatch?: string
    winnerAccount?: string
    winnerProvider?: string
  }
}
export type RouteSettings = {
  routingStrategy: string
  routingSticky: string
  routingPriority?: string
  routingBusyPolicy?: string
  routingFailoverBackoff: boolean
  routingSink: boolean
  routingBreakerEnabled: boolean
  routingBreakerThreshold: number
  routingBreakerTimeoutSeconds: number
  routingBreakerSuccessThreshold: number
  providerPrefixedModels?: boolean
}
export type RoutingWorkspace = {
  model: string | null
  customized: boolean
  globalCustomized: boolean
  globalAccountControl?: boolean
  legacyGlobalParticipation?: { revision: string; accounts: Array<{ id: string; name: string; provider: string; providerLabel: string }> } | null
  configuredModels: string[]
  models: string[]
  modelLastUsed?: Record<string, number>
  profile: RouteProfile
  inheritedProfile?: RouteProfile
  providers: Array<{ id: string; label: string; accountCount: number; custom: boolean; available: boolean }>
  accounts: AccountRecord[]
  sorting: AccountSorting
  queue: { strategy: string; sticky: string; priority?: string; busyPolicy?: string; pickedId: string; ordered: RouteEntry[]; blocked: RouteEntry[]; lastRequestModel?: string }
  settings: RouteSettings
  globalSettings?: RouteSettings
  revision?: string
  accountStates?: Record<string, { model: string; resetAt: number; limitedModels: number }>
  metrics: {
    available?: boolean
    running?: number
    todayRequests?: number
    todaySuccessRate?: number | null
    averageDurationMs?: number | null
    accountRunning?: Record<string, number>
    accountConnections?: Record<string, number>
  }
  gateway: { port: number; host: string }
  stickyCount: number
  snapshotRev?: string
  unchanged?: false
  updatedAt: number
}
export type RoutingWorkspaceUnchanged = {
  unchanged: true
  snapshotRev?: string
  updatedAt: number
}
export type RoutingWorkspaceResponse = RoutingWorkspace | RoutingWorkspaceUnchanged
export type RouteAttempt = {
  candidateId?: string
  memberId?: string
  provider?: string
  providerLabel?: string
  account?: string
  accountId?: string
  accountName?: string
  model?: string
  reasoning?: string
  reason?: string
  stickyHit?: boolean
  startedAt?: number | null
  responseAt?: number | null
  finishedAt?: number | null
  status?: number | null
  error?: string | null
  notice?: string | null
  bodyBytes?: number | null
  parallelBatch?: string
  parallelOutcome?: 'winner' | 'cancelled' | 'failed'
  errorPolicy?: import('../../../ui-shared/routing-errors-types').ErrorPolicyRecord
  retries?: Array<{ reason?: string; status?: number | null; delayMs?: number; error?: string | null }>
}
export type ReplayRow = {
  traceKey?: string
  id: string
  ts: number
  model: string
  clientModel?: string
  upstreamModel?: string
  provider?: string
  providerLabel?: string
  accountId?: string
  accountName?: string
  client?: string
  clientLabel?: string
  clientEvidence?: import('../../../ui-shared/client-identification').ClientEvidence
  status: number
  error?: string | null
  durationMs?: number
  attempts?: number
  attemptDetails?: RouteAttempt[]
  phase?: string
  phaseStartedAt?: number | null
  phaseElapsedMs?: number | null
  firstResponseMs?: number | null
  promptTokens?: number
  completionTokens?: number
  totalTokens?: number
  cacheReadTokens?: number
  clientReasoning?: string
  upstreamReasoning?: string
  apiKeyName?: string
  apiKeyId?: string
  apiKeySource?: string
  isTest?: boolean
  route?: RouteDecision | null
}
export type StickyEntry = {
  id: string
  keyPreview: string
  model: string
  source: string
  candidateId?: string
  memberId?: string | null
  accountId: string
  accountName: string
  provider: string
  providerLabel: string
  apiKeyId?: string | null
  apiKeyName?: string | null
  createdAt: number
  lastSeen: number
  expiresAt: number
  remainingMs: number
  hits: number
}
export type StickyCandidateState =
  | 'usable'
  | 'cooldown'
  | 'limiter-deprioritized'
  | 'limiter-blocked'
  | 'disabled'
  | 'no-credentials'
  | 'model-unavailable'
export type StickyCandidate = {
  candidateId: string
  accountId: string
  memberId?: string | null
  accountName: string
  provider: string
  providerLabel: string
  targetModel: string
  viaMapping: boolean
  current: boolean
  selectable: boolean
  state: StickyCandidateState
  reason: string
}
export type StickyCandidatesResponse = {
  id: string
  model: string
  currentCandidateId: string
  apiKeyId?: string | null
  apiKeyName?: string | null
  keyStatus: 'active' | 'default' | 'disabled' | 'missing'
  groupName?: string | null
  notice?: string | null
  candidates: StickyCandidate[]
}
export type StickyRebindResult = {
  success: boolean
  id: string
  model: string
  candidateId: string
  accountId: string
  accountName: string
  provider: string
  providerLabel: string
  targetModel: string
  viaMapping: boolean
}
export type RoutingBridge = {
  getRoutingGroups(): Promise<RouteGroups>
  saveRoutingGroup(payload: { id: string; group: RouteGroup | null; revision: string }): Promise<RouteGroups>
  previewRouting(payload: RoutePreviewInput): Promise<RoutePreview>
  getRoutingWorkspace(model?: string): Promise<RoutingWorkspace>
  getRoutingWorkspace(model: string | undefined, options: { rev?: string }): Promise<RoutingWorkspaceResponse>
  getRoutingFlow(query: import('./routing-flow-types').FlowQuery): Promise<import('./routing-flow-types').FlowSnapshot & import('./routing-flow-types').FlowDetails>
  saveRoutingProfile(payload: { model: string | null; profile: RouteProfile | null; orderChange?: RouteOrderChange; revision?: string } | { migrateGlobalAccounts: string }): Promise<RoutingWorkspace>
  batchAccounts(payload: BatchAccountsPayload): Promise<BatchAccountsResult | null | undefined>
  setRoutingConfig(patch: Partial<RouteSettings>): Promise<RouteSettings>
  getRoutingReplays(query: { model?: string; offset: number; limit: number; status?: string; includeCount?: 0 | 1 | boolean }): Promise<{ entries: ReplayRow[]; matched: number; available?: boolean }>
  getRoutingTrace(query: { model?: string; offset: number; limit: number; status?: string; search?: string; startDate?: string; endDate?: string }): Promise<{ entries: ReplayRow[]; matched: number; available?: boolean }>
  getRoutingTraceRequest(query: { id: string; ts?: number }): Promise<ReplayRow>
  getStatsRequestFilters(): Promise<{ models?: string[] }>
  getRoutingSticky(model?: string): Promise<{ entries: StickyEntry[]; now: number; sticky: string }>
  getRoutingStickyCandidates(id: string): Promise<StickyCandidatesResponse>
  rebindRoutingSticky(payload: { id: string; candidateId: string }): Promise<StickyRebindResult>
  clearRoutingSticky(payload: { id?: string; model?: string; all?: boolean }): Promise<{ cleared: number }>
  updateAccount(id: string, patch: Record<string, unknown>): Promise<unknown>
}
export type RoutingHost = {
  workbuddyDesktop?: RoutingBridge
  wbApp?: { currentPage?: string; showPage(page: string): void; refresh?(): Promise<void> }
  wbIcons?: { icon(name: string, size?: number): string }
  wbPortPanel?: { gatewayBase(): string; sync?(): Promise<unknown> }
  wbSettingsPanel?: { showCategory(category: string): void }
  wbProviders?: { labelOf(id: string): string }
  wbRequestDetail?: { open(id: string, row: unknown): void; close?(): void }
  wbShell?: { toast(message: string, kind?: string): void }
  wbUnits?: { formatTokens?(value: unknown): string }
}
export const host = () => window as unknown as RoutingHost
const workspaceInflight = new Map<string, Promise<RoutingWorkspaceResponse>>()
const wrappedBridges = new WeakMap<RoutingBridge, RoutingBridge>()
export function bridge(): RoutingBridge {
  const api = host().workbuddyDesktop
  if (!api?.getRoutingWorkspace) throw new Error(t('路由接口不可用，请确认网关与界面已更新'))
  const cached = wrappedBridges.get(api)
  if (cached) return cached
  const getRoutingWorkspace = ((model?: string, options?: { rev?: string }) => {
    const key = `${model ?? ''}\0${options?.rev ?? ''}`
    const existing = workspaceInflight.get(key)
    if (existing) return existing
    const pending = (options ? api.getRoutingWorkspace(model, options) : api.getRoutingWorkspace(model))
      .finally(() => {
        if (workspaceInflight.get(key) === pending) workspaceInflight.delete(key)
      })
    workspaceInflight.set(key, pending)
    return pending
  }) as RoutingBridge['getRoutingWorkspace']
  const wrapped: RoutingBridge = Object.create(api)
  wrapped.getRoutingWorkspace = getRoutingWorkspace
  wrappedBridges.set(api, wrapped)
  return wrapped
}
export const errorMessage = (error: unknown) => error instanceof Error ? error.message : String(error)
export function notify(message: string, kind = 'ok'): void { host().wbShell?.toast(message, kind) }
