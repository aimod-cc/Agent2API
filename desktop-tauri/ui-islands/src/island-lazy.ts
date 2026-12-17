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

const PLACEHOLDER_ATTR = 'data-island-placeholder'
const pending = new Map<string, PendingMount[]>()
const observers = new Map<string, MutationObserver>()
const pageLoaders = new Map<string, PageLoader>()
const loadedPages = new Set<string>()
const loadingPages = new Map<string, Promise<void>>()
const pageReadyHooks = new Set<PageReadyHook>()
const unnotifiedReadyPages = new Set<string>()
let activePage: string | null = null

function pageSection(page: string): HTMLElement | null {
  if (typeof document === 'undefined' || !page) return null
  const escaped = typeof CSS !== 'undefined' && typeof CSS.escape === 'function' ? CSS.escape(page) : page
  return document.querySelector<HTMLElement>(`.page[data-page="${escaped}"]`)
}

function clearPlaceholder(page: string): void {
  const section = pageSection(page)
  const placeholder = section?.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)
  if (placeholder) placeholder.remove()
}

function renderLoadingPlaceholder(page: string): void {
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

function renderErrorPlaceholder(page: string): void {
  const section = pageSection(page)
  if (!section) return
  const existing = section.querySelector<HTMLElement>(`[${PLACEHOLDER_ATTR}]`)
  if (!existing && section.childElementCount > 0) return
  if (existing) existing.remove()

  const host = document.createElement('div')
  host.className = 'island-page-placeholder is-error'
  host.setAttribute(PLACEHOLDER_ATTR, 'error')
  host.setAttribute('role', 'alert')

  const title = document.createElement('div')
  title.className = 'island-page-error-title'
  title.textContent = t('页面资源加载失败')

  const desc = document.createElement('div')
  desc.className = 'island-page-error-desc'
  desc.textContent = t('网络较慢或连接短暂中断，未能完成加载，请重试。')

  const retry = document.createElement('button')
  retry.type = 'button'
  retry.className = 'island-page-retry-btn'
  retry.textContent = t('重新加载')
  retry.addEventListener('click', () => {
    void ensurePageLoaded(page)
  })

  const reloadPage = document.createElement('button')
  reloadPage.type = 'button'
  reloadPage.className = 'island-page-retry-btn'
  reloadPage.textContent = t('刷新整页')
  reloadPage.addEventListener('click', () => {
    window.location.reload()
  })

  const actions = document.createElement('div')
  actions.className = 'island-page-error-actions'
  actions.append(retry, reloadPage)

  host.append(title, desc, actions)
  section.append(host)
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
      if (activePage === page) renderErrorPlaceholder(page)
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

// `app.js::showPage` 在切换页面时派发；首屏页由 index.tsx 在模块求值末尾
// 按 localStorage 里的页码提前派发一次，其余页面等第一次切到。
window.addEventListener('wb:page', event => {
  const page = (event as CustomEvent<unknown>).detail
  if (typeof page === 'string' && page) activate(page)
})