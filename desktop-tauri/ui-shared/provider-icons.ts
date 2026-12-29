export const BUILTIN_PROVIDER_ICONS: Readonly<Record<string, string>> = {
  workbuddy: 'assets/providers/workbuddy.png',
  'workbuddy-intl': 'assets/providers/workbuddy.png',
  raccoon: 'assets/providers/raccoon.png',
  catpaw: 'assets/providers/catpaw.png',
  autoclaw: 'assets/providers/autoclaw.png',
  'autoclaw-intl': 'assets/providers/autoclaw.png',
  qoder: 'assets/providers/qoder.png',
  'qoder-intl': 'assets/providers/qoder.png',
  cline: 'assets/providers/cline.png',
  'cline-free': 'assets/providers/cline.png',
  'cline-pass': 'assets/providers/cline.png',
  accio: 'assets/providers/accio.png',
  'accio-cn': 'assets/providers/accio.png',
  'accio-intl': 'assets/providers/accio.png',
  zcode: 'assets/providers/zcode.png',
  'zcode-intl': 'assets/providers/zcode.png',
  codearts: 'assets/providers/codearts.png',
  'codearts-cn': 'assets/providers/codearts.png',
  trae: 'assets/providers/trae.png',
  'trae-cn': 'assets/providers/trae.png',
  'trae-global': 'assets/providers/trae.png',
  'trae-intl': 'assets/providers/trae.png',
  loomy: 'assets/providers/loomy.png',
  kuku: 'assets/providers/kuku.png',
  monkeycode: 'assets/providers/monkeycode.png',
  'monkeycode-intl': 'assets/providers/monkeycode.png',
  commandcode: 'assets/providers/commandcode.png',
  antigravity: 'assets/providers/antigravity.png',
  'agy-cli': 'assets/providers/antigravity.png',
  officeace: 'assets/providers/officeace.png',
  orcaterm: 'assets/providers/orcaterm.png',
  chatglm: 'assets/providers/chatglm.png',
  'deepseek-web': 'assets/providers/deepseek.png',
  tabbit: 'assets/providers/tabbit.png',
  'tabbit-intl': 'assets/providers/tabbit.png',
  modelscope: 'assets/providers/modelscope.png',
  'modelscope-intl': 'assets/providers/modelscope.png',
  atomcode: 'assets/providers/atomcode.png',
  lobsterai: 'assets/providers/lobsterai.png',
  doubaowork: 'assets/providers/doubaowork.png',
  cursor: 'assets/providers/cursor.svg',
  kiro: 'assets/providers/kiro.svg',
  astudio: 'assets/providers/astudio.png',
  quwork: 'assets/providers/quwork.png',
  devin: 'assets/providers/devin.svg',
  factory: 'assets/providers/factory.svg',
  zed: 'assets/providers/zed.svg',
  grok: 'assets/providers/grok.svg',
  'minimax-code': 'assets/providers/minimax-code.svg',
  'minimax-code-global': 'assets/providers/minimax-code.svg',
  qwenwork: 'assets/providers/qwenwork.svg',
  'qwenwork-intl': 'assets/providers/qwenwork.svg',
  'qwenwork-enterprise': 'assets/providers/qwenwork.svg',
  'kimi-work': 'assets/providers/kimi-work.svg',
  opendesign: 'assets/providers/opendesign.svg',
  'nous-portal': 'assets/providers/nous-portal.svg',
  'claude-subscription': 'assets/providers/anthropic.png',
  'codex-subscription': 'assets/providers/openai.png',
  'chatgpt-subscription': 'assets/providers/openai.png',
  'copilot-subscription': 'assets/providers/copilot.svg',
  'gemini-subscription': 'assets/providers/gemini-cli.svg',
  'opencode-go': 'assets/providers/opencode-go.png',
  'opencode-zen': 'assets/providers/opencode-zen.png',
  openrouter: 'assets/providers/openrouter.png',
  deepseek: 'assets/providers/deepseek.png',
  openai: 'assets/providers/openai.png',
  anthropic: 'assets/providers/anthropic.png',
  gemini: 'assets/providers/gemini-color.svg',
  glm: 'assets/providers/glm.png',
  'glm-cn': 'assets/providers/glm-cn.png',
  minimax: 'assets/providers/minimax.png',
  'minimax-cn': 'assets/providers/minimax-cn.png',
  kimi: 'assets/providers/kimi.svg',
  'kimi-code': 'assets/providers/kimi.svg',
  siliconflow: 'assets/providers/siliconflow.png',
  'siliconflow-cn': 'assets/providers/siliconflow.png',
  'vertex-ai': 'assets/providers/vertex-ai.svg',
  'cloudflare-ai': 'assets/providers/cloudflare.svg',
  'cloudflare-gateway': 'assets/providers/cloudflare.svg',
  'volcengine-ark': 'assets/providers/volcengine-ark.png',
  'volcengine-ark-payg': 'assets/providers/volcengine-ark.png',
  'dashscope-cn': 'assets/providers/alicode.png',
  'step-plan-cn': 'assets/providers/stepfun-color.svg',
  'step-plan': 'assets/providers/stepfun-color.svg',
  'vercel-ai': 'assets/providers/vercel.svg',
  'modelscope-api': 'assets/providers/modelscope.png',
  'xfyun-spark': 'assets/providers/xfyun-spark.svg',
  'huawei-maas': 'assets/providers/huawei-maas.svg',
  'gitee-ai': 'assets/providers/gitee-ai.svg',
  'infini-ai': 'assets/providers/infini-ai.svg',
  '302ai': 'assets/providers/302ai.svg',
  zenmux: 'assets/providers/zenmux.svg',
}

// 只使用网关已校验的缓存文件，不让插件元数据变成浏览器的任意外链请求。
export function cachedPluginIconPath(value: unknown): string {
  return typeof value === 'string' && /^\/plugins\/script-icons\/[a-f0-9]{64}\.(png|jpg|gif|webp|ico|svg)$/.test(value) ? value : ''
}

export function cachedPackIconPath(value: unknown): string {
  return typeof value === 'string' && /^\/plugins\/pack-icons\/[a-f0-9]{64}\.(png|jpg|webp|svg)$/.test(value) ? value : ''
}

export function resolvePluginIconSrc(value: unknown, resolvePath: (path: string) => string): string | undefined {
  const cached = cachedPackIconPath(value) || cachedPluginIconPath(value)
  if (cached) return resolvePath(cached)
  if (typeof value === 'string' && value.length <= Math.ceil(2 * 1024 * 1024 / 3) * 4 + 64
    && /^data:image\/(png|jpeg|webp|svg\+xml);base64,[A-Za-z0-9+/]+={0,2}$/.test(value)) {
    return value
  }
  return undefined
}

export function cachedProviderIconPath(icons: unknown, provider: string): string {
  if (!provider || !icons || typeof icons !== 'object' || Array.isArray(icons)) return ''
  return cachedPluginIconPath((icons as Record<string, unknown>)[provider])
}

export function providerIconSource(icons: unknown, provider: string, resolvePath: (path: string) => string): string {
  const path = cachedProviderIconPath(icons, provider)
  if (path) return resolvePath(path)
  if (!provider || !icons || typeof icons !== 'object' || Array.isArray(icons)) return ''
  const value = (icons as Record<string, unknown>)[provider]
  return resolvePluginIconSrc(value, resolvePath) || ''
}

export type ScriptIconProviderRef = string | { id: string }

function lookupBuiltinProviderIcon(rawId: string): string | undefined {
  const normalized = rawId.trim().toLowerCase()
  if (!normalized) return undefined
  const direct = BUILTIN_PROVIDER_ICONS[normalized]
  if (direct) return direct

  const candidates = new Set<string>()
  const add = (value: string) => {
    const trimmed = value.trim()
    if (trimmed && trimmed !== normalized) candidates.add(trimmed)
  }

  let base = normalized.replace(/-plugin(?:-[0-9a-f]{12})?$/, '')
  if (base.startsWith('magpie-custom-')) base = base.slice('magpie-custom-'.length)
  else if (base.startsWith('magpie-')) base = base.slice('magpie-'.length)
  add(base)

  const withoutAi = base.replace(/-ai$/, '')
  add(withoutAi)

  for (const variant of [normalized, base, withoutAi]) {
    add(variant.replace(/-(cn|global|intl)$/, ''))
  }

  for (const candidate of candidates) {
    const hit = BUILTIN_PROVIDER_ICONS[candidate]
    if (hit) return hit
  }
  return undefined
}

/**
 * 解析脚本插件（社区插件）图标地址：
 * 1. 优先使用网关已下载缓存的官方图标（走 resolvePath 拼接网关地址）；
 * 2. 若图标下载失败或缺失，则按插件提供的渠道 id 依次回退到前端内置渠道图标。
 */
export function resolveScriptPluginIconSrc(
  value: unknown,
  providers: ReadonlyArray<ScriptIconProviderRef> | null | undefined,
  resolvePath: (path: string) => string,
): string | undefined {
  const cached = cachedPluginIconPath(value)
  if (cached) return resolvePath(cached)
  if (!providers?.length) return undefined
  for (const item of providers) {
    const id = typeof item === 'string' ? item : item?.id
    if (typeof id !== 'string' || !id.trim()) continue
    const fallback = lookupBuiltinProviderIcon(id)
    if (fallback) return fallback
  }
  return undefined
}
