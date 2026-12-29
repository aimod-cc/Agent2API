import { qrTextToDataUrl } from './qr-svg'

export type LoginQr = {
  url?: string
  text?: string
  imageDataUrl?: string
  expiresAt: number
}

export type PluginCaptchaEngine =
  | 'aliyun'
  | 'geetest'
  | 'alicom4'
  | 'tcaptcha'
  | 'geetest4'
  | 'yidun'
  | 'dingxiang'
  | 'turnstile'
  | 'recaptcha'
  | 'hcaptcha'

export type HostedCaptchaEngine =
  | 'tcaptcha'
  | 'yidun'
  | 'dingxiang'
  | 'turnstile'
  | 'recaptcha'
  | 'hcaptcha'

export type Alicom4Config = { engine?: 'alicom4'; type?: 'alicom4'; captchaId: string }
export type GeetestConfig = { engine?: 'geetest'; type?: 'geetest'; gt: string; challenge: string; success: boolean; new_captcha: boolean }
export type AliyunLoginConfig = {
  engine?: 'aliyun'
  type?: 'aliyun'
  protocol?: 'v2' | 'v3'
  prefix: string
  sceneId: string
  region: string
}
export type TcaptchaConfig = {
  engine?: 'tcaptcha'
  type?: 'tcaptcha'
  appId: string
  aidEncrypted?: string
  region?: 'cn' | 'global'
}
export type Geetest4Config = {
  engine?: 'geetest4'
  type?: 'geetest4'
  captchaId: string
  riskType?: 'slide' | 'word' | 'icon' | 'space' | 'ai' | 'match'
}
export type YidunConfig = {
  engine?: 'yidun'
  type?: 'yidun'
  captchaId: string
  mode?: 'popup' | 'embed' | 'float' | 'bind'
}
export type DingxiangConfig = {
  engine?: 'dingxiang'
  type?: 'dingxiang'
  appId: string
  style?: 'popup' | 'embed' | 'inline' | 'oneclick'
}
export type TurnstileConfig = {
  engine?: 'turnstile'
  type?: 'turnstile'
  siteKey: string
  action?: string
  cData?: string
}
export type RecaptchaConfig = {
  engine?: 'recaptcha'
  type?: 'recaptcha'
  siteKey: string
  mirror?: 'recaptcha.net' | 'google'
  size?: 'normal' | 'compact'
}
export type HcaptchaConfig = {
  engine?: 'hcaptcha'
  type?: 'hcaptcha'
  siteKey: string
  size?: 'normal' | 'compact'
}

export type PluginCaptchaConfig =
  | Alicom4Config
  | GeetestConfig
  | AliyunLoginConfig
  | TcaptchaConfig
  | Geetest4Config
  | YidunConfig
  | DingxiangConfig
  | TurnstileConfig
  | RecaptchaConfig
  | HcaptchaConfig

const KNOWN_ENGINES = new Set<string>([
  'aliyun', 'geetest', 'alicom4', 'tcaptcha', 'geetest4', 'yidun', 'dingxiang', 'turnstile', 'recaptcha', 'hcaptcha',
])

const HOSTED_ENGINES = new Set<string>([
  'tcaptcha', 'yidun', 'dingxiang', 'turnstile', 'recaptcha', 'hcaptcha',
])

export function detectCaptchaEngine(config: unknown): PluginCaptchaEngine | null {
  if (!config || typeof config !== 'object' || Array.isArray(config)) return null
  const record = config as Record<string, unknown>
  const declared = typeof record.engine === 'string'
    ? record.engine
    : typeof record.type === 'string'
      ? record.type
      : ''
  if (declared && KNOWN_ENGINES.has(declared)) return declared as PluginCaptchaEngine
  if (!declared && typeof record.gt === 'string' && typeof record.challenge === 'string') return 'geetest'
  return null
}

export function isHostedFrameCaptchaEngine(engine: PluginCaptchaEngine): engine is HostedCaptchaEngine {
  return HOSTED_ENGINES.has(engine)
}

export function isAlicom4Config(config: PluginCaptchaConfig): config is Alicom4Config {
  return detectCaptchaEngine(config) === 'alicom4'
}

export function isAliyunConfig(config: PluginCaptchaConfig): config is AliyunLoginConfig {
  return detectCaptchaEngine(config) === 'aliyun'
}

const ID_128_RE = /^[A-Za-z0-9_-]{1,128}$/
const ID_64_RE = /^[A-Za-z0-9_-]{1,64}$/
const ID_256_RE = /^[A-Za-z0-9_-]{1,256}$/
const ID_255_RE = /^[A-Za-z0-9_-]{1,255}$/

function validCompactField(value: unknown, maxLen: number): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= maxLen && !/[\u0000-\u0020\u007f]/.test(value)
}

export function isValidAlicom4Config(config: Alicom4Config): boolean {
  const kind = config.engine === 'alicom4' || config.type === 'alicom4'
  return kind && typeof config.captchaId === 'string' && ID_128_RE.test(config.captchaId)
}

export function isValidAliyunConfig(config: AliyunLoginConfig): boolean {
  const kind = config.engine === 'aliyun' || config.type === 'aliyun'
  const protocolOk = config.protocol === undefined || config.protocol === 'v2' || config.protocol === 'v3'
  return kind && protocolOk
    && validCompactField(config.prefix, 256)
    && validCompactField(config.sceneId, 256)
    && validCompactField(config.region, 32)
}

export function isValidPluginCaptchaConfig(config: unknown): config is PluginCaptchaConfig {
  const engine = detectCaptchaEngine(config)
  if (!engine || !config || typeof config !== 'object') return false
  const record = config as Record<string, unknown>
  switch (engine) {
    case 'alicom4':
      return isValidAlicom4Config(config as Alicom4Config)
    case 'aliyun':
      return isValidAliyunConfig(config as AliyunLoginConfig)
    case 'geetest':
      return typeof record.gt === 'string' && record.gt.length > 0 && record.gt.length <= 128
        && typeof record.challenge === 'string' && record.challenge.length > 0 && record.challenge.length <= 256
    case 'tcaptcha':
      return typeof record.appId === 'string' && ID_64_RE.test(record.appId)
        && (record.aidEncrypted === undefined || validCompactField(record.aidEncrypted, 2048))
        && (record.region === undefined || record.region === 'cn' || record.region === 'global')
    case 'geetest4':
      return typeof record.captchaId === 'string' && ID_128_RE.test(record.captchaId)
        && (record.riskType === undefined || ['slide', 'word', 'icon', 'space', 'ai', 'match'].includes(String(record.riskType)))
    case 'yidun':
      return typeof record.captchaId === 'string' && ID_128_RE.test(record.captchaId)
        && (record.mode === undefined || ['popup', 'embed', 'float', 'bind'].includes(String(record.mode)))
    case 'dingxiang':
      return typeof record.appId === 'string' && ID_128_RE.test(record.appId)
        && (record.style === undefined || ['popup', 'embed', 'inline', 'oneclick'].includes(String(record.style)))
    case 'turnstile':
      return typeof record.siteKey === 'string' && ID_256_RE.test(record.siteKey)
        && (record.action === undefined || (typeof record.action === 'string' && ID_64_RE.test(record.action)))
        && (record.cData === undefined || (typeof record.cData === 'string' && ID_255_RE.test(record.cData)))
    case 'recaptcha':
      return typeof record.siteKey === 'string' && ID_256_RE.test(record.siteKey)
        && (record.mirror === undefined || record.mirror === 'recaptcha.net' || record.mirror === 'google')
        && (record.size === undefined || record.size === 'normal' || record.size === 'compact')
    case 'hcaptcha':
      return typeof record.siteKey === 'string' && ID_256_RE.test(record.siteKey)
        && (record.size === undefined || record.size === 'normal' || record.size === 'compact')
  }
}

export type AliyunCaptchaRuntime = {
  requestToken(
    config: { prefix: string; sceneId: string; region: string; protocol?: 'v2' | 'v3' },
    signal?: AbortSignal,
    options?: { protocol?: 'v2' | 'v3'; onPhase?: (phase: string) => void },
  ): Promise<{ param: string }>
  cancel(): boolean
  isBusy(): boolean
}

let aliyunLoading: Promise<AliyunCaptchaRuntime> | null = null

export function loadAliyunCaptchaApi(): Promise<AliyunCaptchaRuntime> {
  const existing = (window as Window & { wbAliyunCaptcha?: AliyunCaptchaRuntime }).wbAliyunCaptcha
  if (typeof existing?.requestToken === 'function' && typeof existing.isBusy === 'function') {
    return Promise.resolve(existing)
  }
  if (aliyunLoading) return aliyunLoading
  aliyunLoading = new Promise<AliyunCaptchaRuntime>((resolve, reject) => {
    const script = document.createElement('script')
    const finish = (error?: Error) => {
      window.clearTimeout(timer)
      script.onload = null
      script.onerror = null
      const loaded = (window as Window & { wbAliyunCaptcha?: AliyunCaptchaRuntime }).wbAliyunCaptcha
      if (error || typeof loaded?.requestToken !== 'function' || typeof loaded.isBusy !== 'function') {
        script.remove()
        reject(error || new Error('captcha_unavailable'))
      } else {
        resolve(loaded)
      }
    }
    const timer = window.setTimeout(() => finish(new Error('captcha_load_timeout')), 15000)
    script.src = new URL('aliyun-captcha.js', document.baseURI).href
    script.onload = () => finish()
    script.onerror = () => finish(new Error('captcha_load_failed'))
    document.head.appendChild(script)
  }).catch(error => {
    aliyunLoading = null
    throw error
  })
  return aliyunLoading
}

function validReplyText(value: unknown, maxLen: number): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= maxLen
    && value === value.trim() && !/[\u0000-\u001f\u007f]/.test(value)
}

export function parseAlicom4Result(value: unknown): Record<string, string> | null {
  const keys = ['lot_number', 'captcha_output', 'pass_token', 'gen_time'] as const
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  if (Object.keys(record).length !== keys.length) return null
  const result: Record<string, string> = {}
  for (const key of keys) {
    const field = record[key]
    if (typeof field !== 'string' || !field || field.length > 8192) return null
    result[key] = field
  }
  return result
}

export function parseGeetestResult(value: unknown): Record<string, string> | null {
  const keys = ['geetest_challenge', 'geetest_validate', 'geetest_seccode'] as const
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  const result: Record<string, string> = {}
  for (const key of keys) {
    const field = record[key]
    if (typeof field !== 'string' || !field || field.length > 2048) return null
    result[key] = field
  }
  return result
}

export function parsePluginCaptchaResult(engine: PluginCaptchaEngine, value: unknown): Record<string, string> | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const record = value as Record<string, unknown>
  switch (engine) {
    case 'geetest':
      return parseGeetestResult(value)
    case 'alicom4':
    case 'geetest4':
      return parseAlicom4Result(value)
    case 'tcaptcha':
      if (Object.keys(record).length !== 2) return null
      if (!validReplyText(record.ticket, 4096) || !validReplyText(record.randstr, 256)) return null
      return { ticket: record.ticket, randstr: record.randstr }
    case 'yidun': {
      const keys = Object.keys(record)
      if (!keys.every(key => key === 'validate' || key === 'token')) return null
      if (!validReplyText(record.validate, 4096)) return null
      if (record.token !== undefined && !validReplyText(record.token, 2048)) return null
      return record.token !== undefined
        ? { validate: record.validate, token: record.token }
        : { validate: record.validate }
    }
    case 'dingxiang':
    case 'turnstile':
      if (Object.keys(record).length !== 1 || !validReplyText(record.token, 4096)) return null
      return { token: record.token }
    case 'recaptcha':
    case 'hcaptcha':
      if (Object.keys(record).length !== 1 || !validReplyText(record.token, 8192)) return null
      return { token: record.token }
    case 'aliyun':
      return null
  }
}

export function resolveHostedCaptchaFrameUrl(
  engine: HostedCaptchaEngine,
  customResolver?: (engine: HostedCaptchaEngine) => string,
): string {
  if (customResolver) return customResolver(engine)
  const path = `/api/plugin-captcha/frame/${engine}`
  if (typeof window === 'undefined') return path
  const host = window as unknown as {
    workbuddyDesktop?: { target?: { base?: string; entryPath?: string } | null }
    wbPortPanel?: { gatewayBase?: () => string }
  }
  const target = host.workbuddyDesktop?.target
  const rawBase = target?.base || host.wbPortPanel?.gatewayBase?.() || ''
  const base = rawBase.replace(/\/+$/, '')
  const entry = (target?.entryPath || '').trim().replace(/^\/+|\/+$/g, '')
  const endpoint = base ? `${base}${path}` : path
  return entry ? `${endpoint}?entry=${encodeURIComponent(entry)}` : endpoint
}

export function formatHostedCaptchaError(
  engine: HostedCaptchaEngine,
  code: string,
  t: (key: string) => string,
): string {
  if (code === 'timeout') return t('人机验证超时，请重试。')
  if (engine === 'turnstile' && code === '110200') {
    return t('该站点未授权当前访问域名，请在桌面端改用内置窗口登录或联系插件作者。')
  }
  if (engine === 'turnstile' && code === 'unsupported') {
    return t('当前浏览器不支持 Turnstile，请更新浏览器后重试。')
  }
  return t('人机验证加载或验证失败，请检查网络、域名配置或浏览器拦截后重试。')
}

const FRAME_STYLE = 'html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:transparent}'

function buildCaptchaFramePage({
  csp,
  config,
  scriptSrc,
  body = '',
  initScript,
}: {
  csp: string
  config: Record<string, unknown>
  scriptSrc: string
  body?: string
  initScript: string
}): string {
  const values = JSON.stringify(config).replace(/</g, '\\u003c')
  return [
    '<!doctype html>',
    '<meta name="referrer" content="no-referrer">',
    `<meta http-equiv="Content-Security-Policy" content="${csp}">`,
    `<style>${FRAME_STYLE}</style>`,
    body,
    `<script>const c=${values};const send=(type,value)=>parent.postMessage({nonce:c.nonce,type,value},'*');</script>`,
    `<script src="${scriptSrc}" onerror="send('error')"></script>`,
    `<script>${initScript}</script>`,
  ].join('')
}

export function buildAlicom4Page(captchaId: string, nonce: string): string {
  return buildCaptchaFramePage({
    csp: "default-src 'none'; script-src 'unsafe-inline' https://static.alicaptcha.com https://captcha.alicaptcha.com; connect-src https://captcha.alicaptcha.com https://monitor.geetest.com; img-src data: https://static.alicaptcha.com https://captcha.alicaptcha.com; frame-src https://static.alicaptcha.com https://captcha.alicaptcha.com; style-src 'unsafe-inline' https://static.alicaptcha.com; base-uri 'none'; form-action 'none';",
    config: { id: captchaId, nonce },
    scriptSrc: 'https://static.alicaptcha.com/v4/ct4.js',
    initScript: "let widget=null,ready=false,requested=false;const show=()=>{if(!widget||!ready||!requested)return;requested=false;try{widget.reset();widget.showCaptcha()}catch{send('error')}};window.addEventListener('message',event=>{if(event.source!==parent||event.data?.nonce!==c.nonce||event.data.type!=='start')return;requested=true;show()});const timeout=setTimeout(()=>send('error'),35000);if(typeof initAlicom4==='function'){initAlicom4({captchaId:c.id,product:'bind',language:'zh',protocol:'https://',https:true,apiServers:['captcha.alicaptcha.com'],staticServers:['static.alicaptcha.com'],onError:()=>send('error')},value=>{widget=value;value.onReady(()=>{clearTimeout(timeout);ready=true;send('ready');show()}).onSuccess(()=>{const raw=value.getValidate();const keys=['lot_number','captcha_output','pass_token','gen_time'];if(!raw||keys.some(key=>raw[key]==null)){send('error');return}const result={};for(const key of keys)result[key]=String(raw[key]);send('verified',result)}).onClose(()=>send('close')).onError(()=>send('error'))})}else{clearTimeout(timeout);send('error')}",
  })
}

export function buildGeetest4Page(config: Geetest4Config, nonce: string): string {
  return buildCaptchaFramePage({
    csp: "default-src 'none'; script-src 'unsafe-inline' https://static.geetest.com https://*.geetest.com https://*.geevisit.com; connect-src https://*.geetest.com https://*.geevisit.com; img-src data: https://*.geetest.com https://*.geevisit.com; frame-src https://*.geetest.com https://*.geevisit.com; style-src 'unsafe-inline' https://*.geetest.com https://*.geevisit.com; base-uri 'none'; form-action 'none';",
    config: { id: config.captchaId, riskType: config.riskType || '', nonce },
    scriptSrc: 'https://static.geetest.com/v4/gt4.js',
    initScript: "let widget=null,ready=false,requested=false;const show=()=>{if(!widget||!ready||!requested)return;requested=false;try{widget.reset?.();widget.showCaptcha()}catch{send('error')}};window.addEventListener('message',event=>{if(event.source!==parent||event.data?.nonce!==c.nonce||event.data.type!=='start')return;requested=true;show()});const timeout=setTimeout(()=>send('error'),35000);if(typeof initGeetest4==='function'){const opts={captchaId:c.id,product:'bind',language:'zho',protocol:'https://'};if(c.riskType)opts.riskType=c.riskType;initGeetest4(opts,value=>{widget=value;value.onReady(()=>{clearTimeout(timeout);ready=true;send('ready');show()}).onSuccess(()=>{const raw=value.getValidate();const keys=['lot_number','captcha_output','pass_token','gen_time'];if(!raw||keys.some(key=>raw[key]==null)){send('error');return}const result={};for(const key of keys)result[key]=String(raw[key]);send('verified',result)}).onClose(()=>send('close')).onError(()=>send('error'))})}else{clearTimeout(timeout);send('error')}",
  })
}

export function buildGeetestPage(config: GeetestConfig, nonce: string): string {
  return buildCaptchaFramePage({
    csp: "default-src 'none'; script-src 'unsafe-inline' https://static.geetest.com https://*.geetest.com https://*.geevisit.com; connect-src https://*.geetest.com https://*.geevisit.com; img-src data: https://*.geetest.com https://*.geevisit.com; frame-src https://*.geetest.com https://*.geevisit.com; style-src 'unsafe-inline' https://*.geetest.com https://*.geevisit.com; base-uri 'none'; form-action 'none';",
    config: { ...config, nonce },
    scriptSrc: 'https://static.geetest.com/static/tools/gt.js',
    body: '<div id="captcha" style="display:flex;align-items:center;justify-content:center;width:100%;height:100%"></div>',
    initScript: "let widget=null,ready=false,requested=false;const show=()=>{if(!widget||!ready||!requested)return;requested=false;try{if(typeof widget.verify==='function')widget.verify();else widget.appendTo('#captcha')}catch{send('error')}};window.addEventListener('message',event=>{if(event.source!==parent||event.data?.nonce!==c.nonce||event.data.type!=='start')return;requested=true;show()});const timeout=setTimeout(()=>send('error'),35000);if(typeof initGeetest==='function'){initGeetest({gt:c.gt,challenge:c.challenge,offline:!c.success,new_captcha:c.new_captcha,product:'bind',width:'100%',https:true},function(value){widget=value;value.onReady(function(){clearTimeout(timeout);ready=true;send('ready');show()});value.onSuccess(function(){const raw=value.getValidate();if(!raw){send('error');return}send('verified',raw)});value.onError(function(){send('error')});value.onClose(function(){send('close')})})}else{clearTimeout(timeout);send('error')}",
  })
}

export function safeHttpsUrl(value: string): string {
  try {
    const url = new URL(value)
    return url.protocol === 'https:' && !url.username && !url.password ? url.href : ''
  } catch {
    return ''
  }
}

export function safeLoginQrUrl(value: string): string {
  try {
    const url = new URL(value)
    return url.protocol === 'https:' && !url.username && !url.password && !url.hash ? url.href : ''
  } catch {
    return ''
  }
}

const QR_DATA_URL_RE = /^data:image\/(png|jpeg|webp);base64,[A-Za-z0-9+/=]+$/

export function resolveLoginQrSrc(qr: LoginQr | null | undefined): string {
  if (!qr || typeof qr !== 'object') return ''
  if (typeof qr.text === 'string' && qr.text.length > 0 && qr.text.length <= 450) {
    return qrTextToDataUrl(qr.text)
  }
  if (typeof qr.imageDataUrl === 'string' && qr.imageDataUrl.length <= 200_000 && QR_DATA_URL_RE.test(qr.imageDataUrl)) {
    return qr.imageDataUrl
  }
  if (typeof qr.url === 'string' && qr.url.length > 0) {
    return safeLoginQrUrl(qr.url)
  }
  return ''
}

export function formatSmsNotice(message: string, t: (key: string) => string): string {
  if (message === '检测到非常用网络环境，请完成二次人机验证并获取验证码') {
    return t('检测到非常用网络环境，请完成二次人机验证并获取验证码')
  }
  return t(message)
}
