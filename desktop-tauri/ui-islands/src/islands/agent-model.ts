import { t } from '../i18n'
import { newId } from '../../../ui-shared/ids'
import { catalogModel, type CatalogModel } from './agent-catalog'
import type { AgentClient, AgentModel, AgentOperation, AgentProfile } from './agent-types'
import { modelFields, modelLevels } from './agent-model-config'

export const AGENT_MODEL_LIMIT = 200
export const CODEX_RECOMMENDED_MODEL_LIMIT = 100

export function recommendedModelLimit(clientId: string): number | null {
  return clientId === 'codex' ? CODEX_RECOMMENDED_MODEL_LIMIT : null
}

export function protocolLabel(value: string): string {
  return {
    anthropic: 'Anthropic Messages',
    responses: 'OpenAI Responses',
    openai_chat: 'OpenAI Chat Completions',
    gemini: 'Gemini API',
    'google-interactions': 'Google Interactions',
    native: t('客户端原生配置'),
  }[value] || value
}
export function gatewayUrlFor(clientId: string, gateway: string, protocol: string): string {
  const base = gateway.replace(/\/+$/, '')
  if (clientId === 'claude-desktop') return `${base}/claude-desktop`
  if (protocol === 'gemini') return clientId === 'zcode' ? `${base}/v1beta` : base
  return protocol === 'anthropic' ? base : `${base}/v1`
}

export function isClaudeDesktopSafeModelId(model: string): boolean {
  const normalized = model.trim().toLowerCase()
  if (!normalized || normalized.includes('[1m]')) return false
  const tail = normalized.startsWith('anthropic/claude-')
    ? normalized.slice('anthropic/claude-'.length)
    : normalized.startsWith('claude-')
      ? normalized.slice('claude-'.length)
      : ''
  if (!tail) return false
  return ['sonnet-', 'opus-', 'haiku-', 'fable-'].some(
    prefix => tail.startsWith(prefix) && tail.length > prefix.length,
  )
}
export function kindLabel(value: string): string {
  return { gateway: t('本网关'), official: t('自定义服务'), relay: t('自定义服务'), local: t('自定义服务') }[value] || value
}
export function detectionLabel(client: AgentClient): string {
  return {
    missing: t('尚未安装'),
    uninitialized: t('已安装 · 暂无配置'),
    read_error: t('读取配置失败'),
    unsupported: t('仅支持查看'),
    ready: t('已检测 · 暂无配置'),
  }[client.detectionState]
}
export function defaultOperation(client: AgentClient): AgentOperation { return client.configMode === 'single' ? 'default' : 'apply' }
export function blankModel(): AgentModel { return { id: '', name: '', reasoningLevels: [], effort: '' } }
export function blankProfile(client: AgentClient, gateway: string): AgentProfile {
  const protocol = client.protocols[0] || ''
  return {
    id: `p-${newId()}`, name: '', kind: client.supportsGateway ? 'gateway' : 'relay', protocol,
    baseUrl: client.supportsGateway ? gatewayUrlFor(client.id, gateway, protocol) : '',
    model: '', provider: '', effort: '', enabled: true, default: false, note: '',
    models: [],
    claudeModels: { opus: '', sonnet: '', haiku: '', subagent: '' },
    authMode: client.id === 'zed' ? 'preserve' : client.supportsGateway ? 'gateway' : 'key',
    apiKey: '', envKey: '', gatewayKeyId: '',
  }
}

export function cloneProfile(profile: AgentProfile): AgentProfile { return structuredClone(profile) }

/**
 * 主模型变化后同步 Claude Code 的四档映射：只动「还跟着主模型走」的档（留空，或正好等于
 * 旧主模型），用户单独调过的档保持不动 —— 否则换个主模型就把分档配置一笔抹掉了。
 */
export function syncClaudeTiers(tiers: AgentProfile['claudeModels'], previous: string, next: string): AgentProfile['claudeModels'] {
  const follow = (value: string) => !value || value === previous ? next : value
  return { opus: follow(tiers.opus), sonnet: follow(tiers.sonnet), haiku: follow(tiers.haiku), subagent: follow(tiers.subagent) }
}

export function validateDraft(client: AgentClient, profile: AgentProfile): string {
  if (!profile.name.trim()) return t('请填写配置名称')
  if (!client.protocols.includes(profile.protocol)) return t('这个客户端不支持所选协议')
  const inherited = !profile.baseUrl && profile.authMode === 'preserve' && Boolean(profile.sourceId)
  if (!inherited) {
    try { const url = new URL(profile.baseUrl); if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.hash) return t('请填写有效的 http 或 https 地址') }
    catch { return t('请填写有效的 http 或 https 地址') }
  }
  if (profile.authMode === 'key' && !profile.apiKey && !profile.hasApiKey) return t('请填写 API Key')
  if (profile.authMode === 'env' && !/^[A-Za-z_][A-Za-z0-9_]*$/.test(profile.envKey)) return t('请填写有效的环境变量名')

  if (client.id === 'claude-code') {
    const hasTier = Object.values(profile.claudeModels).some(value => value.trim())
    if (!inherited && !profile.model.trim() && !hasTier) return t('请至少为一个档位选择映射模型或路由组')
    if (profile.models.length > 200) return t('最多选择 {n} 个模型', { n: 200 })
    const ids = new Set<string>()
    for (const model of profile.models) {
      if (!model.id.trim() || ids.has(model.id.trim())) return t('模型 ID 不能为空或重复')
      ids.add(model.id.trim())
      if (model.effort && model.effort !== 'default' && !modelLevels(client, model.reasoningLevels, profile.protocol).includes(model.effort)) return t('模型或客户端不支持所选思考等级')
    }
    return ''
  }

  if (client.id === 'claude-desktop') {
    const gateway = profile.kind === 'gateway'
    if (gateway) {
      const path = profile.baseUrl.replace(/\/+$/, '')
      if (!path.endsWith('/claude-desktop')) return t('Claude Desktop 接入本网关时，接口地址需以 /claude-desktop 结尾')
      if (!profile.models.length) return t('请至少添加一个模型')
    }
    if (profile.models.length > 200) return t('最多选择 {n} 个模型', { n: 200 })
    const ids = new Set<string>()
    for (const model of profile.models) {
      const id = model.id.trim()
      if (!id || ids.has(id)) return t('模型 ID 不能为空或重复')
      ids.add(id)
      if (!gateway && !isClaudeDesktopSafeModelId(id)) {
        return t('直连模式下 Claude Desktop 仅支持 claude-sonnet-* / claude-opus-* / claude-haiku-* / claude-fable-* 模型名；使用其他模型请切换为「本网关」模式')
      }
    }
    if (profile.models.length > 0 && !profile.models.some(model => model.id === profile.model)) {
      return t('默认模型必须来自模型列表')
    }
    return ''
  }

  if (client.supportsModels && !(client.id === 'codex' && inherited && !profile.models.length)) {
    if (!profile.models.length) return t('请至少添加一个模型')
    if (profile.models.length > 200) return t('最多选择 {n} 个模型', { n: 200 })
    const fields = modelFields(client, profile)
    const checksContext = fields.includes('contextWindow')
    const checksOutput = fields.includes('maxOutputTokens')
    const ids = new Set<string>()
    for (const model of profile.models) {
      if (!model.id.trim() || ids.has(model.id.trim())) return t('模型 ID 不能为空或重复')
      ids.add(model.id.trim())
      if (model.effort && model.effort !== 'default' && !modelLevels(client, model.reasoningLevels, profile.protocol).includes(model.effort)) return t('模型或客户端不支持所选思考等级')
      if (['zed', 'kimi-code', 'crush'].includes(client.id) && !model.contextWindow) return t('这个客户端需要填写模型上下文窗口')
      if (client.id === 'crush' && (model.maxOutputTokens == null || model.supportsImages == null || model.supportsReasoning == null)) return t('Crush 需要明确填写输出上限、图片与思考能力')
      const tokenValues = [
        ...(checksContext ? [model.contextWindow] : []),
        ...(checksOutput ? [model.maxOutputTokens] : []),
      ]
      if (tokenValues.some(value => value != null && (!Number.isInteger(value) || value < 1 || value > 100_000_000))) return t('Token 上限必须是 1 到 1 亿之间的整数')
    }
    if (client.supportsDefault && !profile.models.some(model => model.id === profile.model)) return t('默认模型必须来自模型列表')
  } else if (client.supportsDefault && !profile.model && !inherited) return t('请填写模型 ID')
  return ''
}

export function profileSignature(profile: AgentProfile): string { return JSON.stringify(profile) }

export function selectProfileModels(profile: AgentProfile, models: AgentModel[]): Partial<AgentProfile> {
  const selected = models.find(model => model.id === profile.model)?.id || models[0]?.id || ''
  return {
    models,
    model: selected,
    effort: selected === profile.model ? profile.effort : '',
    ...(Object.values(profile.claudeModels).some(Boolean) ? { claudeModels: syncClaudeTiers(profile.claudeModels, profile.model, selected) } : {}),
  }
}

export function fillDefaultProfile(client: AgentClient, profile: AgentProfile, catalog: CatalogModel[], preferred: string): AgentProfile {
  if (client.supportsModels && profile.models.length) {
    return {
      ...profile,
      models: profile.models.map(model => {
        const known = catalog.find(item => item.id === model.id)
        if (!known) return model
        const inferred = catalogModel(client, known, profile.protocol)
        return {
          ...model,
          name: model.name === model.id ? inferred.name : model.name,
          contextWindow: model.contextWindow ?? inferred.contextWindow,
          maxOutputTokens: model.maxOutputTokens ?? inferred.maxOutputTokens,
          supportsTools: model.supportsTools ?? inferred.supportsTools,
          supportsImages: model.supportsImages ?? inferred.supportsImages,
          supportsVideo: model.supportsVideo ?? inferred.supportsVideo,
          supportsReasoning: model.supportsReasoning ?? inferred.supportsReasoning,
          reasoningLevels: [...new Set([...inferred.reasoningLevels, ...model.reasoningLevels])],
        }
      }),
    }
  }
  const selected = catalog.find(model => model.id === profile.model) || catalog.find(model => model.id === preferred)
    || catalog.find(model => model.supportsTools === true) || catalog[0]
  if (!selected) return profile
  return {
    ...profile,
    model: selected.id,
    ...(client.supportsModels ? { models: [catalogModel(client, selected, profile.protocol)] } : {}),
    ...(client.id === 'claude-code' ? { claudeModels: syncClaudeTiers(profile.claudeModels, profile.model, selected.id) } : {}),
  }
}
