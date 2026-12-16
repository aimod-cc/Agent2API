/**
 * Agent2API · 设置页的状态与流程层聚合入口。
 *
 * 具体职责按领域拆至 ./settings-state/* 子模块，本文件汇总并行 load() 并对外
 * 保持 100% 兼容导出，所有既有调用方无需改动导入路径。
 */

import { loadPricingSettings } from './model-pricing'
import { shared } from './settings-model'
import { loadAccount, loadLanExtras, loadSettings } from './settings-state/settings-app-lan'
import { loadRetention, loadStorage, reconnectDbRestore } from './settings-state/settings-data-backup'
import {
  loadClineHeaders,
  loadCors,
  loadDebug,
  loadDeveloperRoleCompat,
  loadModelsDev,
  loadPrivacy,
  loadReasoningCollapse,
  loadSanitize,
} from './settings-state/settings-gateway-features'
import {
  loadCaptchaPool,
  loadImageCompress,
  loadQueue,
  loadStreamKeepalive,
  loadTimeouts,
} from './settings-state/settings-gateway-numeric'
import { publish, registerLoadHandler, renderUnits, restoreCategory, showCategory } from './settings-state/settings-store'
import { readPanelLogin } from './settings-state/settings-types'

export * from './settings-state/settings-types'
export {
  applyUnits,
  getSnapshot,
  panelLogout,
  renderUnits,
  restoreCategory,
  selectCategory,
  showCategory,
  subscribe,
  useSettings,
} from './settings-state/settings-store'
export * from './settings-state/settings-app-lan'
export * from './settings-state/settings-data-backup'
export * from './settings-state/settings-gateway-numeric'
export * from './settings-state/settings-gateway-features'
export * from './settings-state/settings-prompt-state'

/* ─── 加载入口 ─────────────────────────────── */

/**
 * 设置页数据入口（app.js 切入该页时调用，upgrade-panel 迁移完成后也调）。
 * 九个取数并行，各自失败各自降级 —— 一个接口挂了不该把整页拖成空白。
 */
export async function load({ checkUpdate = false }: { checkUpdate?: boolean } = {}): Promise<void> {
  if (checkUpdate) showCategory('about')
  else restoreCategory()
  renderUnits()
  publish({ panelLogin: readPanelLogin() })
  window.dispatchEvent(new Event('wb:settings-load'))
  await Promise.all([
    loadSettings(),
    loadLanExtras(),
    loadRetention(),
    loadTimeouts(),
    loadStreamKeepalive(),
    loadQueue(),
    loadImageCompress(),
    loadCaptchaPool(),
    loadDebug(),
    loadSanitize(),
    loadPrivacy(),
    loadDeveloperRoleCompat(),
    loadReasoningCollapse(),
    loadClineHeaders(),
    loadCors(),
    loadStorage(),
    loadAccount(),
    loadModelsDev(),
    loadPricingSettings().catch(() => null),
    reconnectDbRestore(),
    // 托盘只检查版本，不能恢复下载任务后顺带启动已完成的安装包。
    checkUpdate ? shared().wbUpdatePanel?.check?.() : shared().wbUpdatePanel?.load?.(),
    window.wbServerConnection && (checkUpdate ? shared().wbClientUpdatePanel?.check?.() : shared().wbClientUpdatePanel?.load?.()),
    // 「版本信息」也是独立岛（system-info-pane.tsx）：同样在切进设置页时重拉 ——
    // 版本 / 运行时长 / 在途请求这些读数会随时间变，缓存一份旧的没有意义
    shared().wbSystemInfoPane?.load?.(),
  ])
}


registerLoadHandler(() => load())
