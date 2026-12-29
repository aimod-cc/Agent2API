/**
 * Agent2API · 自定义提供商的模型清单数据源（模型管理页选中自定义家时的取数与写入）。
 *
 * 从 ui/models-custom-source.js 逐字搬进 TS，只把 window 接口收窄成显式类型。
 * 三件事：
 *
 *   1. **取数**：把该家记录（`models` / `mappings` 两个数组）适配成与
 *      `GET /api/models/manage` 同形的 `{models, mappings}` —— 于是表格渲染、搜索、
 *      映射 chip、思考等级、能力位两列、列设置全部照用，一行都不用为自定义家另写；
 *   2. **写入**：该家没有逐条接口，只有「整表替换」（`POST /api/custom-providers/models`）。
 *      每次操作都「读当前记录 → 应用这一处改动 → 提交全量 → 刷新目录缓存」，于是界面上
 *      的每一步（开关 / 别名 / 思考等级 / 能力位 / 移除）都**立即生效**，没有保存按钮、没有草稿态；
 *   3. **拉取**：`fetch-models` 由服务端代拉上游清单，新模型并入后同样走整表提交。
 *
 * ── 为什么在模型管理页里做适配，而不是把自定义家并进后端 manage_view ──
 * 后端 `core/custom_providers.rs` 写明了「modelRules 的 disabled/hidden **不适用于**
 * 自定义家」：内置家的启停规则挂在全局 modelRules 上（映射是全局表、同一个别名可在多家
 * 各建一条做主备），自定义家的清单本身就是用户逐条登记、存在提供商记录里的数组。两套
 * 存储语义不同，合并要重构存储，而收益只是「少一层前端适配」。所以这里做的是**适配**。
 *
 * ── 同名映射（alias == target）是早期数据形态 ──────────────
 * 早期版本会把「原始 ID 的默认绑定」也写进 mappings 数组。表格里默认绑定由模型行自己
 * 生成（开关 = `models[].enabled`、等级 = `models[].reasoning`），所以：读取时把它们
 * **合并进默认绑定**，不在映射列另占一格；提交时**不再写回**（见 draftOf 的剔除）——
 * 否则用户改了默认绑定的开关，下一次读取会被那条旧条目覆盖回去。
 *
 * 目录缓存（`wbProviders.customList`）是唯一的取数来源：它由 providers.js 统一拉取与
 * 刷新，本模块不自己发 GET，只在写入成功后 `refreshCustom()` 一次。
 */

import { activeModelBindings, disableOtherModelBindings, normalizeModelBindingStates } from '../../../ui-shared/models-bindings'
import {
  normalizeImagesEditStyle,
  normalizeOptionalImagesEditStyle,
  type ImagesEditStyle,
} from '../../../ui-shared/custom-provider-payload'
import {
  CAPABILITY_KEYS, REASONING_LEVELS_KEY, normalizeCapabilities, normalizeReasoningLevels,
  type CapabilityPatchValue,
} from './model-capability'
import { t } from '../i18n'

/* ─── 对外数据类型（表格同形数据，models-page.tsx 也读这几个类型）────── */

/** 一行模型（后端 `catalog::manage_view` 的 models[] 与本模块的适配结果同形） */
export type ManageModel = {
  id: string
  name: string
  provider: string
  providerLabel: string
  /** 'remote' / 'builtin' / 'manual'；自定义家留空串（那两列按视图隐藏） */
  source: string
  kind?: string
  supports_image_generation?: boolean
  supports_image_editing?: boolean
  supports_embeddings?: boolean
  supports_rerank?: boolean
  supports_decisions?: boolean
  output_modalities?: string[]
  enabled: boolean
  aliases: string[]
  /** 家级字段：这家清单的最近拉取时刻（毫秒，0 = 未知）；自定义家没有 */
  refreshedAt?: unknown
  credits?: unknown
  /**
   * 对下游声明的能力位（生效值：清单原值 + 用户覆盖）。内置家由后端给
   * 「五键齐全、null = 未声明」的形状；自定义家由本模块适配成**稀疏表**
   * （没填的键不出现）—— 读侧统一走 `model-capability` 的归一/判定，
   * 两种形状不会分叉。
   */
  capabilities?: unknown
  toolCallingMode?: 'emulated' | 'disabled' | null
  /** 被用户覆盖过的能力键（只有内置家给；自定义家的一切都是用户填的，恒空） */
  capOverrides?: unknown
  /**
   * 每个能力键的**来源**（`{键: 'upstream' | 'modelsdev' | 'user'}`，缺的键 =
   * 那一项没有来源）。管理页据此把「上游实测 / 社区库补的 / 用户改的」分开显示 ——
   * 三个值长得一样、可信度差着量级（见 `core::model_meta` 的模块头）。
   */
  capSources?: unknown
  /**
   * 模型**自己能配哪些思考档位**（出口键名，由后端在清单成型处归一：这家自己
   * 声明的 > models.dev 的 effort 列表；缺失 = 未声明，界面回落通用档位表）。
   * **只读**，不参与保存：用户能改的是「某条映射用哪一档」
   * （`ManageMapping.reasoning`），改不了上游认哪几个档位。
   */
  reasoningLevels?: unknown
  /** 默认思考档位（与 `reasoningLevels` 同源；缺失 = 未声明） */
  reasoningDefaultLevel?: unknown
  reasoningFixedLevel?: unknown
  reasoningBindingSupported?: unknown
  reasoningSource?: unknown
  modelsDevCanonical?: unknown
  modelsDevLevelsProvider?: unknown
  /**
   * **可见性**：这个模型在官方客户端里是否会被列出。
   *
   * `'shown'` / `'hidden'` / `'undeclared'`，由各家 `models.rs` 在自己的解析层
   * 算出（判据各异：Antigravity 按世代、Qoder 读上游 `enable`、Raccoon 读
   * `visible`、CodeArts 读 `display_enabled`）。
   *
   * **缺失 / `null`** = 这家没有可见性判据（当前是除那四家之外的所有家）。
   * 这与 `'shown'` 是两件事：前者是「这家没这个信息」，后者是「这家说它可见」。
   * 界面必须把两者分开显示，否则用户会以为「没有判据」是「确认可见」。
   */
  visibility?: unknown
  upstreamStatus?: 'undeployed' | null
  /** 自定义提供商模型显式指定的协议（空串 / undefined = 跟随提供商默认或模板推导） */
  protocol?: string
  /** 自定义提供商模型实际生效的协议（chat_completions / responses / anthropic / gemini / images / images_edits / embeddings / rerank / decisions / systemone / tts / gemini_tts） */
  effectiveProtocol?: string
  /** 所属自定义提供商的默认协议 */
  providerProtocol?: string
  /** 自定义提供商模型显式指定的图片编辑格式（空串 / undefined = 跟随提供商默认） */
  imagesEditStyle?: ImagesEditStyle | ''
  /** 自定义提供商模型实际生效的图片编辑格式（multipart / json） */
  effectiveImagesEditStyle?: ImagesEditStyle
  /** 所属自定义提供商的默认图片编辑格式 */
  providerImagesEditStyle?: ImagesEditStyle
  pricing?: import('./model-pricing').ModelPricingInfo | null
}

/** 一条映射（含表格现造的默认绑定：alias == target） */
export type ManageMapping = {
  alias: string
  target: string
  provider: string
  enabled: boolean
  reasoning: string
  serviceTier?: string
  isDefault?: boolean
  dangling?: boolean
  carried?: boolean
}

export type ManageProvider = {
  provider: string
  providerLabel: string
  settingsAvailable?: boolean
  count: number
  source: 'none' | 'remote' | 'builtin'
  refreshedAt: number
}

/** 一份同形数据（内置家来自 /api/models/manage，自定义家由 buildView 适配） */
export type ManageView = {
  models?: ManageModel[]
  mappings?: ManageMapping[]
  providers?: ManageProvider[]
  /** 候选思考等级（只有内置家那份响应带；缺了走 models-reasoning.ts 的兜底表） */
  reasoningLevels?: string[]
  pricingSettings?: import('./model-pricing').ModelPricingSettings | null
  /** 刷新远程目录发现新模型时是否自动启用（默认 false） */
  autoEnableNewModels?: boolean
}

export type CustomServiceTier = 'priority' | 'ultrafast'

export function normalizeCustomServiceTier(value: unknown): CustomServiceTier | '' {
  const raw = String(value ?? '').trim().toLowerCase()
  if (raw === 'fast' || raw === 'priority') return 'priority'
  if (raw === 'ultrafast' || raw === 'ultra_fast' || raw === 'ultra-fast') return 'ultrafast'
  return ''
}

/** 目录缓存里的一条自定义提供商记录（providers.js 的 customList()） */
export type CustomProviderModelRecord = {
  id?: unknown
  kind?: unknown
  enabled?: unknown
  reasoning?: unknown
  serviceTier?: unknown
  protocol?: unknown
  imagesEditStyle?: unknown
  /** 用户手动保存的能力位覆盖（稀疏表；整表写回时原样保留） */
  capabilities?: unknown
  /** 后端补齐的生效能力位（models.dev + 用户覆盖，只读，不写回存储） */
  effectiveCapabilities?: unknown
  capOverrides?: unknown
  capSources?: unknown
  reasoningLevels?: unknown
  reasoningDefaultLevel?: unknown
  reasoningFixedLevel?: unknown
  reasoningBindingSupported?: unknown
  reasoningSource?: unknown
  modelsDevCanonical?: unknown
  modelsDevLevelsProvider?: unknown
  pricing?: import('./model-pricing').ModelPricingInfo | null
}

export type CustomProviderRecord = {
  id?: string
  name?: string
  protocol?: string
  baseUrl?: string
  urlSuffix?: string
  presetKey?: string
  imagesEditStyle?: unknown
  createdAt?: unknown
  models?: CustomProviderModelRecord[]
  mappings?: Array<{ alias?: unknown; target?: unknown; enabled?: unknown; reasoning?: unknown; serviceTier?: unknown }>
}

export const CUSTOM_IMAGES_EDIT_STYLE_OPTIONS = [
  { value: 'multipart', label: '表单上传（multipart/form-data）', shortLabel: '表单上传' },
  { value: 'json', label: '纯 JSON（images[].image_url）', shortLabel: '纯 JSON' },
] as const

export function customImagesEditStyleLabel(value: unknown, short = false): string {
  const normalized = normalizeImagesEditStyle(value)
  const hit = CUSTOM_IMAGES_EDIT_STYLE_OPTIONS.find(item => item.value === normalized)
  if (!hit) return normalized
  return short ? hit.shortLabel : hit.label
}

export function defaultProviderImagesEditStyle(
  provider: CustomProviderRecord | null | undefined,
): ImagesEditStyle {
  const explicit = normalizeOptionalImagesEditStyle(provider?.imagesEditStyle)
  if (explicit) return explicit
  const preset = String(provider?.presetKey ?? '').trim().toLowerCase()
  const base = String(provider?.baseUrl ?? '').trim().toLowerCase()
  if (preset === 'sensenova' || /^https?:\/\/token\.sensenova\.cn(?:[/:]|$)/.test(base)) {
    return 'json'
  }
  return 'multipart'
}

export function effectiveModelImagesEditStyle(
  provider: CustomProviderRecord | null | undefined,
  explicitStyle?: unknown,
): ImagesEditStyle {
  return normalizeOptionalImagesEditStyle(explicitStyle) || defaultProviderImagesEditStyle(provider)
}

export const CUSTOM_PROTOCOL_OPTIONS = [
  { value: 'chat_completions', label: 'OpenAI - Chat Completions', shortLabel: 'Chat Completions' },
  { value: 'responses', label: 'OpenAI - Responses', shortLabel: 'Responses' },
  { value: 'anthropic', label: 'Anthropic - Messages', shortLabel: 'Anthropic Messages' },
  { value: 'gemini', label: 'Google - Gemini', shortLabel: 'Gemini' },
  { value: 'images', label: 'OpenAI - Images (/images/generations)', shortLabel: 'Images' },
  { value: 'images_edits', label: 'OpenAI - Images Edit (/images/edits, JSON)', shortLabel: 'Images Edit' },
  { value: 'embeddings', label: 'OpenAI - Embeddings', shortLabel: 'Embeddings' },
  { value: 'rerank', label: 'Rerank (/rerank)', shortLabel: 'Rerank' },
  { value: 'decisions', label: 'OpenAI - Decisions (/decisions)', shortLabel: 'Decisions' },
  { value: 'systemone', label: 'System One (/systemone)', shortLabel: 'System One' },
  { value: 'tts', label: 'OpenAI - Speech (/audio/speech)', shortLabel: 'Speech' },
  { value: 'gemini_tts', label: 'Gemini - Speech (/audio/speech, 翻译)', shortLabel: 'Gemini Speech' },
  { value: 'transcription', label: 'OpenAI - Transcription (/audio/transcriptions)', shortLabel: 'Transcription' },
] as const

export type CustomProtocolValue = (typeof CUSTOM_PROTOCOL_OPTIONS)[number]['value']

export function normalizeCustomProtocol(value: unknown): CustomProtocolValue | undefined {
  const text = String(value ?? '').trim()
  return CUSTOM_PROTOCOL_OPTIONS.find(item => item.value === text)?.value
}

export function customProtocolLabel(value: unknown, short = false): string {
  const hit = CUSTOM_PROTOCOL_OPTIONS.find(item => item.value === String(value ?? '').trim())
  if (!hit) return String(value || 'OpenAI - Chat Completions')
  return short ? hit.shortLabel : hit.label
}

export function geminiVersionedBase(baseUrl: string): string {
  const trimmed = baseUrl.trim().replace(/\/+$/, '').replace(/\/models$/i, '').replace(/\/+$/, '')
  if (!trimmed) return ''
  const lower = trimmed.toLowerCase()
  const hasVertexVersionedPath =
    lower.includes('/v1/publishers/')
    || lower.includes('/v1beta1/publishers/')
    || lower.includes('/v1/projects/')
    || lower.includes('/v1beta1/projects/')
  return /\/(?:v1beta|v1alpha|v1)$/i.test(trimmed) || hasVertexVersionedPath
    ? trimmed
    : `${trimmed}/v1beta`
}

/** 根据 Base URL 与协议拼接实际转发时的完整请求地址预览 */
export function previewCustomEndpointUrl(baseUrl: unknown, protocol: unknown, urlSuffix: unknown = ''): string {
  const base = String(baseUrl ?? '').trim().replace(/\/+$/, '')
  if (!base) return ''
  const proto = normalizeCustomProtocol(protocol) || 'chat_completions'
  const suffix = String(urlSuffix ?? '').trim()
  if (proto === 'anthropic') {
    const path = base.toLowerCase().endsWith('/v1') ? '/messages' : '/v1/messages'
    return `${base}${path}${suffix}`
  }
  if (proto === 'gemini') {
    const versioned = geminiVersionedBase(base)
    return versioned ? `${versioned}/models/{model}:generateContent${suffix}` : ''
  }
  if (proto === 'responses') {
    return `${base}/responses${suffix}`
  }
  if (proto === 'images') {
    const cleanBase = base.replace(/\/images\/(?:generations|edits)$/i, '')
    return `${cleanBase}/images/generations${suffix}`
  }
  if (proto === 'images_edits') {
    const cleanBase = base.replace(/\/images\/(?:generations|edits)$/i, '')
    return `${cleanBase}/images/edits${suffix}`
  }
  if (proto === 'tts') {
    const cleanBase = base.replace(/\/audio\/speech$/i, '')
    return `${cleanBase}/audio/speech${suffix}`
  }
  if (proto === 'gemini_tts') {
    const versioned = geminiVersionedBase(base)
    return versioned ? `${versioned}/models/{model}:generateContent${suffix}` : ''
  }
  if (proto === 'transcription') {
    const cleanBase = base.replace(/\/audio\/transcriptions$/i, '')
    return `${cleanBase}/audio/transcriptions${suffix}`
  }
  if (proto === 'embeddings') {
    return `${base}/embeddings${suffix}`
  }
  if (proto === 'rerank') {
    return `${base}/rerank${suffix}`
  }
  if (proto === 'decisions') {
    return base.toLowerCase().endsWith('/decisions') ? `${base}${suffix}` : `${base}/decisions${suffix}`
  }
  if (proto === 'systemone') {
    const lower = base.toLowerCase()
    if (lower.endsWith('/systemone')) return `${base}${suffix}`
    if (/^https?:\/\/(?:[^/]+\.)?opencode\.ai\/(?:inference\/v1|zen\/go\/v1)$/i.test(base)) {
      const origin = base.replace(/\/(?:inference\/v1|zen\/go\/v1)$/i, '')
      return `${origin}/inference/systemone/v1/systemone${suffix}`
    }
    if (/^https?:\/\/(?:[^/]+\.)?volces\.com\/api\/(?:coding\/)?v3$/i.test(base)) {
      return `${base.replace(/\/api\/(?:coding\/)?v3$/i, '/api/v1/systemone')}${suffix}`
    }
    return `${base}/systemone${suffix}`
  }
  return `${base}/chat/completions${suffix}`
}

export function looksLikeDecisionModel(modelId: unknown): boolean {
  const trimmed = String(modelId ?? '').trim()
  if (!trimmed) return false
  const bare = (trimmed.split('/').pop() || trimmed).toLowerCase()
  if (!bare) return false
  if (bare === 'jev' || bare.startsWith('jev-') || bare.startsWith('jev_') || bare.startsWith('jev.')) {
    return true
  }
  return bare.split(/[-_.:]/).some(part => part === 'decision' || part === 'decisions' || part === 'systemone')
}

export function inferDecisionProtocol(
  provider: CustomProviderRecord | null | undefined,
  modelId: unknown,
): CustomProtocolValue | undefined {
  if (!looksLikeDecisionModel(modelId)) return undefined
  const trimmed = String(modelId ?? '').trim()
  const bare = (trimmed.split('/').pop() || trimmed).toLowerCase()
  const preset = String(provider?.presetKey ?? '').trim().toLowerCase()
  const base = String(provider?.baseUrl ?? '').trim().toLowerCase()
  const isOpenAi = preset === 'openai' || base.includes('://api.openai.com')
  if (isOpenAi || bare.split(/[-_.:]/).some(part => part === 'decisions')) {
    return 'decisions'
  }
  return 'systemone'
}

export function looksLikeRerankModel(modelId: unknown): boolean {
  const trimmed = String(modelId ?? '').trim()
  if (!trimmed) return false
  const bare = (trimmed.split('/').pop() || trimmed).toLowerCase()
  if (!bare) return false
  return bare.includes('rerank') || bare.includes('re-rank')
}

export function looksLikeEmbeddingModel(modelId: unknown): boolean {
  const trimmed = String(modelId ?? '').trim()
  if (!trimmed) return false
  const bare = (trimmed.split('/').pop() || trimmed).toLowerCase()
  if (!bare || bare.includes('rerank')) return false
  if (bare.includes('embedding')) return true
  if (bare.split(/[-_.:]/).some(part => part === 'embed')) return true
  return bare.startsWith('bge-')
}

export function inferOpencodeGoProtocol(
  provider: CustomProviderRecord | null | undefined,
  modelId: unknown,
): CustomProtocolValue | undefined {
  if (!provider) return undefined
  const base = String(provider.baseUrl ?? '').trim().replace(/\/+$/, '').toLowerCase()
  const isOpencodeGo = String(provider.presetKey ?? '').toLowerCase() === 'opencode-go'
    || base === 'https://opencode.ai/zen/go/v1'
  if (!isOpencodeGo) return undefined
  const raw = String(modelId ?? '').trim()
  const bare = (raw.split('/').pop() || raw).toLowerCase()
  if (bare.startsWith('claude')) return 'anthropic'
  if (
    bare.startsWith('gpt-')
    || bare.startsWith('o1')
    || bare.startsWith('o3')
    || bare.startsWith('o4')
    || bare.startsWith('codex')
  ) {
    return 'responses'
  }
  return undefined
}

/** 针对 OpenCode Go 等多协议混合模板与非对话专用模型命名，按模型 ID 推导默认协议 */
export function inferPresetModelProtocol(
  provider: CustomProviderRecord | null | undefined,
  modelId: unknown,
): CustomProtocolValue | undefined {
  if (!provider) return undefined
  const defaultProtocol = normalizeCustomProtocol(provider.protocol) || 'chat_completions'
  if (defaultProtocol !== 'anthropic' && defaultProtocol !== 'gemini' && defaultProtocol !== 'images') {
    const decision = inferDecisionProtocol(provider, modelId)
    if (decision) return decision
  }
  const opencode = inferOpencodeGoProtocol(provider, modelId)
  if (opencode) return opencode
  if (defaultProtocol !== 'anthropic' && defaultProtocol !== 'gemini' && defaultProtocol !== 'images') {
    if (looksLikeRerankModel(modelId)) return 'rerank'
    if (looksLikeEmbeddingModel(modelId)) return 'embeddings'
  }
  return undefined
}

export function effectiveModelProtocol(
  provider: CustomProviderRecord | null | undefined,
  modelId: unknown,
  explicitProtocol?: unknown,
): CustomProtocolValue {
  return (
    normalizeCustomProtocol(explicitProtocol)
    || inferPresetModelProtocol(provider, modelId)
    || normalizeCustomProtocol(provider?.protocol)
    || 'chat_completions'
  )
}

/** 目录模块（providers.js）里本模块用到的那几个方法 */
type ProvidersBridge = {
  customList?: () => CustomProviderRecord[]
  refreshCustom?: () => Promise<unknown>
  absorbCustom?: (provider: CustomProviderRecord) => void
  customRequest?: (method: string, path: string, body?: unknown) => Promise<{ models?: unknown; provider?: CustomProviderRecord } | null | undefined>
}

/** 提交入口的入参：三态语义与后端一致（字段不给 = 不改） */
type BindingPatch = { enabled?: boolean; reasoning?: string; serviceTier?: string; create?: boolean }

/* ─── 运行期读 window ─────────────────────────── */

/**
 * 目录模块（providers.js）在 index.html 里排在本岛**之后**加载（它要给账号页的几个
 * 模块共用，位置靠后），所以只能**运行期**取 —— 加载期解构会拿到 undefined，表现是
 * 自定义家整块静默失效（左栏永远「还没有自定义提供商」）。
 */
type SharedWindow = {
  wbProviders?: ProvidersBridge
  /** 本模块注册的对外契约；models-fetch-modal.tsx 的批量导入读它的 addModels */
  wbModelsCustom?: CustomSourceApi
}

function shared(): SharedWindow {
  return window as unknown as SharedWindow
}

/* ─── 纯函数 ─────────────────────────────────── */

/** 归一化判重口径：去空白 + 大小写不敏感（与后端一致） */
const norm = (value: unknown): string => String(value ?? '').trim().toLowerCase()
const same = (left: unknown, right: unknown): boolean => norm(left) === norm(right)
/** 精确比对口径：去空白 + 区分大小写（区分默认绑定与仅大小写不同的别名） */
const exact = (left: unknown, right: unknown): boolean => String(left ?? '').trim() === String(right ?? '').trim()

export const ALL_CUSTOM = 'custom-all'

/** `custom-` 前缀判据（与后端 `is_custom_provider_id` 一致） */
export function isCustom(id: unknown): boolean {
  return typeof id === 'string' && id !== ALL_CUSTOM && id.startsWith('custom-')
}

/** 全部自定义提供商（目录缓存的原始记录，按 createdAt 升序） */
export function list(): CustomProviderRecord[] {
  return (shared().wbProviders?.customList?.() || []).filter(provider => isCustom(provider?.id))
}

/**
 * 目录缓存的**原始引用**（不拷贝、不过滤）：聚合视图按它判「缓存换没换」。
 *
 * providers.js 每次 fetchCustomProviders 都把 customItems 整份换新对象，所以
 * 引用相等 = 目录没变 = 聚合缓存仍有效；引用一变缓存即失效重建。这是聚合视图
 * 唯一可靠的失效信号 —— 记录内容是运行期数据，逐条比对既贵又漏（新增 / 删除
 * 家、改模型清单都会换引用，全都该重建）。
 */
export function listSource(): readonly CustomProviderRecord[] {
  return shared().wbProviders?.customList?.() || []
}

/** 取一家（不存在返回 null —— 可能刚被别处删掉） */
export function record(id: string): CustomProviderRecord | null {
  return list().find(provider => provider.id === id) || null
}

/**
 * 记录 → 可提交的草稿（`{models, mappings}`）。
 *
 * 字段归一化与当年的 custom-models-modal 那份深拷贝同口径：缺省 enabled 视作开、
 * reasoning 视作空串；同名映射并入默认绑定后从 mappings 里剔除（见文件头）。
 * 每次提交都从**目录缓存的当前值**重建，所以本函数是幂等的：连点两次开关，第二次读到
 * 的就是第一次提交后的值。
 */
type DraftModel = {
  id: string
  enabled: boolean
  reasoning: string
  serviceTier?: CustomServiceTier
  protocol?: CustomProtocolValue
  imagesEditStyle?: ImagesEditStyle
  capabilities?: Record<string, number | boolean | string[]>
}
type DraftMapping = {
  alias: string
  target: string
  enabled: boolean
  reasoning: string
  serviceTier?: CustomServiceTier
}

/**
 * 记录条目的能力位 → 可提交的稀疏对象（空表给 `undefined`：整表提交里不带
 * 这个键，与后端「空表不落键」的口径一致）。
 */
function sparseCapabilities(value: unknown): Record<string, number | boolean | string[]> | undefined {
  const normalized = normalizeCapabilities(value)
  const result: Record<string, number | boolean | string[]> = {}
  for (const key of CAPABILITY_KEYS) {
    const item = normalized[key]
    if (typeof item === 'number' || typeof item === 'boolean') result[key] = item
  }
  if (value && typeof value === 'object') {
    const rawLevels = (value as Record<string, unknown>)[REASONING_LEVELS_KEY]
    const levels = normalizeReasoningLevels(rawLevels)
    if (levels !== null) result[REASONING_LEVELS_KEY] = levels
  }
  return Object.keys(result).length ? result : undefined
}

function draftOf(provider: CustomProviderRecord | null): { models: DraftModel[]; mappings: DraftMapping[] } {
  const models = (Array.isArray(provider?.models) ? provider.models : [])
    .map(model => {
      const draft: DraftModel = {
        id: String(model?.id ?? '').trim(),
        enabled: model?.enabled !== false,
        reasoning: typeof model?.reasoning === 'string' ? model.reasoning : '',
      }
      const serviceTier = normalizeCustomServiceTier(model?.serviceTier)
      if (serviceTier) draft.serviceTier = serviceTier
      const protocol = normalizeCustomProtocol(model?.protocol)
      if (protocol) draft.protocol = protocol
      const editStyle = normalizeOptionalImagesEditStyle(model?.imagesEditStyle)
      if (editStyle) draft.imagesEditStyle = editStyle
      // 能力位覆盖**必须原样带回**：整表替换的语义下，草稿漏了它，用户填过的
      // 能力就会被一次「切开关」的提交顺手清掉
      draft.capabilities = sparseCapabilities(model?.capabilities)
      return draft
    })
    .filter(model => model.id)
  const mappings = (Array.isArray(provider?.mappings) ? provider.mappings : [])
    .map(mapping => {
      const draft: DraftMapping = {
        alias: String(mapping?.alias ?? '').trim(),
        target: String(mapping?.target ?? '').trim(),
        enabled: mapping?.enabled !== false,
        reasoning: typeof mapping?.reasoning === 'string' ? mapping.reasoning : '',
      }
      const serviceTier = normalizeCustomServiceTier(mapping?.serviceTier)
      if (serviceTier) draft.serviceTier = serviceTier
      return draft
    })
    .filter(mapping => mapping.alias && mapping.target)

  for (const model of models) {
    const legacy = mappings.find(mapping => exact(mapping.alias, model.id) && same(mapping.target, model.id))
    if (!legacy) continue
    model.enabled = model.enabled && legacy.enabled
    model.reasoning = legacy.reasoning || model.reasoning
    if (legacy.serviceTier) model.serviceTier = legacy.serviceTier
  }
  const cleaned = mappings.filter(mapping =>
    !models.some(model => exact(mapping.alias, model.id) && same(mapping.target, model.id)))
  normalizeModelBindingStates(models, cleaned)
  return { models, mappings: cleaned }
}

/**
 * 目录记录 → 表格同形数据。返回 `null` = 这家已不存在（被别处删掉了）。
 *
 * 形状与后端 `catalog::manage_view` 逐字对齐，模型管理页的渲染只认这些字段：
 *   · models: `{id, name, provider, providerLabel, source, enabled, aliases,
 *     capabilities, capOverrides}`
 *     —— 自定义家没有倍率与来源概念，`source` 留空串（选中自定义家时那两列本来就按
 *     视图隐藏，见 models-page 的 visibleColumns）；能力位是**记录自带**的稀疏表，
 *     `capOverrides` 恒空（没有「上游原值」这回事，见 `setCapabilities`）；
 *   · mappings: `{alias, target, provider, enabled, reasoning, isDefault, dangling, carried}`
 *     —— 默认绑定（alias == target）由模型行现造，与内置家一致。
 */
export function buildView(id: string): { models: ManageModel[]; mappings: ManageMapping[] } | null {
  const provider = record(id)
  if (!provider) return null
  const draft = draftOf(provider)
  const name = provider.name || id
  const providerProtocol = normalizeCustomProtocol(provider.protocol) || 'chat_completions'
  const providerImagesEditStyle = defaultProviderImagesEditStyle(provider)
  const rawById = new Map<string, CustomProviderModelRecord>()
  for (const item of Array.isArray(provider.models) ? provider.models : []) {
    const key = norm(item?.id)
    if (key && !rawById.has(key)) rawById.set(key, item)
  }
  const models: ManageModel[] = []
  const mappings: ManageMapping[] = []
  for (const model of draft.models) {
    const raw = rawById.get(norm(model.id))
    const effectiveProtocol = effectiveModelProtocol(provider, model.id, model.protocol)
    const fallbackOverrides = Object.keys(model.capabilities || {})
    models.push({
      id: model.id,
      name: '',
      provider: id,
      providerLabel: name,
      source: '',
      kind: effectiveProtocol === 'images' || effectiveProtocol === 'images_edits'
        ? 'image'
        : effectiveProtocol === 'embeddings'
          ? 'embedding'
          : effectiveProtocol === 'rerank'
            ? 'rerank'
            : (effectiveProtocol === 'tts' || effectiveProtocol === 'gemini_tts')
              ? 'speech'
              : effectiveProtocol === 'transcription'
                ? 'transcription'
                : (effectiveProtocol === 'decisions' || effectiveProtocol === 'systemone')
                  ? 'decision'
                  : (typeof raw?.kind === 'string' ? raw.kind : undefined),
      output_modalities: effectiveProtocol === 'images' || effectiveProtocol === 'images_edits'
        ? ['image']
        : undefined,
      // images_edits 只改图：标成可生图会让模型列表与生图入口都以为它能出图。
      supports_image_generation: effectiveProtocol === 'images',
      supports_image_editing: effectiveProtocol === 'images' || effectiveProtocol === 'images_edits',
      supports_embeddings: effectiveProtocol === 'embeddings',
      supports_rerank: effectiveProtocol === 'rerank',
      supports_decisions: effectiveProtocol === 'decisions' || effectiveProtocol === 'systemone',
      enabled: model.enabled,
      aliases: [],
      protocol: model.protocol || '',
      effectiveProtocol,
      providerProtocol,
      imagesEditStyle: model.imagesEditStyle || '',
      effectiveImagesEditStyle: effectiveModelImagesEditStyle(provider, model.imagesEditStyle),
      providerImagesEditStyle,
      // 优先使用后端叠加 models.dev 与用户覆盖后的只读字段；兼容旧版后端时回落到用户填写的稀疏表
      capabilities: raw?.effectiveCapabilities ?? (model.capabilities || {}),
      capOverrides: Array.isArray(raw?.capOverrides) ? raw.capOverrides : fallbackOverrides,
      capSources: raw?.capSources,
      reasoningLevels: raw?.reasoningLevels,
      reasoningDefaultLevel: raw?.reasoningDefaultLevel,
      reasoningFixedLevel: raw?.reasoningFixedLevel,
      reasoningBindingSupported: raw?.reasoningBindingSupported,
      reasoningSource: raw?.reasoningSource,
      modelsDevCanonical: raw?.modelsDevCanonical,
      modelsDevLevelsProvider: raw?.modelsDevLevelsProvider,
      pricing: raw?.pricing ?? null,
    })
    mappings.push({
      alias: model.id,
      target: model.id,
      provider: id,
      enabled: model.enabled,
      reasoning: model.reasoning,
      serviceTier: model.serviceTier || '',
      isDefault: true,
      dangling: false,
      carried: true,
    })
  }
  for (const mapping of draft.mappings) {
    const row = models.find(model => same(model.id, mapping.target))
    mappings.push({
      alias: mapping.alias,
      target: mapping.target,
      provider: id,
      enabled: mapping.enabled,
      reasoning: mapping.reasoning,
      serviceTier: mapping.serviceTier || '',
      isDefault: false,
      // 目标不在清单里 = 这条映射挂不到任何一行（表格底部的「未挂载」分组）。
      // 自定义家不该出现这种条目（移除模型会连带删映射），但手改过的数据文件或早期
      // 版本可能留下它 —— 照实列出来，比让用户找不到它强。
      dangling: !row,
      carried: Boolean(row),
    })
    if (row) row.aliases.push(mapping.alias)
  }
  return { models, mappings }
}

/* ─── 写入 ───────────────────────────────────── */

/**
 * 提交入口：读当前记录 → 交给 `mutate` 改草稿 → 整表提交 → 刷新目录缓存。
 * `mutate` 的返回值原样透传给调用方（用于拼 toast 文案）。
 */
const writes = new Map<string, Promise<unknown>>()

function submit<T>(id: string, mutate: (draft: ReturnType<typeof draftOf>) => T): Promise<T> {
  const previous = writes.get(id) || Promise.resolve()
  const next = previous.catch(() => undefined).then(() => submitNow(id, mutate))
  writes.set(id, next)
  void next.then(() => { if (writes.get(id) === next) writes.delete(id) }, () => { if (writes.get(id) === next) writes.delete(id) })
  return next
}

async function submitNow<T>(id: string, mutate: (draft: ReturnType<typeof draftOf>) => T): Promise<T> {
  const providers = shared().wbProviders
  if (!providers?.customRequest) throw new Error(t('目录模块未就绪'))
  const provider = record(id)
  if (!provider) throw new Error(t('该自定义提供商已不存在（可能已被删除），请刷新后重试'))
  const draft = draftOf(provider)
  const result = mutate(draft)
  const saved = await providers.customRequest('POST', '/api/custom-providers/models', {
    providerId: id,
    models: draft.models,
    mappings: draft.mappings,
  })
  if (!saved?.provider || saved.provider.id !== id) throw new Error(t('网关未返回保存后的提供商记录'))
  if (providers.absorbCustom) providers.absorbCustom(saved.provider)
  else await providers.refreshCustom?.()
  return result
}

/**
 * 一条绑定的开关 / 思考等级 —— 内置家那两个调用点（chip 开关、等级弹窗）的自定义家实现，
 * 语义逐条对齐：
 *   · `alias == target` 且清单里有这个模型 = **默认绑定**：改模型自己的字段；
 *   · 否则按 (alias, target) 找已有映射，找到就改、找不到就**新增**（添加映射）；
 *   · `patch.enabled === false` 且映射不存在 = 调用方在关一条不存在的映射，报错。
 *
 * `patch` 里没给的字段保持现值（与后端「三态」协议同一取向：不带 = 不改）。
 */
export async function setBinding(id: string, alias: string, target: string, patch: BindingPatch = {}): Promise<void> {
  const { enabled, reasoning, serviceTier, create } = patch
  const applyTier = (entry: { serviceTier?: CustomServiceTier }, raw: string | undefined) => {
    if (raw === undefined) return
    const normalized = normalizeCustomServiceTier(raw)
    if (normalized) entry.serviceTier = normalized
    else delete entry.serviceTier
  }
  await submit(id, draft => {
    const targetModel = draft.models.find(item => same(item.id, target))
    const canonicalTarget = targetModel ? targetModel.id : target
    const isDefault = exact(alias, canonicalTarget)
    const existing = draft.mappings.find(item => exact(item.alias, alias) && same(item.target, canonicalTarget))
    if (create && (isDefault || existing)) {
      throw new Error(t('模型 ID「{id}」已绑定到此上游模型，请直接使用已有绑定', { id: alias }))
    }
    if (!existing && create === false && !isDefault) {
      throw new Error(t('映射「{alias} → {target}」不存在', { alias, target }))
    }
    if (isDefault) {
      if (!targetModel) throw new Error(t('该提供商的清单里没有模型「{name}」', { name: target }))
      if (enabled === true) disableOtherModelBindings(draft.models, draft.mappings, alias, canonicalTarget)
      if (enabled !== undefined) targetModel.enabled = enabled
      if (reasoning !== undefined) targetModel.reasoning = String(reasoning ?? '')
      applyTier(targetModel, serviceTier)
      return null
    }
    if (existing) {
      if (enabled === true) disableOtherModelBindings(draft.models, draft.mappings, alias, canonicalTarget)
      if (enabled !== undefined) existing.enabled = enabled
      if (reasoning !== undefined) existing.reasoning = String(reasoning ?? '')
      applyTier(existing, serviceTier)
      return null
    }
    if (enabled === false) throw new Error(t('映射「{alias} → {target}」不存在', { alias, target }))
    if (!targetModel) {
      throw new Error(t('该提供商的清单里没有模型「{name}」', { name: target }))
    }
    if (activeModelBindings(draft.models, draft.mappings, alias, canonicalTarget).length) {
      throw new Error(t('模型 ID「{id}」在该提供商已有启用绑定，请先关闭它再添加', { id: alias }))
    }
    disableOtherModelBindings(draft.models, draft.mappings, alias, canonicalTarget)
    const created: DraftMapping = { alias, target: canonicalTarget, enabled: enabled ?? true, reasoning: String(reasoning ?? '') }
    applyTier(created, serviceTier)
    draft.mappings.push(created)
    return null
  })
}

/** 删除一条映射（默认绑定不可删 —— 界面上它没有删除按钮） */
export async function removeMapping(id: string, alias: string, target: string): Promise<void> {
  await submit(id, draft => {
    // 默认绑定（alias 与模型原始 ID 大小写完全一致）跟着模型行存在：模型还在，只能关不能删；
    // 仅大小写不同的别名（如 `kimi-k3 → Kimi-K3`）是独立映射，可以删除。
    // 模型已经不在了时它没有开关可点 —— 与内置家同一口径，放行删除。
    const targetModel = draft.models.find(model => same(model.id, target))
    if (targetModel && exact(alias, targetModel.id)) {
      throw new Error(t('原始 ID 的默认绑定不能删除，请关闭它的开关'))
    }
    const before = draft.mappings.length
    draft.mappings = draft.mappings.filter(item => !(exact(item.alias, alias) && same(item.target, target)))
    if (draft.mappings.length === before) throw new Error(t('映射「{alias} → {target}」不存在', { alias, target }))
    return null
  })
}

/** 登记一个模型（手动添加走它，判重口径与内置家一致） */
export async function addModel(
  id: string,
  modelId: string,
  protocol?: string,
  imagesEditStyle?: string,
): Promise<void> {
  const value = String(modelId ?? '').trim()
  if (!value) throw new Error(t('请填写模型 ID'))
  await submit(id, draft => {
    if (draft.models.some(model => same(model.id, value))) {
      throw new Error(t('模型「{name}」已存在（忽略大小写判重）', { name: value }))
    }
    if (activeModelBindings(draft.models, draft.mappings, value, value).length) {
      throw new Error(t('模型 ID「{id}」在该提供商已有启用绑定，请先关闭它再添加', { id: value }))
    }
    const provider = record(id)
    const resolvedProtocol = normalizeCustomProtocol(protocol) || inferOpencodeGoProtocol(provider, value)
    const resolvedEditStyle = normalizeOptionalImagesEditStyle(imagesEditStyle)
    draft.models.push({
      id: value,
      enabled: true,
      reasoning: '',
      ...(resolvedProtocol ? { protocol: resolvedProtocol } : {}),
      ...(resolvedEditStyle ? { imagesEditStyle: resolvedEditStyle } : {}),
    })
    return null
  })
}

/**
 * 批量登记（「获取模型」弹窗的导入按钮）：已存在的跳过，返回实际新增条数。
 * 与 `fetchModels` 的差别只在**来源** —— 那个是服务端代拉上游后全量并入，这个是用户
 * 在弹窗里逐个勾出来的子集。
 */
export async function addModels(id: string, modelIds: readonly unknown[]): Promise<number> {
  const values = (Array.isArray(modelIds) ? modelIds : [])
    .map(value => String(value ?? '').trim())
    .filter(Boolean)
  if (!values.length) throw new Error(t('没有选中任何模型'))
  return submit(id, draft => {
    const provider = record(id)
    let added = 0
    for (const value of values) {
      if (draft.models.some(model => same(model.id, value))) continue
      if (activeModelBindings(draft.models, draft.mappings, value, value).length) {
        throw new Error(t('模型 ID「{id}」在该提供商已有启用绑定，请先关闭它再添加', { id: value }))
      }
      const inferred = inferOpencodeGoProtocol(provider, value)
      draft.models.push({
        id: value,
        enabled: true,
        reasoning: '',
        ...(inferred ? { protocol: inferred } : {}),
      })
      added++
    }
    return added
  })
}

/** 设置或清除单个自定义提供商模型的请求协议（空串 / null = 跟随提供商默认） */
export async function setModelProtocol(id: string, modelId: string, protocol: string | null): Promise<void> {
  await submit(id, draft => {
    const model = draft.models.find(item => same(item.id, modelId))
    if (!model) throw new Error(t('该提供商的清单里没有模型「{name}」', { name: modelId }))
    const normalized = normalizeCustomProtocol(protocol)
    if (normalized) model.protocol = normalized
    else delete model.protocol
    return null
  })
}

/** 设置或清除单个自定义提供商模型的图片编辑格式（空串 / null = 跟随提供商默认） */
export async function setModelImagesEditStyle(
  id: string,
  modelId: string,
  imagesEditStyle: string | null,
): Promise<void> {
  await submit(id, draft => {
    const model = draft.models.find(item => same(item.id, modelId))
    if (!model) throw new Error(t('该提供商的清单里没有模型「{name}」', { name: modelId }))
    const normalized = normalizeOptionalImagesEditStyle(imagesEditStyle)
    if (normalized) model.imagesEditStyle = normalized
    else delete model.imagesEditStyle
    return null
  })
}

/**
 * 覆盖某条模型的能力位（自定义家的实现；内置家走 `writeCapabilities` 的
 * `POST /api/models/capabilities`）。
 *
 * 自定义家的能力存在**提供商记录的 models[] 条目**里（与启停 / 思考等级同一处
 * 存储），于是写入照那条既有路径：读当前记录 → 改这一条的字段 → 整表提交。
 * `patch` 的三态与后端一致：键缺失 = 不改、`null` = 清除这一项、有值 = 覆盖；
 * 清到一项不剩时整份 capabilities 键一并摘掉（与后端「空表不落键」同一口径）。
 */
export async function setCapabilities(
  id: string,
  modelId: string,
  patch: Record<string, CapabilityPatchValue>,
): Promise<void> {
  await submit(id, draft => {
    const model = draft.models.find(item => same(item.id, modelId))
    if (!model) throw new Error(t('该提供商的清单里没有模型「{name}」', { name: modelId }))
    const next: Record<string, number | boolean | string[]> = { ...(model.capabilities || {}) }
    for (const [key, value] of Object.entries(patch)) {
      if (value === null || value === undefined) delete next[key]
      else next[key] = value
    }
    model.capabilities = Object.keys(next).length ? next : undefined
    return null
  })
}

/** 移除一个模型：连带删掉 target 指向它的映射，返回删了几条（用于 toast） */
export async function removeModel(id: string, modelId: string): Promise<{ removedMappings: number }> {
  return submit(id, draft => {
    if (!draft.models.some(model => same(model.id, modelId))) {
      throw new Error(t('该提供商的清单里没有模型「{name}」', { name: modelId }))
    }
    const before = draft.mappings.length
    draft.mappings = draft.mappings.filter(mapping => !same(mapping.target, modelId))
    const removedMappings = before - draft.mappings.length
    draft.models = draft.models.filter(model => !same(model.id, modelId))
    return { removedMappings }
  })
}

/** 批量移除模型（如「获取模型」弹窗清理失效模型）：一次整表提交完成，连带删掉指向它们的映射。 */
export async function removeModels(
  id: string,
  modelIds: readonly unknown[],
): Promise<{ removed: number; removedMappings: number }> {
  const keys = new Set(
    (Array.isArray(modelIds) ? modelIds : [])
      .map(value => norm(value))
      .filter(Boolean),
  )
  if (!keys.size) return { removed: 0, removedMappings: 0 }
  return submit(id, draft => {
    const beforeModels = draft.models.length
    const beforeMappings = draft.mappings.length
    draft.models = draft.models.filter(model => !keys.has(norm(model.id)))
    draft.mappings = draft.mappings.filter(mapping => !keys.has(norm(mapping.target)))
    return {
      removed: beforeModels - draft.models.length,
      removedMappings: beforeMappings - draft.mappings.length,
    }
  })
}

/**
 * 从上游拉清单并并入（对应内置家的「刷新模型清单」）：服务端代拉、不落盘，已存在的 id
 * 跳过（忽略大小写），只提交新增的那些。
 */
export async function fetchModels(id: string): Promise<{ total: number; added: number }> {
  const providers = shared().wbProviders
  if (!providers?.customRequest) throw new Error(t('目录模块未就绪'))
  const data = await providers.customRequest('POST', '/api/custom-providers/fetch-models', { providerId: id })
  const ids = (Array.isArray(data?.models) ? data.models : [])
    .map(value => String(value ?? '').trim())
    .filter(Boolean)
  const added = await submit(id, draft => {
    const provider = record(id)
    let count = 0
    for (const value of ids) {
      if (draft.models.some(model => same(model.id, value))) continue
      if (activeModelBindings(draft.models, draft.mappings, value, value).length) {
        throw new Error(t('模型 ID「{id}」在该提供商已有启用绑定，请先关闭它再添加', { id: value }))
      }
      const inferred = inferOpencodeGoProtocol(provider, value)
      draft.models.push({
        id: value,
        enabled: true,
        reasoning: '',
        ...(inferred ? { protocol: inferred } : {}),
      })
      count++
    }
    return count
  })
  return { total: ids.length, added: Number(added) || 0 }
}

/* ─── 对外契约：window.wbModelsCustom ───────────── */

export type CustomSourceApi = {
  isCustom: typeof isCustom
  list: typeof list
  listSource: typeof listSource
  record: typeof record
  buildView: typeof buildView
  setBinding: typeof setBinding
  removeMapping: typeof removeMapping
  addModel: typeof addModel
  addModels: typeof addModels
  setModelProtocol: typeof setModelProtocol
  setModelImagesEditStyle: typeof setModelImagesEditStyle
  removeModel: typeof removeModel
  removeModels: typeof removeModels
  setCapabilities: typeof setCapabilities
  fetchModels: typeof fetchModels
}

/**
 * 仍然挂到 window 上：**不是**只被本页用 ——
 * `ui-islands/src/islands/models-fetch-modal.tsx` 的「导入选中的 N 个模型」直接调
 * `wbModelsCustom.addModels(providerId, values)`（grep 结果见交付说明）。整份接口逐字
 * 保留（含本页当前没调到的 fetchModels），免得别处再引用时静默失效。
 *
 * 刻意不写 `declare global`：这些是多个岛共用的桥，各岛各 declare 一份会因同名属性
 * 类型不一致直接报 TS2717（并行迁移时必然互相撞车）。
 */
shared().wbModelsCustom = {
  isCustom,
  list,
  listSource,
  record,
  buildView,
  setBinding,
  removeMapping,
  addModel,
  addModels,
  setModelProtocol,
  setModelImagesEditStyle,
  removeModel,
  removeModels,
  setCapabilities,
  fetchModels,
}
