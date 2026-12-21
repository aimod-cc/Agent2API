import type { ClientEvidence } from './client-identification'

export type ModelApiKeyListMode = 'allow' | 'deny'

export type ModelApiKeyRoutingGroupMember = {
  provider: string
  model: string
}

export type ModelApiKeyRoutingGroup = {
  id: string
  model: string
  members: ModelApiKeyRoutingGroupMember[]
}

export type ModelApiKey = {
  id: string
  name: string
  key: string
  masked: string
  source: 'key' | 'env'
  allowedProviders: string[]
  allowedAccounts?: string[]
  allowedRoutingGroups?: string[]
  allowedModels: string[]
  providerListMode?: ModelApiKeyListMode
  accountListMode?: ModelApiKeyListMode
  routingGroupListMode?: ModelApiKeyListMode
  modelListMode?: ModelApiKeyListMode
  routingGroups?: ModelApiKeyRoutingGroup[]
}

export type ModelApiKeyScope = Pick<
  ModelApiKey,
  | 'allowedProviders'
  | 'allowedAccounts'
  | 'allowedRoutingGroups'
  | 'allowedModels'
  | 'providerListMode'
  | 'accountListMode'
  | 'routingGroupListMode'
  | 'modelListMode'
  | 'routingGroups'
>

function parseListMode(value: unknown): ModelApiKeyListMode {
  return value === 'deny' ? 'deny' : 'allow'
}

function parseRoutingGroups(raw: unknown): ModelApiKeyRoutingGroup[] {
  if (!Array.isArray(raw)) return []
  return raw.flatMap(value => {
    if (!value || typeof value !== 'object') return []
    const entry = value as Record<string, unknown>
    const id = typeof entry.id === 'string' ? entry.id.trim() : ''
    const model = typeof entry.model === 'string' ? entry.model.trim() : ''
    if (!id) return []
    const members: ModelApiKeyRoutingGroupMember[] = Array.isArray(entry.members)
      ? entry.members.flatMap(item => {
        if (!item || typeof item !== 'object') return []
        const member = item as Record<string, unknown>
        const provider = typeof member.provider === 'string' ? member.provider.trim() : ''
        const memberModel = typeof member.model === 'string' ? member.model.trim() : ''
        if (!provider || !memberModel) return []
        return [{ provider, model: memberModel }]
      })
      : []
    return [{ id, model, members }]
  })
}

export function parseModelApiKeys(raw: unknown): ModelApiKey[] {
  const payload = raw && typeof raw === 'object' ? raw as { keys?: unknown; routingGroups?: unknown } : {}
  if (!Array.isArray(payload.keys)) throw new Error('API Key 列表响应不完整')
  const routingGroups = parseRoutingGroups(payload.routingGroups)
  return payload.keys.flatMap(value => {
    if (!value || typeof value !== 'object') return []
    const entry = value as Record<string, unknown>
    if (entry.enabled === false || typeof entry.id !== 'string' || !entry.id
      || typeof entry.key !== 'string' || !entry.key) return []
    const strings = (items: unknown) => Array.isArray(items)
      ? items.filter((item): item is string => typeof item === 'string') : []
    return [{
      id: entry.id,
      name: typeof entry.name === 'string' ? entry.name : '',
      key: entry.key,
      masked: typeof entry.masked === 'string' ? entry.masked : '',
      source: entry.source === 'env' ? 'env' as const : 'key' as const,
      allowedProviders: strings(entry.allowedProviders),
      allowedAccounts: strings(entry.allowedAccounts),
      allowedRoutingGroups: strings(entry.allowedRoutingGroups),
      allowedModels: strings(entry.allowedModels),
      providerListMode: parseListMode(entry.providerListMode),
      accountListMode: parseListMode(entry.accountListMode),
      routingGroupListMode: parseListMode(entry.routingGroupListMode),
      modelListMode: parseListMode(entry.modelListMode),
      routingGroups,
    }]
  })
}

export function modelApiKeyLabel(key: ModelApiKey): string {
  return [key.name || key.id, key.masked].filter(Boolean).join(' · ')
}

function norm(value: string): string {
  return value.trim().toLowerCase()
}

function listContains(values: readonly string[], target: string, exact = false): boolean {
  const needle = exact ? target.trim() : norm(target)
  if (!needle) return false
  return values.some(item => (exact ? item.trim() : norm(item)) === needle)
}

function allowsProvider(key: ModelApiKeyScope, provider?: string): boolean {
  if (!provider || !key.allowedProviders.length) return true
  const matched = listContains(key.allowedProviders, provider)
  return key.providerListMode === 'deny' ? !matched : matched
}

function allowsNormalModel(key: ModelApiKeyScope, model: string): boolean {
  const allowedRoutingGroups = key.allowedRoutingGroups ?? []
  const routingGroupMode = key.routingGroupListMode ?? 'allow'
  const modelMode = key.modelListMode ?? 'allow'
  if (!key.allowedModels.length) {
    return !allowedRoutingGroups.length || routingGroupMode === 'deny'
  }
  const matched = listContains(key.allowedModels, model)
  return modelMode === 'deny' ? !matched : matched
}

function allowsRoutingGroup(key: ModelApiKeyScope, groupId: string, groupModel: string): boolean {
  const allowedRoutingGroups = key.allowedRoutingGroups ?? []
  const routingGroupMode = key.routingGroupListMode ?? 'allow'
  const modelMode = key.modelListMode ?? 'allow'
  if (!key.allowedModels.length && !allowedRoutingGroups.length) return true
  if (allowedRoutingGroups.length) {
    const groupHit = listContains(allowedRoutingGroups, groupId, true)
    if (routingGroupMode === 'deny') {
      if (groupHit) return false
      if (!key.allowedModels.length) return true
      const modelHit = listContains(key.allowedModels, groupModel)
      return modelMode === 'deny' ? !modelHit : modelHit
    }
    if (groupHit) return true
    if (key.allowedModels.length && modelMode !== 'deny') {
      return listContains(key.allowedModels, groupModel)
    }
    return false
  }
  const modelHit = listContains(key.allowedModels, groupModel)
  return modelMode === 'deny' ? !modelHit : modelHit
}

function allowsTestViaRoutingGroup(key: ModelApiKeyScope, model: string, provider?: string): boolean {
  const targetProvider = provider ? norm(provider) : ''
  const targetModel = norm(model)
  const groups = key.routingGroups ?? []
  if (!targetProvider || !targetModel || !groups.length) return false
  const allowedRoutingGroups = key.allowedRoutingGroups ?? []
  const routingGroupMode = key.routingGroupListMode ?? 'allow'
  const modelMode = key.modelListMode ?? 'allow'
  return groups.some(group => {
    const explicitlyAllowed = routingGroupMode === 'allow' && allowedRoutingGroups.length > 0
      ? listContains(allowedRoutingGroups, group.id, true)
        || (key.allowedModels.length > 0 && modelMode !== 'deny' && listContains(key.allowedModels, group.model))
      : key.allowedModels.length > 0 && modelMode !== 'deny' && allowsRoutingGroup(key, group.id, group.model)
    return explicitlyAllowed && group.members.some(
      member => norm(member.provider) === targetProvider && norm(member.model) === targetModel,
    )
  })
}

export function modelApiKeyAllows(
  key: ModelApiKeyScope,
  model: string,
  provider?: string,
  options?: { allowRoutingGroupMembers?: boolean },
): boolean {
  if (!allowsProvider(key, provider)) return false
  if (options?.allowRoutingGroupMembers) {
    return allowsNormalModel(key, model) || allowsTestViaRoutingGroup(key, model, provider)
  }
  const matchedGroup = (key.routingGroups ?? []).find(group => norm(group.model) === norm(model))
  if (matchedGroup) {
    return allowsRoutingGroup(key, matchedGroup.id, matchedGroup.model)
  }
  return allowsNormalModel(key, model)
}

export function modelApiKeyAllowsTest(key: ModelApiKeyScope, model: string, provider?: string): boolean {
  return modelApiKeyAllows(key, model, provider, { allowRoutingGroupMembers: true })
}

export type RequestIdentity = {
  client?: string
  clientLabel?: string
  clientEvidence?: ClientEvidence
  isTest?: boolean
  apiKeyId?: string
  apiKeyName?: string
  apiKeySource?: string
}

type Translate = (text: string) => string

export function requestClientLabel(entry: RequestIdentity, t: Translate): string {
  if (entry.clientEvidence?.method === 'missing') return t('未提供客户端标识')
  if (entry.client === 'other' && entry.clientEvidence?.candidate) return `${entry.clientEvidence.candidate} · ${t('待确认')}`
  switch (entry.client) {
    case 'model_test': return t('模型测试')
    case 'assistant': return t('模型对话')
    case 'assistant_images': return t('助手图片工具')
    case 'assistant_title': return t('助手标题总结')
    case 'image-generation': return `${t('图片生成')} MCP`
    case 'checkin_keepalive': return t('日活保活')
    case 'other': return entry.clientEvidence ? t('未知客户端') : t('其它')
    default: return entry.clientLabel || entry.clientEvidence?.clientName || entry.client || (entry.isTest ? t('模型测试') : t('未记录客户端'))
  }
}

export function requestApiKeyLabel(entry: RequestIdentity, t: Translate): string {
  if (entry.apiKeySource === 'key') return entry.apiKeyName || entry.apiKeyId || t('未命名')
  if (entry.apiKeySource === 'env') return t('环境变量 Key')
  if (entry.apiKeySource === 'none') return t('免鉴权调用')
  if (entry.apiKeySource === 'local_direct') return t('本机直连')
  if (entry.isTest) return requestClientLabel(entry, t)
  return t('历史未记录 Key')
}
