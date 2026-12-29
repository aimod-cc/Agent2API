export const BUILTIN_PROVIDER_ICONS: Readonly<Record<string, string>> = {
  workbuddy: 'assets/providers/workbuddy.png',
  'workbuddy-intl': 'assets/providers/workbuddy.png',
  raccoon: 'assets/providers/raccoon.png',
  catpaw: 'assets/providers/catpaw.png',
  autoclaw: 'assets/providers/autoclaw.png',
  'autoclaw-intl': 'assets/providers/autoclaw.png',
  qoder: 'assets/providers/qoder.png',
  'qoder-intl': 'assets/providers/qoder.png',
  'opencode-go': 'assets/providers/opencode-go.png',
  cline: 'assets/providers/cline.png',
  'cline-free': 'assets/providers/cline.png',
  'cline-pass': 'assets/providers/cline.png',
  accio: 'assets/providers/accio.png',
  'accio-cn': 'assets/providers/accio.png',
  'accio-intl': 'assets/providers/accio.png',
  zcode: 'assets/providers/zcode.png',
  'zcode-intl': 'assets/providers/zcode.png',
  codearts: 'assets/providers/codearts.png',
  'codearts-plugin': 'assets/providers/codearts.png',
  trae: 'assets/providers/trae.png',
  // 脚本插件声明的渠道常按国内 / 国际版拆成两个 id，图标是同一张。
  'trae-cn': 'assets/providers/trae.png',
  'trae-global': 'assets/providers/trae.png',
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

// ── 脚本插件卡片图标兜底 ──────────────────────────────────────────────
//
// 脚本插件（Magpie 社区插件）的图标由网关下载后缓存，但**下载源可能不可达**：
// 图标地址指向 `raw.githubusercontent.com`，出网受限的部署（内网、机房、
// 只放行有限域名的网络）连不上，下载失败后进入退避重试，卡片就一直显示
// 首字母占位图。
//
// 这里不重复造图：脚本插件的 `providers[].id` 就是它提供的渠道 id，而渠道
// 图标表 `BUILTIN_PROVIDER_ICONS` 本来就带着这些渠道的品牌图。于是官方
// 图标缺失时按渠道 id 回退到内置图，官方图标存在时原样使用。
//
// 回退表**不硬编码**：直接读 `BUILTIN_PROVIDER_ICONS`，上游新增渠道图标
// 后这里自动跟上。

/** 冲突 id 的后缀：脚本插件的 provider 常带 `-plugin` / `-ai` 后缀。 */
const PROVIDER_ID_SUFFIXES = ['-plugin', '-ai']

/** 从冲突 id 里剥掉已知的冲突后缀，取最贴近内置表的名字。 */
function stripProviderConflictSuffix(id: string): string {
  for (const suffix of PROVIDER_ID_SUFFIXES) {
    if (id.length > suffix.length && id.endsWith(suffix)) return id.slice(0, id.length - suffix.length)
  }
  return id
}

/** 内置表里查一张渠道图；查不到返回空串。 */
function builtinProviderIcon(id: string): string {
  const direct = BUILTIN_PROVIDER_ICONS[id]
  if (direct) return direct
  const stripped = stripProviderConflictSuffix(id)
  if (stripped === id) return ''
  return BUILTIN_PROVIDER_ICONS[stripped] || ''
}

/** 脚本插件的 provider 列表（两种形状：对象数组与字符串数组）。 */
function scriptPluginProviderIds(providers: unknown): string[] {
  if (!Array.isArray(providers)) return []
  const ids: string[] = []
  for (const provider of providers) {
    if (typeof provider === 'string') {
      if (provider) ids.push(provider)
      continue
    }
    if (provider && typeof provider === 'object') {
      const id = (provider as { id?: unknown }).id
      if (typeof id === 'string' && id) ids.push(id)
    }
  }
  return ids
}

/**
 * 脚本插件卡片的图标来源：网关缓存图标优先，缺失时按渠道 id 回退内置图。
 *
 * - `value` 是网关给的 `icon` 字段，只有已校验的缓存路径才会被采用；
 * - `providers` 是这个插件提供的渠道 id 列表，取第一个能在内置表里查到图的；
 * - 都拿不到返回 `undefined`，调用方继续用首字母占位图。
 *
 * 桌面端与手机端共用这份解析：手机端目前没有插件管理页，但以后复用同一批
 * 卡片组件时不需要再补一次兜底。
 */
export function resolveScriptPluginIconSrc(
  value: unknown,
  providers: unknown,
  resolvePath: (path: string) => string,
): string | undefined {
  const cached = cachedPluginIconPath(value)
  if (cached) return resolvePath(cached)
  for (const id of scriptPluginProviderIds(providers)) {
    const icon = builtinProviderIcon(id)
    if (icon) return icon
  }
  return undefined
}
