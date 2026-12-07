import { target } from './desktop-connection'
/**
 * 「工具服务」页的数据层：类型、网关请求与少量展示映射。
 *
 * 所有管理请求都走 `callJson`（与其它岛同一套网关基址 / 凭证 / 错误信封），
 * 运行时地址只在展示与安装配置里出现，不在前端直接调用。
 */

import { callJson, gatewayBase } from './assistant-state'
import { t } from '../i18n'
import type { ProviderKeyUpdate, SearchProviderRow } from '../../../ui-shared/tools-provider-keys'

export type ToolProtocol = 'skill' | 'mcp' | 'api'
export type ToolInstallScope = 'client' | 'server'
export type BuiltinToolServiceId = 'web-search' | 'vision' | 'image-generation' | 'plugin-builder'
export type ToolServiceId = string
export type CustomMcpTransport = 'stdio' | 'http' | 'sse'

export type SkillVariantInfo = {
  id: 'node' | 'python'
  label: string
  runtime: string
  recommended: boolean
  version: string
  entrypoint: string
}

export type ToolService = {
  id: ToolServiceId
  protocol: ToolProtocol
  key: string
  enabled: boolean
  capability_count: number
  endpoint: string
  package_name: string
  version: string
  timeout_seconds: number
  standalone?: boolean
  requires_api_key?: boolean
  recommended_variant?: string
  variants?: SkillVariantInfo[]
  docs_url?: string
  files?: string[]
  custom?: boolean
  name?: string
  description?: string
  transport?: CustomMcpTransport
  file_count?: number
  total_bytes?: number
  source_kind?: 'zip' | 'markdown'
  package_missing?: boolean
  updated_at?: number
}

export type MaskedKeyValue = { key: string; masked_value: string }
export type KeyValueInput = { key: string; value?: string; keep?: boolean }

export type CustomMcpDetail = {
  id: string
  server_name: string
  name: string
  description: string
  transport: CustomMcpTransport
  url: string
  headers: MaskedKeyValue[]
  command: string
  args: string[]
  env: MaskedKeyValue[]
  cwd: string
  timeout_seconds: number
  enabled: boolean
  created_at: number
  updated_at: number
  snippet_config?: Record<string, unknown>
}

export type CustomMcpSavePayload = {
  server_name?: string
  name?: string
  description?: string
  transport: CustomMcpTransport
  url?: string
  headers?: KeyValueInput[]
  command?: string
  args?: string[]
  env?: KeyValueInput[]
  cwd?: string
  timeout_seconds?: number
  enabled?: boolean
}

export type CustomSkillInspectResult = {
  format: 'zip' | 'markdown'
  suggested_slug: string
  name: string
  description: string
  version: string
  files: string[]
  total_bytes: number
  has_frontmatter: boolean
  skill_md_preview: string
}

export type CustomSkillDetail = {
  id: string
  slug: string
  name: string
  description: string
  version: string
  files: string[]
  total_bytes: number
  source_kind: 'zip' | 'markdown'
  package_missing: boolean
  enabled: boolean
  created_at: number
  updated_at: number
  skill_md?: string
}

export type CustomSkillUploadPayload = {
  slug: string
  name?: string
  description?: string
  version?: string
  format: 'zip' | 'markdown'
  filename: string
  content_base64?: string
  content_text?: string
}

export type CustomSkillUpdatePayload = {
  name?: string
  description?: string
  version?: string
  skill_md?: string
  replace_package?: {
    format: 'zip' | 'markdown'
    filename: string
    content_base64?: string
    content_text?: string
  }
}

export type ProviderRow = SearchProviderRow

export type LongQueryPolicy = 'truncate' | 'skip' | 'error'
export type ProviderSelection = {
  search_providers: string[]
  fetch_provider: string
  max_global_sources?: number
  long_query_policy?: LongQueryPolicy
}

export type ProviderTestResult = {
  success: boolean
  provider?: string
  code?: string
  error?: string
  result_count?: number
  duration_ms?: number
  key_id?: string | null
  operation?: 'search' | 'fetch'
  reset_at?: number | null
}

export type VisionConfig = {
  provider: string
  provider_label: string
  upstream_model: string
  downstream_model: string
  reasoning: string
  api_key_id: string
  api_key_name: string
  configured: boolean
  key_available: boolean
}

export type VisionKeyOption = { id: string; name: string; key_prefix: string }

export type InstallTarget = {
  key: string
  label: string
  path: string
  detected: boolean
  installed: boolean
  supported?: boolean
  note?: string
}

export type InstallOutcome = {
  clientId: string
  label: string
  ok: boolean
  path: string
  error: string | null
}

export type ApiKeyOption = { id: string; name: string; masked: string }

export type InstallInfo = {
  base_url: string
  service: ToolServiceId
  name: string
  version: string
  timeout_seconds: number
  custom?: boolean
  custom_mcp?: CustomMcpDetail
  mcp: { server_name: string; url: string; tools: string[]; bridge_url: string }
  skill?: {
    name: string
    slug?: string
    display_name?: string
    description?: string
    version: string
    standalone?: boolean
    requires_api_key?: boolean
    recommended_variant?: string
    variants?: SkillVariantInfo[]
    docs_url?: string
    files?: string[]
    total_bytes?: number
    source_kind?: 'zip' | 'markdown'
    package_missing?: boolean
    skill_md?: string
  }
}

export const PROTOCOL_LABELS: Record<ToolProtocol, string> = { skill: 'Skill', mcp: 'MCP', api: 'API' }

/**
 * 服务 id → 名称 / 描述（后端只回固定元数据，文案由前端映射）。
 *
 * 在**模块加载期**就取好译文：与侧边栏菜单表同一做法 —— `t('中文')` 的字面量
 * 调用同时是 i18n 扫描器的登记点，写成运行期变量查表会让五份词典永远缺这几条。
 */
export const SERVICE_NAME: Record<string, string> = {
  'web-search': t('网络搜索'),
  vision: t('视觉分析'),
  'image-generation': t('图片生成'),
  'plugin-builder': t('Agent2API插件制作'),
}

export const SERVICE_DESC: Record<string, string> = {
  'web-search': t('聚合标准搜索服务及已启用搜索能力的账号插件；网页抓取仍使用标准服务。'),
  vision: t('把图片与提示词交给后台配置的视觉模型分析，并把模型回复返回给调用方的大模型。'),
  'image-generation': t('使用已有账号生成或编辑图片，支持任务查询与本机文件保存。'),
  'plugin-builder': t('为本机 AI 编程客户端安装官方插件制作规范与模板，覆盖提供商、定时任务和用量采集三类插件。'),
}

/** 接入协议说明（列表页与详情页共用同一份文案） */
export const PROTOCOL_DESC: Record<ToolProtocol, string> = {
  skill: t('打包为 Agent Skill，由 Agent2API 面板安装到本机客户端目录。'),
  mcp: t('作为远程 MCP 服务，在支持 MCP 的客户端配置里填写地址即可接入。'),
  api: t('提供 REST API，任何能发 HTTP 请求的程序都可以携带网关 Key 直接调用。'),
}

export function serviceDisplayName(service: Pick<ToolService, 'id' | 'custom' | 'name' | 'package_name'>): string {
  if (service.custom) return service.name?.trim() || service.package_name || service.id
  return SERVICE_NAME[service.id] || service.id
}

export function serviceDisplayDesc(service: Pick<ToolService, 'id' | 'custom' | 'description'>): string {
  if (service.custom) return service.description?.trim() || ''
  return SERVICE_DESC[service.id] || ''
}

export function customMcpTransportLabel(transport?: CustomMcpTransport): string {
  if (transport === 'stdio') return t('本地命令')
  if (transport === 'sse') return t('远程 SSE')
  return t('远程 HTTP')
}

export function formatBytes(bytes?: number): string {
  if (!bytes || !Number.isFinite(bytes)) return '0 B'
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`
  return `${bytes} B`
}

/** 各提供商官方 API Key 页面（新标签页打开） */
export const PROVIDER_KEY_PAGES: Record<string, string> = {
  tavily: 'https://app.tavily.com/home',
  querit: 'https://app.querit.ai/en/dashboard/api-keys',
  firecrawl: 'https://www.firecrawl.dev/app/api-keys',
  ollama: 'https://ollama.com/settings/keys',
}

/** 是否运行在桌面壳里（包含本机模式与连接远程服务器模式；纯浏览器网页端不显示客户端接入列） */
export function isDesktopShell(): boolean {
  const bridge = (window as unknown as { workbuddyDesktop?: { platform?: string } }).workbuddyDesktop
  return Boolean(bridge && bridge.platform && bridge.platform !== 'web')
}

/** 是否为桌面端连接远程服务器模式 */
export function isRemoteDesktopShell(): boolean {
  return Boolean(isDesktopShell() && target())
}

/** 当前安装视角是否指向本机（本机网关模式，或远端模式下的「当前电脑」视角） */
export function isLocalInstallScope(scope: ToolInstallScope = 'server'): boolean {
  if (!isDesktopShell()) return false
  return !target() || scope === 'client'
}

function useClientToolApi(scope?: ToolInstallScope): boolean {
  return Boolean(isRemoteDesktopShell() && scope === 'client')
}

export function formatTime(value: number | null): string {
  if (!value || !Number.isFinite(value)) return '-'
  try {
    return new Date(value).toLocaleString()
  } catch {
    return '-'
  }
}

/* ─── 管理 API ─────────────────────────────────────────────── */

export const fetchServices = async (protocol?: ToolProtocol): Promise<ToolService[]> =>
  callJson<ToolService[]>('GET', `/api/tools/servers${protocol ? `?protocol=${protocol}` : ''}`)

export const patchServer = (id: string, body: Record<string, unknown>): Promise<ToolService> =>
  callJson<ToolService>('PATCH', `/api/tools/servers/${encodeURIComponent(id)}`, body)

export const fetchProviders = async (): Promise<ProviderRow[]> => {
  const providers = await callJson<ProviderRow[]>('GET', '/api/tools/providers')
  return providers.map(provider => ({ ...provider, display_name: t(provider.display_name) }))
}

export const fetchSelection = (): Promise<ProviderSelection> => callJson('GET', '/api/tools/provider-selection')

export const saveSelection = (value: ProviderSelection): Promise<ProviderSelection> =>
  callJson('PUT', '/api/tools/provider-selection', value)

export const saveProvider = (provider: string, body: { api_key?: string; keys?: ProviderKeyUpdate[]; account_id?: string | null; enabled?: boolean; max_results?: number | null }) =>
  callJson('PUT', `/api/tools/providers/${encodeURIComponent(provider)}`, body)

export const clearProviderKey = (provider: string) =>
  callJson('DELETE', `/api/tools/providers/${encodeURIComponent(provider)}/key`)

export const testProvider = (provider: string, keyId?: string, operation: 'search' | 'fetch' = 'search'): Promise<ProviderTestResult> => {
  const query = new URLSearchParams({ operation })
  if (keyId) query.set('key_id', keyId)
  return callJson('POST', `/api/tools/providers/${encodeURIComponent(provider)}/test?${query}`)
}

export const fetchVision = (): Promise<{ config: VisionConfig | null; keys: VisionKeyOption[] }> =>
  callJson('GET', '/api/tools/vision/config')

export const saveVision = (body: Record<string, unknown>): Promise<VisionConfig> =>
  callJson('PUT', '/api/tools/vision/config', body)

export const clearVision = () => callJson('DELETE', '/api/tools/vision/config')

export const testVision = (): Promise<{ success: boolean; duration_ms?: number; reply?: string; error?: string }> =>
  callJson('POST', '/api/tools/vision/config/test')

export const fetchInstallInfo = (service: ToolServiceId): Promise<InstallInfo> =>
  callJson('GET', `/api/tools/install-info?service=${encodeURIComponent(service)}`)

export const fetchInstallTargets = (
  service: ToolServiceId,
  protocol: 'skill' | 'mcp',
  options?: { scope?: ToolInstallScope; packageName?: string; transport?: string },
): Promise<{ targets: InstallTarget[] }> => {
  const useClient = useClientToolApi(options?.scope)
  const params = new URLSearchParams({ service, protocol })
  if (useClient && options?.packageName) params.set('package_name', options.packageName)
  if (useClient && options?.transport) params.set('transport', options.transport)
  const prefix = useClient ? '/api/client-tools' : '/api/tools'
  return callJson('GET', `${prefix}/install-targets?${params.toString()}`)
}

export const fetchApiKeys = (): Promise<{ keys: ApiKeyOption[] }> => callJson('GET', '/api/tools/api-keys')

export const installSkill = (
  body: { service_id?: ToolServiceId; variant?: string; api_key_id?: string; clients: string[] },
  scope?: ToolInstallScope,
) => callJson<{ results: InstallOutcome[] }>(
  'POST',
  useClientToolApi(scope) ? '/api/client-tools/install-skill' : '/api/tools/install-skill',
  body,
)

export const installMcp = (
  body: { service_id: string; mode?: string; api_key_id?: string; clients: string[]; output_directory?: string; reference_directories?: string[] },
  scope?: ToolInstallScope,
) => callJson<{ results: InstallOutcome[] }>(
  'POST',
  useClientToolApi(scope) ? '/api/client-tools/install-mcp' : '/api/tools/install-mcp',
  body,
)

export const uninstallSkill = (
  body: { service_id: string; package_name?: string; clients: string[] },
  scope?: ToolInstallScope,
) => callJson<{ results: InstallOutcome[] }>(
  'POST',
  useClientToolApi(scope) ? '/api/client-tools/uninstall-skill' : '/api/tools/uninstall-skill',
  body,
)

export const uninstallMcp = (
  body: { service_id: string; package_name?: string; clients: string[] },
  scope?: ToolInstallScope,
) => callJson<{ results: InstallOutcome[] }>(
  'POST',
  useClientToolApi(scope) ? '/api/client-tools/uninstall-mcp' : '/api/tools/uninstall-mcp',
  body,
)

export const createCustomMcp = (body: CustomMcpSavePayload) =>
  callJson<{ service: ToolService; mcp: CustomMcpDetail }>('POST', '/api/tools/custom-mcps', body)

export const fetchCustomMcp = (id: string) =>
  callJson<{ service: ToolService; mcp: CustomMcpDetail }>('GET', `/api/tools/custom-mcps/${encodeURIComponent(id)}`)

export const updateCustomMcp = (id: string, body: CustomMcpSavePayload) =>
  callJson<{ service: ToolService; mcp: CustomMcpDetail }>('PUT', `/api/tools/custom-mcps/${encodeURIComponent(id)}`, body)

export const deleteCustomMcp = (id: string, uninstallClients = false) =>
  callJson<{ success: boolean; uninstall_results?: InstallOutcome[] }>(
    'DELETE',
    `/api/tools/custom-mcps/${encodeURIComponent(id)}${uninstallClients ? '?uninstall_clients=1' : ''}`,
  )

export const inspectCustomSkill = (body: { filename: string; format: 'zip' | 'markdown'; content_base64?: string; content_text?: string }) =>
  callJson<CustomSkillInspectResult>('POST', '/api/tools/custom-skills/inspect', body)

export const uploadCustomSkill = (body: CustomSkillUploadPayload) =>
  callJson<{ service: ToolService; skill: CustomSkillDetail }>('POST', '/api/tools/custom-skills', body)

export const updateCustomSkill = (id: string, body: CustomSkillUpdatePayload) =>
  callJson<{ service: ToolService; skill: CustomSkillDetail }>('PUT', `/api/tools/custom-skills/${encodeURIComponent(id)}`, body)

export const deleteCustomSkill = (id: string, uninstallClients = false) =>
  callJson<{ success: boolean; uninstall_results?: InstallOutcome[] }>(
    'DELETE',
    `/api/tools/custom-skills/${encodeURIComponent(id)}${uninstallClients ? '?uninstall_clients=1' : ''}`,
  )

/** 网关基址（MCP 配置示例与 API 文档使用） */
export { gatewayBase }
