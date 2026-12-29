import {
  pluginInstallFailure,
  pluginPackName,
  samePackOperation,
  type PackInstallSource,
  type PackSummary,
  type PluginOperation,
  type PluginSettings,
  type PluginUpdate,
  type PluginsPayload,
  type ScriptOperation,
  type ScriptPackage,
  type ThirdPartyConfirmResult,
  type ThirdPartyPrepareResult,
} from '../../../ui-shared/plugins'
import type { TaskPluginsPayload } from '../../../ui-shared/task-plugins-types'
import { summarizeNetworkError } from '../../../ui-shared/updates'
import { apiCall, resolveUrl } from './client'

export type { PluginSettings, ThirdPartyPrepareResult }
export { summarizeNetworkError }

type Translator = (key: string, params?: Record<string, string | number>) => string

export type MobilePluginCategory = 'provider' | 'script' | 'task' | 'collector'

export type MobileThirdPartyTarget =
  | { sourceKind: 'community_wasm'; id: string; category?: 'agent' | 'web' | 'local_collector' | 'scheduled_task' }
  | { sourceKind: 'custom_source'; id: string; sourceId: string; category?: 'agent' | 'web' | 'local_collector' | 'scheduled_task' }

export type MobileUpdatablePlugin = {
  key: string
  kind: MobilePluginCategory
  id: string
  name: string
  icon: string | null
  currentVersion: string
  latestVersion: string
  latestIsCommit: boolean
  sourceLabel: string
  size?: number | null
  notes?: string | null
  pageUrl?: string | null
  upgradeAppRequired: boolean
  compatibilityReason?: string | null
  thirdPartyTarget?: MobileThirdPartyTarget | null
  scriptPackage?: ScriptPackage | null
  active: boolean
}

export type PluginUpdatesSnapshot = {
  items: MobileUpdatablePlugin[]
  actionableCount: number
  blockedCount: number
  installedCount: number
  target: string
  checkedAt: number
  catalogError?: string | null
  activePackOps: PluginOperation[]
  activeScriptOp: ScriptOperation | null
}

type CollectorListPayload = {
  packs?: Array<{
    packId: string
    name: string
    version: string
    signed: boolean
    sourceInfo?: PackInstallSource | null
    iconUrl?: string
    enabled: boolean
  }>
  store?: Array<{
    id: string
    name: string
    version?: string
    icon?: string
    sourceKind?: 'official' | 'community_wasm' | 'custom_source'
    sourceName?: string | null
    hostCompatible?: boolean
    upgradeAppRequired?: boolean
    compatibilityReason?: string | null
    notes?: string | null
    page?: string | null
    asset?: { size?: number } | null
  }>
  updates?: Array<{
    id: string
    latest: string
    notes?: string | null
    page?: string | null
    sourceKind?: string
    sourceId?: string | null
    sourceName?: string | null
  }>
}

function isCommitHash(value: string): boolean {
  const trimmed = value.trim()
  return /^[0-9a-f]{7,40}$/i.test(trimmed) && !/^\d+\.\d+/.test(trimmed)
}

export function formatPluginVersion(version: string | null | undefined, commitHint = false): string {
  const clean = String(version || '').trim()
  if (!clean) return ''
  if (commitHint || isCommitHash(clean)) return clean.slice(0, 7)
  return clean.startsWith('v') || clean.startsWith('V') ? clean : `v${clean}`
}

function resolveIconUrl(raw: string | null | undefined): string | null {
  const value = String(raw || '').trim()
  if (!value) return null
  if (value.startsWith('data:') || /^https?:\/\//i.test(value)) return value
  try {
    return resolveUrl(value)
  } catch {
    return value
  }
}

function scriptReinstallSource(pack: ScriptPackage): string {
  if (pack.source?.kind === 'local') return `file:${pack.source.path}`
  if (pack.source?.kind === 'uploaded') return ''
  if (pack.source?.kind === 'github') return `github:${pack.source.repository}`
  if (pack.source?.kind === 'magpie') return `magpie:${pack.name}`
  return pack.name
}

function scriptReinstallRequest(pack: ScriptPackage): { id: string; name: string; version: string } {
  return {
    id: pack.id,
    name: scriptReinstallSource(pack),
    version: pack.source?.kind === 'github' ? pack.source.ref : '',
  }
}

function resolveProviderThirdParty(pack: PackSummary, update: PluginUpdate): MobileThirdPartyTarget | null {
  if (!update.sourceKind || update.sourceKind === 'official') return null
  if (update.sourceKind === 'community_wasm') {
    return pack.providerCategory
      ? { sourceKind: 'community_wasm', id: pack.id, category: pack.providerCategory }
      : { sourceKind: 'community_wasm', id: pack.id }
  }
  if (update.sourceKind === 'custom_source') {
    const sourceId = update.sourceId || (pack.source?.kind === 'custom_source' ? pack.source.source_id : '')
    if (!sourceId) return null
    return pack.providerCategory
      ? { sourceKind: 'custom_source', id: pack.id, sourceId, category: pack.providerCategory }
      : { sourceKind: 'custom_source', id: pack.id, sourceId }
  }
  return null
}

function resolveExtraThirdParty(
  id: string,
  category: 'scheduled_task' | 'local_collector',
  sourceInfo?: PackInstallSource | null,
  update?: { sourceKind?: string; sourceId?: string | null } | null,
): MobileThirdPartyTarget | null {
  if (sourceInfo?.kind === 'community_wasm' || update?.sourceKind === 'community_wasm') {
    return { sourceKind: 'community_wasm', id, category }
  }
  if (sourceInfo?.kind === 'custom_source' || update?.sourceKind === 'custom_source') {
    const sourceId = (sourceInfo?.kind === 'custom_source' ? sourceInfo.source_id : undefined) || update?.sourceId || ''
    if (sourceId) return { sourceKind: 'custom_source', id, sourceId, category }
  }
  return null
}

function packSourceLabel(source: PackInstallSource | null | undefined, signed: boolean, t: Translator): string {
  if (source?.kind === 'community_wasm') return t('社区')
  if (source?.kind === 'custom_source') return source.source_name || t('自定义源')
  if (source?.kind === 'github_repo') return t('GitHub')
  if (source?.kind === 'local') return t('本地')
  if (source?.kind === 'official' || signed) return t('官方')
  return t('第三方')
}

function scriptSourceLabel(pack: ScriptPackage, t: Translator): string {
  if (pack.magpieOfficial) return t('Magpie 官方')
  if (pack.magpieRecommended) return t('Magpie 推荐')
  if (pack.source?.kind === 'github') return t('GitHub')
  return t('脚本插件')
}

export function countUpdatableFromPluginsPayload(payload: Partial<PluginsPayload> | null | undefined): number {
  if (!payload) return 0
  let count = 0
  const packs = Array.isArray(payload.packs) ? payload.packs : []
  const updatesById = new Map<string, PluginUpdate>()
  for (const upd of payload.updates || []) {
    if (upd?.id) updatesById.set(upd.id, upd)
  }
  for (const pack of packs) {
    const upd = updatesById.get(pack.id)
    if (!upd || upd.available !== true || upd.error || upd.repairing) continue
    if (pack.supportState === 'legacy_unsupported') continue
    if (upd.hostCompatible === false || upd.upgradeAppRequired) continue
    const official = !upd.sourceKind || upd.sourceKind === 'official'
    if (official || resolveProviderThirdParty(pack, upd)) {
      count += 1
    }
  }
  const scripts = payload.scripts
  if (scripts && Array.isArray(scripts.packages)) {
    const scriptUpds = new Set(
      (scripts.updates?.updates || [])
        .filter(item => item?.available === true && item.id)
        .map(item => item.id),
    )
    for (const pkg of scripts.packages) {
      if (scriptUpds.has(pkg.id) && scriptReinstallSource(pkg)) {
        count += 1
      }
    }
  }
  if (typeof payload.taskUpdateCount === 'number' && Number.isFinite(payload.taskUpdateCount)) {
    count += Math.max(0, payload.taskUpdateCount)
  }
  if (typeof payload.collectorUpdateCount === 'number' && Number.isFinite(payload.collectorUpdateCount)) {
    count += Math.max(0, payload.collectorUpdateCount)
  }
  return count
}

export function buildPluginUpdatesSnapshot(
  plugins: PluginsPayload,
  tasks: TaskPluginsPayload | null,
  collectors: CollectorListPayload | null,
  t: Translator,
): PluginUpdatesSnapshot {
  const items: MobileUpdatablePlugin[] = []
  const storeById = new Map((plugins.catalog?.plugins || []).map(item => [item.id, item]))
  const updateById = new Map((plugins.updates || []).map(item => [item.id, item]))
  const activePackOps = (plugins.operations || []).filter(op => op.active)
  const activePackOpIds = new Set(activePackOps.map(op => op.id))
  const activeScriptOp = plugins.scripts?.operation?.active ? plugins.scripts.operation : null

  for (const pack of plugins.packs || []) {
    const upd = updateById.get(pack.id)
    if (!upd || upd.available !== true || upd.error || upd.repairing) continue
    if (pack.supportState === 'legacy_unsupported') continue
    const official = !upd.sourceKind || upd.sourceKind === 'official'
    const thirdParty = resolveProviderThirdParty(pack, upd)
    if (!official && !thirdParty) continue
    const store = storeById.get(pack.id)
    const upgradeAppRequired = upd.hostCompatible === false || upd.upgradeAppRequired === true
    const rawName = store?.name || pack.name || pack.id
    const latest = String(upd.latest || '').trim()
    items.push({
      key: `provider:${pack.id}`,
      kind: 'provider',
      id: pack.id,
      name: pluginPackName(pack.id, rawName, t),
      icon: resolveIconUrl(pack.icon || store?.icon),
      currentVersion: pack.version || '',
      latestVersion: latest,
      latestIsCommit: false,
      sourceLabel: packSourceLabel(pack.source, pack.signed, t),
      size: upd.asset?.size ?? null,
      notes: upd.notes || store?.notes || null,
      pageUrl: upd.page || store?.page || null,
      upgradeAppRequired,
      compatibilityReason: upd.compatibilityReason || store?.compatibilityReason || null,
      thirdPartyTarget: thirdParty,
      active: activePackOpIds.has(pack.id),
    })
  }

  const scriptState = plugins.scripts
  if (scriptState) {
    const scriptUpdById = new Map(
      (scriptState.updates?.updates || [])
        .filter(item => item.available === true && item.id)
        .map(item => [item.id, item]),
    )
    for (const pkg of scriptState.packages || []) {
      const upd = scriptUpdById.get(pkg.id)
      if (!upd) continue
      if (!scriptReinstallSource(pkg)) continue
      const latest = String(upd.latest || '').trim()
      items.push({
        key: `script:${pkg.id}`,
        kind: 'script',
        id: pkg.id,
        name: pkg.displayName || pkg.name || pkg.id,
        icon: resolveIconUrl(pkg.icon),
        currentVersion: pkg.version || '',
        latestVersion: latest,
        latestIsCommit: isCommitHash(latest),
        sourceLabel: scriptSourceLabel(pkg, t),
        size: null,
        notes: null,
        pageUrl: pkg.repositoryUrl || null,
        upgradeAppRequired: false,
        thirdPartyTarget: null,
        scriptPackage: pkg,
        active: Boolean(activeScriptOp),
      })
    }
  }

  if (tasks) {
    const taskStoreById = new Map((tasks.store || []).map(item => [item.id, item]))
    const taskUpdById = new Map((tasks.updates || []).map(item => [item.id, item]))
    for (const plugin of tasks.plugins || []) {
      const upd = taskUpdById.get(plugin.id)
      if (!upd) continue
      const store = taskStoreById.get(plugin.id)
      const official = !upd.sourceKind || upd.sourceKind === 'official'
      const thirdParty = official ? null : resolveExtraThirdParty(plugin.id, 'scheduled_task', plugin.sourceInfo, upd)
      if (!official && !thirdParty) continue
      const upgradeAppRequired = store?.hostCompatible === false || store?.upgradeAppRequired === true
      items.push({
        key: `task:${plugin.id}`,
        kind: 'task',
        id: plugin.id,
        name: plugin.name || store?.name || plugin.id,
        icon: resolveIconUrl((plugin.icon && plugin.icon.startsWith('data:image/') ? plugin.icon : store?.icon) || null),
        currentVersion: plugin.version || upd.current || '',
        latestVersion: String(upd.latest || '').trim(),
        latestIsCommit: false,
        sourceLabel: `${t('定时任务')} · ${packSourceLabel(plugin.sourceInfo, plugin.signed, t)}`,
        size: store?.asset?.size ?? null,
        notes: upd.notes || store?.notes || null,
        pageUrl: upd.page || store?.page || null,
        upgradeAppRequired,
        compatibilityReason: store?.compatibilityReason || null,
        thirdPartyTarget: thirdParty,
        active: false,
      })
    }
  }

  if (collectors) {
    const colStoreById = new Map((collectors.store || []).map(item => [item.id, item]))
    const colUpdById = new Map((collectors.updates || []).map(item => [item.id, item]))
    for (const pack of collectors.packs || []) {
      const upd = colUpdById.get(pack.packId)
      if (!upd) continue
      const store = colStoreById.get(pack.packId)
      const official = !upd.sourceKind || upd.sourceKind === 'official'
      const thirdParty = official ? null : resolveExtraThirdParty(pack.packId, 'local_collector', pack.sourceInfo, upd)
      if (!official && !thirdParty) continue
      const upgradeAppRequired = store?.hostCompatible === false || store?.upgradeAppRequired === true
      items.push({
        key: `collector:${pack.packId}`,
        kind: 'collector',
        id: pack.packId,
        name: pack.name || store?.name || pack.packId,
        icon: resolveIconUrl(pack.iconUrl || store?.icon),
        currentVersion: pack.version || '',
        latestVersion: String(upd.latest || '').trim(),
        latestIsCommit: false,
        sourceLabel: `${t('本机采集')} · ${packSourceLabel(pack.sourceInfo, pack.signed, t)}`,
        size: store?.asset?.size ?? null,
        notes: upd.notes || store?.notes || null,
        pageUrl: upd.page || store?.page || null,
        upgradeAppRequired,
        compatibilityReason: store?.compatibilityReason || null,
        thirdPartyTarget: thirdParty,
        active: false,
      })
    }
  }

  const actionableCount = items.filter(item => !item.upgradeAppRequired).length
  const blockedCount = items.length - actionableCount
  const installedCount =
    (plugins.packs?.length || 0)
    + (plugins.scripts?.packages?.length || 0)
    + (tasks?.plugins?.length || 0)
    + (collectors?.packs?.length || 0)
  const checkedAt = Math.max(
    Number(plugins.catalog?.checkedAt) || 0,
    Number(plugins.scripts?.updates?.checkedAt) || 0,
  )

  return {
    items,
    actionableCount,
    blockedCount,
    installedCount,
    target: plugins.target || '',
    checkedAt,
    catalogError: plugins.catalog?.error ? (plugins.catalog.reason || t('检查更新失败')) : null,
    activePackOps,
    activeScriptOp,
  }
}

export async function fetchPluginUpdatesSnapshot(
  t: Translator,
  signal?: AbortSignal,
): Promise<PluginUpdatesSnapshot> {
  const [plugins, tasks, collectors] = await Promise.all([
    apiCall<PluginsPayload>('/api/plugins?scope=installed&icons=url', { signal }),
    apiCall<TaskPluginsPayload>('/api/task-plugins', { quiet: true, signal }).catch(() => null),
    apiCall<CollectorListPayload>('/api/local-collectors', { quiet: true, signal }).catch(() => null),
  ])
  return buildPluginUpdatesSnapshot(plugins, tasks, collectors, t)
}

export async function checkAllPluginUpdates(
  t: Translator,
): Promise<{ snapshot: PluginUpdatesSnapshot; errorMessage: string | null }> {
  const [officialRes] = await Promise.all([
    apiCall<{ updates?: PluginUpdate[]; error?: boolean; reason?: string }>('/api/plugins/update'),
    apiCall('/api/plugins/scripts/check', { quiet: true }).catch(() => undefined),
  ])
  const snapshot = await fetchPluginUpdatesSnapshot(t)
  const errorMessage = officialRes?.error
    ? (summarizeNetworkError(officialRes.reason, t).summary || t('检查更新失败'))
    : null
  return { snapshot, errorMessage }
}

export async function fetchPluginSettings(): Promise<PluginSettings> {
  return apiCall<PluginSettings>('/api/plugins/settings', { quiet: true })
}

export async function savePluginAutoUpdate(autoUpdate: boolean): Promise<PluginSettings> {
  return apiCall<PluginSettings>('/api/plugins/settings', {
    method: 'PATCH',
    body: { autoUpdate },
  })
}

export const PLUGIN_SETTINGS_EVENT = 'wb:mobile-plugin-settings-changed'

export function notifyPluginSettingsChanged(settings: PluginSettings): void {
  if (typeof window === 'undefined') return
  window.dispatchEvent(new CustomEvent(PLUGIN_SETTINGS_EVENT, { detail: settings }))
}

export async function prepareThirdPartyPluginUpdate(
  target: MobileThirdPartyTarget,
): Promise<ThirdPartyPrepareResult> {
  return apiCall<ThirdPartyPrepareResult>('/api/plugins/third-party/prepare', {
    method: 'POST',
    body: target,
    noAuthReplay: true,
  })
}

export async function confirmThirdPartyPluginUpdate(
  token: string,
  sha256: string,
): Promise<ThirdPartyConfirmResult> {
  return apiCall<ThirdPartyConfirmResult>('/api/plugins/third-party/confirm', {
    method: 'POST',
    body: { token, sha256 },
    noAuthReplay: true,
  })
}

function packStageText(op: PluginOperation, t: Translator): string {
  switch (op.stage) {
    case 'downloading': return t('正在下载…')
    case 'verifying': return t('正在校验包内容…')
    case 'waiting': return t('等待当前任务结束，插件继续服务…')
    case 'loading': return t('正在加载新插件…')
    case 'restoring': return t('正在恢复旧版本插件…')
    default: return t('正在安装…')
  }
}

const pause = (ms = 1000) => new Promise<void>(resolve => { setTimeout(resolve, ms) })

async function waitPackOperation(
  initial: PluginOperation,
  t: Translator,
  onProgress?: (patch: { message?: string; percent?: number | null }) => void,
  signal?: AbortSignal,
): Promise<PluginOperation> {
  let op = initial
  const deadline = Date.now() + 15 * 60_000
  onProgress?.({
    message: packStageText(op, t),
    percent: op.stage === 'downloading' ? op.percent : null,
  })
  while (op.active) {
    if (signal?.aborted) throw new DOMException('已取消', 'AbortError')
    if (Date.now() >= deadline) {
      throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    }
    await pause(1000)
    const progress = await apiCall<{ operations?: PluginOperation[] }>('/api/plugins/progress', {
      quiet: true,
      signal,
    })
    const next = progress?.operations?.find(item => samePackOperation(initial, item))
    if (!next) {
      throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    }
    op = next
    onProgress?.({
      message: packStageText(op, t),
      percent: op.stage === 'downloading' ? op.percent : null,
    })
  }
  return op
}

async function waitScriptOperation(
  initial: ScriptOperation,
  t: Translator,
  onProgress?: (patch: { message?: string; percent?: number | null }) => void,
  signal?: AbortSignal,
): Promise<ScriptOperation> {
  let op = initial
  const deadline = Date.now() + 15 * 60_000
  onProgress?.({ message: op.message || t('正在处理…'), percent: null })
  while (op.active) {
    if (signal?.aborted) throw new DOMException('已取消', 'AbortError')
    if (Date.now() >= deadline) {
      throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    }
    await pause(1000)
    const payload = await apiCall<PluginsPayload>('/api/plugins?scope=installed&icons=url', {
      quiet: true,
      signal,
    })
    const next = payload?.scripts?.operation
    const same = next && (initial.operationId
      ? next.operationId === initial.operationId
      : initial.startedAt
        ? next.startedAt === initial.startedAt
        : next.action === initial.action && next.target?.source === initial.target?.source && next.target?.id === initial.target?.id)
    if (!next || !same) {
      throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    }
    op = next
    onProgress?.({ message: op.message || t('正在处理…'), percent: null })
  }
  return op
}

export type SingleUpdateOutcome =
  | { status: 'succeeded'; notice?: string }
  | { status: 'warning'; notice: string }
  | { status: 'needs_permission_confirm'; prepared: ThirdPartyPrepareResult }

export async function executeSinglePluginUpdate(
  item: MobileUpdatablePlugin,
  hostTarget: string,
  t: Translator,
  options?: {
    onProgress?: (patch: { message?: string; percent?: number | null }) => void
    preparedConfirm?: { token: string; sha256: string }
    allowPermissionPrompt?: boolean
    signal?: AbortSignal
  },
): Promise<SingleUpdateOutcome> {
  const onProgress = options?.onProgress
  const signal = options?.signal

  if (item.kind === 'provider') {
    let initialOp: PluginOperation | undefined
    if (item.thirdPartyTarget) {
      let confirmToken = options?.preparedConfirm?.token
      let confirmSha = options?.preparedConfirm?.sha256
      if (!confirmToken || !confirmSha) {
        onProgress?.({ message: t('正在下载…'), percent: null })
        const prepared = await prepareThirdPartyPluginUpdate(item.thirdPartyTarget)
        if (!prepared?.token || !prepared.pack?.sha256) {
          throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
        }
        if (prepared.pack.permissionsExpanded) {
          if (options?.allowPermissionPrompt) {
            return { status: 'needs_permission_confirm', prepared }
          }
          return {
            status: 'warning',
            notice: t('新版本新增了权限，请单独点击更新确认'),
          }
        }
        confirmToken = prepared.token
        confirmSha = prepared.pack.sha256
      }
      onProgress?.({ message: t('正在安装…'), percent: null })
      const confirmed = await confirmThirdPartyPluginUpdate(confirmToken, confirmSha)
      initialOp = confirmed && 'operation' in confirmed ? confirmed.operation : undefined
    } else {
      onProgress?.({ message: t('正在下载…'), percent: null })
      const resp = await apiCall<{ operation?: PluginOperation }>('/api/plugins/update', {
        method: 'POST',
        body: { id: item.id, target: hostTarget },
        noAuthReplay: true,
      })
      initialOp = resp?.operation
    }
    if (!initialOp) throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    const finalOp = await waitPackOperation(initialOp, t, onProgress, signal)
    if (finalOp.error) throw new Error(pluginInstallFailure(finalOp, t))
    if (finalOp.hostError) return { status: 'warning', notice: finalOp.hostError }
    if (!finalOp.done) throw new Error(t('插件安装未完成'))
    const notice = finalOp.result?.installNotice
    return notice ? { status: 'warning', notice: t(notice) } : { status: 'succeeded' }
  }

  if (item.kind === 'script') {
    if (!item.scriptPackage) throw new Error(t('插件操作失败'))
    const req = scriptReinstallRequest(item.scriptPackage)
    if (!req.name) throw new Error(t('本地上传的脚本插件暂不支持在线更新'))
    onProgress?.({ message: t('正在下载…'), percent: null })
    const resp = await apiCall<{ operation?: ScriptOperation }>('/api/plugins/scripts/install', {
      method: 'POST',
      body: { ...req, trusted: true },
      noAuthReplay: true,
    })
    if (!resp?.operation) throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
    const finalOp = await waitScriptOperation(resp.operation, t, onProgress, signal)
    if (finalOp.error || finalOp.stage === 'failed') {
      throw new Error(finalOp.error || t('插件操作失败'))
    }
    return { status: 'succeeded' }
  }

  if (item.thirdPartyTarget) {
    let confirmToken = options?.preparedConfirm?.token
    let confirmSha = options?.preparedConfirm?.sha256
    if (!confirmToken || !confirmSha) {
      onProgress?.({ message: t('正在下载…'), percent: null })
      const prepared = await prepareThirdPartyPluginUpdate(item.thirdPartyTarget)
      if (!prepared?.token || !prepared.pack?.sha256) {
        throw new Error(t('结果尚未确认，请刷新插件状态后再操作'))
      }
      if (prepared.pack.permissionsExpanded) {
        if (options?.allowPermissionPrompt) {
          return { status: 'needs_permission_confirm', prepared }
        }
        return {
          status: 'warning',
          notice: t('新版本新增了权限，请单独点击更新确认'),
        }
      }
      confirmToken = prepared.token
      confirmSha = prepared.pack.sha256
    }
    onProgress?.({ message: t('正在安装…'), percent: null })
    await confirmThirdPartyPluginUpdate(confirmToken, confirmSha)
    return { status: 'succeeded' }
  }

  onProgress?.({ message: t('正在安装…'), percent: null })
  const endpoint = item.kind === 'task' ? '/api/task-plugins/install-store' : '/api/local-collectors/install-store'
  await apiCall(endpoint, {
    method: 'POST',
    body: { id: item.id },
    noAuthReplay: true,
  })
  return { status: 'succeeded' }
}
