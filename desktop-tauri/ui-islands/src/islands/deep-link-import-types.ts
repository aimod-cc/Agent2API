/**
 * 网页深链接导入（agent2api://）的前端类型定义、智能匹配与提交逻辑。
 *
 * 与桌面壳 `src-tauri/src/deep_link.rs` 的输出契约 1:1 对齐：
 *   · 解析与安全校验已在桌面壳完成，本模块负责在弹出确认窗口前关联本机/远端
 *     已有的自定义提供商，按用户确认后的选项执行「追加新账号」或「新建提供商」。
 */

import {
  describeError,
  shared,
  type CustomProviderRecord,
  type PresetRecord,
} from './add-account-bridge'
import { sameProviderEndpoint } from './add-provider-metadata'
import { addModels } from './models-custom-source'
import { t } from '../i18n'

export type DeepLinkProviderEndpoint = {
  protocol: string
  protocolExplicit: boolean
  baseUrl: string
  suggestedName: string
}

export type DeepLinkProviderPayload = {
  id: number
  receivedAt: number
  version: string
  resource: 'provider'
  kind: 'provider'
  name: string
  accountName?: string | null
  presetKey?: string | null
  homepage?: string | null
  apiKey: string
  noAuth: boolean
  models: string[]
  endpoints: DeepLinkProviderEndpoint[]
}

export type DeepLinkNoticePayload = {
  id: number
  receivedAt: number
  version: string
  resource: string
  kind: 'unsupported_resource' | 'invalid'
  message: string
}

export type DeepLinkImportItem = DeepLinkProviderPayload | DeepLinkNoticePayload

export type EndpointTargetMode = 'existing' | 'create'

export type EndpointDraft = {
  key: string
  selected: boolean
  protocol: string
  baseUrl: string
  name: string
  /** 命中的同协议同地址已有提供商 */
  matchedProviders: CustomProviderRecord[]
  /** 当前选择的导入方式（命中已有时默认 existing，否则 create） */
  mode: EndpointTargetMode
  /** mode === 'existing' 时选中的目标提供商 ID */
  targetProviderId: string
  /** 用户是否手动切换过模式（避免改地址时覆盖用户明确意图） */
  modeTouched: boolean
}

export type ImportOutcomeEntry = {
  key: string
  label: string
  ok: boolean
  mode: EndpointTargetMode
  providerId?: string
  providerName?: string
  createdAccount?: boolean
  modelsAdded?: number
  modelWarning?: string
  error?: string
}

export type DeepLinkBridge = {
  onDeepLinkImport?(callback: () => void): (() => void) | void
  takeDeepLinkImports?(): Promise<DeepLinkImportItem[]>
  waitForBackend?(): Promise<unknown>
}

export const PROTOCOL_FALLBACK_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: 'chat_completions', label: 'OpenAI - Chat Completions' },
  { value: 'responses', label: 'OpenAI - Responses' },
  { value: 'anthropic', label: 'Anthropic - Messages' },
  { value: 'gemini', label: 'Google - Gemini' },
  { value: 'images', label: 'OpenAI - Images (/images/generations)' },
  { value: 'embeddings', label: 'OpenAI - Embeddings' },
  { value: 'rerank', label: 'Rerank (/rerank)' },
  { value: 'decisions', label: 'OpenAI - Decisions (/decisions)' },
  { value: 'systemone', label: 'System One (/systemone)' },
]

export function getProtocolOptions(): Array<{ value: string; label: string }> {
  return shared().wbProviders?.PROTOCOL_OPTIONS || [...PROTOCOL_FALLBACK_OPTIONS]
}

export function getProtocolLabel(protocol: string): string {
  return getProtocolOptions().find(item => item.value === protocol)?.label || protocol
}

export function getCustomProviders(): CustomProviderRecord[] {
  return shared().wbProviders?.customList?.() || []
}

export function resolvePreset(presetKey: string | null | undefined): PresetRecord | null {
  const key = (presetKey || '').trim()
  if (!key) return null
  return shared().wbPresetProviders?.presetOf?.(key) || null
}

/** 找出与指定协议和地址完全匹配的已有自定义提供商。 */
export function matchExistingProviders(
  providers: readonly CustomProviderRecord[],
  protocol: string,
  baseUrl: string,
): CustomProviderRecord[] {
  const trimmedUrl = baseUrl.trim()
  if (!trimmedUrl || !protocol) return []
  return providers.filter(item => sameProviderEndpoint(item, protocol, trimmedUrl))
}

/** 根据后端下发的深链接结构与当前自定义提供商列表，生成弹窗初始草稿。 */
export function buildInitialEndpointDrafts(
  item: DeepLinkProviderPayload,
  providers: readonly CustomProviderRecord[],
): EndpointDraft[] {
  const preset = resolvePreset(item.presetKey)
  const rawEndpoints: DeepLinkProviderEndpoint[] = item.endpoints.length
    ? item.endpoints
    : [{
        protocol: preset?.protocol || 'chat_completions',
        protocolExplicit: Boolean(preset?.protocol),
        baseUrl: preset?.baseUrl || '',
        suggestedName: item.name || preset?.name || '',
      }]

  return rawEndpoints.map((ep, index) => {
    const protocol = !ep.protocolExplicit && preset?.protocol ? preset.protocol : ep.protocol
    const baseUrl = ep.baseUrl || preset?.baseUrl || ''
    const matched = matchExistingProviders(providers, protocol, baseUrl)
    const mode: EndpointTargetMode = matched.length > 0 ? 'existing' : 'create'
    const targetProviderId = matched[0]?.id || providers[0]?.id || ''
    return {
      key: `${item.id}-${index}-${protocol}`,
      selected: true,
      protocol,
      baseUrl,
      name: ep.suggestedName || item.name || preset?.name || '',
      matchedProviders: matched,
      mode,
      targetProviderId,
      modeTouched: false,
    }
  })
}

/** 修改协议或 Base URL 后实时重算已有提供商匹配状态。 */
export function rematchDraftEndpoint(
  draft: EndpointDraft,
  providers: readonly CustomProviderRecord[],
  patch: Partial<Pick<EndpointDraft, 'protocol' | 'baseUrl'>>,
): EndpointDraft {
  const nextProtocol = patch.protocol ?? draft.protocol
  const nextBaseUrl = patch.baseUrl ?? draft.baseUrl
  const matched = matchExistingProviders(providers, nextProtocol, nextBaseUrl)
  let nextMode = draft.mode
  let nextTargetId = draft.targetProviderId

  if (!draft.modeTouched) {
    if (matched.length > 0) {
      nextMode = 'existing'
      if (!matched.some(item => item.id === nextTargetId)) {
        nextTargetId = matched[0].id
      }
    } else {
      nextMode = 'create'
    }
  } else if (nextMode === 'existing' && matched.length > 0 && !matched.some(item => item.id === nextTargetId)) {
    nextTargetId = matched[0].id
  }

  return {
    ...draft,
    protocol: nextProtocol,
    baseUrl: nextBaseUrl,
    matchedProviders: matched,
    mode: nextMode,
    targetProviderId: nextTargetId,
  }
}

export function detectTrailingEndpoint(baseUrl: string, protocol: string): string | null {
  const trimmed = baseUrl.trim().replace(/\/+$/, '')
  if (!trimmed) return null
  if (protocol === 'anthropic') {
    if (/\/v1\/messages$/i.test(trimmed)) return trimmed.replace(/\/v1\/messages$/i, '')
    if (/\/messages$/i.test(trimmed)) return trimmed.replace(/\/messages$/i, '')
    return null
  }
  if (protocol === 'gemini') {
    const versioned = /\/(?:v1beta|v1alpha|v1)\/models(?:[/:].*)?(?:\?.*)?$/i
    if (versioned.test(trimmed)) return trimmed.replace(versioned, '')
    const bare = /\/models(?:[/:].*)?(?:\?.*)?$/i
    if (bare.test(trimmed)) return trimmed.replace(bare, '')
    return null
  }
  const suffix = /\/(?:chat\/completions|responses|messages|images\/generations|images\/edits|embeddings|rerank|decisions|systemone)$/i
  return suffix.test(trimmed) ? trimmed.replace(suffix, '') : null
}

export function hostOfUrl(raw: string | null | undefined): string {
  if (!raw) return ''
  try {
    return new URL(raw).host
  } catch {
    return raw
  }
}

/** 按用户确认后的表单执行单条或多条导入。 */
export async function executeDeepLinkImport(params: {
  item: DeepLinkProviderPayload
  drafts: readonly EndpointDraft[]
  apiKey: string
  noAuth: boolean
  accountName: string
  importModels: boolean
}): Promise<ImportOutcomeEntry[]> {
  const { item, drafts, apiKey, noAuth, accountName, importModels } = params
  const preset = resolvePreset(item.presetKey)
  const chosen = drafts.filter(d => d.selected)
  const results: ImportOutcomeEntry[] = []

  const trimmedKey = apiKey.trim()
  const trimmedAccountName = accountName.trim()

  for (const draft of chosen) {
    const label = draft.mode === 'existing'
      ? (getCustomProviders().find(p => p.id === draft.targetProviderId)?.name || draft.name || draft.baseUrl)
      : (draft.name.trim() || draft.baseUrl)

    try {
      if (draft.mode === 'existing') {
        const existingProvider = getCustomProviders().find(p => p.id === draft.targetProviderId)
        if (!existingProvider) {
          throw new Error(t('选中的提供商不存在，请刷新后重试'))
        }
        const payload: Record<string, unknown> = { provider: existingProvider.id }
        if (noAuth) payload.noAuth = true
        else if (trimmedKey) payload.apiKey = trimmedKey
        if (trimmedAccountName) payload.name = trimmedAccountName

        const data = (await shared().wbProviders?.customRequest?.(
          'POST',
          '/api/accounts',
          payload,
        )) as { created?: boolean } | null

        let modelsAdded = 0
        let modelWarning: string | undefined
        if (importModels && item.models.length > 0) {
          try {
            await shared().wbProviders?.refreshCustom?.()
            modelsAdded = await addModels(existingProvider.id, item.models)
          } catch (modelErr) {
            modelWarning = describeError(modelErr)
          }
        }

        results.push({
          key: draft.key,
          label: existingProvider.name || existingProvider.id,
          ok: true,
          mode: 'existing',
          providerId: existingProvider.id,
          providerName: existingProvider.name || existingProvider.id,
          createdAccount: data?.created !== false,
          modelsAdded,
          modelWarning,
        })
      } else {
        const name = draft.name.trim()
        const baseUrl = draft.baseUrl.trim()
        if (!name) throw new Error(t('请填写名称'))
        if (!baseUrl) throw new Error(t('请填写 Base URL'))

        const payload: Record<string, unknown> = {
          name,
          protocol: draft.protocol,
          baseUrl,
        }
        if (trimmedAccountName) payload.accountName = trimmedAccountName
        if (noAuth) payload.noAuth = true
        else if (trimmedKey) payload.apiKey = trimmedKey

        if (preset) {
          payload.presetKey = preset.key
          const quirks = preset.quirks || {}
          if (quirks.urlSuffix) payload.urlSuffix = quirks.urlSuffix
          if (quirks.headers && Object.keys(quirks.headers).length) payload.headers = quirks.headers
          if (quirks.anthropicToolType) payload.anthropicToolType = quirks.anthropicToolType
          if (preset.clientEmulation) payload.clientEmulation = preset.clientEmulation
          if (preset.balance?.scheme) payload.balanceScheme = preset.balance.scheme
        }

        const data = (await shared().wbProviders?.customRequest?.(
          'POST',
          '/api/custom-providers',
          payload,
        )) as { provider?: { id?: string; name?: string } } | null

        const providerId = data?.provider?.id || ''
        const providerName = data?.provider?.name || name
        let modelsAdded = 0
        let modelWarning: string | undefined

        if (importModels && item.models.length > 0 && providerId) {
          try {
            await shared().wbProviders?.refreshCustom?.()
            modelsAdded = await addModels(providerId, item.models)
          } catch (modelErr) {
            modelWarning = describeError(modelErr)
          }
        }

        results.push({
          key: draft.key,
          label: providerName,
          ok: true,
          mode: 'create',
          providerId,
          providerName,
          createdAccount: true,
          modelsAdded,
          modelWarning,
        })
      }
    } catch (error) {
      results.push({
        key: draft.key,
        label,
        ok: false,
        mode: draft.mode,
        error: describeError(error),
      })
    }
  }

  return results
}
