/**
 * 页面岛按需加载与按需挂载调度器。
 *
 * ── 两级懒加载 ──────────────────────────────────────────────
 * 1. **代码分片按需下载（Code Splitting）**：每个业务页面通过 `registerPageLoader`
 *    登记动态 `import()`；只有当用户第一次切到该页面（收到 `wb:page` 事件）时，
 *    才触发下载对应页面的独立 chunk，重复切换直接复用已加载模块。
 * 2. **DOM 按需挂载**：页面模块求值时通过 `mountOnPage` 登记挂载函数；若此时页面
 *    已处于激活态则立即挂载，子面板节点尚未出现时挂 MutationObserver 等待出现后挂载，
 *    离开页面时自动停掉旧页面的观察器。
 *
 * ── 首次入页回调 ────────────────────────────────────────────
 * `app.js::showPage` 在派发 `wb:page` 后同一 tick 会立刻调用 `window.wbXxxPanel?.load?.()`。
 * 在页面 chunk 尚未下载完毕时，这类调用会由 `island-registry.ts` 中的轻量入页代理暂存，
 * 等本模块完成该页 chunk 加载与 `mountReady` 后统一触发 `onPageReady` 回调重放，
 * 确保首次切页（含带参数如 `{ checkUpdate: true }` 切入设置页）零丢失。
 */

import { t } from './i18n'

type PendingMount = {
  selector: string
  mount: () => void
  done: boolean
}

type PageLoader = () => Promise<unknown>
type PageReadyHook = (page: string) => void

export type PageLoadErrorKind =
  | 'version-mismatch'
  | 'version-updated'
  | 'auth-expired'
  | 'chunk-fetch'
  | 'runtime'

type ProbeOutcome = {
  kind?: 'version-updated' | 'auth-expired'
  note: string
}

const PLACEHOLDER_ATTR = 'data-island-placeholder'
const PROBE_TIMEOUT_MS = 5000
const MAX_ERROR_LINE_LEN = 220

const pending = new Map<string, PendingMount[]>()
const observers = new Map<string, MutationObserver>()
const pageLoaders = new Map<string, PageLoader>()
const loadedPages = new Set<string>()
const loadingPages = new Map<string, Promise<void>>()
const pageReadyHooks = new Set<PageReadyHook>()
const unnotifiedReadyPages = new Set<string>()
const placeholderTokens = new Map<string, number>()
let activePage: string | null = null

function nextPlaceholderToken(page: string): number {
  const next = (placeholderTokens.get(page) ?? 0) + 1
  placeholderTokens.set(page, next)
  return next
}

function fmt(rendered: string, params: Record<string, string | number>): string {
  if (typeof window !== 'undefined' && typeof window.wbI18n?.t === 'function') return rendered
  return rendered.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name) => (
    Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : match
  ))
}

function isWebRuntime(): boolean {
  if (typeof window === 'undefined') return false
  const platform = (window as unknown as { workbuddyDesktop?: { platform?: string } }).workbuddyDesktop?.platform
  if (platform && platform !== 'web') return false
  const protocol = window.location?.protocol || ''
  return protocol === 'http:' || protocol === 'https:'
}

function extractErrorParts(error: unknown): { name: string; message: string } {
  if (error instanceof Error) {
    return { name: error.name || 'Error', message: error.message || '' }
  }
  if (error && typeof error === 'object') {
    const rec = error as { name?: unknown; message?: unknown }
    const name = typeof rec.name === 'string' ? rec.name : ''
    const message = typeof rec.message === 'string' ? rec.message : ''
    if (name || message) return { name, message }
  }
  return { name: '', message: typeof error === 'string' ? error : String(error ?? '') }
}

/** 同步归类页面加载异常，区分版本/MIME 错配、分片下载失败与脚本运行异常。 */
export function classifyPageLoadError(error: unknown): 'version-mismatch' | 'chunk-fetch' | 'runtime' {
  const { name, message } = extractErrorParts(error)
  const combined = `${name}: ${message}`

  if (
    error instanceof SyntaxError
    || name === 'SyntaxError'
    || /does not provide an export|importing binding name|ambiguous indirect export|unexpected token\s*['"`]?<|mime type|expected a javascript|text\/html/i.test(combined)
  ) {
    return 'version-mismatch'
  }

  if (
    /failed to fetch dynamically imported module|error loading dynamically imported module|importing a module script failed|unable to preload css|failed to load module script|loading (?:css )?chunk|chunkloaderror|failed to fetch|load failed|networkerror|network error|network timeout|err_network|err_connection|err_internet|err_failed|err_aborted|err_http2|err_name_not_resolved|err_timed_out/i.test(combined)
  ) {
    return 'chunk-fetch'
  }

  return 'runtime'
}

/** 提取脱敏后的错误首行（剥离主机、安全入口前缀与敏感查询参数，保留 /islands/ 路径）。 */
export function sanitizeErrorFirstLine(error: unknown): string {
  const { name, message } = extractErrorParts(error)
  const firstRaw = message
    .split(/\r?\n/)
    .map(line => line.trim())
    .find(Boolean) || ''
  let text = firstRaw
  if (name && text && !text.startsWith(`${name}:`)) {
    text = `${name}: ${text}`
  } else if (!text) {
    text = name || t('未知错误')
  }

  text = text.replace(/https?:\/\/[^\s'")\]>]+/gi, rawUrl => {
    try {
      const parsed = new URL(rawUrl)
      const islandsIndex = parsed.pathname.indexOf('/islands/')
      if (islandsIndex >= 0) return parsed.pathname.slice(islandsIndex)
    } catch { /* ignore malformed URL */ }
    return '[URL]'
  })

  text = text
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]+/gi, 'Bearer [REDACTED]')
    .replace(/([?&](?:token|key|api_key|apikey|secret|password|auth|session)=)[^&\s'"]+/gi, '$1[REDACTED]')
    .replace(/\s+/g, ' ')
    .trim()

  if (text.length > MAX_ERROR_LINE_LEN) {
    return `${text.slice(0, MAX_ERROR_LINE_LEN - 1)}…`
  }
  return text || t('未知错误')
}

export function extractUiScriptStampFromSrc(src: string | null | undefined): string | null {
  if (!src) return null
  try {
    const base = typeof window !== 'undefined' && window.location?.href ? window.location.href : 'http://localhost/'
    const parsed = new URL(src, base)
    if (/(?:^|\/)islands\/ui\.js$/i.test(parsed.pathname)) {
      const value = parsed.searchParams.get('v')
      return value ? value.trim() : null
    }
  } catch { /* fall back to regex */ }
  const match = src.match(/(?:^|\/)islands\/ui\.js\?[^"'#\s]*\bv=([^&"'#\s]+)/i)
  return match?.[1]?.trim() || null
}

function readLocalUiScriptStamp(): string | null {
  if (typeof document === 'undefined') return null
  for (const script of document.querySelectorAll<HTMLScriptElement>('script[src]')) {
    const stamp = extractUiScriptStampFromSrc(script.getAttribute('src') || script.src)
    if (stamp) return stamp
  }
  return null
}

export function extractUiScriptStampFromHtml(html: string): string | null {
  const re = /<script\b[^>]*\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/gi
  for (const match of html.matchAll(re)) {
    const src = match[1] ?? match[2] ?? match[3] ?? ''
    const stamp = extractUiScriptStampFromSrc(src)
    if (stamp) return stamp
  }
  return null
}

function looksLikeLoginHtml(html: string): boolean {
  return /islands\/login\.js/i.test(html) && !/islands\/ui\.js/i.test(html)
}

function isLoginRedirectUrl(rawUrl: string): boolean {
  if (!rawUrl) return false
  try {
    const base = typeof window !== 'undefined' && window.location?.href ? window.location.href : 'http://localhost/'
    const pathname = new URL(rawUrl, base).pathname.replace(/\/+$/, '')
    return /(?:^|\/)login(?:\.html)?$/i.test(pathname)
  } catch {
    return false
  }
}

async function probeWebPageAssetState(): Promise<ProbeOutcome> {
  if (typeof fetch !== 'function' || typeof window === 'undefined') {
    return { note: t('首页探活失败（网络异常或超时）') }
  }
  const controller = typeof AbortController === 'function' ? new AbortController() : null
  const timer = controller ? window.setTimeout(() => controller.abort(), PROBE_TIMEOUT_MS) : null
  try {
    const response = await fetch(window.location.href, {
      cache: 'no-store',
      credentials: 'same-origin',
      signal: controller?.signal,
    })
    if (response.status === 401 || response.status === 403 || response.status === 404) {
      return {
        kind: 'auth-expired',
        note: fmt(t('首页返回 HTTP {status}（会话或安全入口失效）', { status: response.status }), { status: response.status }),
      }
    }
    if (isLoginRedirectUrl(response.url)) {
      return {
        kind: 'auth-expired',
        note: t('首页重定向至登录页（会话已失效）'),
      }
    }
    if (!response.ok) {
      return {
        note: fmt(t('首页返回 HTTP {status}', { status: response.status }), { status: response.status }),
      }
    }

    const html = await response.text().catch(() => '')
    if (looksLikeLoginHtml(html)) {
      return {
        kind: 'auth-expired',
        note: t('首页返回登录页（会话已失效）'),
      }
    }

    const localStamp = readLocalUiScriptStamp()
    const remoteStamp = extractUiScriptStampFromHtml(html)
    if (localStamp && remoteStamp && localStamp !== remoteStamp) {
      return {
        kind: 'version-updated',
        note: t('服务已更新，旧版页面资源已失效'),
      }
    }
    if (localStamp && remoteStamp && localStamp === remoteStamp) {
      return { note: t('首页可访问（版本指纹一致）') }
    }
    return { note: t('首页可访问') }
  } catch {
    return { note: t('首页探活失败（网络异常或超时）') }
  } finally {
    if (timer !== null) window.clearTimeout(timer)
  }
}

async function copyDiagnosticText(text: string): Promise<boolean> {
  if (!text) return false
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch { /* fallback below */ }
  try {
    const area = document.createElement('textarea')
    area.value = text
    area.style.position = 'fixed'
    area.style.opacity = '0'
    document.body.appendChild(area)
    area.select()
    const ok = typeof document.execCommand === 'function' && document.execCommand('copy')
    area.remove()
    return ok
  } catch {
    return false
  }
}

function errorCopyFor(kind: PageLoadErrorKind): {
  title: string
  desc: string
  reason: string
  refreshPrimary: boolean
  showRetry: boolean
} {
  switch (kind) {
    case 'version-updated':
      return {
        title: t('服务已更新，请刷新整页'),
        desc: t('旧版页面资源已失效，请刷新整页以加载最新版本。'),
        reason: t('服务已更新（版本指纹变化）'),
        refreshPrimary: true,
        showRetry: false,
      }
    case 'version-mismatch':
      return {
        title: t('页面资源版本不匹配'),
        desc: t('浏览器或代理缓存了旧版脚本，请刷新整页以同步最新页面资源。'),
        reason: t('模块版本或 MIME 不匹配'),
        refreshPrimary: true,
        showRetry: false,
      }
    case 'auth-expired':
      return {
        title: t('访问会话或安全入口已失效'),
        desc: t('当前登录状态已过期或访问入口已变更，请刷新整页重新验证。'),
        reason: t('会话或安全入口失效'),
        refreshPrimary: true,
        showRetry: false,
      }
    case 'runtime':
      return {
        title: t('页面初始化异常'),
        desc: t('页面脚本启动时发生运行错误，并非网络问题。请刷新整页重试，若持续出现可展开下方诊断详情反馈。'),
        reason: t('页面脚本初始化异常'),
        refreshPrimary: true,
        showRetry: true,
      }
    case 'chunk-fetch':
    default:
      return {
        title: t('页面资源加载失败'),
        desc: t('网络连接较慢或暂时中断，未能完成页面资源下载，请重试或刷新整页。'),
        reason: t('分片下载失败'),
        refreshPrimary: false,
        showRetry: true,
      }
  }
}

function formatDiagnosticSummary(page: string, reason: string, errorLine: string, probeNote: string): string {
  return [
    fmt(t('页面：{page}', { page }), { page }),
    fmt(t('归因：{reason}', { reason }), { reason }),
    fmt(t('错误：{message}', { message: errorLine }), { message: errorLine }),
    fmt(t('探针：{probe}', { probe: probeNote }), { probe: probeNote }),
  ].join('\n')
}

function pageSection(page: string): HTMLElement | null {
  if (typeof document === 'undefined' || !page) return null
  const escaped = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(page) : page
  return document.querySelector<HTMLElement>(`.page[data-page="${escaped}"]`)
}

function clearPlaceholder(page: string): void {
  nextPlaceholderToken(page)
  const section = pageSection(page)
  const placeholder = section?.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)
  if (placeholder) placeholder.remove()
}

function renderLoadingPlaceholder(page: string): void {
  nextPlaceholderToken(page)
  const section = pageSection(page)
  if (!section) return
  const existing = section.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)
  if (existing?.getAttribute(PLACEHOLDER_ATTR) === 'loading') return
  if (!existing && section.childElementCount > 0) return
  if (existing) existing.remove()

  const host = document.createElement('div')
  host.className = 'island-page-placeholder'
  host.setAttribute(PLACEHOLDER_ATTR, 'loading')
  host.setAttribute('role', 'status')
  host.setAttribute('aria-live', 'polite')

  const head = document.createElement('div')
  head.className = 'island-page-loading-head'
  const spinner = document.createElement('span')
  spinner.className = 'island-page-spinner'
  spinner.setAttribute('aria-hidden', 'true')
  const label = document.createElement('span')
  label.textContent = t('正在加载页面…')
  head.append(spinner, label)

  const skeleton = document.createElement('div')
  skeleton.className = 'island-page-skeleton'
  skeleton.setAttribute('aria-hidden', 'true')
  for (const width of ['36%', '100%', '84%', '62%']) {
    const bar = document.createElement('div')
    bar.className = 'island-page-skeleton-bar'
    bar.style.width = width
    skeleton.append(bar)
  }

  host.append(head, skeleton)
  section.append(host)
}

function renderErrorPlaceholder(page: string, error: unknown): void {
  const token = nextPlaceholderToken(page)
  const section = pageSection(page)
  if (!section) return
  const existing = section.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)
  if (!existing && section.childElementCount > 0) return
  if (existing) existing.remove()

  const initialKind = classifyPageLoadError(error)
  const errorLine = sanitizeErrorFirstLine(error)
  const shouldProbe = initialKind === 'chunk-fetch' && isWebRuntime()
  const initialProbeNote = shouldProbe
    ? t('正在检测服务端状态…')
    : initialKind === 'chunk-fetch'
      ? t('未执行（桌面端无需网页探针）')
      : t('未执行（已直接识别原因）')

  const host = document.createElement('div')
  host.className = 'island-page-placeholder is-error'
  host.setAttribute(PLACEHOLDER_ATTR, 'error')
  host.setAttribute('data-error-kind', initialKind)
  host.setAttribute('role', 'alert')

  const title = document.createElement('div')
  title.className = 'island-page-error-title'

  const desc = document.createElement('div')
  desc.className = 'island-page-error-desc'

  const actions = document.createElement('div')
  actions.className = 'island-page-error-actions'

  const details = document.createElement('details')
  details.className = 'island-page-error-details'

  const summary = document.createElement('summary')
  summary.className = 'island-page-error-summary'
  summary.textContent = t('诊断详情')

  const diag = document.createElement('pre')
  diag.className = 'island-page-error-diag'

  let currentDiagText = ''
  let copyResetTimer: number | null = null
  const copyBtn = document.createElement('button')
  copyBtn.type = 'button'
  copyBtn.className = 'island-page-copy-btn'
  copyBtn.textContent = t('复制诊断详情')
  copyBtn.addEventListener('click', () => {
    void copyDiagnosticText(currentDiagText).then(ok => {
      if (!copyBtn.isConnected) return
      copyBtn.textContent = ok ? t('已复制') : t('复制失败')
      if (copyResetTimer !== null) window.clearTimeout(copyResetTimer)
      copyResetTimer = window.setTimeout(() => {
        copyResetTimer = null
        if (copyBtn.isConnected) copyBtn.textContent = t('复制诊断详情')
      }, 1500)
    })
  })

  details.append(summary, diag, copyBtn)

  const buildActions = (refreshPrimary: boolean, showRetry: boolean): void => {
    actions.replaceChildren()
    const createRetryBtn = (): HTMLButtonElement => {
      const btn = document.createElement('button')
      btn.type = 'button'
      btn.className = 'island-page-retry-btn'
      btn.setAttribute('data-action', 'retry')
      btn.textContent = t('重新加载')
      btn.addEventListener('click', () => {
        void ensurePageLoaded(page)
      })
      return btn
    }
    const createReloadBtn = (primary: boolean): HTMLButtonElement => {
      const btn = document.createElement('button')
      btn.type = 'button'
      btn.className = primary ? 'island-page-retry-btn is-primary' : 'island-page-retry-btn'
      btn.setAttribute('data-action', 'reload-page')
      btn.textContent = t('刷新整页')
      btn.addEventListener('click', () => {
        window.location.reload()
      })
      return btn
    }

    if (refreshPrimary) {
      actions.append(createReloadBtn(true))
      if (showRetry) actions.append(createRetryBtn())
    } else {
      if (showRetry) actions.append(createRetryBtn())
      actions.append(createReloadBtn(false))
    }
  }

  const applyView = (kind: PageLoadErrorKind, probeNote: string, rebuildButtons: boolean): void => {
    const copy = errorCopyFor(kind)
    host.setAttribute('data-error-kind', kind)
    title.textContent = copy.title
    desc.textContent = copy.desc
    if (rebuildButtons) buildActions(copy.refreshPrimary, copy.showRetry)
    currentDiagText = formatDiagnosticSummary(page, copy.reason, errorLine, probeNote)
    diag.textContent = currentDiagText
  }

  applyView(initialKind, initialProbeNote, true)
  host.append(title, desc, actions, details)
  section.append(host)

  if (shouldProbe) {
    void probeWebPageAssetState().then(outcome => {
      if (placeholderTokens.get(page) !== token || activePage !== page || !host.isConnected) return
      const resolvedKind: PageLoadErrorKind = outcome.kind ?? initialKind
      applyView(resolvedKind, outcome.note, resolvedKind !== initialKind)
    })
  }
}

function notifyPageReady(page: string): void {
  unnotifiedReadyPages.delete(page)
  clearPlaceholder(page)
  mountReady(page)
  for (const hook of pageReadyHooks) {
    try {
      hook(page)
    } catch (error) {
      console.error('[islands] 页面就绪回调失败:', page, error)
    }
  }
}

/** 查询当前激活的页面标识（尚未收到首屏 `wb:page` 时为 `null`）。 */
export function getActivePage(): string | null {
  return activePage
}

/** 登记某页模块首次加载完成后的统一回调（供入页指令重放使用）。 */
export function onPageChunkReady(hook: PageReadyHook): () => void {
  pageReadyHooks.add(hook)
  return () => { pageReadyHooks.delete(hook) }
}

/**
 * 登记某个页面的动态分片加载器。
 * 只有该页首次被激活（或显式调用 `ensurePageLoaded`）时才会触发 `import()`。
 */
export function registerPageLoader(page: string, load: PageLoader): void {
  pageLoaders.set(page, load)
  if (activePage === page) {
    void ensurePageLoaded(page)
  }
}

/** 确保指定页面的分片已加载（幂等；加载失败时释放锁以允许下次切页重试）。 */
export function ensurePageLoaded(page: string): Promise<void> {
  if (loadedPages.has(page)) return Promise.resolve()
  const inflight = loadingPages.get(page)
  if (inflight) return inflight

  const loader = pageLoaders.get(page)
  if (!loader) {
    loadedPages.add(page)
    return Promise.resolve()
  }

  renderLoadingPlaceholder(page)

  const task = Promise.resolve()
    .then(() => loader())
    .then(() => {
      loadedPages.add(page)
      loadingPages.delete(page)
      if (activePage === page) {
        notifyPageReady(page)
      } else {
        unnotifiedReadyPages.add(page)
      }
    })
    .catch(error => {
      loadingPages.delete(page)
      if (activePage === page) renderErrorPlaceholder(page, error)
      console.error('[islands] 页面分片加载失败:', page, error)
    })

  loadingPages.set(page, task)
  return task
}

/**
 * 登记一个页面岛：`page` 第一次被激活时才执行 `mount`。
 *
 * 可重复调用（热重载 / 模块重复求值）不会重复挂载 —— 同一个页面里每个
 * selector 只认第一次成功的 mount。
 */
export function mountOnPage(page: string, selector: string, mount: () => void): void {
  const entry: PendingMount = { selector, mount, done: false }
  const list = pending.get(page)
  if (list) list.push(entry)
  else pending.set(page, [entry])

  // 动态 import 的页面模块通常在页面激活之后才求值，立即尝试挂载。
  if (activePage === page) mountReady(page)
}

function tryMount(entry: PendingMount): boolean {
  if (entry.done) return false
  const node = document.querySelector<HTMLElement>(entry.selector)
  if (!node) return false
  entry.done = true
  node.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)?.remove()
  try {
    entry.mount()
  } catch (error) {
    console.error('[islands] 页面挂载失败:', entry.selector, error)
  }
  return true
}

/** 把某一页已登记、且挂载点已出现的岛挂上；还没出现的交给观察器。 */
function mountReady(page: string): void {
  // 父页面（如设置页）同步挂载后会立即创建子面板容器（版本信息 / 关于与更新）；
  // 若子面板分片比父页面更早求值并排在队列前面，单轮遍历会先错过子面板，因此
  // 只要本轮有新岛挂载就继续扫描，确保父子链路一次挂齐。
  let mountedAny = false
  do {
    mountedAny = false
    const list = pending.get(page)
    if (!list || list.length === 0) break
    for (const entry of [...list]) {
      if (entry.done) continue
      if (tryMount(entry)) mountedAny = true
    }
  } while (mountedAny)

  const list = pending.get(page)
  const waiting = list ? list.filter(entry => !entry.done) : []
  if (waiting.length === 0) {
    pending.delete(page)
    observers.get(page)?.disconnect()
    observers.delete(page)
    return
  }

  pending.set(page, waiting)

  // 同一页已经有一个观察器在等，不重复创建；观察器回调统一走 mountReady(page)
  // 读取实时 pending 队列，避免闭包捕获旧 waiting 快照导致后登记的子面板被漏挂或误删。
  if (observers.has(page)) return
  const observer = new MutationObserver(() => {
    if (activePage !== page) {
      observer.disconnect()
      observers.delete(page)
      return
    }
    mountReady(page)
  })
  observer.observe(document.body, { childList: true, subtree: true })
  observers.set(page, observer)
}

/** 页面切换：停掉上一页的观察器，按需加载并挂载当前页的岛。 */
function activate(page: string): void {
  if (page !== activePage) {
    for (const [key, observer] of observers) {
      if (key === page) continue
      observer.disconnect()
      observers.delete(key)
    }
  }
  activePage = page
  if (unnotifiedReadyPages.has(page)) {
    notifyPageReady(page)
  } else {
    if (loadedPages.has(page)) clearPlaceholder(page)
    mountReady(page)
  }
  void ensurePageLoaded(page)
}

const PAGE_LISTENER_KEY = '__wbIslandLazyPageListener'

type LazyHostWindow = Window & {
  [PAGE_LISTENER_KEY]?: EventListener
}

function handlePageEvent(event: Event): void {
  const page = (event as CustomEvent<unknown>).detail
  if (typeof page === 'string' && page) activate(page)
}

// `app.js::showPage` 在切换页面时派发；首屏页由 bootstrap.ts 在模块求值末尾
// 按 localStorage 里的页码提前派发一次，其余页面等第一次切到。
const lazyHost = window as LazyHostWindow
if (lazyHost[PAGE_LISTENER_KEY]) {
  window.removeEventListener('wb:page', lazyHost[PAGE_LISTENER_KEY])
}
lazyHost[PAGE_LISTENER_KEY] = handlePageEvent
window.addEventListener('wb:page', handlePageEvent)
