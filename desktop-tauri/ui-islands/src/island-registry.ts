/**
 * 主面板岛注册表（按页面按需拆包 + 跨页弹窗懒加载代理）。
 *
 * ── 分层策略 ────────────────────────────────────────────────
 * 1. **核心常驻底座**（随 `ui.js` 首屏同步加载，体积极小）：
 *    - `port-panel`（顶栏状态灯 / 端口冲突，首屏即读）
 *    - `confirm-dialog`（全局危险确认弹窗 `wbConfirm`）
 *    - `table-col-settings`（表格列设置 `wbColSettings`）
 *    - `update-required`（强制更新拦截弹窗）
 *    - `desktop-client-update-card`（远程桌面端更新状态 `wbClientUpdatePanel`）
 * 2. **跨页按需弹窗**（不进首屏包；在 `window` 上安装轻量代理，首次调用时再动态 `import()`）：
 *    - `add-account-modal`（`wbAddAccountModal` / `wbAccountAddForms`）
 *    - `models-fetch-modal`（`wbModelsFetchModal`）
 *    - `request-detail`（`wbRequestDetail`）
 *    - `request-clear-modal`（`wbRequestClearModal`）
 *    - `zcode-plans-modal`（`wbZcodePlans`）
 *    - `update-panel`（`wbUpdatePanel`，进入设置页或收到更新检查时加载）
 * 3. **17 个业务页面岛**（按 `data-page` 路由登记动态 `import()`）：
 *    首次切入该页时才下载独立分片并挂载，重复切换直接复用；其中 `overview`
 *    报表页引用的 `recharts` 图表库也被独立拆出，非报表首屏完全不下载。
 */

import './islands/port-panel'
import './islands/confirm-dialog'
import './islands/table-col-settings'
import './islands/update-required'
import './islands/desktop-client-update-card'

import { getActivePage, onPageChunkReady, registerPageLoader } from './island-lazy'

type AnyRecord = Record<string, unknown>
type MethodFn = (...args: unknown[]) => unknown

const win = window as unknown as AnyRecord

/** 缓存模块加载 Promise，失败时清除缓存允许后续重试。 */
function cachedLoader(load: () => Promise<unknown>): () => Promise<void> {
  let inflight: Promise<void> | null = null
  let done = false
  return () => {
    if (done) return Promise.resolve()
    if (!inflight) {
      inflight = load()
        .then(() => { done = true })
        .catch(error => {
          inflight = null
          throw error
        })
    }
    return inflight
  }
}

/**
 * 为跨页懒加载弹窗/面板在 `window[key]` 安装轻量代理：
 * - 首次调用 `methods` 中的方法时动态加载模块，模块求值后会自动把真实对象写回 `window[key]`，
 *   代理再将本次调用转发给真实实现；
 * - `noopMethods`（如 `close`）在模块尚未加载时直接返回，不触发无意义下载。
 */
function registerLazyGlobal(
  key: string,
  load: () => Promise<void>,
  methods: readonly string[],
  noopMethods: readonly string[] = [],
): void {
  if (win[key]) return
  const proxy: AnyRecord = {}
  for (const name of noopMethods) {
    proxy[name] = () => undefined
  }
  for (const name of methods) {
    proxy[name] = (...args: unknown[]) => load().then(() => {
      const real = win[key] as AnyRecord | undefined
      if (!real || real === proxy) return undefined
      const fn = real[name]
      return typeof fn === 'function' ? (fn as MethodFn).apply(real, args) : undefined
    })
  }
  win[key] = proxy
}

// ─── 跨页按需弹窗 / 更新面板代理 ─────────────────────────────
const loadAddAccountModal = cachedLoader(() => import('./islands/add-account-modal'))
const loadModelsFetchModal = cachedLoader(() => import('./islands/models-fetch-modal'))
const loadRequestDetail = cachedLoader(() => import('./islands/request-detail'))
const loadRequestClearModal = cachedLoader(() => import('./islands/request-clear-modal'))
const loadZcodePlansModal = cachedLoader(() => import('./islands/zcode-plans-modal'))
const loadUpdatePanel = cachedLoader(() => import('./islands/update-panel'))

registerLazyGlobal('wbAddAccountModal', loadAddAccountModal, ['open', 'openProvider'], ['close'])
registerLazyGlobal('wbAccountAddForms', loadAddAccountModal, ['syncAddProvider', 'openNewCustomForm'])
registerLazyGlobal('wbModelsFetchModal', loadModelsFetchModal, ['open'])
registerLazyGlobal('wbRequestDetail', loadRequestDetail, ['open'], ['close'])
registerLazyGlobal('wbRequestClearModal', loadRequestClearModal, ['open'])
registerLazyGlobal('wbZcodePlans', loadZcodePlansModal, ['open'])
registerLazyGlobal(
  'wbUpdatePanel',
  loadUpdatePanel,
  ['load', 'check', 'syncFromCache', 'applyStatus', 'showUpdateModal', 'openAndDownload', 'selectTab'],
)

// ─── 页面面板首次入页指令缓冲 ────────────────────────────────
// 当 `app.js::showPage(page)` 首次切到尚未下载完的页面时，会在派发 `wb:page` 后
// 同一 tick 调用 `window.wbXxxPanel?.load?.(...)`。这里只在「当前激活页正好是该页」
// 时缓冲这几条入页指令；页面分片加载并挂载完成后立刻重放，绝不触发未打开页面的下载，
// 也不拦截 `visibleColumns` / `lastStats` 等同步只读查询。
type BufferedCall = {
  key: string
  method: string
  args: unknown[]
}

const bufferedPageCalls = new Map<string, BufferedCall[]>()
const pagePanelProxies = new Map<string, AnyRecord>()

function registerPagePanelBridge(
  page: string,
  key: string,
  methods: readonly string[],
): void {
  if (win[key]) return
  const proxy: AnyRecord = {}
  for (const method of methods) {
    proxy[method] = (...args: unknown[]) => {
      if (getActivePage() !== page) return undefined
      const queue = bufferedPageCalls.get(page) ?? []
      // 同一方法连续触发只保留最新一次参数（如带 checkUpdate 的 load）
      const existing = queue.findIndex(item => item.key === key && item.method === method)
      if (existing >= 0) queue.splice(existing, 1)
      queue.push({ key, method, args })
      bufferedPageCalls.set(page, queue)
      return undefined
    }
  }
  pagePanelProxies.set(key, proxy)
  win[key] = proxy
}

onPageChunkReady(page => {
  const queue = bufferedPageCalls.get(page)
  if (!queue || queue.length === 0) return
  bufferedPageCalls.delete(page)
  // 等 React root 本轮同步挂载完成后再重放，确保组件内事件监听已就绪
  queueMicrotask(() => {
    if (getActivePage() !== page) return
    for (const item of queue) {
      const target = win[item.key] as AnyRecord | undefined
      // 若组件是在 useEffect 中延迟写回 window[key]（例如 assistant / models），
      // 首次挂载时组件自己会激活加载，跳过代理自身避免循环入队。
      if (!target || target === pagePanelProxies.get(item.key)) continue
      const fn = target[item.method]
      if (typeof fn === 'function') {
        try {
          void (fn as MethodFn).apply(target, item.args)
        } catch (error) {
          console.error('[islands] 入页指令重放失败:', item.key, item.method, error)
        }
      }
    }
  })
})

registerPagePanelBridge('overview', 'wbReport', ['load'])
registerPagePanelBridge('assistant', 'wbAssistant', ['activate'])
registerPagePanelBridge('logs', 'wbLogsPanel', ['load'])
registerPagePanelBridge('requests', 'wbRequestsPanel', ['load'])
registerPagePanelBridge('scheduled', 'wbScheduledPage', ['load'])
registerPagePanelBridge('tasks', 'wbTasksPanel', ['load'])
registerPagePanelBridge('settings', 'wbSettingsPanel', ['load', 'showCategory'])
registerPagePanelBridge('checkin', 'wbCheckin', ['enter', 'load'])
registerPagePanelBridge('plugins', 'wbPluginsPage', ['load'])
registerPagePanelBridge('routing', 'wbRoutingPanel', ['load'])
registerPagePanelBridge('gateway', 'wbModelsPanel', ['refreshAll', 'load', 'render'])
registerPagePanelBridge('agent', 'wbAgentPanel', ['load'])
registerPagePanelBridge('proxies', 'wbProxiesPanel', ['activate', 'load'])
registerPagePanelBridge('keys', 'wbKeysPanel', ['load'])

// ─── 17 个业务页面按需路由表 ─────────────────────────────────
registerPageLoader('overview', () => import('./islands/report-page'))
registerPageLoader('accounts', () => import('./islands/accounts-page'))
registerPageLoader('gateway', () => import('./islands/models-page'))
registerPageLoader('routing', () => import('./islands/routing-page'))
registerPageLoader('agent', () => import('./islands/agent-page'))
registerPageLoader('tools', () => import('./islands/tools-page'))
registerPageLoader('assistant', () => import('./islands/assistant-page'))
registerPageLoader('checkin', () => import('./islands/checkin-page'))
registerPageLoader('plugins', () => import('./islands/plugins-page'))
registerPageLoader('keys', () => import('./islands/keys-page'))
registerPageLoader('proxies', () => import('./islands/proxies-page'))
registerPageLoader('docs', () => import('./islands/docs-page'))
registerPageLoader('logs', () => import('./islands/logs-panel'))
registerPageLoader('requests', () => Promise.all([
  import('./islands/request-hover'),
  import('./islands/requests-page'),
]))
registerPageLoader('scheduled', () => import('./islands/scheduled-jobs-page'))
registerPageLoader('tasks', () => import('./islands/tasks-panel'))
registerPageLoader('settings', () => {
  void import('./islands/system-info-pane')
  void loadUpdatePanel()
  return import('./islands/settings-page')
})