import type { UpdateSettingsMode } from './updates'
import type { PluginLoadStatus, PluginStartupSnapshot } from './plugin-startup'

export type PackProvider = {
  id: string
  label: string
  enabled: boolean
  loaded: boolean
  overriddenBy?: string | null
}

export type PackInstallSource =
  | { kind: 'official' }
  | { kind: 'community_wasm'; repository: string }
  | { kind: 'custom_source'; source_id: string; source_name: string; catalog_url: string }
  | { kind: 'github_repo'; repository: string }
  | { kind: 'local' }

export type PluginFundingLink = {
  url: string
  label: string
  platform?: string
}

export type PackSummary = {
  id: string
  name: string
  description?: string | null
  version: string
  supportState?: 'supported' | 'legacy_unsupported'
  requiredVersion?: string | null
  updateRequired?: boolean
  upgradeAppRequired?: boolean
  compatibilityError?: string | null
  unavailableReason?: string | null
  enabled: boolean
  signed: boolean
  installedAt: number
  entryPresent: boolean
  protocol: number
  homepage?: string | null
  funding?: PluginFundingLink[]
  icon?: string | null
  source?: PackInstallSource
  wasmOrigins?: string[]
  wasmRequires?: string[]
  providers: PackProvider[]
  host?: HostState
  startup?: PluginLoadStatus | null
  providerCategory?: 'agent' | 'web'
}

export type HostState = {
  running: boolean
  ready?: boolean
  providers: string[]
  crashes: number
  disabled: boolean
  lastError?: string | null
} | null

export type ReleasePlatform = {
  target: string
  size: number
  url: string
  current: boolean
}

export type StorePlugin = {
  id: string
  name: string
  description: string
  version: string | null
  page: string | null
  notes?: string | null
  publishedAt?: string | null
  prerelease?: boolean
  error?: boolean
  reason?: string | null
  platforms: ReleasePlatform[]
  homepage?: string | null
  funding?: PluginFundingLink[]
  fundingHidden?: boolean
  icon?: string | null
  downloads?: number | null
  stars?: number | null
  repository?: string | null
  origins?: string[]
  requires?: string[]
  abi?: number | null
  minAppVersion?: string | null
  hostCompatible?: boolean
  upgradeAppRequired?: boolean
  missingCapabilities?: string[]
  compatibilityReason?: string | null
  latestIncompatibleVersion?: string | null
  verified?: boolean
  sourceKind?: 'official' | 'community_wasm' | 'custom_source'
  sourceId?: string | null
  sourceName?: string | null
  category?: 'agent' | 'web' | 'scheduled_task' | 'local_collector' | string
  providers?: Array<{ id: string; label?: string }>
  requireSigned?: boolean
}

export type CommunityWasmCatalogState = {
  available: boolean
  enabled: boolean
  checked: boolean
  checking: boolean
  checkedAt?: number
  lastAttemptAt?: number
  retryAt?: number
  error: boolean
  reason?: string | null
  plugins: StorePlugin[]
}

export type CustomPluginSourceState = {
  id: string
  name: string
  url: string
  enabled: boolean
  createdAt: number
  checked: boolean
  checking: boolean
  checkedAt?: number
  error: boolean
  reason?: string | null
  plugins: StorePlugin[]
}

export type ThirdPartyAllowedRoot = {
  base: string
  env?: string
  fallbackRel?: string
  rel?: string
  kind: string
  label: string
  wsl?: boolean
  auxiliary?: boolean
}

export type ThirdPartyPrepareResult = {
  token: string
  source: PackInstallSource
  sourceLabel: string
  pack: {
    kind?: 'provider' | 'local_collector' | 'scheduled_task'
    id: string
    collectorId?: string
    name: string
    version: string
    description: string
    signed: boolean
    sha256: string
    previousVersion?: string | null
    providers: Array<{ id: string; label?: string }>
    origins: string[]
    requires: string[]
    verified: boolean
    addedOrigins: string[]
    addedRequires: string[]
    allowedRoots?: ThirdPartyAllowedRoot[]
    allowedRootLabels?: string[]
    addedRoots?: string[]
    offlineOnly?: boolean
    domains?: string[]
    declaresNotify?: boolean
    fieldsCount?: number
    actionsCount?: number
    statusFieldsCount?: number
    addedDomains?: string[]
    notifyAdded?: boolean
    permissionsExpanded: boolean
    repository?: string | null
    homepage?: string | null
    releaseNotes?: string | null
    releasePage?: string | null
    publishedAt?: string | null
    prerelease?: boolean
  }
}

export type ThirdPartyConfirmResult =
  | { kind?: 'provider'; operation: PluginOperation }
  | { kind: 'local_collector'; collectorPack: Record<string, unknown> }
  | { kind: 'task_script'; taskPlugin: Record<string, unknown> }

export type ReleaseState = {
  available: boolean
  current: string
  plugins: StorePlugin[]
  reason: string | null
  error: boolean
  stale?: boolean
  checked?: boolean
  checking?: boolean
  checkedAt?: number
  lastAttemptAt?: number
  retryAt?: number
}

export type PluginUpdate = {
  id: string
  available: boolean
  checked: boolean
  checkedAt?: number
  current: string
  required?: boolean
  requiredVersion?: string | null
  repairing?: boolean
  retryAt?: number
  latest: string | null
  notes?: string | null
  page?: string | null
  publishedAt?: string | null
  prerelease?: boolean
  asset: ReleasePlatform | null
  reason: string | null
  error: boolean
  catalogError?: boolean
  hostCompatible?: boolean
  upgradeAppRequired?: boolean
  missingCapabilities?: string[]
  minAppVersion?: string | null
  compatibilityReason?: string | null
  latestIncompatibleVersion?: string | null
  sourceKind?: 'official' | 'community_wasm' | 'custom_source'
  sourceId?: string | null
  repository?: string | null
}

export type PluginOperation = {
  id: string
  operationId?: string
  action: string
  stage: 'downloading' | 'verifying' | 'waiting' | 'installing' | 'loading' | 'restoring' | 'done' | 'failed'
  active: boolean
  done: boolean
  received: number
  total: number
  percent: number | null
  version: string
  required?: boolean
  requiredVersion?: string | null
  error?: string | null
  hostError?: string | null
  switchTimeout?: { runningVersion: string | null } | null
  updatedAt: number
  result?: Pick<PluginMutation, 'pack' | 'installNotice' | 'hostError'> | null
}

export type PluginSettings = {
  channelMode: UpdateSettingsMode
  checkMode: UpdateSettingsMode
  autoCheck: boolean
  interval: number
  stable: boolean
  beta: boolean
  autoUpdate: boolean
  saved?: boolean
}

export type ScriptProviderOption = {
  key: string
  label: string
  description: string
  default: boolean
  confirm: string
  labels?: Record<string, string>
  descriptions?: Record<string, string>
  confirms?: Record<string, string>
}

export type ScriptCatalogInfo = {
  publisher?: import('./plugins-filters').ScriptPublisher | 'recommended'
  magpieOfficial?: boolean
  magpieRecommended?: boolean
  summary?: Record<string, string> | null
  repository?: string | null
  repositoryUrl?: string | null
  stars?: number | null
  starsAt?: number
  downloads?: number | null
}

export type ScriptIdentityRecord = {
  name?: string | null
  source?: string | null
  selector?: string | null
  repository?: string | null
  aliases: Record<string, string>
}

export type ScriptPackage = ScriptCatalogInfo & {
  id: string
  name: string
  settingsSchema?: { optionsExample?: Record<string, unknown>; providerOptions?: Record<string, ScriptProviderOption[]> }
  displayName?: string
  version: string
  icon?: string | null
  source?: { kind: 'github'; repository: string; ref: string; commit: string; sha256: string }
    | { kind: 'magpie'; file: string; integrity: string }
    | { kind: 'local'; path: string }
    | { kind: 'uploaded'; filename: string; sha256: string }
    | null
  enabled: boolean
  installedAt: number
  error?: string | null
  running: boolean
  startup?: PluginLoadStatus | null
  providers: PackProvider[]
  providerAliases?: Record<string, string>
}

export type ScriptOperation = {
  operationId?: string
  startedAt?: number
  active: boolean
  action?: string
  target?: {
    id?: string | null
    name?: string | null
    source?: string | null
    version?: string | null
    enabled?: boolean | null
    provider?: string | null
  }
  stage?: string
  message?: string
  received?: number
  error?: string | null
  updatedAt?: number
}

export type ScriptRecommendation = ScriptCatalogInfo & {
  name: string
  version: string
  installable?: boolean
  unavailableReason?: string | null
  kind?: string
  providerVerified?: boolean
  icon?: string | null
  label: string
  providers: string[]
  source?: string
  selector?: string
}

/** 一个已安装脚本插件的「有没有新版本」（后台每 6 小时算一次，见后端的 updates 模块）。 */
export type ScriptUpdate = {
  id: string
  /** 上游的最新版本；GitHub 来源的是提交短号 */
  latest: string
  available: boolean
  /** 查不到时的原因；`available` 为假时才有意义（保守：查不到就不标记可更新） */
  error?: string | null
}

export type ScriptUpdatesState = {
  /** 上次检查的时刻（毫秒）；0 = 还没查过 */
  checkedAt: number
  updates: ScriptUpdate[]
}

export type ScriptBunMode = 'managed' | 'system' | 'custom'
export type ScriptBunEffectiveSource = 'env' | ScriptBunMode

export type ScriptRuntimeState = {
  version: string
  detectedVersion?: string
  minVersion?: string
  managedVersion?: string
  mode?: ScriptBunMode
  customPath?: string
  effectiveSource?: ScriptBunEffectiveSource
  envVar?: string
  envPath?: string
  detectedSystemPath?: string
  installed: boolean
  managedInstalled?: boolean
  managedPath?: string
  path?: string
  downloaded?: boolean
  activePath?: string
  activeRunning?: boolean
  error?: string | null
}

export type ScriptPluginsState = {
  runtime: ScriptRuntimeState
  packages: ScriptPackage[]
  operation: ScriptOperation
  identities?: Record<string, ScriptIdentityRecord>
  error?: string | null
  hostError?: string | null
  recommended?: ScriptRecommendation | null
  recommendations?: ScriptRecommendation[]
  catalog?: {
    refreshing: boolean
    completed: number
    total: number
    marketCheckedAt: number
    githubCheckedAt: number
    marketError?: string | null
    githubError?: string | null
    catalogWarning?: string | null
    marketRetryAt?: number
    githubRetryAt?: number
    githubMissing?: number
    topic: string
  }
  updates?: ScriptUpdatesState
}

export type ProviderStoreCounts = {
  total: number
  agent2apiTotal: number
  agent2apiOfficial: number
  agent2apiCommunity: number
  magpieTotal: number
  magpieOfficial: number
  magpieRecommended?: number
  magpieCommunity: number
  customTotal: number
}

export type PluginsStorePayload = {
  scope?: 'store'
  revision?: string
  catalog?: ReleaseState
  communityWasmCatalog?: CommunityWasmCatalogState
  customSources?: CustomPluginSourceState[]
  scripts?: {
    recommended?: ScriptRecommendation | null
    recommendations?: ScriptRecommendation[]
    catalog?: ScriptPluginsState['catalog']
  }
}

export type PluginsPayload = {
  scope?: 'installed' | 'store' | 'badge'
  revision?: string
  capacity?: import('./runtime-capacity').CapacitySnapshot
  supportsPackPreview?: boolean
  maxPackBytes?: number
  maxScriptPackBytes?: number
  accountCounts?: Record<string, number>
  hiddenAccounts?: HiddenAccountsSummary
  startup?: PluginStartupSnapshot
  scripts?: ScriptPluginsState
  packs: PackSummary[]
  host: HostState
  adminPanels?: string[]
  accountFeatures?: Record<string, unknown>
  target: string
  protocol: number
  pluginsDir: string
  catalog: ReleaseState
  communityWasmCatalog?: CommunityWasmCatalogState
  customSources?: CustomPluginSourceState[]
  providerStoreCounts?: ProviderStoreCounts
  unpublishedStoreCount?: number
  updates: PluginUpdate[]
  taskUpdateCount?: number
  collectorUpdateCount?: number
  operations: PluginOperation[]
}

export type PluginMutation = Pick<PluginsPayload, 'packs' | 'host' | 'adminPanels' | 'accountFeatures'> & {
  pack?: PackSummary
  installNotice?: string | null
  hostError?: string | null
}

export type HiddenAccountReason = 'not_installed' | 'pack_disabled' | 'provider_disabled' | 'not_loaded' | 'loading' | 'load_failed' | 'load_timeout' | 'legacy_unsupported' | 'replaced_by_template'

export type HiddenAccountProvider = {
  id: string
  label: string
  count: number
  reason: HiddenAccountReason
  packId?: string | null
  startup?: PluginLoadStatus | null
  templateKey?: string | null
}

export type HiddenAccountsSummary = {
  total: number
  byProvider: Record<string, number>
  providers: HiddenAccountProvider[]
}

export type PluginOperationNotice = {
  message: string
  kind: 'ok' | 'err' | 'warn'
}

export function samePackOperation(initial: PluginOperation, current: PluginOperation): boolean {
  return current.id === initial.id && (initial.operationId ? current.operationId === initial.operationId
    : current.action === initial.action && current.version === initial.version && current.updatedAt >= initial.updatedAt)
}

// 旧网关的历史记录只有原文，不用普通的网络超时推断插件已安全保留。
function switchTimedOut(operation: PluginOperation): boolean {
  return Boolean(operation.switchTimeout) || operation.error === '插件仍有在途请求、登录或后台任务，等待切换超时；未替换原插件，请稍后重试'
}

export function pluginInstallFailure(operation: PluginOperation, t: PluginTranslate, historical = false): string {
  if (switchTimedOut(operation)) {
    const version = operation.switchTimeout?.runningVersion
    if (!historical && version) return t('本次未替换插件，现有 v{version} 仍在运行。请在插件空闲时重试。', { version })
    return t('等待插件空闲超时，本次未替换插件。')
  }
  const reason = operation.error || operation.hostError
  return reason ? t(reason) : t('插件安装未完成')
}

type PluginTranslate = (key: string, params?: Record<string, string | number>) => string

/** 格式化脚本插件 Bun 运行时徽标：区分托管下载、环境变量、系统本机与自定义路径。 */
export function formatBunRuntimeBadge(runtime: ScriptRuntimeState, t: PluginTranslate): string {
  const source = runtime.effectiveSource || 'managed'
  const detected = runtime.detectedVersion?.trim()
  if (source === 'env') {
    return detected ? `Bun ${detected} · ${t('环境变量')}` : `Bun · ${t('环境变量')}`
  }
  if (source === 'system') {
    if (!runtime.installed) return `Bun · ${t('系统未检测到')}`
    return detected ? `Bun ${detected} · ${t('系统已安装')}` : `Bun · ${t('系统已安装')}`
  }
  if (source === 'custom') {
    if (!runtime.installed) return `Bun · ${t('路径无效')}`
    return detected ? `Bun ${detected} · ${t('自定义路径')}` : `Bun · ${t('自定义路径')}`
  }
  return `Bun ${runtime.version} · ${runtime.installed ? t('已下载') : t('按需下载')}`
}

/** 解析插件包的界面展示名（优先用本地化译文，无名时回落包 id）。 */
export function pluginPackName(id: string, name: string | null | undefined, t: PluginTranslate): string {
  if (id === 'agent2api-providers') return t('提供商增强')
  if (id === 'agent2api-web-providers') return t('网页提供商')
  const trimmed = name?.trim()
  return trimmed ? t(trimmed) : id
}

/** 为本次主动安装的结果构造提示；持久化记录只在版本详情里展示。 */
export function pluginOperationNotice(
  payload: Pick<PluginsPayload, 'packs' | 'catalog'>,
  operation: PluginOperation,
  t: PluginTranslate,
): PluginOperationNotice | null {
  if (operation.active) return null
  if (operation.error || operation.hostError || operation.stage === 'failed') {
    return { message: pluginInstallFailure(operation, t), kind: switchTimedOut(operation) ? 'warn' : 'err' }
  }
  if (operation.result?.installNotice) return { message: t(operation.result.installNotice), kind: 'ok' }
  if (!operation.done) return null
  const storeName = payload.catalog?.plugins?.find(item => item.id === operation.id)?.name
  const pack = payload.packs?.find(item => item.id === operation.id)
  const resultPack = operation.result?.pack
  // 跳过仅回落为包 id 的占位名，优先使用目录或清单里的可读名称。
  const preferred = [storeName, pack?.name, resultPack?.name].find(value => {
    const trimmed = value?.trim()
    return Boolean(trimmed && trimmed !== operation.id)
  })
  const name = pluginPackName(operation.id, preferred ?? storeName ?? pack?.name ?? resultPack?.name, t)
  const version = operation.version || resultPack?.version || pack?.version || ''
  return {
    message: version
      ? t('插件包「{name}」已安装到 v{version}', { name, version })
      : t('插件包「{name}」已安装', { name }),
    kind: 'ok',
  }
}

export type ExportedPluginZip = {
  filename: string
  zipBase64: string
  size?: number
}

/** 将后端返回的 base64 ZIP 内容保存落盘：桌面端优先走系统保存对话框，网页端挂 DOM 并在延迟后释放 Blob URL。返回 false 表示用户取消。 */
export async function downloadZipBase64(filename: string, zipBase64: string): Promise<boolean> {
  const bridge = (window as unknown as {
    workbuddyDesktop?: {
      saveBase64File?: (name: string, contentBase64: string) => Promise<{ saved?: boolean; canceled?: boolean } | null | undefined>
    }
  }).workbuddyDesktop
  if (typeof bridge?.saveBase64File === 'function') {
    const result = await bridge.saveBase64File(filename, zipBase64)
    return result?.canceled !== true
  }
  const binary = atob(zipBase64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  const blob = new Blob([bytes], { type: 'application/zip' })
  const url = URL.createObjectURL(blob)
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.download = filename
  anchor.style.display = 'none'
  document.body.appendChild(anchor)
  anchor.click()
  anchor.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 10_000)
  return true
}
