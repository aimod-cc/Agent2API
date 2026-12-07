import { t as rawT } from '../ui-kit/src/i18n'

export type CredentialFileShape = {
  field: string
  accept: string
  maxBytes: number
  binary: boolean
}

export type LoginPromptShape = {
  key: string
  type: 'text' | 'select'
  label: string
  placeholder?: string
  when?: { key: string; op: 'eq' | 'neq'; value: string }
}

export type LoginMethodShape<TPrompt extends LoginPromptShape = LoginPromptShape> = {
  type: string
  dynamicPrompts?: boolean
  file?: CredentialFileShape
  prompts: TPrompt[]
}

function t(key: string, params?: Record<string, string | number>): string {
  const out = rawT(key, params)
  if (!params || !out.includes('{')) return out
  return out.replace(/\{(\w+)\}/g, (whole, name: string) =>
    Object.hasOwn(params, name) ? String(params[name]) : whole)
}

export const ACCOUNT_FILE_FORMAT = 'agent2api-account'
export const ZCODE_SWITCH_SEALED_FORMAT = 'zsw-accounts-bundle'
export const ZCODE_SWITCH_BUNDLE_FORMAT = 'zcode-accounts-bundle'
export const NATIVE_TEXT_LIMIT = 262144
export const SOFTWARE_EXPORT_LIMIT = 16 * 1024 * 1024
export const MAX_SELECTED_FILES = 200
export const DEFAULT_CREDENTIAL_ACCEPT = '.json,.zsb,.info,.txt,.bin,.dsh'

export type CredentialUploadItem = {
  id: string
  name: string
  size: number
  text?: string
  base64?: string
  exportKind?: 'single' | 'multi'
  sealedKind?: 'zcode-switch'
  accountCount?: number
  detail?: string
}

export type SoftwareExportInfo = {
  kind: 'single' | 'multi'
  accountCount: number
  sealedKind?: 'zcode-switch'
  bundleKind?: 'zcode-switch'
}

export type EffectiveCredentialFile = CredentialFileShape & {
  /** 是否由插件元数据显式声明 `method.file`；false 代表从多行 JSON/凭据字段自动升级。 */
  declared: boolean
}

export type CredentialTextAnalysis =
  | { state: 'empty' }
  | { state: 'ok'; summary: string; accountCount: number }
  | { state: 'warn'; summary: string }
  | { state: 'plain'; summary: string }

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return Boolean(value && typeof value === 'object' && !Array.isArray(value))
}

function isSoftwareAccountRecord(value: unknown): boolean {
  if (!isPlainObject(value)) return false
  if (value.format === ACCOUNT_FILE_FORMAT) return true
  const hasId = typeof value.id === 'string' && value.id.trim().length > 0
  if (!hasId) return false
  return (typeof value.provider === 'string' && value.provider.trim().length > 0)
    || isPlainObject(value.pluginSecret)
    || typeof value.accessToken === 'string'
    || typeof value.refreshToken === 'string'
    || typeof value.apiKey === 'string'
}

function isZcodeSwitchSealedObject(value: Record<string, unknown>): boolean {
  if (value.format === ZCODE_SWITCH_SEALED_FORMAT) return true
  return isPlainObject(value.kdf)
    && isPlainObject(value.cipher)
    && value.cipher.algo === 'aes-256-gcm'
}

function isZcodeNativeCredentialObject(value: Record<string, unknown>): boolean {
  if (isPlainObject(value.credentials) && isZcodeNativeCredentialObject(value.credentials)) {
    return true
  }
  if (typeof value.zcodejwttoken === 'string' || typeof value['oauth:active_provider'] === 'string') {
    return true
  }
  if (Object.keys(value).some(key => key.startsWith('oauth:bigmodel:') || key.startsWith('oauth:zai:'))) {
    return true
  }
  const providers = isPlainObject(value.config) && isPlainObject(value.config.provider)
    ? value.config.provider
    : isPlainObject(value.provider)
      ? value.provider
      : undefined
  if (providers && Object.keys(providers).some(key => key.startsWith('builtin:bigmodel') || key.startsWith('builtin:zai'))) {
    return true
  }
  return false
}

export function inspectSoftwareExport(text: string): SoftwareExportInfo | undefined {
  const trimmed = text.trim()
  if (!trimmed || (trimmed[0] !== '{' && trimmed[0] !== '[')) return undefined
  let parsed: unknown
  try { parsed = JSON.parse(trimmed) } catch { return undefined }
  if (isPlainObject(parsed)) {
    if (isZcodeSwitchSealedObject(parsed)) {
      return { kind: 'multi', accountCount: 0, sealedKind: 'zcode-switch', bundleKind: 'zcode-switch' }
    }
    if (parsed.format === ZCODE_SWITCH_BUNDLE_FORMAT && Array.isArray(parsed.accounts)) {
      return { kind: 'multi', accountCount: parsed.accounts.length, bundleKind: 'zcode-switch' }
    }
    if (parsed.format === ACCOUNT_FILE_FORMAT) return { kind: 'single', accountCount: 1 }
    let root: Record<string, unknown> = parsed
    if (!Object.hasOwn(parsed, 'accounts') && !Object.hasOwn(parsed, 'provider')
      && isPlainObject(parsed.data) && Array.isArray(parsed.data.accounts)) {
      root = parsed.data
    }
    if (Array.isArray(root.accounts)) {
      return { kind: 'multi', accountCount: root.accounts.length }
    }
    return undefined
  }
  if (Array.isArray(parsed) && parsed.length > 0 && parsed.every(isSoftwareAccountRecord)) {
    return { kind: 'multi', accountCount: parsed.length }
  }
  return undefined
}

export function needsBundlePassword(uploads: CredentialUploadItem[], textValue: string): boolean {
  if (uploads.some(item => item.sealedKind === 'zcode-switch')) return true
  if (!uploads.length && textValue.trim()) {
    return inspectSoftwareExport(textValue)?.sealedKind === 'zcode-switch'
  }
  return false
}

export function multilineLoginPrompt(
  prompt: Pick<LoginPromptShape, 'key' | 'type' | 'label' | 'placeholder'>,
): boolean {
  if (prompt.type !== 'text') return false
  return /json|cookie|credential|private.?key|public.?key|pem|snapshot/i.test(prompt.key)
    || /JSON|Cookie|PEM/i.test(prompt.label)
    || Boolean(prompt.placeholder && /(?:auth\.json|\.json|\bJSON\b)/i.test(prompt.placeholder))
}

export function isKeyPairPemPrompt(prompt: Pick<LoginPromptShape, 'key' | 'label'>): boolean {
  return /private.?key|public.?key|pem/i.test(prompt.key) || /\bPEM\b/i.test(prompt.label)
}

/**
 * 解析当前登录方式的主凭据文件通道：
 * 1. 插件显式声明 `method.file` 时直接采用（`declared: true`，提交时保留原有 `authFileContent` / `authFileB64` 契约）；
 * 2. 未显式声明、但为 `api` 类型且含 JSON / Cookie / 凭据文本字段时，自动升级为统一粘贴 + 上传 + 多文件批量导入
 *    （`declared: false`，原生文件提交时落回 `inputs[field]`，软件导出文件走 `authFileContent`）。
 */
export function effectiveCredentialFile(method: LoginMethodShape | undefined): EffectiveCredentialFile | undefined {
  if (!method) return undefined
  if (method.file) {
    return { ...method.file, declared: true }
  }
  if (method.type !== 'api' || method.dynamicPrompts) return undefined
  const candidate = method.prompts.find(
    prompt => !prompt.when && multilineLoginPrompt(prompt) && !isKeyPairPemPrompt(prompt),
  )
  if (!candidate) return undefined
  return {
    field: candidate.key,
    accept: DEFAULT_CREDENTIAL_ACCEPT,
    maxBytes: NATIVE_TEXT_LIMIT,
    binary: false,
    declared: false,
  }
}

export function credentialInputMethod<T extends LoginMethodShape>(method: T, uploads?: CredentialUploadItem[]): T {
  const spec = effectiveCredentialFile(method)
  if (!spec || !uploads?.length) return method
  if (uploads.length > 1 || uploads[0]?.base64) {
    return { ...method, prompts: method.prompts.filter(prompt => prompt.key !== spec.field) }
  }
  return method
}

export function credentialFilePayloadForItem(
  method: LoginMethodShape,
  item: CredentialUploadItem | undefined,
  fields: Record<string, string>,
): Record<string, string> {
  const spec = effectiveCredentialFile(method)
  if (!spec) return {}
  if (item?.base64 && spec.binary) {
    return { authFileB64: item.base64, authFileName: item.name }
  }
  if (item?.exportKind && item.text !== undefined) {
    return item.name ? { authFileContent: item.text, authFileName: item.name } : { authFileContent: item.text }
  }
  const hasExtraFields = Object.entries(fields).some(
    ([key, value]) => key !== spec.field && key !== 'name' && value.trim(),
  )
  if (hasExtraFields) return {}
  if (item?.text !== undefined) {
    if (!spec.declared) return {}
    return item.name ? { authFileContent: item.text, authFileName: item.name } : { authFileContent: item.text }
  }
  const pasted = fields[spec.field]
  if (pasted && inspectSoftwareExport(pasted)) {
    return { authFileContent: pasted }
  }
  return {}
}

function jwtEmail(token: string): string {
  const part = token.split('.')[1]
  if (!part) return ''
  try {
    const normalized = part.replace(/-/g, '+').replace(/_/g, '/')
    const padded = normalized.padEnd(normalized.length + (4 - (normalized.length % 4)) % 4, '=')
    const decoded = JSON.parse(atob(padded)) as Record<string, unknown>
    return typeof decoded.email === 'string' ? decoded.email.trim() : ''
  } catch {
    return ''
  }
}

function extractCredentialIdentity(obj: Record<string, unknown>): string {
  const account = isPlainObject(obj.account) ? obj.account : undefined
  const candidates = [
    obj.id_token_email,
    obj.email,
    account?.email,
    account?.nickname,
    obj.nickname,
    obj.name,
    typeof obj.userId === 'string' && obj.userId.includes('@') ? obj.userId : '',
    typeof obj.id_token === 'string' ? jwtEmail(obj.id_token) : '',
  ]
  for (const item of candidates) {
    if (typeof item === 'string' && item.trim()) return item.trim()
  }
  return ''
}

export function analyzeCredentialText(raw: string): CredentialTextAnalysis {
  const trimmed = raw.trim()
  if (!trimmed) return { state: 'empty' }

  const softwareExport = inspectSoftwareExport(trimmed)
  if (softwareExport) {
    if (softwareExport.sealedKind === 'zcode-switch') {
      return {
        state: 'ok',
        summary: t('已识别 zcode-switch 加密导出包（.zsb），需输入口令解密'),
        accountCount: 1,
      }
    }
    if (softwareExport.kind === 'multi') {
      return {
        state: 'ok',
        summary: softwareExport.bundleKind === 'zcode-switch'
          ? t('已识别 zcode-switch 账号包 · 含 {count} 个账号', { count: softwareExport.accountCount })
          : t('已识别多账号导出 · 含 {count} 个账号', { count: softwareExport.accountCount }),
        accountCount: softwareExport.accountCount,
      }
    }
    let detail = ''
    try {
      const parsed = JSON.parse(trimmed) as unknown
      if (isPlainObject(parsed)) detail = extractCredentialIdentity(parsed)
    } catch { /* ignore */ }
    return {
      state: 'ok',
      summary: detail
        ? t('已识别导出账号 · {detail}', { detail })
        : t('已识别本软件导出的单账号 JSON'),
      accountCount: 1,
    }
  }

  if (trimmed.startsWith('1//')) {
    return { state: 'ok', summary: t('已识别 Google Refresh Token'), accountCount: 1 }
  }

  if (trimmed.startsWith('-----BEGIN ')) {
    return { state: 'ok', summary: t('已识别 PEM 密钥内容'), accountCount: 1 }
  }

  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      const parsed = JSON.parse(trimmed) as unknown
      if (Array.isArray(parsed)) {
        if (parsed.length > 0) {
          return {
            state: 'ok',
            summary: t('已识别 JSON 数组（{count} 项）', { count: parsed.length }),
            accountCount: 1,
          }
        }
        return { state: 'warn', summary: t('JSON 数组为空，请检查内容') }
      }
      if (isPlainObject(parsed)) {
        const detail = extractCredentialIdentity(parsed)
        if (isZcodeNativeCredentialObject(parsed)) {
          const isSwitch = isPlainObject(parsed.credentials)
          return {
            state: 'ok',
            summary: isSwitch
              ? (detail ? t('已识别 zcode-switch 凭据 · {detail}', { detail }) : t('已识别 zcode-switch 凭据'))
              : (detail ? t('已识别 ZCode 原生凭据 · {detail}', { detail }) : t('已识别 ZCode 原生凭据')),
            accountCount: 1,
          }
        }
        if (isPlainObject(parsed.token)) {
          return {
            state: 'ok',
            summary: detail
              ? t('已识别官方令牌 JSON · {detail}', { detail })
              : t('已识别官方令牌 JSON'),
            accountCount: 1,
          }
        }
        return {
          state: 'ok',
          summary: detail
            ? t('已识别 JSON 凭据 · {detail}', { detail })
            : t('已识别 JSON 凭据'),
          accountCount: 1,
        }
      }
    } catch {
      return { state: 'warn', summary: t('JSON 格式不完整，请检查括号或引号') }
    }
  }

  return { state: 'plain', summary: t('已输入 {count} 个字符', { count: trimmed.length }) }
}

export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1048576) return `${(bytes / 1024).toFixed(bytes >= 102400 ? 0 : 1)} KiB`
  return `${(bytes / 1048576).toFixed(1)} MiB`
}

export function summarizeUploadedTextDetail(text: string): string | undefined {
  const softwareExport = inspectSoftwareExport(text)
  if (softwareExport?.sealedKind === 'zcode-switch') {
    return t('zcode-switch 加密导出包')
  }
  if (softwareExport?.kind === 'multi') {
    return softwareExport.bundleKind === 'zcode-switch'
      ? t('zcode-switch 账号包')
      : t('多账号导出')
  }
  const analysis = analyzeCredentialText(text)
  if (analysis.state === 'ok') {
    return analysis.summary
  }
  if (analysis.state === 'warn') {
    return t('格式待校验')
  }
  return undefined
}

export function totalAccountCount(uploads: CredentialUploadItem[], textValue: string): number {
  if (uploads.length > 0) {
    return uploads.reduce((sum, item) => sum + Math.max(1, item.accountCount ?? 1), 0)
  }
  const pastedExport = inspectSoftwareExport(textValue)
  if (pastedExport) return Math.max(1, pastedExport.accountCount)
  return textValue.trim() ? 1 : 0
}
