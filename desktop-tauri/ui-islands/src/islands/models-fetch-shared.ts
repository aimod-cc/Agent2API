import { t } from '../i18n'
import type { ManagedModelEntry } from './models-fetch-custom'
import type { RefreshItem } from './models-fetch-table'

/** 账号公开形态里本弹窗用到的字段（其余不关心） */
export type Account = {
  id?: unknown; provider?: string; name?: string; nickname?: string; email?: string
  nameCustom?: boolean
  available?: boolean; enabled?: boolean; hasCredentials?: boolean
}

/** 内置家注册表里的一项（`wbProviders.all()`）；自定义家目录里的一项（`customList()`） */
export type ProviderMeta = { id?: string; label?: string }
export type CustomProvider = {
  id?: string
  models?: Array<{ id?: unknown }>
  mappings?: Array<{ alias?: unknown; target?: unknown }>
}

export type RefreshResponse = { results?: RefreshItem[]; refreshed?: unknown }

/** open() 的入参（与旧实现逐字一致） */
export type OpenOptions = {
  providerId: string
  /** 由调用方判好：true = 自定义家 */
  custom?: boolean
  /** 展示名（标题用）；缺省回落 providerId */
  name?: string
  /** 打开弹窗后是否立即自动触发拉取（新建首个账号后自动拉取场景使用） */
  autoFetch?: boolean
  /** 自定义家：导入或清理成功后回调；内置家：远程目录真落地后回调（各自重取自己的数） */
  onDone?: () => void
  onRefreshed?: () => void
}

/** 表体的四种屏态：还没拉过 / 拉取中 / 拉取失败 / 有结果 */
export type Status = 'idle' | 'loading' | 'error' | 'ready'

export type SharedWindow = {
  workbuddyDesktop?: {
    /** POST /api/models/refresh：`{accounts, providers}` → `{results, refreshed, …}` */
    refreshModels(payload: {
      accounts: Record<string, string>; providers: string[]
    }): Promise<RefreshResponse | null | undefined>
    getModelManage?: () => Promise<import('./models-custom-source').ManageView | null | undefined>
    setModelStatesBatch?: (payload: {
      provider: string
      items: Array<{ id: string; enabled: boolean }>
    }) => Promise<unknown>
    setAutoEnableNewModels?: (enabled: boolean) => Promise<{ autoEnableNewModels?: boolean } | null | undefined>
  }
  wbApp?: {
    toast?: (message: string, kind?: 'err' | 'ok') => void
    getState?: () => { accounts?: { accounts?: Account[] } } | null | undefined
    refresh?: (options?: { force?: boolean }) => Promise<unknown>
    formatTime?: (value: unknown) => string
  }
  formatTime?: (value: unknown) => string
  wbProviders?: {
    all?: () => ProviderMeta[]
    customList?: () => CustomProvider[]
    customRequest?: (method: string, path: string, body?: unknown) => Promise<{ models?: unknown[] } | null | undefined>
  }
  wbModelsPanel?: {
    load?: (options?: { force?: boolean }) => Promise<unknown> | unknown
    builtinProviders?: () => string[]
    builtinProviderMetas?: () => ProviderMeta[]
    providerRefreshedAt?: (providerId: string) => number
  }
  wbModelsCustom?: {
    addModels?: (id: string, modelIds: string[]) => Promise<unknown>
    removeModel?: (id: string, modelId: string) => Promise<{ removedMappings?: number } | unknown>
    removeModels?: (id: string, modelIds: string[]) => Promise<{ removed?: number; removedMappings?: number } | unknown>
  }
  wbFilterMemory?: { save?: (key: string, patch: Record<string, string>) => void }
  wbAccountsModel?: {
    providerFeatures?: (provider?: string) => { emailAsName?: boolean } | undefined
    byPriorityOrder?: (a: Account, b: Account) => number
  }
}

export function shared(): SharedWindow {
  return window as unknown as SharedWindow
}

/** 目录刷新不走账号维度的家（Cline 清单接口无鉴权、内容全局） */
export const ACCOUNTLESS_REFRESH = new Set(['cline-free'])

/** 「模型来源」的落盘键：`{providerId: accountId}` */
const SOURCE_KEY = 'workbuddy-desktop-fetch-model-source'

/** 判重口径：去空白 + 大小写不敏感 */
export function norm(value: unknown): string {
  return String(value ?? '').trim().toLowerCase()
}

export function toast(message: string, kind?: 'err' | 'ok') {
  shared().wbApp?.toast?.(message, kind)
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

export function formatTime(value: number): string {
  const fn = shared().formatTime ?? shared().wbApp?.formatTime
  return String(fn?.(value) ?? '')
}

export function accounts(): Account[] {
  return shared().wbApp?.getState?.()?.accounts?.accounts || []
}

/** 该家当前清单里的模型及关联自定义映射（保留原始大小写；忽略旧版 alias == target 的默认自映射） */
export function managedModelsOf(providerId: string): ManagedModelEntry[] {
  const list = shared().wbProviders?.customList?.() || []
  const provider = list.find(item => item.id === providerId)
  const models = Array.isArray(provider?.models) ? provider.models : []
  const mappings = Array.isArray(provider?.mappings) ? provider.mappings : []
  const aliasesByTarget = new Map<string, string[]>()
  for (const mapping of mappings) {
    const alias = String(mapping?.alias ?? '').trim()
    const target = String(mapping?.target ?? '').trim()
    const aliasKey = norm(alias)
    const targetKey = norm(target)
    if (!alias || !target || aliasKey === targetKey) continue
    const bucket = aliasesByTarget.get(targetKey)
    if (bucket) {
      if (!bucket.some(existing => norm(existing) === aliasKey)) bucket.push(alias)
    } else {
      aliasesByTarget.set(targetKey, [alias])
    }
  }
  const seen = new Set<string>()
  const out: ManagedModelEntry[] = []
  for (const model of models) {
    const id = String(model?.id ?? '').trim()
    const key = norm(id)
    if (!id || seen.has(key)) continue
    seen.add(key)
    out.push({ id, aliases: aliasesByTarget.get(key) ?? [] })
  }
  return out
}

export function accountLabel(account: Account): string {
  if (account?.nameCustom === true && account?.name) return account.name
  const email = String(account?.email || '').trim()
  if (shared().wbAccountsModel?.providerFeatures?.(account?.provider)?.emailAsName && email) return email
  const name = String(account?.nickname || account?.name || email || account?.id || '').trim()
  return name || t('未命名账号')
}

export function isUsableAccount(account: Account): boolean {
  return account?.enabled !== false && account?.available !== false && account?.hasCredentials !== false
}

export function sourceAccounts(providerId: string): Account[] {
  if (ACCOUNTLESS_REFRESH.has(providerId)) return []
  const order = shared().wbAccountsModel?.byPriorityOrder
  const list = accounts().filter(account => (account?.provider || 'workbuddy') === providerId
    && isUsableAccount(account))
  return order ? list.sort(order) : list
}

export function scopeProviders(): string[] {
  const ids = new Set(shared().wbModelsPanel?.builtinProviders?.() || [])
  for (const account of accounts()) {
    if (!isUsableAccount(account)) continue
    ids.add(account?.provider || 'workbuddy')
  }
  return [...ids]
}

export function pendingProviders(): ProviderMeta[] {
  const scoped = new Set(scopeProviders())
  const known = shared().wbProviders?.all?.() || []
  const extras = (shared().wbModelsPanel?.builtinProviderMetas?.() || [])
    .filter(item => item?.id && !known.some(meta => meta?.id === item.id))
  return [...known, ...extras].filter(item => scoped.has(item?.id ?? ''))
}

export function loadSavedSource(): Record<string, string> {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(SOURCE_KEY) || '{}')
    if (!raw || typeof raw !== 'object') return {}
    const out: Record<string, string> = {}
    for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
      if (typeof value === 'string' && value) out[key] = value
    }
    return out
  } catch {
    return {}
  }
}

export function saveSavedSource(patch: Record<string, string>) {
  shared().wbFilterMemory?.save?.(SOURCE_KEY, patch)
}
