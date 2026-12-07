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
  trae: 'assets/providers/trae.png',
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
